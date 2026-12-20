//! 低码率时，单帧可能永远不足一份测量。用签收完整的连续原片组成
//! 不重叠的窗口。只恢复已交付的速率，不授予大帧突发或静止恢复资格。
use super::{Span, Time, KEEP_US, MIN_ARRIVED_TO_RAISE, MIN_LENGTH, MIN_SPAN_US};
use crate::cc::report::{PacketKind, PacketResult, DELTA_UNIT_US};
use std::collections::BTreeMap;

/// 只计紧随单原片且在同份回报中到达的一片校验。实机逐包取时。
/// 原片不齐、探测、重发或报告边界都不能推断额外字节。
pub(super) fn observe_parity(frames: &mut BTreeMap<u32, Span>, packets: &[PacketResult]) {
    for pair in packets.windows(2) {
        let [original, parity] = pair else { continue };
        let (Some(frame), Some(arrived), Some(extra)) =
            (original.sent.frame, original.recv_time, parity.recv_time)
        else {
            continue;
        };
        if original.sent.kind != PacketKind::Media
            || parity.sent.kind != PacketKind::Media
            || parity.sent.frame.is_some()
            || original.sent.seq.wrapping_add(1) != parity.sent.seq
            || original.sent.send_time > parity.sent.send_time
            || extra <= arrived
        {
            continue;
        }
        if let Some(span) = frames.get_mut(&frame) {
            if span.known_total.is_some_and(|n| n.get() == 1)
                && span.first_send == Some(original.sent.send_time)
                && span.first_recv == Some(arrived)
            {
                span.parity = Some((parity.sent.send_time, extra, parity.sent.size));
            }
        }
    }
}

#[derive(Debug, Copy, Clone)]
pub(super) struct Group {
    first: Time,
    first_recv: Time,
    last: Time,
    last_recv: Time,
    frame: u32,
    count: u32,
    // 以首个交网和抵达的包为时钟起点，二者各自扣去起点包。
    sent_head: u64,
    recv_head: u64,
    bytes: u64,
    parity: u64,
    pending: Option<(Time, Time, u32)>,
}

impl Group {
    pub(super) fn push(
        slot: &mut Option<Self>,
        now: Time,
        frame: u32,
        span: &Span,
    ) -> Option<Self> {
        let prev = slot.take();
        if span.known_total?.get() != span.arrived
            || span.arrived != span.sent
            || span.sent_bytes >= MIN_LENGTH
            || span.sent_bytes == 0
        {
            return None;
        }
        let first = span.first_send?;
        let first_recv = span.first_recv?;
        if now.since(first) >= KEEP_US {
            return None;
        }
        let mut group = prev
            .filter(|g| {
                g.frame.wrapping_add(1) == frame
                    && g.last < first
                    && g.last_recv < first_recv
                    && now.since(g.first) < KEEP_US
            })
            .unwrap_or(Self {
                first,
                first_recv,
                last: first,
                last_recv: first_recv,
                frame,
                count: 0,
                sent_head: u64::from(span.first_sent_size),
                recv_head: span.first_size,
                bytes: 0,
                parity: 0,
                pending: None,
            });
        // 下一帧原片到达后才有封闭区间，末帧校验从不进入分子。
        if let Some((sent, arrived, size)) = group.pending {
            if group.last <= sent
                && sent < first
                && group.last_recv < arrived
                && arrived < first_recv
            {
                group.parity = group.parity.saturating_add(u64::from(size));
            }
        }
        group.pending = span.parity;
        group.frame = frame;
        group.last = span.last_send?;
        group.last_recv = span.last_recv?;
        group.count += 1;
        group.bytes = group.bytes.saturating_add(span.sent_bytes);
        if group.count < MIN_ARRIVED_TO_RAISE || group.bytes < MIN_LENGTH {
            *slot = Some(group);
            return None;
        }
        Some(group)
    }

    pub(super) fn note(&self, rate: u64, capacity: u64) -> String {
        format!(
            "连续小帧 {}–{}，原片 {} B 校验 {} B，发 {} µs 收 {} µs，实测下界 {} bps，容量 {} bps",
            self.frame.wrapping_sub(self.count - 1),
            self.frame,
            self.bytes,
            self.parity,
            self.last.since(self.first),
            self.last_recv.since(self.first_recv),
            rate.saturating_mul(8),
            capacity
        )
    }

    pub(super) fn lower_bound(&self) -> Option<u64> {
        let tx = self.last.since(self.first);
        let rx = self.last_recv.since(self.first_recv);
        if tx < MIN_SPAN_US || rx < MIN_SPAN_US {
            return None;
        }
        let wire = self.bytes.saturating_add(self.parity);
        let sent = (wire - self.sent_head).saturating_mul(1_000_000) / tx;
        let received =
            (wire - self.recv_head).saturating_mul(1_000_000) / rx.saturating_add(DELTA_UNIT_US);
        Some(sent.min(received))
    }
}
