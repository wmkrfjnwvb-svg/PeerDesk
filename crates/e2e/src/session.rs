//! 仿真主循环：一对或几对端点共享一个网络（`docs/research/Q-redesign/a2-plan.md` 第 5 节“A2-4 的设计”第 1 条）。
//!
//! # 一对端点
//!
//! [`Pair`] 是一次会话的全部状态：被控端（发送端、节奏器、画面）、控制端（接收端）、统计。它的方法对应主循环里的各段：
//! 阶段开始、帧开始（渲染、编码、发出）、醒来（定时任务、发出、反馈）、收到一个包、帧末、阶段结束、收尾。
//! 每一对用自己的时钟：本地时间 = 全局时间 − 这一对的开始时刻。只有一对、从 0 开始时，本地时间就是全局时间，
//! 每一步的调用顺序和拆分之前的单个会话逐行相同（结果指纹逐字节不变，这是这一步的门槛）。
//!
//! # 全局循环
//!
//! 每一轮取最早的一件事：网络的送达或事件、某一对的定时器（反馈、网络控制器的定时任务、节奏器）、某一对的帧边界
//! （帧末，或者还没开始的一对的开始时刻）。
//! - 先给每一对记账（码率控制状态的时间、码率停留的时间），再把网络推进到这个时刻；
//! - 有帧边界在这个时刻：按对的顺序做帧末（和阶段结束、下一阶段开始）、下一帧的开始，这一轮就到这里；
//!   同一时刻的定时器和送达在下一轮做（和拆分之前一样：一帧的定时器只看早于帧末的，帧末那一刻的留给下一帧）；
//! - 否则是醒来：发出“路径变了”事件，每一对做定时任务、发出、反馈，再把到了的包按对号交给各对。
//!
//! 网络按时间表换参数（场景的 `network`）在帧开始时做（任何一对的帧开始；只有一对时和以前一样）。
//!
//! # 几对共享一个网络
//!
//! 数据报外面带对号（[`Packet`]）。每一对的被控端在节点 0 还是 1 由 [`PairSpec::reverse`] 定（RFC 8867 5.3 的双向媒体）；
//! [`PairSpec::extra_delay_us`] 是这一对自己的额外单程延迟（5.5 的 RTT 公平），两个方向都加，加在共享网络之后
//! （固定延迟不改同一对的包的先后）。共享网络的计数（`Outcome::net`）是所有对合在一起的。

use std::collections::BTreeMap;

mod async_output;
mod gate;

/// 被控端循环的节拍，也是屏幕刷新的间隔（微秒）。产品按 60 帧开会话，采集也按 60 帧要画面。
const HOST_TICK_US: u64 = 1_000_000 / 60;

use super::*;
#[cfg(feature = "h264-plan-clock")]
use peerdesk_core::media::planner::Recheck;
use peerdesk_core::media::{reports::Report, FeedbackEffect, Rehearsal, StartDisplay};
use peerdesk_core::sim::Delivery;
use peerdesk_core::stage_feedback;
use peerdesk_core::trace::network::{self as diag, Key as TraceKey};

/// 共享网络里的一个数据报：属于哪一对，内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// 对号。
    pub pair: usize,
    /// 数据报。
    pub bytes: Vec<u8>,
}

/// 几对共享的网络中的一对。
#[derive(Debug, Clone)]
pub struct PairSpec {
    /// 这一对的会话：阶段、编码、码控、种子……它的 `network` 不用（网络是共享的，见 [`MultiScenario::network`]）。
    pub scenario: Scenario,
    /// 什么时候开始（微秒，全局时间）。
    pub start_us: u64,
    /// 被控端在节点 1（画面走反向）。
    pub reverse: bool,
    /// 这一对额外的单程延迟（微秒），两个方向都加。
    pub extra_delay_us: u64,
}

/// 几对端点共享一个网络的场景。
#[derive(Debug, Clone)]
pub struct MultiScenario {
    /// 共享的网络（交叉流、换路都在这里）。
    pub network: NetworkPlan,
    /// 网络的种子。
    pub seed: u64,
    /// 各对。
    pub pairs: Vec<PairSpec>,
}

/// 跑几对共享一个网络的会话，按 [`MultiScenario::pairs`] 的顺序返回每一对的结果。
///
/// # Errors
/// 某一对的帧率或阶段为空、编码器建不起来，或会话里出错。
pub fn run_multi(m: &MultiScenario) -> Result<Vec<Outcome>, Error> {
    let specs: Vec<Spec<'_>> = m
        .pairs
        .iter()
        .map(|p| Spec {
            motion: None,
            s: &p.scenario,
            start: Time(p.start_us),
            reverse: p.reverse,
            extra: p.extra_delay_us,
        })
        .collect();
    let out = with_network(&m.network, m.seed, &specs, false)?;
    // 每一对一行指纹（`PEERDESK_E2E_FINGERPRINTS` 设了才写）：身份用这一对自己的场景，名字要各不相同
    for (p, f) in m.pairs.iter().zip(&out) {
        note_fingerprint(&p.scenario, &f.outcome);
    }
    Ok(out.into_iter().map(|f| f.outcome).collect())
}

/// 一对跑完的结果（内部用）：结果、会话记录、墙上耗时、仿真结束的本地时刻。
pub(crate) struct Finished {
    pub(crate) captures: Vec<motion::Capture>,
    pub(crate) assembled: u32,
    pub(crate) decoded: u32,
    pub(crate) outcome: Outcome,
    pub(crate) recorded: Option<Vec<u8>>,
    pub(crate) wall: std::time::Duration,
    pub(crate) end: Time,
}

/// 一对的参数（内部用）。
pub(crate) struct Spec<'a> {
    pub(crate) motion: Option<motion::Clock>,
    pub(crate) s: &'a Scenario,
    pub(crate) start: Time,
    pub(crate) reverse: bool,
    pub(crate) extra: u64,
}

/// 按网络的种类建网络，跑完全部对。
pub(crate) fn with_network(
    plan: &NetworkPlan,
    seed: u64,
    specs: &[Spec<'_>],
    record: bool,
) -> Result<Vec<Finished>, Error> {
    let extra: Vec<u64> = specs.iter().map(|p| p.extra).collect();
    match plan {
        NetworkPlan::Layout1(links) => drive(
            Shared::new(Net::new(seed), extra),
            links.clone(),
            specs,
            record,
        ),
        NetworkPlan::Layout2(plan) => {
            let mut path = Path::new(seed, plan.start.clone());
            for change in &plan.routes {
                path.schedule_route_change(change.clone());
            }
            for (dir, spec) in &plan.cross {
                let _ = path.add_cross(*dir, spec.clone());
            }
            drive(Shared::new(path, extra), plan.steps.clone(), specs, record)
        }
        NetworkPlan::Segmented(plan) => {
            let mut net = Segmented::new(seed, plan.start.clone());
            for change in &plan.routes {
                net.schedule_route_change(change.clone());
            }
            let mut ids = Vec::new();
            for c in &plan.cross {
                ids.push((
                    c.segment,
                    net.add_cross_with(c.segment, c.dir, c.spec.clone(), c.opts),
                ));
            }
            drive(
                Shared::new(SegmentedWire { net, cross: ids }, extra),
                plan.steps.clone(),
                specs,
                record,
            )
        }
    }
}

/// 共享网络：里面的网络加每一对的额外延迟。额外延迟都是 0 时，送达和里面的网络完全一样。
pub(crate) struct Shared<N> {
    inner: N,
    extra: Vec<u64>,
    /// 加了额外延迟、还没到的包：（到达时刻，序号）。
    delayed: BTreeMap<(Time, u64), Delivery<Packet>>,
    next_id: u64,
}

impl<N: Wire> Shared<N> {
    fn new(inner: N, extra: Vec<u64>) -> Self {
        Self {
            inner,
            extra,
            delayed: BTreeMap::new(),
            next_id: 0,
        }
    }

    fn delayed_head(&self) -> Option<Time> {
        self.delayed.keys().next().map(|(t, _)| *t)
    }
}

impl<N: Wire> Network<Packet> for Shared<N> {
    fn send(&mut self, from: usize, to: usize, size_bytes: usize, payload: Packet) {
        self.inner.send(from, to, size_bytes, payload);
    }
    fn peek_time(&self) -> Option<Time> {
        match (self.inner.peek_time(), self.delayed_head()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }
    /// 取出不晚于进来时 `peek_time` 的那一个送达。从里面的网络取出的包要加额外延迟时，挪进延迟队列；
    /// 延迟队列的队首晚于这个时刻就返回 `None`（调用方等到新的 `peek_time` 再来取），决不提前交出去
    /// （2026-11-28 主会话审查发现：以前会把加了延迟的包当场交出去，稀疏的反馈方向上额外延迟等于没加）。
    fn pop(&mut self) -> Option<Delivery<Packet>> {
        let limit = self.peek_time()?;
        loop {
            let inner = self.inner.peek_time();
            let held = self.delayed_head();
            // 两边都只取不晚于 limit 的：挪进延迟队列之后，里面的网络的下一个包也可能已经晚于 limit
            let inner = inner.filter(|t| *t <= limit);
            let held = held.filter(|t| *t <= limit);
            let take_inner = match (inner, held) {
                (Some(a), Some(b)) => a <= b,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => return None,
            };
            if !take_inner {
                return self.delayed.pop_first().map(|(_, d)| d);
            }
            let d = self.inner.pop()?;
            let extra = self.extra.get(d.payload.pair).copied().unwrap_or(0);
            if extra == 0 {
                return Some(d);
            }
            let at = d.at.plus(extra);
            let id = self.next_id;
            self.next_id = self.next_id.saturating_add(1);
            self.delayed.insert((at, id), Delivery { at, ..d });
        }
    }
    fn advance_to(&mut self, t: Time) {
        self.inner.advance_to(t);
    }
    fn in_flight(&self) -> usize {
        self.inner.in_flight() + self.delayed.len()
    }
    fn backlog_us(&self, from: usize, to: usize) -> u64 {
        self.inner.backlog_us(from, to)
    }
    fn stats(&self) -> NetStats {
        self.inner.stats()
    }
    fn path_stats(&self) -> Option<PathStats> {
        self.inner.path_stats()
    }
    fn next_event_time(&self) -> Option<Time> {
        self.inner.next_event_time()
    }
    fn pop_event(&mut self) -> Option<peerdesk_core::path::PathEvent> {
        self.inner.pop_event()
    }
}

/// 一对的帧时钟在哪儿。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clock {
    /// 还没开始：在这个全局时刻开始。
    Before(Time),
    /// 在一帧里：这一帧在这个本地时刻结束。
    InFrame(Time),
    /// 全部阶段做完了。
    Done,
}

/// 非零模型只有一个任务占有编码器；任务完成之前不发布网络发送状态。
enum Encoding {
    Inline,
    Delayed {
        encoder: Box<dyn VideoEncoder>,
        clock: encode_time::Sampler,
        pending: Option<Box<PendingEncode>>,
        captures: BTreeMap<u32, Time>,
        /// 异步硬编模型；打开时任务走它，不用 `pending`。
        hw: Option<Box<async_output::HwOutput>>,
    },
}

/// 清晰关键帧的编码耗时。OpenH264 新开编码器按指定 QP 编关键帧，要先拿黑帧初始化一次：
/// 1440×900 实测编码 17.2 ms、初始化 12.8 ms，所以是平常一帧的 1.75 倍。
const fn sharp_key_us(frame_us: u64) -> u64 {
    frame_us.saturating_mul(1750) / 1000
}

struct PendingEncode {
    budget: Option<frame_path::BudgetTrace>,
    ready: Time,
    job: peerdesk_core::media::FrameJob,
    /// 成品对应的源图；空手结束的异步任务没有。
    input: Option<CapturedInput>,
    /// 成品的采集时刻。阻塞模型就是任务开始；异步模型取回更早的提交时是那一次提交的时刻。
    captured: Time,
    encoded: Option<peerdesk_core::video::EncodedFrame>,
    refine: peerdesk_core::video::RefineStatus,
    changed: bool,
    timing: peerdesk_core::video::EncodeTiming,
    /// 异步硬编：硬件里还有没有没取走的提交。阻塞模型为 `None`。
    awaiting: Option<bool>,
    /// 异步硬编的成品什么时候就绪；阻塞模型和空手结束的任务没有。
    output_ready: Option<Time>,
}

impl Encoding {
    fn busy(&self) -> bool {
        match self {
            Self::Inline => false,
            Self::Delayed { pending, hw, .. } => {
                pending.is_some() || hw.as_ref().is_some_and(|hw| hw.busy())
            }
        }
    }

    fn ready(&self) -> Option<Time> {
        match self {
            Self::Inline => None,
            Self::Delayed { hw: Some(hw), .. } => hw.due(),
            Self::Delayed { pending, .. } => pending.as_ref().map(|p| p.ready),
        }
    }

    fn hw(&self) -> Option<&async_output::HwOutput> {
        match self {
            Self::Inline => None,
            Self::Delayed { hw, .. } => hw.as_deref(),
        }
    }

    fn hw_mut(&mut self) -> Option<&mut async_output::HwOutput> {
        match self {
            Self::Inline => None,
            Self::Delayed { hw, .. } => hw.as_deref_mut(),
        }
    }

    /// `changed` 是会话手上还有没派发的变化（只有异步模型用）。
    fn take_ready(&mut self, now: Time, changed: bool) -> Option<PendingEncode> {
        match self {
            Self::Inline => None,
            Self::Delayed {
                encoder,
                hw: Some(hw),
                ..
            } => hw.finish(now, encoder.as_ref(), changed),
            Self::Delayed { pending, .. } => pending.take_if(|p| p.ready <= now).map(|p| *p),
        }
    }
}

/// 一对端点的全部状态。字段和拆分之前的单个会话的局部变量一一对应。
struct Pair<'a> {
    motion: Option<motion::Clock>,
    opportunities: Vec<motion::Capture>,
    s: &'a Scenario,
    index: usize,
    host: usize,
    viewer: usize,
    start: Time,
    extra: u64,
    interval: u64,
    /// 当前帧拍的标称时刻。只在画面变化不落在帧拍上时和采集时刻不同。
    beat: Time,
    /// 下一次源变化的时刻，帧拍到了才采到它。
    source_at: Time,
    profile: Stopwatch,
    decode_summary: decode_time::DecodeSummary,
    decoding: Option<decode_clock::Decoder>,
    /// 控制端待回报的解码计时，只留最新一帧（和产品一样）；不回报为 `None`。
    stage_outbox: Option<stage_feedback::Outbox>,
    /// 被控端收到的最新一条。
    peer_stage: stage_feedback::Latest,
    stage: Box<dyn Stage>,
    tx: MediaSender,
    rx: MediaReceiver,
    wall: std::time::Instant,
    route_changes: Vec<u64>,
    seg_queue: Vec<(u128, u64)>,
    captured: Vec<Time>,
    /// 最近一个百分位样本；只给抽样分布和无新帧阶段的历史回填。
    shown_last: Option<f64>,
    /// 最近实际显示且可测的画质；不受百分位抽样控制，只给时间积分。
    displayed_psnr: Option<f64>,
    /// 时间积分已经结算到的时刻，跨阶段延续。
    shown_since: Time,
    results: Vec<PhaseResult>,
    seq: u32,
    fb_seq: u32,
    overall_wait: u64,
    features: Vec<FeatureRow>,
    #[cfg(feature = "h264-probe-text")]
    patch: probe_text::Sender,
    #[cfg(feature = "h264-scroll-strip")]
    delta: probe_text::delta::Sender,
    #[cfg(feature = "h264-scroll-strip")]
    strip_enabled: bool,
    source_history: Option<peerdesk_core::temporal::Source>,
    quality: Option<quality::Trace>,
    frame_path: Option<frame_path::FramePath>,
    trace_events: bool,
    trace: Vec<String>,
    gate: (u32, u32, u32),
    waiting_since: Option<Time>,
    /// `waiting_since` 那次变化从源头发生到被采到等了多久。
    capture_wait: u64,
    /// 被控端循环自走的节拍，变化不落在帧拍上时才有。
    host_tick: Option<Time>,
    blocked: gate::Gate,
    first_picture: Option<u64>,
    first_shown_psnr: Option<f64>,
    /// 清晰起步提前编的清晰关键帧，和编它的编码器。
    rehearsal: Option<(Box<PendingEncode>, Box<dyn VideoEncoder>)>,
    /// 用户操作引起、还没开编的变化（见 [`Scenario::switch_input`]）。
    operation: Option<Time>,
    first: bool,
    pending: bool,
    /// 仅重查已观察到的变化，不能推进下一次源采样。
    #[cfg(feature = "h264-plan-clock")]
    retry: Recheck,
    overall_freezes: u32,
    states: StateShare,
    counter: Counter,
    journal: Option<Journal>,
    /// 本地时间。
    now: Time,
    next_feedback: Time,
    #[cfg(feature = "h264-quiet-window")]
    quiet: peerdesk_core::media::repair::QuietWindow,
    #[cfg(feature = "h264-head-gap")]
    head_gap: peerdesk_core::media::repair::HeadGap,
    feedback_schedule: peerdesk_core::media::reports::Schedule,
    next_tick: Time,
    pacer: peerdesk_core::pacer::Pacer,
    pacing: bool,
    clock: Clock,
    /// 第几个阶段、这个阶段还剩几帧。
    phase: usize,
    frames_left: u32,
    acc: Option<PhaseAcc>,
    outcome: Option<Finished>,
    received_bytes: u64,
    first_received: Option<Time>,
    flow: flow::FlowLog,
    encoding: Encoding,
    /// 每次画面变化到显示的等待（见 `Outcome::waits_us`）。
    waits_us: Vec<u64>,
    /// 上面每次等待结束（显示出来）的时刻。
    waits_end_us: Vec<u64>,
    /// 每次等待花在哪几段；只在异步硬编模型打开时记。
    stages: Option<stages::Tracker>,
}

