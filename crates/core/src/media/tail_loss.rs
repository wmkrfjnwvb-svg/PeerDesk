//! 一片就装下的小帧整帧丢掉时怎么补。
//!
//! 打字、光标这类小帧只有一片原片和一片校验。两片都丢了，收端不知道有过这一帧，要等下一帧到了才发现缺帧：
//! 隔 100 毫秒打一个字就多等 100 毫秒再加一个往返，停下来的最后一帧要等到补清晰（约 233 毫秒）。
//! 三个开关各自独立，核心库默认都关：
//!
//! - 多发一份（[`MediaSender::set_small_copies`]）：最近一直在丢包时，一片装得下的帧多发一份校验。
//! - 探尾（[`MediaSender::set_tail_probe`]）：最后一帧过了一个往返加 [`WAIT_US`] 还没有任何回音，就重发它最小的一片。
//!   TCP 的 RACK-TLP（RFC 8985 第 7.3 节）和 QUIC 的 PTO（RFC 9002 第 6.2 节）都是这样补尾部丢失的：
//!   只发一个，计入在途，发了没用就把等待加倍。这里更保守：一帧最多一次，有排队就不发。
//! - 催确认（[`MediaSender::set_ack_probe`]）：最后一份回报丢在回来的路上时，收端已经显示了也没有别的包可回，
//!   发送端只能等到期（250 ms 加两个往返，再加按最近收到的速率传完这一帧的时间）。普通帧到期会白补一个关键帧；
//!   关键帧没确认时后面的画面全都等着，而刚才画面不动，那个速率只有几百 kbps，实机等了 1.5 秒。
//!   改成静默一个往返加 [`WAIT_US`]、再加在途的字节按发送节奏要传的时间，就重发一片，
//!   没有回音就把间隔加倍再发，直到确认或者到期。窄链路上不算传输时间会每帧都白催，把线占满。
//!   它和探尾的分别：收端回过一部分、或者探尾已经发过一次，照样催。白催和白探一样把等待加倍。

use super::{Feedback, FrameJob, MediaSender, Outgoing};
use crate::pacer::Pacer;
use crate::time::Time;
use crate::video::Codec;

/// 除了往返，还要等收端攒一份反馈的时间（相当于 RFC 9002 的 `max_ack_delay`）。
const WAIT_US: u64 = 20_000;
/// 探尾白发一次等待加倍，最多加到这么久。
const MAX_WAIT_US: u64 = 160_000;
/// 催确认的间隔最多加倍几次（到一个往返加 20 毫秒的 16 倍），再往后早就到期了。
const MAX_DOUBLINGS: u32 = 4;
/// 排队超过这么久就是链路忙不过来，两种补法都停。
const CALM_QUEUE_US: u32 = 30_000;
/// 这么久以内有 [`LOSSY_REPORTS`] 份反馈说丢了包，小帧才多发一份。偶尔丢一个包不算：400 kbps、丢包千分之三的
/// 轨迹上只凭一次丢包就多发十秒，白占了本来就窄的带宽，冻结反而变多。
const LOSS_MEMORY_US: u64 = 10_000_000;
const LOSSY_REPORTS: usize = 3;
/// 多发的一份最多占线这么久。1 Mbps 的窄链路上一份就要好几毫秒，挤着后面的帧，那里只靠探尾。
const COPY_US: u64 = 2_000;

/// 探尾的状态。下一次收到确认或者发了更新的帧就回到空闲。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Idle,
    Sent { frame: u32, at: Time },
}

/// 这一刻为什么不探尾。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// 没打开，或者这条会话没有逐包回报。
    Off,
    /// 起步探测还没结束，或者节奏器里还有东西要发。
    Busy,
    /// 没有在途的帧，或者还没全部交网。
    Nothing,
    /// 收端已经有回音（收到一部分、要过重传），或者这一帧已经重发过。
    Heard,
    /// 还没等够。
    Early,
    /// 在排队或者在排空。
    Congested,
    /// 节奏器的余额不够。
    Budget,
}

