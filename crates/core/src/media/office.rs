//! Per-session office video timings. All sample times use the sender's local clock.
//! Neither idle source FPS nor the arrival rate of coalesced reports measures decoder speed.
use crate::estimator::{FrameEvidence, FrameObservation};
use crate::governor::{FpsGovernor, DOWN_AFTER, QP_QUALITY_SPENT, UP_AFTER_US};
use crate::scale::MotionTarget;
use crate::Time;

const FRESH_US: u64 = 200_000;
const DECODER_HORIZON_US: u64 = 750_000;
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
    pub count: usize,
    pub first: Time,
    pub smallest: u64,
    pub total: u64,
}

#[derive(Eq, PartialEq)]
enum PictureSample {
    Accepted,
    Renewed,
    Rejected,
}

struct PeerTiming {
    assembly: Option<u32>,
    age: u32,
    queue: u32,
    service: u32,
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
    // 最近一次能证明慢端限速仍有必要的时刻。不能作为可提速的设备样本。
    guard_at: Option<Time>,
    drain_until: Option<Time>,
    delivered_run: Option<(u32, u32)>,
    drained: u8,
    pressure: Option<Time>,
    pressure_since: Option<Time>,
    peer_size: Option<(u16, u16)>,
    local: Option<((u16, u16), bool)>,
    last_clean: Option<Time>,
    last_loss: Option<Time>,
    interrupted: Option<Time>,
    receipts: std::collections::VecDeque<Receipt>,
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
        self.break_delivery_run();
        self.path_floor = last_frame;
        self.receipts.clear();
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
        route_goal: Option<MotionTarget>,
    ) -> Option<MotionWindow> {
        if id <= self.path_floor || self.interrupted.is_some_and(|at| at >= published) {
            return None;
        }
        if let Some(last) = self.receipts.back() {
            if id <= last.id {
                return None;
            }
            if last.id.checked_add(1) != Some(id) || last.published >= published {
                self.receipts.clear();
            }
        }
        // 常规只看最近三张。若关键帧测速因换路失效，取覆盖整幅预计字节
        // 且实际速率也足够的最短连续窗口。最多覆盖 60 Hz 下的一个升档时限，含端点。
        let cap = if route_goal.is_some() {
            usize::try_from((crate::scale::UP_WITHIN_US * 60).div_ceil(1_000_000) + 1).unwrap_or(3)
        } else {
            3
        };
        while self.receipts.len() >= cap
            || self
                .receipts
                .front()
                .is_some_and(|r| published.since(r.published) >= crate::scale::UP_WITHIN_US)
        {
            self.receipts.pop_front();
        }
        self.receipts.push_back(Receipt {
            id,
            published,
            bytes,
        });
        let mut smallest = u64::MAX;
        let mut total = 0u64;
        for (i, frame) in self.receipts.iter().rev().enumerate() {
            total = total.checked_add(frame.bytes)?;
            smallest = smallest.min(frame.bytes);
            if i >= 2
                && route_goal.is_none_or(|goal| {
                    let elapsed = goal.now.since(frame.published);
                    total >= goal.bytes
                        && elapsed != 0
                        && total.saturating_mul(8_000_000) / elapsed >= goal.min_bps
                })
            {
                return Some(MotionWindow {
                    count: i + 1,
                    first: frame.published,
                    smallest,
                    total,
                });
            }
        }
        None
    }

    // 逐包缺口已证实。撤销额外开支与恢复证据，不虚构本轮汇总丢包率。
    pub(super) fn current_gap(&mut self, now: Time) {
        self.interrupt_motion(now);
        self.last_clean = None;
        self.last_loss = Some(now);
        self.burst = None;
        self.pressure = Some(now);
    }

    pub(super) fn interrupt_motion(&mut self, now: Time) {
        self.interrupted = Some(now);
        self.receipts.clear();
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
        self.guard_at = None;
        self.drain_until = None;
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

    // 只使用已经发布、确实结算的连续帧。跳号或参考链变化中断证据。
    pub(super) fn break_delivery_run(&mut self) {
        self.delivered_run = None;
        self.drain_until = None;
    }

    pub(super) fn delivered(&mut self, frame: u32) {
        let start = match self.delivered_run {
            Some((start, end)) if end.checked_add(1) == Some(frame) => start,
            _ => {
                self.break_delivery_run();
                frame
            }
        };
        self.delivered_run = Some((start, frame));
    }

    pub(super) fn delivered_after(&self, frame: u32) -> Option<u32> {
        self.delivered_run
            .filter(|&(start, _)| frame >= start)
            .and_then(|(_, end)| end.checked_sub(frame))
    }

    /// 旧路径的已知帧可以结算，但不能建立或撤销新路径上的解码限速。
    pub(super) fn stage(
        &mut self,
        now: Time,
        submitted: Option<Time>,
        envelope: &crate::stage_feedback::Envelope,
    ) {
        use crate::stage_feedback::{DecodeResult, Record};
        let identity = envelope.record.identity();
        if identity.frame <= self.path_floor {
            return;
        }
        let Record::ReceiveDone {
            result: DecodeResult::Picture,
            assembly,
            queue,
            service,
            ..
        } = envelope.record
        else {
            self.reset_decoder();
            return;
        };
        let timing = PeerTiming {
            assembly: assembly.get(),
            age: envelope.report_age.get().unwrap_or(u32::MAX),
            queue: queue.get().unwrap_or(u32::MAX),
            service: service.get().unwrap_or(0),
        };
        let frame = identity.frame;
        // 只数紧接本帧且收端已明确 ACK 的连续后继。组帧成功并不等同已经显示。
        let ahead = self.delivered_after(frame).unwrap_or_default();
        let was_draining = self.drain_until(now).is_some();
        let sample = self.measure_picture(
            now,
            (identity.header.width, identity.header.height),
            submitted.map_or(u64::MAX, |ts| now.since(ts)),
            timing,
        );
        if sample == PictureSample::Accepted {
            self.confirm_picture(frame);
        }
        // 仅在预计积压会超出观测窗口时进入排空。续期不能开始新的停发。
        // 保留一帧待解和一帧在解。下个有效回报可提前放行，沉默时自动到期。
        if sample != PictureSample::Rejected {
            let service = u64::from(service.get().unwrap_or_default());
            let risk = service * u64::from(ahead) > DECODER_HORIZON_US;
            self.drain_until = (self.guard_us > PERIOD_US
                && service > 2 * PERIOD_US
                && queue.get().is_some_and(|q| u64::from(q) >= service)
                && ahead > 2
                && (was_draining || (risk && sample == PictureSample::Accepted)))
                .then(|| now.plus(FRESH_US));
        }
    }

    pub(super) fn drain_until(&self, now: Time) -> Option<Time> {
        self.drain_until.filter(|&deadline| now < deadline)
    }

    /// 未附组帧耗时的采样入口。保留原采样窗口，不可延续超龄积压。
    pub fn picture(
        &mut self,
        now: Time,
        size: (u16, u16),
        elapsed_us: u64,
        age: u32,
        queue: u32,
        service: u32,
    ) -> bool {
        self.measure_picture(
            now,
            size,
            elapsed_us,
            PeerTiming {
                assembly: None,
                age,
                queue,
                service,
            },
        ) == PictureSample::Accepted
    }

    /// A slow decoder may have spent most of its delivery time waiting in its
    /// own queue. Only use that exception for overload, never as headroom.
    fn measure_picture(
        &mut self,
        now: Time,
        size: (u16, u16),
        elapsed_us: u64,
        timing: PeerTiming,
    ) -> PictureSample {
        let PeerTiming {
            assembly,
            age: age_us,
            queue: queue_us,
            service: service_us,
        } = timing;
        let service = u64::from(service_us);
        let queue = u64::from(queue_us);
        let age = u64::from(age_us);
        let consistent =
            u64::from(assembly.unwrap_or_default()) + queue + service + age <= elapsed_us;
        let slow = consistent && service > PERIOD_US && elapsed_us - queue <= FRESH_US;
        if !consistent
            || (elapsed_us > FRESH_US && (!slow || elapsed_us > DECODER_HORIZON_US))
            || age > PERIOD_US
        {
            // 已经在排队的帧可能很旧，但解码刚刚完成。仅当最近慢端回报连续、
            // 排队以外的耗时仍新鲜，且所有已知耗时能由本地实测包龄解释时，
            // 维持原限速。不能凭这种回报建立新限速、改变速率或确认提速。
            let renew = slow
                && elapsed_us > DECODER_HORIZON_US
                && age <= PERIOD_US
                && queue_us != u32::MAX
                && queue >= service
                && assembly.is_some()
                && self.guard_us > PERIOD_US
                && self
                    .guard_at
                    .is_some_and(|at| now >= at && now.since(at) <= FRESH_US)
                && self.local.is_some_and(|(s, _)| s == size)
                && self.peer_size == Some(size);
            if renew {
                self.guard_at = Some(now);
            }
            // 回程晚到不证明慢端已经恢复。重新累计可提速的样本数。
            self.decoder.n = 0;
            self.burst = None;
            self.drained = 0;
            return if renew {
                PictureSample::Renewed
            } else {
                PictureSample::Rejected
            };
        }
        if self.local.is_none_or(|(s, _)| s != size)
            || size.0 == 0
            || size.1 == 0
            || service_us == 0
            || service_us == u32::MAX
            || queue_us == u32::MAX
        {
            self.reset_decoder();
            return PictureSample::Rejected;
        }
        self.decoded(now, size, queue_us, service_us);
        PictureSample::Accepted
    }
    fn decoded(&mut self, now: Time, size: (u16, u16), queue_us: u32, service_us: u32) {
        if self.peer_size != Some(size)
            || self
                .guard_at
                .is_none_or(|at| now.since(at) > DECODER_HORIZON_US)
        {
            self.reset_decoder();
            self.peer_size = Some(size);
        }
        let queue = u64::from(queue_us);
        let service = u64::from(service_us);
        // 慢端可能由本地排期主动间隔超过 200ms。排空连续性容许一拍
        // 回报抖动，设备提速所需的真实采样窗口仍为 FRESH_US。
        let continuity = FRESH_US.max(self.guard_us + PERIOD_US);
        if self
            .decoder
            .at
            .is_none_or(|t| now < t || now.since(t) > continuity)
        {
            self.drained = 0;
        }
        let rising_slow = self.decoder.fresh(now)
            && self.decoder.n > 0
            && self.decoder.last > 2 * PERIOD_US
            && service > 2 * PERIOD_US
            && queue >= service
            && queue > self.queue_us;
        self.decoder.push(now, service);
        self.guard_at = Some(now);
        self.queue_us = queue;
        let mean = self.decoder.mean;
        let sustainable = service <= PERIOD_US || (self.decoder.n >= 3 && mean <= PERIOD_US);
        self.drained = if queue < PERIOD_US / 2 && sustainable {
            self.drained.saturating_add(1)
        } else {
            0
        };
        // 用实际服务窗口而非连续慢样本。交替快慢时也须更新限速，积压
        // 超过一帧才额外留出排空时间，最多每帧多等一个服务周期的四分之一。
        // 过期后首张快速完成会重置均值。须连续观察到两次低排队才放开限速。
        if self.drained >= 2 {
            self.guard_us = 0;
        } else if mean > PERIOD_US
            && (self.decoder.n >= 3 || rising_slow)
            && (service > PERIOD_US || self.guard_us == 0 || queue > mean)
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
        if self
            .guard_at
            .is_some_and(|at| now.since(at) <= DECODER_HORIZON_US)
        {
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
    fn a_migrated_motion_window_requires_paid_bytes_three_receipts_and_no_pressure() {
        let mut c = Capacity::default();
        c.path_changed(5);
        c.network(Time(210_000), 0, 0);
        let bytes = [335, 2273, 4506, 569, 1457, 4321, 4916, 3575];
        let mut result = None;
        for (i, b) in (0u32..).zip(bytes) {
            assert!(result.is_none());
            result = c.motion_receipt(
                6 + i,
                Time(225_100 + u64::from(i) * 33_000),
                b,
                Some(MotionTarget {
                    bytes: 21_813,
                    min_bps: 599_040,
                    now: Time(485_032),
                }),
            );
        }
        let r = result.unwrap();
        assert_eq!((r.count, r.first, r.total), (8, Time(225_100), 21_952));
        c.current_gap(Time(485_100));
        assert!(c.last_clean.is_none() && c.burst.is_none());
        assert_eq!(c.last_loss, Some(Time(485_100)));
        for id in 14..=16 {
            let r = c.motion_receipt(
                id,
                Time(500_000 + u64::from(id - 14) * 30_000),
                26_000,
                Some(MotionTarget {
                    bytes: 21_813,
                    min_bps: 599_040,
                    now: Time(600_000),
                }),
            );
            assert_eq!(r.is_some(), id == 16);
        }
    }

    #[test]
    fn migrated_window_may_need_more_than_the_first_suffix_that_paid_the_bytes() {
        let mut c = Capacity::default();
        let mut witness = None;
        for (i, size) in (0u32..).zip([1800, 1800, 5000, 1800, 1800, 5000]) {
            let sent = Time(20_000 + u64::from(i) * 33_333);
            witness = c.motion_receipt(
                i + 1,
                sent,
                size,
                Some(MotionTarget {
                    bytes: 8_400,
                    min_bps: 599_040,
                    now: sent.plus(50_000),
                }),
            );
        }
        // 末三帧虽有 8600 B，含回程仅 590 kbps。增加一帧可实证 725 kbps。
        let w = witness.unwrap();
        assert_eq!((w.count, w.first, w.total), (4, Time(86_666), 13_600));
    }

    #[test]
    fn motion_run_is_consecutive_distinct_and_local_to_one_path() {
        let mut c = Capacity::default();
        let add = |c: &mut Capacity, id| {
            c.motion_receipt(id, Time(u64::from(id) * 100), u64::from(id) * 10, None)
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

    fn backlog(
        c: &mut Capacity,
        at: Time,
        size: (u16, u16),
        elapsed: u64,
        age: u32,
        queue: u32,
        service: u32,
    ) -> bool {
        c.measure_picture(
            at,
            size,
            elapsed,
            PeerTiming {
                assembly: Some(0),
                age,
                queue,
                service,
            },
        ) == PictureSample::Accepted
    }

    fn slow_queue() -> Capacity {
        let mut c = Capacity::default();
        c.task(Time::ZERO, HD, true, 5_000);
        for i in 0..3 {
            assert!(c.picture(
                Time(450_000 + i * 150_000),
                HD,
                450_000 + i * 140_000,
                10_000,
                u32::try_from(280_000 + i * 140_000).unwrap(),
                150_000
            ));
        }
        c
    }

    #[test]
    fn continuous_backlog_only_renews_an_active_limit_and_must_drain() {
        let mut c = slow_queue();
        let interval = c.interval_us(Time(750_000));
        assert!(interval >= 150_000);
        for i in 1..=8 {
            let at = Time(750_000 + i * 150_000);
            assert!(!backlog(&mut c, at, HD, 840_000, 10_000, 670_000, 150_000));
            assert_eq!(c.interval_us(at), interval);
            assert!(!c.spare(at));
        }
        assert_eq!(c.summary(Time(1_950_000)).1, None);
        assert_eq!(c.interval_us(Time(2_700_000)), interval);
        assert_eq!(c.interval_us(Time(2_700_001)), NORMAL_US);
        // 回到可采样范围不应丢掉仍然有效的限速。
        assert!(c.picture(Time(2_100_000), HD, 600_000, 10_000, 430_000, 150_000));
        assert_eq!(c.interval_us(Time(2_100_000)), interval);
        assert!(c.picture(Time(2_110_000), HD, 25_000, 0, 0, 10_000));
        assert_eq!(c.interval_us(Time(2_110_000)), interval);
        assert!(c.picture(Time(2_120_000), HD, 25_000, 0, 0, 10_000));
        assert_eq!(c.interval_us(Time(2_120_000)), NORMAL_US);
    }

    #[test]
    fn a_fast_completion_behind_the_backlog_cannot_reopen_admission() {
        let mut c = slow_queue();
        let limit = c.interval_us(Time(750_000));
        assert!(!backlog(
            &mut c,
            Time(900_000),
            HD,
            840_000,
            10_000,
            670_000,
            150_000
        ));
        assert!(c.picture(Time(940_000), HD, 130_000, 5_000, 100_000, 10_000));
        assert_eq!(c.interval_us(Time(940_000)), limit);
        assert!(c.picture(Time(970_000), HD, 26_000, 5_000, 0, 10_000));
        assert_eq!(c.interval_us(Time(970_000)), limit);
        assert!(c.picture(Time(1_000_000), HD, 26_000, 5_000, 0, 10_000));
        assert_eq!(c.interval_us(Time(1_000_000)), NORMAL_US);
    }

    #[test]
    fn one_empty_queue_is_insufficient_even_with_a_low_mean() {
        let mut c = slow_queue();
        let interval = c.interval_us(Time(750_000));
        assert!(!backlog(
            &mut c,
            Time(900_000),
            HD,
            840_000,
            10_000,
            670_000,
            150_000
        ));
        for i in 0..2 {
            assert!(c.picture(
                Time(940_000 + i * 20_000),
                HD,
                130_000,
                5_000,
                100_000,
                10_000
            ));
        }
        assert!(c.picture(Time(1_010_000), HD, 50_000, 0, 0, 40_000));
        assert_eq!(c.interval_us(Time(1_010_000)), interval);
    }

    #[test]
    fn inconsistent_or_incomplete_durations_cannot_refresh_the_guard() {
        let mut c = slow_queue();
        assert!(!c.picture(Time(900_000), HD, 840_000, 10_000, 670_000, 150_000));
        assert!(!c.picture(Time(920_000), HD, 20_000, 0, 100_000, 10_000));
        assert!(
            c.measure_picture(
                Time(930_000),
                HD,
                20_000,
                PeerTiming {
                    assembly: Some(11_000),
                    age: 1_000,
                    queue: 0,
                    service: 10_000
                }
            ) == PictureSample::Rejected
        );
        assert_eq!(c.interval_us(Time(1_500_001)), NORMAL_US);
    }

    #[test]
    fn a_backlog_receipt_needs_current_identity_and_all_wire_durations() {
        use crate::stage_feedback::{DecodeResult, DurationUs, Envelope, Identity, Record};
        use crate::video::{Codec, FrameHeader};
        for (frame, assembly, renew) in [
            (9, Some(10_000), true),
            (9, Some(10_001), false),
            (9, None, false),
            (8, Some(0), false),
        ] {
            let mut c = slow_queue();
            c.begin_office(8);
            let id = Identity {
                frame,
                reference: frame - 1,
                header: FrameHeader {
                    codec: Codec::H264,
                    key: false,
                    width: HD.0,
                    height: HD.1,
                },
            };
            let envelope = Envelope {
                feedback: None,
                record: Record::receive_done(
                    id,
                    DecodeResult::Picture,
                    assembly,
                    Some(670_000),
                    Some(150_000),
                ),
                report_age: DurationUs::measured(10_000),
            };
            let parsed = Envelope::decode(&envelope.encode(1200).unwrap()).unwrap();
            for i in 9..=16 {
                c.delivered(i);
            }
            c.stage(Time(900_000), Some(Time(60_000)), &parsed);
            assert_eq!(c.drain_until(Time(900_000)), None);
            assert_eq!(c.interval_us(Time(1_500_001)) > NORMAL_US, renew);
        }
    }

    #[test]
    fn same_tick_picture_can_cancel_drain_and_a_missing_ack_cannot_start_it() {
        use crate::stage_feedback::{DecodeResult, DurationUs, Envelope, Identity, Record};
        use crate::video::{Codec, FrameHeader};
        let receipt = |frame, queue, service| Envelope {
            feedback: None,
            record: Record::receive_done(
                Identity {
                    frame,
                    reference: frame - 1,
                    header: FrameHeader {
                        codec: Codec::H264,
                        key: false,
                        width: HD.0,
                        height: HD.1,
                    },
                },
                DecodeResult::Picture,
                Some(4_000),
                Some(queue),
                Some(service),
            ),
            report_age: DurationUs::measured(1_000),
        };
        for (missing, held) in [(None, true), (Some(12), false)] {
            let mut c = slow_queue();
            for i in 9..=16 {
                if missing != Some(i) {
                    c.delivered(i);
                }
            }
            let at = Time(900_000);
            c.stage(at, Some(Time(530_000)), &receipt(9, 210_000, 150_000));
            assert_eq!(c.drain_until(at), held.then_some(Time(1_100_000)));
            assert_eq!(c.drain_until(Time(1_100_000)), None);
            c.stage(at, Some(Time(875_000)), &receipt(16, 0, 4_000));
            assert_eq!(c.drain_until(at), None);
        }
        let mut c = slow_queue();
        for i in 9..=16 {
            c.delivered(i);
        }
        c.stage(
            Time(900_000),
            Some(Time(200_000)),
            &receipt(9, 540_000, 150_000),
        );
        let at = Time(1_050_000);
        c.stage(at, Some(Time(210_000)), &receipt(10, 680_000, 150_000));
        assert_eq!(c.drain_until(at), Some(Time(1_250_000)));
        c.stage(at, Some(Time(220_000)), &receipt(14, 670_000, 150_000));
        assert_eq!(c.drain_until(at), None);

        let mut c = slow_queue();
        for i in 9..=16 {
            c.delivered(i);
        }
        c.stage(
            Time(900_000),
            Some(Time(60_000)),
            &receipt(9, 670_000, 150_000),
        );
        assert_eq!(c.drain_until(Time(900_000)), None);
    }

    #[test]
    fn sender_limited_fast_samples_can_release_a_guard_longer_than_freshness() {
        let mut c = Capacity::default();
        for i in 1..=3 {
            c.decoded(Time(i * 180_000), HD, 360_000, 180_000);
        }
        assert_eq!(c.interval_us(Time(540_000)), 225_000);
        c.decoded(Time(765_000), HD, 0, 4_000);
        assert_eq!(c.interval_us(Time(765_000)), 225_000);
        c.decoded(Time(990_000), HD, 0, 4_000);
        assert_eq!(c.interval_us(Time(990_000)), NORMAL_US);
        assert!(!c.decoder.room(Time(990_000)));
    }

    #[test]
    fn two_slow_samples_need_growing_backlog_to_brake_early() {
        for (q, expected) in [(149_999, false), (150_000, true)] {
            let mut c = Capacity::default();
            c.decoded(Time(200_000), HD, 100_000, 150_000);
            assert_eq!(c.interval_us(Time(200_000)), NORMAL_US);
            c.decoded(Time(350_000), HD, q, 150_000);
            assert_eq!(c.interval_us(Time(350_000)) > NORMAL_US, expected);
        }
        let mut c = slow_queue();
        for t in [850_000, 1_100_000] {
            c.decoded(Time(t), HD, 0, 4_000);
            assert!(c.interval_us(Time(t)) > NORMAL_US);
        }
        c.decoded(Time(1_120_000), HD, 0, 4_000);
        assert_eq!(c.interval_us(Time(1_120_000)), NORMAL_US);
    }

    #[test]
    fn old_pictures_cannot_establish_or_restart_a_dormant_limit() {
        for (at, size, elapsed, age, queue, service) in [
            (950_001, HD, 840_000, 10_000, 670_000, 150_000),
            (900_000, HD, 840_000, 33_334, 670_000, 150_000),
            (900_000, HD, 840_000, 10_000, 690_000, 150_000),
            (900_000, HD, 840_000, 10_000, 600_000, 150_000),
            (900_000, HD, 840_000, 10_000, 670_000, 10_000),
            (900_000, (320, 240), 840_000, 10_000, 670_000, 150_000),
            (900_000, HD, u64::MAX, 0, u32::MAX, 150_000),
        ] {
            let mut c = slow_queue();
            assert!(!backlog(
                &mut c,
                Time(at),
                size,
                elapsed,
                age,
                queue,
                service
            ));
            assert_eq!(c.interval_us(Time(1_500_001)), NORMAL_US);
        }
        let mut c = slow_queue();
        c.path_changed(8);
        c.task(Time(850_000), HD, true, 5_000);
        for i in 0..5 {
            let now = Time(900_000 + i * 150_000);
            assert!(!backlog(&mut c, now, HD, 840_000, 10_000, 670_000, 150_000));
            assert_eq!(c.interval_us(now), NORMAL_US);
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
