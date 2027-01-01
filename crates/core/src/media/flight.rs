//! 已发布但尚未结算的帧。每个时间均为发送端本地时刻。
use crate::adaptive::Feedback;
use crate::time::Time;
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy)]
pub struct Pending {
    pub id: u32,
    pub published: Time,
    pub body_bytes: u64,
    pub progress: Option<(Time, u16)>,
    pub requested: Option<Time>,
}

/// 在途占用的结算原因。只有 Delivered 证明协议层送达，四种结果都不代表屏幕实显。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Delivered,
    Abandoned,
    OutsideWindow,
    Unconfirmed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settlement {
    pub id: u32,
    pub result: Outcome,
}

#[derive(Default, Debug)]
pub(super) struct Flight(VecDeque<Published>);

/// 随在途帧保存发布时的分片范围。缓存只保存原片，不能用其长度限制含校验片的收片进度。
#[derive(Debug)]
struct Published {
    pending: Pending,
    data: usize,
    total: usize,
    reference: u64,
}

/// 实际包体和仅为限制依赖增长而保留的额度一起发布、一起解除。
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Cost {
    pub body: u64,
    pub reference: u64,
}

impl Flight {
    pub(super) fn publish(&mut self, id: u32, now: Time, cost: Cost, data: usize, total: usize) {
        self.0.push_back(Published {
            pending: Pending {
                id,
                published: now,
                body_bytes: cost.body,
                progress: None,
                requested: None,
            },
            data,
            total,
            reference: cost.reference,
        });
    }

    /// 只有新增收片或可指向原片的请求能续期。补片是否出队、是否超额由修复轮次另判。
    #[cfg(test)]
    pub(super) fn report(&mut self, now: Time, progress: &[(u32, u16)], requests: &[(u32, u16)]) {
        self.report_pending(now, progress, requests, |_| true);
    }

    pub(super) fn report_pending(
        &mut self,
        now: Time,
        progress: &[(u32, u16)],
        requests: &[(u32, u16)],
        unresolved: impl Fn((u32, u16)) -> bool,
    ) {
        for frame in &mut self.0 {
            let pending = &mut frame.pending;
            let newest = progress
                .iter()
                .filter(|&&(id, count)| {
                    id == pending.id && count > 0 && usize::from(count) < frame.total
                })
                .map(|&(_, count)| count)
                .max();
            if let Some(count) = newest.filter(|&n| pending.progress.is_none_or(|(_, old)| n > old))
            {
                pending.progress = Some((now, count));
            }
            if requests.iter().any(|&(id, index)| {
                id == pending.id && usize::from(index) < frame.data && unresolved((id, index))
            }) {
                pending.requested = Some(now);
            }
        }
    }

    /// 发送端自己撤掉最早的这一帧（清晰起步退回时用）。不是它就不动。
    pub(super) fn withdraw(&mut self, id: u32) -> Option<Settlement> {
        if self.0.front()?.pending.id != id {
            return None;
        }
        self.0.pop_front().map(|_| Settlement {
            id,
            result: Outcome::Abandoned,
        })
    }

    pub(super) fn frames(&self) -> impl DoubleEndedIterator<Item = &Pending> {
        self.0.iter().map(|frame| &frame.pending)
    }

    /// 实际发布过的校验片数。编码报价不保证与最终分片布局一致。
    pub(super) fn protection(&self, id: u32) -> usize {
        self.0
            .iter()
            .find(|f| f.pending.id == id)
            .map_or(0, |f| f.total.saturating_sub(f.data))
    }

    pub(super) fn protected_progress(&self, id: u32) -> bool {
        self.0
            .iter()
            .any(|p| p.pending.id == id && p.total > p.data && p.pending.progress.is_some())
    }

    pub(super) fn contains(&self, id: u32) -> bool {
        self.frames().any(|frame| frame.id == id)
    }

    pub(super) fn recent_bytes(&self, now: Time, interval_us: u64) -> Cost {
        self.0.iter().fold(Cost::default(), |mut total, p| {
            let cost = p.pending.charge(now, interval_us, p.reference);
            total.body = total.body.saturating_add(cost.body);
            total.reference = total.reference.saturating_add(cost.reference);
            total
        })
    }

