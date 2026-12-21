//! Desktop content policy and codec adapters for a single authenticated screen.
//! Only WebRTC chooses the transport rate and paces packets. Source scheduling
//! consumes its video allocation and never waits for ACKs or drains a send queue.
mod stamp;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use peerdesk_core::frame::Frame;
use peerdesk_core::policy::ContentPolicy;
use peerdesk_core::record::{self, FrameClass, FrameOutcome};
use peerdesk_core::scale::{self, FULL_PERMILLE};
use peerdesk_core::video::{Codec, FrameHeader, Pace, VideoDecoder, VideoEncoder};
use peerdesk_core::{Error, Time};
use peerdesk_media::H264Encoder;
use peerdesk_rtc::{Decoded, Encoded, Sample};
use stamp::Stamp;

const SECOND: u64 = 1_000_000;
// Same quiet interval as H264Encoder's end-of-motion refinement.
const STILL_US: u64 = 200_000;
// A 12 px office glyph retains about 10 px in the encoded image. This is a
// spatial limit, not a substitute for testing actual decoded text.
const TEXT_SCALE: u16 = 834;
const MAX_FPS: u32 = 60;

/// 已完成编码且被 WebRTC 接收的访问单元。真实出网统计另取原生 RTP 计数器。
#[derive(Debug)]
pub struct SendRecord {
    pub frame: record::Frame,
    pub captured_at: Option<Time>,
    pub source: u64,
    #[cfg(feature = "rtc-sim")]
    pub rtc_estimate: Option<(u64, u8, u8)>,
    pub backend: String,
    pub took_us: u64,
}

#[derive(Debug, Default)]
struct Feedback {
    emitted_source: u64,
    sparse: SparseMotion,
    completed_refresh: u64,
    poll_at: Option<Time>,
    rate: Option<u32>,
    records: VecDeque<SendRecord>,
    #[cfg(feature = "rtc-sim")]
    waits: Vec<(Time, u64, u128, u64)>,
}

// Full-resolution P pictures are often cheaper than restarting H.264 at
// half size. Use the captured change rate and actual cost of consecutive
// accepted pictures. Skipped captures invalidate this evidence.
#[derive(Debug, Default)]
struct SparseMotion {
    pictures: VecDeque<MotionPicture>,
}

#[derive(Debug)]
struct MotionPicture {
    at: Time,
    source: u64,
    generation: u64,
    size: (u16, u16),
    bytes: u32,
    synchronous_software: bool,
}

struct MotionCheck {
    now: Time,
    source: u64,
    changed: bool,
}

impl SparseMotion {
    fn observe(&mut self, picture: MotionPicture) {
        // Retain a full window plus one sample to detect overflow.
        const HISTORY: usize = (MAX_FPS as u64 * STILL_US / SECOND + 1) as usize;
        if self.pictures.len() >= HISTORY {
            self.pictures.pop_front();
        }
        self.pictures.push_back(picture);
    }

