//! 一片就装下的小帧整帧丢掉时怎么补。
//!
//! 打字、光标这类小帧只有一片原片和一片校验。两片都丢了，收端不知道有过这一帧，要等下一帧到了才发现缺帧：
//! 隔 100 毫秒打一个字就多等 100 毫秒再加一个往返，停下来的最后一帧要等到补清晰（约 233 毫秒）。
//! 两个开关各自独立，核心库默认都关：
//!
//! - 多发一份（[`MediaSender::set_small_copies`]）：最近一直在丢包时，一片装得下的帧多发一份校验。
//! - 探尾（[`MediaSender::set_tail_probe`]）：最后一帧过了一个往返加 [`WAIT_US`] 还没有任何回音，就重发它最小的一片。
//!   TCP 的 RACK-TLP（RFC 8985 第 7.3 节）和 QUIC 的 PTO（RFC 9002 第 6.2 节）都是这样补尾部丢失的：
//!   只发一个，计入在途，发了没用就把等待加倍。这里更保守：一帧最多一次，有排队就不发。

use super::{Feedback, FrameJob, MediaSender, Outgoing};
use crate::pacer::Pacer;
use crate::time::Time;
use crate::video::Codec;

/// 除了往返，还要等收端攒一份反馈的时间（相当于 RFC 9002 的 `max_ack_delay`）。
const WAIT_US: u64 = 20_000;
/// 探尾白发一次等待加倍，最多加到这么久。
const MAX_WAIT_US: u64 = 160_000;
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
        (self.state, self.wait_us) = (Probe::Idle, WAIT_US);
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
        let Probe::Sent { frame, at } = self.state else {
            return None;
        };
        if feedback.floor < frame {
            return None;
        }
        self.state = Probe::Idle;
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
