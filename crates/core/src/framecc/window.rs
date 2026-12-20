//! 只从原片收发记录计算速率。发送跨度不够时，接收端仍能测量，发送端没有独立量尺。
use super::{FrameEvidence, FrameObservation, Sample, Span, Time, MIN_LENGTH, PACER_TICK_US};

#[derive(Clone, Copy)]
pub(super) struct Rates {
    pub send_us: u64,
    pub recv_us: u64,
    pub received: u64,
    /// 总交网量（不含首片）除以实际发送跨度，丢包不能减少已发负载。
    pub offered: Option<u64>,
    /// 已达字节除以整帧发送跨度，保留给旧控制和探测下界。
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
            offered: (send_us >= PACER_TICK_US).then(|| {
                span.sent_bytes
                    .saturating_sub(u64::from(span.first_sent_size))
                    .saturating_mul(1_000_000)
                    / send_us
            }),
            over_full_span: (send_us >= PACER_TICK_US).then(|| bytes / send_us),
            matched_send: (arrived_us >= PACER_TICK_US).then(|| bytes / arrived_us),
        })
    }

    /// 收齐原片仍可能发生首尾压缩。按已有路径抖动范围估算较长的接收跨度，
    /// 与同组原片的交网实测取较小值。这里没有试发上限，也不改变原始收包速率。
    fn delivery_floor(self, bytes: u64, uncertainty_us: u64) -> Option<u64> {
        let span_us = self.recv_us.saturating_add(uncertainty_us);
        let delivered = bytes.saturating_mul(1_000_000).checked_div(span_us)?;
        Some(delivered.min(self.matched_send?))
    }

    pub fn stretch(self) -> u64 {
        self.recv_us.saturating_sub(self.send_us)
    }

    /// 仅报告同一组完整原片在收发两端都能证实的速率。对应用自限也适用。
    pub(super) fn lower_bound(
        self,
        span: &Span,
        frame: u32,
        at: Time,
        uncertainty_us: u64,
    ) -> Option<FrameObservation> {
        let rate = self.delivery_floor(span.received, uncertainty_us)?;
        Some(FrameObservation {
            frame,
            sent_at: span.last_arrived_send?,
            available_at: at,
            bps: rate.saturating_mul(8),
            kind: FrameEvidence::LowerBound,
        })
    }
}

/// 单批到达可用于评估风险或试发，但试发上限和出队令牌都不是交付证据。
pub(super) fn observation(
    span: &Span,
    frame: u32,
    at: Time,
    sample: Sample,
    uncertainty_us: u64,
) -> Option<FrameObservation> {
    let rates = Rates::measure(span)?;
    let sent_at = span.last_arrived_send?;
    let independent = rates.matched_send.is_some();
    let (rate, kind) = match sample {
        Sample::Capacity(_, _) if independent => (rates.received, FrameEvidence::Capacity),
        Sample::Capacity(_, _) => (rates.received, FrameEvidence::ReceiverOnly),
        Sample::AtLeast(_) if independent && span.arrived == span.sent => {
            return rates.lower_bound(span, frame, at, uncertainty_us)
        }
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

/// 试发值能否同时作为交付下界依赖同一帧的独立观测，按原始精度比较。
pub(super) fn trial_note(bytes_per_s: u64, observation: Option<FrameObservation>) -> String {
    let requested = bytes_per_s.saturating_mul(8);
    let trial = requested / 1000;
    match observation.filter(|s| s.kind == FrameEvidence::LowerBound) {
        Some(s) if s.bps >= requested => {
            format!("一帧收得和发得一样快（{trial} kbps），链路至少这么宽")
        }
        Some(s) => format!("试发上调（{trial} kbps），交付下界 {} kbps", s.bps / 1000),
        None => format!("试发上调（{trial} kbps），未证实独立下界"),
    }
}