    /// 只结算确实发布过的帧。边界已推进但确认位图不再覆盖时，保留未知原因。
    pub(super) fn settle_first(&mut self, feedback: &Feedback) -> Option<Settlement> {
        let id = self.0.front()?.pending.id;
        #[cfg(feature = "network-trace")]
        diag::event("flight.coverage", TraceKey::Frame(id), || {
            format!(
                "floor={} delivered={} covered={}",
                feedback.floor,
                feedback.delivered,
                feedback.floor >= id
            )
        });
        let age = feedback.floor.checked_sub(id)?;
        let result = if age >= u32::BITS {
            Outcome::OutsideWindow
        } else if feedback.confirms(id) {
            Outcome::Delivered
        } else {
            Outcome::Abandoned
        };
        self.0.pop_front();
        Some(Settlement { id, result })
    }

    /// 保留按发布顺序结算的语义，不能跨过仍在收片的前帧。
    pub(super) fn expire_first(&mut self, now: Time, wait: Wait) -> Option<Settlement> {
        let first = &self.0.front()?.pending;
        #[cfg(feature = "network-trace")]
        diag::event("flight.expiry", TraceKey::Frame(first.id), || {
            format!(
                "published_us={} active_us={} age_us={} bytes={} feedback_us={} drain_bps={} \
                    wait_us={}",
                first.published.micros(),
                first.active_at().micros(),
                now.since(first.active_at()),
                first.body_bytes,
                wait.feedback_us,
                wait.drain_bps,
                wait.duration_us(first.body_bytes),
            )
        });
        if now.since(first.active_at()) < wait.duration_us(first.body_bytes) {
            return None;
        }
        self.0.pop_front().map(|frame| Settlement {
            id: frame.pending.id,
            result: Outcome::Unconfirmed,
        })
    }
}

impl Pending {
    /// 用与准入一致的活动时限解释计费。反馈报告里的累计字节数不能替代它。
    #[must_use]
    pub fn charged_at(&self, now: Time, rtt_us: u64) -> bool {
        self.recent(now, super::admission::Admission::recent_us(rtt_us))
    }

    fn recent(&self, now: Time, interval_us: u64) -> bool {
        now.since(self.active_at()) < interval_us
    }

    /// 准入按未结算的整帧收费。只有请求仍在窗口内时，单列其延长的阻塞。
    fn charge(&self, now: Time, interval_us: u64, reserve: u64) -> Cost {
        let recent = self.recent(now, interval_us);
        let bytes = if recent { self.body_bytes } else { 0 };
        let reference = if recent { reserve } else { 0 };
        #[cfg(feature = "network-trace")]
        diag::event("flight.admission", TraceKey::Frame(self.id), || {
            let progress = self.progress.map(|(at, _)| at);
            let request_only =
                recent && now.since(progress.unwrap_or(self.published)) >= interval_us;
            format!(
                "published_us={} progress_us={:?} request_us={:?} progress={:?} \
                 interval_us={interval_us} request_only={request_only} charged_bytes={bytes} reference_reserve={reference}",
                self.published.micros(),
                progress.map(Time::micros),
                self.requested.map(Time::micros),
                self.progress.map(|(_, count)| count),
            )
        });
        Cost {
            body: bytes,
            reference,
        }
    }

    /// 新增收片和有效的重复请求都能延长等待。两者都不会重写发布时刻。
    #[must_use]
    pub fn active_at(&self) -> Time {
        self.requested
            .max(self.progress.map(|(at, _)| at))
            .unwrap_or(self.published)
    }
}

/// 沿用发送端原先的重组期限、反馈宽限和最低排空速率，不把它们当成带宽测量。
#[derive(Debug, Clone, Copy)]
pub(super) struct Wait {
    feedback_us: u64,
    drain_bps: u64,
}

