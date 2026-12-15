//! 反馈对发送队列的影响。只有仲裁决定撤销和插入顺序，节奏器持有队列和令牌。

use super::{MediaSender, Outgoing, PacketKind};
use crate::pacer::Pacer;
use std::collections::BTreeSet;

/// 已验证的反馈。阶段快照的独立判定不改变这里的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum FeedbackEffect {
    /// 已经消费网络样本，携带修复模块批准的补片，允许为空。
    Network(Vec<Outgoing>),
    /// 仅更新帧结算，不新增网络样本或重传。
    DeliveryOnly,
    /// 不影响发送队列。
    StageOnly,
}

impl FeedbackEffect {
    /// 供日志按原始批准结果记录，空批次仍对应一次网络反馈。
    #[must_use]
    pub fn network(&self) -> Option<&[Outgoing]> {
        match self {
            Self::Network(batch) => Some(batch),
            Self::DeliveryOnly | Self::StageOnly => None,
        }
    }

    /// 以当前在途帧为准。审批到入队之间可能已经收到更新的确认。
    pub fn apply(self, sender: &MediaSender, pacer: &mut Pacer) {
        let approved = match self {
            Self::StageOnly => return,
            Self::DeliveryOnly => None,
            Self::Network(batch) => Some(batch),
        };
        // 已有预留保留原次序。重复投递的同一批审批不能再插队或重复占用额度。
        let mut queued = BTreeSet::new();
        let mut unique = |packet: &Outgoing| {
            sender.wanted(packet)
                && (packet.kind != PacketKind::Retransmit
                    || packet.fragment.is_none_or(|id| queued.insert(id)))
        };
        pacer.retain(&mut unique);
        if let Some(mut batch) = approved {
            batch.retain(unique);
            pacer.push_front(batch);
        }
    }
}
