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
