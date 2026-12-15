//! 降档只消费已分类的样本和测量条件。原片记录与交付记录都由外层维护。
use super::{
    Span, Time, DECISIVE_STRETCH_US, DROP_PERMILLE, JUMP_AFTER, PACER_TICK_US, SMOOTH_PERMILLE,
};
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};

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
    /// 不采用那次压缩上调时，按相同权重平滑到第三个低样本之前的容量。
    without_peak_bps: Option<u64>,
    first_low_at: Option<Time>,
}

impl Descent {
    pub(super) fn restart(&mut self, before_rise: Option<u64>) {
        self.lows = 0;
        self.first_low_at = None;
        self.without_peak_bps = before_rise;
    }

    pub(super) fn direct(&self) -> bool {
        self.lows >= JUMP_AFTER
    }

    /// 已在途的帧没有经历第一次降档，不能证明调整后的节奏还有余量。
    pub(super) fn without_peak(&self, sent: Option<Time>) -> Option<u64> {
        if self.lows != JUMP_AFTER || sent? <= self.first_low_at? {
            return None;
        }
        self.without_peak_bps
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
        if !low || timing != Timing::Batch {
            self.without_peak_bps = None;
        }
        if self.lows == 1 {
            self.first_low_at = at;
        }
        #[cfg(feature = "network-trace")]
        diag::event("descent.mode", TraceKey::None, || {
            format!(
                "current_bps={current} measured_bps={measured} stretch_us={stretch_us} \
                    samples={samples} timing={timing:?} lows={} jump_after={JUMP_AFTER} direct={}",
                self.lows,
                self.direct(),
            )
        });
        if self.direct() {
            return measured;
        }
        let stretched = stretch_us.saturating_mul(1000) / DECISIVE_STRETCH_US;
        let weight = SMOOTH_PERMILLE.max(1000 / samples).max(stretched).min(1000);
        #[cfg(feature = "network-trace")]
        diag::event("descent.smooth", TraceKey::None, || {
            format!("weight_permille={weight} floor_permille={SMOOTH_PERMILLE} decisive_us={DECISIVE_STRETCH_US}")
        });
        let smooth = |estimate: u64| {
            let keep = estimate.saturating_mul(1000 - weight);
            keep.saturating_add(measured.saturating_mul(weight)) / 1000
        };
        self.without_peak_bps = self.without_peak_bps.map(smooth);
        smooth(current)
    }
}
