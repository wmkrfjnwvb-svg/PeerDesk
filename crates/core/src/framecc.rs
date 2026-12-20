//! 按帧的码率控制（frame-cc）：清晰度第一、延迟第二。
//!
//! 远程桌面的画面大部分时间静止、突然来一个大帧。按“连续码率”估计链路的算法（GCC、经典算法）在静止时只看到
//! 零星小包，估计会被拉低或者要靠额外的探测维持。这里换个思路：**每个够大的帧本身就是一次测量**。
//!
//! - 发送端按节奏把一帧的包发出去，记下第一个和最后一个包的实际发出时刻（发送跨度 SEND）；
//!   接收端的到达报告给出第一个和最后一个包的到达时刻（接收跨度 RECV）。两边各用各的时钟，只用差值，不需要对时。
//! - 收得比发得慢（RECV 明显长于 SEND）：瓶颈在限速，这一帧的收包速率（收到的字节 ÷ RECV）就是这条路此刻
//!   能给我们的速率——**容量样本**。
//! - 收得和发得一样快：这条路至少有这么快——**下界样本**，只能把估计往上推。
//! - 一批之内发完的帧没有独立发送跨度。接收速率可用于调速，试发节奏不能当作交付实测。
//! - 太小的帧（少于两个包或不到 [`MIN_LENGTH`]）不算：静止时的小包不会把估计拉低。
//!
//! 节奏按估计的 1.25–1.75 倍（逐帧抖动，见 [`PACE_PERMILLE`]）发：比估计快一些，链路更宽时就能测出来（下界样本），
//! 估计逐帧往上走；链路没那么宽时这一帧变成容量样本，估计落到实际值。不发额外的探测包。
//!
//! 思路参考 IETF NDTC 草案（按帧的发送/接收跨度估计可用容量、小帧不算）和 Pudica（NSDI 2024，按帧测瓶颈），
//! 规则按远程桌面简化：没有回归，容量样本平滑、下界样本直接抬高。
//!
//! 清晰度由编码器的 QP 上限保证，这里只回答“链路多宽、按多快发”；帧大了就晚一点到（少发几帧），不糊。

mod allocation;
mod corroboration;
mod descent;
mod path;
mod service;
mod small;
#[cfg(test)]
mod small_tests;
mod window;
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};
use allocation::{Allocation, Usage};
use descent::{Descent, Timing};
use window::Rates;

use std::collections::BTreeMap;

use crate::adaptive::Profile;
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::estimator::{
    ClosedService, FrameEvidence, FrameInput, FrameMeasure, FrameObservation, RateEstimator,
    ServiceSource,
};
use crate::record::{MeasureVerdict, UnusedWhy};
use crate::time::Time;

/// 小于这么多字节的帧不算测量（照 NDTC：一个包的帧没有跨度；太小的跨度全是抖动）。窄带上一帧只有一两 KB，
/// 门槛高了就几乎测不到：仿真的 ms-02683（186–558 kbps）一场 40 秒只测到一帧，估计停在起步的 1 Mbps，冻结多了四倍。
pub const MIN_LENGTH: u64 = 2_000;
/// 节奏倍数的范围（‰）：每帧在这之间取一个，比估计快一些：链路更宽时收包速率就会超过估计（往上走），
/// 瓶颈在限速时收包速率明显低于估计（往下走）。不能只快一点点：Wi-Fi 几毫秒的抖动会把小帧的收包跨度拉长，
/// 快得不够多就分不出“链路更宽”，估计卡在起步值（局域网复刻 12/12 卡在 1 Mbps）。
pub const PACE_PERMILLE: (u64, u64) = (1_250, 1_750);
/// 收包跨度至少这么长（微秒）的帧才能当容量样本（往下降的证据）：短于抖动和成批读包的跨度，测出来的快慢全是噪声——
/// 仿真里节奏器和产品一样每 2 ms 发一批、接收端成批读包，8 Mbps 的链路上三个包的小帧“测得”20–30 Mbps，
/// 估计被顶上去再掉下来，来回大降（ms-02560 每场 8 次）。窄带上两个包的跨度就有几十毫秒，照样测得到；
/// 宽带上靠滚动、切换这类大帧测：门槛随链路自己变。
pub const MIN_SPAN_US: u64 = 4_000;
/// 一帧至少收到这么多个包才能当下界样本（往上推的证据）：只有两个包的帧（一两 KB 的指针、小改动帧）只量到
/// 一个包间隔，接收端成批读包的几百微秒误差占了间隔的一半，测出来的速率忽高忽低；下界样本取“高过估计就往上推”，
/// 噪声只往一个方向累积，估计在链路真实容量上自己越爬越高（3 Mbps 的链路上爬到 5.2 Mbps，见 e2e 的
/// `a_real_drop_during_light_activity_is_followed_without_bouncing_back`）。三个包以上有两个以上的间隔，噪声互相抵消。
pub const MIN_ARRIVED_TO_RAISE: u32 = 3;
/// 一帧被拉长的部分（收包跨度 − 发送跨度）至少是路径抖动（[`FrameCc::jitter_us`]）的这么多倍，才能当容量样本。
///
/// 抖动会把小帧的收包跨度拉长，看起来像“收得比发得慢”：仿真的蜂窝链路（8 Mbps，每个包 0–20 ms 的抖动）上，
/// 5 KB 的帧本该 5 ms 收完，收包跨度却常有十几毫秒，按它算出 0.5–1 Mbps，估计被拉到 1.1 Mbps；
/// 之后切窗口的 173 KB 大帧要送 1.2 秒（e2e 的 office-cellular、varying-cellular 冻结 1.2 秒）。
/// 平均绝对差（RFC 3550 的抖动）是均匀分布抖动范围的三分之一、正态分布约 0.8 σ：3 倍约等于抖动的全部范围，
/// 拉长得比这还多，才不是抖动能解释的。没有抖动的链路上这一条自动成立（收得比发得慢就是拉长了），和原来相同。
/// 链路真比估计窄很多时（估计偏高），帧按估计的 1.25–1.75 倍发，拉长远超抖动，照样降得下来；
/// 估计接近真实值时小帧分不清是窄还是抖，靠大帧测。
const JITTER_TIMES: u64 = 3;
/// 抖动平滑的分母：每帧走差值的 1/16（RFC 3550 A.8 的到达间隔抖动）；头几帧按 1/帧数走（和容量样本一样，
/// 照 NDTC 的 max(λ, 1/个数)）：会话开头几帧就要量出抖动，否则开头被抖动拉长的帧会被当成容量样本，
/// 估计一下掉到几分之一（仿真蜂窝链路第 0.8 秒从 3.4 Mbps 掉到 0.7 Mbps）。
const JITTER_GAIN_DIV: u64 = 16;
/// 节奏器发一批的间隔（微秒）：发送跨度短于它就是在一批里发完的，量不出来。
pub(crate) const PACER_TICK_US: u64 = 2_000;
/// 容量样本的平滑权重（‰）。
const SMOOTH_PERMILLE: u64 = 300;
/// 容量样本低于估计的这个比例（‰），连着 JUMP_AFTER 次，直接降到样本（链路真的变窄了，不慢慢跟）。
const DROP_PERMILLE: u64 = 700;
/// 连着这么多个容量样本明显低于估计才直接降到样本（链路真的变窄了不慢慢跟）。
const JUMP_AFTER: u32 = 3;
/// 一帧被拉长（收包跨度 − 发送跨度）这么久（微秒）以上，容量样本直接采用；短一些的按比例加权（至少
/// [`SMOOTH_PERMILLE`]）。
///
/// 一个样本该信多少看证据，不看它是第几个。排队的抖动（别人的流量一阵一阵进队列、Wi-Fi 重传）只能把一帧拉长
/// 一个队列的深度：局域网复刻里别人的 TCP 把一个 4 KB 的小帧拉长 45 ms，算出 734 kbps，链路其实有 25 Mbps
/// 的一半。链路真的变窄时拉长随帧的大小增长：e2e `real-drop` 里 30 → 3 Mbps 后切窗口的 150 KB 大帧拉长四百多毫秒。
/// 200 ms 是家用路由器常见的排队深度上沿，抖动解释不了更长的拉长。
const DECISIVE_STRETCH_US: u64 = 200_000;
/// 一个下界样本最多把估计往上推到这个比例（‰）。
const RAISE_MAX_PERMILLE: u64 = 1_500;
/// 码率（给编码器定每帧预算、给在途上限）用容量的这个比例（‰）：留出余量，链路波动时帧也能在一个帧间隔里
/// 送完、不排队（NDTC：每帧目标是容量的 0.6 个帧间隔）。节奏仍按容量算。
/// 试过 55%、70%、85% 和“2 Mbps 以下 55%、以上 70%”（仿真 144 次 + 局域网复刻 12 次）：85% 处处更差；
/// 55% 只在稳定的窄带上好（停下后变清晰更快），在波动大的窄带（ms-02626 冻结 11 → 63）和局域网复刻
/// （冻结 2.5 → 3.6、塌下 2/12 → 6/12）都更差；分两档也一样。70% 整体最好。
pub const UTIL_PERMILLE: u64 = 700;
/// 探测组最后一个包发出后过这么久（微秒）才测：同一组的包都已发完。
pub const PROBE_SETTLE_US: u64 = 30_000;
/// 一帧的记录保留多久（微秒）：报告丢了也不会一直留着。
const KEEP_US: u64 = 3_000_000;
/// 等会话取走的测量记录最多攒这么多条（会话每次处理完反馈就取，不记录的场合没人取，不能无限长）。
const MEASURES_MAX: usize = 2_048;

/// 一帧发出和到达的记录。
#[derive(Debug, Clone, Copy, Default)]
struct Span {
    // 已对账但不属于一个有效测量区间。其后到达的包不能重新授权整个窗口。
    excluded: bool,
    sequence: Option<(u32, u32)>,
    /// 编码输出已定的原始数据分片总数；实际已发数仍由 sent 单独累计。
    known_total: Option<std::num::NonZeroU32>,
    /// 第一片和上一个实际交网包的间隔，不用回报抵达的时刻推算。
    prior_gap_us: Option<u64>,
    input: FrameInput,
    sent: u32,
    resolved: u32,
    lost: u32,
    first_send: Option<Time>,
    last_send: Option<Time>,
    /// 只用确认到达的原片确定发送窗口，按交网时间取两端，和反馈次序无关。
    first_arrived_send: Option<Time>,
    last_arrived_send: Option<Time>,
    first_recv: Option<Time>,
    last_recv: Option<Time>,
    /// 收到的字节（不算第一个包：跨度从第一个包到最后一个包，中间收到的是除第一个以外的包）。
    received: u64,
    first_size: u64,
    /// 收到几个包（含第一个）：只有两个包的帧只量到一个包间隔，不够当“链路更宽”的证据（见 [`MIN_ARRIVED_TO_RAISE`]）。
    arrived: u32,
    /// 报告里最早发出的那个包：(发出时刻, 到达时刻，没到为 `None`)。量路径抖动用（见 [`FrameCc::jitter_us`]）：
    /// 要用最早发出的包，不能用最早到达的——包乱序时最早到达的是几个包里路上最快的，抖动被藏掉大半。
    lead: Option<(Time, Option<Time>)>,
    /// 第一批原片实际出队时的上限。只供诊断，不能当作发送实测。
    dispatch_bps: Option<u64>,
    /// 首片交网后为后续调速选出的试发上限（字节/秒）。探测组不受媒体试发上限约束。
    trial_limit: u64,
    /// 交网总量含丢失片。发送跨度起于首片交网，计算供给速率时扣掉首片。
    sent_bytes: u64,
    first_sent_size: u32,
    // 实际签收的校验只用于跨帧线速，不能结清原片。
    parity: Option<(Time, Time, u32)>,
    measured_parity: bool,
}

impl Span {
    fn sent_at(&mut self, now: Time, trial_limit: u64, size: u32) {
        if self.sent == 0 {
            self.trial_limit = trial_limit;
            self.first_sent_size = size;
        }
        self.sent_bytes = self.sent_bytes.saturating_add(u64::from(size));
        self.sent = self.sent.saturating_add(1);
        self.first_send.get_or_insert(now);
        self.last_send = Some(now);
    }

