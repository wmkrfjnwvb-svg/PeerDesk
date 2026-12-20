//! Per-session office video timings. All sample times use the sender's local clock.
//! Neither idle source FPS nor the arrival rate of coalesced reports measures decoder speed.
use crate::estimator::{FrameEvidence, FrameObservation};
use crate::governor::{FpsGovernor, DOWN_AFTER, QP_QUALITY_SPENT, UP_AFTER_US};
use crate::Time;

const FRESH_US: u64 = 200_000;
pub(super) const PERIOD_US: u64 = crate::governor::OFFICE_PERIOD_US;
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

/// A brief overrun can cut the content cap long after the queue has drained.
/// Never extend the ordinary upshift timer or carry evidence through idle.
#[derive(Debug)]
struct Burst {
    at: Time,
    previous: u32,
    frame: u32,
    cheap: u32,
    pictures: u32,
    clean: u8,
    last_clean: Option<Time>,
}

#[derive(Clone, Copy, Debug)]
struct Receipt {
    id: u32,
    published: Time,
    bytes: u64,
}

#[derive(Debug)]
pub(super) struct MotionWindow {
    pub first: Time,
    pub smallest: u64,
    pub total: u64,
}

/// Independent local, network and remote observations used by the office preview.
/// A missing sample must never be interpreted as a fast device.
#[derive(Default, Debug)]
pub struct Capacity {
    last_change: Option<Time>,
    longest_gap_us: Option<u64>,
    encoder: Service,
    decoder: Service,
    queue_us: u64,
    guard_us: u64,
    drained: u8,
    pressure: Option<Time>,
    pressure_since: Option<Time>,
    peer_size: Option<(u16, u16)>,
    local: Option<((u16, u16), bool)>,
    last_clean: Option<Time>,
    last_loss: Option<Time>,
    interrupted: Option<Time>,
    receipts: [Option<Receipt>; 2],
    burst: Option<Burst>,
    recovered: Option<Time>,
    path_floor: u32,
    pub(super) paced_frame: Option<u32>,
    pub(super) burst_frame: Option<u32>,
}

impl Capacity {
    /// 变化通知来自采集，而非完成编码的回调。停发期间仍保留最长一次源静默。
    pub(super) fn changed(&mut self, now: Time) {
        let gap = self
            .last_change
            .replace(now)
            .filter(|&prev| prev <= now)
            .map_or(u64::MAX, |prev| now.since(prev));
        self.longest_gap_us = Some(self.longest_gap_us.unwrap_or_default().max(gap));
    }

    pub(super) fn latest_motion(&self) -> Option<Time> {
        self.last_change.filter(|_| !self.source_paused())
    }

    pub(super) fn source_paused(&self) -> bool {
        self.longest_gap_us.is_some_and(|gap| gap > 2 * PERIOD_US)
    }

    /// 只有积压期间仍有新的变化，且最近一周期还在动时，才能沿用运动反馈。
    /// 同一张采集重复唤醒，或新路径上的首次变化，均不能证明画面一直在动。
    pub(super) fn take_change_gap(&mut self, now: Time, first: Option<Time>) -> Option<u64> {
        let longest = self.longest_gap_us.take()?;
        let last = self.last_change?;
        (first? < last && last <= now && now.since(last) <= PERIOD_US && longest < u64::MAX)
            .then(|| longest.max(now.since(last)))
    }

    /// 只采信本次办公会话已启用之后发布的变化，保留采集与编解码观测。
    pub(super) fn begin_office(&mut self, last_frame: u32) {
        self.path_floor = last_frame;
        self.receipts = [None; 2];
    }

    pub(super) fn path_changed(&mut self, last_frame: u32) {
        *self = Self {
            path_floor: last_frame,
            ..Self::default()
        };
    }

    /// Pace only the immediately following original data. An independent
    /// capacity measurement means reception stretched beyond the sender's
    /// timeline and frame-v1's jitter allowance. A lower bound cannot cap a burst.
    pub(super) fn delivery_rate(
        &self,
        frame: u32,
        observation: FrameObservation,
        now: Time,
        return_us: u64,
        deadline_us: u64,
    ) -> Option<u64> {
        (observation.frame > self.path_floor
            && observation.frame.checked_add(1) == Some(frame)
            && observation.kind == FrameEvidence::Capacity
            && observation.bps > 0
            && observation.valid_at(now, deadline_us)
            && now.since(observation.available_at) <= return_us)
            .then_some(observation.bps)
    }

