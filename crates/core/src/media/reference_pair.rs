//! 只用本轮同时结算的缺口，不能用历史报告推断当前仍缺帧。
//! 单原片、单校验的 H.264 增量帧按实际出队序号对账，两包不一定连续。
use super::{Kept, MediaSender, Time, WHOLE_FRAME};
use crate::cc::report::{PacketKind, PacketResult};

#[derive(Debug, Clone)]
pub(super) struct ReferencePair {
    parent: u32,
    data: Option<u32>,
    repair: Option<u32>,
}

impl ReferencePair {
    pub(super) const fn new(parent: u32) -> Self {
        Self {
            parent,
            data: None,
            repair: None,
        }
    }

    pub(super) fn sent(&mut self, seq: u32, parity: bool) {
        if parity {
            self.repair = Some(seq);
        } else {
            self.data = Some(seq);
        }
    }

    fn missing_in(&self, report: &[PacketResult]) -> bool {
        let gap = |seq| {
            report.iter().any(|p| {
                p.sent.seq == seq && p.sent.kind == PacketKind::Media && p.recv_time.is_none()
            })
        };
        self.data.is_some_and(gap) && self.repair.is_some_and(gap)
    }
}

impl MediaSender {
    /// 只改一次单包请求的先后次序，下一次请求照常补子帧。
    pub(super) fn prioritize_reference(
        &self,
        now: Time,
        floor: u32,
        requests: &mut [(u32, u16)],
        report: &[PacketResult],
    ) {
        let [(child, WHOLE_FRAME)] = requests else {
            return;
        };
        let Some((_, pair)) = self.missing_pair(*child, report) else {
            return;
        };
        let id = pair.parent;
        if floor.checked_add(1) != Some(id)
            || id <= self.last_key
            || self.resent.contains_key(&(id, 0))
        {
            return;
        }
        let Some((parent, _)) = self.missing_pair(id, report) else {
            return;
        };
        if self.projected_age(now, parent) >= self.cfg.deadline_us {
            return;
        }
        let sent = parent.sent.first().copied().flatten();
        if sent.is_some_and(|at| now.since(at) >= self.resend_after_us()) {
            *child = id;
        }
    }

    fn missing_pair(&self, frame: u32, report: &[PacketResult]) -> Option<(&Kept, &ReferencePair)> {
        if !self.unacked.iter().any(|(id, _, _)| *id == frame) {
            return None;
        }
        let kept = self.recent.iter().find(|k| k.frame == frame)?;
        let pair = kept.pair.as_ref().filter(|p| p.missing_in(report))?;
        Some((kept, pair))
    }
}