    /// 报告里的一个包：在 `send` 发出，到了（到达时刻）或者没到。
    fn record(&mut self, send: Time, recv: Option<Time>, size: u64) {
        self.resolved = self.resolved.saturating_add(1);
        if self.lead.is_none_or(|(t, _)| send < t) {
            self.lead = Some((send, recv));
        }
        match recv {
            Some(at) => {
                self.first_arrived_send =
                    Some(self.first_arrived_send.map_or(send, |t| t.min(send)));
                self.last_arrived_send = Some(self.last_arrived_send.map_or(send, |t| t.max(send)));
                self.arrived = self.arrived.saturating_add(1);
                if self.first_recv.is_none_or(|t| at < t) {
                    // 新的第一个包：之前算作“第一个”的那个包改算进收到的字节
                    if self.first_recv.is_some() {
                        self.received = self.received.saturating_add(self.first_size);
                    }
                    self.first_recv = Some(at);
                    self.first_size = size;
                } else {
                    self.received = self.received.saturating_add(size);
                }
                if self.last_recv.is_none_or(|t| at > t) {
                    self.last_recv = Some(at);
                }
            }
            None => self.lost = self.lost.saturating_add(1),
        }
    }

    /// 新鲜、完整并覆盖至少两个包间隔，才可独立声明链路交付下界。
    fn complete_rates(&self, after: Option<Time>) -> Option<Rates> {
        if self.first_send <= after
            || self.arrived != self.sent
            || self.arrived < MIN_ARRIVED_TO_RAISE
        {
            return None;
        }
        Rates::measure(self).filter(|r| r.matched_send.is_some())
    }

    /// 本次报告新增原包后的历史服务快照；窗口保守地从整个span首次发送算。
    fn closed_service(&self, source: ServiceSource, now: Time) -> Option<ClosedService> {
        let (first_send, last_arrived_send, last_recv) =
            (self.first_send?, self.last_arrived_send?, self.last_recv?);
        let arrived_bytes = self.received.saturating_add(self.first_size);
        (self.arrived >= MIN_ARRIVED_TO_RAISE
            && arrived_bytes >= MIN_LENGTH
            && first_send < now
            && last_arrived_send <= now)
            .then_some(ClosedService {
                source,
                arrived_bytes,
                first_send,
                last_arrived_send,
                available_at: now,
                last_recv,
            })
    }
}

/// 调速输入。上调或降速均可由单批触发，独立交付证据另由 window 计算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample {
    /// 按收包速率降低目标（字节每秒）。第二个数是这一帧被拉长了多少
    /// （收包跨度 − 发送跨度，微秒），决定这个样本有多可信（见 [`DECISIVE_STRETCH_US`]）。
    Capacity(u64, u64),
    /// 提高控制目标的候选（字节每秒）。单批受试发上限约束。
    AtLeast(u64),
    /// 探测串测得链路至少有这么快（字节每秒）：探测串长、跨度长，量得准，往上推不设上限（起步要一下推到位）。
    Probed(u64),
}

/// 同速率、同已达发送时刻时，按原始事实身份升序打破平局。
type ServiceIdentityOrder = std::cmp::Reverse<(u8, u32, Time, Time, Time, u64)>;

/// 按帧的码率控制。
#[derive(Debug, Clone)]
pub struct FrameCc {
    profile: Profile,
    path: Option<path::Path>,
    min_bps: u64,
    max_bps: u64,
    /// 可用容量的估计（比特每秒）。
    capacity_bps: u64,
    /// 统一事实的两个有界槽：较强历史服务与较新弱服务；不是完整历史前沿或另一容量后验。
    support: Option<ClosedService>,
    recent_lower: Option<ClosedService>,
    /// 连着几个容量样本明显低于估计（连着 [`JUMP_AFTER`] 个才直接降到样本，之前照常平滑：单帧的抖动不来回大降）。
    descent: Descent,
    allocation: Allocation,
    /// 估计背后有几次测量（容量样本、下界样本、探测都算）：容量样本按 max(λ, 1/次数) 平滑（照 NDTC），
    /// 起步时第一个样本直接用，估计很快落到实际值；估计已经有很多次测量撑着时，单个样本只按 λ 平滑。
    ///
    /// 以前只数容量样本：局域网复刻（种子 10）前 40 秒全是下界样本，估计 30 Mbps；第 40 秒别人的 TCP 把一个
    /// 4 KB 的小帧拉长到 45 ms，这是“第一个容量样本”，被直接采用，容量 30 Mbps → 734 kbps（会话中途用了起步规则）。
    samples: u64,
    frames: BTreeMap<u32, Span>,
    /// 探测组（起步、静止时的探测串）：和帧一样，一组就是一次测量。探测组号不和帧号混。
    probes: BTreeMap<u32, Span>,
    /// 测完的探测组：(组号, 收包速率 bps)，等发送端取走（起步探测据此判断要不要接着往上探）。
    probe_results: Vec<(u32, u64)>,
    /// 上次取走之后最大的起探候选（bps，见 [`RateEstimator::take_frame_bound`]）。
    frame_bound: Option<u64>,
    /// 保留原始样本的身份，不受取走测量日志或本报告最大下界影响。
    observed: Option<FrameObservation>,
    preceding: Option<FrameObservation>,
    /// 当前这一帧的节奏倍数（‰）。
    pace_permille: u64,
    newest_frame: Option<u32>,
    /// H.264 像素预算按抖动修正交付下界，试发和探测仍用原始测量。
    guard_delivery: bool,
    guard_bursts: bool,
    link_evidence: bool,
    confirm_batches: bool,
    service: service::Service,
    paired: corroboration::Corroboration,
    proof_after: Option<Time>,
    last_departure: Option<Time>,
    /// 路径的抖动（微秒，见 [`Self::track_jitter`]）。
    jitter_us: u64,
    /// 上一个测完的帧最早发出的包的（发出时刻, 到达时刻）。
    last_start: Option<(Time, Time)>,
    /// 量过几次抖动（头几次权重大，见 [`JITTER_GAIN_DIV`]）。
    jitter_samples: u64,
    rng: u64,
    notes: Vec<String>,
    /// 测完的帧和探测组，等会话取走写进记录（见 [`RateEstimator::take_measures`]）；只观察，不影响任何决定。
    measures: Vec<FrameMeasure>,
}

impl FrameCc {
    /// 从 `start_bps` 起步。
    #[must_use]
    pub fn new(profile: Profile, start_bps: u64, min_bps: u64, max_bps: u64) -> Self {
        Self {
            profile,
            path: None,
            min_bps,
            max_bps,
            capacity_bps: start_bps.clamp(min_bps, max_bps),
            support: None,
            recent_lower: None,
            descent: Descent::default(),
            allocation: Allocation::default(),
            samples: 0,
            frames: BTreeMap::new(),
            probes: BTreeMap::new(),
            probe_results: Vec::new(),
            frame_bound: None,
            observed: None,
            preceding: None,
            pace_permille: PACE_PERMILLE.1,
            newest_frame: None,
            guard_delivery: false,
            guard_bursts: false,
            link_evidence: false,
            confirm_batches: false,
            service: service::Service::default(),
            paired: corroboration::Corroboration::Unknown,
            proof_after: None,
            last_departure: None,
            jitter_us: 0,
            last_start: None,
            jitter_samples: 0,
            rng: 0x9E37_79B9_7F4A_7C15,
            notes: Vec::new(),
            measures: Vec::new(),
        }
    }

    pub(crate) fn for_h264_stream(mut self, on: bool) -> Self {
        self.guard_delivery = on;
        self.guard_bursts = on && cfg!(feature = "h264-burst-guard");
        self.confirm_batches = on && cfg!(feature = "h264-batch-confidence");
        self.link_evidence = on && cfg!(feature = "h264-link-service");
        self
    }

    /// 路径的抖动（微秒）：相邻两帧最早发出的包的传输时间（到达 − 发出，两边时钟不同，只用差值）之差的绝对值，
    /// 按 RFC 3550 A.8 的到达间隔抖动平滑。用每帧最早发出的包：它不排在这一帧自己的包后面，量的是路径本身的抖动，
    /// 不是这一帧自己造成的排队（码率是容量的七成，帧和帧之间队列排得空）。
    #[must_use]
    pub const fn jitter_us(&self) -> u64 {
        self.jitter_us
    }

    fn track_jitter(&mut self, span: &Span) {
        let Some((send, Some(recv))) = span.lead else {
            return;
        };
        if let Some((send0, recv0)) = self.last_start {
            // |(recv − send) − (recv0 − send0)|，移项后两边都是加法，不做有符号减法
            let d = recv
                .micros()
                .saturating_add(send0.micros())
                .abs_diff(recv0.micros().saturating_add(send.micros()));
            self.jitter_samples = self.jitter_samples.saturating_add(1);
            let div = JITTER_GAIN_DIV.min(self.jitter_samples);
            let j = self.jitter_us;
            self.jitter_us = if d >= j {
                j.saturating_add((d - j) / div)
            } else {
                j - (j - d) / div
            };
        }
        self.last_start = Some((send, recv));
    }

    /// 可用容量的估计（比特每秒）；码率是它的 [`UTIL_PERMILLE`]。
    #[must_use]
    pub const fn capacity_bps(&self) -> u64 {
        self.capacity_bps
    }

    /// 一帧测完：按结果调整估计。
    pub fn on_sample(&mut self, sample: Sample) {
        self.adjust(sample, Timing::Independent, None, None);
    }

    fn adjust(
        &mut self,
        sample: Sample,
        timing: Timing,
        at: Option<Time>,
        observation: Option<FrameObservation>,
    ) {
        self.allocation.accept(sample);
        let before = self.capacity_bps;
        self.samples = self.samples.saturating_add(1);
        match sample {
            Sample::AtLeast(bytes_per_s) => {
                let bps = bytes_per_s.saturating_mul(8);
                // 一次最多往上推 [`RAISE_MAX_PERMILLE`]：节奏器一批发完、到达挤在一起的帧量得偏快，推太猛会来回振荡
                let ceiling = self.capacity_bps.saturating_mul(RAISE_MAX_PERMILLE) / 1000;
                self.capacity_bps = self.capacity_bps.max(bps.min(ceiling));
                self.descent.restart(
                    (timing == Timing::Compressed && self.capacity_bps.min(self.max_bps) > before)
                        .then_some(before),
                );
            }
            Sample::Probed(bytes_per_s) => {
                self.capacity_bps = self.capacity_bps.max(bytes_per_s.saturating_mul(8));
                self.descent.restart(None);
            }
            Sample::Capacity(bytes_per_s, stretch_us) => {
                let bps = bytes_per_s.saturating_mul(8);
                self.capacity_bps =
                    self.descent
                        .update(before, bps, stretch_us, self.samples, timing, at);
            }
        }
        self.capacity_bps = self.capacity_bps.clamp(self.min_bps, self.max_bps);
        if self.capacity_bps != before {
            let evidence = observation.map(|s| s.kind);
            self.notes.push(format!(
                "容量 {} → {} kbps：{}",
                before / 1000,
                self.capacity_bps / 1000,
                match sample {
                    Sample::AtLeast(b) => window::trial_note(b, observation),
                    Sample::Capacity(b, 0) if self.path.is_some() => format!(
                        "连续丢失且交付未增（{} kbps），按实际交付收紧容量",
                        b.saturating_mul(8) / 1000
                    ),
                    Sample::Capacity(b, stretch) if evidence != Some(FrameEvidence::Capacity) =>
                        format!(
                            "接收侧降速（{} kbps，拉长 {} ms），未证实独立容量",
                            b * 8 / 1000,
                            stretch / 1000
                        ),
                    Sample::Capacity(b, stretch) => format!(
                        "一帧收得比发得慢（{} kbps，拉长 {} ms），瓶颈在限速",
                        b * 8 / 1000,
                        stretch / 1000
                    ),
                    Sample::Probed(b) => format!("探测测得链路至少 {} kbps", b * 8 / 1000),
                }
            ));
        }
    }

