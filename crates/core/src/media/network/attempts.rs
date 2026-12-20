//! 按分片保留最近一次实际交网身份。只读消费发送历史已核实的结果。
//! 包号覆盖不表示该帧已交付，缺口也不证明数据报最终丢失。
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::Time;
use std::collections::BTreeMap;

type Fragment = (u32, u16);

#[cfg(feature = "network-trace")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::media) enum Coverage {
    BeforeFirst,
    Ahead,
    Unreported,
    Gap,
    Received,
}

#[cfg(feature = "network-trace")]
#[derive(Clone, Copy, Debug)]
pub(in crate::media) struct Evidence {
    pub seq: u32,
    pub at: Time,
    pub kind: PacketKind,
    pub coverage: Coverage,
    pub high: Option<u32>,
    pub reported_at: Option<Time>,
}

#[derive(Clone, Copy)]
struct Attempt {
    seq: u32,
    at: Time,
    kind: PacketKind,
    report: Option<(Time, bool)>,
}

fn newer(seq: u32, previous: u32) -> bool {
    matches!(seq.wrapping_sub(previous), 1..=0x7fff_ffff)
}

#[cfg(feature = "network-trace")]
impl Attempt {
    fn coverage(self, high: Option<u32>) -> Coverage {
        match (self.report, high) {
            (Some((_, true)), _) => Coverage::Received,
            (Some((_, false)), _) => Coverage::Gap,
            (None, None) => Coverage::BeforeFirst,
            (None, Some(seq)) if newer(self.seq, seq) => Coverage::Ahead,
            (None, Some(_)) => Coverage::Unreported,
        }
    }
}

/// 每片在重传缓存中只占一个槽。原片交网用于准入，最近一次交网用于补发冷却。
/// 排队期间不改动最近包号。任一副本的肯定回报终止该片的补发资格。
#[derive(Clone, Copy, Default)]
struct Slot {
    original: Option<Time>,
    repairs: u8,
    latest: Option<Attempt>,
    queued: Option<Time>,
    received_at: Option<Time>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::media) enum Retry {
    Queued,
    Sent(Time),
}

impl Slot {
    fn retry(&self) -> Option<Retry> {
        if self.queued.is_some() {
            return Some(Retry::Queued);
        }
        let last = self.latest?;
        (last.kind == PacketKind::Retransmit).then_some(Retry::Sent(last.at))
    }
}

#[derive(Default)]
pub(in crate::media) struct Attempts {
    frames: BTreeMap<u32, Vec<Slot>>,
    high: Option<u32>,
    path_since: Option<Time>,
}

impl Attempts {
    pub(super) fn path_since(&self) -> Option<Time> {
        self.path_since
    }

    pub fn change_path(&mut self, now: Time) {
        self.path_since = Some(now);
        for slot in self.frames.values_mut().flatten() {
            slot.repairs = 0;
        }
    }

    /// PROGRESS 只表示数量。用本路径的原片签收逐个核对，排除纠错、
    /// 乱序、缺口和补发。未收的部分必须尚未交网或仍在报告前沿之后。
    pub fn confirmed_prefix(&self, frame: u32, count: usize, at: Time) -> bool {
        let Some((prefix, tail)) = self
            .frames
            .get(&frame)
            .and_then(|s| s.split_at_checked(count))
        else {
            return false;
        };
        !tail.is_empty()
            && prefix.last().and_then(|s| s.latest?.report) == Some((at, true))
            && prefix.iter().all(|slot| self.original_received(slot))
            && tail.iter().all(|s| {
                s.queued.is_none()
                    && s.latest.is_none_or(|p| {
                        p.kind == PacketKind::Media
                            && p.report.is_none()
                            && self.high.is_some_and(|high| newer(p.seq, high))
                    })
            })
    }

    fn original_received(&self, slot: &Slot) -> bool {
        slot.queued.is_none()
            && slot.latest.is_some_and(|packet| {
                packet.kind == PacketKind::Media
                    && self.path_since.is_none_or(|at| packet.at > at)
                    && matches!(packet.report, Some((_, true)))
            })
    }

    /// 结算可以来自纠错。只有本路径每一片原件都实际签收，才能核对纯原片的交付时间。
    pub fn originals_delivered(&self, frame: u32) -> bool {
        self.frames.get(&frame).is_some_and(|slots| {
            !slots.is_empty() && slots.iter().all(|slot| self.original_received(slot))
        })
    }

    pub fn publish(&mut self, frame: u32, count: usize) {
        self.frames.insert(frame, vec![Slot::default(); count]);
    }

    pub fn forget(&mut self, frame: u32) {
        self.frames.remove(&frame);
    }

    fn slot(&self, (frame, index): Fragment) -> Option<&Slot> {
        self.frames.get(&frame)?.get(usize::from(index))
    }

    fn slot_mut(&mut self, (frame, index): Fragment) -> Option<&mut Slot> {
        self.frames.get_mut(&frame)?.get_mut(usize::from(index))
    }

    pub fn first(&self, frame: u32) -> Option<Time> {
        self.frames
            .get(&frame)?
            .iter()
            .filter_map(|s| s.original)
            .min()
    }

    pub fn last_complete(&self, frame: u32) -> Option<Time> {
        self.frames
            .get(&frame)?
            .iter()
            .try_fold(Time::ZERO, |last, s| Some(last.max(s.original?)))
    }