impl<'a> Pair<'a> {
    fn new(spec: &Spec<'a>, index: usize, record: bool) -> Result<Self, Error> {
        let s = spec.s;
        #[cfg(feature = "h264-plan-clock")]
        let policy = planner_trials::policy()?;
        if s.decode_time != decode_time::DecodeTime::Zero && s.codec != CodecKind::H264 {
            return Err(Error::InvalidArgument(
                "nonzero decode clock currently supports L1 H264 only",
            ));
        }
        if s.fps == 0 || s.phases.is_empty() {
            return Err(Error::InvalidArgument("帧率和阶段都不能为空"));
        }
        let vt_async = s.encode_output != encode_output::EncodeOutput::Blocking;
        if vt_async && (s.encode_time == encode_time::EncodeTime::Zero || !s.codec.is_h264()) {
            return Err(Error::InvalidArgument(
                "异步硬编模型需要 H.264 和不为零的编码耗时",
            ));
        }
        let interval = 1_000_000 / u64::from(s.fps);
        let mut profile = Stopwatch::from_env();
        let tag = Arc::new(AtomicU64::new(0));
        let feed = ChangeFeed::default();
        let (encoder, decoder) = s.codec.make(s, &tag, &feed)?;
        #[cfg(feature = "h264-scroll-strip")]
        let display = probe_text::delta::Display::default();
        #[cfg(feature = "h264-scroll-strip")]
        // 产品的硬编成品没有同源证明，不走单包增量；异步模型照办
        let strip_enabled = s.temporal
            && !vt_async
            && s.codec == CodecKind::H264
            && !matches!(s.encode_time, encode_time::EncodeTime::Zero)
            && s.decode_time == decode_time::DecodeTime::Zero;
        #[cfg(all(
            feature = "h264-scroll-strip",
            feature = "h264-plan-clock",
            feature = "h264-plan-repair"
        ))]
        if strip_enabled && policy.scroll {
            display.enable_scroll();
        }
        #[cfg(feature = "h264-scroll-strip")]
        let decoder = display.wrap(decoder, strip_enabled);
        // L1 在收包的当场解码；L0.5、L0 走控制端用的延后解码（解码器交给量尺里的 DecodeWorker）
        let (stage, inline): (Box<dyn Stage>, Option<Box<dyn VideoDecoder>>) = match s.codec {
            CodecKind::H264L0 => {
                // 导出时间线要画一遍像素（有缓存）；它不算进会话的计时，单独报
                let preparing = profile.start();
                let timeline = timeline::Timeline::cached(s.width, s.height, s.seed, &s.phases)?;
                profile.prepared = preparing.map(|t| t.elapsed()).unwrap_or_default();
                (
                    Box::new(TimelineStage {
                        timeline,
                        next: 0,
                        content: None,
                        feed,
                        worker: DecodeWorker::new(decoder),
                        shown: None,
                    }),
                    None,
                )
            }
            CodecKind::H264L05 => (
                Box::new(DescribedStage {
                    desk: RealisticDesktop::new(s.width, s.height, s.seed)?,
                    feed,
                    version: 0,
                    tag,
                    worker: DecodeWorker::new(decoder),
                    shown: None,
                }),
                None,
            ),
            CodecKind::Tile | CodecKind::H264 => (
                Box::new(PixelStage {
                    #[cfg(feature = "h264-scroll-strip")]
                    display,
                    #[cfg(feature = "h264-probe-text")]
                    patch: probe_text::Receiver::default(),
                    temporal: s.temporal.then(peerdesk_core::temporal::Filter::default),
                    desk: RealisticDesktop::new(s.width, s.height, s.seed)?,
                    shown: None,
                    current: None,
                    #[cfg(all(feature = "h264-plan-repair", feature = "h264-scroll-strip"))]
                    scroll_source: None,
                    #[cfg(all(feature = "h264-plan-repair", feature = "h264-scroll-strip"))]
                    presented: None,
                    #[cfg(all(feature = "h264-plan-repair", feature = "h264-scroll-strip"))]
                    preview_frame: None,
                    sources: std::collections::VecDeque::new(),
                }),
                Some(decoder),
            ),
        };
        let wall = std::time::Instant::now();
        let cfg = SenderConfig {
            fps: s.max_fps(),
            start_bps: s.start_bps,
            max_bps: s.max_bps,
            profile: s.profile,
            estimator: s.estimator,
            policy: s.policy,
            ..SenderConfig::default()
        };
        let (mut tx, encoding) = match encode_time::Sampler::new(s.encode_time, s.seed, index) {
            Some(clock) => (
                MediaSender::detached(cfg, encoder.codec()),
                Encoding::Delayed {
                    encoder,
                    clock,
                    pending: None,
                    captures: BTreeMap::new(),
                    hw: vt_async.then(|| Box::new(async_output::HwOutput::new(s.encode_output))),
                },
            ),
            None => (MediaSender::new(cfg, encoder), Encoding::Inline),
        };
        let charge = decode_time::Charge::new(s.decode_time, s.seed, index);
        let (mut rx, decoding) = match (inline, charge) {
            (Some(decoder), Some(charge)) => (
                MediaReceiver::detached(Time::ZERO, cfg.deadline_us),
                Some(decode_clock::Decoder::new(
                    decoder,
                    charge,
                    s.decode_steps.clone(),
                )),
            ),
            (Some(decoder), None) => (
                MediaReceiver::new(Time::ZERO, cfg.deadline_us, decoder),
                None,
            ),
            (None, _) => (MediaReceiver::detached(Time::ZERO, cfg.deadline_us), None),
        };
        let proof_format = if cfg!(feature = "h264-stationary-band") {
            peerdesk_core::temporal::ProofFormat::StationaryBand
        } else {
            peerdesk_core::temporal::ProofFormat::Motion
        };
        if s.temporal {
            if s.codec != CodecKind::H264 || decoding.is_some() {
                return Err(Error::InvalidArgument("同源对照需要 H.264 和同步解码"));
            }
            rx.enable_rgb_format(proof_format);
        }
        rx.set_keyframe_grace(s.codec.is_h264());
        rx.set_fec(s.fec);
        tx.set_fec(s.fec);
        #[cfg(feature = "h264-recovery-preview")]
        if s.temporal && s.fec == peerdesk_core::transport::Fec::Rs {
            tx.enable_recovery_preview();
            rx.enable_recovery_preview();
            #[cfg(feature = "h264-plan-clock")]
            if policy.key_preview {
                rx.enable_key_preview();
            }
            #[cfg(feature = "h264-plan-clock")]
            if policy.probe_copy {
                rx.enable_probe_copy();
            }
        }

        let reporting = decoding.is_some() && s.decode_feedback;
        if reporting {
            tx.enable_stage_timing();
        }
        // 网络控制器要到达报告时两端都打开（产品里由握手的 TRANSPORT_CC 决定）
        tx.set_reports(true);
        if s.trace && s.codec == CodecKind::H264 {
            tx.observe_delivery();
        }
        rx.set_reports(tx.reports());
        // 静止时探测（产品里由握手的 PROBE_TRAIN 决定；新版本之间都打开）
        tx.set_idle_probe(true);
        tx.set_start_probe(s.start_probe);
        tx.set_probe_ids(s.probe_ids);
        if s.native_start {
            tx.start_at_native_size();
        }
        if s.sharp_start {
            tx.set_sharp_start(true);
            // 提前编用另一个线程，不占正常开编；没有编码耗时的世界不需要。硬件只有会整帧丢弃的才另开一个
            tx.set_sharp_rehearsal(match &encoding {
                Encoding::Inline => false,
                Encoding::Delayed { hw, .. } => hw.is_none() || s.hw_drops,
            });
            rx.set_sharp_start(true);
        } else {
            tx.set_start_train(s.start_train);
        }
        tx.set_direct_refine(s.direct_refine);
        tx.set_light_slots(s.light_slots);
        tx.set_steady_slots(s.steady_slots);
        tx.set_slow_decode(s.slow_decode);
        tx.set_small_copies(s.small_copies);
        tx.set_tail_probe(s.tail_probe);
        tx.set_ack_probe(s.ack_probe);
        tx.set_size_proof(s.size_proof);
        tx.set_key_loss_proof(s.key_loss_proof);
        tx.set_short_changes(s.short_changes);
        tx.set_limiter_proof(s.limiter_proof);
        tx.set_decode_pacing(s.decode_pacing);
        #[cfg(all(feature = "h264-plan-clock", feature = "h264-scroll-strip"))]
        let policy = peerdesk_core::media::planner::Policy {
            scroll: policy.scroll && strip_enabled,
            ..policy
        };
        #[cfg(feature = "h264-plan-clock")]
        tx.set_planner_policy(policy);
        rx.set_probe_ids(s.probe_ids);
        let journal = record.then(|| Journal::new(s, tx.estimator()));
        let (host, viewer) = if spec.reverse { (1, 0) } else { (0, 1) };
        Ok(Self {
            s,
            index,
            host,
            viewer,
            start: spec.start,
            motion: spec.motion,
            opportunities: Vec::new(),
            extra: spec.extra,
            interval,
            beat: Time::ZERO,
            source_at: Time::ZERO,
            profile,
            decode_summary: decode_time::DecodeSummary::default(),
            decoding,
            stage_outbox: reporting.then(stage_feedback::Outbox::default),
            peer_stage: stage_feedback::Latest::default(),
            stage,
            tx,
            rx,
            wall,
            route_changes: Vec::new(),
            encoding,
            // 分段路径每段正向排队：（时间加权的和 微秒·微秒，最大 微秒），按帧末采样
            seg_queue: Vec::new(),
            // 每一帧的采集时间，按帧号。
            captured: vec![Time::ZERO],
            shown_last: None,
            displayed_psnr: None,
            shown_since: Time::ZERO,
            results: Vec::new(),
            #[cfg(feature = "h264-scroll-strip")]
            delta: Default::default(),
            #[cfg(feature = "h264-scroll-strip")]
            strip_enabled,
            #[cfg(feature = "h264-probe-text")]
            patch: probe_text::Sender::new(s.temporal && s.codec == CodecKind::H264 && !vt_async),
            seq: 0,
            fb_seq: 0,
            overall_wait: 0,
            features: Vec::new(),
            frame_path: (s.trace && s.codec == CodecKind::H264)
                .then(|| frame_path::FramePath::new(s.trace_departures)),
            source_history: s
                .temporal
                .then(|| peerdesk_core::temporal::Source::with_format(proof_format)),
            quality: (s.trace && s.codec == CodecKind::H264).then(quality::Trace::default),
            trace_events: s.trace,
            trace: Vec::new(),
            // 调试：每秒里因为哪个闸门没编帧（等关键帧、在途满、节奏器忙）
            gate: (0, 0, 0),
            // 源画面变了、控制端还没看到新画面：从哪个时刻开始等的。
            waiting_since: None,
            capture_wait: 0,
            // 节拍和屏幕刷新各走各的，相位按种子定
            host_tick: s
                .arrival_jitter
                .then(|| Time(gate::mix(s.seed, 1 << 63) % HOST_TICK_US)),
            blocked: gate::Gate::default(),
            // 会话开始到看到第一幅画面用了多久。
            first_picture: None,
            first_shown_psnr: None,
            operation: None,
            rehearsal: None,
            first: true,
            // 画面变了但还没编（在途数据满了）。
            pending: false,
            #[cfg(feature = "h264-plan-clock")]
            retry: Recheck::Normal,
            overall_freezes: 0,
            states: StateShare::default(),
            counter: Counter::default(),
            journal,
            now: Time::ZERO,
            next_feedback: Time(FEEDBACK_US),
            #[cfg(feature = "h264-quiet-window")]
            quiet: Default::default(),
            #[cfg(feature = "h264-head-gap")]
            head_gap: if cfg!(feature = "h264-head-cost") {
                peerdesk_core::media::repair::HeadGap::bounded_growth()
            } else if cfg!(feature = "h264-head-growth") {
                peerdesk_core::media::repair::HeadGap::on_growth()
            } else {
                Default::default()
            },
            feedback_schedule: peerdesk_core::media::reports::Schedule::new(Time::ZERO),
            next_tick: Time::ZERO,
            pacer: peerdesk_core::pacer::Pacer::new(Time(0)),
            pacing: s.pacing,
            clock: Clock::Before(spec.start),
            phase: 0,
            frames_left: 0,
            acc: None,
            outcome: None,
            received_bytes: 0,
            first_received: None,
            flow: flow::FlowLog::default(),
            waits_us: Vec::new(),
            waits_end_us: Vec::new(),
            stages: vt_async.then(|| {
                stages::Tracker::new(match &s.network {
                    NetworkPlan::Layout1(links) => Some(links.clone()),
                    NetworkPlan::Layout2(_) | NetworkPlan::Segmented(_) => None,
                })
            }),
        })
    }

    /// 全局时间 → 本地时间。
    fn local(&self, t: Time) -> Time {
        Time(t.micros().saturating_sub(self.start.micros()))
    }

    /// 本地时间 → 全局时间。
    fn global(&self, t: Time) -> Time {
        t.plus(self.start.micros())
    }

    const fn active(&self) -> bool {
        matches!(self.clock, Clock::InFrame(_))
    }

    /// 下一个帧边界（全局时刻）。
    fn boundary(&self) -> Option<Time> {
        match self.clock {
            Clock::Before(t) => Some(t),
            Clock::InFrame(end) => Some(self.global(end)),
            Clock::Done => None,
        }
    }

    /// 这一帧里最早的定时器（全局时刻）；只算早于帧末的（帧末那一刻的留给下一帧）。
    fn next_timer(&self) -> Option<Time> {
        let Clock::InFrame(end) = self.clock else {
            return None;
        };
        [
            Some(self.next_feedback),
            Some(self.next_tick),
            self.pacer.next_due(
                self.now,
                self.tx.dispatch_bps(self.now, &self.pacer, self.pacing),
            ),
            self.encoding.ready(),
            self.rehearsal
                .as_ref()
                .filter(|_| self.tx.sharp_rehearsal() == Rehearsal::Publish)
                .map(|(p, _)| p.ready),
            self.encoding.hw().and_then(async_output::HwOutput::wake_at),
            self.host_tick,
            self.rx.start_release_at(),
            #[cfg(feature = "h264-plan-clock")]
            match self.retry {
                Recheck::Cadence(at) | Recheck::Decoder(at) => Some(at),
                Recheck::Normal | Recheck::Transport => None,
            },
            self.decoding
                .as_ref()
                .and_then(decode_clock::Decoder::ready),
        ]
        .into_iter()
        .flatten()
        .min()
        .filter(|t| *t < end)
        .map(|t| self.global(t))
    }

    /// 记账到全局时刻 `when`（推进网络之前调用：真实排队用的是推进之前的值，和拆分之前一样）。
    fn account(&mut self, net: &impl Network<Packet>, when: Time) {
        if !self.active() {
            return;
        }
        let when = self.local(when);
        self.states.add(
            self.tx.rate_state(),
            net.backlog_us(self.host, self.viewer),
            when.since(self.now),
        );
        self.counter.held(self.tx.rate_bps(), when.since(self.now));
    }

    /// 网络推进到全局时刻 `when` 以后，本地时钟跟上。
    fn arrive_at(&mut self, when: Time) {
        if self.active() {
            self.now = self.local(when);
        }
    }

    /// 一个阶段开始；空的阶段（0 帧）当场结束，直到有帧的阶段或全部做完。
    fn begin_phase(&mut self) {
        loop {
            let Some(phase) = self.s.phases.get(self.phase).copied() else {
                self.clock = Clock::Done;
                return;
            };
            let mut acc = PhaseAcc::new(self.now);
            // 阶段开始时画面已经清晰（例如上一阶段停下来之后补清晰了）。
            let gauging = self.profile.start();
            if self.stage.sharp() {
                acc.sharp_at = Some(self.now);
            }
            self.profile.stop(Part::Gauge, gauging);
            self.acc = Some(acc);
            self.frames_left = phase.frames;
            if phase.frames > 0 {
                return;
            }
            self.end_phase();
            self.phase += 1;
        }
    }

    /// 帧开始：渲染、决定编不编、编码、交给节奏器发出。`steps` 是网络按时间表换参数（在帧开始时做）。
    fn begin_frame<N: Wire>(
        &mut self,
        net: &mut Shared<N>,
        steps: &mut Steps<N::Step>,
    ) -> Result<(), Error> {
        let Some(phase) = self.s.phases.get(self.phase).copied() else {
            self.clock = Clock::Done;
            return Ok(());
        };
        let now = self.now;
        let source_wait = now.since(self.source_at);
        let mut next_source = None;
        let video = self.motion.map(|clock| {
            let i = phase.frames - self.frames_left;
            self.interval = clock.time(i + 1) - clock.time(i);
            clock.video_frame(i)
        });
        if self.s.arrival_jitter && video.is_none() {
            let period = 1_000_000 / u64::from(self.s.fps);
            self.beat = self.beat.plus(period);
            let source = self.beat.plus(self.arrival_offset(phase.action, period));
            // 屏幕到下一次刷新才拿出新画面。内容比刷新快时跟着内容走
            let refresh = HOST_TICK_US.min(period);
            let next = Time((source.micros() / refresh + 1) * refresh);
            self.interval = next.since(now).max(1);
            next_source = Some(source);
        }
        self.clock = Clock::InFrame(now.plus(self.interval));
        self.source_at = next_source.unwrap_or_else(|| now.plus(self.interval));
        // 上一帧的编码耗时超过一个帧间隔时，到这里才编完
        self.release_encoded()?;
        self.frames_left = self.frames_left.saturating_sub(1);
        // 被控端：这一帧。
        steps.apply_due(&mut net.inner, self.global(now));
        // 第一帧总要发：控制端还什么都没有。
        let rendering = self.profile.start();
        let moved = match video {
            Some(frame) => self.stage.video_at(frame)?,
            None => self.stage.step(phase.action)?,
        };
        self.profile.stop(Part::Render, rendering);
        if let Some(trace) = &mut self.quality {
            trace.step(now, moved);
        }
        let changed = moved || std::mem::take(&mut self.first);
        if changed && self.waiting_since.is_none() {
            self.waiting_since = Some(now);
            self.capture_wait = source_wait;
        }
        self.pending |= changed;
        // 和产品一样：画面变了就告诉发送端（编不编这一帧另说），判断画面是不是停下了
        if changed {
            #[cfg(feature = "h264-probe-text")]
            self.patch.changed();
            self.tx.screen_changed(now);
        }
        // 点击早就从控制端发出了，这里按画面变化的时刻算，两端都不提前
        if changed && self.s.switch_input && phase.action == Action::Switching {
            self.operation = Some(now);
            self.tx.note_operation(now);
            self.rx.note_start_operation(now);
            self.release_start()?;
        }
        // 画面没变就没有采集回调，静止时靠自走的节拍问调度
        if self.s.arrival_jitter && !changed {
            return Ok(());
        }
        self.attempt_frame(net, changed, video)
    }

    /// 下一次画面变化比帧拍晚多少。视频源自己有稳定的节拍，整段只错开一个相位。
    fn arrival_offset(&self, action: Action, period: u64) -> u64 {
        let step = if action == Action::Video {
            u64::try_from(self.phase).unwrap_or(0) << 32
        } else {
            self.beat.micros()
        };
        gate::mix(self.s.seed, step) % period.max(1)
    }

    /// 逐帧诊断打开时，开编前那一刻的预算快照。
    fn budget_trace(&self) -> Option<frame_path::BudgetTrace> {
        self.frame_path.as_ref().map(|_| {
            let plan = self.tx.frame_budget_at(self.now);
            frame_path::BudgetTrace {
                original: self.tx.original_delivery(self.now, plan.interval_us),
                plan,
                queued_bytes: self.pacer.queued_bytes(),
            }
        })
    }

    fn nominal_rtt_us<N: Wire>(&self, net: &Shared<N>) -> u64 {
        net.inner
            .nominal_rtt_us()
            .saturating_add(self.extra.saturating_mul(2))
    }

    /// 只有普通帧边界会渲染下一张图。这里始终读取当前桌面，重新报价并按实际开编时刻采集。
    fn attempt_frame<N: Wire>(
        &mut self,
        net: &mut Shared<N>,
        changed: bool,
        video: Option<u32>,
    ) -> Result<(), Error> {
        let now = self.now;
        // 在途数据超过上限，或上一帧还没发完（发送队列最多放一帧）：这一帧不编，
        // 变化攒着，等发完、确认之后编最新的画面。
        // 和产品一样每一轮都检查迟迟没有结论的帧（整个关键帧都被瓶颈丢掉时，接收端不知道有这一帧，
        // 只能靠发送端超时判丢；只在编帧时检查的话，等关键帧时不编帧，就永远等下去）。
        if let Some(path) = &mut self.frame_path {
            self.tx
                .expire_unacked_with(now, |event| path.settled(now, event));
        } else {
            self.tx.expire_unacked(now);
        }
        use peerdesk_core::media::{admission::Block, planner::Capture};
        // 仿真只有源变化，没有真实输入序号，不能假装是 Interactive。
        // 只有声明了换窗是用户操作的世界例外。
        self.operation.take_if(|_| !self.pending);
        let capture = if let Some(at) = self.operation {
            Capture::Operation {
                age_us: now.since(at),
            }
        } else if self.pending {
            Capture::Changed
        } else if self.encoding.hw().is_some_and(|hw| hw.output_ready(now)) {
            Capture::OutputReady
        } else {
            Capture::Idle
        };
        if let Some(hw) = self.encoding.hw_mut().filter(|_| changed) {
            hw.newer(now);
        }
        let plan = self
            .tx
            .plan_frame(now, &self.pacer, self.pacing, capture, self.encoding.busy());
        #[cfg(feature = "h264-plan-clock")]
        self.arm_retry(plan.recheck());
        let recheck = plan.recheck();
        if let Some(hw) = self.encoding.hw_mut() {
            hw.asked(now, recheck);
        }
        let slot = plan.opportunity();
        let demand = plan.demand();
        self.blocked.asked(now, self.pending, slot.decision());
        diag::event("admission", TraceKey::None, || {
            format!("changed={changed} demand={demand:?} slot={slot:?} queued_bytes={} flight_bytes={} fps={}",self.pacer.queued_bytes(),self.tx.in_flight(),self.tx.fps())
        });
        if let Some(log) = self.frame_path.as_mut().and_then(|p| p.departures.as_mut()) {
            log.opportunity(now, changed, &plan);
        }
        // 保留历史计数，编码忙也能同时观察到传输受限。真正的跳帧原因另记。
        if self.trace_events && slot.wanted && slot.due {
            match slot.transport() {
                Some(Block::Reference) => self.gate.0 += 1,
                Some(Block::InFlight) => self.gate.1 += 1,
                Some(Block::Pacer) => self.gate.2 += 1,
                None => {}
            }
        }
        if let Some(video_frame) = video {
            self.opportunities.push(motion::Capture {
                at_us: now.micros(),
                video_frame,
                effective_fps: self.tx.fps(),
                limits: self.tx.fps_limits(),
                transport_ready: slot.transport().is_none(),
                decision: motion::decision(slot.decision()),
                wall_us: None,
                budget: None,
            });
        }
        #[cfg(all(feature = "h264-plan-repair", feature = "h264-scroll-strip"))]
        if self.strip_enabled
            && changed
            && !self.encoding.busy()
            && matches!(
                slot.decision(),
                peerdesk_core::media::admission::Decision::Cadence
                    | peerdesk_core::media::admission::Decision::Network(Block::InFlight)
            )
        {
            self.tx.note_scroll_wait(now);
            if self.tx.wants_scroll(now) {
                self.prepare_scroll(now)?;
            }
        }
        if let Some(start) = plan.into_start() {
            let blocked = self.blocked.start(now);
            if let Some(stages) = self.stages.as_mut().filter(|_| self.pending) {
                stages.waited(now, blocked);
            }
            let budget = self.budget_trace();
            let rtt = self.nominal_rtt_us(net);
            if let Encoding::Delayed {
                encoder,
                clock,
                hw: Some(hw),
                ..
            } = &mut self.encoding
            {
                let job = self.tx.start_frame(start, rtt);
                let changed = std::mem::take(&mut self.pending);
                let input = self.stage.capture_input()?;
                let encoding = self.profile.start();
                hw.start(
                    encoder.as_mut(),
                    clock,
                    async_output::Task {
                        captured: job.started,
                        job,
                        changed,
                        budget,
                    },
                    input,
                )?;
                self.profile.stop(Part::Encode, encoding);
            } else if let Encoding::Delayed {
                encoder,
                clock,
                pending,
                ..
            } = &mut self.encoding
            {
                let job = self.tx.start_frame(start, rtt);
                let changed = std::mem::take(&mut self.pending);
                let input = self.stage.capture_input()?;
                #[cfg(feature = "h264-probe-text")]
                if let CapturedInput::Pixels(rgb) = &input {
                    self.patch.prepare(job.frame_id, now.micros(), rgb);
                }
                let encoding = self.profile.start();
                let wall = video.map(|_| std::time::Instant::now());
                let (encoded, refine) = input.encode(encoder.as_mut(), &job, changed)?;
                #[cfg(feature = "h264-scroll-strip")]
                let (encoded, refine) = {
                    let mut output = encoded;
                    let mut status = refine;
                    if self.strip_enabled {
                        if let (CapturedInput::Pixels(rgb), Some(f)) = (&input, output.as_mut()) {
                            self.delta.plan(job.tiles);
                            #[cfg(feature = "h264-plan-repair")]
                            {
                                self.delta.bridge = self.tx.take_bridge(job.started, job.frame_id);
                            }
                            if !self.delta.adapt(rgb, f, job.started.micros()) {
                                encoder.on_lost(job.frame_id);
                                (output, status) = input.encode(encoder.as_mut(), &job, true)?;
                                if !output.as_ref().is_some_and(|f| f.key) {
                                    return Err(Error::Inconsistent("scroll resync needs key"));
                                }
                                self.delta = Default::default();
                            }
                        }
                    }
                    (output, status)
                };
                if let (Some(start), Some(c)) = (wall, self.opportunities.last_mut()) {
                    c.wall_us = Some(start.elapsed().as_micros());
                    c.budget = Some(motion::Budget {
                        interval_us: job.interval_us,
                        link_bps: job.link_bps,
                        stale: job.rate_stale,
                        has_output: encoded.is_some(),
                    });
                }
                // 使用当前任务自己的元数据，不读取后续任务或编码器后端报告的值。
                let timing = encoder.timing();
                self.profile.stop(Part::Encode, encoding);
                let mut encode_us = clock.next_at(now);
                if job.key_qp.is_some() {
                    encode_us = sharp_key_us(encode_us);
                }
                // 无输出也占用同一次模型耗时，和旧 held 空分片任务的语义一致。
                *pending = Some(Box::new(PendingEncode {
                    budget,
                    ready: now.plus(encode_us),
                    captured: job.started,
                    job,
                    input: Some(input),
                    encoded,
                    refine,
                    changed,
                    timing,
                    awaiting: None,
                    output_ready: None,
                }));
            } else {
                let before = self.tx.stats();
                let changed = std::mem::take(&mut self.pending);
                let encoding = self.profile.start();
                let out = if let Some(history) = &mut self.source_history {
                    let CapturedInput::Pixels(rgb) = self.stage.capture_input()? else {
                        return Err(Error::Inconsistent("同源对照需要 RGB 采集"));
                    };
                    self.tx.on_rgb_frame(start, &rgb, changed, rtt, history)?
                } else {
                    self.stage.encode(&mut self.tx, start, changed, rtt)?
                };
                self.counter.after(self.tx.rate_bps(), self.tx.fps());
                self.profile.stop(Part::Encode, encoding);
                if let Some(j) = self.journal.as_mut() {
                    j.frame(now, &self.tx, before, changed);
                }
                if let Some(path) = &mut self.frame_path {
                    let after = self.tx.stats();
                    if after.frames != before.frames {
                        if let Some(log) = &mut path.departures {
                            log.debug.publish(
                                now,
                                after.frames,
                                &self.tx,
                                &out,
                                budget.as_ref().and_then(|b| b.plan.refinement),
                            );
                        }
                        path.inline(
                            after.frames,
                            now,
                            after.keyframes != before.keyframes,
                            after.video_bytes.saturating_sub(before.video_bytes),
                            budget,
                        );
                    }
                }
                let before = before.frames;
                if self.tx.stats().frames != before {
                    self.captured.push(now);
                    let id =
                        u32::try_from(self.captured.len().saturating_sub(1)).unwrap_or(u32::MAX);
                    self.stage.remember_source(id);
                    if self.trace_events {
                        let bytes: usize = out.iter().map(|o| o.body.len()).sum();
                        if bytes > 4_000 {
                            self.trace.push(format!(
                                "[{:>6} ms] 大帧 {bytes} B（关键帧累计 {}），码率 {} kbps",
                                now.micros() / 1000,
                                self.tx.stats().keyframes,
                                self.tx.rate_bps() / 1000
                            ));
                        }
                    }
                }
                self.tx.enqueue_frame(self.now, &mut self.pacer, out);
            }
            self.send(net)?;
        } else if self.pending {
            self.collect_ready(net)?;
        }
        Ok(())
    }

    /// 当前采样区间结束即丢弃旧的重查计划。同一时刻由新的源边界优先，不发旧画面。
    #[cfg(feature = "h264-plan-clock")]
    fn arm_retry(&mut self, retry: Recheck) {
        self.retry = Recheck::Normal;
        let Clock::InFrame(end) = self.clock else {
            return;
        };
        if self.pending
            && self.tx.plan_clock_enabled()
            && self.s.temporal
            && self.s.codec == CodecKind::H264
            && self.motion.is_none()
            && matches!(self.encoding, Encoding::Delayed { hw: None, .. })
        {
            self.retry = match retry {
                Recheck::Cadence(at) | Recheck::Decoder(at) if at > self.now && at < end => retry,
                Recheck::Transport => retry,
                Recheck::Normal | Recheck::Cadence(_) | Recheck::Decoder(_) => Recheck::Normal,
            };
        }
    }

    /// 在同刻已到达的反馈和出队都处理完后复查。传输放行没有单独的轮询时钟。
    #[cfg(feature = "h264-plan-clock")]
    fn retry_pending<N: Wire>(&mut self, net: &mut Shared<N>) -> Result<(), Error> {
        if !self.active() || !self.pending {
            return Ok(());
        }
        let ready = match self.retry {
            Recheck::Cadence(at) | Recheck::Decoder(at) => at <= self.now,
            Recheck::Transport => self.tx.transport_ready(self.now, &self.pacer, self.pacing),
            Recheck::Normal => false,
        };
        if ready {
            self.retry = Recheck::Normal;
            self.attempt_frame(net, false, None)?;
        }
        Ok(())
    }

    /// 节奏器里到时间的包发出去，记进这个阶段的字节。
    fn send(&mut self, net: &mut impl Network<Packet>) -> Result<(), Error> {
        let sending = self.profile.start();
        let mut tagged = Tagged {
            #[cfg(feature = "h264-probe-text")]
            patch: &mut self.patch,
            path: self.frame_path.as_mut(),
            stages: self.stages.as_mut(),
            pace_bps: 0,
            net,
            pair: self.index,
            host: self.host,
            viewer: self.viewer,
            packets: 0,
        };
        let wire = send_ready(
            &mut self.pacer,
            &mut self.tx,
            self.pacing,
            &mut tagged,
            self.now,
            &mut self.seq,
        )?;
        if tagged.packets > 0 {
            self.flow.sent(self.now, tagged.packets, wire);
            self.tx.resume_probe_after_send(&mut self.pacer);
        }
        if let Some(acc) = self.acc.as_mut() {
            acc.bytes = acc.bytes.saturating_add(wire);
        }
        self.counter.sent(self.now, wire);
        self.profile.stop(Part::Send, sending);
        Ok(())
    }

    /// “路径变了”事件。
    fn route_event(&mut self, at: Time) {
        if !self.active() {
            return;
        }
        self.route_changes.push(at.micros());
        route_changed(&mut self.tx, &mut self.rx, at);
    }

    /// 到模型完成时刻才登记关键帧、在途字节、ACK 计时和下一次静止探测。
    fn release_encoded(&mut self) -> Result<bool, Error> {
        let pending = match self.encoding.take_ready(self.now, self.pending) {
            Some(pending) => pending,
            None => match self.take_rehearsed() {
                Some(pending) => pending,
                None => return Ok(false),
            },
        };
        if let Some(awaiting) = pending.awaiting {
            self.tx.set_output_pending(awaiting);
            self.tx.set_encode_time(async_output::BUSY_US, true);
        } else {
            // 使用任务预定服务时间，不计入晚唤醒额外造成的调度延迟。
            // 压力模型的服务时间是假设，不代表硬件 CPU 实测。
            let service_us = pending.ready.since(pending.job.started);
            self.tx
                .set_encode_time(pending.timing.busy_us(service_us), pending.timing.hardware);
        }
        // 硬件编码器把这一帧丢了（只有 `hw_drops` 的世界会）：和产品一样告诉发送端是预算不够
        if pending.timing.dropped {
            self.tx.encoder_dropped(self.now);
        }
        self.tx
            .note_stream_qp(pending.timing.qp.filter(|_| pending.encoded.is_some()));
        let before = self.tx.stats();
        let refinement = pending.budget.as_ref().and_then(|b| b.plan.refinement);
        if let (Some(path), Some(encoded)) = (&mut self.frame_path, &pending.encoded) {
            // 逐帧表的采集时刻跟着成品走；阻塞模型两者相等
            let job = peerdesk_core::media::FrameJob {
                started: pending.captured,
                ..pending.job.clone()
            };
            path.encoded(self.now, &job, encoded, pending.timing, pending.budget);
        }
        let hint = match (&mut self.source_history, &pending.input) {
            // 产品不给硬编成品做同源证明
            (Some(history), Some(CapturedInput::Pixels(rgb))) if pending.awaiting.is_none() => {
                history.for_frame(pending.job.frame_id, rgb, pending.encoded.as_ref())
            }
            _ => None,
        };
        // 异步模型和产品一样附上任务看到的变化；阻塞模型保持原样
        let out = self.tx.finish_capture(
            self.now,
            &pending.job,
            pending.encoded,
            pending.refine,
            hint,
            pending.awaiting.is_some() && pending.changed,
        )?;

        self.counter.after(self.tx.rate_bps(), self.tx.fps());
        if let Some(j) = self.journal.as_mut() {
            j.completed(
                self.now,
                pending.job.started,
                pending.job.frame_id,
                &self.tx,
                before,
                pending.changed,
            );
        }
        if self.tx.stats().frames != before.frames {
            if let Some(log) = self.frame_path.as_mut().and_then(|p| p.departures.as_mut()) {
                log.debug
                    .publish(self.now, pending.job.frame_id, &self.tx, &out, refinement);
            }
            if let Encoding::Delayed { captures, .. } = &mut self.encoding {
                captures.insert(pending.job.frame_id, pending.captured);
            }
            if let (Some(stages), Some(ready)) = (&mut self.stages, pending.output_ready) {
                stages.taken(pending.job.frame_id, pending.captured, ready, self.now);
                let after = self.tx.stats();
                stages.queued(
                    pending.job.frame_id,
                    self.now,
                    after.keyframes != before.keyframes,
                    after.video_bytes.saturating_sub(before.video_bytes),
                    (self.tx.rate_bps(), self.tx.fps()),
                    self.tx.decode_interval_us(self.now),
                );
            }
            if let Some(input) = pending.input {
                self.stage.remember_input(pending.job.frame_id, input)?;
            }
            if self.trace_events {
                let bytes: usize = out.iter().map(|o| o.body.len()).sum();
                if bytes > 4_000 {
                    self.trace.push(format!(
                        "[{:>6} ms] 大帧 {bytes} B（关键帧累计 {}），码率 {} kbps",
                        self.now.micros() / 1000,
                        self.tx.stats().keyframes,
                        self.tx.rate_bps() / 1000,
                    ));
                }
            }
        }
        self.tx.enqueue_frame(self.now, &mut self.pacer, out);
        self.rehearse()?;
        Ok(true)
    }

    /// 首帧刚发布：另开一个编码器，现在就编清晰关键帧。
    fn rehearse(&mut self) -> Result<(), Error> {
        let now = self.now;
        let Some(job) = self.tx.take_sharp_rehearsal(now) else {
            return Ok(());
        };
        let Encoding::Delayed {
            encoder, clock, hw, ..
        } = &mut self.encoding
        else {
            return Ok(());
        };
        let Some(mut spare) = encoder.spare() else {
            self.tx.cancel_sharp_rehearsal();
            return Ok(());
        };
        let input = self.stage.capture_input()?;
        let (encoded, refine) = input.encode(spare.as_mut(), &job, true)?;
        // 从随机流的副本取：占用主流的话，之后每一帧的编码耗时都和不提前编的那次对不上，没法逐帧比
        let took = if hw.is_some() {
            async_output::FRESH_SESSION_US
        } else {
            sharp_key_us(clock.clone().next_at(now))
        };
        let pending = PendingEncode {
            budget: None,
            ready: now.plus(took),
            captured: now,
            timing: spare.timing(),
            job,
            input: Some(input),
            encoded,
            refine,
            changed: false,
            awaiting: hw.as_ref().map(|_| false),
            output_ready: None,
        };
        self.rehearsal = Some((Box::new(pending), spare));
        Ok(())
    }

    /// 接收端在等、也编好了：换用那个编码器，这一帧照常发布。不用了就扔掉。
    fn take_rehearsed(&mut self) -> Option<PendingEncode> {
        match self.tx.sharp_rehearsal() {
            Rehearsal::Wait => None,
            Rehearsal::Discard => {
                self.rehearsal = None;
                None
            }
            Rehearsal::Publish => {
                let now = self.now;
                if self.encoding.busy() {
                    return None;
                }
                let (mut pending, spare) = self.rehearsal.take_if(|(p, _)| p.ready <= now)?;
                pending.job.frame_id = self.tx.next_frame_id();
                if let Encoding::Delayed { encoder, hw, .. } = &mut self.encoding {
                    *encoder = spare;
                    if let Some(hw) = hw {
                        hw.adopt(now);
                    }
                }
                Some(*pending)
            }
        }
    }

    /// 醒来：网络控制器的定时任务、发出、该发反馈就发。
    fn wake(&mut self, net: &mut impl Network<Packet>) -> Result<(), Error> {
        if !self.active() {
            return Ok(());
        }
        self.release_encoded()?;
        self.release_decoded()?;
        self.release_start()?;
        let now = self.now;
        let controlling = self.profile.start();
        if self.next_tick <= now {
            self.tx.on_tick(now);
            self.drain_journal(false);
            self.counter.after(self.tx.rate_bps(), self.tx.fps());
            for cluster in self.tx.take_probes_for(&self.pacer) {
                diag::event("probe.enqueue", TraceKey::None, || {
                    format!(
                        "group={} target_bps={} packets={}",
                        cluster.id, cluster.target_bps, cluster.packets
                    )
                });

                self.pacer.push_probe(cluster);
            }
            if !self.pending && !self.encoding.busy() {
                if let Some(packet) = self.tx.take_burst_tail(now, &self.pacer) {
                    self.pacer.push(vec![packet]);
                }
                if let Some(packet) = self.tx.take_tail_probe(now, &self.pacer) {
                    self.pacer.push(vec![packet]);
                }
            }
            if let Some(packet) = self.tx.take_ack_probe(now, &self.pacer) {
                self.pacer.push(vec![packet]);
            }
            #[cfg(feature = "h264-quiet-retry")]
            if self.s.temporal && !self.pending && !self.encoding.busy() && self.pacer.is_empty() {
                #[cfg(feature = "h264-quiet-window")]
                let retry = self.quiet.poll(&mut self.tx, now, FEEDBACK_US);
                #[cfg(not(feature = "h264-quiet-window"))]
                let retry = self.tx.take_quiet_retry(now);
                if let Some(packet) = retry {
                    if let (Some(trace), Some((frame, fragment))) = (
                        self.frame_path.as_mut().and_then(|p| p.departures.as_mut()),
                        packet.fragment,
                    ) {
                        trace.debug.quiet_retry(now, frame, fragment);
                    }
                    self.pacer.push(vec![packet]);
                }
            }
            self.next_tick = now.plus(CC_TICK_US);
            if self.trace_events && now.micros() % 1_000_000 < CC_TICK_US {
                let line = self
                    .tx
                    .controller_line()
                    .unwrap_or_else(|| format!("码率 {} kbps", self.tx.rate_bps() / 1000));
                self.trace.push(format!(
                    "[{:>6} ms] {line}；节奏器排队 {} B，在途 {} B；这一秒不编：等关键帧 {}、在途满 {}、节奏器忙 {}",
                    now.micros() / 1000,
                    self.pacer.queued_bytes(),
                    self.tx.in_flight(),
                    self.gate.0,
                    self.gate.1,
                    self.gate.2
                ));
                self.gate = (0, 0, 0);
                let st = self.tx.stats();
                self.trace.push(format!(
                    "           发送端累计：帧 {}，关键帧 {}，判丢 {}，重传 {}（重传请求 {}，没到时间跳过 {}，原包没发 {}，超额没发 {}）",
                    st.frames, st.keyframes, st.lost, st.retransmitted, st.nack_requests, st.resend_skipped, st.resend_unsent, st.resend_capped
                ));
            }
        }
        self.profile.stop(Part::Control, controlling);
        self.send(net)?;
        let controlling = self.profile.start();
        let feedback = (self.next_feedback <= now).then(|| {
            self.next_feedback = now.plus(FEEDBACK_US);
            self.feedback_schedule.poll(&mut self.rx, now)
        });
        if let Some(check) = &feedback {
            diag::event("receiver.feedback_poll", TraceKey::None, || {
                format!(
                    "expired={:?} reason={:?} next_us={}",
                    check.expired,
                    check.report.as_ref().map(|r| r.reason),
                    self.next_feedback.micros()
                )
            });
        }
        if let Some(check) = feedback {
            self.send_feedback(net, now, check.report)?;
        }
        self.profile.stop(Part::Control, controlling);
        Ok(())
    }

    /// 控制端发这一拍的反馈。有新的解码计时就和网络反馈合成一个包；放不下、或者这一拍只有送达确认、
    /// 没有网络反馈时单独发，和产品的控制端一样。
    fn send_feedback(
        &mut self,
        net: &mut impl Network<Packet>,
        now: Time,
        report: Option<Report>,
    ) -> Result<(), Error> {
        let limit = peerdesk_core::proto::MAX_DATAGRAM - peerdesk_core::proto::HEADER_LEN;
        let stage = |outbox: &Option<stage_feedback::Outbox>, network: Option<Vec<u8>>| {
            let envelope = outbox.as_ref()?.envelope(now, network)?;
            envelope.encode(limit)
        };
        let network = report.as_ref().filter(|r| r.control_flags() == 0);
        let combined = network
            .map(|r| r.body.clone())
            .and_then(|body| stage(&self.stage_outbox, Some(body)));
        let mut sent = combined.is_some();
        if let Some(report) = report {
            let packet = match combined {
                Some(bytes) => (stage_feedback::CONTROL_FLAG, bytes),
                None => (report.control_flags(), report.body.clone()),
            };
            self.send_report(net, now, packet, Some(&report))?;
        }
        if !sent {
            if let Some(bytes) = stage(&self.stage_outbox, None) {
                self.send_report(net, now, (stage_feedback::CONTROL_FLAG, bytes), None)?;
                sent = true;
            }
        }
        if let Some(outbox) = self.stage_outbox.as_mut().filter(|_| sent) {
            outbox.submitted();
        }
        Ok(())
    }

    /// 发一个控制通道的数据报；`report` 是里面的网络反馈或送达确认，只有解码计时时为 `None`。
    fn send_report(
        &mut self,
        net: &mut impl Network<Packet>,
        now: Time,
        (flags, body): (u8, Vec<u8>),
        report: Option<&Report>,
    ) -> Result<(), Error> {
        let _feedback = diag::enter(
            "receiver.feedback_send",
            TraceKey::Feedback(self.fb_seq),
            || {
                let reason = report.map(|r| r.reason);
                format!("reason={reason:?} bytes={}", body.len())
            },
        );
        if let (Some(trace), Some(report)) = (
            self.frame_path.as_mut().and_then(|p| p.departures.as_mut()),
            report,
        ) {
            trace.receipts.generated(
                now,
                self.fb_seq,
                &report.body,
                self.s.probe_ids,
                report.reason,
            );
        }
        let header = Header {
            channel: Channel::Control,
            flags,
            conn_id: 0,
            seq: self.fb_seq,
            send_time: now,
        };
        self.fb_seq = self.fb_seq.wrapping_add(1);
        let datagram = encode_datagram(&header, &body)?;
        self.flow
            .feedback(u64::try_from(datagram.len()).unwrap_or(u64::MAX));
        let before = net.stats();
        net.send(
            self.viewer,
            self.host,
            datagram.len(),
            Packet {
                pair: self.index,
                bytes: datagram,
            },
        );
        diag::event("link.reverse", TraceKey::None, || {
            format!(
                "lost_delta={} queue_drop_delta={}",
                net.stats().lost - before.lost,
                net.stats().queue_dropped - before.queue_dropped
            )
        });
        Ok(())
    }

    /// 收到一个包（已经解出数据报头）。
    fn deliver<N: Wire>(
        &mut self,
        net: &mut Shared<N>,
        to: usize,
        size: usize,
        header: &Header,
        body: &[u8],
    ) -> Result<(), Error> {
        if !self.active() {
            return Ok(());
        }
        let now = self.now;
        if to == self.host {
            let _feedback = diag::enter(
                "sender.feedback_receive",
                TraceKey::Feedback(header.seq),
                || {
                    format!(
                        "sent_us={} bytes={} flags={} queued_bytes={} flight_bytes={} target_bps={}",
                        header.send_time.micros(),size,header.flags,self.pacer.queued_bytes(),self.tx.in_flight(),self.tx.rate_bps(),
                    )
                },
            );

            if self.s.withhold_confirmations
                && self
                    .frame_path
                    .as_mut()
                    .and_then(|p| p.departures.as_mut())
                    .is_some_and(|trace| trace.receipts.withhold_confirmation(header.seq, now))
            {
                return Ok(());
            }
            // 产品的控制通道：先处理外层里的网络反馈，再处理解码计时
            let envelope = if header.flags == stage_feedback::CONTROL_FLAG {
                match stage_feedback::Envelope::decode(body) {
                    Ok(envelope) => Some(envelope),
                    Err(_) => return Ok(()),
                }
            } else {
                None
            };
            let body = match &envelope {
                None => body,
                Some(envelope) => match envelope.feedback.as_deref() {
                    Some(network) => network,
                    None => {
                        self.tx.on_stage_record(now, envelope, &mut self.peer_stage);
                        return Ok(());
                    }
                },
            };
            // 反馈；顺便按请求重传丢了的分片。
            let controlling = self.profile.start();
            let confirmation = header.flags == peerdesk_core::media::reports::DELIVERY_ONLY;
            let before = self
                .frame_path
                .as_ref()
                .and_then(|path| path.departures.as_ref())
                .map(|_| {
                    (
                        frame_path::debug::Control::read(&self.tx),
                        self.tx.oldest_unacked(),
                    )
                });
            let mut decisions = Vec::new();
            let mut settled = |event| {
                if let Some(path) = &mut self.frame_path {
                    path.settled(now, event);
                }
            };
            let response = if confirmation {
                let receipt = self
                    .tx
                    .on_delivery_confirmation_with(now, body, &mut settled);
                #[cfg(feature = "h264-head-gap")]
                if receipt.is_ok() {
                    self.head_gap.reset();
                }
                receipt.map(|_| FeedbackEffect::DeliveryOnly)
            } else {
                #[cfg(feature = "h264-head-gap")]
                let history = self.s.temporal.then_some((&mut self.head_gap, header.seq));
                #[cfg(not(feature = "h264-head-gap"))]
                let history = None;
                self.tx
                    .on_numbered_feedback_with(
                        now,
                        body,
                        history,
                        |decision| {
                            if before.is_some() {
                                decisions.push(decision);
                            }
                        },
                        settled,
                    )
                    .map(FeedbackEffect::Network)
            };
            if let (Some(path), Ok(_)) = (&mut self.frame_path, &response) {
                for frame in self.tx.pending_frames() {
                    path.feedback(frame);
                }
            }
            if let (Some(trace), Some((control, oldest))) = (
                self.frame_path.as_mut().and_then(|p| p.departures.as_mut()),
                before,
            ) {
                for decision in decisions {
                    diag::event("repair.decision", TraceKey::Frame(decision.frame), || {
                        format!("{decision:?}")
                    });

                    trace.debug.retry(now, header.seq, decision);
                }
                let network = response.as_ref().ok().and_then(FeedbackEffect::network);
                let sample = network
                    .and_then(|_| self.tx.last_observation())
                    .map(|o| o.feedback);
                trace
                    .receipts
                    .processed(now, header.seq, oldest, network.unwrap_or_default());
                trace
                    .debug
                    .feedback(now, header.seq, control, &self.tx, sample);
            }
            let Ok(effect) = response else {
                diag::event("feedback.reject", TraceKey::None, String::new);

                self.profile.stop(Part::Control, controlling);
                return Ok(());
            };
            if let Some(envelope) = &envelope {
                self.tx.on_stage_record(now, envelope, &mut self.peer_stage);
            }
            self.counter.after(self.tx.rate_bps(), self.tx.fps());
            effect.apply(&mut self.tx, &mut self.pacer);
            diag::event("arbiter.applied", TraceKey::None, || {
                format!(
                    "queued_bytes={} flight_bytes={} target_bps={} oldest={:?} key_pending={}",
                    self.pacer.queued_bytes(),
                    self.tx.in_flight(),
                    self.tx.rate_bps(),
                    self.tx.oldest_unacked(),
                    self.tx.key_pending()
                )
            });

            self.profile.stop(Part::Control, controlling);
            self.send(net)?;
            if self.trace_events {
                let events = self.tx.take_timed_events();
                if let Some(j) = self.journal.as_mut() {
                    j.decisions(&events);
                }
                for (_, e) in events {
                    self.trace
                        .push(format!("[{:>6} ms] {e}", now.micros() / 1000));
                }
            }
            self.drain_journal(false);
            if confirmation {
                return Ok(());
            }
            if let Some(obs) = self.tx.last_observation() {
                if let Some(j) = self.journal.as_mut() {
                    j.feedback(now, &self.tx, &obs);
                }
                self.features.push(FeatureRow {
                    t_ms: now.micros() / 1000,
                    rate_bps: self.tx.rate_bps(),
                    queue_us: obs.feedback.queue_delay_us,
                    trend: obs.ext.trend_tenth_ms,
                    train: obs.ext.train_bytes_per_s,
                    loss: obs.feedback.loss_permille,
                    recv: obs.feedback.recv_bytes_per_s,
                    in_flight: obs.in_flight,
                    true_rate_bps: net.inner.true_rate_bps(),
                    true_queue_packets: net.in_flight(),
                    true_queue_us: net.backlog_us(self.host, self.viewer),
                    state: self.tx.rate_state(),
                });
            }
            return Ok(());
        }
        if let Some(trace) = self.frame_path.as_mut().and_then(|p| p.departures.as_mut()) {
            trace.arrived(header.seq, now);
        }
        let _receive = diag::enter(
            "receiver.media_receive",
            TraceKey::Media(header.seq, None),
            || {
                format!(
                    "sent_us={} bytes={size} flags={}",
                    header.send_time.micros(),
                    header.flags
                )
            },
        );
        self.feedback_schedule.received();
        let size = u64::try_from(size).unwrap_or(u64::MAX);
        self.received_bytes = self.received_bytes.saturating_add(size);
        self.first_received.get_or_insert(now);
        // 单程延迟：两端用的都是这一对的本地时钟
        self.flow.received(now, size, now.since(header.send_time));
        let receiving = self.profile.start();
        let before = self.rx.stats();
        let snapshot = self
            .frame_path
            .as_ref()
            .and_then(|p| p.departures.as_ref())
            .map(|_| frame_path::debug::Receive::read(&self.rx));
        let got = if let Some(decoding) = self.decoding.as_mut() {
            // 保持产品语义：现在完成组帧并记录 ACK，CPU 队列稍后才完成。
            if let Ok(jobs) =
                self.rx
                    .on_datagram_deferred(now, header.send_time, header.seq, header.flags, body)
            {
                if let Some(stages) = &mut self.stages {
                    for job in &jobs {
                        stages.arrived(job.frame_id, header.seq, header.send_time, now);
                    }
                }
                decoding.enqueue(now, jobs);
            }
            None
        } else {
            self.stage.receive(&mut self.rx, now, header, body)
        };
        // 这个包让几帧收齐了：每帧到齐要多久（收齐的帧数和用时之和的增量；一次收齐几帧时取平均）
        let after = self.rx.stats();
        diag::event("receiver.reassembly", TraceKey::None, || {
            format!(
                "assembled_delta={} decoded_delta={} skipped_delta={} bad_delta={} reassembly={:?}",
                after.assembled.saturating_sub(before.assembled),
                after.decoded.saturating_sub(before.decoded),
                after.skipped.saturating_sub(before.skipped),
                after.bad.saturating_sub(before.bad),
                self.rx.reassembly()
            )
        });

        if let (Some(before), Some(log)) = (
            snapshot,
            self.frame_path.as_mut().and_then(|p| p.departures.as_mut()),
        ) {
            log.debug.receive(now, header.seq, before, &self.rx);
        }
        let frames = after.assembled.saturating_sub(before.assembled);
        if frames > 0 {
            let us = after.assembly_us_sum.saturating_sub(before.assembly_us_sum);
            for _ in 0..frames {
                self.flow.assembled(us / u64::from(frames));
            }
        }
        self.profile.stop(
            if got.is_some() {
                Part::Decode
            } else {
                Part::Reassemble
            },
            receiving,
        );
        self.start_decode();
        let Some(frame_id) = got else {
            // 首帧之后的包可能刚好凑够样本，结论是不用等
            return self.release_start();
        };
        if let Some(stages) = &mut self.stages {
            stages.arrived(frame_id, header.seq, header.send_time, now);
        }
        let trigger = self
            .frame_path
            .as_ref()
            .filter(|_| frame_id != 0)
            .and_then(|_| {
                peerdesk_core::proto::VideoHeader::decode(&mut peerdesk_core::wire::Reader::new(
                    body,
                ))
                .ok()
                .map(|v| v.frame_id)
            });
        self.note_display(frame_id, trigger)
    }

    // 试验假设有独立的 RGB 工作线程。按本场声明的编码中位耗时计费，
    // 不抽取下一帧的编码样本，也不消费普通开编的 pending 或帧号。
    #[cfg(all(feature = "h264-plan-repair", feature = "h264-scroll-strip"))]
    fn prepare_scroll(&mut self, now: Time) -> Result<(), Error> {
        let Encoding::Delayed { captures, .. } = &mut self.encoding else {
            return Ok(());
        };
        let input = self.stage.capture_input()?;
        let CapturedInput::Pixels(rgb) = &input else {
            return Ok(());
        };
        let Some(data) = self.delta.scroll(rgb, 1100) else {
            return Ok(());
        };
        if self.s.encode_time == encode_time::EncodeTime::Zero {
            return Ok(());
        }
        let delay = self.s.encode_time.median_us();
        if self.tx.prepare_scroll(now, now.plus(delay), &data) {
            captures.insert(SCROLL_ID, now);
            self.stage.remember_input(SCROLL_ID, input)?;
        }
        Ok(())
    }

    fn start_decode(&mut self) {
        if self.decoding.is_none() {
            return;
        }
        let profiling = self.profile.start();
        if let Some(record) = self.decoding.as_mut().and_then(|d| d.start(self.now)) {
            self.decode_summary.records.push(record);
        }
        // 仅记录墙钟诊断数据，不额外计入逻辑 CPU 负载。
        self.profile.stop(Part::Decode, profiling);
    }

    fn release_decoded(&mut self) -> Result<(), Error> {
        let completion = self.decoding.as_mut().and_then(|d| d.complete(self.now));
        if let Some((frame_id, result, record)) = completion {
            if let Some(outbox) = &mut self.stage_outbox {
                outbox.offer(record, self.now);
            }
            if let Some(log) = self.frame_path.as_mut().and_then(|p| p.departures.as_mut()) {
                log.debug.completed(
                    self.now,
                    frame_id,
                    result.as_ref().map(Option::is_some).map_err(|_| ()),
                );
            }
            if let Some(record) = self
                .decode_summary
                .records
                .iter_mut()
                .find(|r| r.frame_id == frame_id)
            {
                record.completed = true;
            }
            match result {
                Ok(Some(picture)) => {
                    self.rx.decode_succeeded();
                    self.stage.present_decoded(frame_id, picture)?;
                    self.note_display(frame_id, None)?;
                    if let Some(record) = self
                        .decode_summary
                        .records
                        .iter_mut()
                        .find(|r| r.frame_id == frame_id)
                    {
                        record.shown = true;
                    }
                }
                Ok(None) => {}
                Err(_) => self.rx.decode_failed(),
            }
            // 当前任务的逻辑服务时间结束后，才开始下一个真实解码任务。
            self.start_decode();
        }
        Ok(())
    }

    /// 清晰起步留着没显示的首帧该显示了。
    fn release_start(&mut self) -> Result<(), Error> {
        let released = self.rx.release_start(self.now);
        self.trace_start();
        released.map_or(Ok(()), |frame| self.display(frame, None))
    }

    fn trace_start(&mut self) {
        let notes = self.rx.take_start_notes();
        if self.trace_events {
            let at = self.now.micros() / 1000;
            self.trace.extend(
                notes
                    .into_iter()
                    .map(|n| format!("[{at:>6} ms] 接收端 {n}")),
            );
        }
    }

    fn note_display(&mut self, frame_id: u32, trigger: Option<u32>) -> Result<(), Error> {
        let shown = self.rx.start_display(self.now, frame_id);
        self.trace_start();
        match shown {
            StartDisplay::Show => self.display(frame_id, trigger),
            StartDisplay::Hold => Ok(()),
        }
    }

    fn display(&mut self, frame_id: u32, trigger: Option<u32>) -> Result<(), Error> {
        let now = self.now;
        let at = match &self.encoding {
            Encoding::Inline => self
                .captured
                .get(usize::try_from(frame_id).unwrap_or(usize::MAX))
                .copied()
                .unwrap_or(now),
            Encoding::Delayed { captures, .. } => captures
                .get(&frame_id)
                .copied()
                .ok_or(Error::Inconsistent("显示的非零耗时帧没有采集时刻"))?,
        };
        let Some(acc) = self.acc.as_mut() else {
            return Ok(());
        };
        acc.latencies.push(now.since(at));
        diag::event("display", TraceKey::Frame(frame_id), || {
            format!(
                "captured_us={} latency_us={} trigger_frame={trigger:?}",
                at.micros(),
                now.since(at)
            )
        });

        acc.shown += 1;
        // 等待到“包含这次变化的画面”显示出来才算结束：采集时间早于变化的帧（例如变化之前编的补清晰帧
        // 还在路上）显示出来时，用户看到的还是旧画面。以前任何一帧显示就算结束，切换窗口时一个 100 KB 的帧
        // 要传 700 ms，前面一个补清晰帧先到，就只记了 169 ms（2026-11 微软轨迹 ms-09401 实测）。
        let done = self.waiting_since.filter(|since| at >= *since);
        if done.is_some() {
            self.waiting_since = None;
        }
        if let Some(since) = done {
            let wait = now.since(since);
            // 第一幅画面单独记（会话开始时的等待），不算卡顿。
            if self.first_picture.is_none() {
                self.first_picture = Some(wait);
            } else {
                acc.max_wait = acc.max_wait.max(wait);
                self.waits_us.push(wait);
                self.waits_end_us.push(now.micros());
                if let Some(stages) = &mut self.stages {
                    let mut records = self.decode_summary.records.iter().rev();
                    let decoding = records.find(|r| r.frame_id == frame_id).map(|r| r.started);
                    stages.shown(frame_id, (since, self.capture_wait), decoding, now);
                }
                if wait > FREEZE_US {
                    acc.freezes += 1;
                    if self.trace_events {
                        self.trace.push(format!(
                            "[{:>6} ms] 冻结：画面在 {} ms 变了，等了 {} ms 才显示出来",
                            now.micros() / 1000,
                            since.micros() / 1000,
                            wait / 1000
                        ));
                    }
                }
            }
        }
        if let Some(stages) = &mut self.stages {
            stages.forget_before(frame_id);
        }
        let gauging = self.profile.start();
        if acc.sharp_at.is_none() && self.stage.sharp() {
            acc.sharp_at = Some(now);
        }
        // 时间积分跟随每次实际显示；百分位独立抽样，不能把未抽中的画面继续当作旧图。
        acc.close_interval(self.displayed_psnr, self.shown_since, now);
        let p = self.stage.shown_psnr(frame_id);
        if let Some(trace) = &mut self.quality {
            trace.shown(now, frame_id, at, p);
        }
        if let Some(path) = &mut self.frame_path {
            path.shown(now, frame_id, p, trigger);
            if let Some(log) = &mut path.departures {
                log.debug.display(now, frame_id, trigger);
            }
        }
        self.first_shown_psnr.get_or_insert(p);
        if p.is_finite() {
            self.displayed_psnr = Some(p);
            if (acc.shown - 1) % SHOWN_SAMPLE_EVERY == 0 {
                acc.shown_psnr.push(p);
                self.shown_last = Some(p);
            }
        }
        self.shown_since = now;
        self.profile.stop(Part::Gauge, gauging);
        Ok(())
    }

    /// 帧边界到了：还没开始的一对开始；在一帧里的做帧末（和阶段结束），再开始下一帧。
    fn on_boundary<N: Wire>(
        &mut self,
        net: &mut Shared<N>,
        steps: &mut Steps<N::Step>,
    ) -> Result<(), Error> {
        if self.release_encoded()? {
            self.send(net)?;
        }
        self.release_decoded()?;
        match self.clock {
            Clock::Before(_) => {
                self.clock = Clock::InFrame(Time::ZERO);
                self.now = Time::ZERO;
                self.begin_phase();
            }
            Clock::InFrame(_) => {
                self.end_frame(net);
                if self.frames_left == 0 {
                    self.end_phase();
                    self.phase += 1;
                    self.begin_phase();
                }
            }
            Clock::Done => return Ok(()),
        }
        if self.clock == Clock::Done {
            self.finish(net);
            return Ok(());
        }
        self.begin_frame(net, steps)
    }

    /// 帧末：每段排队采样、记录仪的秒记录（时钟已经推进到帧末）。
    fn end_frame<N: Wire>(&mut self, net: &Shared<N>) {
        self.flow.sample(
            self.now,
            net.inner.true_rate_bps(),
            net.backlog_us(self.host, self.viewer),
        );
        let queues = net.inner.segment_queues_us();
        self.seg_queue.resize(queues.len(), (0, 0));
        for ((sum, max), q) in self.seg_queue.iter_mut().zip(queues) {
            *sum = sum.saturating_add(u128::from(q) * u128::from(self.interval));
            *max = (*max).max(q);
        }
        if let Some(j) = self.journal.as_mut() {
            j.second(self.now, self.tx.stats());
        }
    }

    /// 阶段结束：这一阶段的结果。
    /// 记录里写测量和决定（只在记录时有用，只读发送端、不改它的行为）。`last` 为真是会话收尾，决定一律取走；
    /// 否则开了跟踪（`trace_events`）时决定留给跟踪取，免得抢走它的内容。
    fn drain_journal(&mut self, last: bool) {
        let departures = self.frame_path.as_mut().and_then(|p| p.departures.as_mut());
        if self.journal.is_none() && departures.is_none() {
            return;
        }
        // 测量日志只能从控制器取一次。同时记录时，二进制记录和 CSV 共用这一批。
        let measured = self.tx.take_measures();
        if let Some(log) = departures {
            log.measures.extend_from_slice(&measured);
        }
        let Some(j) = self.journal.as_mut() else {
            return;
        };
        j.measures(&measured);
        if last || !self.trace_events {
            j.decisions(&self.tx.take_timed_events());
        }
    }

    fn end_phase(&mut self) {
        let Some(phase) = self.s.phases.get(self.phase).copied() else {
            return;
        };
        let Some(mut acc) = self.acc.take() else {
            return;
        };
        let now = self.now;
        // 阶段结束时还在等（第一幅画面已经出来之后）：等到现在的时间也算进去。
        if let Some(since) = self.waiting_since.filter(|_| self.first_picture.is_some()) {
            let wait = now.since(since);
            acc.max_wait = acc.max_wait.max(wait);
            if wait > FREEZE_US && acc.max_wait == wait {
                acc.freezes += 1;
            }
        }
        // 最后一幅画面显示到阶段末的时间；下一阶段从这里接着算
        acc.close_interval(self.displayed_psnr, self.shown_since, now);
        self.shown_since = now;
        // 没有新的百分位样本时，保留沿用上一阶段最后一个样本的历史定义。
        // 时间积分独立接着实际显示画质，不能拿抽样分布的回填来更新它。
        if acc.shown_psnr.is_empty() {
            acc.shown_psnr.extend(self.shown_last);
        }
        let gauging = self.profile.start();
        let (end_psnr, snapshot) = self.stage.snapshot();
        if let (Some(log), Some(trace)) = (
            self.frame_path.as_mut().and_then(|p| p.departures.as_mut()),
            self.quality.as_ref(),
        ) {
            log.freshness.record(trace, now, end_psnr, |id| {
                self.stage
                    .displayed_source(id)
                    .map(|source| luma_psnr(source, &snapshot.0))
            });
        }
        self.profile.stop(Part::Gauge, gauging);
        let duration = now.since(acc.start).max(1);
        let mut sorted = acc.latencies.clone();
        sorted.sort_unstable();
        self.overall_wait = self.overall_wait.max(acc.max_wait);
        self.overall_freezes += acc.freezes;
        self.results.push(PhaseResult {
            action: phase.action,
            bytes: acc.bytes,
            kbps: acc.bytes.saturating_mul(8_000) / duration,
            frames_shown: acc.shown,
            latency_ms: (ms(percentile(&sorted, 50)), ms(percentile(&sorted, 95))),
            max_wait_ms: ms(acc.max_wait),
            freezes: acc.freezes,
            end_psnr,
            sharp_ms: acc
                .sharp_at
                .filter(|_| phase.action == Action::Idle)
                .map(|t| ms(t.since(acc.start))),
            shown_psnr_p10: acc.psnr_percentile(10),
            shown_psnr_p50: acc.psnr_percentile(50),
            blurry_ms: if self.displayed_psnr.is_none() {
                f64::NAN
            } else {
                ms(acc.blurry_us)
            },
            snapshot,
        });
    }

    /// 全部阶段做完：结果。
    fn finish<N: Wire>(&mut self, net: &Shared<N>) {
        let s = self.s;
        let now = self.now;
        let (tx_stats, rx_stats) = (self.tx.stats(), self.rx.stats());
        let results = std::mem::take(&mut self.results);
        let sent_bytes = results.iter().map(|p| p.bytes).sum();
        self.drain_journal(true);
        let recorded = self.journal.take().map(|j| j.finish(now, tx_stats));
        if let Some(decoding) = &self.decoding {
            self.decode_summary.unfinished = decoding.unfinished();
        }
        let (stages, sends) = self
            .stages
            .as_mut()
            .map(stages::Tracker::finish)
            .unwrap_or_default();
        let outcome = Outcome {
            decode: std::mem::take(&mut self.decode_summary),
            name: s.name.clone(),
            codec: s.codec,
            phases: results,
            frames: tx_stats.frames,
            keyframes: tx_stats.keyframes,
            forecast_tail_counts: (tx_stats.forecast_eligible, tx_stats.forecast_tails),
            recoveries: tx_stats.lost,
            skipped: rx_stats.skipped,
            bad: rx_stats.bad,
            net: net.stats(),
            max_wait_ms: ms(self.overall_wait),
            first_picture_ms: self.first_picture.map(ms),
            first_shown_psnr: self.first_shown_psnr,
            start_held: self.rx.start_held(),
            freezes: self.overall_freezes,
            retransmitted: tx_stats.retransmitted,
            states: self.states,
            probes: tx_stats.probes,
            sent_bytes,
            estimator: self.tx.estimator(),
            features: std::mem::take(&mut self.features),
            tally: std::mem::take(&mut self.counter).finish(now),
            path: net.path_stats(),
            route_changes: std::mem::take(&mut self.route_changes),
            cross: net.inner.cross(),
            segments: net
                .inner
                .segment_stats()
                .into_iter()
                .zip(&self.seg_queue)
                .map(|(stats, (sum, max))| SegmentTruth {
                    stats,
                    // 和 ms() 同一个口径：微秒 → 毫秒
                    mean_queue_ms: *sum as f64 / now.micros().max(1) as f64 / 1000.0,
                    max_queue_ms: ms(*max),
                })
                .collect(),
            trace: std::mem::take(&mut self.trace),
            frame_path: self.frame_path.take(),
            quality: self.quality.take().map(|trace| trace.finish(now)),
            received_bytes: self.received_bytes,
            first_received_us: self.first_received.map(Time::micros),
            flow: std::mem::take(&mut self.flow),
            waits_us: std::mem::take(&mut self.waits_us),
            waits_end_us: std::mem::take(&mut self.waits_end_us),
            stages,
            sends,
            encode_output: self.encoding.hw_mut().map(async_output::HwOutput::take_log),
        };
        if self.profile.on {
            use std::io::Write as _;
            // 测量输出走标准错误，一次写一整行（并行的测试不互相打断）
            let line = self.profile.line(&s.name, self.wall.elapsed(), now);
            let _ = writeln!(std::io::stderr().lock(), "{line}");
        }
        self.outcome = Some(Finished {
            captures: std::mem::take(&mut self.opportunities),
            assembled: rx_stats.assembled,
            decoded: rx_stats.decoded,
            outcome,
            recorded,
            wall: self.wall.elapsed(),
            end: now,
        });
    }
}