    /// 一帧的记录齐了：算出测量结果；太小、只有一个包、或者没收到的不算。和当前估计比：
    /// - 收包速率高过估计，允许在控制上限内试发。成批到达可能虚高，只有独立原片窗口可证明下界。
    /// - 收包速率明显低于估计（不到 [`DROP_PERMILLE`]），而且控制上限不低于估计、收包跨度够长、
    ///   被拉长的部分超过路径抖动能解释的（[`JITTER_TIMES`]）：瓶颈在限速，容量样本。有包没到的帧照样算：
    ///   拥塞时队列满了丢包，到了的包按瓶颈的速率到达。试过“有包没到就不算”（为了仿真蜂窝链路乱序造成的假丢包），
    ///   130–200 kbps 的 ms-02683 上队列溢出的帧全被跳过，估计降不下来（码率中位 198 → 342 kbps，排队丢包每场 27 → 77）；
    ///   假丢包是量尺的毛病（真实链路按顺序交付，见 `sim::Link::cellular`），修了量尺；
    /// - 介于两者之间：抖动把跨度拉长了一点，说明不了什么，不算。
    ///
    /// 按路径控制时，只有新鲜、无丢失、具备真实发送跨度的原片或探测才能提高持续容量。
    fn classify(&mut self, span: &Span) -> Result<Sample, UnusedWhy> {
        let Some(rates) = Rates::measure(span) else {
            return Err(Self::why_unrated(span));
        };
        let limit = if self.path.is_some() {
            rates.offered.unwrap_or(span.trial_limit)
        } else {
            Self::control_limit(span, rates)
        };
        #[cfg(feature = "network-trace")]
        diag::event("framecc.window", TraceKey::None, || {
            format!(
                "send_us={} recv_us={} received_Bps={} offered_Bps={:?} full_span_Bps={:?} matched_send_Bps={:?} \
                    arrived={} sent={} estimate_bps={} min_arrived={} min_recv_us={} jitter_us={} \
                    jitter_times={} drop_permille={} control_limit_Bps={}",
                rates.send_us,
                rates.recv_us,
                rates.received,
                rates.offered,
                rates.over_full_span,
                rates.matched_send,
                span.arrived,
                span.sent,
                self.capacity_bps,
                MIN_ARRIVED_TO_RAISE,
                MIN_SPAN_US,
                self.jitter_us,
                JITTER_TIMES,
                DROP_PERMILLE,
                limit,
            )
        });
        let rate = rates.received;
        let recv = rates.recv_us;
        let estimate = self.capacity_bps / 8;
        let stretched = rates.stretch() >= self.jitter_us.saturating_mul(JITTER_TIMES)
            // 有丢失时，单个时钟量化误差不能证明正向排队增长。
            && (self.path.is_none() || rates.stretch() >= crate::cc::report::DELTA_UNIT_US);
        let stalled = self
            .path
            .as_mut()
            .is_some_and(|path| path.loss_stall(span, rates, estimate));
        // 发端自限时保留真实下界。到达压缩不能把它伪装成增长，也不能打断连续降速。
        if self.path.is_some()
            && rates
                .offered
                .is_some_and(|sent| sent < estimate || (sent == estimate && rate >= estimate))
        {
            return Err(UnusedWhy::SentSlow);
        }
        if rate > estimate {
            if span.arrived < MIN_ARRIVED_TO_RAISE {
                return Err(UnusedWhy::TooFew);
            }
            if self.path.is_some() {
                if span.first_send <= self.proof_after || span.lost != 0 {
                    return Err(UnusedWhy::Expired);
                }
                if rates.matched_send.is_none() {
                    return Err(UnusedWhy::ShortSpan);
                }
            }
            Ok(Sample::AtLeast(rate.min(limit)))
        } else if recv >= MIN_SPAN_US
            && (stalled || stretched)
            && rate.saturating_mul(1000) < estimate.saturating_mul(DROP_PERMILLE)
            && limit >= estimate
        {
            Ok(Sample::Capacity(rate, rates.stretch()))
        } else if rate.saturating_mul(1000) >= estimate.saturating_mul(DROP_PERMILLE) {
            Err(UnusedWhy::Band)
        } else if recv < MIN_SPAN_US {
            Err(UnusedWhy::ShortSpan)
        } else if !stretched {
            Err(UnusedWhy::Jitter)
        } else {
            Err(UnusedWhy::SentSlow)
        }
    }

    /// [`Rates::measure`] 算不出来的原因：包太少或字节太少，还是量不出（没有包到、只到一个、到达时刻都相同）。
    fn why_unrated(span: &Span) -> UnusedWhy {
        let length = span.received.saturating_add(span.first_size);
        if span.sent < 2 {
            UnusedWhy::TooSmall
        } else if span.last_recv.is_none() {
            UnusedWhy::NotMeasurable
        } else if length < MIN_LENGTH {
            UnusedWhy::TooSmall
        } else {
            UnusedWhy::NotMeasurable
        }
    }

    /// 一帧或一个探测组的测量记录（只观察）：`cap_before` 是处理之前的容量估计，`jitter_us` 是对账时的路径抖动。
    fn note_measure(
        &mut self,
        now: Time,
        probe: bool,
        id: u32,
        span: &Span,
        outcome: (MeasureVerdict, u64, u64),
        before: (u64, u64),
    ) {
        if self.measures.len() >= MEASURES_MAX {
            return;
        }
        let (verdict, sample_bps, stretch_us) = outcome;
        let (capacity_before_bps, jitter_us) = before;
        self.measures.push(FrameMeasure {
            at: now,
            probe,
            id,
            sent: span.sent,
            arrived: span.arrived,
            lost: span.lost,
            bytes: span.sent_bytes,
            first_send: span.first_send,
            last_send: span.last_send,
            first_recv: span.first_recv,
            last_recv: span.last_recv,
            dispatch_bps: span.dispatch_bps,
            observation: self
                .observed
                .filter(|s| !probe && s.frame == id && s.available_at == now),
            trial_limit_bytes_per_s: (!probe).then_some(span.trial_limit),
            matched_send_bps: Rates::measure(span)
                .and_then(|r| r.matched_send)
                .map(|r| r.saturating_mul(8)),
            jitter_us,
            verdict,
            sample_bps,
            stretch_us,
            capacity_before_bps,
            capacity_after_bps: self.capacity_bps,
            rate_after_bps: self.rate_bps(),
        });
    }

    /// 一帧或一个探测组的记录放得太久、报告一直没凑齐，被丢掉：也记一条，别让它凭空消失。
    fn note_expired(&mut self, now: Time, probe: bool, id: u32, span: &Span) {
        let before = (self.capacity_bps, self.jitter_us);
        let outcome = (MeasureVerdict::Unused(UnusedWhy::Expired), 0, 0);
        self.note_measure(now, probe, id, span, outcome, before);
    }

    /// 测量结果换成记录里的（结论，样本值 bps，拉长微秒）：没用上的样本值是量到的收包速率，量不出为 0。
    fn outcome_of(
        result: Result<Sample, UnusedWhy>,
        span: &Span,
        probe: bool,
    ) -> (MeasureVerdict, u64, u64) {
        match result {
            Ok(Sample::AtLeast(b)) if probe => (MeasureVerdict::Probed, b.saturating_mul(8), 0),
            Ok(Sample::AtLeast(b)) => (MeasureVerdict::AtLeast, b.saturating_mul(8), 0),
            Ok(Sample::Probed(b)) => (MeasureVerdict::Probed, b.saturating_mul(8), 0),
            Ok(Sample::Capacity(b, stretch)) => {
                (MeasureVerdict::Capacity, b.saturating_mul(8), stretch)
            }
            Err(why) => {
                let (rate, stretch) =
                    Rates::measure(span).map_or((0, 0), |r| (r.received, r.stretch()));
                (MeasureVerdict::Unused(why), rate.saturating_mul(8), stretch)
            }
        }
    }

    /// 跨批次可按实测约束调速。单批只有到达速率，允许在试发上限内探索。
    /// 这个上限不参与计算交付证据，也不会回写已出队的节奏。
    fn control_limit(span: &Span, rates: Rates) -> u64 {
        match rates.over_full_span {
            Some(measured) => measured,
            None => span.trial_limit,
        }
    }

    /// 仅授权尝试探测。能否用于像素预算由同一原片的独立证据决定。
    fn bound(span: &Span) -> Option<u64> {
        let rates = Rates::measure(span)?;
        (span.arrived >= MIN_ARRIVED_TO_RAISE).then(|| {
            rates
                .received
                .min(Self::control_limit(span, rates))
                .saturating_mul(8)
        })
    }

    fn remember_frame(&mut self, observed: Option<FrameObservation>) {
        let Some(current) = observed else {
            return;
        };
        // 只发布按本地发送顺序更新的原片证据。
        if self
            .observed
            .is_none_or(|old| (old.sent_at, old.frame) < (current.sent_at, current.frame))
        {
            self.preceding = self.observed.replace(current);
        }
    }

    fn service_key(service: &ClosedService) -> (u128, Time, ServiceIdentityOrder) {
        let (kind, id) = match service.source {
            ServiceSource::Frame(id) => (0, id),
            ServiceSource::Probe(id) => (1, id),
        };
        (
            service.delivered_bps(),
            service.last_arrived_send,
            std::cmp::Reverse((
                kind,
                id,
                service.first_send,
                service.available_at,
                service.last_recv,
                service.arrived_bytes,
            )),
        )
    }

    fn remember_service(&mut self, next: ClosedService) {
        // 同一份报告的逐包快照合成一次事实，不能把中间快照占作第二个历史槽。
        let prior =
            |s: ClosedService| s.source != next.source || s.available_at != next.available_at;
        let facts = [
            self.support.filter(|s| prior(*s)),
            self.recent_lower.filter(|s| prior(*s)),
            Some(next),
        ];
        let strongest = facts.into_iter().flatten().max_by_key(Self::service_key);
        self.support = strongest;
        self.recent_lower = facts
            .into_iter()
            .flatten()
            .filter(|s| Some(*s) != strongest)
            .max_by_key(|s| (s.last_arrived_send, Self::service_key(s)));
    }

    /// 探测组：包都对上了、最后一个包发出去已经 [`PROBE_SETTLE_US`]（这一组不会再有包）就测完。
    /// 收到报告时和定时（[`RateEstimator::on_tick`]）都查：只在报告里查的话，最后一份报告比“最后一个包之后
    /// 30 ms”早到时，这一组要等下一份报告才测完；可探测时不出帧，接收端没有新包就不发反馈，结果一直等到
    /// 起步探测到时间、恢复出帧才出来（局域网复刻种子 10：结果和截止同一毫秒到，起步探测只探了一组）。
    fn ready_probes(&self, now: Time) -> Vec<(Option<Time>, u32)> {
        self.probes
            .iter()
            .filter(|(_, s)| {
                s.resolved >= s.sent && s.last_send.is_some_and(|t| now.since(t) >= PROBE_SETTLE_US)
            })
            .map(|(&id, span)| (span.last_send, id))
            .collect()
    }

    fn finish_probe(&mut self, now: Time, id: u32) {
        if let Some(span) = self.probes.remove(&id) {
            self.finish_train(now, id, &span);
        }
    }

    fn finish_train(&mut self, now: Time, id: u32, span: &Span) {
        if !self.accept_window(now, span) {
            self.note_expired(now, true, id, span);
            return;
        }
        let result = self.classify(span);
        // 即使没有提速，也要让发送端结算低速组。新控制只报告新鲜完整、
        // 收发两端都有时钟跨度的组，避免按压缩的到达时间续探。
        let probe_bps = if self.path.is_some() {
            span.complete_rates(self.proof_after).and_then(|r| {
                r.matched_send
                    .map(|sent| r.received.min(sent).saturating_mul(8))
            })
        } else {
            span.last_recv
                .zip(span.first_recv)
                .filter(|_| span.received > 0)
                .and_then(|(l, f)| {
                    span.received
                        .saturating_mul(8_000_000)
                        .checked_div(l.since(f))
                })
        };
        let before = (self.capacity_bps, self.jitter_us);
        // 探测串量得准：收得比估计快时直接推上去（不受一次 1.5 倍的限制）
        match result {
            Ok(Sample::AtLeast(b)) => {
                if self.guard_delivery && span.first_send > self.proof_after {
                    self.paired.probe(
                        now,
                        corroboration::consistent(
                            now,
                            self.proof_after,
                            self.preceding,
                            self.observed,
                        ),
                        span,
                        self.jitter_us,
                        b,
                    );
                }
                self.on_sample(Sample::Probed(b));
            }
            Ok(other) => {
                self.suspend_growth(now);
                self.on_sample(other);
            }
            Err(_) => {}
        }
        if let Some(bps) = probe_bps {
            self.probe_results.push((id, bps));
        }
        let outcome = Self::outcome_of(result, span, true);
        self.note_measure(now, true, id, span, outcome, before);
    }

