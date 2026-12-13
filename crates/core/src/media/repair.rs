//! 同一份反馈内先分离进度与缺口，再依真实交网时间和该轮额度选择补片。
//! 只安排补发，实际时间由节奏器出队后的发送回调填写。
use super::network::follows;
use super::{Kept, Outgoing, PacketKind, SenderStats, Time, PROGRESS, WHOLE_FRAME};
use crate::cc::report::PacketResult;
use std::collections::{BTreeMap, VecDeque};

const RESEND_WINDOW_US: u64 = 40_000;
type Fragment = (u32, u16);
pub(super) type Retries = BTreeMap<Fragment, Option<Time>>;

/// 同一时刻可以交网多个原片，身份须看序号。
#[derive(Clone, Copy, Debug)]
pub(super) struct Original {
    pub at: Time,
    pub seq: u32,
}

/// 本轮报告中的原片事实。末包须是确实收到的原片，不能借校验、探测或补发的进度。
pub(super) struct Coverage {
    frame: u32,
    through: u32,
    report: Vec<PacketResult>,
    serving_gap: bool,
}

impl Coverage {
    pub fn from_report(report: Vec<PacketResult>) -> Option<Self> {
        let last = report.last()?;
        last.recv_time?;
        Some(Self {
            frame: last.sent.frame?,
            through: last.sent.seq,
            report,
            serving_gap: false,
        })
    }

    /// 只查看本来就会批准的请求。第一片补发确有同帧缺口时，让未覆盖的原片等下一份请求。
    /// 首片入队后，重传表已有本帧记录，下一轮即使报告再度前进也不能重复让出。
    fn defer(&mut self, id: Fragment, seq: u32, retries: &Retries) -> bool {
        if id.0 != self.frame {
            return false;
        }
        if self.serving_gap {
            return follows(seq, self.through) && !retries.contains_key(&id);
        }
        if !follows(self.through, seq)
            || retries.range((id.0, 0)..=(id.0, u16::MAX)).next().is_some()
        {
            return false;
        }
        self.serving_gap = self.report.iter().any(|entry| {
            entry.sent.frame == Some(id.0) && entry.sent.seq == seq && entry.recv_time.is_none()
        });
        false
    }
}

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
    OutsideReport,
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
    coverage: Option<Coverage>,
}

pub(super) struct Selection {
    pub packets: Vec<Outgoing>,
    pub capped: bool,
}

impl Round {
    pub fn new(
        now: Time,
        rate_bps: u64,
        rtt_us: u64,
        queue_delay_us: u64,
        coverage: Option<Coverage>,
    ) -> Self {
        let allowance = rate_bps.saturating_mul(RESEND_WINDOW_US) / 8_000_000;
        Self {
            now,
            wait_us: rtt_us.saturating_add(queue_delay_us).max(1),
            allowance_bytes: allowance.max(1),
            used_bytes: 0,
            coverage,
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
        &mut self,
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
        let original = k.sent.get(i).copied().flatten();
        let sent = match retries.get(&id) {
            Some(None) => return (self.decide(id, None, Reason::RetryQueued), None),
            Some(&Some(at)) => Some(at),
            None => original.map(|o| o.at),
        };
        match sent {
            None => (self.decide(id, None, Reason::OriginalQueued), None),
            Some(at) if self.now.since(at) < self.wait_us => {
                (self.decide(id, sent, Reason::TooEarly), None)
            }
            Some(_)
                if self
                    .coverage
                    .as_mut()
                    .zip(original)
                    .is_some_and(|(coverage, o)| coverage.defer(id, o.seq, retries)) =>
            {
                (self.decide(id, sent, Reason::OutsideReport), None)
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
        stats.nack_requests = stats.nack_requests.saturating_add(count(requests.len()));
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
            } else if decision.reason == Reason::OutsideReport {
                stats.resend_deferred = stats.resend_deferred.saturating_add(1);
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