/// 网络按时间表换参数。
pub(crate) struct Steps<S> {
    list: Vec<(u64, S)>,
    next: usize,
}

impl<S> Steps<S> {
    fn new(mut list: Vec<(u64, S)>) -> Self {
        list.sort_by_key(|(t, _)| *t);
        Self { list, next: 0 }
    }

    /// 把时刻不晚于 `now` 的都换上。
    fn apply_due<N: Wire<Step = S>>(&mut self, net: &mut N, now: Time) {
        while self
            .list
            .get(self.next)
            .is_some_and(|(t, _)| Time(*t) <= now)
        {
            if let Some((_, step)) = self.list.get(self.next) {
                net.apply(step);
            }
            self.next += 1;
        }
    }
}

/// 一对往共享网络里发包：数据报包上对号，从这一对的被控端发往控制端。
pub(crate) struct Tagged<'n, N> {
    #[cfg(feature = "h264-probe-text")]
    patch: &'n mut probe_text::Sender,
    net: &'n mut N,
    path: Option<&'n mut frame_path::FramePath>,
    stages: Option<&'n mut stages::Tracker>,
    /// 这一批的节奏速率。
    pace_bps: u64,
    pair: usize,
    host: usize,
    viewer: usize,
    /// 这一次发了几个包。
    packets: u64,
}