    // 仅记录新结算且原片完整的运动帧。旧回报、切路和中间缺帧不能拼成一个窗口。
    pub(super) fn motion_receipt(
        &mut self,
        id: u32,
        published: Time,
        bytes: u64,
    ) -> Option<MotionWindow> {
        if id <= self.path_floor || self.interrupted.is_some_and(|at| at >= published) {
            return None;
        }
        let (a, b) = (self.receipts[0], self.receipts[1]);
        if b.is_some_and(|last| id <= last.id) {
            return None;
        }
        self.receipts = [
            b,
            Some(Receipt {
                id,
                published,
                bytes,
            }),
        ];
        let (a, b) = (a?, b?);
        if a.id.checked_add(1) != Some(b.id)
            || b.id.checked_add(1) != Some(id)
            || a.published >= b.published
            || b.published >= published
        {
            return None;
        }
        Some(MotionWindow {
            first: a.published,
            smallest: a.bytes.min(b.bytes).min(bytes),
            total: a.bytes.checked_add(b.bytes)?.checked_add(bytes)?,
        })
    }

    pub(super) fn interrupt_motion(&mut self, now: Time) {
        self.interrupted = Some(now);
        self.receipts = [None; 2];
    }

    pub fn network(&mut self, now: Time, queue_us: u32, loss_permille: u16) {
        if loss_permille != 0 || u64::from(queue_us) >= PERIOD_US {
            self.interrupt_motion(now);
        }
        if loss_permille != 0 {
            self.last_loss = Some(now);
            self.burst = None;
        } else if let Some(b) = &mut self.burst {
            if u64::from(queue_us) >= PERIOD_US / 2 {
                b.clean = 0;
            } else if b.last_clean.is_none_or(|t| now.since(t) >= PERIOD_US) {
                b.clean = b.clean.saturating_add(1);
                b.last_clean = Some(now);
            }
        }
        if u64::from(queue_us) < PERIOD_US && loss_permille < 10 {
            self.last_clean = Some(now);
            self.pressure_since = None;
        }
        // 两个门槛之间保留原状态，避免在高水位附近抖动时反复重计。
        if u64::from(queue_us) >= 2 * PERIOD_US || loss_permille >= 10 {
            self.pressure = Some(now);
            self.pressure_since.get_or_insert(now);
            if u64::from(queue_us) >= FRESH_US {
                self.last_clean = None;
            }
        }
    }
    /// Reset after a size/backend change even before the first new completion.
    pub fn task(&mut self, now: Time, size: (u16, u16), hardware: bool, task_us: u64) {
        if !self.encoder.fresh(now) {
            self.burst = None;
        }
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
        self.burst = None;
        self.decoder = Service::default();
        self.drained = 0;
        self.guard_us = 0;
        self.queue_us = 0;
    }
    /// Only accepted, matching ReceiveDone(Picture) records count. A feedback
    /// floor may include abandoned frames and does not prove successful decode.
    pub fn confirm_picture(&mut self, frame: u32) {
        if let Some(b) = &mut self.burst {
            if frame.checked_sub(b.frame) == b.pictures.checked_add(1) && b.pictures < b.cheap {
                b.pictures += 1;
            }
        }
    }