    fn fits(
        &self,
        check: MotionCheck,
        generation: u64,
        size: (u16, u16),
        rate: Option<u32>,
        fps: u32,
    ) -> bool {
        let MotionCheck {
            now,
            source,
            changed,
        } = check;
        let Some(bps) = rate.filter(|r| *r > 0 && (1..=MAX_FPS).contains(&fps)) else {
            return false;
        };
        let hz = u64::from(fps);
        let rate = u64::from(bps);
        let mut demand = 0u64;
        let mut n = 0u64;
        let mut latest_fits = false;
        let mut burst_fits = true;
        let mut expected = None;
        let mut current = 0;
        for p in self
            .pictures
            .iter()
            .rev()
            .take_while(|p| now.since(p.at) < STILL_US)
        {
            if p.generation != generation || p.size != size || p.at > now {
                return false;
            }
            if let Some(id) = expected {
                if p.source.checked_add(1) != Some(id) {
                    return false;
                }
            } else {
                if !(p.source..=p.source.saturating_add(1)).contains(&source) {
                    return false;
                }
                latest_fits = u64::from(p.bytes) * 8 * hz <= rate;
                // The current source counts toward cadence even if the
                // encoder has not yet accepted a picture for it.
                current = source - p.source;
            }
            expected = Some(p.source);
            demand += u64::from(p.bytes) * 8 * hz;
            n += 1;
            // Newest first. Any burst ending at the latest accepted AU can
            // exceed its allocation by at most one slot. Reprice the entire
            // history on a rate cut. This does not estimate the pacer queue.
            burst_fits &= demand <= rate * (n + 1);
        }
        // Reprice the two most recent sparse changes. Keep the original
        // boundary (one tick of sampling jitter), but never expand a dense
        // window or charge time spent retrying the same pending capture.
        let sparse_limit = hz.min(30) * STILL_US;
        if (1..=2).contains(&n) && current == 1 && 3 * SECOND < sparse_limit {
            let mut history = self.pictures.iter().rev();
            let (Some(last), Some(prev)) = (history.next(), history.next()) else {
                return false;
            };
            if now.since(prev.at) >= STILL_US + SECOND.div_ceil(hz)
                || prev.at >= last.at
                || last.at.since(prev.at) >= STILL_US
                || prev.generation != generation
                || prev.size != size
                || prev.source.checked_add(1) != Some(last.source)
            {
                return false;
            }
            // Charge each AU only for the interval *after* it was offered,
            // capped at two nominal slots. No pooling, queue or delivery
            // assumption. Delayed codec output has no usable time anchor.
            let fits_interval = |p: &MotionPicture, until: Time| {
                let bits = u64::from(p.bytes) * 8;
                p.synchronous_software
                    && bits * hz <= 2 * rate
                    && bits * SECOND <= rate * until.since(p.at)
            };
            if changed && fits_interval(prev, last.at) && fits_interval(last, now) {
                return true;
            }
            if n == 1 {
                return latest_fits && u64::from(prev.bytes) * 8 * hz <= rate;
            }
        }
        if n < 2 || demand > rate * n {
            return false;
        }
        if (n + current) * SECOND < sparse_limit {
            return latest_fits;
        }
        // Only dense high-cadence motion may span two slots for one AU.
        // The pending source adds no credit to either cost check.
        fps > 30 && n * SECOND <= hz * STILL_US && burst_fits
    }
}

type Shared = Arc<Mutex<Feedback>>;

fn feedback(shared: &Shared) -> MutexGuard<'_, Feedback> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Rational absolute ticks: a late wake only advances to the next future slot.
/// Repeated early notifications do not move the phase forward.
#[derive(Debug, Clone, Copy)]
struct Ticks {
    base: Time,
    next: Time,
    fps: u32,
}

impl Ticks {
    fn consume(&mut self, now: Time, fps: u32, restart: bool) {
        if restart || fps != self.fps {
            self.base = now;
            self.fps = fps;
        }
        let hz = u64::from(fps.max(1));
        let slot = now.since(self.base).saturating_mul(hz) / SECOND + 1;
        let delta = slot.saturating_mul(SECOND).div_ceil(hz);
        self.next = self.base.plus(delta).max(now.plus(1));
    }
}

#[derive(Debug)]
struct Adaptation {
    policy: ContentPolicy,
    ceiling: u32,
    fps: u32,
    scale: u16,
    candidate: Option<(Time, u16, u32)>,
    keep_native: bool,
}

impl Adaptation {
    fn new(ceiling: u32, policy: ContentPolicy) -> Self {
        let ceiling = ceiling.clamp(1, MAX_FPS);
        Self {
            policy,
            ceiling,
            fps: ceiling,
            scale: FULL_PERMILLE,
            candidate: None,
            keep_native: false,
        }
    }

