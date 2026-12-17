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
}

/// 只归因同一帧被拆到两份报告造成的尾部排队。它既不能更新容量，也不能替代原片确认。
#[derive(Clone, Copy, Debug)]
pub(super) struct SplitTail {
    pub at: Time,
    pub frame: u32,
    pub floor_bps: u64,
    pub stretch_us: u64,
}

impl SplitTail {
    fn tail_packets(packets: &[super::PacketResult], frame: u32) -> Option<u32> {
        let mut tail = 0;
        for packet in packets {
            packet.recv_time?;
            if packet.sent.kind != super::PacketKind::Media {
                return None;
            }
            if let Some(id) = packet.sent.frame {
                if id != frame {
                    return None;
                }
                tail += 1;
            }
        }
        Some(tail)
    }

    /// 整帧必须在最后一次切路或缺失之后交网。不能用新路径到达的尾片续期旧前缀。
    fn complete_on_path(span: &Span, proof_after: Option<Time>) -> bool {
        span.input == super::FrameInput::SlowRefinement
            && span.first_send > proof_after
            && span
                .known_total
                .is_some_and(|total| total.get() == span.arrived)
            && span.arrived >= super::MIN_ARRIVED_TO_RAISE
    }

    pub(super) fn measured(
        closed: &super::ClosedFrames,
        packets: &[super::PacketResult],
        jitter_us: u64,
        proof_after: Option<Time>,
    ) -> Option<Self> {
        let [(frame, span)] = closed.spans.as_slice() else {
            return None;
        };
        if !Self::complete_on_path(span, proof_after) {
            return None;
        }
        let tail = Self::tail_packets(packets, *frame)?;
        if tail == 0 || tail >= span.arrived {
            return None;
        }
        let rates = Rates::measure(span)?;
        let uncertainty = jitter_us.saturating_mul(super::JITTER_TIMES);
        Some(Self {
            at: closed.at,
            frame: *frame,
            floor_bps: rates
                .delivery_floor(span.received, uncertainty)?
                .saturating_mul(8),
            stretch_us: rates.stretch().saturating_sub(uncertainty),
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
        Sample::AtLeast(_) if independent && span.arrived == span.sent => (
            rates.delivery_floor(span.received, uncertainty_us)?,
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

#[cfg(test)]
mod tests {
    use super::{Span, SplitTail, Time};
    use crate::estimator::FrameInput;
    use crate::framecc::MIN_ARRIVED_TO_RAISE;
    use std::num::NonZeroU32;

    #[test]
    fn the_first_packet_must_follow_the_reset_but_the_minimum_sample_is_enough() {
        let mut span = Span {
            input: FrameInput::SlowRefinement,
            first_send: Some(Time(10)),
            arrived: MIN_ARRIVED_TO_RAISE,
            known_total: NonZeroU32::new(MIN_ARRIVED_TO_RAISE),
            ..Span::default()
        };
        assert!(SplitTail::complete_on_path(&span, Some(Time(9))));
        assert!(!SplitTail::complete_on_path(&span, Some(Time(10))));
        span.arrived -= 1;
        span.known_total = NonZeroU32::new(span.arrived);
        assert!(!SplitTail::complete_on_path(&span, Some(Time(9))));
    }
}
