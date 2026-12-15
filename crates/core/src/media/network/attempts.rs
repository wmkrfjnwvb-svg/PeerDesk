//! 按分片保留最近一次实际交网身份。只读消费发送历史已核实的结果。
//! 包号覆盖不表示该帧已交付，缺口也不证明数据报最终丢失。
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::Time;
use std::collections::BTreeMap;

type Fragment = (u32, u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::media) enum Coverage {
    BeforeFirst,
    Ahead,
    Unreported,
    Gap,
    Received,
}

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

/// 生命周期跟随重传缓存。每片最多一个正向索引和一个待对账包号。
#[derive(Default)]
pub(super) struct Attempts {
    frames: BTreeMap<u32, Vec<Option<Attempt>>>,
    pending: BTreeMap<u32, Fragment>,
    high: Option<u32>,
}

impl Attempts {
    pub fn publish(&mut self, frame: u32, count: usize) {
        self.frames
            .entry(frame)
            .or_insert_with(|| vec![None; count]);
    }

    pub fn forget(&mut self, frame: u32) {
        if let Some(slots) = self.frames.remove(&frame) {
            for attempt in slots.into_iter().flatten() {
                self.pending.remove(&attempt.seq);
            }
        }
    }

    fn slot(&mut self, (frame, index): Fragment) -> Option<&mut Option<Attempt>> {
        self.frames.get_mut(&frame)?.get_mut(usize::from(index))
    }

    pub fn sent(&mut self, id: Fragment, packet: SentPacket) {
        let Some(slot) = self.slot(id) else { return };
        let previous = slot.replace(Attempt {
            seq: packet.seq,
            at: packet.send_time,
            kind: packet.kind,
            report: None,
        });
        if let Some(old) = previous {
            self.pending.remove(&old.seq);
        }
        self.pending.insert(packet.seq, id);
    }

    pub fn reported(&mut self, now: Time, results: &[PacketResult]) {
        for result in results {
            let seq = result.sent.seq;
            if self.high.is_none_or(|old| newer(seq, old)) {
                self.high = Some(seq);
            }
            // 旧尝试的报告仍能推进覆盖位置，只能写回同一次交网。
            if let Some(id) = self.pending.remove(&seq) {
                if let Some(Some(attempt)) = self.slot(id) {
                    attempt.report = Some((now, result.recv_time.is_some()));
                }
            }
        }
    }

    pub fn evidence(&self, (frame, index): Fragment) -> Option<Evidence> {
        let a = self.frames.get(&frame)?.get(usize::from(index))?.as_ref()?;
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
