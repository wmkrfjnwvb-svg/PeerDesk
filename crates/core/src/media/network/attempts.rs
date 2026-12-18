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
    pub fn change_path(&mut self, now: Time) {
        self.path_since = Some(now);
    }

    /// 结算可以来自纠错。只有本路径每一片原件都实际签收，才能核对纯原片的交付时间。
    pub fn originals_delivered(&self, frame: u32) -> bool {
        self.frames.get(&frame).is_some_and(|slots| {
            !slots.is_empty()
                && slots.iter().all(|slot| {
                    slot.retry().is_none()
                        && slot.latest.is_some_and(|packet| {
                            packet.kind == PacketKind::Media
                                && self.path_since.is_none_or(|at| packet.at > at)
                                && matches!(packet.report, Some((_, true)))
                        })
                })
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
            (attempt.kind == PacketKind::Media).then(|| at.since(attempt.at))
        });
        // 同帧内只保留已观察的范围。单个样本没有额外裕量。
        let first = waits.next()?;
        let (low, high) = waits.fold((first, first), |(lo, hi), age| (lo.min(age), hi.max(age)));
        Some(high.saturating_add(high - low))
    }

    /// 只为本轮仍然连续推进的原片算一次。需要全部交网、没有重传、没有已知缺口。
    /// 不能用一批到达的首个回报推断持续推进。末尾尚未被覆盖，等到同一帧已观察到的最大回报间隔再加一次实测波动。
    pub fn advancing_tail(&self, frame: u32, now: Time) -> Option<u64> {
        let mut low = u64::MAX;
        let mut high = 0;
        let mut previous = false;
        let mut fresh = false;
        let mut tail = false;
        for slot in self.frames.get(&frame)? {
            let packet = slot.latest?;
            if slot.retry().is_some() {
                return None;
            }
            if self.after_frontier(packet.seq) {
                tail = true;
                continue;
            }
            let (when, true) = packet.report? else {
                return None;
            };
            if tail {
                return None;
            }
            previous |= when < now;
            fresh |= when == now;
            let elapsed = when.since(packet.at);
            low = low.min(elapsed);
            high = high.max(elapsed);
        }
        // retry_after 比较严格小于，右端的微秒也属于本次回报的覆盖范围。
        (previous && fresh && tail).then(|| high.saturating_add(high - low).saturating_add(1))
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