    fn update(
        &mut self,
        now: Time,
        moving: bool,
        idle: u64,
        native: (u16, u16),
        view: Option<(u16, u16)>,
        rate: Option<u32>,
    ) {
        let floor = |(w, h): (u16, u16)| {
            (u64::from(w) * u64::from(h))
                .saturating_mul(scale::UP_MIN_BPS_PER_MEGAPIXEL)
                .div_ceil(1_000_000)
                .max(1)
        };
        let normal = floor(native);
        if !moving {
            // A new size requires an IDR. Refine the current size first on
            // brief pauses between keystrokes, especially on a narrow link.
            if idle >= scale::LONG_IDLE_US
                || (idle >= scale::IDLE_AFTER_US && rate.is_some_and(|r| u64::from(r) >= normal))
            {
                self.scale = FULL_PERMILLE;
            }
            self.fps = self.ceiling;
            self.candidate = None;
            return;
        }
        let Some(rate) = rate.filter(|&rate| rate > 0) else {
            self.candidate = None;
            return;
        };
        // Existing desktop evidence gives the minimum sustainable 30 Hz rate
        // per megapixel. Don't extrapolate upward because a large key arrived.
        let full = normal * u64::from(self.ceiling) / 30;
        let rate = u64::from(rate);
        let text = u64::from(TEXT_SCALE);
        let scale = if rate < full
            || (self.scale < FULL_PERMILLE && rate * text * text < full * 1_000_000)
        {
            TEXT_SCALE
        } else {
            FULL_PERMILLE
        };
        // Size can also be constrained by the viewer window. Charging for
        // invisible pixels would unnecessarily reduce the refresh rate.
        let size = scale::encode_size(native, scale, view);
        // Keep the motion cadence before reducing it. Estimate the same cost
        // for the actual viewer-constrained size on every route. Do not pay
        // for a resize that would produce the same pixels.
        let (scale, scaled) =
            if scale == TEXT_SCALE && rate * 30 < floor(size) * u64::from(self.ceiling) {
                let smaller = scale::encode_size(native, scale::START_PERMILLE, view);
                if smaller != size && floor(smaller) < floor(size) {
                    (scale::START_PERMILLE, floor(smaller))
                } else {
                    (scale, floor(size))
                }
            } else {
                (scale, floor(size))
            };
        let sustainable = rate.saturating_mul(30) / scaled.max(1);
        let fps = if sustainable >= u64::from(self.ceiling) {
            self.ceiling
        } else {
            self.policy
                .fps_steps
                .iter()
                .copied()
                .filter(|&f| f > 0 && u64::from(f) <= sustainable)
                .max()
                .unwrap_or_else(|| self.policy.min_fps())
                .clamp(1, self.ceiling)
        };
        if (scale, fps) == (self.scale, self.fps) {
            self.candidate = None;
            return;
        }
        let since = match self.candidate {
            Some((at, s, f)) if (s, f) == (scale, fps) => at,
            _ => now,
        };
        self.candidate = Some((since, scale, fps));
        // Falling capacity affects the codec immediately through SetRates.
        // Only sustained changes may rebuild a scaler or change source cadence.
        // A lower resolution can restore cadence in the same transition.
        // Reserve the slow recovery timer for upgrades at equal/larger size.
        let wait = if scale > self.scale || (scale == self.scale && fps > self.fps) {
            SECOND
        } else {
            STILL_US
        };
        // Do not reset the candidate. Dense motion, a price increase or
        // missing output revokes the exception at the next opportunity.
        if self.keep_native && self.scale == FULL_PERMILLE && scale < self.scale && fps == self.fps
        {
            return;
        }
        if now.since(since) >= wait {
            self.fps = fps;
            self.scale = scale;
            self.candidate = None;
        }
    }
}

// Native capture times are compared in whole milliseconds. Closeness alone is
// insufficient to retry: Push must also refuse the first change after idle.
const NATIVE_TIMESTAMP_STEP_US: u64 = 1_000;

#[derive(Debug, Default, PartialEq, Eq)]
enum SourceRetry {
    #[default]
    Normal,
    NearPreviousOffer,
    Scheduled,
}

/// One source per picture permission epoch. The caller enforces revocation
/// before sampling and on teardown, including when the desktop is still.
#[derive(Debug)]
pub struct Desktop {
    ticks: Ticks,
    adaptation: Adaptation,
    feedback: Shared,
    source: u64,
    generation: Option<u64>,
    seq: Option<u64>,
    capture_gap: Option<Time>,
    previous: Option<Frame>,
    captured_at: Time,
    inputs: u32,
    previous_offer: Option<Time>,
    retry: SourceRetry,
    previous_target: Option<(u16, u16)>,
    target: Option<(u16, u16)>,
    refresh_id: u64,
    refresh_pending: bool,
    motion: bool,
    stale: bool,
}

impl Desktop {
    #[must_use]
    pub fn new(fps: u32, max_bps: u64, policy: ContentPolicy) -> (Self, Encoder) {
        let shared = Arc::new(Mutex::new(Feedback::default()));
        let adaptation = Adaptation::new(fps, policy);
        let encoder = Encoder::new(
            adaptation.ceiling,
            max_bps.min(policy.max_bps),
            policy,
            shared.clone(),
        );
        let desktop = Self {
            ticks: Ticks {
                base: Time::ZERO,
                next: Time::ZERO,
                fps: adaptation.ceiling,
            },
            adaptation,
            feedback: shared,
            source: 0,
            generation: None,
            seq: None,
            capture_gap: None,
            previous: None,
            captured_at: Time::ZERO,
            inputs: 0,
            previous_offer: None,
            retry: SourceRetry::Normal,
            previous_target: None,
            target: None,
            refresh_id: 0,
            refresh_pending: false,
            motion: false,
            stale: false,
        };
        (desktop, encoder)
    }

    #[must_use]
    pub fn next_due(&self) -> Time {
        self.ticks.next
    }