/// 催过几次确认。换了一帧、或者收端又有了新回音，就从头数。
#[derive(Debug, Clone, Copy)]
struct Asked {
    frame: u32,
    /// 这一轮第一次催是什么时候。
    first: Time,
    at: Time,
    times: u32,
    /// 已经判过这一轮催得值不值。记录留着，结算这一帧时要用。
    judged: bool,
}

#[derive(Debug)]
pub(super) struct TailLoss {
    copies: bool,
    probes: bool,
    /// 最近几次反馈说有丢包的时刻，旧的在前。
    lost_at: [Option<Time>; LOSSY_REPORTS],
    /// 最近一份真收到了包的反馈里的排队。空反馈的排队恒为零，不算。
    queue_us: u32,
    state: Probe,
    wait_us: u64,
    ack_probes: bool,
    asked: Option<Asked>,
}

impl Default for TailLoss {
    fn default() -> Self {
        Self {
            copies: false,
            probes: false,
            lost_at: [None; LOSSY_REPORTS],
            queue_us: 0,
            state: Probe::Idle,
            wait_us: WAIT_US,
            ack_probes: false,
            asked: None,
        }
    }
}

/// 一次探尾的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// 确认在一个往返以后才来：是重发的这一份到了。
    Rescued,
    /// 确认来得比一个往返还快：原来那一份早就到了，这次白发。
    Wasted,
}

impl TailLoss {
    /// 换了网络路径：旧路径上的丢包和排队都不算数。
    pub(super) fn reset_path(&mut self) {
        (self.lost_at, self.queue_us) = ([None; LOSSY_REPORTS], 0);
        (self.state, self.wait_us, self.asked) = (Probe::Idle, WAIT_US, None);
    }

    const fn calm(&self) -> bool {
        self.queue_us <= CALM_QUEUE_US
    }

    /// 现在一片装得下的帧要不要多发一份。
    fn protects(&self, now: Time) -> bool {
        self.copies
            && self.calm()
            && self
                .lost_at
                .iter()
                .all(|t| t.is_some_and(|t| now.since(t) < LOSS_MEMORY_US))
    }

    fn observe(&mut self, now: Time, feedback: &Feedback, rtt_us: u64) -> Option<Verdict> {
        if feedback.recv_bytes_per_s > 0 {
            self.queue_us = feedback.queue_delay_us;
        }
        if feedback.loss_permille > 0 {
            self.lost_at.rotate_left(1);
            if let Some(last) = self.lost_at.last_mut() {
                *last = Some(now);
            }
        }
        let asked = self.asked.filter(|a| feedback.floor >= a.frame);
        let sent = match (self.state, asked) {
            (Probe::Sent { frame, at }, _) if feedback.floor >= frame => Some((frame, at)),
            (_, Some(a)) if !a.judged => Some((a.frame, a.at)),
            (Probe::Sent { .. } | Probe::Idle, _) => None,
        };
        let (frame, at) = sent?;
        self.state = Probe::Idle;
        if let Some(a) = self.asked.as_mut().filter(|a| a.frame <= frame) {
            a.judged = true;
        }
        if !feedback.confirms(frame) {
            return None;
        }
        Some(if now.since(at) < rtt_us {
            self.wait_us = self.wait_us.saturating_mul(2).min(MAX_WAIT_US);
            Verdict::Wasted
        } else {
            self.wait_us = WAIT_US;
            Verdict::Rescued
        })
    }
}

impl MediaSender {
    /// 最近一直在丢包、没有排队时，一片装得下的帧多发一份校验。核心库默认关。
    /// 多发的这一份算在这一帧的预算里，装不下、或者占线超过 2 毫秒就不发。
    pub const fn set_small_copies(&mut self, on: bool) {
        self.tail_loss.copies = on;
    }

    /// 最后一帧过了一个往返加 20 毫秒没有回音就重发一片，一帧最多一次。核心库默认关。
    pub const fn set_tail_probe(&mut self, on: bool) {
        self.tail_loss.probes = on;
    }

