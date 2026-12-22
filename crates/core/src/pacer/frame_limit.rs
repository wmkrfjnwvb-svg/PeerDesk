//! 仅给选中的原片与初发校验片加上限。修复、探测和其他帧沿用原有速率。
use super::{Outgoing, Pacer, PacketKind};

#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameLimit {
    pub frame: u32,
    pub head_bytes: u64,
    pub head_bps: u64,
    pub tail_bps: u64,
}

impl FrameLimit {
    fn applies(&self, p: &Outgoing) -> bool {
        p.kind == PacketKind::Media && p.fragment.is_some_and(|(id, _)| id == self.frame)
    }
}

impl Pacer {
    // 本批最多花一个桶。尾部不足一桶就回到正常速度，不能让下一帧或补包借用试发额度。
    pub(crate) fn can_trial(&self, frame: u32, rate: u64) -> bool {
        if self.limit.is_some() || !self.probes.is_empty() {
            return false;
        }
        let mut need = Self::burst_bytes(rate);
        for packet in &self.queue {
            if packet.kind != PacketKind::Media
                || packet.flags & crate::media::FLAG_PARITY != 0
                || packet.fragment.is_none_or(|(id, _)| id != frame)
            {
                return false;
            }
            need = need.saturating_sub(i64::try_from(packet.body.len()).unwrap_or(i64::MAX));
            if need <= 0 {
                return true;
            }
        }
        false
    }

    pub(crate) fn limited_frame(&self) -> Option<u32> {
        self.limit.map(|limit| limit.frame)
    }

    pub(crate) fn limit_frame(&mut self, limit: Option<FrameLimit>) {
        self.limit = limit;
    }

    pub(super) fn limited_rate(&self, normal: u64) -> u64 {
        let Some(limit) = self
            .limit
            .filter(|l| self.queue.front().is_some_and(|p| l.applies(p)))
        else {
            return normal;
        };
        let cap = if limit.head_bytes == 0 {
            limit.tail_bps
        } else {
            limit.head_bps
        };
        normal.min(cap.max(1))
    }

    // 一批只使用一个速率。越过分段边界或切换修复与原片时重新计算，不清空令牌债务。
    pub(super) fn rate_boundary(&mut self, sent: &Outgoing) -> bool {
        let Some(limit) = &mut self.limit else {
            return false;
        };
        let applies = limit.applies(sent);
        if applies && limit.head_bytes != 0 {
            limit.head_bytes = limit.head_bytes.saturating_sub(sent.body_bytes());
            if limit.head_bytes == 0 {
                return true;
            }
        }
        self.queue
            .front()
            .is_some_and(|next| applies != limit.applies(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Time;

    #[test]
    fn trial_requires_a_full_bucket_of_matching_originals() {
        let mut pacer = Pacer::new(Time::ZERO);
        let packet = || Outgoing {
            flags: 0,
            kind: PacketKind::Media,
            fragment: Some((7, 0)),
            body: vec![0; 1200],
        };
        let bps = 1_500_000;
        pacer.push(vec![packet(), packet(), packet()]);
        assert!(!pacer.can_trial(7, bps));
        pacer.push(vec![packet()]);
        assert!(pacer.can_trial(7, bps));
        assert!(!pacer.can_trial(8, bps));
        pacer.queue[2].flags = crate::media::FLAG_PARITY;
        assert!(!pacer.can_trial(7, bps));
        pacer.queue[2].flags = 0;
        pacer.queue[2].kind = PacketKind::Retransmit;
        assert!(!pacer.can_trial(7, bps));
        pacer.queue[2].kind = PacketKind::Media;
        pacer.push(vec![Outgoing {
            fragment: Some((8, 0)),
            ..packet()
        }]);
        assert!(pacer.can_trial(7, bps));
        let batch = pacer.dispatch(Time::ZERO, bps);
        assert_eq!(batch.packets.len(), 4);
        assert!(batch.credit.after <= 0);
        assert!(!pacer.can_trial(7, bps));
    }
}