    /// 供旁路流量分配参考。时隙间的源变化、未完成的关键帧或补清均占用媒体额度。
    /// 单纯为检查 PLI 而投递的静止心跳不算占用。
    #[must_use]
    pub fn busy(&self) -> bool {
        let fb = feedback(&self.feedback);
        self.motion
            || self.refresh_pending
            || self.refresh_id > fb.completed_refresh
            || fb.poll_at.is_some()
            || fb.emitted_source != self.source
    }

    /// Synchronous rejection before OnFrame. Native timestamps can collide
    /// when a change wakes the source just after a poll. In that case allow
    /// one new timestamp before the next normal slot. No reference changed.
    pub fn not_submitted(&mut self) {
        let previous = self.previous_offer.take();
        if let (Some(at), SourceRetry::NearPreviousOffer) = (previous, &self.retry) {
            self.ticks.next = at.plus(NATIVE_TIMESTAMP_STEP_US);
            self.retry = SourceRetry::Scheduled;
        }
    }

    pub fn refresh(&mut self) {
        self.refresh_pending = true;
    }

    #[must_use]
    pub fn target_size(&self) -> Option<(u16, u16)> {
        self.target
    }

    #[must_use]
    pub fn take_records(&mut self) -> Vec<SendRecord> {
        feedback(&self.feedback).records.drain(..).collect()
    }

    /// Offer time, source, unpaid bit-microseconds and media allocation.
    #[cfg(feature = "rtc-sim")]
    pub fn take_refine_waits(&mut self) -> Vec<(Time, u64, u128, u64)> {
        std::mem::take(&mut feedback(&self.feedback).waits)
    }

    /// frame, seq and generation must come from one successful screen read.
    /// `None` skips this opportunity. The next one samples the latest image.
    #[allow(clippy::too_many_arguments)]
    pub fn offer(
        &mut self,
        now: Time,
        frame: Frame,
        seq: Option<u64>,
        generation: u64,
        native: Option<(u16, u16)>,
        view: Option<(u16, u16)>,
        injected: u32,
    ) -> Option<Sample> {
        let native = native.unwrap_or_else(|| frame.size());
        let new_capture = self.generation != Some(generation);
        let changed = new_capture
            || match seq {
                Some(current) => self.seq != Some(current),
                None => self
                    .previous
                    .as_ref()
                    .is_none_or(|last| !frame.same_content(last)),
            };
        let idle = now.since(self.captured_at);
        let quiet = STILL_US.max(2 * SECOND.div_ceil(u64::from(self.ticks.fps)));
        let restart = new_capture || (changed && idle >= quiet);
        if changed {
            self.motion = !restart;
            self.source = self.source.saturating_add(1);
            self.stale = idle >= self.adaptation.policy.rate_stale_after_us;
            self.captured_at = now;
            self.inputs = injected;
            if new_capture {
                self.capture_gap = None;
            } else if let (Some(old), Some(new)) = (self.seq, seq) {
                if new != old.wrapping_add(1) {
                    self.capture_gap = Some(now);
                }
            }
            self.seq = seq;
            self.generation = Some(generation);
            self.previous = seq.is_none().then(|| frame.clone());
        } else if idle >= quiet {
            self.motion = false;
        }
        let (emitted, completed_refresh, poll_at, rate) = {
            let fb = feedback(&self.feedback);
            // When typing stops the oldest delta expires before the quiet
            // timer. Do not rebuild the codec for that same accepted image.
            // An actual change must prove affordability again.
            let same_picture = self.adaptation.keep_native
                && self.source == fb.emitted_source
                && !new_capture
                && self.previous_target == Some(scale::even_size(native));
            self.adaptation.keep_native = self.motion
                && self.capture_gap.is_none_or(|t| now.since(t) >= STILL_US)
                && !self.stale
                && !self.refresh_pending
                && self.refresh_id <= fb.completed_refresh
                && (same_picture
                    || fb.sparse.fits(
                        MotionCheck {
                            now,
                            source: self.source,
                            changed,
                        },
                        generation,
                        scale::even_size(native),
                        fb.rate,
                        self.adaptation.fps,
                    ));
            (fb.emitted_source, fb.completed_refresh, fb.poll_at, fb.rate)
        };
        if self.refresh_pending || new_capture {
            // Retries share an id. Distinct refreshes can arrive at the same
            // clock tick, including while the previous IDR is still in flight.
            self.refresh_id = self.refresh_id.saturating_add(1);
            self.refresh_pending = false;
        }
        let refresh_id = (self.refresh_id > completed_refresh).then_some(self.refresh_id);
        self.adaptation.update(
            now,
            self.motion,
            now.since(self.captured_at),
            native,
            view,
            rate,
        );
        let scale = self.adaptation.scale;
        self.target = Some(scale::even_size(scale::encode_size(native, scale, view)));
        // An empty wake advances the timer, but consumes no submission.
        // When a new capture arrives just after it, reuse at most one slot.
        // Rebase the clock so the displaced deadline cannot cause a burst.
        let early = now < self.ticks.next;
        if early && !restart {
            let period = SECOND.div_ceil(u64::from(self.adaptation.fps));
            if !changed || self.previous_offer.is_none_or(|at| now.since(at) < period) {
                return None;
            }
        }
        // Keep the due check and the caller's wakeup on the same clock.
        // A late retry starts its next period here, without a catch-up slot.
        let retrying = self.retry == SourceRetry::Scheduled;
        self.retry = SourceRetry::Normal;
        self.ticks
            .consume(now, self.adaptation.fps, restart || early || retrying);
        let dirty = emitted != self.source;
        // With zero-hertz disabled a PLI can set the next frame type without
        // waking a still source. A sparse unchanged offer services that flag.
        // The codec emits nothing unless there is work.
        let heartbeat = self
            .previous_offer
            .is_none_or(|last| now.since(last) >= STILL_US);
        if !dirty
            && poll_at.is_none_or(|at| now < at)
            && refresh_id.is_none()
            && !heartbeat
            && self.previous_target == self.target
        {
            return None;
        }
        if restart
            && !new_capture
            && dirty
            && refresh_id.is_none()
            && self
                .previous_offer
                .is_some_and(|at| now.since(at) < NATIVE_TIMESTAMP_STEP_US)
        {
            self.retry = SourceRetry::NearPreviousOffer;
        }
        self.previous_target = self.target;
        self.previous_offer = Some(now);
        Some(Sample {
            frame,
            source: self.source,
            generation,
            captured_at: self.captured_at,
            offered_at: now,
            inputs: self.inputs,
            view,
            scale_permille: scale,
            fps: self.adaptation.fps,
            changed: dirty,
            capture_seq: self.seq,
            stale: self.stale && dirty,
            refresh_id,
        })
    }
}

