//! 开编前按普通 RS 布局估算交网成本。到达反馈不等于可用令牌，不能冲销本机队列。
//! 窗口是允许占线的时间。已获批但还没交网的包和上报的路径排队各扣一次。
//! 只给没有借用输入额度、没有特殊布局的任务提供这份试算。
use super::{budget::FrameBudget, Codec, Fec, MediaSender, SendBudget, Time};
use crate::proto::{HEADER_LEN, VIDEO_HEADER_LEN};
use crate::transport::{rs_count, RS_PARITY_PREFIX};
use crate::video::FRAME_HEADER_LEN;

#[derive(Debug, Clone, Copy)]
pub struct FrameStart {
    pub(super) at: Time,
    pub(super) following: Option<Time>,
    reserved_bytes: u64,
    /// 只取回硬件已编好的成品，不提交新画面。
    pub(super) pickup: bool,
}

impl FrameStart {
    /// 本次只消费较早的变化。后继从真实采集时刻计龄，仍须单独申请下一次开编。
    #[must_use]
    pub fn followed_by(mut self, at: Time) -> Self {
        self.following = Some(at.min(self.at));
        self
    }
}

impl From<Time> for FrameStart {
    /// 不经节奏器的同步调用没有待交网队列。
    fn from(at: Time) -> Self {
        Self {
            at,
            following: None,
            reserved_bytes: 0,
            pickup: false,
        }
    }
}

impl SendBudget {
    /// 准入和开编共享同一份队列快照，含原片、校验、补发、探测及包头。
    #[must_use]
    pub fn at(self, at: Time) -> FrameStart {
        FrameStart {
            at,
            following: None,
            reserved_bytes: self.reserved.wire_bytes(),
            pickup: false,
        }
    }
}

/// 仅描述开编时在途表中最早的未结算帧。排空不代表这些帧都已实显。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingReference {
    Drained,
    Previous,
    Earlier,
    /// 比上一帧更早的参考已收到部分分片，尚未解出。
    Partial,
}

impl PendingReference {
    fn from_oldest(oldest: Option<&super::Pending>, previous: u32) -> Self {
        match oldest {
            None => PendingReference::Drained,
            Some(frame) if frame.id == previous => PendingReference::Previous,
            Some(frame) if frame.progress.is_some() => PendingReference::Partial,
            Some(_) => PendingReference::Earlier,
        }
    }

