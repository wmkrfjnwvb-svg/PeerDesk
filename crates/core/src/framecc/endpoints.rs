//! 仅核对提速方向。保留两个边界，无需复制逐包历史。
use super::*;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Edges {
    last_seq: Option<u32>,
    second: Option<(Time, u64)>,
    previous: Option<Time>,
    tail_size: u64,
    unordered: bool,
}

impl Edges {
    pub(super) fn add(&mut self, packet: &PacketResult, arrived: u32, previous: Option<Time>) {
        let Some(at) = packet.recv_time else { return };
        self.unordered |= previous.is_some_and(|t| at <= t)
            || self
                .last_seq
                .is_some_and(|s| s.wrapping_add(1) != packet.sent.seq);
        self.last_seq = Some(packet.sent.seq);
        self.tail_size = u64::from(packet.sent.size);
        self.previous = previous;
        if arrived == 1 {
            self.second = Some((at, self.tail_size));
        }
    }
}

impl Span {
    /// 首个到达的包不占接收跨度。去首后还要再扣掉原第二个包。
    pub(super) fn endpoint_rates(&self) -> Option<(u64, u64)> {
        let edges = self.edges?;
        if edges.unordered
            || self.arrived < MIN_ARRIVED_TO_RAISE
            || self.arrived != self.known_total?.get()
            || self.last_send?.since(self.first_send?) >= PACER_TICK_US
        {
            return None;
        }
        let (second, bytes) = edges.second?;
        let rate = |removed: u64, span: u64| {
            self.received
                .checked_sub(removed)?
                .saturating_mul(1_000_000)
                .checked_div(span)
        };
        Some((
            rate(bytes, self.last_recv?.since(second))?,
            rate(edges.tail_size, edges.previous?.since(self.first_recv?))?,
        ))
    }
}

impl FrameCc {
    pub(super) fn conflicting_raise(&mut self, frame: u32, span: &Span, sample: Sample) -> bool {
        let Sample::AtLeast(rate) = sample else {
            return false;
        };
        let Some((suffix, prefix)) = span.endpoint_rates() else {
            return false;
        };
        let current = self.capacity_bps / 8;
        if rate <= current || suffix.min(prefix) > current {
            return false;
        }
        self.notes.push(format!(
            "帧 {frame} 同批升速暂不采用，整帧 {} bps，去首 {}、去尾 {}，当前 {}",
            rate.saturating_mul(8),
            suffix.saturating_mul(8),
            prefix.saturating_mul(8),
            self.capacity_bps
        ));
        true
    }
}