/// The token follows the codec's accepted submission, not the invocation which
/// happens to return its bytes. No video surfaces are retained in this queue.
#[derive(Debug)]
struct Submission {
    offered_at: Time,
    token: u32,
    source: u64,
    inputs: u32,
    captured_at: Time,
    refresh_id: Option<u64>,
    started: Instant,
    rtp_timestamp: u32,
    capture_us: i64,
    changed: bool,
    requested_key: bool,
    budget: u32,
    rate: u64,
    bandwidth: u32,
    scale: u16,
    interval: u64,
    size: (u16, u16),
}

/// 一个原生 Encode 调用至多产生一个待交接的输出，确认发生在同一调用返回前。
#[derive(Debug)]
struct Handoff {
    offered_at: Time,
    rtp_timestamp: u32,
    refresh_id: Option<u64>,
    requested_key: bool,
    bytes: u32,
    record: SendRecord,
}

/// Spending for optional updates of one static image, in bit-microseconds.
/// A new source replaces the old account. Only WebRTC manages the send queue.
#[derive(Debug, Default)]
struct RefinementBudget {
    debt: u128,
    last: Option<Time>,
    rate: u64,
}

impl RefinementBudget {
    fn observe(&mut self, now: Time, rate: u64) {
        if let Some(last) = self.last {
            if now < last {
                return;
            }
            // Use the lower observed allocation across a rate change. A pause
            // hidden upstream between Encode calls is not observable here.
            let spent = u128::from(now.since(last)) * u128::from(self.rate.min(rate));
            self.debt = self.debt.saturating_sub(spent);
        }
        self.last = Some(now);
        self.rate = rate;
    }

    fn accepted(&mut self, new_source: bool, bytes: u32) {
        if new_source {
            self.debt = 0;
        }
        self.debt = self
            .debt
            .saturating_add(u128::from(bytes) * 8 * u128::from(SECOND));
    }
}

#[derive(Debug)]
pub struct Encoder {
    refinement: RefinementBudget,
    h264: H264Encoder,
    feedback: Shared,
    fps: u32,
    max_bps: u64,
    policy: ContentPolicy,
    generation: Option<u64>,
    token: u32,
    emitted: u32,
    last_source: u64,
    pending: VecDeque<Submission>,
    handoff: Option<Handoff>,
    request_key: bool,
}

fn h264(fps: u32, max_bps: u64, policy: &ContentPolicy) -> H264Encoder {
    H264Encoder::with_max_bps(fps, max_bps)
        .with_policy(policy)
        .with_external_rate_control()
}