    /// 按提交顺序淘汰过期的组。改变试发资格不改变原有记账顺序。
    fn prune_spans(&mut self, now: Time, probe: bool) {
        loop {
            let spans = if probe {
                &mut self.probes
            } else {
                &mut self.frames
            };
            let last = spans
                .first_key_value()
                .and_then(|(_, oldest)| oldest.last_send);
            if last.is_none_or(|at| now.since(at) <= KEEP_US) {
                break;
            }
            if let Some((id, span)) = spans.pop_first() {
                self.note_expired(now, probe, id, &span);
            }
        }
    }

    fn next_pace(&mut self) {
        // xorshift：只要在范围里分散开，不需要好的随机数
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let (lo, hi) = PACE_PERMILLE;
        self.pace_permille = lo.saturating_add(self.rng % (hi - lo + 1));
    }
}

impl RateEstimator for FrameCc {
    fn name(&self) -> &'static str {
        "frame-v1"
    }

    fn rate_bps(&self) -> u64 {
        self.allocation.encoding(self.evidence_bps(), None)
    }

    fn encoding_bps_at(&self, now: Time) -> u64 {
        self.allocation.encoding(self.evidence_bps(), Some(now))
    }

    fn at_capacity_ceiling(&self) -> bool {
        self.capacity_bps == self.max_bps
    }

    fn evidence_bps(&self) -> u64 {
        self.target_for(self.capacity_bps)
    }

    fn closed_service(&self, now: Time, max_age_us: u64) -> Option<ClosedService> {
        [self.support, self.recent_lower]
            .into_iter()
            .flatten()
            .filter(|s| {
                s.available_at <= now
                    && s.first_send < s.available_at
                    && s.last_arrived_send <= now
                    && now.since(s.last_arrived_send) <= max_age_us
            })
            .max_by_key(Self::service_key)
    }

    fn profile(&self) -> &Profile {
        &self.profile
    }

    fn set_profile(&mut self, profile: Profile) {
        self.profile = profile;
    }

    fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    fn on_sent(&mut self, now: Time, packet: &SentPacket) {
        self.on_dispatch(now, packet, None);
    }

    fn on_dispatch(&mut self, now: Time, packet: &SentPacket, dispatch_bps: Option<u64>) {
        self.allocation.expire(now);
        let previous = self.last_departure.replace(now);
        if let PacketKind::Probe(id) = packet.kind {
            self.probes
                .entry(id)
                .or_default()
                .sent_at(now, u64::MAX, packet.size);
            self.prune_spans(now, true);
            return;
        }
        let (PacketKind::Media, Some(frame)) = (packet.kind, packet.frame) else {
            return;
        };
        if self.newest_frame.is_none_or(|n| frame > n) {
            self.newest_frame = Some(frame);
            self.next_pace();
            // 还没有任何测量（会话开头）：按最快的节奏发。链路比估计宽多少，只有发得比估计快才量得出来：
            // 起步探测要一帧证明链路是起步码率的 2 倍（见 `media::START_PROBE_GATE_PERMILLE`），码率是容量的 70%，
            // 节奏低于 1.4 倍时链路再宽也证明不了（局域网复刻种子 10：25 Mbps 的 Wi-Fi 上没做起步探测）
            if self.samples == 0 {
                self.pace_permille = PACE_PERMILLE.1;
            }
        }
        let trial_limit = self
            .paired
            .trial(now, self.pacing_rate() / 8, self.capacity_bps / 8);
        let span = self.frames.entry(frame).or_default();
        if span.sent == 0 {
            span.dispatch_bps = dispatch_bps;
            #[cfg(feature = "network-trace")]
            diag::event("framecc.first_release", TraceKey::Frame(frame), || {
                format!(
                    "dispatch_bps={dispatch_bps:?} trial_limit_Bps={trial_limit} pace_permille={} \
                        estimate_bps={}",
                    self.pace_permille, self.capacity_bps,
                )
            });

            span.prior_gap_us = previous.map(|t| now.since(t));
        }
        if self.link_evidence && self.path.is_none() {
            span.sequence.get_or_insert((packet.seq, packet.seq)).1 = packet.seq;
        }
        span.sent_at(now, trial_limit, packet.size);
        // 太旧的记录丢掉（报告丢了的那几帧）
        self.prune_spans(now, false);
    }

    fn on_measured_parity(&mut self, frame: u32) {
        if let Some(span) = self.frames.get_mut(&frame) {
            span.measured_parity = true;
        }
    }

    fn on_frame_input(&mut self, frame: u32, input: FrameInput) {
        if let Some(span) = self.frames.get_mut(&frame) {
            span.input = input;
        }
    }

    fn on_frame_packet_count(&mut self, frame: u32, total: std::num::NonZeroU32) {
        // 总数信息只能附在已实际发出过包的 span 上；不能预先创建在途/测量状态。
        if let Some(span) = self.frames.get_mut(&frame) {
            span.known_total.get_or_insert(total);
        }
    }

    fn reconcile_report(&mut self, now: Time, packets: &[PacketResult], rtt_us: u64) {
        for p in packets {
            let (source, span) = match (p.sent.kind, p.sent.frame) {
                (PacketKind::Probe(id), _) => (ServiceSource::Probe(id), self.probes.get_mut(&id)),
                (PacketKind::Media, Some(id)) => {
                    (ServiceSource::Frame(id), self.frames.get_mut(&id))
                }
                _ => continue,
            };
            if let Some(span) = span {
                span.excluded = true;
                // 先前一份可采信的回报可能已经发布了本窗口的前缀。
                // 拒绝后半段时也必须撤回同一来源，保留其他窗口。
                self.support.take_if(|s| s.source == source);
                self.recent_lower.take_if(|s| s.source == source);
            }
        }
        // 仍用原始包号清算。既不推反馈时钟，也不把拒用区间的校验当作新证据。
        let closed = self.collect_ranges(now, packets, false);
        self.apply_frames(closed, rtt_us);
    }

    fn on_report(&mut self, now: Time, packets: &[PacketResult], rtt_us: u64) {
        self.allocation.expire(now);
        let changed_at = self.path.and_then(|p| p.changed_at);
        if packets
            .iter()
            .any(|p| p.recv_time.is_none() && Some(p.sent.send_time) > changed_at)
        {
            self.invalidate_proof(now);
        }
        if self.link_evidence && self.path.is_none() {
            self.service.observe(now, packets);
        }
        let closed = self.collect_report(now, packets);
        self.apply_frames(closed, rtt_us);
        // 跨路包仍须关闭原有窗口，但它们的反馈周期不属于新路。
        if changed_at.is_none_or(|at| {
            packets.iter().all(|p| p.sent.send_time > at)
                && packets.iter().any(|p| p.recv_time.is_some())
        }) {
            self.allocation.reported(now);
        }
    }

    fn take_probe_result(&mut self) -> Option<(u32, u64)> {
        self.probe_results.pop()
    }

    fn take_measures(&mut self) -> Vec<FrameMeasure> {
        std::mem::take(&mut self.measures)
    }

    fn on_tick(&mut self, now: Time) {
        self.allocation.expire(now);
        self.apply_frames(
            ClosedFrames {
                at: now,
                spans: Vec::new(),
            },
            0,
        );
    }

    fn set_path_control(&mut self, enabled: bool) {
        if enabled {
            self.path
                .get_or_insert_with(|| path::Path::new(self.capacity_bps, None));
        } else {
            self.path = None;
        }
    }

    fn suspend_growth(&mut self, now: Time) {
        if self.path.is_some() {
            self.invalidate_proof(now);
        }
    }

    fn reset_delivery_proof(&mut self, now: Time) {
        self.change_path(now);
    }

    fn confirmed_delivery(&self, now: Time) -> bool {
        self.paired.current(now)
    }

    fn frame_observation(&self) -> Option<FrameObservation> {
        self.observed
    }

    fn partial_probe_bound(&self, frame: u32, min_span_us: u64) -> Option<u64> {
        let span = self.frames.get(&frame)?;
        // 只允许中间缺报。切路、明确丢失或没有覆盖首尾的独立窗口均不探。
        // 沿用整帧的较慢一侧，分子仍只算已确认原片且扣掉第一片。
        if span.excluded
            || span.first_send <= self.proof_after
            || self.path.is_some_and(|path| !path.newer(span.last_send))
            || span.sent != span.known_total?.get()
            || span.first_arrived_send != span.first_send
            || span.last_arrived_send != span.last_send
            || span.last_send?.since(span.first_send?) < min_span_us
            || span.last_recv?.since(span.first_recv?) < min_span_us
        {
            return None;
        }
        Self::bound(span)
    }

    fn take_frame_bound(&mut self) -> Option<u64> {
        self.frame_bound.take()
    }

    fn wants_idle_probe(&self) -> bool {
        // 起步探测、静止时的探测串都要：起步时估计还小、帧也小，测不出链路多宽；静止时没有帧，链路变了不知道。
        // 结果不靠接收端算的包串速率（到达报告格式里没有），按到达报告自己测（见 `probes`）。
        true
    }

    fn pacing_bps(&self) -> Option<u64> {
        Some(self.pacing_rate())
    }

    fn repair_pacing_bps(&self, now: Time) -> Option<u64> {
        self.allocation.repair_bps(now)
    }

    fn on_start_probe(&mut self, _now: Time, capacity_bps: u64) {
        // 起步探测测得的是下界
        self.on_sample(Sample::Probed(capacity_bps / 8));
    }

    fn state_line(&self) -> Option<String> {
        Some(format!(
            "frame-v1 容量 {} kbps，节奏 {}‰，抖动 {} ms",
            self.capacity_bps / 1000,
            self.pace_permille,
            self.jitter_us / 1000
        ))
    }
}

/// 同一份报告处理完后可以结算的原帧。保留结算时刻和帧序，交给控制器一次。
#[must_use]
struct ClosedFrames {
    at: Time,
    spans: Vec<(u32, Span)>,
}

impl FrameCc {
    /// 只归集逐包结论、历史服务和已测完的帧。尚未用样本更新控制状态。
    fn collect_report(&mut self, now: Time, packets: &[PacketResult]) -> ClosedFrames {
        self.collect_ranges(now, packets, true)
    }

    fn collect_ranges(
        &mut self,
        now: Time,
        packets: &[PacketResult],
        measured: bool,
    ) -> ClosedFrames {
        for p in packets {
            let source_span = match (p.sent.kind, p.sent.frame) {
                (PacketKind::Probe(id), _) => self
                    .probes
                    .get_mut(&id)
                    .map(|s| (ServiceSource::Probe(id), s)),
                (PacketKind::Media, Some(frame)) => self
                    .frames
                    .get_mut(&frame)
                    .map(|s| (ServiceSource::Frame(frame), s)),
                (PacketKind::Media | PacketKind::Retransmit, _) => None,
            };
            let Some((source, span)) = source_span else {
                continue;
            };
            // packets已经由SentHistory.resolve去重；未报告的新发送、空报告、loss均不新增服务。
            span.record(p.sent.send_time, p.recv_time, u64::from(p.sent.size));
            if span.excluded
                || self.path.is_some_and(|path| {
                    span.first_send <= self.proof_after || !path.fresh(now, span.last_arrived_send)
                })
            {
                continue;
            }
            let service = p.recv_time.and_then(|_| span.closed_service(source, now));
            if let Some(service) = service {
                self.remember_service(service);
            }
        }
        if measured && self.path.is_some_and(|p| self.capacity_bps < p.start_bps) {
            small::observe_parity(&mut self.frames, packets);
        }
        // 已知原始分片总数时，必须全部实际发出且逐包有了结论，才结束这一帧。
        // 没有总数的旧调用仍等之后的帧开始发，不能把已发前缀当成完整一帧。
        // 要扫全部在记的帧，不能只看这份报告里出现的帧：局域网上一帧的报告在下一帧发出之前就到了
        // （这时“之后的帧已经开始发”还不成立），这一帧之后再没有包被报告，只按报告里的帧找就永远测不到它——
        // 局域网上容量一直停在起步值（办公场景 tile 编码 5/5 次停下后不到 0.5 秒清晰失败）。
        let newest = self.newest_frame;
        let done: Vec<u32> = self
            .frames
            .iter()
            .filter(|(&frame, s)| {
                s.resolved >= s.sent
                    && match s.known_total {
                        Some(total) => s.sent == total.get(),
                        None => newest.is_some_and(|n| n > frame),
                    }
            })
            .map(|(&frame, _)| frame)
            .collect();
        let spans: Vec<(u32, Span)> = done
            .into_iter()
            .filter_map(|frame| self.frames.remove(&frame).map(|span| (frame, span)))
            .collect();
        ClosedFrames { at: now, spans }
    }

