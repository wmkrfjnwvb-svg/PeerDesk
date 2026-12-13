//! 同一份反馈内先分离进度与缺口，再依真实交网时间和该轮额度选择补片。
//! 只安排补发，实际时间由节奏器出队后的发送回调填写。
use super::{Fec, Kept, Outgoing, PacketKind, SenderStats, Time, PROGRESS, WHOLE_FRAME};
use std::collections::{BTreeMap, VecDeque};

/// 只表示当前收片覆盖范围。进度不能替代肯定回执或改变参考关系。
#[derive(Clone, Copy)]
pub(super) enum Coverage {
    Unseen,
    LastSymbol,
    Incomplete,
}

impl Coverage {
    pub(super) fn new(fec: Fec, data: usize, arrived: Option<u16>) -> Self {
        match arrived {
            None | Some(0) => Self::Unseen,
            Some(n) if fec == Fec::Rs && usize::from(n) >= data => Self::Unseen,
            Some(n) if fec == Fec::Rs && usize::from(n) + 1 == data => Self::LastSymbol,
            Some(_) => Self::Incomplete,
        }
    }
}

const RESEND_WINDOW_US: u64 = 40_000;
type Fragment = (u32, u16);
pub(super) type Retries = BTreeMap<Fragment, Attempt>;

/// 批准时记录等待依据，直到节奏器实际交网才开始计时。
pub(super) struct Attempt {
    pub sent: Option<Time>,
    #[cfg(feature = "h264-repair-clock")]
    wait_us: u64,
    #[cfg(feature = "h264-repair-clock")]
    advance: Advance,
}

#[cfg(feature = "h264-repair-clock")]
enum Advance {
    Off,
    Queued {
        due: Time,
        bytes: u64,
    },
    Sent {
        seq: u32,
        due: Time,
        outstanding: u64,
    },
}

impl Attempt {
    pub fn submitted(&mut self, now: Time, _seq: u32) {
        self.sent = Some(now);
        #[cfg(feature = "h264-repair-clock")]
        if let Advance::Queued { due, bytes } = self.advance {
            self.advance = if now < due {
                Advance::Sent {
                    seq: _seq,
                    due,
                    outstanding: bytes,
                }
            } else {
                Advance::Off
            };
        }
    }

    /// 请求再次出现时才按原时限结算。尚未交网、原时限未到或已能再次补发时都不扣。
    #[cfg(feature = "h264-repair-clock")]
    fn settle(&mut self, now: Time, wait_us: u64) -> u64 {
        let Advance::Sent {
            due, outstanding, ..
        } = &mut self.advance
        else {
            return 0;
        };
        if now < *due
            || !self
                .sent
                .is_some_and(|at| now.since(at) < wait_us.min(self.wait_us))
        {
            return 0;
        }
        std::mem::take(outstanding)
    }

    /// 只给已提前的副本一次额外反馈机会。明确覆盖或没有报告都不延后。
    #[cfg(feature = "h264-repair-clock")]
    fn defer_once(&mut self, covered: Option<u32>) -> bool {
        let Advance::Sent { seq, .. } = self.advance else {
            return false;
        };
        self.advance = Advance::Off;
        covered.is_some_and(|last| (1..(1 << 31)).contains(&seq.wrapping_sub(last)))
    }

    #[cfg(feature = "h264-repair-clock")]
    pub fn change_path(&mut self) {
        self.wait_us = u64::MAX;
        self.advance = Advance::Off;
    }
}

#[derive(Default)]
pub(super) struct Requests {
    pub progress: Vec<Fragment>,
    pub missing: Vec<Fragment>,
}