fn elapsed_us(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX)
}

impl Encoder {
    fn next_poll_at(&self) -> Option<Time> {
        if self.handoff.is_some() || self.request_key {
            Some(Time::ZERO)
        } else {
            self.h264.next_poll_at()
        }
    }

    fn new(fps: u32, max_bps: u64, policy: ContentPolicy, feedback: Shared) -> Self {
        Self {
            refinement: RefinementBudget::default(),
            h264: h264(fps, max_bps, &policy),
            feedback,
            fps,
            max_bps,
            policy,
            generation: None,
            token: 0,
            emitted: 0,
            last_source: 0,
            pending: VecDeque::new(),
            handoff: None,
            request_key: true,
        }
    }

    fn completed(
        &mut self,
        input: Submission,
        frame: peerdesk_core::video::EncodedFrame,
    ) -> Result<Encoded, Error> {
        let (header, payload) = FrameHeader::parse(&frame.payload)?;
        let (width, height) = input.size;
        if header.codec != Codec::H264
            || (
                header.width.saturating_add(header.width & 1),
                header.height.saturating_add(header.height & 1),
            ) != input.size
        {
            return Err(Error::Inconsistent("异步 H.264 输出的尺寸与输入不一致"));
        }
        let id = self.emitted.wrapping_add(1).max(1);
        let stamp = Stamp {
            id,
            source: input.source,
            inputs: input.inputs,
        };
        let annex_b = stamp.insert(payload)?;
        let key = header.key && peerdesk_media::annexb::has_idr(payload);
        let timing = self.h264.timing();
        let qp = timing.qp.or(frame.qp);
        let took_us = elapsed_us(input.started);
        let record = SendRecord {
            captured_at: Some(input.captured_at),
            source: input.source,
            #[cfg(feature = "rtc-sim")]
            rtc_estimate: self.h264.rtc_estimate(),
            backend: self.h264.backend_name(),
            took_us,
            frame: record::Frame {
                frame_id: id,
                captured_ago_us: None,
                class: FrameClass::of(key, input.changed),
                key_reason: timing.key_reason.into(),
                budget_bytes: Some(input.budget),
                outcome: FrameOutcome::NoFrameUnknown,
                scale_permille: Some(input.scale),
                size: Some(input.size),
                // A delayed output's current convert/encode timers belong to
                // a different invocation. Only total completion is attributable.
                timing: (input.token == self.token).then_some(record::Timing {
                    took_us,
                    scale_us: timing.scale_us,
                    convert_us: timing.convert_us,
                    wait_us: timing.wait_us,
                    encode_us: timing.encode_us,
                }),
                hardware: timing.hardware,
                qp,
                rate_bps: Some(input.rate),
                link_bps: (input.bandwidth > 0).then_some(u64::from(input.bandwidth)),
                interval_us: Some(input.interval),
            },
        };
        self.handoff = Some(Handoff {
            offered_at: input.offered_at,
            rtp_timestamp: input.rtp_timestamp,
            refresh_id: input.refresh_id,
            requested_key: input.requested_key,
            bytes: u32::try_from(annex_b.len()).unwrap_or(u32::MAX),
            record,
        });
        Ok(Encoded {
            annex_b,
            width,
            height,
            key,
            qp,
            rtp_timestamp: input.rtp_timestamp,
            capture_us: input.capture_us,
        })
    }
}

impl peerdesk_rtc::Encoder for Encoder {
    fn accepted(&mut self, rtp_timestamp: u32) {
        if self
            .handoff
            .as_ref()
            .is_none_or(|h| h.rtp_timestamp != rtp_timestamp)
        {
            return;
        }
        let Some(mut handoff) = self.handoff.take() else {
            return;
        };
        let mut fb = feedback(&self.feedback);
        let frame = &mut handoff.record.frame;
        frame.outcome = FrameOutcome::Sent {
            bytes: handoff.bytes,
        };
        // Asynchronous output A may be collected during B. Charge its full
        // access unit (including SEI) at this observation, never backdate to A.
        self.refinement
            .accepted(self.last_source != handoff.record.source, handoff.bytes);
        self.emitted = frame.frame_id;
        self.last_source = handoff.record.source;
        fb.emitted_source = self.last_source;
        match (
            frame.class,
            frame.scale_permille,
            frame.size,
            self.generation,
        ) {
            (FrameClass::Content, Some(FULL_PERMILLE), Some(size), Some(generation)) => {
                fb.sparse.observe(MotionPicture {
                    at: handoff.offered_at,
                    source: self.last_source,
                    generation,
                    size,
                    bytes: handoff.bytes,
                    synchronous_software: frame.timing.is_some() && !frame.hardware,
                });
            }
            _ => fb.sparse.pictures.clear(),
        }
        if frame.class == FrameClass::Key {
            if let Some(id) = handoff.refresh_id {
                fb.completed_refresh = fb.completed_refresh.max(id);
            }
            if handoff.requested_key {
                self.request_key = false;
            }
        }
        fb.poll_at = self.next_poll_at();
        if fb.records.len() >= 120 {
            fb.records.pop_front();
            log::warn!("WebRTC 编码记录积压，最早一条缺失");
        }
        fb.records.push_back(handoff.record);
    }