impl<N: Network<Packet>> Tagged<'_, N> {
    pub(crate) fn begin_dispatch(
        &mut self,
        now: Time,
        bps: u64,
        credit: peerdesk_core::pacer::Credit,
    ) {
        self.pace_bps = bps;
        if let Some(log) = self.path.as_mut().and_then(|p| p.departures.as_mut()) {
            log.begin(now, bps, credit);
        }
    }

    pub(crate) fn send(
        &mut self,
        seq: u32,
        bytes: Vec<u8>,
        now: Time,
        packet: &peerdesk_core::media::Outgoing,
        _tx: &MediaSender,
    ) {
        #[cfg(feature = "h264-probe-text")]
        let bytes = {
            let mut bytes = bytes;
            if packet.flags & peerdesk_core::pacer::FLAG_PADDING != 0 {
                if let Some(body) = bytes
                    .len()
                    .checked_sub(packet.body.len())
                    .and_then(|head| bytes.get_mut(head..))
                {
                    self.patch.fill_planned(body, now, _tx);
                }
            }
            bytes
        };
        let size_bytes = bytes.len();
        let before = (self.path.is_some() || self.stages.is_some()).then(|| self.net.stats());
        self.packets += 1;
        self.net.send(
            self.host,
            self.viewer,
            size_bytes,
            Packet {
                pair: self.pair,
                bytes,
            },
        );
        if let (Some(stages), Some(stats)) = (&mut self.stages, before) {
            let after = self.net.stats();
            stages.sent(
                now,
                &stages::Sent {
                    seq,
                    packet,
                    wire_bytes: size_bytes,
                    pace_bps: self.pace_bps,
                    dropped: after.lost != stats.lost || after.queue_dropped != stats.queue_dropped,
                },
            );
        }
        if let (Some(path), Some(stats)) = (&mut self.path, before) {
            let after = self.net.stats();
            let wire_bytes = u64::try_from(size_bytes).unwrap_or(u64::MAX);
            if let Some(log) = &mut path.departures {
                log.packet(seq, wire_bytes, packet);
            }
            diag::event(
                "link.forward",
                TraceKey::Media(seq, packet.fragment.map(|v| v.0)),
                || {
                    format!("wire_bytes={wire_bytes} kind={:?} fragment={:?} lost_delta={} queue_drop_delta={}",packet.kind,packet.fragment.map(|v|v.1),after.lost-stats.lost,after.queue_dropped-stats.queue_dropped)
                },
            );
            path.sent(
                now,
                packet,
                wire_bytes,
                after.queue_dropped > stats.queue_dropped,
                after.lost > stats.lost,
            );
        }
    }
}

