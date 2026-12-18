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
    reserved_bytes: u64,
}

impl From<Time> for FrameStart {
    /// 不经节奏器的同步调用没有待交网队列。
    fn from(at: Time) -> Self {
        Self {
            at,
            reserved_bytes: 0,
        }
    }
}

impl SendBudget {
    /// 准入和开编共享同一份队列快照，含原片、校验、补发、探测及包头。
    #[must_use]
    pub fn at(self, at: Time) -> FrameStart {
        FrameStart {
            at,
            reserved_bytes: self.reserved.wire_bytes(),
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

/// 开编时冻结与关键帧确认的重叠关系，后到的确认不能改写本次任务。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnchorOverlap {
    None,
    Pending,
    Measured,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceBudget {
    pub(super) link_bps: u64,
    pub(super) queue_us: u64,
    /// 扣完保护和画像余量、尚未扣排队的原片份额。满载时按目标节奏核算，
    /// 避免把准入阻塞期间累积的份额当作该帧率可持续的预算。
    before_queue: u64,
    original_sent: Option<Time>,
    pub(super) reserved_bytes: u64,
    pub(super) encoder_interval_us: u64,
    width: std::num::NonZeroU16,
    fec_permille: u16,
    prior_parity: bool,
    overlap: AnchorOverlap,
    pending: PendingReference,
    earliest_ancestor: Option<u32>,
    accelerating: bool,
    repair_pending: bool,
    pub(super) has_input: bool,
    /// 排队样本的接收时刻和来源成对出现。
    sample: Option<(Time, QueueSample)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueSample {
    PartialOriginal,
    BeforePrevious,
    Other,
}

/// 普通列宽下实际需要的交网量，均含外层头。
struct PacketCost {
    originals: u64,
    protected: u64,
}

/// 以开编时的正常分片布局估价。原片含帧头，交网总量还包含分片头和纠错。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionQuote {
    pub originals: u64,
    pub protected: u64,
    pub available: u64,
}

impl super::FrameJob {
    #[must_use]
    pub fn motion_quote(&self) -> Option<MotionQuote> {
        let service = self.service?;
        let payload = usize::try_from(self.control.predicted_bytes?).ok()?;
        let cost = service.packet_cost(payload)?;
        Some(MotionQuote {
            originals: cost.originals,
            protected: cost.protected,
            available: service.available(self.interval_us),
        })
    }
}

impl MediaSender {
    // 只判断可否缩短校验填充。编码仍按开编时的净预算结算。
    pub(super) fn motion_clear(
        &self,
        job: &super::FrameJob,
        service: ServiceBudget,
        now: Time,
        payload: usize,
    ) -> bool {
        let elapsed = now.since(job.started);
        let Some(first) = service.earliest_ancestor else {
            return service.queue_us.saturating_add(elapsed) < job.interval_us;
        };
        if !job
            .motion_quote()
            .is_some_and(|q| q.protected > q.available)
        {
            return false;
        }
        let Some(observed) = self.chain_receipt(first, job.started) else {
            return false;
        };
        let path = self.path_budget(now);
        if elapsed < job.interval_us {
            return service
                .queue_us
                .max(path.queue_us())
                .saturating_add(elapsed)
                < job.interval_us;
        }
        // 原报价已过期。新回报只允许按当前路径、实际帧长重新核算校验，
        // 不恢复编码额度，也不允许换用旧的冗余率。
        if service.fec_permille != self.fec_permille()
            || self.repair_pending(PendingReference::Drained)
        {
            return false;
        }
        let left = job.interval_us.saturating_sub(path.queue_us());
        now.since(observed) < left
            && service
                .packet_cost(payload)
                .is_some_and(|cost| cost.protected > path.bytes_in(left))
    }

    fn chain_receipt(&self, first: u32, started: Time) -> Option<Time> {
        let observed = self.network.queue_observed_at()?;
        if observed <= started || self.oldest_unacked().is_some() {
            return None;
        }
        let report = self.last_observation()?.feedback;
        let mut chain = first..=self.last_frame;
        (report.loss_permille == 0 && !chain.is_empty() && chain.all(|id| report.confirms(id)))
            .then_some(observed)
    }
}

impl ServiceBudget {
    /// 只有提前占用关键帧确认等待的同源细化才沿用这轮报价。
    #[must_use]
    pub const fn calibration_allowed(self) -> bool {
        matches!(self.overlap, AnchorOverlap::Measured)
    }

    #[must_use]
    pub(super) const fn overlaps_anchor(self) -> bool {
        !matches!(self.overlap, AnchorOverlap::None)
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
        self.sample.is_some()
    }

    pub(super) fn queue_cost(self) -> crate::governor::QueueCost {
        crate::governor::QueueCost {
            original_sent: self.original_sent,
            full: self.queue_full(),
            before_queue: usize::try_from(self.before_queue).unwrap_or(usize::MAX),
        }
    }

    /// 排队证据早于上一帧开编，或只覆盖那之前交网的校验。仍照常计入发送预算。
    fn prior_sample(self) -> bool {
        self.pending == PendingReference::Previous
            && (matches!(self.sample, Some((_, QueueSample::BeforePrevious)))
                || self.prior_parity())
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
        matches!(self.sample, Some((_, QueueSample::PartialOriginal)))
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

    /// 鼓励持续变化时少发填充，不能扩大保护承诺、侵占重传或挪用旧的报价。
    pub(super) fn motion_ready(self, job: &super::FrameJob, max: usize) -> bool {
        self.queue_sampled()
            && self.reserved_bytes == 0
            && !self.repair_pending
            && job.protection.1 == 0
            && max == usize::from(self.width.get())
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

    fn queue_evidence(&self) -> (PendingReference, Option<(Time, QueueSample)>) {
        let oldest = self.flight.frames().next();
        let pending = PendingReference::from_oldest(oldest, self.last_frame);
        let Some(at) = self.network.queue_observed_at() else {
            return (pending, None);
        };
        let sample = match oldest {
            Some(frame)
                if pending == PendingReference::Partial
                    && self.network.measured_original(frame.id) =>
            {
                QueueSample::PartialOriginal
            }
            _ if pending == PendingReference::Previous
                && self.sent_start.is_some_and(|start| at < start) =>
            {
                QueueSample::BeforePrevious
            }
            _ => QueueSample::Other,
        };
        (pending, Some((at, sample)))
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

    /// 上次补清晰超过预算间隔。允许下一次细化继续用一拍，
    /// 只有待发数据和本次保护后的报价都能在窗口内排完才保留额外份额。
    pub(super) fn refinement_budget(
        &self,
        plan: &FrameBudget,
        service: Option<ServiceBudget>,
    ) -> usize {
        let normal = plan.frame.bytes;
        let Some(quote) = service.filter(|s| !s.has_input && s.reserved_bytes > 0) else {
            return normal;
        };
        let Some(Resume::SlowRefinement(Some(qp), previous_bps)) =
            self.recent.back().map(|k| k.resume)
        else {
            return normal;
        };
        if qp >= crate::governor::QP_QUALITY_SPENT {
            if previous_bps >= plan.inputs.link_bps
                || plan.rate_age_us.is_none_or(|age| age < self.rtt_us)
            {
                return normal;
            }
            // 未获得新一轮交付确认时，本拍用新速率。之前的额外时间只按旧速率结算，
            // 两部分都从当前反馈扣减，不能继承上次已经扣减过的字节数。
            let mut prior = plan.inputs;
            prior.link_bps = previous_bps;
            let extra = prior
                .share(plan.interval_us)
                .bytes
                .saturating_sub(prior.share(plan.encoder_interval_us).bytes);
            return normal.min(plan.encoder.bytes.saturating_add(extra));
        }
        let available = quote.available(plan.interval_us);
        if quote.can_repeat(u64::try_from(normal).unwrap_or(u64::MAX))
            && quote
                .wire_bytes(normal)
                .is_some_and(|bytes| bytes <= available)
        {
            normal
        } else {
            plan.encoder.bytes.min(normal)
        }
    }

    /// 从已发布的同一份编码结果决定恢复方式和网络样本归属。
    pub(super) fn publication(
        &mut self,
        job: &super::FrameJob,
        background: Option<ServiceBudget>,
        cost: super::FrameCost,
        reserved: u64,
    ) -> Resume {
        let deferred = std::mem::take(&mut self.deferred);
        if background.is_some_and(ServiceBudget::overlaps_anchor)
            && !deferred
            && !cost.hardware
            && cost.encode_us > job.interval_us
        {
            Resume::SlowRefinement(cost.qp, job.link_bps)
        } else {
            Resume::published(job, deferred && background.is_some(), reserved)
        }
    }

    pub(super) fn continues_slow_refinement(&self) -> bool {
        self.input_since.is_none()
            && self.recent.back().is_some_and(|k| {
                k.frame == self.last_frame && matches!(k.resume, Resume::SlowRefinement(..))
            })
    }

    fn anchor_overlap(&self, at: Time, plan: &FrameBudget) -> AnchorOverlap {
        let continued = self.continues_slow_refinement();
        if !continued && !(self.key_pending() && self.can_refine_pending(at)) {
            return AnchorOverlap::None;
        }
        if plan.rate_age_us.is_some_and(|age| age < self.rtt_us) {
            AnchorOverlap::Measured
        } else {
            AnchorOverlap::Pending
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
        Some(ServiceBudget {
            link_bps: plan.inputs.link_bps,
            queue_us: plan.inputs.queue_delay_us(),
            before_queue: if plan.inputs.queue_delay_us() >= super::budget::QUEUE_TARGET_US {
                plan.encoder.after_profile_bytes
            } else {
                plan.frame.after_profile_bytes
            },
            original_sent: self.network.original_sent,
            reserved_bytes: start.reserved_bytes,
            encoder_interval_us: plan.encoder_interval_us,
            width,
            prior_parity: self.network.prior_parity(self.sent_start),
            overlap: self.anchor_overlap(start.at, plan),
            pending,
            earliest_ancestor: self.oldest_unacked().filter(|_| pending.has_earlier()),
            sample,
            has_input: self.input_since.is_some(),
            // 已在帧率上限时，不把取整误差当成提速。
            accelerating: plan.interval_us > plan.encoder_interval_us
                && self
                    .sent_start
                    .is_some_and(|at| start.at.since(at) < plan.interval_us),
            repair_pending: self.repair_pending(pending),
            fec_permille,
        })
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
    SlowRefinement(Option<u8>, u64),
}

impl Resume {
    pub(super) fn frame_input(self, original: super::FrameInput) -> super::FrameInput {
        if matches!(self, Self::SlowRefinement(..)) {
            super::FrameInput::SlowRefinement
        } else {
            original
        }
    }

    pub(super) fn published(job: &super::FrameJob, resumed: bool, bytes: u64) -> Self {
        if resumed
            && job
                .service
                .is_some_and(|b| bytes > b.available(REFINE_STEP_US))
        {
            Self::Published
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
