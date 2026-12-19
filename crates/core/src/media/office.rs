//! Per-session office video timings. All sample times use the sender's local clock.
//! Neither idle source FPS nor the arrival rate of coalesced reports measures decoder speed.
use crate::Time;

const FRESH_US: u64 = 200_000;
const PERIOD_US: u64 = 33_333;
const OFFICE_FLOOR_PERIOD_US: u64 = 40_000; // 25 fps
pub(super) const NORMAL_US: u64 = 30_000;

#[derive(Clone, Copy, Debug, Default)]
struct Service {
    at: Option<Time>,
    mean: u64,
    last: u64,
    n: u8,
}
impl Service {
    fn fresh(self, now: Time) -> bool {
        self.at
            .is_some_and(|t| now >= t && now.since(t) <= FRESH_US)
    }
    fn push(&mut self, now: Time, us: u64) {
        if !self.fresh(now) {
            *self = Self::default();
        }
        let us = us.min(1_000_000);
        self.last = us;
        self.mean = if self.n == 0 {
            us
        } else {
            (3 * self.mean + us) / 4
        };
        self.n = self.n.saturating_add(1);
        self.at = Some(now);
    }
    fn room(self, now: Time) -> bool {
        self.n >= 3 && self.fresh(now) && self.mean <= 20_000 && self.last <= 20_000
    }
}

/// Independent local, network and remote observations used by the office preview.
/// A missing sample must never be interpreted as a fast device.
#[derive(Default, Debug)]
pub struct Capacity {
    encoder: Service,
    decoder: Service,
    queue_us: u64,
    slow: u8,
    slack: u64,
    guard_us: u64,
    drained: u8,
    pressure: Option<Time>,
    peer_size: Option<(u16, u16)>,
    local: Option<((u16, u16), bool)>,
    last_clean: Option<Time>,
}

