//! 已发的小帧能否独立复核带宽。每个批次和每个帧号至多一次，既不发包也不合并反馈时钟。
use super::*;
use crate::cc::report::{PacketResult, DELTA_UNIT_US};
use crate::framecc::{MIN_LENGTH, MIN_SPAN_US};

/// 沿用纠错间隔实验的三次独立观测。单个批次内有几个间隔都不增加次数。
const FRAMES: u32 = 3;

#[derive(Default)]
pub(super) struct Window {
    budget: Option<(Time, u64)>,
    eligible: Option<u32>,
    armed: Option<u32>,
    pending: Option<Triplet>,
    run: Option<Run>,
}

struct Triplet {
    frame: u32,
    first: SentPacket,
    observed: [Option<PacketResult>; 3],
}

struct Run {
    last: Time,
    target: u64,
    count: u32,
    lowest: u64,
}

impl Window {
    pub(super) fn started(&mut self, at: Time, before_queue: u64) {
        self.budget = Some((at, before_queue));
    }

    pub(super) fn published(
        &mut self,
        job: &FrameJob,
        bytes: usize,
        originals: usize,
        enabled: bool,
    ) {
        let budget = self.budget.take();
        if !enabled || originals >= 3 {
            *self = Self::default();
            return;
        }
        let paid = budget.is_some_and(|(started, before)| {
            started == job.started
                && before > 0
                && (bytes as u64).saturating_mul(1000)
                    >= before.saturating_mul(NEAR_BUDGET_PERMILLE as u64)
        });
        self.eligible = (originals == 2 && paid).then_some(job.frame_id);
    }

    /// 节奏器一次取出三包。这里没有记录发包时间，下一次实际交网才有发送记录。
    pub(super) fn dispatch(&mut self, batch: &[Outgoing]) {
        self.armed = None;
        let (Some(frame), [a, b, c]) = (self.eligible, batch) else {
            return;
        };
        if batch.iter().all(|p| p.kind == PacketKind::Media)
            && a.fragment == Some((frame, 0))
            && b.fragment == Some((frame, 1))
            && c.fragment == Some((frame, 0))
            && (a.flags | b.flags) & FLAG_PARITY == 0
            && c.flags & FLAG_PARITY != 0
        {
            self.armed = self.eligible.take();
        }
    }

    pub(super) fn sent(&mut self, packet: SentPacket) {
        let Some(frame) = self.armed.take() else {
            return;
        };
        if packet.frame == Some(frame) {
            // 新候选已经发出，不能再拿前一帧迟到的报告补足本组。
            self.pending = Some(Triplet {
                frame,
                first: packet,
                observed: [None; 3],
            });
        }
    }

    /// 只用发送历史去重后的结果。压力超过应用受限时限、基础码率变化或组内丢包都要重新取证。
    pub(super) fn resolved(
        &mut self,
        now: Time,
        packets: &[PacketResult],
        target: u64,
    ) -> Option<u64> {
        let current = self.pending.as_mut()?;
        if now.since(current.first.send_time) >= APP_LIMITED_AFTER_US {
            self.pending = None;
            self.run = None;
            return None;
        }
        for packet in packets {
            let offset = packet.sent.seq.wrapping_sub(current.first.seq) as usize;
            if let Some(slot) = current.observed.get_mut(offset) {
                *slot = Some(*packet);
            }
        }
        let [Some(a), Some(b), Some(c)] = current.observed else {
            return None;
        };
        let frame = current.frame;
        self.pending = None;
        let Some(bps) = rate(frame, a, b, c) else {
            self.run = None;
            return None;
        };
        let sent = a.sent.send_time;
        let mut run = self
            .run
            .take()
            .filter(|r| {
                r.target == target && sent > r.last && sent.since(r.last) < APP_LIMITED_AFTER_US
            })
            .unwrap_or(Run {
                last: sent,
                target,
                count: 0,
                lowest: bps,
            });
        run.count += 1;
        run.lowest = run.lowest.min(bps);
        run.last = sent;
        if run.count == FRAMES {
            return Some(run.lowest);
        }
        self.run = Some(run);
        None
    }
}

/// 两个独立间隔取慢者。按发送和接收中较长的跨度计算，接收端多留一个报告刻度。
fn rate(frame: u32, a: PacketResult, b: PacketResult, c: PacketResult) -> Option<u64> {
    if [a, b, c].iter().any(|p| p.sent.kind != PacketKind::Media)
        || a.sent.frame != Some(frame)
        || b.sent.frame != Some(frame)
        || c.sent.frame.is_some()
        || [a, b, c]
            .iter()
            .map(|p| u64::from(p.sent.size))
            .sum::<u64>()
            < MIN_LENGTH
    {
        return None;
    }
    let (x, y, z) = (a.recv_time?, b.recv_time?, c.recv_time?);
    if x >= y || y >= z || z.since(x) < MIN_SPAN_US {
        return None;
    }
    let interval = |p: PacketResult, prev: Time, recv: u64| {
        let us = p
            .sent
            .send_time
            .since(prev)
            .max(recv.saturating_add(DELTA_UNIT_US));
        u64::from(p.sent.size) * 8_000_000 / us
    };
    Some(interval(b, a.sent.send_time, y.since(x)).min(interval(c, b.sent.send_time, z.since(y))))
}