    /// Call after the ordinary governor decision. Only changed hardware P frames
    /// with measured slice QP, fresh rate and no loss notice supply a sample.
    pub fn observe_fit(
        &mut self,
        now: Time,
        gov: &mut FpsGovernor,
        before: u32,
        frame: u32,
        sample: Option<(u8, usize, usize)>,
    ) {
        let Some((_, bytes, budget)) =
            sample.filter(|&(qp, _, budget)| qp < QP_QUALITY_SPENT && budget > 0)
        else {
            self.burst = None;
            return;
        };
        if gov.motion_fps() != before {
            self.burst = (gov.motion_fps() < before
                && gov.limits().cpu_fps >= before
                && self.recovered.is_none_or(|t| now.since(t) >= UP_AFTER_US))
            .then_some(Burst {
                at: now,
                previous: before,
                frame,
                cheap: 0,
                pictures: 0,
                clean: 0,
                last_clean: None,
            });
            return;
        }
        let Some(b) = &mut self.burst else { return };
        let age = now.since(b.at);
        // Reprice the frame at the previous cadence. A reduction in frame
        // count alone must not make an oversized stream appear affordable.
        if age >= UP_AFTER_US
            || (bytes as u128) * u128::from(b.previous) > (budget as u128) * u128::from(gov.fps())
            || frame.checked_sub(b.frame) != b.cheap.checked_add(1)
        {
            self.burst = None;
            return;
        }
        b.cheap = b.cheap.saturating_add(1);
        let previous = b.previous;
        if age >= FRESH_US
            && b.cheap >= DOWN_AFTER
            && b.pictures == b.cheap - 1
            && b.clean >= 2
            && b.last_clean.is_some_and(|t| now.since(t) <= 2 * PERIOD_US)
            && self.spare(now)
            && gov.recover_burst(now, previous)
        {
            self.burst = None;
            self.recovered = Some(now);
        }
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
        if (elapsed_us > FRESH_US && !slow) || u64::from(age_us) > PERIOD_US {
            // 回程晚到不证明慢端已经恢复。旧样本既不续期，也不允许扩张。
            // 重新累计可提速的样本数，保留已知的慢端限制及其原到期时刻。
            self.decoder.n = 0;
            self.burst = None;
            self.drained = 0;
            return false;
        }
        if self.local.is_none_or(|(s, _)| s != size)
            || size.0 == 0
            || size.1 == 0
            || service_us == 0
            || service_us == u32::MAX
            || queue_us == u32::MAX
        {
            self.reset_decoder();
            return false;
        }
        self.decoded(now, size, queue_us, service_us);
        true
    }
    fn decoded(&mut self, now: Time, size: (u16, u16), queue_us: u32, service_us: u32) {
        if self.peer_size != Some(size) || self.decoder.at.is_none_or(|at| now.since(at) > 750_000)
        {
            self.reset_decoder();
            self.peer_size = Some(size);
        }
        let queue = u64::from(queue_us);
        let service = u64::from(service_us);
        self.decoder.push(now, service);
        self.queue_us = queue;
        self.drained = if queue < PERIOD_US / 2 && service <= PERIOD_US {
            self.drained.saturating_add(1)
        } else {
            0
        };
        // 用实际服务窗口而非连续慢样本。交替快慢时也须更新限速，积压
        // 超过一帧才额外留出排空时间，最多每帧多等一个服务周期的四分之一。
        let mean = self.decoder.mean;
        if self.drained >= 2 || mean <= PERIOD_US {
            self.guard_us = 0;
        } else if self.decoder.n >= 3 && (service > PERIOD_US || self.guard_us == 0 || queue > mean)
        {
            let excess = queue.saturating_sub(mean);
            self.guard_us = mean + excess.min(mean) / 4;
        }
    }
    fn devices_ready(&self, now: Time) -> bool {
        self.encoder.room(now)
            && self.decoder.room(now)
            && self.guard_us == 0
            && self.queue_us < PERIOD_US / 2
    }

    /// 只供已有真实码流 QP 的运动帧。即使当前正在排队，降档也能依据此前两端的
    /// 实测服务能力缩小步长。不能在没有新回报、持续积压或近期丢包时沿用。
    #[must_use]
    pub fn output_quality(&self, now: Time, qp: u8) -> crate::governor::OutputQuality {
        use crate::governor::OutputQuality;
        let grace = self.spare(now);
        if self.devices_ready(now)
            && self.last_clean.is_some_and(|at| now.since(at) <= FRESH_US)
            // 给突发留一个排空周期。排队超过两帧且持续了同样长的时间，
            // 即使此前刚刚排空，也不能沿用那个样本缩小降档幅度。
            && self.pressure_since.is_none_or(|at| now.since(at) < 2 * PERIOD_US)
            && self.last_loss.is_none_or(|at| now.since(at) > FRESH_US)
        {
            OutputQuality::OfficeMeasured { qp, grace }
        } else if grace {
            OutputQuality::OfficeSlice(qp)
        } else {
            OutputQuality::Encoder(None)
        }
    }

