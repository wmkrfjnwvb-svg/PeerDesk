//! 只从原片收发记录计算速率。发送跨度不够时，接收端仍能测量，发送端没有独立量尺。
use super::{FrameEvidence, FrameObservation, Sample, Span, Time, MIN_LENGTH, PACER_TICK_US};

#[derive(Clone, Copy)]
pub(super) struct Rates {
    pub send_us: u64,
    pub recv_us: u64,
    pub received: u64,
    /// 整帧发送窗口，包含丢失首尾片占用的时间。只供调速。
    pub over_full_span: Option<u64>,
    /// 确认到达的原片在发送端的跨度。只以这些原片验证交付。
    pub matched_send: Option<u64>,
}

impl Rates {
    pub fn measure(span: &Span) -> Option<Self> {
        let send_us = span.last_send?.since(span.first_send?);
        let recv_us = span.last_recv?.since(span.first_recv?);
        let length = span.received.saturating_add(span.first_size);
        if span.sent < 2 || length < MIN_LENGTH || recv_us == 0 || span.received == 0 {
            return None;
        }
        let bytes = span.received.saturating_mul(1_000_000);
        let arrived_us = span.last_arrived_send?.since(span.first_arrived_send?);
        Some(Self {
            send_us,
            recv_us,
            received: bytes / recv_us,
            over_full_span: (send_us >= PACER_TICK_US).then(|| bytes / send_us),
            matched_send: (arrived_us >= PACER_TICK_US).then(|| bytes / arrived_us),
        })
    }

    pub fn stretch(self) -> u64 {
        self.recv_us.saturating_sub(self.send_us)
    }
}

/// 单批到达可用于评估风险或试发，但试发上限和出队令牌都不是交付证据。
pub(super) fn observation(
    span: &Span,
    frame: u32,
    at: Time,
    sample: Sample,
) -> Option<FrameObservation> {
    let rates = Rates::measure(span)?;
    let sent_at = span.last_arrived_send?;
    let independent = rates.matched_send.is_some();
    let (rate, kind) = match sample {
        Sample::Capacity(_, _) if independent => (rates.received, FrameEvidence::Capacity),
        Sample::Capacity(_, _) => (rates.received, FrameEvidence::ReceiverOnly),
        Sample::AtLeast(_) if independent && span.arrived == span.sent => (
            rates.received.min(rates.matched_send?),
            FrameEvidence::LowerBound,
        ),
        Sample::AtLeast(_) => (rates.received, FrameEvidence::Unconfirmed),
        Sample::Probed(_) => return None,
    };
    Some(FrameObservation {
        frame,
        sent_at,
        available_at: at,
        bps: rate.saturating_mul(8),
        kind,
    })
}