    /// 这一帧至少要有的纠错比例：要多发一份时，原本不带校验的小帧也先带上一片。
    pub(super) fn small_ratio(&self, now: Time, fragments: usize, ratio: u16) -> u16 {
        if fragments == 1 && self.tail_loss.protects(now) {
            ratio.max(1)
        } else {
            ratio
        }
    }

    /// 一片装得下的帧，把校验再放一份进去。收端按编号认分片，多收一份不影响。
    pub(super) fn add_small_copy(
        &mut self,
        now: Time,
        fragments: usize,
        job: &FrameJob,
        out: &mut Vec<Outgoing>,
    ) {
        if fragments != 1 || out.len() != 2 || !self.tail_loss.protects(now) {
            return;
        }
        let Some(copy) = out.last().cloned() else {
            return;
        };
        let spent: usize = out.iter().map(|p| p.body.len()).sum();
        let airtime = copy.body_bytes().saturating_mul(8_000_000) / job.link_bps.max(1);
        if spent.saturating_add(copy.body.len()) > job.budget || airtime > COPY_US {
            return;
        }
        out.push(copy);
        self.stats.small_copies = self.stats.small_copies.saturating_add(1);
    }

    pub(super) fn observe_tail_loss(&mut self, now: Time, feedback: &Feedback) {
        let asked = self.tail_loss.asked.filter(|a| !a.judged);
        if asked.is_some_and(|a| feedback.floor >= a.frame) {
            self.mechanisms.ack_answered = self.mechanisms.ack_answered.saturating_add(1);
        }
        match self.tail_loss.observe(now, feedback, self.rtt_us) {
            Some(Verdict::Rescued) => {
                self.stats.tail_rescues = self.stats.tail_rescues.saturating_add(1);
                self.event("探尾：重发的一片补上了丢掉的尾帧".to_owned());
            }
            Some(Verdict::Wasted) => self.event(format!(
                "探尾：白发，原片已到，等待加到 {} ms",
                self.tail_loss.wait_us / 1000
            )),
            None => {}
        }
    }

    /// 调用方保证没有新画面、也没有在编帧。返回的一片交给节奏器，照常计入发送量。
    pub fn take_tail_probe(&mut self, now: Time, pacer: &Pacer) -> Option<Outgoing> {
        let (frame, id) = self.silent_tail(now, pacer).ok()?;
        let packet = self.enqueue_quiet(now, id)?;
        self.tail_loss.state = Probe::Sent { frame, at: now };
        self.stats.tail_probes = self.stats.tail_probes.saturating_add(1);
        self.event(format!(
            "探尾：帧 {frame} 一个往返加 {} ms 没有回音，重发一片 {} B",
            self.tail_loss.wait_us / 1000,
            packet.body.len()
        ));
        Some(packet)
    }

    /// 关键帧或者最后一帧一直没确认就催，间隔逐次加倍。核心库默认关。
    pub const fn set_ack_probe(&mut self, on: bool) {
        self.tail_loss.ack_probes = on;
    }

    /// 和 [`Self::take_tail_probe`] 不同，有新画面在等也要问：新画面等的可能就是这个确认。
    pub fn take_ack_probe(&mut self, now: Time, pacer: &Pacer) -> Option<Outgoing> {
        let (asked, id) = self.unconfirmed(now, pacer)?;
        let packet = self.enqueue_quiet(now, id)?;
        self.tail_loss.asked = Some(asked);
        self.stats.ack_probes = self.stats.ack_probes.saturating_add(1);
        self.event(format!(
            "催确认：帧 {} 没有回音，第 {} 次重发一片 {} B",
            asked.frame,
            asked.times,
            packet.body.len()
        ));
        Some(packet)
    }

    /// 这一帧从发出到送达用了多久。催了一个往返以后才确认的，是先前的回报丢了，催和重发的时间不能算成链路慢：
    /// 算进去的话 5 KB 的关键帧像是传了半秒，画面会一直停在半分辨率。只算到开始催的那一刻。
    pub(super) fn delivery_us(&self, now: Time, frame: u32, sent: Time) -> u64 {
        let asked = self.tail_loss.asked.filter(|a| a.frame == frame);
        let end = asked
            .filter(|a| now.since(a.first) >= self.rtt_us)
            .map_or(now, |a| a.first);
        end.since(sent)
    }