    fn has_earlier(self) -> bool {
        matches!(self, Self::Earlier | Self::Partial)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceBudget {
    pub(super) link_bps: u64,
    pub(super) queue_us: u64,
    pub(super) reserved_bytes: u64,
    pub(super) encoder_interval_us: u64,
    width: std::num::NonZeroU16,
    fec_permille: u16,
    prior_parity: bool,
    pending: PendingReference,
    accelerating: bool,
    repair_pending: bool,
    pub(super) has_input: bool,
    sample: QueueSample,
    startup: StartupBudget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueSample {
    Empty,
    PartialOriginal,
    BeforePrevious,
    Other,
}

/// 普通列宽下实际需要的交网量，均含外层头。
struct PacketCost {
    originals: u64,
    protected: u64,
}

impl ServiceBudget {
    /// 静止首屏允许用于选 QP 的净字节数。不会改变拥塞控制或交网速度。
    #[must_use]
    pub const fn startup(self) -> StartupBudget {
        self.startup
    }

    #[must_use]
    pub const fn pending(self) -> PendingReference {
        self.pending
    }

    /// 恢复过程中，下一次提交是否会比当前平滑间隔更快地堆叠参考。
    #[must_use]
    pub fn accelerating_backlog(self) -> bool {
        self.pending.has_earlier() && self.accelerating
    }

    /// 没有在途参考和本机待发包，且最近有实测的低排队。继续等待未必会有回报。
    #[must_use]
    pub fn idle(self) -> bool {
        self.pending == PendingReference::Drained
            && self.reserved_bytes == 0
            && self.queue_sampled()
            && !self.queue_full()
    }

    /// 上次反馈中存在能与实际发包匹配的正向到达记录。
    #[must_use]
    pub const fn queue_sampled(self) -> bool {
        !matches!(self.sample, QueueSample::Empty)
    }

    /// 排队证据早于上一帧开编，或只覆盖那之前交网的校验。仍照常计入发送预算。
    fn prior_sample(self) -> bool {
        self.pending == PendingReference::Previous
            && (self.sample == QueueSample::BeforePrevious || self.prior_parity())
            && self.reserved_bytes == 0
            && !self.repair_pending
    }

    /// 旧排队样本无法证明细化增加了拥塞。按同一布局复算两帧的交网量，
    /// 仅当新增开销连同校验也能装进一拍的净额度时，才免去额外的细化扣费。
    #[must_use]
    pub fn covers_growth(self, input: u64, refinement: u64, allowance: u64) -> bool {
        let price = |bytes| usize::try_from(bytes).ok().and_then(|n| self.wire_bytes(n));
        self.prior_sample()
            && price(input)
                .zip(price(refinement))
                .is_some_and(|(old, new)| new.saturating_sub(old) <= allowance)
    }

    /// 本次排队样本只确认了还在重组的更早参考。
    #[must_use]
    pub fn partial_sample(self) -> bool {
        self.sample == QueueSample::PartialOriginal
    }

    /// 沿用当前预算的排队目标。达到目标时开始扣除上一拍多用的细化额度。
    #[must_use]
    pub fn queue_full(self) -> bool {
        self.queue_us >= super::budget::QUEUE_TARGET_US
    }

    /// 和编码器原有的整步额度使用相同的发送目标，扣除本次已知的排队。
    #[must_use]
    pub fn available(self, horizon_us: u64) -> u64 {
        let us = horizon_us.saturating_sub(self.queue_us);
        let capacity = self.link_bps.saturating_mul(us) / 8_000_000;
        capacity.saturating_sub(self.reserved_bytes)
    }

    /// 上一帧的裸码流按本次分片与纠错重新报价。看连续两次这样的开销能否
    /// 装入两个编码间隔，路径排队及本机保留量只扣一次。只作预测，不修改队列。
    #[must_use]
    pub fn can_repeat(self, encoded_bytes: u64) -> bool {
        let each = self.available(self.encoder_interval_us.saturating_mul(2)) / 2;
        usize::try_from(encoded_bytes)
            .ok()
            .and_then(|n| self.wire_bytes(n))
            .is_some_and(|wire| wire <= each)
    }

    /// 从裸码流大小算起。实际发布时的分片和校验仍是结算依据。
    #[must_use]
    pub fn wire_bytes(self, encoded_bytes: usize) -> Option<u64> {
        Some(
            self.packet_cost(encoded_bytes.checked_add(FRAME_HEADER_LEN)?)?
                .protected,
        )
    }

    fn packet_cost(self, payload: usize) -> Option<PacketCost> {
        let width = usize::from(self.width.get());
        let count = payload.div_ceil(width);
        let data = payload.checked_add(count.checked_mul(HEADER_LEN + VIDEO_HEADER_LEN)?)?;
        let parity = rs_count(count, self.fec_permille);
        let column = payload.min(width) + HEADER_LEN + VIDEO_HEADER_LEN + RS_PARITY_PREFIX;
        let protected = data.checked_add(column.checked_mul(parity)?)?;
        Some(PacketCost {
            originals: u64::try_from(data).ok()?,
            protected: u64::try_from(protected).ok()?,
        })
    }

    fn can_trim_parity(self, cost: PacketCost) -> bool {
        let available = self.available(REFINE_STEP_US);
        match self.pending {
            // 更早的参考尚未收到进度时，只处理原片装得下、校验单独导致超支的情况。
            PendingReference::Earlier => {
                !self.repair_pending && cost.originals <= available && available < cost.protected
            }
            PendingReference::Partial => false,
            // 已解出的参考可能还有补发在路上。不能把整帧确认当作可重排尾片的依据。
            PendingReference::Drained => !self.repair_pending && cost.protected <= available,
            PendingReference::Previous => cost.protected <= available,
        }
    }

    /// 最后一个发送间隔内，只归还足以覆盖一次尾片重传增量的校验填充。
    pub(super) fn refine_width(self, payload: usize, max: usize, job: &super::FrameJob) -> usize {
        if !self.queue_sampled()
            || self.queue_us.saturating_add(job.interval_us) < REFINE_STEP_US
            || max != usize::from(self.width.get())
            || !self
                .packet_cost(payload)
                .is_some_and(|cost| self.can_trim_parity(cost))
        {
            return max;
        }
        super::protection::retry_width(payload, max, self.fec_permille, job.budget)
    }
}

impl MediaSender {
    pub(super) fn symbol_width(&self) -> usize {
        // 发送时按较长的 RS 校验头留空间，异或兼容原宽度。
        self.cfg
            .max_payload
            .saturating_sub(VIDEO_HEADER_LEN + RS_PARITY_PREFIX)
    }

    fn queue_evidence(&self) -> (PendingReference, QueueSample) {
        let oldest = self.flight.frames().next();
        let pending = PendingReference::from_oldest(oldest, self.last_frame);
        let sample = match oldest {
            _ if !self.network.queue_sampled() => QueueSample::Empty,
            Some(frame)
                if pending == PendingReference::Partial
                    && self.network.measured_original(frame.id) =>
            {
                QueueSample::PartialOriginal
            }
            _ if pending == PendingReference::Previous
                && self.network.observed_before(self.sent_start) =>
            {
                QueueSample::BeforePrevious
            }
            _ => QueueSample::Other,
        };
        (pending, sample)
    }

    fn repair_pending(&self, pending: PendingReference) -> bool {
        match pending {
            PendingReference::Drained => self
                .network
                .unreported_retry(self.last_frame, self.sent_start),
            PendingReference::Previous | PendingReference::Earlier | PendingReference::Partial => {
                self.flight.frames().any(|frame| frame.requested.is_some())
            }
        }
    }

    pub(super) fn service_budget(
        &self,
        start: FrameStart,
        plan: &FrameBudget,
        fec_permille: u16,
    ) -> Option<ServiceBudget> {
        let width = std::num::NonZeroU16::new(u16::try_from(self.symbol_width()).ok()?)?;
        if self.codec != Codec::H264 || self.fec != Fec::Rs || plan.burst_limit.is_some() {
            return None;
        }
        let (pending, sample) = self.queue_evidence();
        let mut service = ServiceBudget {
            startup: StartupBudget::default(),
            link_bps: plan.inputs.link_bps,
            queue_us: plan.inputs.queue_delay_us(),
            reserved_bytes: start.reserved_bytes,
            encoder_interval_us: plan.encoder_interval_us,
            width,
            prior_parity: self.network.prior_parity(self.sent_start),
            pending,
            sample,
            has_input: self.input_since.is_some(),
            // 已在帧率上限时，不把取整误差当成提速。
            accelerating: plan.interval_us > plan.encoder_interval_us
                && self
                    .sent_start
                    .is_some_and(|at| start.at.since(at) < plan.interval_us),
            repair_pending: self.repair_pending(pending),
            fec_permille,
        };
        if self.reports
            && self.stats.lost == 0
            && self.scale.permille() == crate::scale::FULL_PERMILLE
            && !self.key_pending()
        {
            service.startup = self.startup.allowance(start.at, plan, service);
        }
        Some(service)
    }
}

/// 首屏原尺寸关键帧和静止细化各自的预算。均为净码流字节，零表示不加量。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StartupBudget {
    pub key_bytes: u64,
    pub refine_bytes: u64,
}

/// 只跟踪首次采集后未变化的同一幅画面。首帧在编码时又采到变化也不能重开窗口。
#[derive(Default, Debug)]
pub(super) enum Startup {
    #[default]
    Waiting,
    Still {
        since: Time,
        busy_us: u64,
        probe_bps: u64,
    },
    Done,
}

impl Startup {
    pub(super) fn changed(&mut self, now: Time) {
        *self = match self {
            Self::Waiting => Self::Still {
                since: now,
                busy_us: 0,
                probe_bps: 0,
            },
            Self::Still { .. } | Self::Done => Self::Done,
        };
    }

    pub(super) const fn stop(&mut self) {
        *self = Self::Done;
    }

    /// 仅接受逐包报告结算的起步探测。只作为上界，不能代替当前反馈或抬高码率。
    pub(super) fn confirmed(&mut self, bps: u64) {
        if let Self::Still { probe_bps, .. } = self {
            *probe_bps = bps;
        }
    }

    pub(super) fn observe(&mut self, us: u64) {
        if let Self::Still { busy_us, .. } = self {
            let sample = us.min(REFINE_STEP_US);
            *busy_us = if *busy_us == 0 {
                sample
            } else {
                (*busy_us * 3 + sample) / 4
            };
        }
    }

    fn allowance(&self, now: Time, plan: &FrameBudget, service: ServiceBudget) -> StartupBudget {
        let Self::Still {
            since,
            busy_us,
            probe_bps,
        } = *self
        else {
            return StartupBudget::default();
        };
        let elapsed = now.since(since);
        if probe_bps == 0
            || busy_us == 0
            || elapsed >= crate::scale::LONG_IDLE_US
            // 未预留纠错时，额外的大帧一旦需要重传就会挤占下一次切屏。
            // 这类低排队预算路径保留原有的逐帧细化额度。
            || service.fec_permille == 0
            || service.has_input
            || service.repair_pending
            || !service.queue_sampled()
            || service.queue_full()
            || service.reserved_bytes != 0
            || plan.big_frame_us == 0
            || plan.inputs.feedback.is_none_or(|f| f.loss_permille != 0)
            || plan
                .rate_age_us
                .is_none_or(|age| age > plan.rate_stale_after_us.min(crate::scale::IDLE_AFTER_US))
        {
            return StartupBudget::default();
        }
        // 编码能跟上帧率时沿用逐帧细化节奏，只有已经排空的路径可以直出高清关键帧。
        // 编码落后时，合并两次实测忙时的额度，仍受单步 200 ms 和纠错封包约束。
        let slow = busy_us > plan.encoder_interval_us;
        if !slow && !service.idle() {
            return StartupBudget::default();
        }
        let horizon = if slow {
            busy_us.saturating_mul(2)
        } else {
            plan.big_frame_us
        }
        .min(REFINE_STEP_US);
        let bytes = plan.encoder_bps.min(probe_bps).saturating_mul(horizon) / 8_000_000;
        let fits = usize::try_from(bytes)
            .ok()
            .and_then(|n| service.wire_bytes(n))
            .is_some_and(|n| n <= service.available(horizon));
        StartupBudget {
            key_bytes: if fits && service.idle() { bytes } else { 0 },
            refine_bytes: if fits && slow { bytes } else { 0 },
        }
    }
}

/// 补清晰单步占用链路的目标时长。发送端结算和编码器试算共享。
pub const REFINE_STEP_US: u64 = 200_000;

/// 交网是否按暂缓恢复限发，随该帧原片保存。后续开编不能改变旧帧的时序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Resume {
    Normal,
    Published,
    Serving,
    /// 等到新的速度证据后重报过价的同源静止帧。正常发送，只沿用已测回程。
    Repriced,
}

impl Resume {
    pub(super) fn published(
        job: &super::FrameJob,
        background: bool,
        deferred: bool,
        bytes: u64,
    ) -> Self {
        if !background {
            return Self::Normal;
        }
        if deferred
            && job
                .service
                .is_some_and(|b| bytes > b.available(REFINE_STEP_US))
        {
            Self::Published
        } else if job.retry_refine {
            Self::Repriced
        } else {
            Self::Normal
        }
    }
}

impl MediaSender {
    pub(super) fn start_resume(&mut self, first: Option<u32>) -> bool {
        let Some(frame) = first else { return false };
        let Some(kept) = self.recent.iter_mut().rev().find(|k| k.frame == frame) else {
            return false;
        };
        if kept.resume != Resume::Published {
            return false;
        }
        kept.resume = Resume::Serving;
        true
    }
}

impl ServiceBudget {
    #[must_use]
    pub const fn prior_parity(self) -> bool {
        self.prior_parity && self.queue_us > 0
    }
}

#[cfg(test)]
mod startup_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::adaptive::{Feedback, Profile};
    use crate::media::{budget, SenderConfig};
    use crate::policy::ContentPolicy;

