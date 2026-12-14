//! 同一份反馈内先分离进度与缺口，再依真实交网时间和该轮额度选择补片。
//! 只安排补发，实际时间由节奏器出队后的发送回调填写。
use super::{Kept, Outgoing, PacketKind, SenderStats, Time, PROGRESS, WHOLE_FRAME};
use std::collections::{BTreeMap, VecDeque};

const RESEND_WINDOW_US: u64 = 40_000;
type Fragment = (u32, u16);
pub(super) type Retries = BTreeMap<Fragment, Option<Time>>;

#[derive(Default)]
pub(super) struct Requests {
    pub progress: Vec<Fragment>,
    pub missing: Vec<Fragment>,
}

impl Requests {
    pub fn split(wire: &[Fragment], supports_progress: bool, kept: &VecDeque<Kept>) -> Self {
        let mut result = Self::default();
        for &(frame, frag) in wire {
            if frag == WHOLE_FRAME {
                // 整帧缺失只展开缓存里的数据分片，不展开校验片。
                if let Some(k) = kept.iter().find(|k| k.frame == frame) {
                    result
                        .missing
                        .extend(k.packets.iter().zip(0u16..).map(|(_, i)| (frame, i)));
                }
            } else if supports_progress && frag & PROGRESS != 0 {
                result.progress.push((frame, frag & (PROGRESS - 1)));
            } else {
                result.missing.push((frame, frag));
            }
        }
        result
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    UnknownFrame,
    UnknownFragment,
    OriginalQueued,
    RetryQueued,
    TooEarly,
    Schedule,
    /// 从当前请求开始（含）没有再检查的请求数。
    Capped(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub frame: u32,
    pub fragment: u16,
    pub sent: Option<Time>,
    pub wait_us: u64,
    pub allowance_bytes: u64,
    /// 本片之前已批准的包体字节，不含本片。
    pub used_bytes: u64,
    pub reason: Reason,
}

/// 每份反馈独立结算。额度只在检查下一片前生效，末片可使本轮超出额度。
pub(super) struct Round {
    now: Time,
    wait_us: u64,
    allowance_bytes: u64,
    used_bytes: u64,
}

pub(super) struct Selection {
    pub packets: Vec<Outgoing>,
    pub capped: bool,
}

impl Round {
    pub fn new(now: Time, rate_bps: u64, rtt_us: u64, queue_delay_us: u64) -> Self {
        let allowance = rate_bps.saturating_mul(RESEND_WINDOW_US) / 8_000_000;
        Self {
            now,
            wait_us: rtt_us.saturating_add(queue_delay_us).max(1),
            allowance_bytes: allowance.max(1),
            used_bytes: 0,
        }
    }

    fn decide(&self, id: Fragment, sent: Option<Time>, reason: Reason) -> Decision {
        Decision {
            frame: id.0,
            fragment: id.1,
            sent,
            reason,
            wait_us: self.wait_us,
            allowance_bytes: self.allowance_bytes,
            used_bytes: self.used_bytes,
        }
    }

    fn check<'a>(
        &self,
        id: Fragment,
        kept: &'a VecDeque<Kept>,
        retries: &Retries,
    ) -> (Decision, Option<&'a Outgoing>) {
        let Some(k) = kept.iter().find(|k| k.frame == id.0) else {
            return (self.decide(id, None, Reason::UnknownFrame), None);
        };
        let i = usize::from(id.1);
        let Some(packet) = k.packets.get(i) else {
            return (self.decide(id, None, Reason::UnknownFragment), None);
        };
        let sent = match retries.get(&id) {
            Some(None) => return (self.decide(id, None, Reason::RetryQueued), None),
            Some(&Some(at)) => Some(at),
            None => k.sent.get(i).copied().flatten(),
        };
        match sent {
            None => (self.decide(id, None, Reason::OriginalQueued), None),
            Some(at) if self.now.since(at) < self.wait_us => {
                (self.decide(id, sent, Reason::TooEarly), None)
            }
            Some(_) => (self.decide(id, sent, Reason::Schedule), Some(packet)),
        }
    }

    pub fn select(
        mut self,
        requests: &[Fragment],
        kept: &VecDeque<Kept>,
        retries: &mut Retries,
        stats: &mut SenderStats,
        mut observe: impl FnMut(Decision),
    ) -> Selection {
        let mut packets = Vec::new();
        let mut capped = false;
        for (index, &id) in requests.iter().enumerate() {
            if self.used_bytes >= self.allowance_bytes {
                capped = true;
                let remaining = count(requests.len() - index);
                stats.resend_capped = stats.resend_capped.saturating_add(remaining);
                observe(self.decide(id, None, Reason::Capped(remaining)));
                break;
            }
            let (decision, packet) = self.check(id, kept, retries);
            observe(decision);
            if let Some(packet) = packet {
                self.used_bytes = self
                    .used_bytes
                    .saturating_add(u64::try_from(packet.body.len()).unwrap_or(u64::MAX));
                packets.push(Outgoing {
                    kind: PacketKind::Retransmit,
                    ..packet.clone()
                });
                retries.insert(id, None);
            } else if decision.reason == Reason::TooEarly {
                stats.resend_skipped = stats.resend_skipped.saturating_add(1);
            } else {
                stats.resend_unsent = stats.resend_unsent.saturating_add(1);
            }
        }
        stats.retransmitted = stats.retransmitted.saturating_add(count(packets.len()));
        stats.wire_bytes = stats.wire_bytes.saturating_add(self.used_bytes);
        Selection { packets, capped }
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// 每个发送端各自持有。对当前末帧最多问两次，实际交网时刻由补片账本给出。
#[derive(Debug, Default)]
pub struct QuietWindow {
    tail: Option<u32>,
    rounds: u8,
}

impl QuietWindow {
    /// 只在没有采集、编码或排队任务时调用，反馈间隔取自双方使用的回报时钟。
    pub fn poll(
        &mut self,
        tx: &mut super::MediaSender,
        now: Time,
        feedback_us: u64,
    ) -> Option<Outgoing> {
        let id = tx.quiet_fragment(now, feedback_us)?;
        if self.tail != Some(id.0) {
            self.tail = Some(id.0);
            self.rounds = 0;
        }
        if self.rounds >= 2 {
            return None;
        }
        if let Some(&sent) = tx.resent.get(&id) {
            if now.since(sent?) < tx.resend_after_us().saturating_add(feedback_us) {
                return None;
            }
        }
        let packet = tx.enqueue_quiet(now, id)?;
        self.rounds += 1;
        Some(packet)
    }
}

impl super::MediaSender {
    /// 最晚一次活动决定何时静默，最早待结算帧决定还有多少时间。
    pub(super) fn quiet_fragment(&self, now: Time, feedback_us: u64) -> Option<Fragment> {
        if self.codec != super::Codec::H264 || !self.reports || self.wants_frame() {
            return None;
        }
        let first = self.flight.frames().next()?;
        let tail = self.recent.back()?;
        let round_trip = self.resend_after_us();
        let needed = round_trip.saturating_add(feedback_us);
        let expires = self.receipt_wait().duration_us(first.body_bytes);
        if now.since(first.active_at()).saturating_add(needed) >= expires
            || self.flight.frames().next_back()?.id != tail.frame
            || self
                .flight
                .frames()
                .any(|f| now.since(f.active_at()) < self.cfg.deadline_us)
            || tail
                .sent
                .iter()
                .any(|sent| sent.is_none_or(|t| now.since(t) < round_trip))
        {
            return None;
        }
        tail.packets
            .iter()
            .rev()
            .min_by_key(|p| p.body.len())?
            .fragment
    }

    pub(super) fn enqueue_quiet(&mut self, now: Time, id: Fragment) -> Option<Outgoing> {
        let round = Round::new(now, self.rate_bps(), self.resend_after_us(), 0);
        round
            .select(
                &[id],
                &self.recent,
                &mut self.resent,
                &mut self.stats,
                |_| {},
            )
            .packets
            .pop()
    }
}