impl Wait {
    pub(super) fn new(deadline_us: u64, rtt_us: u64, drain_bps: u64) -> Self {
        Self {
            feedback_us: deadline_us
                .saturating_add(rtt_us.saturating_mul(2))
                .saturating_add(60_000),
            drain_bps: drain_bps.max(50_000),
        }
    }

    pub(super) fn duration_us(self, bytes: u64) -> u64 {
        self.feedback_us
            .saturating_add(bytes.saturating_mul(8_000_000) / self.drain_bps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_request_and_forward_progress_have_separate_clocks() {
        let mut flight = Flight::default();
        flight.publish(
            11,
            Time(5),
            Cost {
                body: 1200,
                reference: 0,
            },
            5,
            6,
        );
        flight.publish(
            12,
            Time(8),
            Cost {
                body: 900,
                reference: 0,
            },
            5,
            6,
        );
        flight.report(Time(10), &[(11, 3), (11, 2)], &[(11, 4)]);
        flight.report(Time(20), &[(11, 3), (11, 1)], &[(11, 4), (99, 5)]);
        let first = flight.frames().next().unwrap();
        assert_eq!(first.published, Time(5));
        assert_eq!(first.progress, Some((Time(10), 3)));
        assert_eq!(first.requested, Some(Time(20)));
        let next = flight.frames().next_back().unwrap();
        assert_eq!((next.progress, next.requested), (None, None));
        flight.report(Time(30), &[(11, 4)], &[]);
        assert_eq!(
            flight.frames().next().unwrap().progress,
            Some((Time(30), 4))
        );
    }

    #[test]
    fn the_wait_includes_transfer_and_never_skips_an_active_head() {
        let mut flight = Flight::default();
        flight.publish(
            1,
            Time(5),
            Cost {
                body: 625,
                reference: 0,
            },
            5,
            6,
        );
        flight.publish(
            2,
            Time(10),
            Cost {
                body: 1,
                reference: 0,
            },
            5,
            6,
        );
        let wait = Wait::new(250_000, 10_000, 0);
        flight.report(Time(50), &[], &[(1, 0)]);
        assert_eq!(flight.recent_bytes(Time(60), 11).body, 625);
        assert_eq!(flight.recent_bytes(Time(61), 11).body, 0);
        assert_eq!(flight.expire_first(Time(430_049), wait), None);
        assert_eq!(
            flight.expire_first(Time(430_050), wait),
            Some(Settlement {
                id: 1,
                result: Outcome::Unconfirmed
            })
        );
        let mut receipt = Feedback {
            floor: 1,
            ..Feedback::default()
        };
        assert_eq!(flight.settle_first(&receipt), None);
        receipt.floor = 2;
        assert_eq!(
            flight.settle_first(&receipt),
            Some(Settlement {
                id: 2,
                result: Outcome::Abandoned
            })
        );
        assert_eq!(flight.settle_first(&receipt), None);
        assert!(!flight.contains(1));
    }

    #[test]
    fn settlement_uses_coverage_and_emits_only_actual_pending_ids_once() {
        let mut flight = Flight::default();
        for id in [1, 2, 17, 33, 34] {
            flight.publish(
                id,
                Time(0),
                Cost {
                    body: 125,
                    reference: 0,
                },
                5,
                6,
            );
        }
        let receipt = Feedback {
            floor: 33,
            delivered: 1 | (1 << 31),
            ..Feedback::default()
        };
        for (id, result) in [
            (1, Outcome::OutsideWindow),
            (2, Outcome::Delivered),
            (17, Outcome::Abandoned),
            (33, Outcome::Delivered),
        ] {
            assert_eq!(
                flight.settle_first(&receipt),
                Some(Settlement { id, result })
            );
        }
        assert_eq!(flight.settle_first(&receipt), None);
        let wait = Wait::new(0, 0, 1_000_000);
        assert_eq!(
            flight.expire_first(Time(61_000), wait),
            Some(Settlement {
                id: 34,
                result: Outcome::Unconfirmed
            })
        );
        let late = Feedback {
            floor: 34,
            delivered: 1,
            ..Feedback::default()
        };
        assert_eq!(flight.settle_first(&late), None);
    }
}