impl Requests {
    #[cfg(feature = "h264-repair-clock")]
    fn blocker(&self, fec: Fec, kept: &VecDeque<Kept>) -> Option<Fragment> {
        let &[id] = self.missing.as_slice() else {
            return None;
        };
        let current = kept.iter().find(|k| k.frame == id.0)?;
        let count = self.progress.iter().find(|p| p.0 == id.0)?.1;
        let remaining = Coverage::new(fec, current.packets.len(), Some(count));
        if !matches!(remaining, Coverage::LastSymbol) {
            return None;
        }
        self.progress
            .iter()
            .any(|&(frame, n)| frame > id.0 && n > 0 && kept.iter().any(|k| k.frame == frame))
            .then_some(id)
    }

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
    AwaitingReceipt,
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
    #[cfg(feature = "h264-repair-clock")]
    blocker: Option<Fragment>,
    #[cfg(feature = "h264-repair-clock")]
    covered: Option<u32>,
    #[cfg(feature = "h264-repair-clock")]
    rtt_us: u64,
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
            #[cfg(feature = "h264-repair-clock")]
            blocker: None,
            #[cfg(feature = "h264-repair-clock")]
            covered: None,
            #[cfg(feature = "h264-repair-clock")]
            rtt_us,
            wait_us: rtt_us.saturating_add(queue_delay_us).max(1),
            allowance_bytes: allowance.max(1),
            used_bytes: 0,
        }
    }

    #[cfg(feature = "h264-repair-clock")]
    pub fn with_progress(
        mut self,
        requests: &Requests,
        fec: Fec,
        kept: &VecDeque<Kept>,
        report: Option<&super::ArrivalReport>,
    ) -> Self {
        self.covered = report.and_then(|r| {
            let offset = u32::try_from(r.arrivals.len().checked_sub(1)?).ok()?;
            Some(r.base_seq.wrapping_add(offset))
        });
        self.blocker = requests.blocker(fec, kept);
        self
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
        retries: &mut Retries,
    ) -> (Decision, Option<&'a Outgoing>) {
        let Some(k) = kept.iter().find(|k| k.frame == id.0) else {
            return (self.decide(id, None, Reason::UnknownFrame), None);
        };
        let i = usize::from(id.1);
        let Some(packet) = k.packets.get(i) else {
            return (self.decide(id, None, Reason::UnknownFragment), None);
        };
        let retry = retries.get(&id);
        let sent = match retry {
            Some(Attempt { sent: None, .. }) => {
                return (self.decide(id, None, Reason::RetryQueued), None)
            }
            Some(attempt) => attempt.sent,
            None => k.sent.get(i).copied().flatten(),
        };
        let Some(at) = sent else {
            return (self.decide(id, None, Reason::OriginalQueued), None);
        };
        let mut decision = self.decide(id, sent, Reason::Schedule);
        #[cfg(feature = "h264-repair-clock")]
        if let Some(attempt) = retry.filter(|_| self.blocker == Some(id)) {
            // 新观测的排队可能属于后帧，不能反复推迟仅剩一片的参考帧，仍须等足一个当前 RTT。
            decision.wait_us = self.wait_us.min(attempt.wait_us).max(self.rtt_us);
        }
        if self.now.since(at) < decision.wait_us {
            decision.reason = Reason::TooEarly;
            return (decision, None);
        }
        #[cfg(feature = "h264-repair-clock")]
        if retries
            .get_mut(&id)
            .is_some_and(|a| a.defer_once(self.covered))
        {
            decision.reason = Reason::AwaitingReceipt;
            return (decision, None);
        }
        (decision, Some(packet))
    }

    pub fn select(
        mut self,
        requests: &[Fragment],
        kept: &VecDeque<Kept>,
        retries: &mut Retries,
        stats: &mut SenderStats,
        mut observe: impl FnMut(Decision),
    ) -> Selection {
        #[cfg(feature = "h264-repair-clock")]
        for id in requests {
            if let Some(prior) = retries.get_mut(id) {
                let charged = prior.settle(self.now, self.wait_us);
                self.allowance_bytes = self.allowance_bytes.saturating_sub(charged).max(1);
            }
        }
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
                let bytes = u64::try_from(packet.body.len()).unwrap_or(u64::MAX);
                self.used_bytes = self.used_bytes.saturating_add(bytes);
                packets.push(Outgoing {
                    kind: PacketKind::Retransmit,
                    ..packet.clone()
                });
                retries.insert(
                    id,
                    Attempt {
                        sent: None,
                        #[cfg(feature = "h264-repair-clock")]
                        wait_us: self.wait_us,
                        #[cfg(feature = "h264-repair-clock")]
                        advance: match decision.sent {
                            Some(sent) if self.now.since(sent) < self.wait_us => Advance::Queued {
                                due: sent.plus(self.wait_us),
                                bytes,
                            },
                            _ => Advance::Off,
                        },
                    },
                );
            } else if matches!(decision.reason, Reason::TooEarly | Reason::AwaitingReceipt) {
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