    // 单批发送没有可测的发送速率。若接收跨度也在当前抖动范围内，
    // 计划节奏不能充当链路容量下界。真实降速信号和专用探测单独处理。
    fn classify_frame(&mut self, span: &Span, rtt_us: u64) -> Result<Sample, UnusedWhy> {
        let sample = self.classify(span)?;
        let resumed = rtt_us != 0 && span.prior_gap_us.is_some_and(|gap| gap >= rtt_us);
        if self.guard_bursts
            && span.input == FrameInput::Changed
            && resumed
            && matches!(sample, Sample::AtLeast(_))
        {
            if let Some(rates) = Rates::measure(span) {
                if rates.over_full_span.is_none()
                    && rates.recv_us <= self.jitter_us.saturating_mul(JITTER_TIMES)
                {
                    return Err(UnusedWhy::Jitter);
                }
            }
        }
        Ok(sample)
    }

    fn pacing_rate(&self) -> u64 {
        self.capacity_bps.saturating_mul(self.pace_permille) / 1000
    }

    fn target_for(&self, capacity: u64) -> u64 {
        (capacity.saturating_mul(UTIL_PERMILLE) / 1000).max(self.min_bps)
    }

    fn short_term_usage(
        &self,
        span: &Span,
        previous: u64,
        prior: Option<FrameObservation>,
    ) -> Option<Usage> {
        if !self.descent.direct() {
            return None;
        }
        if self.link_evidence {
            if let Some(delivered) = self.service.delivery_bps(span) {
                let floor = delivered.min(previous);
                return (floor > self.pacing_rate()).then_some(Usage::Drain(floor));
            }
        }
        if span.input == FrameInput::ChangedAfterExpiry {
            // 现有目标超出实际节奏才有缺口。逐帧随机抽到慢节奏，不能单独证明
            // 跳过峰值也必然超载。只有整个节奏范围都容不下旧目标，才排除补偿。
            let without_peak = self.descent.without_peak(span.first_send)?;
            let ceiling = self.capacity_bps.saturating_mul(PACE_PERMILLE.1) / 1000;
            if self.target_for(without_peak) > ceiling
                || self.target_for(previous) <= self.pacing_rate()
            {
                return None;
            }
            // 仅靠最后一个低样本反弹，可能连新的基准目标都无法持续交付。
            // 只在更早交网的另一帧也测到这份基础交付时，才暂借编码余量。
            let supported = prior.is_some_and(|old| {
                matches!(
                    old.kind,
                    FrameEvidence::Capacity | FrameEvidence::ReceiverOnly
                ) && span.first_send.is_some_and(|sent| old.sent_at < sent)
                    && old.bps >= self.evidence_bps()
            });
            return supported.then_some(Usage::Encoding(self.capacity_bps));
        }
        None
    }

    fn apply_frame(&mut self, now: Time, frame: u32, span: &Span, sample: Sample, rtt_us: u64) {
        let previous = self.capacity_bps;
        let timing = if self.confirm_batches {
            Timing::of(span, self.jitter_us)
        } else {
            Timing::Independent
        };
        let prior = self.observed;
        // 只使用本帧到达前已有的抖动，不能用本帧自己修正自己的可信度。
        let uncertainty_us = if self.guard_delivery {
            self.jitter_us.saturating_mul(JITTER_TIMES)
        } else {
            0
        };
        let observed = window::observation(span, frame, now, sample, uncertainty_us);
        if matches!(sample, Sample::Capacity(..)) {
            self.suspend_growth(now);
        }
        self.remember_frame(observed);
        self.adjust(sample, timing, Some(now), observed);
        // 新路径控制只发布可持续目标。短时排空由发送端按实际额度结算。
        if self.path.is_some() {
            return;
        }
        self.allocation.observe_in_flight(now, span.last_send);
        if let Some(usage) = self.short_term_usage(span, previous, prior) {
            if let Some(expires) = self.allocation.grant(now, rtt_us, usage) {
                self.notes.push(format!(
                    "短期分配 frame={frame} {usage:?} target={} pace={} rtt_us={rtt_us} expires_us={}",
                    self.rate_bps(), self.pacing_rate(), expires.micros()
                ));
            }
        }
    }

    /// 分类依赖当前容量与抖动，必须在采用样本时依次做。
    fn apply_frames(&mut self, mut closed: ClosedFrames, rtt_us: u64) {
        // 用两种窗口的实际发送顺序结算。同一报告的较晚探测不能抢先覆盖原片的降速信号。
        // 对照组保留按组号先探测再按帧号结算的次序。
        let mut probes = self.ready_probes(closed.at);
        if self.path.is_some() {
            probes.sort_unstable();
            closed.spans.sort_by_key(|(_, s)| s.last_send);
        }
        let mut probes = probes.into_iter().peekable();
        for (frame, span) in closed.spans {
            while let Some((_, id)) =
                probes.next_if(|(sent, _)| self.path.is_none() || *sent < span.last_send)
            {
                self.finish_probe(closed.at, id);
            }
            #[cfg(feature = "network-trace")]
            let _sample = diag::enter("framecc.evaluate", TraceKey::Frame(frame), || {
                format!(
                    "bytes={} arrived={} lost={} rtt_us={rtt_us}",
                    span.sent_bytes, span.arrived, span.lost
                )
            });

            if !self.accept_window(closed.at, &span) {
                self.note_expired(closed.at, false, frame, &span);
                continue;
            }
            if self.path.is_none() || span.first_send > self.proof_after {
                if let Some(bound) = Self::bound(&span) {
                    self.frame_bound = Some(self.frame_bound.map_or(bound, |b| b.max(bound)));
                }
            }
            let before = (self.capacity_bps, self.jitter_us);
            self.small_delivery(closed.at, frame, &span);
            self.paired.original(closed.at, &span, self.jitter_us);
            let result = self.classify_frame(&span, rtt_us);
            if let Ok(sample) = result {
                self.apply_frame(closed.at, frame, &span, sample, rtt_us);
            } else if matches!(result, Err(UnusedWhy::SentSlow)) && self.path.is_some() {
                let observed = span.complete_rates(self.proof_after).and_then(|r| {
                    r.lower_bound(
                        &span,
                        frame,
                        closed.at,
                        self.jitter_us.saturating_mul(JITTER_TIMES),
                    )
                });
                self.remember_frame(observed);
            }
            let outcome = Self::outcome_of(result, &span, false);
            self.note_measure(closed.at, false, frame, &span, outcome, before);
            #[cfg(feature = "network-trace")]
            diag::event("framecc.result", TraceKey::Frame(frame), || {
                format!(
                    "verdict={:?} sample_bps={} stretch_us={} before_bps={} after_bps={} \
                        target_bps={} latest={:?}",
                    outcome.0,
                    outcome.1,
                    outcome.2,
                    before.0,
                    self.capacity_bps,
                    self.rate_bps(),
                    self.observed,
                )
            });

            self.track_jitter(&span);
        }
        for (_, id) in probes {
            self.finish_probe(closed.at, id);
        }
    }
}

#[cfg(test)]
pub(crate) fn paired_meter() -> FrameCc {
    media_and_probe(&[(0, 2_000), (1, 2_000)])
}

