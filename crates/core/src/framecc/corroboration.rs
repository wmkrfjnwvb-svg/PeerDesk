//! 比对两种有独立交网时钟的测量。探测能确认原片已经取得的服务，
//! 单批到达、丢失与目标码率都不能替代真实的双向证据。
use super::{
    FrameObservation, Rates, Span, Time, DROP_PERMILLE, JITTER_TIMES, KEEP_US, PACE_PERMILLE,
};

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum Corroboration {
    #[default]
    Unknown,
    Measured {
        at: Time,
        ceiling: Option<u64>,
    },
}

impl Corroboration {
    pub(super) fn current(self, now: Time) -> bool {
        matches!(self, Self::Measured { at, .. } if now >= at && now.since(at) < KEEP_US)
    }

    pub(super) fn probe(
        &mut self,
        now: Time,
        media: Option<FrameObservation>,
        span: &Span,
        jitter_us: u64,
        bytes_per_s: u64,
    ) {
        let Some(rates) = measured(span) else { return };
        let confirmed = media.is_some_and(|m| {
            m.kind.independent()
                && m.valid_at(now, KEEP_US)
                && m.bps >= bytes_per_s.saturating_mul(8)
        });
        if !confirmed && !self.current(now) {
            return;
        }
        if rates.stretch() > jitter_us.saturating_mul(JITTER_TIMES) {
            let limit = bytes_per_s.saturating_mul(PACE_PERMILLE.0) / 1000;
            *self = Self::Measured {
                at: now,
                ceiling: Some(limit),
            };
        } else if confirmed {
            *self = Self::Measured {
                at: now,
                ceiling: None,
            };
        }
    }

    pub(super) fn original(&mut self, now: Time, span: &Span, jitter_us: u64) {
        if !self.current(now) {
            return;
        }
        let Self::Measured {
            at,
            ceiling: Some(cap),
        } = self
        else {
            return;
        };
        let Some(r) = measured(span) else { return };
        if r.stretch() > jitter_us.saturating_mul(JITTER_TIMES)
            && r.received <= *cap
            && r.received.saturating_mul(1000) >= cap.saturating_mul(DROP_PERMILLE)
        {
            *at = now;
        }
    }

    pub(super) fn trial(self, now: Time, pace: u64, capacity: u64) -> u64 {
        match self {
            Self::Measured {
                ceiling: Some(cap), ..
            } if self.current(now) => pace.min(cap.max(capacity)),
            Self::Unknown | Self::Measured { .. } => pace,
        }
    }
}

fn measured(span: &Span) -> Option<Rates> {
    Rates::measure(span).filter(|r| span.lost == 0 && r.matched_send.is_some())
}
