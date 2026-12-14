//! 原片交付速率只描述该帧的份额。这里仅核对交网和接收两个区间内的补片。
//! 不把它们算进原片总数、帧下界、丢包或编码预算。
use super::{PacketKind, PacketResult, Span, Time, KEEP_US};
use crate::cc::report::MAX_REPORT_PACKETS;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy)]
struct Delivery {
    known: Time,
    received: Time,
    seq: u32,
    bytes: u32,
}

#[derive(Debug, Default, Clone)]
pub(super) struct Service(VecDeque<Delivery>);

impl Service {
    /// SendHistory 已经按序号去重。只采用送达的校验和重传，超出历史窗口会保守少计。
    pub(super) fn observe(&mut self, now: Time, packets: &[PacketResult]) {
        while self.0.front().is_some_and(|p| now.since(p.known) > KEEP_US) {
            self.0.pop_front();
        }
        for packet in packets {
            let Some(received) = packet.recv_time else {
                continue;
            };
            let sent = packet.sent;
            if !matches!(
                (sent.kind, sent.frame),
                (PacketKind::Retransmit, _) | (PacketKind::Media, None)
            ) {
                continue;
            }
            if self.0.len() >= MAX_REPORT_PACKETS {
                self.0.pop_front();
            }
            self.0.push_back(Delivery {
                known: now,
                received,
                seq: sent.seq,
                bytes: sent.size,
            });
        }
    }

    pub(super) fn interleaved_bytes(&self, span: &Span) -> u64 {
        let (Some((first, last)), Some(start), Some(end)) =
            (span.sequence, span.first_recv, span.last_recv)
        else {
            return 0;
        };
        let width = last.wrapping_sub(first);
        if width <= span.sent.saturating_sub(1) || width > i32::MAX as u32 {
            return 0;
        }
        self.0
            .iter()
            .filter(|p| (1..width).contains(&p.seq.wrapping_sub(first)))
            .filter(|p| start < p.received && p.received <= end)
            .map(|p| u64::from(p.bytes))
            .sum()
    }
}