    /// Permit at most one extra over-budget frame, never a higher transport limit.
    #[must_use]
    pub fn spare(&self, now: Time) -> bool {
        self.last_clean.is_some_and(|t| now.since(t) <= FRESH_US)
            && self.pressure.is_none_or(|t| now.since(t) > FRESH_US)
            && self.devices_ready(now)
    }
    /// Back off for sustained slow service, even before the queue grows. A single burst of
    /// packet arrivals, a static desktop or a gap in feedback does not lower the cadence.
    #[must_use]
    pub fn interval_us(&self, now: Time) -> u64 {
        if self.decoder.at.is_some_and(|at| now.since(at) <= 750_000) {
            self.guard_us.max(NORMAL_US)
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

    #[test]
    fn change_gap_follows_capture_even_when_a_job_waits_for_the_network() {
        let mut c = Capacity::default();
        c.changed(Time(0));
        assert_eq!(c.take_change_gap(Time(0), Some(Time(0))), None);
        for i in 1..=20 {
            c.changed(Time(i * 16_666));
        }
        let last = Time(20 * 16_666);
        assert_eq!(c.take_change_gap(last, Some(Time(16_666))), Some(16_666));
        assert_eq!(c.take_change_gap(last, Some(Time(16_666))), None);
        c.changed(last.plus(200_000));
        c.changed(last.plus(215_000));
        assert_eq!(
            c.take_change_gap(last.plus(216_000), Some(last.plus(200_000))),
            Some(200_000)
        );
    }

    #[test]
    fn motion_run_is_consecutive_distinct_and_local_to_one_path() {
        let mut c = Capacity::default();
        let add = |c: &mut Capacity, id| {
            c.motion_receipt(id, Time(u64::from(id) * 100), u64::from(id) * 10)
        };
        for id in [1, 2, 2, 4, 3, 5] {
            assert!(add(&mut c, id).is_none());
        }
        let first = add(&mut c, 6).unwrap();
        assert_eq!(
            (first.first, first.smallest, first.total),
            (Time(400), 40, 150)
        );
        assert_eq!(add(&mut c, 7).unwrap().total, 180);
        c.path_changed(8);
        for id in [7, 8, 9, 10] {
            assert!(add(&mut c, id).is_none());
        }
        c.network(Time(1050), 0, 1);
        for id in [11, 12] {
            assert!(add(&mut c, id).is_none());
        }
        c.network(Time(1300), u32::try_from(PERIOD_US).unwrap(), 0);
        for id in [13, 14, 15] {
            assert!(add(&mut c, id).is_none());
        }
        assert_eq!(add(&mut c, 16).unwrap().first, Time(1400));
    }

    #[test]
    fn stale_single_and_pre_path_changes_do_not_prove_continuous_motion() {
        let mut c = Capacity::default();
        c.changed(Time(0));
        c.take_change_gap(Time(0), None);
        c.changed(Time(14_000));
        assert_eq!(c.take_change_gap(Time(14_000), Some(Time(14_000))), None);
        c.changed(Time(30_000));
        c.changed(Time(40_000));
        assert_eq!(
            c.take_change_gap(Time(40_001 + PERIOD_US), Some(Time(30_000))),
            None
        );
        c.changed(Time(80_000));
        c.path_changed(2);
        c.changed(Time(90_000));
        assert_eq!(c.take_change_gap(Time(95_000), Some(Time(80_000))), None);
        c.changed(Time(110_000));
        c.changed(Time(100_000));
        assert_eq!(c.take_change_gap(Time(121_000), Some(Time(95_000))), None);
    }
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
    fn transient_queue_can_shorten_a_step_but_cannot_grant_an_extra_frame() {
        let mut c = Capacity::default();
        let now = Time(2 * PERIOD_US);
        warm(&mut c, Time::ZERO);
        assert!(matches!(c.output_quality(now, 27), Encoder(None)));
        c.network(now, 0, 0);
        assert!(matches!(
            c.output_quality(now, 27),
            OutputQuality::OfficeMeasured { grace: true, .. }
        ));
        let later = now.plus(PERIOD_US);
        c.network(later, 75_000, 0);
        assert!(matches!(
            c.output_quality(later, 27),
            OutputQuality::OfficeMeasured { grace: false, .. }
        ));
        c.network(later, 0, 1);
        assert!(matches!(c.output_quality(later, 27), Encoder(None)));
        c.path_changed(7);
        assert!(matches!(c.output_quality(later, 27), Encoder(None)));
    }

    #[test]
    fn sustained_pressure_cannot_reuse_a_recent_drain() {
        let mut c = Capacity::default();
        warm(&mut c, Time::ZERO);
        let t = Time(2 * PERIOD_US);
        c.network(t, 0, 0);
        for i in 1..=5 {
            let at = t.plus(i * PERIOD_US);
            c.network(at, 75_000, 0);
            c.encoded(at, 2_000);
            c.decoded(at, HD, 0, 2_000);
            let quality = c.output_quality(at, 25);
            if i <= 2 {
                assert!(matches!(
                    quality,
                    OutputQuality::OfficeMeasured { grace: false, .. }
                ));
            } else {
                assert!(matches!(quality, Encoder(None)));
            }
        }
        let drained = t.plus(6 * PERIOD_US);
        c.network(drained, 0, 0);
        assert!(matches!(
            c.output_quality(drained, 25),
            OutputQuality::OfficeMeasured { grace: false, .. }
        ));
        c.network(drained.plus(1), 200_000, 0);
        assert!(matches!(
            c.output_quality(drained.plus(1), 25),
            Encoder(None)
        ));
    }

    #[test]
    fn oscillating_queue_must_drain_before_the_step_is_available_again() {
        let mut c = Capacity::default();
        warm(&mut c, Time::ZERO);
        let t = Time(2 * PERIOD_US);
        c.network(t, 0, 0);
        for (i, queue) in [75_000, 65_000, 75_000, 65_000].into_iter().enumerate() {
            let at = t.plus((i as u64 + 1) * PERIOD_US);
            c.network(at, queue, 0);
            if i >= 2 {
                assert!(matches!(c.output_quality(at, 25), Encoder(None)));
            }
        }
        let now = t.plus(5 * PERIOD_US);
        c.network(now, 33_333, 0);
        assert!(matches!(c.output_quality(now, 25), Encoder(None)));
        c.network(now.plus(1), 33_332, 0);
        assert!(matches!(
            c.output_quality(now.plus(1), 25),
            OutputQuality::OfficeMeasured { grace: false, .. }
        ));
    }

    #[test]
    fn intermediate_step_needs_both_devices_and_recent_drain() {
        let mut c = Capacity::default();
        let t = Time(2 * PERIOD_US);
        c.network(t, 0, 0);
        assert!(matches!(c.output_quality(t, 27), Encoder(None)));
        warm(&mut c, Time::ZERO);
        c.decoded(t, HD, 80_000, 12_000);
        assert!(matches!(c.output_quality(t, 27), Encoder(None)));
        warm(&mut c, t.plus(FRESH_US));
        let now = t.plus(FRESH_US + 2 * PERIOD_US);
        c.network(now, 75_000, 0);
        assert!(matches!(c.output_quality(now, 27), Encoder(None)));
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
            assert_eq!(c.interval_us(t), if i < 2 { NORMAL_US } else { 67_000 });
        }
        assert_eq!(c.interval_us(Time(145_000)), 67_000);
        assert_eq!(c.interval_us(Time(150_000)), 67_000);
        c.decoded(Time(160_000), HD, 0, 10_000);
        assert_eq!(c.interval_us(Time(160_000)), 67_000);
        c.decoded(Time(170_000), HD, 0, 10_000);
        assert_eq!(c.interval_us(Time(170_000)), NORMAL_US);
    }

    #[test]
    fn a_late_report_does_not_release_a_slow_peer() {
        let mut c = Capacity::default();
        c.task(Time::ZERO, HD, true, 4_000);
        for i in 0..3 {
            c.decoded(Time(i * 67_000), HD, 0, 67_000);
        }
        assert!(!c.picture(Time(384_000), HD, 250_000, 0, 0, 5_000));
        assert_eq!(c.interval_us(Time(384_000)), 67_000);
        c.decoded(Time(405_000), HD, 0, 67_000);
        assert_eq!(c.interval_us(Time(405_000)), 67_000);
        c.decoded(Time(420_000), HD, 0, 12_000);
        c.decoded(Time(440_000), HD, 0, 12_000);
        assert_eq!(c.interval_us(Time(440_000)), NORMAL_US);
    }

    #[test]
    fn alternating_service_updates_both_overload_and_recovery() {
        let mut c = Capacity::default();
        for i in 0..40 {
            c.decoded(
                Time(i * 67_000),
                HD,
                0,
                if i % 2 == 0 { 30_000 } else { 60_000 },
            );
        }
        assert!(c.interval_us(Time(39 * 67_000)) > PERIOD_US);
        for i in 40..80 {
            c.decoded(
                Time(i * 67_000),
                HD,
                0,
                if i % 2 == 0 { 30_000 } else { 34_000 },
            );
        }
        assert_eq!(c.interval_us(Time(79 * 67_000)), NORMAL_US);
    }

    #[test]
    fn slow_peer_drains_backlog_then_tracks_its_service_period() {
        let mut c = Capacity::default();
        for i in 0..8 {
            c.decoded(Time(i * 40_000), HD, 100_000, 40_000);
            assert_eq!(
                c.interval_us(Time(i * 40_000)),
                if i < 2 { NORMAL_US } else { 50_000 }
            );
        }
        c.decoded(Time(320_000), HD, 400_000, 40_000);
        assert_eq!(c.interval_us(Time(320_000)), 50_000);
        c.decoded(Time(330_000), HD, 0, 40_000);
        assert_eq!(c.interval_us(Time(330_000)), 40_000);
        assert_eq!(c.interval_us(Time(330_000 + 750_000 + 1)), NORMAL_US);
    }

    #[test]
    fn a_run_of_slow_completions_is_not_dismissed_as_jitter() {
        let mut c = Capacity::default();
        for i in 0..10 {
            let t = Time(i * 41_000);
            c.decoded(t, HD, 50_000, 41_000);
            assert_eq!(c.interval_us(t), if i < 2 { NORMAL_US } else { 43_250 });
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
            assert_eq!(c.interval_us(Time(1_200_000)), NORMAL_US);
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

    #[test]
    fn delivery_pacing_requires_fresh_independent_evidence_from_the_predecessor() {
        let mut c = Capacity::default();
        let observation = FrameObservation {
            frame: 27,
            sent_at: Time(1_000),
            available_at: Time(61_000),
            bps: 18_000_000,
            kind: FrameEvidence::Capacity,
        };
        let rate = |c: &Capacity, frame, sample, when| {
            c.delivery_rate(frame, sample, Time(when), 60_000, 250_000)
        };
        assert_eq!(rate(&c, 28, observation, 121_000), Some(18_000_000));
        for kind in [
            FrameEvidence::LowerBound,
            FrameEvidence::ReceiverOnly,
            FrameEvidence::Unconfirmed,
        ] {
            assert_eq!(
                rate(
                    &c,
                    28,
                    FrameObservation {
                        kind,
                        ..observation
                    },
                    90_000
                ),
                None
            );
        }
        assert_eq!(rate(&c, 28, observation, 121_001), None);
        assert_eq!(rate(&c, 28, observation, 60_999), None);
        assert_eq!(rate(&c, 29, observation, 90_000), None);
        assert_eq!(rate(&c, 27, observation, 90_000), None);
        assert_eq!(
            rate(
                &c,
                28,
                FrameObservation {
                    available_at: Time(251_000),
                    ..observation
                },
                251_001
            ),
            None
        );
        c.path_changed(27);
        assert_eq!(rate(&c, 28, observation, 90_000), None);
        assert_eq!(
            rate(
                &c,
                29,
                FrameObservation {
                    frame: 28,
                    ..observation
                },
                90_000
            ),
            Some(18_000_000)
        );
    }

    #[test]
    fn repeated_old_pictures_cannot_replace_a_missing_decode() {
        let (mut c, mut g) = replay_drop();
        for i in 1..=5 {
            let now = Time(240_532 + u64::from(i) * 60_000);
            c.task(now, HD, true, 1_000);
            c.network(now, 0, 0);
            assert!(c.picture(now, HD, 60_000, 1_000, 0, 10_000));
            c.confirm_picture(if i <= 3 { 131 + i } else { 134 });
            g.on_frame(now, 1_000, true, 2, 100, None);
            c.observe_fit(now, &mut g, 15, 132 + i, Some((22, 2, 100)));
        }
        assert_eq!(g.fps(), 15);
    }

    // These are the actual measured content sizes, budgets and QPs around
    // P0008/132. Times below are relative to that frame.
    fn replay_drop() -> (Capacity, FpsGovernor) {
        let mut c = Capacity::default();
        let mut g = FpsGovernor::new(20);
        for (at, frame, bytes, budget, qp) in [
            (0, 130, 211_435, 99_163, 22),
            (48_548, 131, 237_820, 87_023, 25),
            (240_532, 132, 92_562, 32_232, 25),
        ] {
            let now = Time(at);
            c.task(now, HD, true, 2_000);
            c.network(now, 79_203, 0);
            assert!(c.picture(now, HD, 90_000, 0, 40, 9_000));
            let before = g.fps();
            g.on_frame(now, 1_000, true, bytes, budget, None);
            c.observe_fit(now, &mut g, before, frame, Some((qp, bytes, budget)));
        }
        assert_eq!(g.fps(), 15);
        (c, g)
    }

    fn after_drop(c: &mut Capacity, g: &mut FpsGovernor, pictures: bool) {
        for (at, frame, bytes, budget, qp) in [
            (67_370, 133, 204, 135_415, 35),
            (133_107, 134, 7_046, 122_349, 23),
            (192_477, 135, 216, 153_323, 30),
            (285_981, 136, 33_439, 142_033, 21),
        ] {
            let now = Time(at + 240_532);
            c.task(now, HD, true, 2_000);
            c.network(now, 4_910, 0);
            assert!(c.picture(now, HD, 80_000, 0, 40, 11_000));
            if pictures {
                c.confirm_picture(frame - 1);
            }
            assert_eq!(g.fps(), 15);
            g.on_frame(now, 1_000, true, bytes, budget, None);
            c.observe_fit(now, g, 15, frame, Some((qp, bytes, budget)));
        }
    }

    #[test]
    fn sixty_hz_source_recovers_to_the_effective_motion_rate() {
        let mut c = Capacity::default();
        let mut g = FpsGovernor::new(60);
        for frame in 1_u32..=9 {
            let at = Time(u64::from(frame) * 40_000);
            c.task(at, HD, true, 1_000);
            c.network(at, 0, 0);
            assert!(c.picture(at, HD, 15_000, 0, 0, 5_000));
            c.confirm_picture(frame - 1);
            g.on_start_with_service(at, PERIOD_US);
            let before = g.motion_fps();
            let bytes = if frame <= 4 { 300 } else { 20 };
            g.on_output(
                at,
                1_000,
                true,
                bytes,
                100,
                OutputQuality::OfficeMeasured {
                    qp: 22,
                    grace: true,
                },
            );
            c.observe_fit(at, &mut g, before, frame, Some((22, bytes, 100)));
            assert_eq!(
                g.motion_fps(),
                if (4..9).contains(&frame) { 25 } else { 30 }
            );
        }
    }

    #[test]
    fn content_step_can_recover_once_after_confirmed_drain() {
        let (mut c, mut g) = replay_drop();
        after_drop(&mut c, &mut g, true);
        assert_eq!(g.fps(), 20);
        assert!(g.take_change().unwrap().contains("office_burst_recovered"));
        for i in 0..3 {
            let now = Time(590_000 + 50_000 * i);
            let before = g.fps();
            g.on_frame(now, 1_000, true, 300, 100, None);
            c.observe_fit(now, &mut g, before, 137, Some((24, 300, 100)));
        }
        assert_eq!(g.fps(), 15);
        assert!(c.burst.is_none(), "no immediate second rescue");
    }

    #[test]
    fn small_frames_alone_cannot_revoke_a_drop() {
        let (mut c, mut g) = replay_drop();
        after_drop(&mut c, &mut g, false);
        assert_eq!(g.fps(), 15);
        let (mut c, mut g) = replay_drop();
        c.network(Time(280_000), 112_000, 142);
        after_drop(&mut c, &mut g, true);
        assert_eq!(g.fps(), 15);
        let (mut c, mut g) = replay_drop();
        c.reset_decoder();
        after_drop(&mut c, &mut g, true);
        assert_eq!(g.fps(), 15);
    }

    #[test]
    fn burst_evidence_expires_and_must_be_consecutive() {
        for (at, id, sample) in [
            (550_000, 133, None),
            (550_000, 134, Some((20, 1, 100))),
            (550_000, 133, Some((20, 76, 100))),
            (550_000, 133, Some((37, 1, 100))),
            (1_740_532, 133, Some((20, 1, 100))),
        ] {
            let (mut c, mut g) = replay_drop();
            c.observe_fit(Time(at), &mut g, 15, id, sample);
            assert!(c.burst.is_none());
        }
    }
}
