//! 降档只消费已分类的样本和测量条件。原片记录与交付记录都由外层维护。
use super::{
    Span, Time, DECISIVE_STRETCH_US, DROP_PERMILLE, JUMP_AFTER, PACER_TICK_US, SMOOTH_PERMILLE,
};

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
    first_low_at: Option<Time>,
}

impl Descent {
    pub(super) fn restart(&mut self, compressed_rise: bool) {
        self.lows = 0;
        self.first_low_at = None;
        self.unconfirmed_peak = compressed_rise;
    }

    pub(super) fn direct(&self) -> bool {
        self.lows >= JUMP_AFTER
    }

    /// 已在途的帧没有经历第一次降档，不能证明调整后的节奏还有余量。
    pub(super) fn can_recheck(&self, sent: Option<Time>) -> bool {
        self.lows == JUMP_AFTER
            && self.unconfirmed_peak
            && self
                .first_low_at
                .zip(sent)
                .is_some_and(|(cut, sent)| sent > cut)
    }

    pub(super) fn update(
        &mut self,
        current: u64,
        measured: u64,
        stretch_us: u64,
        samples: u64,
        timing: Timing,
        at: Option<Time>,
    ) -> u64 {
        let low = measured.saturating_mul(1000) < current.saturating_mul(DROP_PERMILLE);
        self.lows = if low { self.lows.saturating_add(1) } else { 0 };
        self.unconfirmed_peak &= low && timing == Timing::Batch;
        if self.lows == 1 {
            self.first_low_at = at;
        }
        if self.direct() {
            return measured;
        }
        let stretched = stretch_us.saturating_mul(1000) / DECISIVE_STRETCH_US;
        let weight = SMOOTH_PERMILLE.max(1000 / samples).max(stretched).min(1000);
        let keep = current.saturating_mul(1000 - weight);
        keep.saturating_add(measured.saturating_mul(weight)) / 1000
    }
}