impl Capacity {
    pub fn network(&mut self, now: Time, queue_us: u32, loss_permille: u16) {
        if u64::from(queue_us) < PERIOD_US && loss_permille < 10 {
            self.last_clean = Some(now);
        }
        if u64::from(queue_us) >= 2 * PERIOD_US || loss_permille >= 10 {
            self.pressure = Some(now);
        }
    }
    /// Reset after a size/backend change even before the first new completion.
    pub fn task(&mut self, now: Time, size: (u16, u16), hardware: bool, task_us: u64) {
        if self.local != Some((size, hardware)) {
            self.encoder = Service::default();
            self.reset_decoder();
            self.local = Some((size, hardware));
        }
        self.encoded(now, task_us);
    }
    fn encoded(&mut self, now: Time, task_us: u64) {
        if task_us > 0 {
            self.encoder.push(now, task_us);
        }
    }
    pub(super) fn reset_decoder(&mut self) {
        self.decoder = Service::default();
        self.slow = 0;
        self.slack = 0;
        self.drained = 0;
        self.guard_us = 0;
        self.queue_us = 0;
    }
    /// A slow decoder may have spent most of its delivery time waiting in its
    /// own queue. Only use that exception for overload, never as headroom.
    pub fn picture(
        &mut self,
        now: Time,
        size: (u16, u16),
        elapsed_us: u64,
        age_us: u32,
        queue_us: u32,
        service_us: u32,
    ) -> bool {
        let slow = u64::from(service_us) > PERIOD_US
            && elapsed_us <= 750_000
            && u64::from(queue_us) + u64::from(service_us) <= elapsed_us
            && elapsed_us.saturating_sub(u64::from(queue_us)) <= FRESH_US;
        if (elapsed_us > FRESH_US && !slow)
            || self.local.is_none_or(|(s, _)| s != size)
            || size.0 == 0
            || size.1 == 0
            || service_us == 0
            || service_us == u32::MAX
            || queue_us == u32::MAX
            || u64::from(age_us) > PERIOD_US
        {
            self.reset_decoder();
            return false;
        }
        self.decoded(now, size, queue_us, service_us);
        true
    }
    fn decoded(&mut self, now: Time, size: (u16, u16), queue_us: u32, service_us: u32) {
        if self.peer_size != Some(size) || !self.decoder.fresh(now) {
            self.reset_decoder();
            self.peer_size = Some(size);
        }
        let queue = u64::from(queue_us);
        let service = u64::from(service_us);
        self.decoder.push(now, service);
        self.queue_us = queue;
        self.slow = if service > PERIOD_US {
            self.slow.saturating_add(1)
        } else {
            0
        };
        self.drained = if queue < PERIOD_US / 2 && service <= OFFICE_FLOOR_PERIOD_US {
            self.drained.saturating_add(1)
        } else {
            0
        };
        if self.drained >= 2 {
            self.guard_us = 0;
            self.slack = 0;
        }
        // Do not reduce ordinary 25–30 fps bursts to 20 fps through capture
        // rounding. Intervene there only for deep, persistent decoder backlog.
        // With a slower peer start earlier, before the feedback becomes stale.
        if self.slow >= 3 && self.decoder.mean > PERIOD_US {
            // A few milliseconds of device jitter around 40 ms must not
            // move an otherwise capable peer across the cadence boundary.
            let deep = queue >= 2 * FRESH_US;
            let target = self.decoder.mean * 9 / 10;
            if deep || (service > OFFICE_FLOOR_PERIOD_US && target > OFFICE_FLOOR_PERIOD_US) {
                self.guard_us = target.min(100_000);
            }
        }
    }
    // Tolerate at most one capture tick of rounding on the next frame. Don't
    // accumulate credit while idle or when another limiter is holding the sender.
    pub(super) fn published(&mut self, now: Time, gap: Option<u64>) {
        let due = self.interval_us(now);
        self.slack = match gap {
            Some(us) if due > NORMAL_US && us <= due + 18_000 => us.saturating_sub(due),
            _ => 0,
        };
    }
    /// Permit at most one extra over-budget frame, never a higher transport limit.
    #[must_use]
    pub fn spare(&self, now: Time) -> bool {
        self.last_clean.is_some_and(|t| now.since(t) <= FRESH_US)
            && self.pressure.is_none_or(|t| now.since(t) > FRESH_US)
            && self.encoder.room(now)
            && self.decoder.room(now)
            && self.guard_us == 0
            && self.queue_us < PERIOD_US / 2
    }
    /// Back off for sustained slow service, even before the queue grows. A single burst of
    /// packet arrivals, a static desktop or a gap in feedback does not lower the cadence.
    #[must_use]
    pub fn interval_us(&self, now: Time) -> u64 {
        if self.decoder.fresh(now) {
            self.guard_us.saturating_sub(self.slack).max(NORMAL_US)
        } else {
            NORMAL_US
        }
    }
    #[must_use]
    pub fn summary(&self, now: Time) -> (Option<u64>, Option<u64>, Option<u64>, u64, bool) {
        let peer = self.decoder.fresh(now);
        (
            self.encoder.fresh(now).then_some(self.encoder.mean),
            peer.then_some(self.decoder.mean),
            peer.then_some(self.queue_us),
            self.interval_us(now),
            self.spare(now),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::governor::{FpsGovernor, OutputQuality, QP_QUALITY_SPENT};
    use OutputQuality::{Encoder, OfficeSlice};

    const HD: (u16, u16) = (1920, 1080);
    const LOW: OutputQuality = OfficeSlice(QP_QUALITY_SPENT - 1);

    fn warm(c: &mut Capacity, start: Time) {
        for i in 0..3 {
            let t = start.plus(i * PERIOD_US);
            c.encoded(t, 4_000);
            c.decoded(t, HD, 0, 5_000);
        }
    }

    #[test]
    fn spare_requires_three_samples_per_side_and_fresh_network() {
        let mut c = Capacity::default();
        let t = Time(2 * PERIOD_US);
        warm(&mut c, Time::ZERO);
        assert!(!c.spare(t));
        c.network(t, 33_332, 9);
        assert!(c.spare(t.plus(FRESH_US)));
        let stale = t.plus(FRESH_US + 1);
        assert_eq!(c.summary(stale), (None, None, None, NORMAL_US, false));
        warm(&mut c, stale);
        let now = stale.plus(2 * PERIOD_US);
        assert!(!c.spare(now));
        c.network(now, 0, 0);
        assert!(c.spare(now));
    }

    #[test]
    fn queue_or_loss_pressure_survives_clean_feedback_for_full_window() {
        for (queue, loss) in [(66_666, 0), (0, 10)] {
            let mut c = Capacity::default();
            c.network(Time::ZERO, queue, loss);
            warm(&mut c, Time(100_000));
            c.network(Time(FRESH_US), 0, 0);
            assert!(!c.spare(Time(FRESH_US)));
            assert!(c.spare(Time(FRESH_US + 1)));
        }
    }

    #[test]
    fn zero_encode_is_missing_and_half_period_queue_blocks_spare() {
        let mut c = Capacity::default();
        c.network(Time::ZERO, 0, 0);
        for i in 0..3 {
            let t = Time(i * PERIOD_US);
            c.encoded(t, if i == 0 { 0 } else { 4_000 });
            c.decoded(t, HD, 16_665, 5_000);
        }
        let now = Time(3 * PERIOD_US);
        assert!(!c.spare(now));
        c.encoded(now, 4_000);
        assert!(c.spare(now));
        c.decoded(now, HD, 16_666, 5_000);
        assert!(!c.spare(now));
    }

    #[test]
    fn stale_missing_or_resized_decode_restarts_sampling() {
        for (size, age, service) in [(HD, 33_334, 5_000), (HD, 0, 0), ((1280, 720), 0, 5_000)] {
            let mut c = Capacity::default();
            warm(&mut c, Time::ZERO);
            let t = Time(3 * PERIOD_US);
            c.network(t, 0, 0);
            c.local = Some((HD, true));
            assert!(!c.picture(t, size, 50_000, age, 0, service));
            assert!(!c.spare(t));
            for i in 1..=3 {
                let now = t.plus(i * PERIOD_US);
                c.decoded(now, HD, 0, 5_000);
                assert_eq!(c.spare(now), i == 3);
            }
        }
    }

    #[test]
    fn backoff_needs_sustained_service_and_two_fast_completions_to_release() {
        let mut c = Capacity::default();
        for i in 0..3 {
            let t = Time(i * 67_000);
            c.decoded(t, HD, 40_000, 67_000);
            assert_eq!(c.interval_us(t), if i < 2 { NORMAL_US } else { 60_300 });
        }
        c.published(Time(140_000), Some(66_666));
        assert_eq!(c.interval_us(Time(145_000)), 53_934);
        c.published(Time(150_000), Some(150_000));
        assert_eq!(c.interval_us(Time(150_000)), 60_300);
        c.decoded(Time(160_000), HD, 0, 10_000);
        assert_eq!(c.interval_us(Time(160_000)), 60_300);
        c.decoded(Time(170_000), HD, 0, 10_000);
        assert_eq!(c.interval_us(Time(170_000)), NORMAL_US);
    }

    #[test]
    fn twenty_five_fps_peer_keeps_cadence_until_deep_backlog() {
        let mut c = Capacity::default();
        for i in 0..8 {
            c.decoded(Time(i * 40_000), HD, 100_000, 40_000);
            assert_eq!(c.interval_us(Time(i * 40_000)), NORMAL_US);
        }
        c.decoded(Time(320_000), HD, 400_000, 40_000);
        assert_eq!(c.interval_us(Time(320_000)), 36_000);
        assert_eq!(c.interval_us(Time(320_000 + FRESH_US + 1)), NORMAL_US);
    }

    #[test]
    fn ordinary_service_jitter_does_not_cross_the_capture_boundary() {
        let mut c = Capacity::default();
        for i in 0..10 {
            let t = Time(i * 41_000);
            c.decoded(t, HD, 50_000, 41_000);
            assert_eq!(c.interval_us(t), NORMAL_US);
        }
    }

    fn overruns(fps: u32, quality: OutputQuality) -> [u32; 4] {
        let mut g = FpsGovernor::new(fps);
        [0, 1, 2, 3].map(|i| g.on_output(Time(i * 70_000), 1_000, true, 201, 100, quality))
    }

    #[test]
    fn slice_grace_is_one_frame_only_at_or_above_twenty_fps() {
        assert_eq!(overruns(60, LOW), [60, 60, 60, 30]);
        assert_eq!(overruns(20, LOW), [20, 20, 20, 15]);
        assert_eq!(overruns(15, LOW), [15, 15, 10, 10]);
        assert_eq!(
            overruns(20, OfficeSlice(QP_QUALITY_SPENT)),
            [20, 20, 15, 15]
        );
        assert_eq!(overruns(20, Encoder(None)), [20, 20, 15, 15]);
        assert_eq!(overruns(20, Encoder(Some(QP_QUALITY_SPENT - 1))), [20; 4]);
    }

    #[test]
    fn missing_slice_ends_grace_without_resetting_overruns() {
        let mut g = FpsGovernor::new(30);
        for i in 0..2 {
            assert_eq!(
                g.on_output(Time(i * PERIOD_US), 1_000, true, 201, 100, LOW),
                30
            );
        }
        assert_eq!(
            g.on_output(Time(2 * PERIOD_US), 1_000, true, 201, 100, Encoder(None)),
            20
        );
    }

    #[test]
    fn low_slice_qp_preserves_floor_overflow_until_size_fits() {
        let mut g = FpsGovernor::new(5);
        g.on_output(Time::ZERO, 1_000, true, 201, 100, LOW);
        assert_eq!(g.overflowing_for(Time(200_000)), 200_000);
        g.on_output(Time(200_000), 1_000, true, 200, 100, LOW);
        assert_eq!(g.overflowing_for(Time(400_000)), 0);
    }

    #[test]
    fn no_grace_when_margin_is_small_or_backend_has_just_changed() {
        for (task, service) in [(33_000, 5_000), (5_000, 22_000), (5_000, 5_000)] {
            let mut c = Capacity::default();
            for i in 0..3 {
                let now = Time(i * PERIOD_US);
                c.task(now, HD, true, task);
                c.network(now, 0, 0);
                assert!(c.picture(now, HD, 55_000, 0, 0, service));
            }
            let now = Time(3 * PERIOD_US);
            assert_eq!(c.spare(now), task == 5_000 && service == 5_000);
            c.task(now, HD, false, task);
            assert!(!c.spare(now));
            assert!(!c.picture(now, (1280, 720), 10_000, 0, 0, 5000));
        }
    }

    #[test]
    fn delayed_completions_only_inform_backoff() {
        let mut c = Capacity::default();
        c.task(Time(0), HD, true, 5_000);
        for i in 0..3 {
            let now = Time(250_000 + i * 67_000);
            assert!(c.picture(now, HD, 250_000, 0, 160_000, 67_000));
            assert!(!c.spare(now));
        }
        assert!(c.interval_us(Time(400_000)) > NORMAL_US);
        for (elapsed, service) in [
            (250_000, 3_000),
            (750_001, 67_000),
            (220_000, 67_000),
            (400_000, 67_000),
        ] {
            assert!(!c.picture(Time(800_000), HD, elapsed, 0, 160_000, service));
            assert_eq!(c.interval_us(Time(800_000)), NORMAL_US);
        }
    }

    #[test]
    fn real_burst_gets_one_decision_then_normal_size_clears_the_streak() {
        let mut baseline = FpsGovernor::new(30);
        let mut preview = FpsGovernor::new(30);
        for (at, bytes, budget, qp) in [
            (0, 209_218, 65_567, 16),
            (162_348, 225_392, 22_607, 16),
            (211_583, 127_657, 23_051, 26),
        ] {
            baseline.on_frame(Time(at), 1_000, true, bytes, budget, None);
            preview.on_output(Time(at), 1_000, true, bytes, budget, OfficeSlice(qp));
        }
        assert_eq!(baseline.fps(), 20);
        assert_eq!(preview.fps(), 30);
        preview.on_frame(Time(379_270), 1_000, true, 6_701, 25_491, None);
        assert_eq!(
            preview.on_frame(Time(420_000), 1_000, true, 50_000, 20_000, None),
            30
        );
    }
}