    /// 只有尚未被报告覆盖的尾部才有等待依据。只用该帧已确认的原始发送，
    /// 收到副本的时刻不能用来反推原片的耗时。
    pub fn tail_wait(&self, id: Fragment) -> Option<u64> {
        let last = self.slot(id)?.latest?;
        if !newer(last.seq, self.high?) {
            return None;
        }
        let mut waits = self.frames.get(&id.0)?.iter().filter_map(|slot| {
            let attempt = slot.latest?;
            let (at, true) = attempt.report? else {
                return None;
            };
            (attempt.kind == PacketKind::Media && self.path_since.is_none_or(|t| attempt.at > t))
                .then(|| at.since(attempt.at))
        });
        // 同帧内只保留已观察的范围。单个样本没有额外裕量。
        let first = waits.next()?;
        let (low, high) = waits.fold((first, first), |(lo, hi), age| (lo.min(age), hi.max(age)));
        Some(high.saturating_add(high - low))
    }

    /// 只在两次补发均已交网、最后一份副本仍在报告范围之外时才有等待的依据。
    pub fn repeated_unreported(&self, id: Fragment) -> bool {
        self.slot(id).is_some_and(|s| {
            s.repairs >= 2
                && s.latest.is_some_and(|p| {
                    p.kind == PacketKind::Retransmit
                        && p.report.is_none()
                        && self.high.is_some_and(|h| newer(p.seq, h))
                        && self.path_since.is_none_or(|t| p.at > t)
                })
        })
    }

    pub fn after_frontier(&self, seq: u32) -> bool {
        self.high.is_none_or(|old| newer(seq, old))
    }

    pub fn beyond_report(&self, id: Fragment) -> bool {
        self.slot(id)
            .and_then(|s| s.latest)
            .zip(self.high)
            .is_some_and(|(attempt, high)| {
                attempt.kind == PacketKind::Media && newer(attempt.seq, high)
            })
    }

    pub fn received(&self, id: Fragment) -> bool {
        self.slot(id).is_some_and(|s| s.received_at.is_some())
    }

    pub fn latest(&self, id: Fragment) -> Option<Time> {
        Some(self.slot(id)?.latest?.at)
    }

    pub fn queued_since(&self, id: Fragment) -> Option<Time> {
        self.slot(id)?.queued
    }

    pub fn cancel(&mut self, id: Fragment) {
        if let Some(slot) = self.slot_mut(id) {
            slot.queued = None;
        }
    }

    pub fn queue(&mut self, id: Fragment, at: Time) {
        if let Some(slot) = self.slot_mut(id) {
            slot.queued.get_or_insert(at);
        }
    }

    pub fn retry(&self, id: Fragment) -> Option<Retry> {
        self.slot(id)?.retry()
    }

    pub fn retries(&self, frame: u32) -> impl Iterator<Item = Option<Time>> + '_ {
        self.frames
            .get(&frame)
            .into_iter()
            .flatten()
            .filter_map(Slot::retry)
            .map(|r| match r {
                Retry::Queued => None,
                Retry::Sent(at) => Some(at),
            })
    }

    pub fn sent(&mut self, id: Fragment, packet: SentPacket) {
        let Some(slot) = self.slot_mut(id) else {
            return;
        };
        if packet.kind == PacketKind::Media {
            slot.original.get_or_insert(packet.send_time);
        } else {
            slot.repairs = slot.repairs.saturating_add(1);
            slot.queued = None;
        }
        slot.latest = Some(Attempt {
            seq: packet.seq,
            at: packet.send_time,
            kind: packet.kind,
            report: None,
        });
    }

    pub fn reported(&mut self, now: Time, id: Option<Fragment>, result: &PacketResult) {
        let seq = result.sent.seq;
        if self.after_frontier(seq) {
            self.high = Some(seq);
        }
        let Some(slot) = id.and_then(|key| self.slot_mut(key)) else {
            return;
        };
        let received = result.recv_time.is_some();
        if received {
            slot.received_at.get_or_insert(now);
            if cfg!(feature = "h264-retract-queued") {
                slot.queued = None;
            }
        }
        // 旧副本的回报可以证明内容已到，不能改变新副本的覆盖状态。
        if let Some(last) = slot.latest.as_mut().filter(|a| a.seq == seq) {
            last.report = Some((now, received));
        }
    }

    #[cfg(feature = "network-trace")]
    pub fn evidence(&self, id: Fragment) -> Option<Evidence> {
        let a = self.slot(id)?.latest?;
        Some(Evidence {
            seq: a.seq,
            at: a.at,
            kind: a.kind,
            high: self.high,
            coverage: a.coverage(self.high),
            reported_at: a.report.map(|(at, _)| at),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_wait_needs_two_submissions_and_ends_at_report_or_route_change() {
        let packet = |seq| SentPacket {
            seq,
            send_time: Time(u64::from(seq)),
            size: 1200,
            kind: PacketKind::Retransmit,
            frame: Some(18),
        };
        let mut a = Attempts::default();
        let id = (18, 0);
        a.publish(18, 1);
        a.high = Some(9);
        a.sent(id, packet(10));
        assert!(!a.repeated_unreported(id));
        a.sent(id, packet(11));
        assert!(a.repeated_unreported(id));
        a.reported(
            Time(12),
            Some(id),
            &PacketResult {
                sent: packet(11),
                recv_time: None,
            },
        );
        assert!(!a.repeated_unreported(id));
        a.sent(id, packet(14));
        assert!(a.repeated_unreported(id));
        a.change_path(Time(15));
        assert!(!a.repeated_unreported(id));
        a.sent(id, packet(16));
        assert!(!a.repeated_unreported(id));
    }
}