    fn encode(
        &mut self,
        sample: &Sample,
        rtp_timestamp: u32,
        capture_us: i64,
        force_key: bool,
        bps: u32,
        _fps: f64,
        bandwidth: u32,
    ) -> Result<Option<Encoded>, Error> {
        // 在上次调用内未获接收确认，不能再用其参考链。源图和补清任务
        // 均需恢复。未交接的记录和帧号不能计入发送统计。
        if self.handoff.take().is_some() {
            self.request_key = true;
        }
        if self.generation != Some(sample.generation) {
            if self.generation.is_some() {
                // A restarted capture can own a different GPU device. Old
                // references and outstanding outputs must not cross generations.
                self.h264 = h264(self.fps, self.max_bps, &self.policy);
                self.pending.clear();
            }
            self.refinement = RefinementBudget::default();
            self.generation = Some(sample.generation);
            self.request_key = true;
        }
        let rate = u64::from(bps).min(self.max_bps);
        self.refinement.observe(sample.offered_at, rate);
        // A slow first encode can leave several offers for one source refresh
        // in WebRTC's queue. Only the matching accepted IDR retires it. Always
        // honor native requests, failed handoffs and capture restarts.
        let refresh_id = {
            let mut fb = feedback(&self.feedback);
            fb.rate = Some(u32::try_from(rate).unwrap_or(u32::MAX));
            sample.refresh_id.filter(|&id| id > fb.completed_refresh)
        };
        self.request_key |= force_key || refresh_id.is_some();
        if rate == 0 {
            self.h264.reset_rtc_delta();
            return Ok(None);
        }
        // The observed WebRTC fps also includes idle stretches. Its reciprocal
        // would grant a long-idle screen an oversized first frame.
        let hz = u64::from(sample.fps.clamp(1, self.fps));
        let interval = SECOND.div_ceil(hz);
        // The SEI bytes consume the same media allocation as video.
        let budget = u32::try_from((rate / 8 / hz).saturating_sub(stamp::MAX_BYTES).max(1))
            .unwrap_or(u32::MAX);
        let changed = self.last_source != sample.source
            && !self
                .pending
                .iter()
                .any(|input| input.source == sample.source);
        let requested_key =
            self.request_key && !self.pending.iter().any(|input| input.requested_key);
        if requested_key {
            self.h264.on_lost(self.emitted);
        }
        self.h264.set_scale(sample.scale_permille);
        self.h264.set_view(sample.view);
        self.h264.set_pace(Pace {
            at: sample.offered_at,
            rate_bps: rate,
            link_bps: u64::from(bandwidth).max(rate),
        });
        self.h264.set_rate_stale(sample.stale);
        let burst_us = self.policy.big_frame_us.min(interval.saturating_mul(2));
        self.h264.set_burst_limit((burst_us > 0).then(|| {
            usize::try_from(rate * burst_us / 8_000_000)
                .unwrap_or(usize::MAX)
                .max(1)
        }));
        self.token = self.token.wrapping_add(1);
        let token = self.token;
        let started = Instant::now();
        let result = self.h264.encode_rtc_frame(
            token,
            &sample.frame,
            changed,
            usize::try_from(budget).unwrap_or(usize::MAX),
            self.refinement.debt == 0,
            (changed && !requested_key && self.pending.is_empty()).then_some(
                peerdesk_media::RtcCadence {
                    source: sample.source,
                    capture_seq: sample.capture_seq,
                    fps: sample.fps.clamp(1, self.fps),
                },
            ),
        )?;
        #[cfg(feature = "rtc-sim")]
        if self.refinement.debt > 0
            && self.h264.refine_status() == peerdesk_core::video::RefineStatus::Deferred
        {
            feedback(&self.feedback).waits.push((
                sample.offered_at,
                sample.source,
                self.refinement.debt,
                rate,
            ));
        }
        self.pending.push_back(Submission {
            offered_at: sample.offered_at,
            token,
            source: sample.source,
            inputs: sample.inputs,
            captured_at: sample.captured_at,
            refresh_id,
            started,
            rtp_timestamp,
            capture_us,
            changed,
            requested_key,
            budget,
            rate,
            bandwidth,
            scale: sample.scale_permille,
            interval,
            size: sample.size(),
        });
        let completed = if result.is_some() {
            let id = self.h264.output_frame_id();
            self.pending
                .iter()
                .position(|i| i.token == id)
                .and_then(|index| self.pending.remove(index))
        } else {
            None
        };
        // Skipped, rejected, dropped or invalidated by a device rebuild.
        let hardware = &self.h264;
        self.pending
            .retain(|input| hardware.outstanding_frames().any(|id| id == input.token));
        let encoded = match (result, completed) {
            (None, _) => None,
            (Some(frame), Some(input)) => Some(self.completed(input, frame)?),
            (Some(_), None) => return Err(Error::Inconsistent("H.264 输出无法匹配输入任务")),
        };
        feedback(&self.feedback).poll_at = self.next_poll_at();
        Ok(encoded)
    }
}