    fn setup(us: u64) -> (Startup, FrameBudget, ServiceBudget) {
        let mut startup = Startup::default();
        startup.changed(Time::ZERO);
        startup.observe(us);
        startup.confirmed(8_000_000);
        let inputs = budget::Inputs {
            link_bps: 6_000_000,
            fps: 30,
            profile: Profile::WIRELESS,
            feedback: Some(Feedback::default()),
            prior_age_us: 0,
        };
        let plan = inputs.allocate(33_333, None, Some(0), ContentPolicy::OFFICE);
        let mut sender = MediaSender::detached(SenderConfig::default(), Codec::H264);
        sender.set_fec(Fec::Rs);
        let mut service = sender
            .service_budget(Time::ZERO.into(), &plan, 150)
            .unwrap();
        service.sample = QueueSample::Other;
        (startup, plan, service)
    }

    #[test]
    fn fast_encoding_keeps_regular_refinement_and_slow_encoding_has_a_wire_cap() {
        let (mut startup, plan, service) = setup(9_413);
        let quote = |s: &Startup| s.allowance(Time(600_000), &plan, service);
        let fast = quote(&startup);
        assert!(fast.key_bytes > 0);
        assert_eq!(fast.refine_bytes, 0);
        startup.observe(200_000);
        let slower = quote(&startup);
        assert!(slower.refine_bytes > fast.key_bytes);
        for _ in 0..5 {
            startup.observe(u64::MAX);
        }
        let slow = quote(&startup);
        assert!(slow.refine_bytes > slower.refine_bytes);
        assert_eq!(
            slow.refine_bytes,
            plan.encoder_bps * REFINE_STEP_US / 8_000_000
        );
        let cost = service
            .wire_bytes(usize::try_from(slow.refine_bytes).unwrap())
            .unwrap();
        assert!(cost <= service.available(REFINE_STEP_US));
    }