#[cfg(test)]
fn media_and_probe(frames: &[(u32, u64)]) -> FrameCc {
    let mut c =
        FrameCc::new(Profile::STABLE, 1_000_000, 100_000, 200_000_000).for_h264_stream(true);
    let media = frames.iter().map(|&(id, gap)| (Some(id), gap));
    let mut seq = 0;
    let mut start = 0;
    for (frame, gap) in media.chain([(None, 2_500)]) {
        let kind = if frame.is_some() {
            PacketKind::Media
        } else {
            PacketKind::Probe(20)
        };
        let mut report = Vec::new();
        for i in 0..8 {
            let at = Time(start + i * gap);
            let sent = SentPacket {
                seq,
                send_time: at,
                size: 1200,
                kind,
                frame,
            };
            seq += 1;
            c.on_sent(at, &sent);
            report.push(PacketResult {
                sent,
                recv_time: Some(at.plus(8_000)),
            });
        }
        if let Some(id) = frame {
            c.on_frame_packet_count(id, std::num::NonZeroU32::new(8).unwrap());
        }
        c.on_report(Time(start + 26_000), &report, 20_000);
        start += 30_000;
    }
    c.on_tick(Time(start + 20_000));
    c.take_measures();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaring_a_packet_count_does_not_create_an_unsent_span() {
        let mut c = cc();
        let total = std::num::NonZeroU32::new(3).unwrap();
        c.on_frame_packet_count(7, total);
        assert!(!c.frames.contains_key(&7), "声明总数不是实际发包");
        assert!(c.take_measures().is_empty());
    }

    #[test]
    fn a_closed_frame_is_evidence_before_it_changes_control() {
        let mut c = cc();
        let mut report = Vec::new();
        for seq in 0..3 {
            let sent = SentPacket {
                seq,
                send_time: Time(u64::from(seq) * 480),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(7),
            };
            c.on_sent(sent.send_time, &sent);
            report.push(PacketResult {
                sent,
                recv_time: Some(Time(5_000 + u64::from(seq) * 480)),
            });
        }
        c.on_frame_packet_count(7, std::num::NonZeroU32::new(3).unwrap());
        c.on_report(Time(9_000), &report[..2], 1_000);
        assert!(c.frames.contains_key(&7));

        let now = Time(10_000);
        let closed = c.collect_report(now, &report[2..]);
        assert!(!c.frames.contains_key(&7));
        assert_eq!(c.closed_service(now, 20_000).unwrap().available_at, now);
        assert_eq!(c.capacity_bps(), 2_000_000);
        assert_eq!(c.take_frame_bound(), None);
        assert_eq!(c.samples, 0);

        c.apply_frames(closed, 1_000);
        assert_eq!(c.capacity_bps(), 3_000_000);
        // 960 µs 内发完，发送速率下界受起步计划节奏 1750‰ 限制。
        assert_eq!(c.take_frame_bound(), Some(3_500_000));
        c.on_report(Time(11_000), &[], 1_000);
        assert_eq!(c.samples, 1);
    }

    // ms-05719/1，反馈 519。用合成 RTT 切分连续发包与沉默一轮的边界。
    fn after_gap(gap: u64, rtt: u64, send_gap: u64, guarded: bool) -> FrameCc {
        burst_after_gap(gap, rtt, send_gap, guarded, true)
    }

    #[test]
    fn keep_refinement_independent_of_a_resumed_input() {
        let c = burst_after_gap(549_755, 51_000, 0, true, false);
        assert_eq!(c.capacity_bps(), 13_111_992);
    }

    fn burst_after_gap(gap: u64, rtt: u64, send_gap: u64, guarded: bool, input: bool) -> FrameCc {
        let mut c = FrameCc::new(Profile::WIRELESS, 8_741_328, 100_000, 30_000_000);
        c.guard_bursts = guarded;
        c.jitter_us = 937;
        let start = 24_499_755;
        let previous = Time(start - gap);
        c.on_sent(
            previous,
            &SentPacket {
                seq: 3854,
                send_time: previous,
                size: 695,
                kind: PacketKind::Retransmit,
                frame: Some(384),
            },
        );
        let mut results = vec![];
        for (i, size) in [1194, 1194, 1194, 172].into_iter().enumerate() {
            let id = u32::try_from(i).unwrap();
            let now = Time(start + u64::from(id) * send_gap);
            let sent = SentPacket {
                seq: 3855 + id,
                send_time: now,
                size,
                kind: PacketKind::Media,
                frame: Some(385),
            };
            c.on_sent(now, &sent);
            results.push(PacketResult {
                sent,
                recv_time: Some(Time(24_528_000 + u64::from(id) * 250)),
            });
        }
        if input {
            c.on_frame_input(385, FrameInput::Changed);
        }
        c.on_frame_packet_count(385, std::num::NonZeroU32::new(4).unwrap());
        c.on_report(Time(24_565_389), &results, rtt);
        c
    }

    #[test]
    fn a_resume_burst_must_not_use_the_pacing_plan_as_a_measurement() {
        let mut c = after_gap(549_755, 51_000, 0, true);
        assert_eq!(c.capacity_bps(), 8_741_328);
        assert_eq!(c.samples, 0);
        assert_eq!(
            c.take_measures()[0].verdict,
            MeasureVerdict::Unused(UnusedWhy::Jitter)
        );
        assert_eq!(after_gap(51_000, 51_000, 0, true).capacity_bps(), 8_741_328);
    }
    #[test]
    fn continuous_delivery_and_real_send_intervals_keep_their_measurement() {
        for (gap, rtt, step, on) in [
            (50_999, 51_000, 0, true),
            (51_000, 0, 0, true),
            (51_000, 51_000, 700, true),
            (51_000, 51_000, 0, false),
        ] {
            assert!(after_gap(gap, rtt, step, on).capacity_bps() > 8_741_328);
        }
    }

    fn cc() -> FrameCc {
        FrameCc::new(Profile::STABLE, 2_000_000, 100_000, 200_000_000)
    }

    /// 发一帧：`packets` 个 1200 字节的包，发送间隔 `send_gap_us`、到达间隔 `recv_gap_us`、
    /// 第 `lost` 个包丢了（`None` 不丢）；之后发下一帧的第一个包，让这一帧测完。
    fn frame(
        c: &mut FrameCc,
        id: u32,
        packets: u32,
        send_gap_us: u64,
        recv_gap_us: u64,
        lost: Option<u32>,
    ) {
        delayed_frame(c, id, packets, send_gap_us, recv_gap_us, lost, 5_000);
    }

    /// 同 [`frame`]，第一个包路上走 `delay_us`（路径抖动让它每帧不一样）。
    fn delayed_frame(
        c: &mut FrameCc,
        id: u32,
        packets: u32,
        send_gap_us: u64,
        recv_gap_us: u64,
        lost: Option<u32>,
        delay_us: u64,
    ) {
        let t0 = u64::from(id) * 1_000_000;
        let mut results = Vec::new();
        for i in 0..packets {
            let sent = SentPacket {
                seq: id * 1000 + i,
                send_time: Time(t0 + u64::from(i) * send_gap_us),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(id),
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: (lost != Some(i))
                    .then(|| Time(t0 + delay_us + u64::from(i) * recv_gap_us)),
            });
        }
        let next = SentPacket {
            seq: id * 1000 + 999,
            send_time: Time(t0 + 500_000),
            size: 1200,
            kind: PacketKind::Media,
            // 下一帧（帧号故意隔开，不和测试里的下一帧混在一起）
            frame: Some(id + 1000),
        };
        c.on_sent(next.send_time, &next);
        c.on_report(Time(t0 + 600_000), &results, 20_000);
    }

    #[test]
    fn a_frame_received_as_fast_as_sent_raises_the_estimate_to_at_least_that() {
        let mut c = cc();
        // 1200 字节每 480 µs = 2.5 MB/s = 20 Mbps，收得一样快
        // 一次最多推到 1.5 倍（2 → 3 Mbps），连着几帧就推上去：3 → 4.5 → 6.75 → 10.1 → 15.2 → 20
        frame(&mut c, 1, 20, 480, 480, None);
        assert_eq!(c.capacity_bps(), 3_000_000);
        for id in 2..=6 {
            frame(&mut c, id, 20, 480, 480, None);
        }
        assert_eq!(c.capacity_bps(), 20_000_000);
        assert!(c.take_notes().iter().any(|n| n.contains("链路至少这么宽")));
    }

    /// 回归：局域网上一帧的到达报告在下一帧发出之前就到了。这一帧之后再没有包被报告，
    /// 要等下一帧发出、下一次报告到时扫到它才测得出来。
    #[test]
    fn a_frame_whose_report_arrives_before_the_next_frame_is_measured_by_the_next_report() {
        let mut c = cc();
        let mut results = Vec::new();
        for i in 0..20u32 {
            let sent = SentPacket {
                seq: i,
                send_time: Time(u64::from(i) * 480),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(1),
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: Some(Time(5_000 + u64::from(i) * 480)),
            });
        }
        // 报告先到：下一帧还没发，这一帧不能测（后面可能还有包）
        c.on_report(Time(20_000), &results, 1_000);
        assert_eq!(c.capacity_bps(), 2_000_000);
        // 下一帧发出，它的报告到：这一帧（报告里已经没有它的包）测完
        let next = SentPacket {
            seq: 100,
            send_time: Time(33_000),
            size: 1200,
            kind: PacketKind::Media,
            frame: Some(2),
        };
        c.on_sent(next.send_time, &next);
        c.on_report(Time(34_000), &[], 1_000);
        assert_eq!(c.capacity_bps(), 3_000_000);
    }

    /// 回归：只有两个包的帧只量到一个包间隔，收包速率比估计高也不往上推（噪声只往上累积，估计会越爬越高）；
    /// 三个包就够。
    #[test]
    fn a_two_packet_frame_does_not_raise_the_estimate() {
        let mut c = cc();
        frame(&mut c, 1, 2, 480, 480, None);
        assert_eq!(c.capacity_bps(), 2_000_000);
        frame(&mut c, 2, 3, 480, 480, None);
        assert_eq!(c.capacity_bps(), 3_000_000);
    }

    #[test]
    fn a_frame_received_slower_than_sent_gives_the_bottleneck_rate() {
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        // 发得快（20 µs 一个包），收得慢：1200 字节每 960 µs = 10 Mbps
        frame(&mut c, 1, 20, 20, 960, None);
        // 第一个容量样本直接用（起步时估计很快落到实际值）
        assert_eq!(c.capacity_bps(), 10_000_000);
        // 收得比估计快（20 Mbps）：链路至少这么宽（发送跨度 2.3 ms，量得出来：发得比收得快）
        frame(&mut c, 2, 20, 120, 480, None);
        assert_eq!(c.capacity_bps(), 15_000_000, "一次最多推到 1.5 倍");
        // 收得只比估计慢一点（12.5 Mbps，抖动）：不算
        frame(&mut c, 3, 20, 20, 750, None);
        assert_eq!(c.capacity_bps(), 15_000_000);
        // 之后明显低于估计（5 Mbps < 15 × 0.7）：前两次照常平滑，连着第三次直接降到样本
        frame(&mut c, 4, 20, 20, 1920, None);
        frame(&mut c, 5, 20, 20, 1920, None);
        assert!(c.capacity_bps() > 5_000_000, "{}", c.capacity_bps());
        frame(&mut c, 6, 20, 20, 1920, None);
        assert_eq!(c.capacity_bps(), 5_000_000);
    }

    /// 一个容量样本信多少看它被拉长了多少，不看它是第几个：估计已经有很多次测量撑着时，只拉长几十毫秒的小帧
    /// （排队抖动解释得了）按 λ 平滑；拉长 [`DECISIVE_STRETCH_US`] 以上的（链路真的变窄）直接采用。
    /// 局域网复刻里别人的 TCP 把一个小帧拉长，按“第一个样本直接用”容量 30 Mbps 一下掉到 734 kbps；
    /// e2e `real-drop` 里链路 30 → 3 Mbps 后切窗口的大帧拉长四百多毫秒，要马上降下来。
    #[test]
    fn a_capacity_sample_counts_by_how_much_the_frame_was_stretched() {
        let raised = || {
            let mut c = FrameCc::new(Profile::STABLE, 2_000_000, 100_000, 200_000_000);
            // 下界样本把估计推到 20 Mbps（480 µs 一个 1200 字节的包）
            for id in 1..=10 {
                frame(&mut c, id, 20, 480, 480, None);
            }
            assert_eq!(c.capacity_bps(), 20_000_000);
            c
        };
        // 5 个包拉长 38 ms（1 Mbps）：按 30% 平滑，不是直接降到 1 Mbps
        let mut c = raised();
        frame(&mut c, 11, 5, 20, 9_600, None);
        assert_eq!(c.capacity_bps(), 14_300_000);
        assert!(c.take_notes().iter().any(|n| n.contains("拉长 38 ms")));
        // 连着第三个低样本：链路真的变窄了，直接降到样本
        frame(&mut c, 12, 5, 20, 9_600, None);
        frame(&mut c, 13, 5, 20, 9_600, None);
        assert_eq!(c.capacity_bps(), 1_000_000);
        // 一帧拉长 99.8 ms（0.96 Mbps）：权重 499‰，20 × 0.501 + 0.96 × 0.499 ≈ 10.5 Mbps
        let mut c = raised();
        frame(&mut c, 11, 11, 20, 10_000, None);
        assert_eq!(c.capacity_bps(), 10_499_040);
        // 一帧拉长 200 ms 以上：直接采用
        let mut c = raised();
        frame(&mut c, 11, 30, 20, 9_600, None);
        assert_eq!(c.capacity_bps(), 1_000_000);
    }

    /// 抖动把小帧的收包跨度拉长，不能当“链路变窄”：路径抖动（相邻帧第一个包的传输时间差，RFC 3550）量出来以后，
    /// 拉长得不超过它的 [`JITTER_TIMES`] 倍的帧不算容量样本；拉长得远超抖动的（链路真的窄）照样算。
    #[test]
    fn a_frame_stretched_only_by_jitter_does_not_lower_the_estimate() {
        let mut c = FrameCc::new(Profile::STABLE, 8_000_000, 100_000, 200_000_000);
        // 没有抖动时：5 个包 0.6 ms 发完、12 ms 收完（2.4 Mbps，远低于 8 Mbps）是容量样本
        let mut plain = c.clone();
        frame(&mut plain, 1, 5, 150, 3_000, None);
        assert!(plain.capacity_bps() < 8_000_000);
        assert_eq!(plain.jitter_us(), 0);
        // 第一个包的路上时间每帧在 5 ms 和 25 ms 之间跳：抖动慢慢量到约 20 ms（平均绝对差）
        for id in 1..=60 {
            let delay = if id % 2 == 0 { 25_000 } else { 5_000 };
            // 一样快地收（8 Mbps 的帧）：不改估计，只量抖动
            delayed_frame(&mut c, id, 5, 1_200, 1_200, None, delay);
        }
        let jitter = c.jitter_us();
        assert!(jitter > 19_000 && jitter <= 20_000, "{jitter}");
        assert_eq!(c.capacity_bps(), 8_000_000);
        // 同样那一帧（拉长 11.4 ms，抖动的 3 倍是 60 ms）：抖动解释得了，不算
        delayed_frame(&mut c, 61, 5, 150, 3_000, None, 5_000);
        assert_eq!(c.capacity_bps(), 8_000_000);
        // 链路真的窄（一帧拉长 100 ms 以上，超过抖动能解释的）：照样是容量样本
        delayed_frame(&mut c, 62, 20, 150, 6_000, None, 5_000);
        assert!(c.capacity_bps() < 8_000_000, "{}", c.capacity_bps());
        assert!(c.state_line().is_some_and(|l| l.contains("抖动")));
    }

    #[test]
    fn squeezed_arrivals_raise_the_estimate_at_most_to_the_send_rate() {
        let mut c = FrameCc::new(Profile::STABLE, 14_000_000, 100_000, 200_000_000);
        // 发送 480 µs 一个包（20 Mbps），接收端成批读包：到达挤在 380 µs 里（看起来 480 Mbps）——按发送速率算
        frame(&mut c, 1, 20, 480, 20, None);
        assert_eq!(c.capacity_bps(), 20_000_000);
        // 整帧在节奏器的一批里发完（量不出发送跨度），到达又挤在一起：最多推到节奏器打算的速率（估计的 1.75 倍以内）
        frame(&mut c, 2, 20, 0, 20, None);
        let capacity = c.capacity_bps();
        assert!(capacity <= 35_000_000, "最多推到节奏速率：{capacity}");
    }

    #[test]
    fn small_frames_and_single_packets_do_not_move_the_estimate() {
        let mut c = cc();
        frame(&mut c, 1, 1, 0, 0, None);
        assert_eq!(c.capacity_bps(), 2_000_000, "一个包的帧没有跨度，不算");
    }

    #[test]
    fn random_loss_still_measures_the_received_rate() {
        let mut c = FrameCc::new(Profile::STABLE, 14_000_000, 100_000, 200_000_000);
        frame(&mut c, 1, 20, 480, 480, Some(7));
        let capacity = c.capacity_bps();
        assert!(
            capacity >= 18_000_000,
            "丢一个包，收包速率按收到的算：{capacity}"
        );
    }

    #[test]
    fn pacing_is_faster_than_the_estimate_and_varies_per_frame() {
        let mut c = cc();
        // 测过一帧之后（之前按最快的节奏，见 `frames_go_at_the_fastest_pace_until_something_is_measured`）
        frame(&mut c, 1, 20, 480, 480, None);
        let mut seen = std::collections::BTreeSet::new();
        for id in 2..=21 {
            frame(&mut c, id, 2, 10, 10, None);
            let p = c.pacing_bps().unwrap_or(0);
            assert!(p >= c.capacity_bps() * 5 / 4 && p <= c.capacity_bps() * 7 / 4);
            seen.insert(p * 1000 / c.capacity_bps());
        }
        assert!(seen.len() > 5, "节奏倍数逐帧变化：{seen:?}");
    }

    #[test]
    fn a_probe_train_is_measured_like_a_frame_and_reported() {
        let mut c = cc();
        let mut results = Vec::new();
        for i in 0..20u32 {
            let sent = SentPacket {
                seq: 50_000 + i,
                send_time: Time(u64::from(i) * 20),
                size: 1200,
                kind: PacketKind::Probe(7),
                frame: None,
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: Some(Time(5_000 + u64::from(i) * 480)),
            });
        }
        // 最后一个包刚发出：这一组可能还没发完，先不测
        c.on_report(Time(1_000), &results[..10], 20_000);
        assert_eq!(c.take_probe_result(), None);
        c.on_report(Time(100_000), &results[10..], 20_000);
        assert_eq!(c.take_probe_result(), Some((7, 20_000_000)));
        assert_eq!(c.capacity_bps(), 20_000_000, "收得比估计快：链路至少这么宽");
        assert!(c.wants_idle_probe());
        // 最后一份报告比结算时刻（最后一个包之后 30 ms）早到、之后再没有报告（探测时不出帧，接收端不发反馈）：
        // 定时调用到点照样测完
        let mut quiet = cc();
        for r in &results {
            quiet.on_sent(r.sent.send_time, &r.sent);
        }
        quiet.on_report(Time(10_000), &results, 20_000);
        assert_eq!(quiet.take_probe_result(), None, "还没到结算时刻");
        quiet.on_tick(Time(10_000));
        assert_eq!(quiet.take_probe_result(), None);
        quiet.on_tick(Time(380 + PROBE_SETTLE_US));
        assert_eq!(quiet.take_probe_result(), Some((7, 20_000_000)));
        assert_eq!(quiet.capacity_bps(), 20_000_000);
    }

    /// 每个测完的帧给出“链路至少多宽”（取收包和发送速率里小的，不和估计比），取走一次清空；两个包的帧没有。
    #[test]
    fn a_measured_frame_gives_a_lower_bound_for_the_start_probe() {
        let mut c = cc();
        assert_eq!(c.take_frame_bound(), None);
        // 1200 字节每 480 µs（20 Mbps），收得一样快
        frame(&mut c, 1, 20, 480, 480, None);
        assert_eq!(c.take_frame_bound(), Some(20_000_000));
        assert_eq!(c.take_frame_bound(), None, "取走就清空");
        // 收得慢（10 Mbps）：下界按收包速率；几帧里取最大的
        frame(&mut c, 2, 20, 120, 960, None);
        frame(&mut c, 3, 20, 120, 1_920, None);
        assert_eq!(c.take_frame_bound(), Some(10_000_000));
        frame(&mut c, 4, 2, 480, 480, None);
        assert_eq!(c.take_frame_bound(), None, "两个包的帧不算");
    }

    /// 还没有任何测量时按最快的节奏发（起步要量出链路比估计宽多少）；测过以后在范围里随机。
    #[test]
    fn frames_go_at_the_fastest_pace_until_something_is_measured() {
        let mut c = cc();
        let sent = |c: &mut FrameCc, id: u32| {
            let p = SentPacket {
                seq: id * 1000,
                send_time: Time(u64::from(id) * 1_000_000),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(id),
            };
            c.on_sent(p.send_time, &p);
        };
        for id in 1..=5 {
            sent(&mut c, id);
            assert_eq!(c.pacing_bps(), Some(2_000_000 * PACE_PERMILLE.1 / 1000));
        }
        frame(&mut c, 10, 20, 480, 480, None);
        let paces: Vec<u64> = (2_000..2_020)
            .map(|id| {
                sent(&mut c, id);
                c.pace_permille
            })
            .collect();
        assert!(paces
            .iter()
            .all(|p| (PACE_PERMILLE.0..=PACE_PERMILLE.1).contains(p)));
        assert!(paces.iter().any(|&p| p < PACE_PERMILLE.1), "{paces:?}");
    }

    #[test]
    fn the_start_probe_is_a_lower_bound() {
        let mut c = cc();
        c.on_start_probe(Time(0), 30_000_000);
        assert_eq!(c.capacity_bps(), 30_000_000);
        c.on_start_probe(Time(0), 1_000_000);
        assert_eq!(c.capacity_bps(), 30_000_000, "下界只抬高");
        assert!(c.state_line().is_some_and(|l| l.contains("30000")));
        assert_eq!(c.rate_bps(), 21_000_000, "码率按容量的 70%");
        assert_eq!(c.name(), "frame-v1");
    }
    #[test]
    fn probe_authority_needs_repeatable_original_delivery() {
        let at = Time(120_000);
        assert!(!media_and_probe(&[(0, 2_000)]).confirmed_delivery(at));
        assert!(!media_and_probe(&[(0, 1_000), (1, 2_000)]).confirmed_delivery(at));
        assert!(!media_and_probe(&[(0, 0), (1, 2_000)]).confirmed_delivery(at));
        assert!(paired_meter().confirmed_delivery(at));
    }

    #[test]
    fn a_compressed_batch_cannot_compound_the_pacing_margin_of_a_stretched_train() {
        let mut c = paired_meter();
        // 9.6 Mbps 探测，接收端平稳交付 4.8 Mbps。随后三包挤到一批。
        probe_train_at(&mut c, Time(120_000), 71, 20, 1_000, 2_000);
        assert_eq!(c.capacity_bps(), 4_800_000);
        frame(&mut c, 1, 3, 0, 500, None);
        let m = measures_of(&mut c, false)[0];
        assert_eq!(m.observation.unwrap().bps, 19_200_000);
        assert_eq!(c.capacity_bps(), 6_000_000);
        frame(&mut c, 2, 16, 1_000, 2_000, None);
        frame(&mut c, 4, 3, 0, 500, None);
        assert_eq!(
            c.capacity_bps(),
            6_000_000,
            "近期原片仍然按探测时的速率交付"
        );
        // 跨批次的独立原片继续探索，不受单批额度限制。
        frame(&mut c, 5, 24, 1_200, 1_200, None);
        assert_eq!(c.capacity_bps(), 8_000_000);
    }

    #[test]
    fn a_stretched_probe_alone_cannot_reprice_a_media_burst() {
        let mut c = cc().for_h264_stream(true);
        probe_train(&mut c, 71, 20, 1_000, 2_000);
        frame(&mut c, 1, 3, 0, 500, None);
        assert!(c.capacity_bps() > 6_000_000);
    }

    fn measures_of(c: &mut FrameCc, probe: bool) -> Vec<FrameMeasure> {
        c.take_measures()
            .into_iter()
            .filter(|m| m.probe == probe)
            .collect()
    }

    /// 每个测完的帧都有一条测量记录，没被用上的（太小、中间带）也有，原因写明；值和估计器自己的判断一致。
    #[test]
    fn every_resolved_frame_leaves_a_measure_with_its_verdict() {
        let mut c = cc();
        // 1200 字节每 480 µs，收得一样快：下界样本，2 → 3 Mbps
        frame(&mut c, 1, 20, 480, 480, None);
        // 只有两个包：包太少，不动估计
        frame(&mut c, 2, 2, 480, 480, None);
        let m = measures_of(&mut c, false);
        // 下一帧（帧号 +1000）没有被报告，不在里面
        assert_eq!(m.iter().map(|m| m.id).collect::<Vec<_>>(), vec![1, 2]);
        let first = m[0];
        assert_eq!(first.verdict, MeasureVerdict::AtLeast);
        assert_eq!((first.sent, first.arrived, first.lost), (20, 20, 0));
        assert_eq!(first.bytes, 20 * 1200);
        assert_eq!(first.first_send, Some(Time(1_000_000)));
        assert_eq!(first.last_send, Some(Time(1_000_000 + 19 * 480)));
        assert_eq!(first.first_recv, Some(Time(1_005_000)));
        assert_eq!(first.last_recv, Some(Time(1_005_000 + 19 * 480)));
        assert_eq!(first.sample_bps, 20_000_000, "收得和发得一样快：20 Mbps");
        assert_eq!(first.at, Time(1_600_000));
        assert_eq!(first.dispatch_bps, None);
        assert_eq!(first.matched_send_bps, Some(20_000_000));
        assert_eq!(first.observation.unwrap().kind, FrameEvidence::LowerBound);
        assert_eq!(
            (
                first.capacity_before_bps,
                first.capacity_after_bps,
                first.rate_after_bps
            ),
            (2_000_000, 3_000_000, 2_100_000)
        );
        assert_eq!(
            first.trial_limit_bytes_per_s,
            Some(2_000_000 * PACE_PERMILLE.1 / 1000 / 8)
        );
        // 两个包的帧：没被用上（包太少），样本值是量到的收包速率
        assert_eq!(m[1].verdict, MeasureVerdict::Unused(UnusedWhy::TooFew));
        assert_eq!(m[1].capacity_before_bps, m[1].capacity_after_bps);
        assert!(c.take_measures().is_empty(), "取走就清空");
    }

    #[test]
    fn unused_frames_say_why() {
        // 没有这一帧的记录时是 `None`，和任何结论都不相等
        let why = |c: &mut FrameCc, id: u32| {
            measures_of(c, false)
                .into_iter()
                .find(|m| m.id == id)
                .map(|m| m.verdict)
        };
        // 拉长：容量样本
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        frame(&mut c, 1, 20, 20, 960, None);
        assert_eq!(why(&mut c, 1), Some(MeasureVerdict::Capacity));
        // 比估计快，但只有两个包
        let mut c = cc();
        frame(&mut c, 2, 2, 480, 480, None);
        assert_eq!(
            why(&mut c, 2),
            Some(MeasureVerdict::Unused(UnusedWhy::TooFew))
        );
        let mut c = cc();
        frame(&mut c, 3, 3, 30, 480, None);
        // 3 个包 1200 字节 = 3600 ≥ MIN_LENGTH，收速 2.5 MB/s > 估计 0.25 MB/s，三个包够：下界
        assert_eq!(why(&mut c, 3), Some(MeasureVerdict::AtLeast));
        // 收速介于之间：中间带
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        frame(&mut c, 4, 20, 20, 600, None);
        assert_eq!(
            why(&mut c, 4),
            Some(MeasureVerdict::Unused(UnusedWhy::Band))
        );
        // 收包跨度太短、速度又低：一批挤在一起的包
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        frame(&mut c, 5, 4, 5, 1_000, None);
        assert_eq!(
            why(&mut c, 5),
            Some(MeasureVerdict::Unused(UnusedWhy::ShortSpan))
        );
        // 一个都没到：量不出
        let mut c = cc();
        let t0 = 7_000_000;
        let sent: Vec<SentPacket> = (0..5)
            .map(|i| SentPacket {
                seq: i,
                send_time: Time(t0 + u64::from(i) * 100),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(7),
            })
            .collect();
        for p in &sent {
            c.on_sent(p.send_time, p);
        }
        let next = SentPacket {
            seq: 100,
            send_time: Time(t0 + 40_000),
            size: 1200,
            kind: PacketKind::Media,
            frame: Some(8),
        };
        c.on_sent(next.send_time, &next);
        let results: Vec<PacketResult> = sent
            .iter()
            .map(|&sent| PacketResult {
                sent,
                recv_time: None,
            })
            .collect();
        c.on_report(Time(t0 + 80_000), &results, 20_000);
        let m = measures_of(&mut c, false);
        assert_eq!(m.len(), 1);
        assert_eq!(
            m[0].verdict,
            MeasureVerdict::Unused(UnusedWhy::NotMeasurable)
        );
        assert_eq!((m[0].arrived, m[0].lost, m[0].first_recv), (0, 5, None));
        assert_eq!(m[0].sample_bps, 0);
    }

    /// 抖动解释得了的拉长：和 `a_frame_stretched_only_by_jitter_does_not_lower_the_estimate` 同一个场景，
    /// 记录里写“抖动拉长”，抖动值是对账时的（这一帧自己还没计入）。
    #[test]
    fn a_jitter_stretched_frame_is_recorded_as_such() {
        let mut c = FrameCc::new(Profile::STABLE, 8_000_000, 100_000, 200_000_000);
        for id in 1..=60 {
            let delay = if id % 2 == 0 { 25_000 } else { 5_000 };
            delayed_frame(&mut c, id, 5, 1_200, 1_200, None, delay);
        }
        c.take_measures();
        delayed_frame(&mut c, 61, 5, 150, 3_000, None, 5_000);
        let m = measures_of(&mut c, false);
        let last = m.iter().find(|m| m.id == 61).copied();
        let last = last.unwrap_or_else(|| panic!("没有帧 61 的记录"));
        assert_eq!(last.verdict, MeasureVerdict::Unused(UnusedWhy::Jitter));
        assert!(last.jitter_us > 19_000, "{}", last.jitter_us);
        assert_eq!(last.stretch_us, 12_000 - 600);
        assert_eq!(last.capacity_before_bps, last.capacity_after_bps);
    }

    #[test]
    fn a_probe_train_and_an_expired_frame_leave_measures_too() {
        let mut c = cc();
        let mut results = Vec::new();
        for i in 0..20u32 {
            let sent = SentPacket {
                seq: 50_000 + i,
                send_time: Time(u64::from(i) * 20),
                size: 1200,
                kind: PacketKind::Probe(7),
                frame: None,
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: Some(Time(5_000 + u64::from(i) * 480)),
            });
        }
        c.on_report(Time(100_000), &results, 20_000);
        let m = measures_of(&mut c, true);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].id, m[0].verdict), (7, MeasureVerdict::Probed));
        assert_eq!(m[0].dispatch_bps, None);
        assert_eq!(m[0].trial_limit_bytes_per_s, None);
        assert_eq!(m[0].sample_bps, 20_000_000);
        assert_eq!(m[0].capacity_after_bps, 20_000_000);
        // 一帧发出后报告一直没来：过了保留时间被丢掉，也留一条“过期”
        let lonely = SentPacket {
            seq: 1,
            send_time: Time(10_000_000),
            size: 1200,
            kind: PacketKind::Media,
            frame: Some(40),
        };
        c.on_sent(lonely.send_time, &lonely);
        let later = SentPacket {
            seq: 2,
            send_time: Time(10_000_000 + KEEP_US + 1),
            size: 1200,
            kind: PacketKind::Media,
            frame: Some(41),
        };
        c.on_sent(later.send_time, &later);
        let m = measures_of(&mut c, false);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].id, m[0].sent, m[0].bytes), (40, 1, 1200));
        assert_eq!(m[0].verdict, MeasureVerdict::Unused(UnusedWhy::Expired));
        assert_eq!(m[0].at, later.send_time);
    }

    #[test]
    fn unread_measures_do_not_grow_without_bound() {
        let mut c = cc();
        for id in 0..u32::try_from(MEASURES_MAX + 100).unwrap() {
            let t = u64::from(id) * 4_000_000;
            let p = SentPacket {
                seq: id,
                send_time: Time(t),
                size: 100,
                kind: PacketKind::Media,
                frame: Some(id),
            };
            c.on_sent(p.send_time, &p);
        }
        assert_eq!(c.take_measures().len(), MEASURES_MAX);
    }

    /// 包乱序到达：报告里先出现的包到得晚，后出现的到得早。到得最早的才是“第一个包”，
    /// 之前算作第一个的那个包改算进收到的字节（跨度从真正的第一个包起量）。
    #[test]
    fn a_packet_arriving_earlier_than_the_recorded_first_becomes_the_first() {
        let mut span = Span::default();
        let sent = Time(0);
        span.record(sent, Some(Time(300)), 1_000);
        assert_eq!(
            (span.first_recv, span.first_size, span.received),
            (Some(Time(300)), 1_000, 0)
        );
        span.record(sent, Some(Time(100)), 1_200);
        assert_eq!(span.first_recv, Some(Time(100)));
        assert_eq!(span.first_size, 1_200, "新的第一个包的大小");
        assert_eq!(span.received, 1_000, "原来的第一个包改算进收到的字节");
        assert_eq!(span.last_recv, Some(Time(300)));
        // 再来一个中间到达的：只算收到的字节，第一个包不变
        span.record(sent, Some(Time(200)), 700);
        assert_eq!(
            (span.first_recv, span.first_size, span.received),
            (Some(Time(100)), 1_200, 1_700)
        );
        assert_eq!((span.arrived, span.resolved, span.lost), (3, 3, 0));
    }

    /// 发得慢（发送速率低于估计）又收得慢：不能说链路窄，是发送端自己发得慢，记“发得慢”，不动估计。
    #[test]
    fn a_frame_sent_slower_than_the_estimate_is_not_a_capacity_sample() {
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        // 每 2 ms 发一个包（0.6 MB/s，低于估计的 2.5 MB/s），每 4 ms 收一个（0.3 MB/s）
        frame(&mut c, 1, 20, 2_000, 4_000, None);
        let m = measures_of(&mut c, false);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].verdict, MeasureVerdict::Unused(UnusedWhy::SentSlow));
        assert_eq!(c.capacity_bps(), 20_000_000);
        assert_eq!(
            m[0].sample_bps, 2_400_000,
            "样本值是量到的收包速率：0.3 MB/s"
        );
    }

    /// 探测串发得快、收得慢：和帧一样是容量样本（瓶颈在限速），结果也进探测结果和测量记录。
    #[test]
    fn a_probe_train_received_slower_than_the_estimate_is_a_capacity_sample() {
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        probe_train(&mut c, 9, 20, 20, 960);
        // 1200 字节每 960 µs = 10 Mbps；第一个样本直接采用
        assert_eq!(c.take_probe_result(), Some((9, 10_000_000)));
        assert_eq!(c.capacity_bps(), 10_000_000);
        let m = measures_of(&mut c, true);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].id, m[0].verdict), (9, MeasureVerdict::Capacity));
        assert_eq!(m[0].sample_bps, 10_000_000);
        assert_eq!(m[0].capacity_before_bps, 20_000_000);
    }

    /// 探测串只有两个包：不够当证据，不动估计，但结果照样记下（用了什么、为什么没用）。
    #[test]
    fn a_two_packet_probe_does_not_move_the_estimate_but_leaves_a_record() {
        let mut c = cc();
        probe_train(&mut c, 3, 2, 20, 480);
        assert_eq!(c.capacity_bps(), 2_000_000);
        let m = measures_of(&mut c, true);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].verdict, MeasureVerdict::Unused(UnusedWhy::TooFew));
        assert_eq!(c.take_probe_result(), Some((3, 20_000_000)));
    }

    /// 探测串收到的包和测得的结论对应：`Probed` 样本按字节每秒换成比特每秒，没有拉长。
    #[test]
    fn a_probed_sample_is_recorded_as_probed_with_its_bit_rate() {
        let outcome = FrameCc::outcome_of(Ok(Sample::Probed(2_500_000)), &Span::default(), false);
        assert_eq!(outcome, (MeasureVerdict::Probed, 20_000_000, 0));
        let outcome = FrameCc::outcome_of(Ok(Sample::AtLeast(1_000)), &Span::default(), true);
        assert_eq!(outcome, (MeasureVerdict::Probed, 8_000, 0));
    }

    /// 探测组发出后报告一直没来：过了保留时间，下一个探测包发出时把它丢掉，记一条“过期”的探测记录。
    #[test]
    fn a_probe_group_without_reports_expires_and_is_recorded() {
        let mut c = cc();
        let probe = |seq: u32, id: u32, at: u64| SentPacket {
            seq,
            send_time: Time(at),
            size: 1200,
            kind: PacketKind::Probe(id),
            frame: None,
        };
        let first = probe(1, 4, 1_000);
        c.on_sent(first.send_time, &first);
        let second = probe(2, 5, 1_000 + KEEP_US);
        c.on_sent(second.send_time, &second);
        assert!(c.take_measures().is_empty(), "刚好到保留时间：还不丢");
        let third = probe(3, 5, 1_001 + KEEP_US);
        c.on_sent(third.send_time, &third);
        let m = measures_of(&mut c, true);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].id, m[0].sent, m[0].bytes), (4, 1, 1200));
        assert_eq!(m[0].verdict, MeasureVerdict::Unused(UnusedWhy::Expired));
        assert_eq!(m[0].at, third.send_time);
    }

    /// 重传的包、不属于哪一帧的画面包不进按帧的测量：发出和报告都不影响估计，也不留记录。
    #[test]
    fn retransmits_and_frameless_media_packets_are_not_measured() {
        let mut c = cc();
        let kinds = [(PacketKind::Retransmit, Some(3)), (PacketKind::Media, None)];
        let mut results = Vec::new();
        for (i, (kind, frame)) in kinds.into_iter().enumerate() {
            let sent = SentPacket {
                seq: u32::try_from(i).unwrap(),
                send_time: Time(u64::try_from(i).unwrap() * 100),
                size: 1200,
                kind,
                frame,
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: Some(Time(5_000)),
            });
        }
        c.on_report(Time(100_000), &results, 20_000);
        assert!(c.take_measures().is_empty());
        assert_eq!(c.take_frame_bound(), None);
        assert_eq!(c.capacity_bps(), 2_000_000);
        assert_eq!(c.pacing_bps(), Some(2_000_000 * PACE_PERMILLE.1 / 1000));
    }

    /// 报告里有一个不再记录的帧（已经测完或者过期被丢）的包：跳过它，不影响同一份报告里别的帧。
    #[test]
    fn a_report_for_an_untracked_frame_is_skipped() {
        let mut c = cc();
        let ghost = SentPacket {
            seq: 77,
            send_time: Time(0),
            size: 1200,
            kind: PacketKind::Media,
            frame: Some(99),
        };
        c.on_report(
            Time(10),
            &[PacketResult {
                sent: ghost,
                recv_time: Some(Time(5)),
            }],
            1_000,
        );
        assert!(c.take_measures().is_empty());
        assert_eq!(c.capacity_bps(), 2_000_000);
        // 之后正常的帧照样测得出来
        frame(&mut c, 1, 20, 480, 480, None);
        assert_eq!(c.capacity_bps(), 3_000_000);
    }

    /// 发一个探测串（`packets` 个 1200 字节的包，发送间隔 `send_gap_us`、到达间隔 `recv_gap_us`），
    /// 最后一个包发出 [`PROBE_SETTLE_US`] 之后收到报告，这一组测完。
    fn probe_train(c: &mut FrameCc, id: u32, packets: u32, send_gap_us: u64, recv_gap_us: u64) {
        probe_train_at(c, Time::ZERO, id, packets, send_gap_us, recv_gap_us);
    }

    fn probe_train_at(
        c: &mut FrameCc,
        start: Time,
        id: u32,
        packets: u32,
        send_gap_us: u64,
        recv_gap_us: u64,
    ) {
        let mut results = Vec::new();
        for i in 0..packets {
            let sent = SentPacket {
                seq: 50_000 + i,
                send_time: start.plus(u64::from(i) * send_gap_us),
                size: 1200,
                kind: PacketKind::Probe(id),
                frame: None,
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: Some(start.plus(5_000 + u64::from(i) * recv_gap_us)),
            });
        }
        c.on_report(start.plus(100_000), &results, 20_000);
    }
}

#[cfg(test)]
mod decision_tests;