/// Decode immediately on WebRTC's decode worker. The native sink controls
/// presentation time. This adapter has no second jitter buffer.
pub struct Decoder {
    codec: Box<dyn VideoDecoder>,
    broken: bool,
    inputs: VecDeque<DecodeInput>,
}

#[derive(Debug, Clone, Copy)]
struct DecodeInput {
    stamp: Option<Stamp>,
    rtp_timestamp: u32,
    render_ms: i64,
    bytes: usize,
    started: Instant,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder")
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

impl Decoder {
    #[must_use]
    pub fn new(codec: Box<dyn VideoDecoder>) -> Self {
        Self {
            codec,
            broken: true,
            inputs: VecDeque::new(),
        }
    }
}

impl peerdesk_rtc::Decoder for Decoder {
    fn decode(
        &mut self,
        annex_b: &[u8],
        width: u16,
        height: u16,
        rtp_timestamp: u32,
        key: bool,
        render_ms: i64,
    ) -> Result<Option<Decoded>, Error> {
        let macroblocks = u64::from(width).div_ceil(16) * u64::from(height).div_ceil(16);
        if width == 0 || height == 0 || macroblocks > peerdesk_media::sps::MAX_MACROBLOCKS {
            return Err(Error::InvalidArgument("H.264 解码尺寸超限"));
        }
        // Match the native depacketizer's bounded parameter-set search.
        let prefix = annex_b.get(..65_536).unwrap_or(annex_b);
        let key = key && peerdesk_media::annexb::has_idr(prefix);
        if self.broken && !key {
            return Err(Error::Inconsistent("等待 H.264 IDR"));
        }
        let header = FrameHeader {
            width,
            height,
            key,
            codec: Codec::H264,
        };
        // Only timestamps and source ids are held, never decoded pictures.
        if key {
            self.inputs.clear();
        }
        self.inputs
            .truncate(peerdesk_core::media::DECODE_QUEUE_CAPACITY - 1);
        let input = DecodeInput {
            stamp: Stamp::find(prefix),
            rtp_timestamp,
            render_ms,
            bytes: annex_b.len(),
            started: Instant::now(),
        };
        self.inputs.push_front(input);
        let picture = match self.codec.decode_realtime_picture(&header, annex_b) {
            Ok(image) => {
                self.broken = false;
                let Some(image) = image else { return Ok(None) };
                image
            }
            Err(error) => {
                self.broken = true;
                return Err(error);
            }
        };
        // Use the device's returned timestamp to select the corresponding AU.
        // A picture from a previous key interval is too old to present.
        let output_age = self.codec.output_input_age();
        let matched = match output_age {
            Some(age) => {
                let Some(known) = usize::try_from(age).ok().and_then(|n| self.inputs.get(n)) else {
                    return Ok(None);
                };
                *known
            }
            // A device without timing information can still supply pixels.
            // The current render slot is usable, its input stamp is not.
            None => DecodeInput {
                stamp: None,
                ..input
            },
        };
        Ok(Some(Decoded {
            rtp_timestamp: matched.rtp_timestamp,
            attributed: output_age.is_some(),
            picture,
            decode_us: elapsed_us(matched.started),
            render_ms: matched.render_ms,
            frame_id: matched.stamp.map_or(0, |v| v.id),
            source: matched.stamp.map(|v| v.source),
            inputs: matched.stamp.map(|v| v.inputs),
            bytes: matched.bytes,
            backend: self.codec.backend(),
        }))
    }
}
