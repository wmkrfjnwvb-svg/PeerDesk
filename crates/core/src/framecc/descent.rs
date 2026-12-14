//! 降档只消费已分类的样本和测量条件。原片记录与交付记录都由外层维护。
use super::{Span, DECISIVE_STRETCH_US, DROP_PERMILLE, JUMP_AFTER, PACER_TICK_US, SMOOTH_PERMILLE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Timing {
    Independent,
    Batch,
    Compressed,
}

impl Timing {
    pub(super) fn of(span: &Span, jitter_us: u64) -> Self {
        let (Some(first), Some(last), Some(start), Some(end)) = (
            span.first_send,
            span.last_send,
            span.first_recv,
            span.last_recv,
        ) else {
            return Self::Independent;
        };
        if span.lost > 0 || last.since(first) >= PACER_TICK_US {
            Self::Independent
        } else if end.since(start) <= jitter_us {
            Self::Compressed
        } else {
            Self::Batch
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Descent {
    pub(super) lows: u32,
    unconfirmed_peak: bool,
}

impl Descent {
    pub(super) fn restart(&mut self, compressed_rise: bool) {
        self.lows = 0;
        self.unconfirmed_peak = compressed_rise;
    }

    pub(super) fn next_reaches_jump(&self) -> bool {
        self.lows.saturating_add(1) >= JUMP_AFTER
    }

    pub(super) fn update(
        &mut self,
        current: u64,
        measured: u64,
        stretch_us: u64,
        samples: u64,
        timing: Timing,
    ) -> u64 {
        let low = measured.saturating_mul(1000) < current.saturating_mul(DROP_PERMILLE);
        self.lows = if low { self.lows.saturating_add(1) } else { 0 };
        self.unconfirmed_peak &= low && timing == Timing::Batch;
        // 同批、无丢包的低样本仍然降速。峰值也只靠短跨度上调时，下一次低样本再直接接管。
        if self.lows >= JUMP_AFTER && !(self.lows == JUMP_AFTER && self.unconfirmed_peak) {
            return measured;
        }
        let stretched = stretch_us.saturating_mul(1000) / DECISIVE_STRETCH_US;
        let weight = SMOOTH_PERMILLE.max(1000 / samples).max(stretched).min(1000);
        let keep = current.saturating_mul(1000 - weight);
        keep.saturating_add(measured.saturating_mul(weight)) / 1000
    }
}
