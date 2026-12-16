//! 比对两种有独立交网时钟的测量。探测能确认原片已经取得的服务，
//! 单批到达、丢失与目标码率都不能替代真实的双向证据。
use super::{
    FrameObservation, Rates, Span, Time, DROP_PERMILLE, JITTER_TIMES, KEEP_US, PACE_PERMILLE,
};

#[derive(Debug, Clone, Copy, Default)]
pub(super) enum Corroboration {
    #[default]
    Unknown,
    Unverified(Time),
    Measured {
        // 原片实测速率，单位 bit/s。后来的探测不能自己抬高该值。
        media_bps: u64,
        available: Time,
        // 首次互证或更新原片的交网时刻决定有效期。探测只更新下方的顺序。
        confirmed: Time,
        submitted: Time,
        ceiling: Option<u64>,
    },
}

/// 两次不同的独立交付都在基础节奏余量内，取较低的实测值。
/// 首帧的启动突发，或带宽突变过程中的单点，都不足以推断后续服务。
pub(super) fn consistent(
    now: Time,
    after: Option<Time>,
    previous: Option<FrameObservation>,
    current: Option<FrameObservation>,
) -> Option<FrameObservation> {
    let (a, b) = previous.zip(current)?;
    if Some(a.sent_at) <= after || a.sent_at >= b.sent_at || a.frame == b.frame {
        return None;
    }
    if ![a, b]
        .iter()
        .all(|o| o.kind.independent() && o.valid_at(now, KEEP_US))
    {
        return None;
    }
    let (lo, hi) = if a.bps <= b.bps { (a, b) } else { (b, a) };
    (hi.bps <= headroom(lo.bps)).then_some(lo)
}

impl Corroboration {
    pub(super) fn current(self, now: Time) -> bool {
        matches!(self, Self::Measured { available, confirmed, .. } if now >= available && now.since(confirmed) < KEEP_US)
    }

    fn accepts(self, at: Time) -> bool {
        match self {
            Self::Unknown => true,
            Self::Unverified(submitted) | Self::Measured { submitted, .. } => at > submitted,
        }
    }

    fn support(
        self,
        now: Time,
        submitted: Time,
        media: Option<FrameObservation>,
        rate: u64,
    ) -> Option<(u64, Time)> {
        // 若原片已经快过探测的基础节奏，探测只证明起步档可达。
        let proposed = rate.saturating_mul(8);
        if let Some(m) = media.filter(|m| {
            self.accepts(m.sent_at)
                && m.kind.independent()
                && m.valid_at(now, KEEP_US)
                && m.bps >= proposed
        }) {
            return (m.bps <= headroom(proposed)).then_some((m.bps, submitted));
        }
        self.reuse(now, proposed)
    }

    fn reuse(self, now: Time, proposed: u64) -> Option<(u64, Time)> {
        match self {
            Self::Measured {
                media_bps,
                confirmed,
                ..
            } if self.current(now)
                && proposed <= headroom(media_bps)
                && media_bps <= headroom(proposed) =>
            {
                Some((media_bps, confirmed))
            }
            Self::Unknown | Self::Unverified(_) | Self::Measured { .. } => None,
        }
    }

    pub(super) fn probe(
        &mut self,
        now: Time,
        media: Option<FrameObservation>,
        span: &Span,
        jitter_us: u64,
        bytes_per_s: u64,
    ) {
        let Some((submitted, rates)) = measured(span, now) else {
            return;
        };
        if !self.accepts(submitted) {
            return;
        }
        *self = match self.support(now, submitted, media, bytes_per_s) {
            Some((media_bps, confirmed)) => Self::Measured {
                confirmed,
                media_bps,
                available: now,
                submitted,
                ceiling: (rates.stretch() > jitter_us.saturating_mul(JITTER_TIMES))
                    .then(|| headroom(bytes_per_s)),
            },
            None => Self::Unverified(submitted),
        };
    }

    pub(super) fn original(&mut self, now: Time, span: &Span, jitter_us: u64) {
        if !self.current(now) {
            return;
        }
        let Self::Measured {
            submitted,
            available,
            ceiling: Some(cap),
            confirmed,
            media_bps,
        } = self
        else {
            return;
        };
        let Some((sent, r)) = measured(span, now) else {
            return;
        };
        if sent > *submitted
            && r.stretch() > jitter_us.saturating_mul(JITTER_TIMES)
            && r.received <= *cap
            && r.received.saturating_mul(1000) >= cap.saturating_mul(DROP_PERMILLE)
        {
            *media_bps = r.received.saturating_mul(8);
            *confirmed = sent;
            *submitted = sent;
            *available = now;
        }
    }

    pub(super) fn trial(self, now: Time, pace: u64, capacity: u64) -> u64 {
        match self {
            Self::Measured {
                ceiling: Some(cap), ..
            } if self.current(now) => pace.min(cap.max(capacity)),
            Self::Unknown | Self::Unverified(_) | Self::Measured { .. } => pace,
        }
    }
}

