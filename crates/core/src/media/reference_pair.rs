//! 单原片且只有一个校验片的 H.264 增量帧。接收端没拿到帧头时，
//! 发送端仍知道它依赖哪一帧。按实际出队序号对账，不能假设两包连续。
use super::{MediaSender, Time, WHOLE_FRAME};
use crate::cc::report::{PacketKind, PacketResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Queued,
    Sent(u32),
    Missing,
}

#[derive(Debug, Clone)]
pub(super) struct ReferencePair {
    parent: u32,
    copies: [Delivery; 2],
}

impl ReferencePair {
    pub(super) const fn new(parent: u32) -> Self {
        Self {
            parent,
            copies: [Delivery::Queued; 2],
        }
    }

    pub(super) fn sent(&mut self, seq: u32, parity: bool) {
        let [data, repair] = &mut self.copies;
        let copy = if parity { repair } else { data };
        *copy = Delivery::Sent(seq);
    }

    fn mark_gap(&mut self, seq: u32) -> bool {
        for copy in &mut self.copies {
            if *copy == Delivery::Sent(seq) {
                *copy = Delivery::Missing;
                return true;
            }
        }
        false
    }

    fn lost(&self) -> bool {
        self.copies == [Delivery::Missing; 2]
    }
}

impl MediaSender {
    pub(super) fn record_pair_gaps(&mut self, results: &[PacketResult]) {
        // SendHistory 每个序号只结算一次。只看原片与校验，排除探测和重传。
        for p in results {
            if p.sent.kind == PacketKind::Media && p.recv_time.is_none() {
                for pair in self.recent.iter_mut().rev().filter_map(|k| k.pair.as_mut()) {
                    if pair.mark_gap(p.sent.seq) {
                        break;
                    }
                }
            }
        }
    }

    /// 只改一次单包请求的先后次序，下一次请求照常补子帧。
    pub(super) fn prioritize_reference(&self, now: Time, floor: u32, requests: &mut [(u32, u16)]) {
        let [(child, WHOLE_FRAME)] = requests else {
            return;
        };
        let Some(parent) = self.missing_pair(*child).map(|p| p.parent) else {
            return;
        };
        if floor.checked_add(1) != Some(parent)
            || parent <= self.last_key
            || self.resent.contains_key(&(parent, 0))
            || self.missing_pair(parent).is_none()
        {
            return;
        }
        let sent = self
            .recent
            .iter()
            .find(|k| k.frame == parent)
            .and_then(|k| k.sent.first().copied().flatten());
        if sent.is_some_and(|at| now.since(at) >= self.resend_after_us()) {
            *child = parent;
        }
    }

    fn missing_pair(&self, frame: u32) -> Option<&ReferencePair> {
        if !self.unacked.iter().any(|(id, _, _)| *id == frame) {
            return None;
        }
        self.recent
            .iter()
            .find(|k| k.frame == frame)?
            .pair
            .as_ref()
            .filter(|pair| pair.lost())
    }
}