/// 跑完全部对。
fn drive<N: Wire>(
    mut net: Shared<N>,
    steps: Vec<(u64, N::Step)>,
    specs: &[Spec<'_>],
    record: bool,
) -> Result<Vec<Finished>, Error> {
    let mut steps = Steps::new(steps);
    let mut pairs = specs
        .iter()
        .enumerate()
        .map(|(i, spec)| Pair::new(spec, i, record))
        .collect::<Result<Vec<_>, _>>()?;
    let mut now = Time::ZERO;
    loop {
        let boundary = pairs.iter().filter_map(Pair::boundary).min();
        let other = [net.peek_time(), net.next_event_time()]
            .into_iter()
            .chain(pairs.iter().map(Pair::next_timer))
            .flatten()
            .min();
        let when = match (boundary, other) {
            (Some(b), Some(o)) => b.min(o),
            (Some(t), None) => t,
            // 全部对都做完了；网络里剩下的包没人收了
            (None, _) => break,
        };
        for p in &mut pairs {
            p.account(&net, when);
        }
        diag::advance(when);
        net.advance_to(when);
        now = now.max(when);
        for p in &mut pairs {
            p.arrive_at(now);
        }
        if boundary == Some(when) {
            // 帧边界先做（按对的顺序）；同一时刻的定时器和送达留给下一轮
            for p in &mut pairs {
                if p.boundary() == Some(when) {
                    p.on_boundary(&mut net, &mut steps)?;
                }
            }
            continue;
        }
        while let Some(event) = net.pop_event() {
            for p in &mut pairs {
                p.route_event(p.local(event.at()));
            }
        }
        for p in &mut pairs {
            p.wake(&mut net)?;
        }
        while net.peek_time().is_some_and(|t| t <= now) {
            let Some(d) = net.pop() else {
                break;
            };
            debug_assert!(d.at <= now, "送达 {:?} 晚于现在 {now:?}", d.at);
            let size = d.payload.bytes.len();
            let Ok((header, body)) = decode_datagram(&d.payload.bytes) else {
                continue;
            };
            if let Some(p) = pairs.get_mut(d.payload.pair) {
                p.deliver(&mut net, d.to, size, &header, body)?;
            }
        }
        for p in &mut pairs {
            #[cfg(feature = "h264-plan-clock")]
            p.retry_pending(&mut net)?;
            p.serve_output(&mut net)?;
        }
    }
    Ok(pairs
        .into_iter()
        .filter_map(|mut p| p.outcome.take())
        .collect())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use peerdesk_core::path::{BottleneckConfig, Capacity, Delay, QueueLimit};

    fn link(rate_bps: u64, delay_us: u64) -> DirConfig {
        DirConfig {
            bottleneck: BottleneckConfig {
                capacity: Capacity::Constant { rate_bps },
                limit: QueueLimit::delay(200_000),
                ..BottleneckConfig::default()
            },
            delay: Delay::Fixed(delay_us),
            ..DirConfig::default()
        }
    }

    /// 编码完成之前，发送端还没有一帧可等待 ACK；模拟会话应和产品 detached 路径一致。
    #[test]
    fn modeled_encoding_does_not_publish_sender_state_before_ready() {
        let mut s = Scenario::fixed(
            "completion-state",
            vec![Phase {
                action: Action::Idle,
                frames: 30,
            }],
        );
        s.width = 1440;
        s.height = 900;
        s.encode_time = encode_time::EncodeTime::Openh264Office { median_us: 150_000 };
        let ready = encode_time::Sampler::new(s.encode_time, s.seed, 0)
            .unwrap()
            .next_us();
        let spec = Spec {
            motion: None,
            s: &s,
            start: Time::ZERO,
            reverse: false,
            extra: 0,
        };
        let mut p = Pair::new(&spec, 0, false).unwrap();
        let mut net = Shared::new(Net::new(s.seed), vec![0]);
        let mut steps = Steps::new(vec![(
            0,
            Link {
                rate_bps: Some(20_000_000),
                delay_us: 90_000,
                jitter_us: 3_000,
                ..Link::lan()
            },
        )]);
        p.on_boundary(&mut net, &mut steps).unwrap();
        for at in [0, ready - 1] {
            p.arrive_at(Time(at));
            p.wake(&mut net).unwrap();
            assert_eq!(
                p.tx.stats().frames,
                0,
                "{at}us：任务尚未完成，不能登记已完成帧"
            );
            assert_eq!(
                p.tx.stats().keyframes,
                0,
                "{at}us：不能提前开始首关键帧 ACK 计时"
            );
            assert!(
                !p.tx.key_pending(),
                "{at}us：在编码中，不是在等待关键帧 ACK"
            );
            assert_eq!(
                p.tx.in_flight(),
                0,
                "{at}us：未完成的任务不能占网络在途字节"
            );
            assert_eq!(net.stats().sent, 0);
        }
        p.arrive_at(Time(ready));
        p.wake(&mut net).unwrap();
        assert_eq!(p.tx.stats().frames, 1);
        assert_eq!(p.tx.stats().keyframes, 1);
        assert!(p.tx.key_pending() && p.tx.in_flight() > 0 && net.stats().sent > 0);
    }

    fn completion_scenario(name: &str, phases: Vec<Phase>, median_us: u32) -> Scenario {
        let mut s = Scenario::fixed(name, phases);
        s.width = 320;
        s.height = 240;
        s.encode_time = encode_time::EncodeTime::Openh264Office { median_us };
        // 这些用例只看第一帧的采集与完成，首帧要一到就显示
        s.sharp_start = false;
        s.network = NetworkPlan::Layout1(vec![(
            0,
            Link {
                rate_bps: Some(20_000_000),
                ..Link::lan()
            },
        )]);
        s
    }

    #[cfg(feature = "h264-plan-clock")]
    fn clock_scenario() -> Scenario {
        let mut s = completion_scenario(
            "between-source-ticks",
            vec![Phase {
                action: Action::Idle,
                frames: 3,
            }],
            10_000,
        );
        s.temporal = true;
        s.start_probe = false;
        s.trace = true;
        s
    }

    #[cfg(feature = "h264-plan-clock")]
    fn blocked_capture(s: &Scenario) -> (Pair<'_>, Shared<Net<Packet>>) {
        use peerdesk_core::cc::probe::ProbeCluster;
        use peerdesk_core::media::planner::Policy;

        let mut p = Pair::new(
            &Spec {
                s,
                motion: None,
                start: Time(1_000_000),
                reverse: false,
                extra: 0,
            },
            0,
            false,
        )
        .unwrap();
        p.tx.set_planner_policy(Policy {
            clock: true,
            ..Policy::default()
        });
        p.pacer.push_probe(ProbeCluster {
            id: 1,
            packets: 20,
            target_bps: 200_000,
        });
        let mut net = Shared::new(Net::new(s.seed), vec![0]);
        let mut steps = Steps::new(vec![(0, Link::lan())]);
        p.on_boundary(&mut net, &mut steps).unwrap();
        assert!(p.pending && !p.encoding.busy());
        assert_eq!(p.frames_left, 2);
        assert_eq!(p.clock, Clock::InFrame(Time(33_333)));
        (p, net)
    }

    #[cfg(feature = "h264-plan-clock")]
    #[test]
    fn scheduled_recheck_uses_current_source_and_charges_modeled_encoding() {
        let s = clock_scenario();
        let (mut p, mut net) = blocked_capture(&s);
        p.pacer = peerdesk_core::pacer::Pacer::new(Time::ZERO);
        p.next_feedback = Time(30_000);
        p.next_tick = Time(30_000);
        for at in [Time::ZERO, Time(33_333), Time(40_000)] {
            p.arm_retry(Recheck::Cadence(at));
            assert_eq!(p.retry, Recheck::Normal);
        }
        p.arm_retry(Recheck::Decoder(Time(12_000)));
        assert_eq!(p.next_timer(), Some(Time(1_012_000)));
        p.arrive_at(Time(1_011_999));
        p.retry_pending(&mut net).unwrap();
        assert!(p.pending && !p.encoding.busy());
        p.arrive_at(Time(1_012_000));
        p.retry_pending(&mut net).unwrap();
        assert_eq!(p.retry, Recheck::Normal);
        assert!(!p.pending && p.encoding.busy());
        assert_eq!(p.frames_left, 2);
        assert_eq!(p.clock, Clock::InFrame(Time(33_333)));
        assert_eq!(p.waiting_since, Some(Time::ZERO));
        assert_eq!(
            p.encoding.ready(),
            Some(p.now.plus(first_completion_us(&s)))
        );
        assert_eq!(p.tx.stats().frames, 0);
        assert_eq!(net.stats().sent, 0);
        let ready = p.encoding.ready().unwrap();
        p.arrive_at(p.global(ready));
        assert!(p.release_encoded().unwrap());
        if let Encoding::Delayed { captures, .. } = &p.encoding {
            assert_eq!(captures.get(&1), Some(&Time(12_000)));
        }
        let events = p.quality.take().unwrap().finish(p.now);
        assert_eq!(events.len(), 2);
        assert_eq!(
            events[0],
            quality::Event::Source {
                source: 1,
                at_us: 0
            }
        );
    }

    #[cfg(feature = "h264-plan-clock")]
    #[test]
    fn scheduled_recheck_revalidates_transport_and_respects_disabled_policy() {
        let s = clock_scenario();
        let (mut p, mut net) = blocked_capture(&s);
        p.arm_retry(Recheck::Transport);
        p.retry_pending(&mut net).unwrap();
        assert!(p.pending && !p.encoding.busy());
        assert_eq!(p.retry, Recheck::Transport);
        p.arrive_at(Time(1_008_888));
        p.pacer = peerdesk_core::pacer::Pacer::new(p.now);
        p.retry_pending(&mut net).unwrap();
        assert!(p.encoding.busy());
        assert_eq!(p.retry, Recheck::Normal);
        let (mut legacy, _) = blocked_capture(&s);
        legacy.tx.set_planner_policy(Default::default());
        for request in [Recheck::Transport, Recheck::Cadence(Time(12_000))] {
            legacy.arm_retry(request);
            assert_eq!(legacy.retry, Recheck::Normal);
        }
    }

    fn first_completion_us(s: &Scenario) -> u64 {
        encode_time::Sampler::new(s.encode_time, s.seed, 0)
            .unwrap()
            .next_us()
    }

    /// 已有参考的真实 TileEncoder 对同一幅图正常返回 None；仍独占 worker 到模型完成。
    #[test]
    fn no_output_task_keeps_the_worker_until_ready_without_sending() {
        let mut s = completion_scenario(
            "no-output-completion",
            vec![
                Phase {
                    action: Action::Idle,
                    frames: 1,
                },
                Phase {
                    action: Action::Switching,
                    frames: 30,
                },
            ],
            150_000,
        );
        s.codec = CodecKind::Tile;
        let spec = Spec {
            motion: None,
            s: &s,
            start: Time::ZERO,
            reverse: false,
            extra: 0,
        };
        let mut p = Pair::new(&spec, 0, true).unwrap();
        let source = p.stage.snapshot().1 .0;
        let mut tile = TileEncoder::new();
        assert!(tile
            .encode(1, &source, true, usize::MAX / 2)
            .unwrap()
            .is_some());
        tile.on_feedback(1, 1);
        // 相同像素 + 已确认参考，使这次编码自然没有新包；不是用空实现顶替编码器。
        if let Encoding::Delayed { encoder, .. } = &mut p.encoding {
            *encoder = Box::new(tile);
        }
        let mut net = Shared::new(Net::new(s.seed), vec![0]);
        let mut steps = Steps::new(vec![(
            0,
            Link {
                rate_bps: Some(20_000_000),
                ..Link::lan()
            },
        )]);
        p.on_boundary(&mut net, &mut steps).unwrap();
        let ready = first_completion_us(&s);
        let boundary = 1_000_000 / u64::from(s.fps);
        // 正常阶段边界带来新源；不能把仍在进行的 None 任务替换成这个变化任务。
        net.advance_to(Time(boundary));
        p.arrive_at(Time(boundary));
        p.on_boundary(&mut net, &mut steps).unwrap();
        assert_ne!(p.stage.snapshot().1 .0, source, "切窗必须真实改变像素");
        for at in [boundary, ready - 1] {
            net.advance_to(Time(at));
            p.arrive_at(Time(at));
            p.wake(&mut net).unwrap();
            assert_eq!(p.tx.stats().frames, 0);
            assert_eq!(p.tx.in_flight(), 0);
            assert_eq!(net.stats().sent, 0);
        }
        net.advance_to(Time(ready));
        p.arrive_at(Time(ready));
        p.wake(&mut net).unwrap();
        assert_eq!(p.tx.stats().frames, 0);
        assert_eq!(p.tx.stats().keyframes, 0);
        assert_eq!(p.tx.in_flight(), 0);
        assert_eq!(net.stats().sent, 0, "None 完成也不能发送或启动 ACK 等待");
        assert!(!p.tx.key_pending());
        assert!(p.pending, "编码中的新变化要留给下一次任务");
        let stats = p.tx.stats();
        let bytes = p.journal.take().unwrap().finish(Time(ready), stats);
        let r = record::Recording::parse(&bytes).unwrap();
        let completed: Vec<_> = r.frames().collect();
        assert_eq!(
            completed.len(),
            1,
            "不能在 None 完成前另起任务，也不能遗漏 None 任务"
        );
        assert_eq!(completed[0].0, ready);
        assert_eq!(completed[0].1.captured_ago_us, Some(ready));
        assert_eq!(completed[0].1.outcome, record::FrameOutcome::NoFrameUnknown);
    }

    /// 真 H.264 在旧图编码中切窗；逐帧质量对旧源，阶段末质量对新源，不能混淆。
    #[test]
    fn a_frame_completed_after_a_source_change_keeps_its_capture_reference() {
        let s = completion_scenario(
            "capture-before-switch",
            vec![
                Phase {
                    action: Action::Idle,
                    frames: 1,
                },
                Phase {
                    action: Action::Switching,
                    frames: 3,
                },
            ],
            150_000,
        );
        let (o, bytes) = run_recorded(&s).unwrap();
        assert_eq!(o.bad, 0);
        assert_eq!(
            o.frames, 1,
            "本用例在第二个任务完成前结束，只展示跨阶段的首任务"
        );
        assert_eq!(o.phases[0].frames_shown, 0);
        assert_eq!(o.phases[0].bytes, 0, "编码未完成的第一阶段没有画面发送");
        let after = &o.phases[1];
        assert!(after.bytes > 0 && after.frames_shown == 1);
        let original = RealisticDesktop::new(s.width, s.height, s.seed).unwrap();
        let (current, shown) = &after.snapshot;
        assert_ne!(original.screen(), current, "切窗必须真实改变源");
        let captured_psnr = luma_psnr(shown, original.screen());
        let current_psnr = luma_psnr(shown, current);
        assert!(captured_psnr.is_finite() && current_psnr.is_finite());
        assert!(
            (captured_psnr - current_psnr).abs() > 0.1,
            "旧/新参照必须能被质量量尺区分"
        );
        assert!(
            (after.shown_psnr_p50 - captured_psnr).abs() < 1e-9,
            "完成时重新取源会把旧图错误地按切窗后的像素计分"
        );
        assert!((after.end_psnr - current_psnr).abs() < 1e-9);
        let r = record::Recording::parse(&bytes).unwrap();
        let (completed_at, f) = r.frames().find(|(_, f)| f.sent_bytes().is_some()).unwrap();
        assert_eq!(completed_at, first_completion_us(&s));
        assert_eq!(
            f.captured_ago_us,
            Some(completed_at),
            "跨阶段仍保留 0us 的采集起点"
        );
        assert!(o
            .first_picture_ms
            .is_some_and(|ms| ms >= completed_at as f64 / 1000.0));
    }

    #[test]
    fn debug_decisions_follow_both_clocks_without_changing_a_picture() {
        let mut s = completion_scenario(
            "debug-frames",
            vec![Phase {
                action: Action::Scrolling,
                frames: 24,
            }],
            7_000,
        );
        s.codec = CodecKind::H264;
        s.trace = true;
        for inline in [false, true] {
            if inline {
                s.encode_time = encode_time::EncodeTime::Zero;
            }
            s.trace_departures = false;
            let plain = run(&s).unwrap();
            assert!(plain.frame_path.as_ref().unwrap().departures.is_none());
            s.trace_departures = true;
            let traced = run(&s).unwrap();
            assert_eq!(fingerprint(&traced), fingerprint(&plain));
            assert_eq!(traced.trace, plain.trace);
            let log = traced
                .frame_path
                .as_ref()
                .unwrap()
                .departures
                .as_ref()
                .unwrap();
            // 同时开逐包追踪和会话记录时，同一测量也只结算一次，两个观察者都能收到。
            let mut samples = Vec::new();
            log.write_measures(&mut samples).unwrap();
            let csv = String::from_utf8(samples).unwrap();
            let mut table = csv.lines();
            let names: Vec<_> = table.next().unwrap().split(',').collect();
            let column = |key| names.iter().position(|&name| name == key).unwrap();
            let lines = table.collect::<Vec<_>>();
            assert!(!lines.is_empty());
            let (recorded, bytes) = run_recorded(&s).unwrap();
            assert_eq!(fingerprint(&recorded), fingerprint(&plain));
            let record = record::Recording::parse(&bytes).unwrap();
            let mut copy = Vec::new();
            recorded
                .frame_path
                .unwrap()
                .departures
                .unwrap()
                .write_measures(&mut copy)
                .unwrap();
            assert_eq!(copy, csv.as_bytes());
            assert_eq!(record.measures().count(), lines.len());
            for (line, (t, m)) in lines.into_iter().zip(record.measures()) {
                let cols: Vec<_> = line.split(',').collect();
                assert_eq!(cols[0], t.to_string());
                assert_eq!(cols[1], m.probe.to_string());
                assert_eq!(cols[2], m.id.to_string());
                assert_eq!(cols.len(), names.len());
                assert_eq!(cols[column("rate_after_bps")], m.rate_after_bps.to_string());
                assert_eq!(cols[column("sample_bps")], m.sample_bps.to_string());
                if m.probe {
                    assert_eq!(cols[column("dispatch_bps")], "NA");
                    assert_eq!(m.pace_bytes_per_s, 0);
                } else {
                    let rate = cols[column("dispatch_bps")].parse::<u64>().unwrap();
                    assert_eq!(rate / 8, m.pace_bytes_per_s);
                    assert_eq!(
                        cols[column("pace_bytes_per_s")],
                        m.pace_bytes_per_s.to_string()
                    );
                }
            }
            let mut raw = Vec::new();
            log.debug.write(&mut raw).unwrap();
            let rows = String::from_utf8(raw).unwrap();
            let events: Vec<_> = rows
                .lines()
                .skip(1)
                .map(|line| {
                    let mut cols = line.split(',');
                    let at = cols.next().unwrap().parse::<u64>().unwrap();
                    let kind = cols.next().unwrap();
                    (at, kind)
                })
                .collect();
            assert!(events.windows(2).all(|w| w[0].0 <= w[1].0));
            let count = |key| events.iter().filter(|e| e.1 == key).count();
            assert!(count("publish") > 1 && count("feedback") > 0);
            assert!(count("receive") > 0);
            assert_eq!(
                count("display"),
                usize::try_from(traced.phases[0].frames_shown).unwrap()
            );
            assert!(rows.contains("loss_permille=") && rows.contains("parity="));
            // 回程接收速率须和同一反馈包生成时一致，不能把最后一条报告套给每个事件。
            let mut feedback = Vec::new();
            log.receipts.write_feedback(&mut feedback).unwrap();
            let csv = String::from_utf8(feedback).unwrap();
            let mut paired = 0;
            for generated in csv.lines().skip(1) {
                let fields: Vec<_> = generated.split(',').collect();
                if fields[2] == "NA" {
                    continue;
                }
                let key = format!("{},feedback,{},", fields[2], fields[0]);
                let event = rows.lines().find(|line| line.starts_with(&key)).unwrap();
                assert!(
                    event.contains(&format!("recv_Bps={} ", fields[5])),
                    "{event}"
                );
                assert!(event.contains("loss_permille=") && event.contains("queue_delay_us="));
                paired += 1;
            }
            assert_eq!(paired, count("feedback"));
        }
    }

    #[test]
    fn temporal_header_keeps_the_inline_h264_clock_and_ordinary_motion() {
        let mut s = completion_scenario(
            "inline-rgb",
            vec![Phase {
                action: Action::Scrolling,
                frames: 18,
            }],
            7_000,
        );
        s.codec = CodecKind::H264;
        s.encode_time = encode_time::EncodeTime::Zero;
        s.trace = true;
        let ordinary = run(&s).unwrap();
        s.temporal = true;
        let candidate = run(&s).unwrap();
        assert!(candidate.phases[0].frames_shown > 1);
        assert_eq!(candidate.bad, 0);
        assert_eq!(candidate.quality, ordinary.quality);
        assert_eq!(fingerprint(&ordinary), fingerprint(&candidate));
    }

    #[test]
    fn quality_observes_capture_across_switch_without_changing_results() {
        let mut s = completion_scenario(
            "capture-before-switch",
            vec![
                Phase {
                    action: Action::Idle,
                    frames: 1,
                },
                Phase {
                    action: Action::Switching,
                    frames: 3,
                },
            ],
            150_000,
        );
        let plain = run(&s).unwrap();
        assert!(plain.quality.is_none());
        s.trace = true;
        let traced = run(&s).unwrap();
        assert_eq!(fingerprint(&plain), fingerprint(&traced));
        let mut wire = Vec::new();
        traced.frame_path.unwrap().write(&mut wire).unwrap();
        let csv = String::from_utf8(wire).unwrap();
        let mut rows = csv.lines();
        let header = rows.next().unwrap();
        let frame = rows.next().unwrap();
        assert_eq!(header.split(',').count(), frame.split(',').count());
        assert!(frame.starts_with(&format!("1,0,{},true,", first_completion_us(&s))));
        // 开编时还没有反馈；不能把无证据伪装成零字节，也不能拿编码期间的反馈补记。
        let columns: BTreeMap<_, _> = header.split(',').zip(frame.split(',')).collect();
        assert_eq!(columns.get("progress_fragments"), Some(&"NA"));
        assert_eq!(columns.get("last_progress_us"), Some(&"NA"));
        assert_eq!(columns.get("last_request_us"), Some(&"NA"));
        assert_eq!(columns.get("active_us"), columns.get("encoded_us"));
        assert_eq!(columns.get("original_state"), Some(&"empty"));
        assert_eq!(columns.get("original_bps"), Some(&"NA"));
        assert_eq!(columns.get("rate_evidence"), Some(&"unconfirmed"));
        assert_eq!(columns["rate_age_us"], "NA");
        assert_eq!(columns["shadow_big_bytes"], "NA");
        assert_eq!(columns["queued_bytes"], "0");
        assert_eq!(columns["loss_permille"], "NA");
        assert_eq!(columns["queue_delay_us"], "NA");
        assert_eq!(columns["interval_us"], "33333");
        assert_eq!(columns["encoder_interval_us"], columns["interval_us"]);
        assert_eq!(columns["frame_raw_bytes"], "2916");
        assert_eq!(columns["after_fec_bytes"], "2916");
        assert_eq!(columns["after_profile_bytes"], "2624");
        assert_eq!(columns["budget_bytes"], columns["after_profile_bytes"]);
        assert_eq!(columns["rate_bps"], "629760");
        assert!(rows.next().is_none(), "未发布的任务不能记成已经发出的帧");
        let events = traced.quality.unwrap();
        assert!(events.iter().any(|event| matches!(event,
            quality::Event::Shown { source, captured_source: 1, frame_id: 1, captured_us: 0, .. }
                if *source > 1
        )));
    }

    /// ready 与阶段边界相同：完成、发送记在关闭的阶段，不能等到下一阶段才公布。
    #[test]
    fn completion_exactly_on_a_phase_boundary_belongs_to_the_closing_phase() {
        let mut s = completion_scenario(
            "completion-on-boundary",
            vec![
                Phase {
                    action: Action::Idle,
                    frames: 1,
                },
                Phase {
                    action: Action::Idle,
                    frames: 5,
                },
            ],
            44_385,
        );
        s.codec = CodecKind::Tile;
        let boundary = 1_000_000 / u64::from(s.fps);
        assert_eq!(
            first_completion_us(&s),
            boundary,
            "固定首任务恰好在边界完成"
        );
        let (o, bytes) = run_recorded(&s).unwrap();
        assert!(o.frames > 0 && o.phases[0].bytes > 0);
        assert!(o.first_picture_ms.is_some());
        let r = record::Recording::parse(&bytes).unwrap();
        let (at, f) = r.frames().find(|(_, f)| f.sent_bytes().is_some()).unwrap();
        assert_eq!(at, boundary);
        assert_eq!(f.captured_ago_us, Some(boundary));
    }

    /// 结束会话不加速尚未完成的工作，也不把未完成任务算作已发首图。
    #[test]
    fn terminal_boundary_does_not_force_an_unfinished_task_to_complete() {
        let s = completion_scenario(
            "terminal-pending",
            vec![Phase {
                action: Action::Idle,
                frames: 1,
            }],
            150_000,
        );
        let end = 1_000_000 / u64::from(s.fps);
        assert!(first_completion_us(&s) > end);
        let (o, bytes) = run_recorded(&s).unwrap();
        assert_eq!(
            (o.frames, o.keyframes, o.sent_bytes, o.received_bytes),
            (0, 0, 0, 0)
        );
        assert!(o.first_picture_ms.is_none());
        assert!(o.first_shown_psnr.is_none());
        let r = record::Recording::parse(&bytes).unwrap();
        assert_eq!(r.frames().count(), 0);
        assert_eq!(
            r.end().unwrap().duration_us,
            end,
            "不能为了完成任务延长会话"
        );
    }

    #[test]
    fn terminal_boundary_includes_a_task_that_is_ready_exactly_then() {
        let s = completion_scenario(
            "terminal-ready",
            vec![Phase {
                action: Action::Idle,
                frames: 1,
            }],
            44_385,
        );
        let end = 1_000_000 / u64::from(s.fps);
        assert_eq!(first_completion_us(&s), end);
        let (o, bytes) = run_recorded(&s).unwrap();
        assert_eq!((o.frames, o.keyframes), (1, 1));
        assert!(o.sent_bytes > 0);
        let r = record::Recording::parse(&bytes).unwrap();
        assert_eq!(
            r.frames()
                .filter(|(at, f)| *at == end && f.sent_bytes().is_some())
                .count(),
            1
        );
        assert_eq!(r.end().unwrap().duration_us, end);
    }

    /// 额外延迟只加在那一对的包上，两个方向都加；额外延迟为 0 的那一对和里面的网络一样。
    #[test]
    fn extra_delay_is_per_pair() {
        // 不限速：送达时刻只有传播延迟，好核对
        let path: Path<Packet> = Path::new(
            1,
            PathConfig::symmetric(DirConfig {
                delay: Delay::Fixed(1_000),
                ..DirConfig::default()
            }),
        );
        let mut net = Shared::new(path, vec![0, 7_000]);
        let p = |pair| Packet {
            pair,
            bytes: vec![1],
        };
        net.send(0, 1, 100, p(0));
        net.send(0, 1, 100, p(1));
        net.send(1, 0, 100, p(1));
        net.send(0, 1, 100, p(9)); // 没有这一对：不加
        assert_eq!(net.in_flight(), 4);
        let mut got = Vec::new();
        while let Some(d) = net.pop() {
            got.push((d.payload.pair, d.to, d.at.micros()));
        }
        assert_eq!(got.len(), 4);
        assert!(got.contains(&(0, 1, 1_000)));
        assert!(got.contains(&(9, 1, 1_000)));
        assert!(got.contains(&(1, 1, 8_000)));
        assert!(got.contains(&(1, 0, 8_000)));
        assert!(
            got.windows(2).all(|w| w[0].2 <= w[1].2),
            "按到达先后：{got:?}"
        );
        assert_eq!(net.in_flight(), 0);
        assert!(net.pop().is_none() && net.peek_time().is_none());
        assert_eq!(net.stats().sent, 4);
    }

    /// 主会话审查发现的问题（2026-11-28）：加了额外延迟的包，在里面的网络下一个包更晚时，以前会被当场交出去。
    /// 现在 `pop` 决不交出晚于进来时 `peek_time` 的包，加了延迟的包在到达时刻（发出 + 传播 + 额外）才交出去。
    #[test]
    fn a_delayed_packet_is_not_delivered_early() {
        let path: Path<Packet> = Path::new(
            1,
            PathConfig::symmetric(DirConfig {
                delay: Delay::Fixed(10_000),
                ..DirConfig::default()
            }),
        );
        let mut net = Shared::new(path, vec![0, 8_000]);
        net.send(
            0,
            1,
            100,
            Packet {
                pair: 1,
                bytes: vec![1],
            },
        ); // 10 ms 出里面的网络，18 ms 到
        net.advance_to(Time(15_000));
        net.send(
            0,
            1,
            100,
            Packet {
                pair: 0,
                bytes: vec![2],
            },
        ); // 25 ms 到
        let mut now = Time(15_000);
        let mut got = Vec::new();
        // 和全局循环一样：推进到 peek_time，只取不晚于现在的
        while let Some(t) = net.peek_time() {
            now = now.max(t);
            net.advance_to(now);
            while net.peek_time().is_some_and(|t| t <= now) {
                let Some(d) = net.pop() else { break };
                assert!(d.at <= now, "{:?} 晚于 {now:?}", d.at);
                got.push((d.payload.pair, d.at.micros(), now.micros()));
            }
        }
        assert_eq!(got, vec![(1, 18_000, 18_000), (0, 25_000, 25_000)]);
    }

    fn pair(name: &str, frames: u32, start_us: u64, reverse: bool, extra: u64) -> PairSpec {
        let mut s = Scenario::fixed(
            name,
            vec![Phase {
                action: Action::Video,
                frames,
            }],
        );
        s.codec = CodecKind::Tile;
        s.seed = 3 + start_us;
        PairSpec {
            scenario: s,
            start_us,
            reverse,
            extra_delay_us: extra,
        }
    }

    /// 两对共享一个 3 Mbps 的瓶颈，第二对晚 3 秒开始：两对都出画面、解码不出错，送达的字节之和不超过容量，
    /// 第二对开始之前什么都没收到；反过来的一对（被控端在节点 1）也能跑。
    #[test]
    fn two_pairs_share_one_bottleneck() {
        let m = MultiScenario {
            network: NetworkPlan::Layout2(Box::new(Layout2 {
                start: PathConfig::symmetric(link(3_000_000, 20_000)),
                ..Layout2::default()
            })),
            seed: 5,
            pairs: vec![
                pair("first", 180, 0, false, 0),
                pair("second", 90, 3_000_000, false, 10_000),
            ],
        };
        let out = run_multi(&m).unwrap();
        assert_eq!(out.len(), 2);
        let (a, b) = (&out[0], &out[1]);
        for o in [a, b] {
            assert!(o.frames > 10 && o.first_picture_ms.is_some(), "{}", o.name);
            assert_eq!(o.bad, 0, "{}：别人的包进来会解坏", o.name);
            assert!(o.received_bytes > 0);
        }
        // 第二对的本地时间从它开始算：第一个包在开始之后才到（往返 20 ms + 额外 10 ms 起）
        assert!(
            b.first_received_us.unwrap() >= 30_000,
            "{:?}",
            b.first_received_us
        );
        // 6 秒 3 Mbps 最多 2.25 MB（含反馈方向，反馈走另一个方向不占这里）
        let total = a.received_bytes + b.received_bytes;
        assert!(total <= 3_000_000 / 8 * 6, "{total}");
        assert_eq!(a.net, b.net, "共享网络的计数是合在一起的");

        // 一对反过来：画面走反向
        let rev = MultiScenario {
            pairs: vec![pair("rev", 60, 0, true, 0)],
            ..m
        };
        let r = run_multi(&rev).unwrap();
        assert!(r[0].frames > 0 && r[0].first_picture_ms.is_some());
        let st = r[0].path.unwrap();
        assert!(st.sent > 0);
    }

    /// 编码耗时模型：编完才交给节奏器，第一个包晚到至少表里的最小耗时；中位大于一个帧间隔时，
    /// 上一帧没编完下一帧不编（和产品的 `encoding` 一样），帧数变少；按 0 算时和没有这一层逐字节相同。
    #[test]
    fn encode_time_delays_departure() {
        let run = |model| {
            let mut one = pair("enc", 90, 0, false, 0);
            one.scenario.encode_time = model;
            let m = MultiScenario {
                network: NetworkPlan::Layout2(Box::new(Layout2 {
                    start: PathConfig::symmetric(link(3_000_000, 20_000)),
                    ..Layout2::default()
                })),
                seed: 5,
                pairs: vec![one],
            };
            run_multi(&m).unwrap().remove(0)
        };
        let off = run(encode_time::EncodeTime::Zero);
        let again = run(encode_time::EncodeTime::Zero);
        assert_eq!(off.received_bytes, again.received_bytes);
        assert_eq!(off.first_received_us, again.first_received_us);
        let slow = run(encode_time::EncodeTime::Openh264Office { median_us: 25_000 });
        let (a, b) = (
            off.first_received_us.unwrap(),
            slow.first_received_us.unwrap(),
        );
        assert!(b >= a + 423 * 25, "{a} → {b}");
        assert!(slow.first_picture_ms.is_some() && slow.bad == 0);
        assert!(slow.frames <= off.frames, "{} {}", slow.frames, off.frames);
    }

    #[test]
    fn empty_or_zero_frame_phases() {
        let mut s = Scenario::fixed(
            "zero",
            vec![
                Phase {
                    action: Action::Idle,
                    frames: 0,
                },
                Phase {
                    action: Action::Typing,
                    frames: 3,
                },
                Phase {
                    action: Action::Idle,
                    frames: 0,
                },
            ],
        );
        s.codec = CodecKind::Tile;
        let o = run(&s).unwrap();
        assert_eq!(o.phases.len(), 3);
        assert_eq!(o.phases[0].frames_shown, 0);
        let mut bad = s.clone();
        bad.phases.clear();
        assert!(run(&bad).is_err());
    }
    /// Feed genuine lossless Tile pixels through the normal Pair delivery/PixelStage path.
    /// Only event timing is prescribed: this observer test models neither a network nor CPU.
    fn two_picture_display_results(clear_first: bool, cross_phase: bool) -> Vec<PhaseResult> {
        let phase = Phase {
            action: Action::Idle,
            frames: 30,
        };
        let mut scenario = Scenario::fixed(
            "display-interval-integration",
            if cross_phase {
                vec![phase, phase]
            } else {
                vec![phase]
            },
        );
        scenario.codec = CodecKind::Tile;
        scenario.width = 320;
        scenario.height = 240;
        let spec = Spec {
            motion: None,
            s: &scenario,
            start: Time::ZERO,
            reverse: false,
            extra: 0,
        };
        let mut pair = Pair::new(&spec, 0, false).unwrap();
        pair.clock = Clock::InFrame(Time(1_000_000));
        pair.begin_phase();
        let CapturedInput::Pixels(source) = pair.stage.capture_input().unwrap() else {
            panic!("this test requires real pixel references");
        };
        let blurred = Screen::new(scenario.width, scenario.height, 0x00_80_80_80);
        assert!(
            luma_psnr(&blurred, &source) < BLURRY_DB,
            "the first fixture must actually differ in luma"
        );
        assert!(luma_psnr(&source, &source) >= BLURRY_DB);
        let mut net = Shared::new(Net::new(scenario.seed), vec![0]);
        let mut seq = 0;
        for (index, at) in [100_000u64, 200_000].into_iter().enumerate() {
            let frame_id = u32::try_from(index + 1).unwrap();
            let clear = (index == 0) == clear_first;
            let picture = if clear { source.as_ref() } else { &blurred };
            // A new independent encoder produces a real Key for either displayed picture.
            let mut encoder = TileEncoder::new();
            let encoded = encoder
                .encode(frame_id, picture, true, usize::MAX)
                .unwrap()
                .unwrap();
            assert!(encoded.key);
            pair.stage
                .remember_input(frame_id, CapturedInput::Pixels(Arc::clone(&source)))
                .unwrap();
            pair.captured.push(Time(at - 10_000));
            pair.now = Time(at);
            for packet in
                peerdesk_core::transport::fragment(frame_id, frame_id, &encoded.payload, 1100)
                    .unwrap()
            {
                let mut body = peerdesk_core::wire::Writer::new();
                packet.header.encode(&mut body);
                body.bytes(&packet.data);
                let body = body.into_vec();
                let header = Header {
                    channel: Channel::Video,
                    flags: 0,
                    conn_id: 0,
                    seq,
                    send_time: Time(at - 10_000),
                };
                let viewer = pair.viewer;
                pair.deliver(
                    &mut net,
                    viewer,
                    body.len() + peerdesk_core::proto::HEADER_LEN,
                    &header,
                    &body,
                )
                .unwrap();
                seq += 1;
            }
            assert_eq!(pair.rx.stats().decoded, frame_id);
            assert_eq!(pair.acc.as_ref().unwrap().shown, frame_id);
            let (actual_psnr, _) = pair.stage.snapshot();
            assert_eq!(
                actual_psnr >= BLURRY_DB,
                clear,
                "the requested quality must really be displayed"
            );
        }
        pair.now = Time(if cross_phase { 500_000 } else { 1_000_000 });
        pair.end_phase();
        let first_picture = if clear_first {
            source.as_ref()
        } else {
            &blurred
        };
        let first_psnr = luma_psnr(first_picture, &source);
        assert_eq!(pair.first_shown_psnr, Some(first_psnr));
        assert_eq!(pair.results[0].shown_psnr_p10, first_psnr);
        assert_eq!(pair.results[0].shown_psnr_p50, first_psnr);
        if cross_phase {
            pair.phase += 1;
            pair.begin_phase();
            pair.now = Time(1_000_000);
            pair.end_phase();
        }
        std::mem::take(&mut pair.results)
    }

    #[test]
    fn blurry_time_stops_at_an_unsampled_clear_presentation() {
        let results = two_picture_display_results(false, false);
        assert_eq!(results[0].frames_shown, 2);
        assert_eq!(
            results[0].blurry_ms, 100.0,
            "100–200ms is blurry; the second actual picture clears it without a third frame"
        );
    }

    #[test]
    fn blurry_time_starts_at_an_unsampled_blurry_presentation() {
        let results = two_picture_display_results(true, false);
        assert_eq!(
            results[0].blurry_ms, 800.0,
            "200–1000ms is blurry even when the second frame is not a percentile sample"
        );
    }

    #[test]
    fn blurry_time_carries_the_last_actual_clear_picture_across_phases() {
        let results = two_picture_display_results(false, true);
        assert_eq!(results[0].frames_shown, 2);
        assert_eq!(results[1].frames_shown, 0);
        assert_eq!(
            results[1].shown_psnr_p10, results[0].shown_psnr_p10,
            "no-frame percentile fallback keeps the original sampled quality"
        );
        assert_eq!(results[1].shown_psnr_p50, results[0].shown_psnr_p50);
        assert_eq!(
            results[1].blurry_ms, 0.0,
            "a no-frame phase inherits the actual clear display, not an older sampled blur"
        );
    }

    #[test]
    fn blurry_time_carries_unsampled_blur_into_a_no_frame_phase() {
        let results = two_picture_display_results(true, true);
        assert_eq!(results[1].frames_shown, 0);
        assert_eq!(
            results[1].shown_psnr_p10, results[0].shown_psnr_p10,
            "no-frame percentile fallback keeps the original sampled quality"
        );
        assert_eq!(results[1].shown_psnr_p50, results[0].shown_psnr_p50);
        assert_eq!(
            results[1].blurry_ms, 500.0,
            "the actual blurry picture remains on screen throughout phase two"
        );
    }
    mod decode_clock_tests;

    mod encode_governor_tests;

    mod async_output_tests;
}