    #[test]
    fn fresh_feedback_alone_does_not_replace_a_failed_start_probe() {
        let (_, plan, service) = setup(150_000);
        let mut startup = Startup::default();
        startup.changed(Time::ZERO);
        startup.observe(150_000);
        let quote = |s: &Startup| s.allowance(Time(600_000), &plan, service);
        assert_eq!(quote(&startup), StartupBudget::default());
        startup.confirmed(2_000_000);
        assert_eq!(quote(&startup).refine_bytes, 50_000);
        startup.stop();
        startup.confirmed(8_000_000);
        assert_eq!(quote(&startup), StartupBudget::default());
    }

    #[test]
    fn unprotected_startup_preserves_the_switch_budget_even_after_a_good_probe() {
        let (startup, plan, service) = setup(150_000);
        let mut inputs = plan.inputs;
        inputs.profile = Profile::STABLE;
        let plan = inputs.allocate(33_333, None, Some(0), ContentPolicy::OFFICE);
        let service = ServiceBudget {
            fec_permille: 0,
            ..service
        };
        assert!(service.idle());
        assert_eq!(
            startup.allowance(Time(900_000), &plan, service),
            StartupBudget::default()
        );
    }

    #[test]
    fn startup_requires_recent_delivery_and_clean_queues() {
        let (startup, plan, service) = setup(150_000);
        let now = Time(900_000);
        let no = StartupBudget::default();
        assert_ne!(startup.allowance(now, &plan, service), no);
        for blocked in [
            ServiceBudget {
                reserved_bytes: 1,
                ..service
            },
            ServiceBudget {
                sample: QueueSample::Empty,
                ..service
            },
            ServiceBudget {
                repair_pending: true,
                ..service
            },
            ServiceBudget {
                has_input: true,
                ..service
            },
            ServiceBudget {
                queue_us: budget::QUEUE_TARGET_US,
                ..service
            },
            ServiceBudget {
                fec_permille: 1000,
                ..service
            },
        ] {
            assert_eq!(startup.allowance(now, &plan, blocked), no);
        }
        let mut loss = plan;
        loss.inputs.feedback = Some(Feedback {
            loss_permille: 1,
            ..Feedback::default()
        });
        assert_eq!(startup.allowance(now, &loss, service), no);
        for rate_age_us in [None, Some(crate::scale::IDLE_AFTER_US + 1)] {
            assert_eq!(
                startup.allowance(
                    now,
                    &FrameBudget {
                        rate_age_us,
                        ..plan
                    },
                    service
                ),
                no
            );
        }
        assert_eq!(
            startup.allowance(Time(crate::scale::LONG_IDLE_US), &plan, service),
            no
        );
        let in_flight = ServiceBudget {
            pending: PendingReference::Previous,
            ..service
        };
        assert_eq!(startup.allowance(now, &plan, in_flight).key_bytes, 0);
    }

    #[test]
    fn input_second_capture_or_path_change_ends_the_window_even_during_encode() {
        let (_, plan, service) = setup(150_000);
        for reason in 0..4 {
            let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
            tx.screen_changed(Time::ZERO);
            let now = Time(50_000);
            match reason {
                0 => tx.end_startup_refinement(),
                1 => tx.screen_changed(now),
                2 => tx.delivery_path_changed(now),
                _ => {
                    tx.last_frame = 1;
                    tx.set_view(Some((720, 450)));
                }
            }
            tx.startup.observe(150_000);
            assert_eq!(
                tx.startup.allowance(now, &plan, service),
                StartupBudget::default()
            );
            tx.screen_changed(Time(300_000));
            assert!(matches!(tx.startup, Startup::Done));
        }
    }
}