fn headroom(rate: u64) -> u64 {
    rate.saturating_mul(PACE_PERMILLE.0) / 1000
}

fn measured(span: &Span, now: Time) -> Option<(Time, Rates)> {
    let sent = span.last_send?;
    if sent > now || now.since(sent) >= KEEP_US {
        return None;
    }
    let rates = Rates::measure(span).filter(|r| span.lost == 0 && r.matched_send.is_some())?;
    Some((sent, rates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::estimator::FrameEvidence;

    fn train(send_us: u64, recv_us: u64, size: u32) -> Span {
        let mut span = Span::default();
        for i in 0..=4 {
            let sent = Time(10_000 + send_us * i / 4);
            span.sent_at(sent, u64::MAX, size);
            span.record(sent, Some(Time(100_000 + recv_us * i / 4)), u64::from(size));
        }
        span
    }

    fn media() -> FrameObservation {
        FrameObservation {
            frame: 1,
            sent_at: Time(5_000),
            available_at: Time(30_000),
            bps: 3_072_000,
            kind: FrameEvidence::LowerBound,
        }
    }

    fn probe(media: Option<FrameObservation>, span: &Span, jitter: u64) -> Corroboration {
        let mut proof = Corroboration::default();
        proof.probe(Time(80_000), media, span, jitter, 384_000);
        proof
    }

    #[test]
    fn independent_rate_must_cover_the_probe_and_clocks_must_have_span() {
        let full = train(4_000, 10_000, 960);
        let valid = media();
        assert!(probe(Some(valid), &full, 0).current(Time(80_000)));
        for m in [
            FrameObservation {
                bps: valid.bps - 1,
                ..valid
            },
            FrameObservation {
                kind: FrameEvidence::Unconfirmed,
                ..valid
            },
            FrameObservation {
                available_at: Time(80_001),
                ..valid
            },
        ] {
            assert!(!probe(Some(m), &full, 0).current(Time(80_000)));
        }
        let mut loss = train(4_000, 10_000, 960);
        loss.sent_at(Time(15_000), 0, 960);
        loss.record(Time(15_000), None, 960);
        for span in [loss, train(0, 10_000, 960)] {
            assert!(!probe(Some(valid), &span, 0).current(Time(80_000)));
        }
    }

    #[test]
    fn the_cap_applies_only_beyond_jitter_and_only_to_new_growth() {
        let span = train(4_000, 10_000, 960);
        let now = Time(180_000);
        let mut proof = probe(Some(media()), &span, 2_000);
        assert_eq!(proof.trial(now, 700_000, 400_000), 700_000);
        proof.probe(now, None, &later(960), 1_999, 384_000);
        assert_eq!(proof.trial(now, 700_000, 400_000), 480_000);
        assert_eq!(proof.trial(now, 700_000, 600_000), 600_000);
        assert_eq!(proof.trial(now, 420_000, 400_000), 420_000);
        assert_eq!(proof.trial(now.plus(KEEP_US), 700_000, 400_000), 700_000);
    }

    #[test]
    fn renewal_requires_a_recent_stretched_delivery_in_the_same_band() {
        let initial = probe(Some(media()), &train(4_000, 10_000, 960), 0);
        for (size, jitter, renewed) in [
            (839, 0, false),
            (840, 0, true),
            (1200, 0, true),
            (1201, 0, false),
            (960, 2_000, false),
        ] {
            let mut proof = initial;
            let span = later(size);
            proof.original(Time(180_000), &span, jitter);
            assert_eq!(
                proof.current(Time(KEEP_US + 90_000)),
                renewed,
                "size={size} jitter={jitter}"
            );
        }
    }

    #[test]
    fn renewal_does_not_reopen_an_expired_or_repeat_measurement() {
        let old = train(4_000, 10_000, 960);
        let mut proof = probe(Some(media()), &old, 0);
        proof.original(Time(90_000), &old, 0);
        assert!(proof.current(Time(80_000)));
        let mut next = train(4_000, 10_000, 960);
        next.last_send = Some(Time(KEEP_US + 100_000));
        next.first_send = Some(Time(KEEP_US + 96_000));
        next.first_arrived_send = next.first_send;
        next.last_arrived_send = next.last_send;
        proof.original(Time(KEEP_US + 180_000), &next, 0);
        assert!(!proof.current(Time(KEEP_US + 180_000)));
    }

    #[test]
    fn only_a_span_within_the_local_history_can_support_a_quote() {
        let s = train(4_000, 10_000, 960);
        assert!(measured(&s, Time(13_999)).is_none());
        assert!(measured(&s, Time(14_000)).is_some());
        assert!(measured(&s, Time(14_000 + KEEP_US)).is_none());
    }

    #[test]
    fn the_report_cannot_renew_a_service_that_already_expired_at_submission() {
        let train = train(4_000, 10_000, 960);
        let mut proof = probe(Some(media()), &train, 0);
        assert!(!proof.current(Time(79_999)));
        assert!(proof.current(Time(14_000 + KEEP_US - 1)));
        assert!(!proof.current(Time(14_000 + KEEP_US)));
        proof.original(Time(80_000 + KEEP_US), &train, 0);
        assert!(!proof.current(Time(80_000 + KEEP_US)));
    }

    fn later(size: u32) -> Span {
        let mut span = train(4000, 10000, size);
        span.first_send = Some(Time(100_000));
        span.last_send = Some(Time(104_000));
        span.first_arrived_send = span.first_send;
        span.last_arrived_send = span.last_send;
        span
    }

    #[test]
    fn reports_cannot_reorder_authority_over_a_newer_train() {
        let now = Time(180_000);
        let mut proof = probe(Some(media()), &train(4000, 10000, 960), 0);
        proof.probe(now, None, &later(1200), 0, 480_000);
        assert_eq!(proof.trial(now, 800_000, 400_000), 600_000);
        proof.probe(now, Some(media()), &later(960), 0, 384_000);
        assert_eq!(proof.trial(now, 800_000, 400_000), 600_000);
        proof.probe(now, Some(media()), &train(4000, 10000, 960), 0, 384_000);
        assert_eq!(proof.trial(now, 800_000, 400_000), 600_000);
    }

    #[test]
    fn a_new_service_rate_needs_its_own_media_support() {
        let now = Time(180_000);
        for jitter in [0, 2000] {
            let mut proof = probe(Some(media()), &train(4000, 10000, 960), 0);
            proof.probe(now, Some(media()), &later(1920), jitter, 768_000);
            assert!(!proof.current(now));
            assert_eq!(proof.trial(now, 1_600_000, 800_000), 1_600_000);
        }
    }

    #[test]
    fn a_slow_train_cannot_establish_the_service_rate_of_a_faster_media_path() {
        let span = train(4_000, 10_000, 960);
        for (bps, expected) in [(3_840_000, true), (3_840_001, false), (7_535_232, false)] {
            let observation = FrameObservation { bps, ..media() };
            let paired = probe(Some(observation), &span, 0);
            assert_eq!(paired.current(Time(80_000)), expected, "{bps}");
        }
    }

    #[test]
    fn agreements_keep_an_actual_frame_and_require_distinct_fresh_intervals() {
        let a = media();
        let b = FrameObservation {
            frame: 2,
            sent_at: Time(31_000),
            available_at: Time(40_000),
            bps: 3_840_000,
            ..a
        };
        let now = Time(80_000);
        let pair = |a, b| consistent(now, None, Some(a), Some(b)).map(|o| o.frame);
        assert_eq!(pair(a, b), Some(1));
        // 同速时沿用较早交网的样本，不能靠复制同一个值推迟其有效期。
        assert_eq!(pair(a, FrameObservation { bps: a.bps, ..b }), Some(1));
        assert_eq!(
            pair(
                a,
                FrameObservation {
                    bps: 2_800_000,
                    ..b
                }
            ),
            Some(2)
        );
        assert_eq!(
            pair(
                a,
                FrameObservation {
                    bps: 3_840_001,
                    ..b
                }
            ),
            None
        );
        assert_eq!(
            pair(
                a,
                FrameObservation {
                    sent_at: a.sent_at,
                    ..b
                }
            ),
            None
        );
        assert_eq!(pair(b, a), None);
        assert_eq!(
            pair(
                a,
                FrameObservation {
                    frame: a.frame,
                    ..b
                }
            ),
            None
        );
        assert_eq!(
            pair(
                FrameObservation {
                    kind: FrameEvidence::ReceiverOnly,
                    ..a
                },
                b
            ),
            None
        );
        assert_eq!(
            pair(
                a,
                FrameObservation {
                    available_at: now.plus(1),
                    ..b
                }
            ),
            None
        );
        assert!(consistent(now, Some(a.sent_at), Some(a), Some(b)).is_none());
        assert!(consistent(now, Some(Time(4999)), Some(a), Some(b)).is_some());
        assert!(consistent(a.sent_at.plus(KEEP_US + 1), None, Some(a), Some(b)).is_none());
    }

    #[test]
    fn trains_alone_cannot_keep_an_earlier_agreement_alive() {
        for previous in [None, Some(media())] {
            let mut proof = probe(Some(media()), &train(4_000, 10_000, 960), 0);
            proof.probe(Time(180_000), previous, &later(960), 0, 384_000);
            assert!(proof.current(Time(180_000)));
            assert!(!proof.current(Time(KEEP_US + 14_000)));
        }
    }

    #[test]
    fn an_already_confirmed_stream_can_reuse_the_exact_lower_edge() {
        for (size, usable) in [(768, true), (767, false)] {
            let mut proof = probe(Some(media()), &train(4_000, 10_000, 960), 0);
            let at = Time(180_000);
            proof.probe(at, None, &later(size), 0, 400 * u64::from(size));
            assert_eq!(proof.current(at), usable);
        }
    }
}