    fn unconfirmed(&self, now: Time, pacer: &Pacer) -> Option<(Asked, (u32, u16))> {
        // 起步时在等第一个关键帧的确认，正要催；探测组已经发出去就不插进去
        let probing = self.start_probe.is_some_and(|p| p.started.is_some());
        let idle = pacer.is_empty() && !probing && self.pending_probe.is_none();
        let idle = idle && self.tail_loss.calm() && self.network.recovery_drain(now).is_none();
        if !self.tail_loss.ack_probes || self.codec != Codec::H264 || !self.reports || !idle {
            return None;
        }
        // 关键帧没确认时后面的帧都等它，先催它
        let anchor = self.reference.anchor();
        let pending = self
            .flight
            .frames()
            .find(|f| f.id == anchor)
            .or_else(|| self.flight.frames().next_back())?;
        let frame = pending.id;
        let heard = self
            .network
            .attempts
            .last_complete(frame)?
            .max(pending.active_at());
        // 补发的分片还没交网就是还在忙。自己催的那一片也算补发，出队以后才有时刻
        let resent = self
            .network
            .attempts
            .retries(frame)
            .try_fold(heard, |last, at| Some(last.max(at?)))?;
        let earlier = self
            .tail_loss
            .asked
            .filter(|a| a.frame == frame && a.at >= heard);
        let times = earlier.map_or(0, |a| a.times);
        let unsettled = self.flight.frames().map(|f| f.body_bytes).sum::<u64>();
        let airtime = unsettled.saturating_mul(8_000_000) / self.pacing_bps(false).max(1);
        let wait = self
            .resend_after_us()
            .saturating_add(airtime)
            .saturating_add(self.tail_loss.wait_us)
            .saturating_mul(1 << times.min(MAX_DOUBLINGS));
        if now.since(resent) < wait {
            return None;
        }
        let kept = self.recent.iter().find(|k| k.frame == frame)?;
        let least = kept.packets.iter().min_by_key(|p| p.body.len())?;
        if self.send_budget(pacer).available() < least.body_bytes() {
            return None;
        }
        let asked = Asked {
            frame,
            first: earlier.map_or(now, |a| a.first),
            at: now,
            times: times.saturating_add(1),
            judged: false,
        };
        Some((asked, least.fragment?))
    }

    fn silent_tail(&self, now: Time, pacer: &Pacer) -> Result<(u32, (u32, u16)), Hold> {
        if !self.tail_loss.probes || self.codec != Codec::H264 || !self.reports {
            return Err(Hold::Off);
        }
        if self.start_probing() || self.pending_probe.is_some() || !pacer.is_empty() {
            return Err(Hold::Busy);
        }
        // 只看最后一帧：它到了，收端自己就知道前面缺了哪些
        let newest = self.flight.frames().next_back().ok_or(Hold::Nothing)?;
        let kept = self.recent.back().filter(|k| k.frame == newest.id);
        let kept = kept.ok_or(Hold::Nothing)?;
        let attempts = &self.network.attempts;
        let sent = attempts.last_complete(newest.id).ok_or(Hold::Nothing)?;
        if newest.progress.is_some()
            || newest.requested.is_some()
            || attempts.retries(newest.id).next().is_some()
        {
            return Err(Hold::Heard);
        }
        if now.since(sent)
            < self
                .resend_after_us()
                .saturating_add(self.tail_loss.wait_us)
        {
            return Err(Hold::Early);
        }
        if !self.tail_loss.calm() || self.network.recovery_drain(now).is_some() {
            return Err(Hold::Congested);
        }
        let least = kept.packets.iter().min_by_key(|p| p.body.len());
        let least = least.ok_or(Hold::Nothing)?;
        if self.send_budget(pacer).available() < least.body_bytes() {
            return Err(Hold::Budget);
        }
        least
            .fragment
            .map(|id| (newest.id, id))
            .ok_or(Hold::Nothing)
    }
}
