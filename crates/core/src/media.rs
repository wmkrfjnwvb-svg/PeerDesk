//! 画面的发送端和接收端：不做 IO 的状态机。
//!
//! 被控端、控制端和端到端仿真都用这一份代码，所以仿真测到的就是产品的行为。
//! 调用方负责收发数据报和提供时间；这里负责：
//! - 发送端：每帧按码率控制给编码器预算，切成分片，加校验分片；按接收端的反馈调码率，
//!   判定丢失并让编码器恢复。
//! - 接收端：重组分片，只把解得了的帧交给解码器（缺了参考帧就等关键帧，不显示花屏），
//!   生成反馈。

pub mod admission;
pub mod planner;
#[cfg(feature = "h264-plan-reserve")]
mod reserve;
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};
use crate::video::RefineStatus;
use admission::{Admission, Block, Decision, Demand, Opportunity, Refresh};
mod arbiter;
mod forecast;
pub use arbiter::FeedbackEffect;
mod allocation;
mod resources;
mod service;
mod sharp_start;
mod start_hold;
pub use allocation::{SendBudget, Traffic};
pub use service::{FrameStart, PendingReference, ServiceBudget, StartupBudget, REFINE_STEP_US};
pub use sharp_start::{Rehearsal, SHARP_QP};
pub use start_hold::{Display as StartDisplay, HOLD_LIMIT_US};
pub mod budget;
mod decode_cadence;
mod feedback_in;
mod flight;
mod key_watch;
mod ledger;
pub use ledger::{Mechanisms, SharpTimes, StartOutcome};
mod network;
mod overlap;
#[cfg(feature = "h264-recovery-preview")]
mod preview;
mod protection;
mod reference;
pub mod repair;
pub mod reports;
mod tail_loss;
pub use flight::{Outcome, Pending, Settlement};
use network::{Effects, FeedbackUpdate, Network};

use std::collections::VecDeque;

use crate::adaptive::{DelayTracker, DeliveryLog, Feedback, Profile};
use crate::cc::alr::Alr;
use crate::cc::delivery;
use crate::cc::probe::ProbeCluster;
use crate::cc::report::{ArrivalRecorder, ArrivalReport, PacketKind, SentPacket};
use crate::error::Error;
use crate::estimator::{
    EstimatorKind, Extension, FrameEvidence, FrameInput, FrameObservation, NetCause, Observation,
    ProbeReport, ProbeVerdict, ReceiverMetrics, SendLimit,
};
use crate::frame::{ContentDesc, Frame, Picture};
use crate::governor::FpsGovernor;
use crate::pacer::FLAG_PADDING;
use crate::policy::ContentPolicy;
use crate::proto::{VideoHeader, MAX_DATAGRAM};
use crate::scale::ScalePolicy;
use crate::screen::Screen;
use crate::temporal::Hint;
use crate::time::Time;
use crate::transport::{
    fragment, parity_for, rs_parity_for, Fec, Reassembler, VideoPacket, PROGRESS, WHOLE_FRAME,
};
use crate::video::{Codec, EncodedFrame, FrameHeader, Pace, VideoDecoder, VideoEncoder};
use crate::wire::{Reader, Writer};

pub use crate::desktop_sim::FLAG_PARITY;
use crate::proto::HEADER_LEN;

/// 一条反馈最多带多少个重传请求。
pub const MAX_NACKS: usize = 48;
/// 一份反馈里最多带几帧的进度（见 [`crate::transport::PROGRESS`]）。
const PROGRESS_FRAMES: usize = 4;
/// 分片缺了多久才请求重传（微秒）：短于这个时间可能只是乱序。
const NACK_AFTER_US: u64 = 10_000;

/// 反馈数据报：[`Feedback`]、扩展测量（[`Extension`]），后面跟着重传请求（个数 + 每个的帧号和分片序号）。
#[must_use]
pub fn encode_feedback(feedback: &Feedback, ext: &Extension, nacks: &[(u32, u16)]) -> Vec<u8> {
    let mut w = Writer::new();
    w.bytes(&feedback.encode());
    ext.encode(&mut w);
    let nacks = nacks.get(..MAX_NACKS.min(nacks.len())).unwrap_or_default();
    if !nacks.is_empty() {
        w.u8(u8::try_from(nacks.len()).unwrap_or(u8::MAX));
        for (frame, frag) in nacks {
            w.u32(*frame).u16(*frag);
        }
    }
    w.into_vec()
}

/// 反馈数据报，探测结果带组号的格式（双方都支持 [`crate::proto::Caps::PROBE_ID`] 时用）：和 [`encode_feedback`]
/// 一样，有探测结果时在最后多 [`ProbeReport::LEN`] 字节。没有探测结果的反馈和老格式逐字节相同——反馈也走瓶颈，
/// 每份多一两个字节都会让时序和老版本不一样；绝大多数反馈没有探测结果，也省流量。
/// 有没有探测结果按长度分辨（见 [`decode_feedback_ids`]）。
#[must_use]
pub fn encode_feedback_ids(
    feedback: &Feedback,
    ext: &Extension,
    nacks: &[(u32, u16)],
    probe: Option<&ProbeReport>,
) -> Vec<u8> {
    let mut out = encode_feedback(feedback, ext, nacks);
    if let Some(p) = probe {
        let mut w = Writer::new();
        p.encode(&mut w);
        out.extend(w.into_vec());
    }
    out
}

/// 解析探测结果带组号的反馈数据报（见 [`encode_feedback_ids`]）。
///
/// 扩展测量之后剩下的长度：没有重传请求、没有探测结果是 0；只有重传请求是 1 + 6n（除以 6 余 1）；
/// 只有探测结果是 11（余 5）；两样都有是 12 + 6n（余 0）。三种余数互不相同，所以“余数不是 1”就是带探测结果。
pub fn decode_feedback_ids(buf: &[u8]) -> Result<(DecodedFeedback, Option<ProbeReport>), Error> {
    let rest = buf
        .len()
        .saturating_sub(Feedback::LEN)
        .saturating_sub(Extension::LEN);
    if rest == 0 || rest % 6 == 1 {
        return Ok((decode_feedback(buf)?, None));
    }
    let (head, tail) = buf
        .split_at_checked(buf.len().saturating_sub(ProbeReport::LEN))
        .ok_or(Error::Truncated {
            need: ProbeReport::LEN,
            have: buf.len(),
        })?;
    let mut r = Reader::new(tail);
    let probe = ProbeReport::decode(&mut r)?;
    r.finish()?;
    Ok((decode_feedback(head)?, Some(probe)))
}

/// 解析出的反馈数据报：基本反馈、扩展测量、重传请求。
pub type DecodedFeedback = (Feedback, Extension, Vec<(u32, u16)>);

/// 反馈数据报（双方都支持到达报告时，见 [`crate::proto::Caps::TRANSPORT_CC`]）：
/// [`Feedback`]、重传请求个数（可以为 0）和请求、有没有到达报告（0/1）、到达报告。
/// 接收端算的排队延迟、趋势、包串（[`Extension`]）不再发：网络判断都在发送端（见 [`crate::cc`]）。
#[must_use]
pub fn encode_feedback_v2(
    feedback: &Feedback,
    nacks: &[(u32, u16)],
    report: Option<&ArrivalReport>,
) -> Vec<u8> {
    let mut w = Writer::new();
    w.bytes(&feedback.encode());
    let nacks = nacks.get(..MAX_NACKS.min(nacks.len())).unwrap_or_default();
    w.u8(u8::try_from(nacks.len()).unwrap_or(u8::MAX));
    for (frame, frag) in nacks {
        w.u32(*frame).u16(*frag);
    }
    match report {
        Some(r) => {
            w.u8(1);
            r.encode(&mut w);
        }
        None => {
            w.u8(0);
        }
    }
    w.into_vec()
}

/// 解析出的反馈数据报（带到达报告的格式）。
pub type DecodedFeedbackV2 = (Feedback, Vec<(u32, u16)>, Option<ArrivalReport>);

/// 解析带到达报告的反馈数据报（见 [`encode_feedback_v2`]）。
pub fn decode_feedback_v2(buf: &[u8]) -> Result<DecodedFeedbackV2, Error> {
    let (head, rest) = buf
        .split_at_checked(Feedback::LEN)
        .ok_or(Error::Truncated {
            need: Feedback::LEN,
            have: buf.len(),
        })?;
    let feedback = Feedback::decode(head)?;
    let mut r = Reader::new(rest);
    let count = usize::from(r.u8()?);
    if count > MAX_NACKS {
        return Err(Error::TooManyItems {
            len: count,
            max: MAX_NACKS,
        });
    }
    let nacks = (0..count)
        .map(|_| Ok((r.u32()?, r.u16()?)))
        .collect::<Result<Vec<_>, Error>>()?;
    let report = match r.u8()? {
        0 => None,
        _ => Some(ArrivalReport::decode(&mut r)?),
    };
    r.finish()?;
    Ok((feedback, nacks, report))
}

/// 解析反馈数据报。
pub fn decode_feedback(buf: &[u8]) -> Result<DecodedFeedback, Error> {
    let (head, rest) = buf
        .split_at_checked(Feedback::LEN)
        .ok_or(Error::Truncated {
            need: Feedback::LEN,
            have: buf.len(),
        })?;
    let feedback = Feedback::decode(head)?;
    let mut r = Reader::new(rest);
    let ext = Extension::decode(&mut r)?;
    if r.remaining() == 0 {
        return Ok((feedback, ext, Vec::new()));
    }
    let count = usize::from(r.u8()?);
    if count == 0 || count > MAX_NACKS {
        return Err(Error::TooManyItems {
            len: count,
            max: MAX_NACKS,
        });
    }
    let nacks = (0..count)
        .map(|_| Ok((r.u32()?, r.u16()?)))
        .collect::<Result<Vec<_>, Error>>()?;
    r.finish()?;
    Ok((feedback, ext, nacks))
}

/// 丢包率达到这个值（千分比）才按丢包加纠错。
const FEC_FROM_LOSS_PERMILLE: u16 = 10;
/// 纠错比例上限（千分比）：再多就是浪费带宽，丢包更严重时靠重传和降码率。
const FEC_MAX_PERMILLE: u16 = 330;

/// 发送端的参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SenderConfig {
    /// 帧率。
    pub fps: u32,
    /// 起始码率。
    pub start_bps: u64,
    /// 码率下限。
    pub min_bps: u64,
    /// 码率上限。
    pub max_bps: u64,
    /// 网络画像。
    pub profile: Profile,
    /// 一帧从发出到必须收齐的时间（微秒）。
    pub deadline_us: u64,
    /// 一个数据报能装的最大载荷（不含数据报头）。
    pub max_payload: usize,
    /// 带宽估计器。
    pub estimator: EstimatorKind,
    /// 内容策略（帧率档位、码率过期阈值等，见 [`crate::policy`]）。
    pub policy: ContentPolicy,
}

/// 一帧在接收端从首个分片到收齐允许的时间，也是发送端判定丢失的基准（微秒）。产品（`peerdesk-net`、`peerdesk` 客户端）
/// 和仿真（`peerdesk-e2e`）共用这一个值。
///
/// 为什么是 250 ms（2026-11-29，主会话定）：产品原来是 100 ms、仿真是 250 ms。统一的时候在 144 次配对比较
/// （12 条微软轨迹 × 12 个种子）上量了两个值：100 ms 比 250 ms 冻结多 0.6 ± 0.3 次、最长等待多 53 ± 28 ms、
/// 关键帧多 0.7 ± 0.2 个，码率没有差别；两个现有门槛在 100 ms 下过不去。所以取量出来更好的 250 ms
/// （`docs/research/data/deadline-100ms-2026-11-29.md`）。
///
/// 这是过渡的值：固定的时限比跨洋的一个往返短，重传赶不上（`docs/research/Q-redesign/a3-plan.md` 第 15 节），
/// B 阶段改成跟着往返走。
pub const FRAME_DEADLINE_US: u64 = 250_000;

impl Default for SenderConfig {
    fn default() -> Self {
        Self {
            fps: 30,
            start_bps: ContentPolicy::OFFICE.start_bps,
            min_bps: 100_000,
            max_bps: ContentPolicy::OFFICE.max_bps,
            profile: Profile::STABLE,
            deadline_us: FRAME_DEADLINE_US,
            max_payload: MAX_DATAGRAM - HEADER_LEN,
            estimator: EstimatorKind::PRODUCT,
            policy: ContentPolicy::OFFICE,
        }
    }
}

/// 一个要发出的视频数据报（不含数据报头）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// 数据报标志位（校验分片带 [`FLAG_PARITY`]，探测的填充包带 [`crate::pacer::FLAG_PADDING`]）。
    pub flags: u8,
    /// 载荷：分片头加分片数据。
    pub body: Vec<u8>,
    /// 种类（发出时记进发送历史，见 [`crate::cc::report`]）。
    pub kind: PacketKind,
    /// 属于哪一帧的哪个分片 `(帧号, 分片序号)`（校验分片是组号）；探测的填充包没有。
    /// 节奏器据此丢掉已经有定论的帧的包，重传据此记“实际发出”的时间。
    pub fragment: Option<(u32, u16)>,
}

/// 控制数据报中的网络反馈与阶段快照分别结算。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlFeedback {
    /// 仲裁时区分网络反馈、单独送达确认和纯阶段快照。
    pub effect: FeedbackEffect,
    /// 阶段拒绝不回滚已消费的网络反馈，调用者仍须处理 effect。
    pub stage: StageDisposition,
}

/// 阶段快照的接收结果；不授权显示，也不改变网络估计。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageDisposition {
    /// 原反馈没有阶段封装。
    Absent,
    /// 已接收新的合法快照。
    Accepted,
    /// 旧、重复、超身份窗口或尚未实际提交的帧。
    Ignored,
    /// 已知身份的快照类型或内容矛盾；原网络反馈仍然有效。
    Rejected,
}

/// 只对最后一次发布的同源恢复帧开放一次。通知来自采集端，不能用新的补清晰任务替代。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowingCapture {
    WaitForAck,
    AwaitingReceipt(u32),
    IdleRepair,
    NewInput,
    Borrowed,
}

/// 留着重传的一帧数据分片。
#[derive(Debug, Clone)]
struct Kept {
    #[cfg(any(feature = "h264-plan-reserve", feature = "h264-plan-repair"))]
    refinement: bool,
    expedite_tail: bool,
    frame: u32,
    limit: Option<crate::pacer::FrameLimit>,
    resume: service::Resume,
    following: FollowingCapture,
    input: FrameInput,
    /// 首次交给节奏器的时刻。重传请求会刷新判丢计时，但不能改变完整交付耗时。
    published: Time,
    /// 编码帧本身的长度，不含分片头、纠错和重传。
    bytes: u64,
    packets: Vec<Outgoing>,
}

/// 发送端的计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SenderStats {
    /// Existing parity packets carrying negotiated v2 recovery symbols.
    pub office_protection: u64,
    /// 预测超时且在单包欠账范围内提前派发的原片数。
    pub forecast_tails: u64,
    /// 达到预测延迟阈值、允许尝试短尾调度的帧。
    pub forecast_eligible: u64,
    /// 发出的帧数。
    pub frames: u32,
    /// 其中的关键帧数。
    pub keyframes: u32,
    /// 编码后的字节数（不含分片头和校验分片）。
    pub video_bytes: u64,
    /// 发布的原片和校验片、批准的补片包体字节数。撤销不回写该历史计数。
    pub wire_bytes: u64,
    /// 判定丢失、让编码器恢复的帧数。
    pub lost: u32,
    /// 已批准的补片数量，含静默重试。
    pub retransmitted: u32,
    /// 因为持续丢包从“稳定”换成“无线”画像的次数。
    pub profile_switches: u32,
    /// 收到的重传请求（分片数）。
    pub nack_requests: u32,
    /// 重传请求里因为“刚发过（原包或重传）、可能还在路上”而没有再发的分片数。
    pub resend_skipped: u32,
    /// 因为一轮重传额度用完而没有发的分片数。
    pub resend_capped: u32,
    /// 重传请求里这个分片（原包或上一份重传）还在节奏器里排队、所以没有再排一份的分片数。
    pub resend_unsent: u32,
    /// 一片装得下的帧多发的校验片数（见 [`MediaSender::set_small_copies`]）。
    pub small_copies: u32,
    /// 探尾重发的片数，以及其中确实补上了丢帧的次数（见 [`MediaSender::set_tail_probe`]）。
    pub tail_probes: u32,
    /// 见 [`Self::tail_probes`]。
    pub tail_rescues: u32,
    /// 催确认重发的片数（见 [`MediaSender::set_ack_probe`]）。
    pub ack_probes: u32,
    /// 探测的流量和结论。
    pub probes: ProbeStats,
}

/// 探测的流量和结论（探测流量是成本：中继按流量计费；每轮探测必有结论）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProbeStats {
    /// 发出的探测字节数（含数据报头）：起步探测、静止探测、运行中探测。
    pub start_bytes: u64,
    /// 见 [`Self::start_bytes`]。
    pub idle_bytes: u64,
    /// 见 [`Self::start_bytes`]。
    pub run_bytes: u64,
    /// 运行中探测发出的轮数（待发时就中止的不算），核实和周期各几轮。运行中探测是已经删掉的 classic-v1 的机制，
    /// frame-v1 不发：`run_*`、`verify_rounds`、`periodic_rounds` 恒为 0，字段留着只是为了批量运行器的 CSV 列和
    /// 端到端指纹的格式不变（下一步和 `RateState` 一起删，那一步指纹要重录）。
    pub run_sent: u32,
    /// 见 [`Self::run_sent`]。
    pub verify_rounds: u32,
    /// 见 [`Self::run_sent`]。
    pub periodic_rounds: u32,
    /// 运行中探测各种结论的次数，下标见 [`ProbeVerdict::index`]（含待发时就中止的）。
    pub run_verdicts: [u32; 4],
    /// 静止探测发出的组数和各种结论的次数。
    pub idle_sent: u32,
    /// 见 [`Self::idle_sent`]。
    pub idle_verdicts: [u32; 4],
}

impl ProbeStats {
    /// 全部探测字节。
    #[must_use]
    pub const fn bytes(&self) -> u64 {
        self.start_bytes
            .saturating_add(self.idle_bytes)
            .saturating_add(self.run_bytes)
    }

    /// 把另一次运行的计数加进来。
    pub fn merge(&mut self, o: &Self) {
        self.start_bytes = self.start_bytes.saturating_add(o.start_bytes);
        self.idle_bytes = self.idle_bytes.saturating_add(o.idle_bytes);
        self.run_bytes = self.run_bytes.saturating_add(o.run_bytes);
        self.run_sent = self.run_sent.saturating_add(o.run_sent);
        self.verify_rounds = self.verify_rounds.saturating_add(o.verify_rounds);
        self.periodic_rounds = self.periodic_rounds.saturating_add(o.periodic_rounds);
        self.idle_sent = self.idle_sent.saturating_add(o.idle_sent);
        for (a, b) in self.run_verdicts.iter_mut().zip(o.run_verdicts) {
            *a = a.saturating_add(b);
        }
        for (a, b) in self.idle_verdicts.iter_mut().zip(o.idle_verdicts) {
            *a = a.saturating_add(b);
        }
    }

    /// 一行报告。`total_bytes` 是这段时间发出的全部字节（算探测占比）。
    #[must_use]
    pub fn line(&self, total_bytes: u64) -> String {
        let verdicts = |v: &[u32; 4]| {
            ProbeVerdict::ALL
                .iter()
                .zip(v)
                .map(|(k, n)| format!("{} {n}", k.name()))
                .collect::<Vec<_>>()
                .join("、")
        };
        let share = self.bytes().saturating_mul(10_000) / total_bytes.max(1);
        format!(
            "探测流量 {} B（起步 {}、静止 {}、运行中 {}），占全部流量 {}.{:02}%；运行中探测发出 {} 轮（核实 {}、周期 {}），\
             结论：{}；静止探测 {} 组，结论：{}",
            self.bytes(),
            self.start_bytes,
            self.idle_bytes,
            self.run_bytes,
            share / 100,
            share % 100,
            self.run_sent,
            self.verify_rounds,
            self.periodic_rounds,
            verdicts(&self.run_verdicts),
            self.idle_sent,
            verdicts(&self.idle_verdicts),
        )
    }
}

/// 交给编码器的一帧任务。编码可以在别的线程上做：任务里带着上次之后发送端判定的丢失和收到的确认，
/// 编码器先处理它们再编码（见 [`encode_job`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameJob {
    pub tiles: planner::Tiles,
    /// 帧号。
    pub frame_id: u32,
    /// 字节预算。
    pub budget: usize,
    /// 新画面已等过完整在途周期时锁定的包体窗口。编码期间的回报不能扩大它。
    pub delayed_window: Option<u64>,
    /// 本任务开编时的纠错比例及采样损耗。普通 RS 的保护报价保留一个分配间隔。
    pub protection: (u16, u16),
    /// 常规 RS 任务可用的占线预算，和输入借用互斥。
    pub service: Option<ServiceBudget>,
    /// 额外的大帧上限（字节），只作用于该任务。
    pub burst_limit: Option<usize>,
    /// 清晰起步的首帧按这个 QP 编（见 [`VideoEncoder::set_key_qp`]），平时为 `None`。
    pub key_qp: Option<u8>,
    /// 链路空着时补清晰一步到位（见 [`MediaSender::set_direct_refine`]）。
    pub direct_refine: bool,
    /// 见 [`MediaSender::set_short_changes`]。
    pub short_changes: bool,
    /// 新的可用带宽足够支付上次静止画面未能启动的一档。
    pub retry_refine: bool,
    /// 上次之后判定丢失的帧。
    pub lost: Vec<u32>,
    /// 上次之后最新的确认 `(floor, mask)`。
    pub feedback: Option<(u32, u32)>,
    /// 按源画面的多少编码（千分比）。
    pub scale_permille: u16,
    /// 控制端显示画面的区域（像素），编码尺寸不超过它；`None` 表示不限。
    pub view: Option<(u16, u16)>,
    /// 码率估计过期了（见 [`VideoEncoder::set_rate_stale`]）。
    pub rate_stale: bool,
    /// 交给编码器的码率（bit/s，见 [`Pace::rate_bps`]）。
    pub rate_bps: u64,
    /// 链路的码率（bit/s，见 [`Pace::link_bps`]）。
    pub link_bps: u64,
    /// 这一帧开始编的时刻，和预算按多长的帧间隔摊的码率（微秒，见 [`MediaSender::frame_budget_at`]）。
    /// 这一帧真的发出去时（[`MediaSender::finish_frame`]）记下来，作为下一帧算间隔的起点。
    pub started: Time,
    /// 见 `started`。
    pub interval_us: u64,
    /// 只取回硬件已编好的成品。它的节拍在提交时已经记过。
    pub pickup: bool,
}

impl FrameJob {
    fn frame_input(&self, key: bool, hint: Option<Hint>) -> FrameInput {
        if key || hint.is_none_or(Hint::same_as_previous) {
            FrameInput::Other
        } else if self.rate_stale {
            FrameInput::ChangedAfterExpiry
        } else {
            FrameInput::Changed
        }
    }
}

/// 在编码器所在的地方执行一个任务。返回编码结果，以及之后画面不变时还要不要继续交画面（补清晰、恢复）。
pub fn encode_job(
    encoder: &mut dyn VideoEncoder,
    job: &FrameJob,
    frame: &Frame,
    changed: bool,
) -> Result<(Option<EncodedFrame>, RefineStatus), Error> {
    prepare(encoder, job);
    let encoded = encoder.encode_frame(job.frame_id, frame, changed, job.budget)?;
    Ok((encoded, encoder.refine_status()))
}

/// 在编码器所在的地方执行内容描述任务；通知准备与像素任务使用同一处规则。
pub fn encode_described_job(
    encoder: &mut dyn VideoEncoder,
    job: &FrameJob,
    content: &ContentDesc,
    changed: bool,
) -> Result<(Option<EncodedFrame>, RefineStatus), Error> {
    prepare(encoder, job);
    let encoded = encoder.encode_described(job.frame_id, content, changed, job.budget)?;
    Ok((encoded, encoder.refine_status()))
}

/// 编码前把任务里的丢帧、确认、比例、控制端窗口交给编码器。
fn prepare(encoder: &mut dyn VideoEncoder, job: &FrameJob) {
    for id in &job.lost {
        encoder.on_lost(*id);
    }
    if let Some((floor, mask)) = job.feedback {
        encoder.on_feedback(floor, mask);
    }
    encoder.set_scale(job.scale_permille);
    encoder.set_view(job.view);
    encoder.set_rate_stale(job.rate_stale);
    encoder.set_burst_limit(job.burst_limit);
    encoder.set_key_qp(job.key_qp);
    encoder.set_direct_refine(job.direct_refine);
    encoder.set_short_changes(job.short_changes);
    encoder.set_refine_retry(job.retry_refine);
    encoder.set_service_budget(job.service);
    encoder.set_pace(Pace {
        at: job.started,
        rate_bps: job.rate_bps,
        link_bps: job.link_bps,
    });
}

/// 静止时的探测（见 [`MediaSender::set_idle_probe`]）：停下多久之后第一次探（微秒），之后间隔翻倍，最长这么久。
const IDLE_PROBE_FIRST_US: u64 = 2_000_000;
const IDLE_PROBE_MAX_GAP_US: u64 = 30_000_000;
/// 一次探测几个包（每个约 1200 字节）、按当前码率的几倍发（能测到这么高的容量）。
const IDLE_PROBE_PACKETS: u32 = 8;
const IDLE_PROBE_SCALE: u64 = 4;
/// 静止探测的组号从这里起（和网络控制器的探测组号分开）。
const IDLE_PROBE_ID_BASE: u32 = 0x8000_0000;

/// 起探候选达到起步码率的这一比例（千分比）才启动探测（候选值见
/// [`crate::estimator::RateEstimator::take_frame_bound`]：收包跨度对发送跨度，两边只用差值）。
/// 链路只比起步码率宽一点时探测包反而添堵：先探测再出画面时微软窄带轨迹卡顿 76 → 130 次，门槛 0.8 倍时
/// 76 → 87 次（多在 1–8 Mbps 的轨迹），2 倍时和不探一样。
///
/// 以前按第一个关键帧“从发出到确认”的时间算送达速度：这个时间里有反馈间隔、Wi-Fi 抖动，速度还被我们自己的
/// 节奏（容量的 1.25–1.75 倍）封顶，量的是自己发得多快、不是链路多宽。局域网复刻种子 10（25 Mbps Wi-Fi）：
/// 6 KB 的关键帧送了 70 ms，算成 841 kbps，没探；码率停在 1 Mbps 十秒，第一个 51 KB 的帧等了 210 ms。
const START_PROBE_GATE_PERMILLE: u64 = 2000;
/// 起步探测（见 [`MediaSender::set_start_probe`]）：第一组按起步码率的几倍，达到目标的多少（千分比）就按
/// 结果的几倍接着探；每组匀速发多久（微秒）；最多探多久（微秒，到时不管有没有探完都开始出画面）。
/// 每组发 30 ms 而不是 WebRTC 的 15 ms：接收端是应用读数据报时打的时间戳，程序忙一下几十个包一次读走，
/// 时间段太短测不准（2026-11-26 用户日志里帧的包串测出 Tbps）。
const START_PROBE_FIRST_SCALE: u64 = 4;
const START_PROBE_FURTHER_PERMILLE: u64 = 700;
/// 之后每组按结果的几倍：4 倍时最坏过冲约 5.7 倍（4 ÷ 0.7），瓶颈多排约 140 ms（2026-11-26 独立审查）；
/// WebRTC 第一轮之后也是 2 倍。第一组的 4 倍是对起步码率（只有十几 KB），不算过冲。
const START_PROBE_STEP: u64 = 2;
/// 会话循环多久交一次探测组给节奏器（微秒，被控端 `cc_tick`）：决定发探测组到它真的发出去最多差这么久。
const START_PROBE_TICK_US: u64 = 25_000;
const START_PROBE_SPAN_US: u64 = 30_000;
/// 起步探测每组至少几个包（速率低时 30 ms 只有几个包，延迟回归不稳）。
const START_PROBE_MIN_PACKETS: u32 = 16;
const START_PROBE_MAX_US: u64 = 1_000_000;
/// 起步探测的组号从这里起（和静止探测、网络控制器的探测组号分开）。
const START_PROBE_ID_BASE: u32 = 0x4000_0000;

/// 等一帧证明链路够宽最多等这么久（微秒），到点就不做起步探测、结束“起步”。之后探测本身最多
/// [`START_PROBE_MAX_US`]，所以“起步”最长 3 秒，每个状态都走得完。
/// 2 秒的依据：144 次微软轨迹里“起步”实际持续 0.2–0.8 秒（中位 0.2 秒，最长 0.81 秒），大屏 Wi-Fi 场景 0.46 秒；
/// 2 秒也是“第一幅画面”的门槛。2 秒还没确认的关键帧算下来不可能比起步码率快 2 倍（探测的条件），本来也不会探。
const START_PROBE_WAIT_MAX_US: u64 = 2_000_000;
/// 静止探测发出之后这么久（微秒）没有结果算超时（收不齐的组，接收端要等两份没有新包的反馈才结算，
/// 静止时反馈 1 秒一份，所以最晚约 2 秒多）。
const IDLE_PROBE_TIMEOUT_US: u64 = 3_000_000;
/// 运行中探测的组号从这里起（和起步、静止探测的组号分开）。发送端已经不发运行中探测了（只有旧估计器用它），
/// 接收端还认这个号段：旧的被控端发来的探测组，结果照样带组号发回去。
const RUN_PROBE_ID_BASE: u32 = 0x2000_0000;

/// 起步探测的进度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StartProbe {
    /// 发出第一组的时刻（还在等一帧证明链路够宽时为 `None`）。
    started: Option<Time>,
    /// 起步码率（bps）：门槛按它算（等的时候下界样本会把码率推高，不能按推高后的比）。
    from_bps: u64,
    /// 现在这一组的组号、目标速率、发出的时刻，上一组的目标速率。
    id: u32,
    target_bps: u64,
    sent_at: Time,
    prev_target_bps: u64,
    /// 测到的最高速率。
    best_bps: u64,
    /// 这一组发出之后收到的最高结果（可能混着上一组收尾的结果，到时间再用它下结论）。
    round_bps: u64,
}

/// 连续这么久（微秒）没有任何网络受限的原因、预算桶也判成受限，才算应用受限（进慢）；一出现网络受限的原因
/// 马上不算（出快）。500 ms 是预算桶攒满的时间（[`crate::cc::alr`]，WebRTC 同值）。
const APP_LIMITED_AFTER_US: u64 = 500_000;
/// 编出的帧达到预算的这么多（千分比）就算编码器被码率卡着。
const NEAR_BUDGET_PERMILLE: usize = 800;

/// 帧率已经在最低档、帧还一直装不进预算这么久（微秒）就降分辨率（最后手段）。
const OVERFLOW_DOWN_US: u64 = 2_000_000;

/// 画面发送端。
///
/// 两种用法：
/// - 编码器交给它（[`MediaSender::new`]），每帧调用 [`MediaSender::on_frame`]，编码就在调用的地方做（仿真用这种）；
/// - 编码器放在别的线程（[`MediaSender::detached`]），每帧先 [`MediaSender::start_frame`] 得到任务，
///   编码器线程用 [`encode_job`] 执行，结果交回 [`MediaSender::finish_frame`]。编码期间会话循环照常处理输入。
pub struct MediaSender {
    plan_policy: planner::Policy,
    /// 小帧少付间隔试验（见 [`Self::set_light_slots`]）。
    light_slots: bool,
    /// 节拍不随迟到帧推迟的试验（见 [`Self::set_steady_slots`]）。
    steady_slots: bool,
    /// 见 [`Self::set_short_changes`]。
    short_changes: bool,
    /// 见 [`Self::set_limiter_proof`]。
    limiter_proof: bool,
    timing: planner::Timing,
    cfg: SenderConfig,
    /// 编码器在这里时为 `Some`；放在别的线程时为 `None`，对它的通知攒在 `notes` 里随下一个任务带过去。
    encoder: Option<Box<dyn VideoEncoder>>,
    codec: Codec,
    notes: (Vec<u32>, Option<(u32, u32)>),
    /// 编码器上次报告的“还要不要继续交画面”（编码器在别的线程时用）。
    refine: bool,
    /// 上次在同一静止画面上无法容纳的单步额度。单位 bit/s。
    refine_rate: Option<(Time, u64)>,
    /// 同时只能有一个编码任务。若其间换路、换尺寸或换源，旧报价作废。
    refine_cancelled: bool,
    /// 上次因交网预算不足暂缓。只由下一次成功发布消费。
    deferred: bool,
    network: Network,
    /// 未结算帧只在这里保留，重传数据由 recent 单独持有。
    flight: flight::Flight,
    last_frame: u32,
    reference: reference::Reference,
    // 同一会话内独立块画面不建立 H.264 参考。切回视频时必须重新起链。
    independent_tile: bool,
    stats: SenderStats,
    /// 诊断账，不参与决定（见 [`ledger`]）。
    sharp_times: SharpTimes,
    mechanisms: Mechanisms,
    submitted: Traffic,
    forecast: forecast::Forecast,
    /// 还没有定论的帧的数据分片，留着重传。
    recent: VecDeque<Kept>,
    #[cfg(feature = "h264-recovery-preview")]
    preview: Option<preview::Encoder>,
    stage_identities: Option<crate::stage_feedback::IdentityRing>,
    decode_cadence: decode_cadence::DecodeCadence,
    tail_loss: tail_loss::TailLoss,
    rtt_us: u64,
    /// 纠错方式（握手协商）。
    fec: Fec,
    governor: FpsGovernor,
    /// 上一个真的发出去的帧开始编的时刻，和平滑后的帧间隔（微秒）：每帧预算按它摊码率（见 [`Self::frame_budget_at`]）。
    sent_start: Option<Time>,
    frame_interval_us: u64,
    startup: service::Startup,
    inter_cost: overlap::InterCost,
    /// 上次开编后首次变化。后来的采集继续合并，不重置最早等待时刻。
    input_since: Option<Time>,
    /// 下一次 [`Self::finish_frame`] 用的编码时间（微秒），由编码线程报告。
    encode_us: u64,
    /// 这一帧里打开编码器用了多久（见 [`Self::set_open_time`]）。
    open_us: u64,
    encode_hw: bool,
    /// 编码分辨率（只对 H.264；见 [`crate::scale`]）。
    scale: ScalePolicy,
    /// 编码尺寸要变（画面停下后升回原尺寸、控制端窗口变了）：画面不动也要编一帧。
    refresh: Refresh,
    /// 最近发出的关键帧：(帧号, 发出时间)。
    key_sent: Option<(u32, Time)>,
    /// 控制端显示画面的区域（见 [`FrameJob::view`]）。
    view: Option<(u16, u16)>,
    /// 各模块的决定和原因，连同发生的时间，等会话取走写日志和记录（见 [`Self::take_timed_events`]）。
    events: Vec<(Time, String)>,
    /// 最近一次交进来的时间：没有自己的 `now` 的地方记决定时用（会话循环每一拍都会更新它）。
    clock: Time,
    /// 用到达报告（双方都支持、估计器要它）。
    reports: bool,
    /// 静止时探测（见 [`Self::set_idle_probe`]）：下一次探测的时刻、到下一次的间隔、等结果的那一组。
    idle_probe: bool,
    next_probe: Option<Time>,
    probe_gap: u64,
    probing: Option<ProbeCluster>,
    probes: u32,
    pending_probe: Option<ProbeCluster>,
    /// 起步探测（探完之前不出画面）。
    start_probe: Option<StartProbe>,
    /// 清晰起步（见 [`Self::set_sharp_start`]），默认 `None`。
    sharp: Option<sharp_start::SharpStart>,
    /// 清晰起步准备清晰帧之前的比例。没编出来就让路时还原。
    scale_before_sharp: Option<u16>,
    /// 调用方能用另一个编码器提前编清晰帧（见 [`Self::take_sharp_rehearsal`]）。
    sharp_rehearsal: bool,
    /// 一帧就能补到清晰时一步到位（见 [`Self::set_direct_refine`]）。核心里默认关，产品的被控端打开。
    direct_refine: bool,
    sharp_job: Option<FrameJob>,
    /// 首帧码流里读到的 QP。硬件编码器自己管码控时 [`EncodedFrame::qp`] 是空的。
    stream_qp: Option<u8>,
    /// 发送量受谁限制（见 [`SendLimit`]）：预算桶（发出的量是不是明显少于码率），和最近一次网络受限的原因。
    alr: Alr,
    net_limited: Option<(Time, NetCause)>,
    /// 对端的反馈里探测结果带组号（见 [`Self::set_probe_ids`]）；会话开始的时刻；静止探测发出的时刻。
    probe_ids: bool,
    started: Option<Time>,
    probing_at: Time,
    probing_late: bool,
}

impl std::fmt::Debug for MediaSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaSender")
            .field("codec", &self.codec)
            .field("rate_bps", &self.rate_bps())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl MediaSender {
    /// 创建。
    #[must_use]
    pub fn new(cfg: SenderConfig, encoder: Box<dyn VideoEncoder>) -> Self {
        let codec = encoder.codec();
        Self {
            encoder: Some(encoder),
            ..Self::detached(cfg, codec)
        }
    }

    /// 创建，编码器放在别的地方（见类型说明）。
    #[must_use]
    pub fn detached(cfg: SenderConfig, codec: Codec) -> Self {
        Self {
            plan_policy: planner::Policy::default(),
            timing: planner::Timing::default(),
            network: Network::new(cfg.estimator.build_for_stream(
                codec == Codec::H264,
                cfg.profile,
                cfg.start_bps,
                cfg.min_bps,
                cfg.max_bps,
            )),
            cfg,
            encoder: None,
            codec,
            notes: (Vec::new(), None),
            deferred: false,
            refine: false,
            refine_rate: None,
            refine_cancelled: false,
            flight: flight::Flight::default(),
            last_frame: 0,
            reference: reference::Reference::default(),
            independent_tile: false,
            stats: SenderStats::default(),
            submitted: Traffic::default(),
            forecast: forecast::Forecast::default(),
            recent: VecDeque::new(),
            #[cfg(feature = "h264-recovery-preview")]
            preview: None,
            stage_identities: None,
            decode_cadence: decode_cadence::DecodeCadence::default(),
            tail_loss: tail_loss::TailLoss::default(),
            rtt_us: 0,
            fec: Fec::Xor,
            governor: FpsGovernor::with_policy(cfg.fps, &cfg.policy),
            sent_start: None,
            frame_interval_us: 1_000_000 / u64::from(cfg.fps.max(1)),
            startup: service::Startup::default(),
            inter_cost: overlap::InterCost::default(),
            input_since: None,
            encode_us: 0,
            open_us: 0,
            encode_hw: false,
            refresh: Refresh::default(),
            key_sent: None,
            view: None,
            events: Vec::new(),
            clock: Time::ZERO,
            reports: false,
            light_slots: false,
            steady_slots: false,
            short_changes: false,
            limiter_proof: false,
            idle_probe: false,
            next_probe: None,
            probe_gap: IDLE_PROBE_FIRST_US.saturating_mul(2),
            probing: None,
            probes: 0,
            pending_probe: None,
            start_probe: None,
            sharp: None,
            sharp_times: SharpTimes::default(),
            mechanisms: Mechanisms::default(),
            scale_before_sharp: None,
            sharp_rehearsal: false,
            direct_refine: false,
            sharp_job: None,
            stream_qp: None,
            alr: Alr::new(cfg.start_bps),
            net_limited: None,
            probe_ids: false,
            started: None,
            probing_at: Time(0),
            probing_late: false,
            scale: if codec == Codec::H264 {
                ScalePolicy::new()
            } else {
                ScalePolicy::full()
            },
        }
    }

    /// 仅供仿真续接上一帧之前的帧率历史。不会伪造网络确认、队列或媒体参考。
    #[cfg(feature = "network-trace")]
    pub fn restore_replay_governor(&mut self, governor: FpsGovernor) {
        self.governor = governor;
    }

    /// 编码格式。
    #[must_use]
    pub const fn codec(&self) -> Codec {
        self.codec
    }

    /// 打开到达报告（握手时双方都支持 [`crate::proto::Caps::TRANSPORT_CC`]）。码率控制靠它：不打开时
    /// frame-v1 收不到任何测量，码率停在起步值。
    pub fn set_reports(&mut self, on: bool) {
        self.reports = on;
        if !on {
            self.network.clear_limits();
            self.decode_cadence.clear();
            self.forecast = forecast::Forecast::default();
            for frame in &mut self.recent {
                frame.expedite_tail = false;
            }
        }
    }

    /// 只保已编码/提交身份，不是新的网络容量cache。每认证会话独占。
    pub fn enable_stage_timing(&mut self) {
        let _ = self
            .stage_identities
            .get_or_insert_with(crate::stage_feedback::IdentityRing::default);
    }
    fn stage_identity(
        &self,
        identity: crate::stage_feedback::Identity,
    ) -> Option<crate::stage_feedback::SentIdentity> {
        self.stage_identities.as_ref()?.known_submitted(identity)
    }

    /// 本次会话最后发布的画面是否收到过同帧的解码结果。只读，不消耗网络事件。
    #[must_use]
    pub fn last_decode(&self, now: Time) -> crate::stage_feedback::receipt::LastDecode {
        let Some(ring) = &self.stage_identities else {
            return crate::stage_feedback::receipt::LastDecode::NotNegotiated;
        };
        let published = self
            .recent
            .back()
            .filter(|kept| kept.frame == self.last_frame)
            .map(|kept| kept.published);
        ring.last_decode(self.last_frame, published, now)
    }

    /// 用到达报告。
    #[must_use]
    pub const fn reports(&self) -> bool {
        self.reports
    }

    /// 已成功交网的分项费用。原有 SenderStats 的批准计数另行保留。
    #[must_use]
    pub const fn submitted(&self) -> Traffic {
        self.submitted
    }

    /// 一个数据报交给了网络（`seq` 是数据报头里的序号）。到达报告据此对账。
    pub fn on_packet_sent(&mut self, now: Time, seq: u32, out: &Outgoing) {
        self.on_packet_dispatched(now, seq, out, None);
    }

    /// 交网成功后才记账。没有批次记录时保留未知，不能从控制器回读后续的节奏。
    pub fn on_packet_dispatched(
        &mut self,
        now: Time,
        seq: u32,
        out: &Outgoing,
        dispatch_bps: Option<u64>,
    ) {
        if out.kind == PacketKind::Media && out.flags & FLAG_PARITY == 0 {
            if let (Some(ring), Some((frame, _))) = (&mut self.stage_identities, out.fragment) {
                ring.submitted(frame, now);
            }
        }
        self.touch(now);
        #[cfg(feature = "h264-recovery-preview")]
        self.finish_key_row(out);
        self.submitted.add(out);
        // 发出的画面和重传都从“应用受限”的预算桶里扣
        let size = u64::try_from(out.body.len().saturating_add(HEADER_LEN)).unwrap_or(u64::MAX);
        // （探测包不算：它不是应用要发的量，算进去的话一组探测就把“应用受限”顶掉、接着的一轮被中止）
        if !matches!(out.kind, PacketKind::Probe(_)) {
            self.alr.on_sent(now, size);
        }
        if let PacketKind::Probe(id) = out.kind {
            let p = &mut self.stats.probes;
            let bytes = if id & IDLE_PROBE_ID_BASE != 0 {
                &mut p.idle_bytes
            } else if id & START_PROBE_ID_BASE != 0 {
                &mut p.start_bytes
            } else {
                &mut p.run_bytes
            };
            *bytes = bytes.saturating_add(size);
        }
        let packet = SentPacket {
            seq,
            send_time: now,
            size: u32::try_from(out.body.len().saturating_add(HEADER_LEN)).unwrap_or(u32::MAX),
            kind: out.kind,
            frame: out
                .fragment
                .filter(|_| out.kind == PacketKind::Media && out.flags & FLAG_PARITY == 0)
                .map(|(frame, _)| frame),
        };
        if let Some(sharp) = &mut self.sharp {
            sharp.on_sent(&packet, out.fragment.map(|(frame, _)| frame));
        }
        let fragment = out
            .fragment
            .filter(|_| packet.frame.is_some() || out.kind == PacketKind::Retransmit);
        if let Some(id) = fragment {
            self.network.attempts.sent(id, packet);
        }
        if !self.reports {
            return;
        }
        // 只有真正交网的原始分片携带总片数。
        let kept = packet
            .frame
            .and_then(|frame| self.recent.iter().find(|k| k.frame == frame));
        let total =
            kept.and_then(|k| std::num::NonZeroU32::new(u32::try_from(k.packets.len()).ok()?));
        self.network.sent(packet, fragment, total, dispatch_bps);
        if let Some(k) = kept.filter(|k| k.input != FrameInput::Other) {
            self.network.frame_input(k.frame, k.input);
        }
    }

    /// 定时调用（约 25 ms）：网络控制器的定时任务（应用受限的预算、定期探测）。
    pub fn on_tick(&mut self, now: Time) {
        self.touch(now);
        // 没有包发时预算桶照常累积
        self.alr.set_estimate(self.rate_bps());
        self.alr.on_tick(now);
        let started = *self.started.get_or_insert(now);
        // 估计器按时间结算探测组（最后一份报告可能比结算时刻早到），结果先交回，再看起步探测要不要结束
        let effects = self.network.tick(now);
        self.apply_network(now, effects);
        if let Some(ruling) = self.sharp.as_mut().and_then(|s| s.on_tick(now)) {
            self.rule_sharp_start(now, ruling);
        }
        if self.start_probe.is_some_and(|p| p.started.is_none())
            && now.since(started) >= START_PROBE_WAIT_MAX_US
        {
            // 兜底：这么久没有一帧证明链路是起步码率的 2 倍，不探了（“起步”有了时间上限）
            self.start_probe = None;
            self.event(format!(
                "不做起步探测：{} 秒内没有一帧证明链路是起步码率的 2 倍",
                START_PROBE_WAIT_MAX_US / 1_000_000
            ));
        }
        if self
            .start_probe
            .and_then(|p| p.started)
            .is_some_and(|at| now.since(at) >= START_PROBE_MAX_US)
        {
            self.finish_start_probe(now);
        } else if self.start_probe.is_some_and(|p| p.started.is_some())
            && self.start_probe_settled(now)
        {
            // 这一组的结果该回来了、后面再没有新结果：按这一轮收到的判，不干等到 1 秒
            self.start_probe_decide(now);
        }
        // 静止探测到时间没有结果：超时（每轮探测必有结论）
        // （只下结论、写日志；这一组之后迟到的结果照旧认，行为和没有这个时限时完全一样，见不变量 I3）
        if self.probing.is_some()
            && !self.probing_late
            && now.since(self.probing_at) >= IDLE_PROBE_TIMEOUT_US
        {
            self.probing_late = true;
            self.idle_verdict(ProbeVerdict::TimedOut, "到时间没有结果");
        }
        #[cfg(feature = "network-trace")]
        diag::event("probe.check", TraceKey::None, || {
            format!(
                "enabled={} due_us={:?} gap_us={} active={} target_bps={}",
                self.idle_probe,
                self.next_probe.map(Time::micros),
                self.probe_gap,
                self.probing.is_some(),
                self.rate_bps()
            )
        });
        if self.idle_probe && self.next_probe.is_some_and(|t| now >= t) {
            self.stats.probes.idle_sent = self.stats.probes.idle_sent.saturating_add(1);
            self.probing_at = now;
            self.probing_late = false;
            self.probes = self.probes.wrapping_add(1);
            let id = IDLE_PROBE_ID_BASE | (self.probes & !IDLE_PROBE_ID_BASE);
            self.pending_probe = Some(ProbeCluster {
                id,
                target_bps: self
                    .rate_bps()
                    .saturating_mul(IDLE_PROBE_SCALE)
                    .clamp(self.cfg.min_bps, self.cfg.max_bps),
                packets: IDLE_PROBE_PACKETS,
            });
            self.probing = self.pending_probe;
            self.next_probe = Some(now.plus(self.probe_gap));
            self.probe_gap = self.probe_gap.saturating_mul(2).min(IDLE_PROBE_MAX_GAP_US);
        }
    }

    /// 记一条静止探测的结论。
    fn idle_verdict(&mut self, verdict: ProbeVerdict, text: &str) {
        // 已经按超时下过结论的那一组：迟到的结果、之后的中止只写日志，不再算一次结论
        if std::mem::take(&mut self.probing_late) && verdict != ProbeVerdict::TimedOut {
            self.event(format!("静止探测（已按超时下过结论）之后：{text}"));
            return;
        }
        self.probing_late = verdict == ProbeVerdict::TimedOut;
        if let Some(n) = self.stats.probes.idle_verdicts.get_mut(verdict.index()) {
            *n = n.saturating_add(1);
        }
        self.event(format!("静止探测结论 {}：{text}", verdict.name()));
    }

    /// 对端的反馈里探测结果带组号（握手时双方都支持 [`crate::proto::Caps::PROBE_ID`]）：反馈按带组号的格式解，
    /// 并打开运行中探测。对端是老版本时不打开，反馈格式和探测行为都照旧。带到达报告的反馈格式不带组号。
    pub const fn set_probe_ids(&mut self, on: bool) {
        self.probe_ids = on;
    }

    /// 会话开头探测链路容量（对端支持 [`crate::proto::Caps::PROBE_TRAIN`]、估计器要时打开）。第一幅画面照常按
    /// 起步码率出；第一个关键帧送到、送达速度（扣掉往返）是码率 2 倍以上时，按码率的 4 倍匀速发一组填充包，
    /// 接收端测到的速率达到目标的七成就按结果的 2 倍接着探，直到探不上去或到上限，码率定为测得容量的九成；
    /// 最多 1 秒。探的时候不出新帧（第一幅画面已经出来了，见 [`Self::due`]）。
    /// 为什么（2026-11-26 用户实测，Mac 2880×1800 被控、30 Mbps Wi-Fi）：1 Mbps 起步、靠画面流量慢慢升，
    /// 开头几秒每帧预算只有几 KB，大屏的字糊好几秒。先探测再出第一幅画面在窄带上更差（微软轨迹卡顿 76 → 130 次：
    /// 探测包在瓶颈排几百毫秒、挤爆队列），所以等画面帧证明链路够宽（[`START_PROBE_GATE_PERMILLE`]）才探。
    pub fn set_start_probe(&mut self, on: bool) {
        self.start_probe = (on && self.network.wants_idle_probe()).then_some(StartProbe {
            started: None,
            from_bps: self.rate_bps(),
            id: START_PROBE_ID_BASE,
            target_bps: 0,
            sent_at: Time(0),
            prev_target_bps: 0,
            best_bps: 0,
            round_bps: 0,
        });
    }

    /// 起步探测还没结束（在等第一个关键帧送到，或者在探）。
    #[must_use]
    pub const fn start_probing(&self) -> bool {
        self.start_probe.is_some()
    }

    /// 关键帧比最后采纳的样本新时，先查它实际取得的服务。仅有控制 ACK 才退回旧样本。
    fn scale_rate(&self, now: Time) -> Option<u64> {
        let target = self.rate_bps();
        if self.codec != Codec::H264 || !self.reports {
            return Some(target);
        }
        let Some(sample) = self
            .network
            .frame_observation()
            .filter(|s| s.frame < self.reference.anchor())
        else {
            return Some(target);
        };
        // 例如实测恰在保持区间，无需调速，但本次交付已发生。它只给已有目标封顶，
        // 不抬码率、不授予独立下界资格，也不改变关键帧耗时保护。
        let age = self.cfg.policy.rate_stale_after_us;
        if let Some(delivered) = self
            .network
            .delivered_on_frame(self.reference.anchor(), now, age)
        {
            return Some(target.min(delivered));
        }
        if sample.kind.independent() && sample.valid_at(now, age) {
            Some(target.min(sample.bps))
        } else {
            None
        }
    }

    /// 逐包报告先更新原始证据，再处理本次确认，最后消费一次性探测机会。
    fn apply_feedback(
        &mut self,
        now: Time,
        feedback: &Feedback,
        ext: Extension,
        update: FeedbackUpdate,
        settled: impl FnMut(Settlement),
    ) {
        #[cfg(feature = "network-trace")]
        diag::event("feedback.evidence", TraceKey::None, || {
            format!(
                "candidate_bps={:?} observation={:?} newer_gap={} reference={}",
                update.probe_candidate_bps,
                update.observation,
                update.newer_gap,
                self.reference.anchor()
            )
        });
        self.apply_network(now, update.effects);
        // 静止升级在 observe 内判断。先撤销旧资格，原片缺口不需要构成调速样本。
        if self.codec == Codec::H264 && (update.observation.is_some() || update.newer_gap) {
            self.scale.withdraw_confirmation();
        }
        let candidate = update.probe_candidate_bps.or_else(|| {
            let bps = self.partial_ack_probe(now, feedback)?;
            self.event(format!(
                "首帧到达报告不全，按已确认原片核对起探资格 {} kbps",
                bps / 1000
            ));
            Some(bps)
        });
        self.commit_observation(now, feedback, ext, settled);
        // ACK 可能改变参考帧。结算之后，像素资格和起探各消费自己的输入。
        if let Some(sample) = update.observation.filter(|_| !update.newer_gap) {
            self.confirm_successor(now, sample);
        }
        if let Some(candidate) = candidate {
            self.probe_on_candidate(now, candidate);
        }
    }

    /// 原尺寸硬编首帧已签收，但中间一份到达报告可能永远不来。
    /// 后续微动帧通常只有一片，不能独立起探。仅在首帧期限内且网络画像
    /// 判为低排队时核对已有原片，沿用原有两倍门槛和发送预算。
    fn partial_ack_probe(&self, now: Time, feedback: &Feedback) -> Option<u64> {
        if !self.encode_hw
            || !self.reports
            || self.codec != Codec::H264
            || self.scale.permille() != crate::scale::FULL_PERMILLE
            || self.start_probe.is_none_or(|p| p.started.is_some())
        {
            return None;
        }
        let (frame, published) = self.key_sent?;
        if frame != 1
            || !self.key_pending()
            || feedback.floor != frame
            || !feedback.confirms(frame)
            || feedback.loss_permille != 0
            || feedback.queue_delay_us >= self.profile().low_delay_us
            || now.since(published) > self.cfg.deadline_us
        {
            return None;
        }
        self.network.partial_probe_bound(frame, START_PROBE_SPAN_US)
    }

    /// 只消费这份报告的新证据，不回读估计器缓存。速率、帧号与有效期属于同一帧。
    fn confirm_successor(&mut self, now: Time, sample: FrameObservation) {
        let age = self.cfg.policy.rate_stale_after_us;
        if self.codec == Codec::H264
            && sample.kind == FrameEvidence::LowerBound
            && sample.frame > self.reference.anchor()
            && sample.valid_at(now, age)
            && !self.key_pending()
        {
            self.scale
                .confirm_pixels(sample.bps, sample.sent_at.plus(age));
        }
    }

    /// 测完一帧，起探候选达到起步码率的 2 倍以上就开始探。独立下界另由原片确认。
    /// 可能有抖动拉长收包跨度。未达到门槛就继续等下一帧，直至 [`START_PROBE_WAIT_MAX_US`]。
    fn probe_on_candidate(&mut self, now: Time, candidate_bps: u64) {
        let Some(p) = self.start_probe.filter(|p| p.started.is_none()) else {
            return;
        };
        if self.sharp.as_ref().is_some_and(|s| s.holds_probe()) {
            return;
        }
        if candidate_bps.saturating_mul(1000) < p.from_bps.saturating_mul(START_PROBE_GATE_PERMILLE)
        {
            return;
        }
        if self.key_pending() {
            self.event("逐包测量已处理，关键帧未确认，本次不启动探测".to_owned());
            return;
        }
        if let Some(p) = self.start_probe.as_mut() {
            p.started = Some(now);
        }
        self.event(format!(
            "起步探测：原片试发候选 {} kbps（起步码率 {} kbps 的 2 倍以上），探测链路多宽",
            candidate_bps / 1000,
            p.from_bps / 1000
        ));
        // 清晰起步的首帧已经把码率量到接近真值，第一组按后续各组的倍数探，不再乘 4
        let scale = if self.sharp.is_some() {
            START_PROBE_STEP
        } else {
            START_PROBE_FIRST_SCALE
        };
        let target = self
            .rate_bps()
            .saturating_mul(scale)
            .clamp(self.cfg.min_bps, self.cfg.max_bps);
        self.start_cluster(now, target);
    }

    /// 发一组起步探测：按 `target_bps` 匀速发 [`START_PROBE_SPAN_US`]。
    fn start_cluster(&mut self, now: Time, target_bps: u64) {
        let Some(p) = self.start_probe.as_mut() else {
            return;
        };
        p.id = p.id.wrapping_add(1) | START_PROBE_ID_BASE;
        p.prev_target_bps = p.target_bps;
        p.target_bps = target_bps;
        p.sent_at = now;
        p.round_bps = 0;
        let bytes = target_bps.saturating_mul(START_PROBE_SPAN_US) / 8_000_000;
        let packets = u32::try_from(bytes / u64::from(crate::cc::probe::PROBE_PACKET_BYTES))
            .unwrap_or(u32::MAX)
            .max(START_PROBE_MIN_PACKETS);
        self.pending_probe = Some(ProbeCluster {
            id: p.id,
            target_bps,
            packets,
        });
        self.event(format!(
            "起步探测：按 {} kbps 发 {packets} 个包",
            target_bps / 1000
        ));
    }

    /// 估计器只交回测量，探测状态与后续动作属于发送端。
    fn apply_network(&mut self, now: Time, effects: Effects) {
        self.events
            .extend(effects.notes.into_iter().map(|note| (now, note)));
        for (id, bps) in effects.probes {
            if self.codec == Codec::H264 && self.reports && id & IDLE_PROBE_ID_BASE != 0 {
                self.record_idle_sample(id, bps);
            } else if id & START_PROBE_ID_BASE != 0
                && self
                    .start_probe
                    .is_some_and(|p| p.id == id && p.started.is_some())
            {
                // 逐包估计器对每组只结算一次。已知组号的低值无需再等一轮 RTT。
                self.record_start_probe(now, bps, true);
            }
        }
    }

    fn probe_reached_target(bps: u64, target: u64) -> bool {
        bps.saturating_mul(1000) >= target.saturating_mul(START_PROBE_FURTHER_PERMILLE)
    }

    /// 估计器已经处理了这组到达记录。这里只按实际组号结算一次，不能重复更新码率。
    fn record_idle_sample(&mut self, id: u32, bps: u64) {
        let Some(probe) = self.probing.take_if(|p| p.id == id) else {
            return;
        };
        let decision = if Self::probe_reached_target(bps, probe.target_bps) {
            ProbeVerdict::Confirmed
        } else {
            ProbeVerdict::Denied
        };
        self.idle_verdict(
            decision,
            &format!(
                "组 {id}，目标 {} kbps，实测 {} kbps",
                probe.target_bps / 1000,
                bps / 1000
            ),
        );
    }

    /// 起步探测有了一个结果（接收端测得的包串速率）。
    fn start_probe_result(&mut self, now: Time, result_bps: u64) {
        self.record_start_probe(now, result_bps, false);
    }

    fn record_start_probe(&mut self, now: Time, result_bps: u64, same_group: bool) {
        let Some(p) = self.start_probe.as_mut() else {
            return;
        };
        // 反馈里的包串速率也可能是帧的：比这一组的发送速率高的不算（匀速发的组测不出更高）
        let result_bps = result_bps.min(p.target_bps);
        p.best_bps = p.best_bps.max(result_bps);
        p.round_bps = p.round_bps.max(result_bps);
        // 反馈不带组号：上一组收尾的结果可能在这一组之后才到。比上一组的目标高的一定是这一组的，马上判；
        // 否则先记着，等这一组的结果有时间回来（见 `start_probe_settled`）再用这一轮收到的最高值判
        if !same_group && result_bps <= p.prev_target_bps && !self.start_probe_settled(now) {
            self.event(format!(
                "起步探测：收到 {} kbps，可能是上一组的，等这一组的结果",
                result_bps / 1000
            ));
            return;
        }
        self.start_probe_decide(now);
    }

    /// 这一组的结果有时间回来了（往返 + 一组的时长 + 交给节奏器的等待 + 估计器结算一组前等的
    /// [`crate::framecc::PROBE_SETTLE_US`] + 一次反馈间隔）。
    ///
    /// 以前没算估计器结算前等的 30 ms：局域网复刻种子 10 的第一组结果和截止时刻同一毫秒到，先判了“没测到结果”，
    /// 起步探测只探了一组（链路 25 Mbps，探到 4.2 Mbps 就停）。
    fn start_probe_settled(&self, now: Time) -> bool {
        let rtt = if self.rtt_us > 0 {
            self.rtt_us
        } else {
            100_000
        };
        self.start_probe.is_some_and(|p| {
            now.since(p.sent_at)
                >= rtt.saturating_add(
                    START_PROBE_SPAN_US
                        + START_PROBE_TICK_US
                        + crate::framecc::PROBE_SETTLE_US
                        + 20_000,
                )
        })
    }

    /// 按这一轮收到的最高结果判：达到目标的七成就接着探，否则探完。
    fn start_probe_decide(&mut self, now: Time) {
        let Some(p) = self.start_probe else {
            return;
        };
        let further = Self::probe_reached_target(p.round_bps, p.target_bps);
        if self.reports && further && p.round_bps != 0 {
            self.startup.confirmed(p.round_bps);
        }
        if further && p.target_bps < self.cfg.max_bps {
            let next = p
                .round_bps
                .saturating_mul(START_PROBE_STEP)
                .min(self.cfg.max_bps);
            self.start_cluster(now, next);
        } else {
            self.finish_start_probe(now);
        }
    }

    /// 起步探测协调结束：逐包模式已在FrameCc结算，旧反馈模式此处提交汇总结果。
    fn finish_start_probe(&mut self, now: Time) {
        let Some(p) = self.start_probe.take() else {
            return;
        };
        let took = p.started.map_or(0, |t| now.since(t) / 1000);
        if p.best_bps == 0 {
            self.event(format!(
                "起步探测 {took} ms 没测到结果，按起步码率 {} kbps 出画面",
                self.rate_bps() / 1000
            ));
            return;
        }
        let from = self.rate_bps();
        if !self.reports {
            // 旧反馈没有FrameCc逐包组结算，仍需在这里提交一次。
            // 逐包模式不把Capacity/Unused的汇总best重新作为Probed采样。
            self.network.legacy_probe(now, p.best_bps);
        }
        self.drain_notes(now);
        self.event(format!(
            "起步探测 {took} ms结束：最高报告 {} kbps，码率 {} → {} kbps",
            p.best_bps / 1000,
            from / 1000,
            self.rate_bps() / 1000
        ));
    }

    /// 画面静止时定期探测链路（对端支持 [`crate::proto::Caps::PROBE_TRAIN`]、估计器要时打开）：停下 2 秒后
    /// 发一组几个填充包，之后间隔翻倍（4、8、16 秒），最长 30 秒一次。接收端测包串速率随反馈带回，链路明显变差时
    /// 按它降码率。2 秒而不是 1 秒：操作之间停 1 秒很常见，那时探测只有扰动（微软轨迹 ms-05729 最长卡顿 304 → 496 ms，
    /// 一次也没触发降码率）；2 秒时 8 条轨迹和不探测逐项相同，e2e drop-while-idle 最长等待 820 → 651 ms。
    /// 为什么：经典算法只靠视频帧测容量，静止时链路变差了不知道，一动就按老码率编大帧（e2e drop-while-idle：
    /// 20 → 2 Mbps 时切窗口的帧 222 KB、等了 1.2 秒）。WebRTC 应用受限时每 5 秒探一次；这里开头密、之后退避，
    /// 一小时的静止约 1 MB（中继流量是成本）。
    pub fn set_idle_probe(&mut self, on: bool) {
        self.idle_probe = on && self.network.wants_idle_probe();
    }

    /// 取走要发的探测组（交给节奏器）。
    pub fn take_probes(&mut self) -> Vec<ProbeCluster> {
        self.pending_probe.take().into_iter().collect()
    }

    /// 节奏器的发送速率：网络控制器给的（目标的 1.1 倍）；老的估计器按老规则（`legacy_pacing` 是
    /// `PEERDESK_PACE` 开关，见 [`crate::pacer::rate_for`]）。
    #[must_use]
    pub fn pacing_bps(&self, legacy_pacing: bool) -> u64 {
        let rates = self.network.rates();
        rates
            .pacing_bps
            .filter(|_| self.reports)
            .unwrap_or_else(|| crate::pacer::rate_for(legacy_pacing, rates.target_bps))
    }

    /// 本次出队使用的速率。修复额度不参与编帧、队列忙闲判断或原片的发送速率估计。
    #[must_use]
    pub fn dispatch_bps(&self, now: Time, pacer: &crate::pacer::Pacer, legacy_pacing: bool) -> u64 {
        let normal = self.pacing_bps(legacy_pacing);
        if !self.reports {
            return normal;
        }
        if let Some(pace) = self.sharp.as_ref().and_then(|s| s.pace_bps()) {
            return pace.min(self.cfg.max_bps);
        }
        // 发生过本地积压超龄且最近反馈仍有排队。新媒体先用可持续目标，
        // 不把为修复准备的短时速度交给新视频。
        if pacer.restarting_media(now)
            && self
                .last_observation()
                .is_some_and(|o| o.feedback.queue_delay_us != 0)
        {
            return normal.min(self.rate_bps());
        }
        if let Some((frame, cap)) = self.network.recovery_drain(now) {
            if cap < normal && pacer.can_trial(frame, normal) {
                return cap;
            }
        }
        if let Some((frame, trial)) = self.network.recovery_trial(now) {
            let trial = trial.min(self.cfg.max_bps);
            if trial > normal && pacer.can_trial(frame, trial) {
                return trial;
            }
        }
        self.network
            .repair_pacing_bps(now)
            .map_or(normal, |repair| pacer.dispatch_bps(normal, repair))
    }

    /// 网络控制器的一行状态（诊断日志用；老的估计器没有）。
    #[must_use]
    pub fn controller_line(&self) -> Option<String> {
        self.network.state_line().filter(|_| self.reports)
    }

    /// 当前码率。
    #[must_use]
    pub fn rate_bps(&self) -> u64 {
        self.network.encoding_bps_at(self.clock)
    }

    /// 计数。
    #[must_use]
    pub const fn stats(&self) -> SenderStats {
        self.stats
    }

    /// 清晰起步各步的时刻，诊断用。
    #[must_use]
    pub const fn sharp_times(&self) -> SharpTimes {
        self.sharp_times
    }

    /// 各项新机制起作用的累计次数，诊断用。
    #[must_use]
    pub fn mechanisms(&self) -> Mechanisms {
        Mechanisms {
            size_proof: self.network.size_proof_hits(),
            key_loss_proof: self.scale.key_loss_proofs(),
            ..self.mechanisms
        }
    }

    /// 当前帧率（CPU 跟不上或内容装不进预算时会低于设定值）。
    #[must_use]
    pub fn fps(&self) -> u32 {
        self.governor.fps()
    }

    /// 只读诊断。编码占用和内容预算分开记录，不由有效帧率猜测降档原因。
    #[must_use]
    pub const fn fps_limits(&self) -> crate::governor::FpsLimits {
        self.governor.limits()
    }

    /// 连续输入已产生变化，但上一帧开始后尚未过一拍。只约一次重查，
    /// 到时仍需通过 request_frame。旧反馈起步探测不能反复唤醒。
    #[must_use]
    pub fn input_retry_at(&self, now: Time) -> Option<Time> {
        if self.codec() != Codec::H264 || self.cfg.fps > 60 || self.governor.due(now) {
            return None;
        }
        if self.light_slots {
            return self.governor.content_slot().filter(|at| *at > now);
        }
        self.governor.next_slot()
    }

    /// 小帧少付间隔试验，默认关。因内容装不进预算降了帧率之后，新变化只等上一帧实际用掉的那部分间隔
    /// （见 [`FpsGovernor::content_slot`]）。静止补清仍按整拍，CPU 和远端解码的限制不变。
    pub const fn set_light_slots(&mut self, on: bool) {
        self.light_slots = on;
    }

    /// 节拍不随迟到的帧推迟（见 [`FpsGovernor::set_steady_slots`]），没到节拍的画面变化也和真实输入一样
    /// 在约好的时刻重查，不等下一次采集或定时节拍；画面和节拍错开时每秒最多提前开编一次对齐；
    /// 攒着两帧成品时，第二次取回不再占一拍。这里默认关，产品的会话默认打开。
    pub const fn set_steady_slots(&mut self, on: bool) {
        self.steady_slots = on;
        self.governor.set_steady_slots(on);
    }

    /// 密集丢包时，先确认是限速器丢的才给大帧分段限速，核心库默认关。
    ///
    /// 限速器有余额就不丢。空闲一会儿以后头几个包也按差不多的比例丢，就是和发送速率无关的随机丢包，
    /// 量到的“放行量”只是自己发了多少，不能拿来限速。分不清时照旧。
    pub const fn set_limiter_proof(&mut self, on: bool) {
        self.limiter_proof = on;
    }

    /// 占线太短的小帧不能把容量估计往下降，核心库默认关。
    ///
    /// 宽网上几 KB 的帧占线一两毫秒，收端晚醒几毫秒就像是链路慢了几倍。已经在排队、或者拉长了两百毫秒以上时照旧。
    pub fn set_size_proof(&mut self, on: bool) {
        self.network.set_size_proof(on);
    }

    /// 丢过包的关键帧送得慢，不能当成链路慢、把画面留在半分辨率，核心库默认关。
    pub const fn set_key_loss_proof(&mut self, on: bool) {
        self.scale.set_key_loss_proof(on);
    }

    /// 大片变化（视频、拖动）的帧按占线 10 毫秒定大小，不占满一个帧间隔，核心库默认关。
    ///
    /// 20 Mbps 上 60 帧的视频每帧都按一个帧间隔（约 16 毫秒）定大小，画面出来得晚在排线上。打开后变化占到画面
    /// 百分之三以上的帧才收紧，QP 最多抬到 20（仍然清晰）；打字、滚动几行这样的小变化照旧，停下来以后的补清晰也照旧。
    pub const fn set_short_changes(&mut self, on: bool) {
        self.short_changes = on;
    }

    pub(super) fn change_due(&self, now: Time) -> bool {
        let light =
            self.light_slots && self.governor.fit_limited() && self.governor.content_due(now);
        (light || self.governor.early_due(now))
            && (self.reports || self.start_probe.is_none_or(|p| p.started.is_none()))
            && self.decode_retry_at(now).is_none()
    }

    /// 远端持续解码积压时，再取最新画面的最早时刻。没有计时回报时不加限制。
    #[must_use]
    pub fn decode_retry_at(&self, now: Time) -> Option<Time> {
        let slot = self.decode_cadence.slot(now, self.sent_start?)?;
        (slot > now).then_some(slot)
    }

    /// 解码耗时预留，核心库默认关，被控端会话和 [`Self::set_slow_decode`] 一起打开：按控制端回报的解码耗时提前留够帧间隔，不等队列积压。
    ///
    /// “解码排队限帧”要队列积起来才限，静止四分之一秒就忘，每次重新动起来都要再积一次。打开后一直记着
    /// 一帧要解多久和波动多大，动起来的第一帧起就按它排；画面静止时记着，几十秒才慢慢放开。排队限帧照旧兜底。
    /// 解得比满帧快的机器不受影响。
    pub const fn set_decode_pacing(&mut self, on: bool) {
        self.decode_cadence.set_learns(on);
    }

    /// 慢解码限帧，核心库默认关，被控端会话和 [`Self::set_decode_pacing`] 一起打开：控制端一帧要解 50 毫秒以上时，“解码排队限帧”也跟得上。
    ///
    /// 平时帧间隔最多放宽到 50 毫秒，这样的机器队列照样越积越长；回报晚过 650 毫秒又一律不认，
    /// 限帧随即过期，回到满帧，再也恢复不了（仿真里一帧 65 毫秒，延迟涨到 13 秒）。打开后最多放宽到
    /// 160 毫秒，回报是在对端排队才晚的照样算数。
    pub const fn set_slow_decode(&mut self, on: bool) {
        self.decode_cadence.set_wide(on);
    }

    /// 远端解码积压时放宽到的帧间隔（微秒），没限为 `None`。只读诊断。
    #[must_use]
    pub fn decode_interval_us(&self, now: Time) -> Option<u64> {
        self.decode_cadence.interval(now)
    }

    /// 按当前帧率，到时间编下一帧了吗。
    #[must_use]
    pub fn due(&self, now: Time) -> bool {
        // 老的反馈格式：起步探测在探的时候不出新帧，反馈里的包串速率不分探测组和帧，帧混进来会把结果顶高
        // （2026-11-26 独立审查）。到达报告按组号分开测探测组（见 `crate::framecc`），帧照常出。
        // 探测要几轮、三百毫秒上下；探的时候不出帧，局域网复刻 12 个种子里 8 个在这期间冻结（最长等 371 ms），
        // 照常出帧后 0 个，144 场窄带看不出差别（`docs/research/V1-framecc.md` 3.3）。
        (self.reports || self.start_probe.is_none_or(|p| p.started.is_none()))
            && self.governor.due(now)
            && self.decode_retry_at(now).is_none()
    }

    /// 编码线程报告这一帧编了多久（微秒）、是不是硬件编码（流水线的，CPU 过载门限放宽），
    /// 在 [`Self::finish_frame`] 之前调用。只算在算的时间：等显卡读回、等锁的时间调用方要先扣掉
    /// （[`crate::video::EncodeTiming::wait_us`]），那不是 CPU 跟不上。
    pub const fn set_encode_time(&mut self, us: u64, hardware: bool) {
        self.encode_us = us;
        self.encode_hw = hardware;
    }

    /// 这一帧的编码时间里有多少是打开编码器（微秒），在 [`Self::finish_frame`] 之前调用。
    ///
    /// 只给清晰起步的预告用：清晰帧和首帧一样大时用的是已经打开的编码器。2027-01-02 真机（Intel 核显）
    /// 打开要 620–760 毫秒、编一帧只要 10 毫秒，预告把两者算在一起，15 场里 15 场都成了“赶不上”。
    pub const fn set_open_time(&mut self, us: u64) {
        self.open_us = us;
    }

    // 提前输入借的是一帧的交网机会。编码耗时不算网络已经服务，
    // 首片真正交网一拍后归还；提前收到这帧的回执则立即归还。
    fn input_slot_busy(&self, now: Time) -> bool {
        self.recent.back().is_some_and(|k| {
            k.following == FollowingCapture::Borrowed
                && self.flight.contains(k.frame)
                && self.network.attempts.first(k.frame).is_none_or(|first| {
                    self.input_since.is_some()
                        && now.since(first) < 1_000_000 / u64::from(self.fps())
                })
        })
    }

    // 提前输入若经过一轮反馈仍未结算，而紧随的增量帧已经交网，
    // 最多等到后者自己的回执机会。只合并后续采集，不迟滞静止细化或独立帧修复。
    fn awaiting_input_receipt(&self, now: Time) -> bool {
        if self.input_since.is_none() {
            return false;
        }
        let mut pending = self.recent.iter().rev();
        let (Some(latest), Some(early)) = (pending.next(), pending.next()) else {
            return false;
        };
        if early.following != FollowingCapture::Borrowed
            || early.frame <= self.reference.anchor()
            || early.frame.checked_add(1) != Some(latest.frame)
            || !self.flight.contains(early.frame)
            || !self.flight.contains(latest.frame)
        {
            return false;
        }
        let wait = self.resend_after_us();
        self.network
            .attempts
            .first(early.frame)
            .is_some_and(|t| now.since(t) >= wait)
            && self
                .network
                .attempts
                .first(latest.frame)
                .is_some_and(|t| now.since(t) < wait)
    }

    // 只缩短排在同源修复之后的第一次输入等待。仍受原在途字节、节奏器和帧率限制，
    // 不改变 key_pending、参考帧、重传与过期判定。新帧一发布就关闭这个机会。
    fn can_follow_repair(&self, now: Time) -> bool {
        self.recent.back().is_some_and(|k| {
            k.frame == self.reference.anchor()
                && k.following == FollowingCapture::NewInput
                && self.network.attempts.last_complete(k.frame).is_some()
                && self.inter_cost.repair_ready(
                    now,
                    self.resend_after_us(),
                    overlap::Recovery::new(
                        self.fec,
                        k.packets.len(),
                        self.flight
                            .frames()
                            .find(|f| f.id == k.frame)
                            .and_then(|f| f.progress.map(|(_, count)| count)),
                    ),
                    self.network.attempts.retries(k.frame),
                )
        })
    }

    // 恢复帧的确认只结清恢复本身。第一次提前输入尚未结算时，
    // 后续输入仍允许正常开编，但不能恢复跨帧借用。
    fn borrowed_input(&self) -> Option<&Kept> {
        self.recent.iter().find(|kept| {
            kept.following == FollowingCapture::Borrowed
                && kept.frame > self.reference.anchor()
                && self.flight.contains(kept.frame)
        })
    }

    fn awaiting_borrowed_input(&self) -> bool {
        self.borrowed_input().is_some()
    }

    // 首片真正交网才开始计时。只用当前发送历史和本地需求，不预知下一次输入。
    fn refinement_window(&self, now: Time, input: &Kept) -> Option<budget::RefinementWindow> {
        let demand = self.frame_demand(self.input_since.is_some());
        if !demand.encoder
            || demand.changed
            || demand.loss_notice
            || demand.refresh != Refresh::default()
            || self.key_pending()
            || self
                .network
                .attempts
                .last_complete(self.recent.back()?.frame)
                .is_none()
        {
            return None;
        }
        let first = self.network.attempts.first(input.frame)?;
        let payload_bytes = self
            .recent
            .iter()
            .rev()
            .take_while(|k| k.frame >= input.frame)
            .fold(0u64, |total, k| total.saturating_add(k.bytes));
        Some(budget::RefinementWindow {
            first_frame: input.frame,
            elapsed_us: now.since(first),
            payload_bytes,
        })
    }

    fn resend_after_us(&self) -> u64 {
        let queue = self
            .last_observation()
            .map_or(0, |o| u64::from(o.feedback.queue_delay_us));
        self.rtt_us.saturating_add(queue).max(1)
    }

    /// 只读在途快照。下限取上个发布间隔的预算，不预支本次额度。
    #[must_use]
    pub fn admission(&self, now: Time) -> Admission {
        self.admission_for(now, self.path_budget(self.clock))
    }

    fn admission_for(&self, now: Time, path: resources::Path) -> Admission {
        let recent = self
            .flight
            .recent_bytes(now, Admission::recent_us(self.rtt_us));
        let mut state = Admission::new(
            self.rtt_us,
            path.target_bps,
            path.inputs(self).share(self.frame_interval_us).bytes,
            recent.body,
            // 仍按真实在途字节和发送队列限流。只移除没有依赖的参考等待。
            self.key_pending() && !self.independent_tile
                || self.sharp.as_ref().is_some_and(|s| s.blocks_next()),
        );
        state.reference_reserve = recent.reference;
        state.follow_repair = state.key_pending && self.can_follow_repair(now);
        state.input_slot_busy = self.input_slot_busy(now);
        state.awaiting_input_receipt = self.awaiting_input_receipt(now);
        state
    }

    #[must_use]
    pub fn in_flight_full(&self, now: Time) -> bool {
        self.admission(now).blocked()
    }

    /// 实际开编入口。返回同一拍的决策与独立的受限条件，避免跟踪端重问一次。
    /// 编码器忙时不推进发送端时钟，也不改变应用受限统计。
    #[must_use]
    pub fn request_frame(
        &mut self,
        now: Time,
        wanted: bool,
        encoding: bool,
        pacer_busy: bool,
    ) -> Opportunity {
        if !encoding {
            self.touch(now);
        }
        self.record_opportunity(
            now,
            Opportunity {
                wanted,
                encoding,
                pacer_busy,
                due: self.due(now),
                admission: self.admission(now),
            },
        )
    }

    fn record_opportunity(&mut self, now: Time, state: Opportunity) -> Opportunity {
        if let Decision::Network(block) = state.decision() {
            let cause = match block {
                Block::Reference => NetCause::KeyPending,
                Block::InFlight | Block::Pacer => NetCause::FrameBlocked,
            };
            self.net_event(now, cause);
        }
        state
    }

    /// 同步调用时编码器总是可用。与分离编码线程共用同一套判定。
    pub fn frame_gate(&mut self, now: Time, wanted: bool, pacer_busy: bool) -> bool {
        self.request_frame(now, wanted, false, pacer_busy)
            .decision()
            == Decision::Start
    }

    /// 记一次网络受限的原因（进诊断记录的 [`SendLimit`]）。
    fn net_event(&mut self, now: Time, cause: NetCause) {
        self.net_limited = Some((now, cause));
    }

    /// 发送量现在是被谁限制的（每份反馈判一次，交给估计器）。
    fn send_limit(&mut self, now: Time) -> SendLimit {
        // 持续性的原因：只要还成立，就一直算网络受限
        if self.key_pending() {
            self.net_event(now, NetCause::KeyPending);
        } else if self.governor.fit_limited() {
            self.net_event(now, NetCause::FpsReduced);
        } else if self.scale.permille() < crate::scale::FULL_PERMILLE {
            self.net_event(now, NetCause::ScaleReduced);
        }
        let (at, cause) = *self.net_limited.get_or_insert((now, NetCause::Start));
        if now.since(at) < APP_LIMITED_AFTER_US {
            SendLimit::Network(cause)
        } else if self.alr.in_alr() {
            SendLimit::App
        } else {
            SendLimit::Network(NetCause::UsingRate)
        }
    }

    /// 编码器把这一帧丢了（硬件码控：预算放不下一帧）。这是网络受限——有画面要发、是码率不让发——
    /// 不能等 500 ms 没发东西就判成应用受限：应用受限不升码率，画面会一直停着
    /// （2026-11-27 用户日志，Mac：码率 344 kbps、编码器每秒丢 30–50 帧，停了 8 秒，`P-fps-bitrate.md` M2）。
    pub fn encoder_dropped(&mut self, now: Time) {
        self.net_event(now, NetCause::EncoderDropped);
    }

    /// 控制端已操作，画面可能还没来得及更新。立即结束首屏加速。
    pub const fn end_startup_refinement(&mut self) {
        self.startup.stop();
    }

    /// 采集到的画面变了（编码器在别的线程时由会话循环调用；[`Self::on_frame`] 自己会调）。
    /// 用来判断画面是不是停下了（见 [`crate::scale`]）。
    pub fn screen_changed(&mut self, now: Time) {
        self.touch(now);
        self.cancel_refine();
        self.startup.changed(now);
        self.scale.on_change(now);
        self.note_overlap(now);
        self.input_since.get_or_insert(now);
        self.timing.last_change = Some(now);
        if let Some(latest) = self.recent.back_mut() {
            latest.following = match latest.following {
                FollowingCapture::IdleRepair => FollowingCapture::NewInput,
                FollowingCapture::AwaitingReceipt(_) => FollowingCapture::WaitForAck,
                other @ (FollowingCapture::WaitForAck
                | FollowingCapture::NewInput
                | FollowingCapture::Borrowed) => other,
            };
        }
    }

    /// 显卡交来的首幅 NV12 已经定了尺寸，编码器直接用它。让首帧预算、关键帧
    /// 像素计数和下一次采集使用同一比例，避免原尺寸 → 半尺寸 → 原尺寸。
    /// 只在第一次设置采集目标时调用；后续仍由链路和持续超预算决定是否缩放。
    pub fn align_first_capture(&mut self, frame: &Frame, native: Option<(u16, u16)>) {
        if matches!(frame, Frame::Gpu(_))
            && native.map(crate::scale::even_size) == Some(frame.size())
            && self.codec == Codec::H264
            && self.last_frame == 0
        {
            self.scale.start_native();
        }
    }

    /// 仅供仿真做对照：软件编码也从原尺寸起步（显卡首帧走 [`Self::align_first_capture`]，本来就是原尺寸）。
    /// 已经编过帧之后不起作用。产品代码不调用。
    pub fn start_at_native_size(&mut self) {
        if self.codec == Codec::H264 && self.last_frame == 0 {
            self.scale.start_native();
        }
    }

    /// 清晰起步，核心库默认关，两端会话协商到 [`crate::proto::Caps::SHARP_START`] 就打开：半分辨率首帧整帧（原尺寸首帧的最前一串）背靠背发，接收端按到达间隔判断
    /// 要不要等清晰帧，要等就紧接着按原尺寸、固定 QP 编一帧（见 [`sharp_start`]）。接收端要同时打开
    /// [`MediaReceiver::set_sharp_start`]。需要到达报告；已经编过帧之后不起作用。
    pub fn set_sharp_start(&mut self, on: bool) {
        if self.codec == Codec::H264 && self.last_frame == 0 {
            self.sharp = on.then(|| sharp_start::SharpStart::new(self.clock));
        }
    }

    /// 对端不支持清晰起步时，首帧最前一串包也背靠背发，量到链路速率剩下的就按它送（见 [`sharp_start`]）。
    /// 只要到达报告，接收端不用改。核心库默认关；清晰起步打开时它自己就量，这里不起作用。已经编过帧之后不起作用。
    ///
    /// 为什么（2027-01-02 真机，手机控制 Mac）：首个关键帧 105 KB 按 1750 kbps 匀速放行，光发就要 480 毫秒，
    /// 链路其实有 20–30 Mbps。
    pub fn set_start_train(&mut self, on: bool) {
        if self.codec == Codec::H264 && self.last_frame == 0 && self.sharp.is_none() {
            self.sharp = on.then(|| sharp_start::SharpStart::train_only(self.clock));
        }
    }

    /// 接收端在等时，下一帧就是清晰关键帧。
    fn arm_sharp_key(&mut self, now: Time) -> Option<u8> {
        if let Some(sharp) = self.sharp.as_ref().filter(|_| self.last_frame == 0) {
            // 时限从会话开始算，和控制端的等待同一个起点
            let origin = self.started.unwrap_or(now);
            self.sharp = self.reports.then(|| {
                if sharp.only_train() {
                    sharp_start::SharpStart::train_only(origin)
                } else {
                    sharp_start::SharpStart::new(origin)
                }
            });
        }
        self.sharp
            .as_ref()
            .is_some_and(|s| s.granted())
            .then_some(SHARP_QP)
    }

    /// 码流里读到的 QP，交首帧之前告诉发送端。自己管码控的硬件编码器不在 [`EncodedFrame::qp`] 里报，
    /// 首帧够不够清楚、清晰帧有多大都要按它算。
    pub const fn note_stream_qp(&mut self, qp: Option<u8>) {
        self.stream_qp = qp;
    }

    /// 首帧发布前定它怎么当包串，不够清楚的附上清晰帧的预告。第一帧不是视频关键帧时不用这一套。
    fn offer_sharp_key(
        &mut self,
        now: Time,
        job: &FrameJob,
        encoded: &mut EncodedFrame,
        open_us: u64,
    ) -> Option<sharp_start::First> {
        use sharp_start::First;
        if !self.sharp.as_ref().is_some_and(|s| s.armed()) {
            return None;
        }
        let header = FrameHeader::parse(&encoded.payload)
            .ok()
            .map(|(h, _)| h)
            .filter(|h| h.key && h.codec == Codec::H264);
        let permille = u64::from(job.scale_permille.max(1));
        let Some(header) = header.filter(|_| self.reports) else {
            self.sharp = None;
            return None;
        };
        if self.sharp.as_ref().is_some_and(|s| s.only_train()) {
            return Some(First::Plain);
        }
        let native = job.scale_permille >= crate::scale::FULL_PERMILLE;
        let qp = encoded.qp.or(self.stream_qp);
        if native && qp.is_some_and(|qp| qp <= SHARP_QP) {
            self.event(format!(
                "清晰起步：原尺寸首帧 {} 字节、QP {qp:?}，已经够清楚，只量链路速率",
                encoded.payload.len()
            ));
            return Some(First::Sharp);
        }
        let half = u64::from(header.width) * u64::from(header.height);
        let rtt = if self.rtt_us > 0 {
            self.rtt_us
        } else {
            sharp_start::RTT_UNKNOWN_US
        };
        let took = now.since(job.started);
        // 清晰帧同样大小时编码器已经打开了；首帧是半分辨率的，换尺寸还要再打开一次；提前编用的是另开的编码器
        let encode = if native && self.sharp_rehearsal {
            took
        } else if native {
            took.saturating_sub(open_us)
        } else {
            took.saturating_mul(start_hold::SHARP_ENCODE_PERMILLE) / 1000
        };
        let wait = rtt.saturating_add(start_hold::REPORT_US);
        let lead = if self.sharp_rehearsal {
            wait.max(encode)
        } else {
            wait.saturating_add(encode)
        };
        let offer = start_hold::Offer {
            sharp_bytes: start_hold::Offer::predict(
                encoded.payload.len(),
                qp,
                half,
                half.saturating_mul(1_000_000) / (permille * permille),
            ),
            lead_ms: u16::try_from(lead / 1000).unwrap_or(u16::MAX),
        };
        self.event(format!(
            "清晰起步：{}首帧 {} 字节、QP {:?}，清晰帧约 {} 字节，传输之外还要 {} ms（首帧编了 {} ms，其中打开编码器 {} ms）",
            if native { "原尺寸" } else { "半分辨率" },
            encoded.payload.len(),
            qp,
            offer.sharp_bytes,
            offer.lead_ms,
            took / 1000,
            open_us / 1000
        ));
        offer.append(&mut encoded.payload);
        if let Some(sharp) = &mut self.sharp {
            sharp.expect(offer.sharp_bytes);
        }
        self.sharp_job = self.sharp_rehearsal.then(|| FrameJob {
            frame_id: job.frame_id.wrapping_add(1).max(1),
            scale_permille: crate::scale::FULL_PERMILLE,
            key_qp: Some(SHARP_QP),
            lost: Vec::new(),
            feedback: None,
            ..job.clone()
        });
        Some(if native { First::Native } else { First::Half })
    }

    /// 补清晰一步到位。这里默认关，产品的被控端打开（环境变量 `PEERDESK_DIRECT_REFINE=0` 关）。
    /// 每帧预算是按“连续有新画面”分的；画面停着、上一帧已确认、没有排队时链路是空的。这时一帧就能补到 [`SHARP_QP`]、又在 [`REFINE_STEP_US`] 内传得完的，直接补到；到不了的照旧一级级补。
    /// 用户一动，新画面最多排在这一帧后面，和原来第一步补清晰的上限相同。
    pub fn set_direct_refine(&mut self, on: bool) {
        self.direct_refine = on;
    }

    /// 声明调用方会取 [`Self::take_sharp_rehearsal`]，默认不会：清晰帧等结论来了再编。
    pub fn set_sharp_rehearsal(&mut self, on: bool) {
        self.sharp_rehearsal = on;
    }

    /// 清晰起步的首帧刚发布时有一个提前编的任务：用 [`VideoEncoder::spare`] 现在就编，不等接收端的结论，
    /// 省掉整个编码时间。编好之后看 [`Self::sharp_rehearsal`]：要发就照常 [`Self::finish_capture`]、
    /// 换用那个编码器；不要就扔掉，原来的编码器和参考链都没动过。编不了时调 [`Self::cancel_sharp_rehearsal`]。
    pub fn take_sharp_rehearsal(&mut self, now: Time) -> Option<FrameJob> {
        let job = self.sharp_job.take()?;
        self.sharp.as_mut()?.set_rehearsing(true);
        Some(FrameJob {
            started: now,
            ..job
        })
    }

    /// 现在发布的话，这一帧是第几帧。提前编的清晰帧发布前按它重新编号：等结论时可能又发了几个粗帧，
    /// 任务里的编号是首帧刚发布时定的，已经用掉了。
    #[must_use]
    pub fn next_frame_id(&self) -> u32 {
        self.last_frame.wrapping_add(1).max(1)
    }

    /// 提前编的清晰帧现在怎么办。
    #[must_use]
    pub fn sharp_rehearsal(&self) -> Rehearsal {
        self.sharp
            .as_ref()
            .map_or(Rehearsal::Discard, |s| s.rehearsal())
    }

    /// 提前编失败了：退回等结论再编。
    pub fn cancel_sharp_rehearsal(&mut self) {
        if let Some(sharp) = &mut self.sharp {
            sharp.set_rehearsing(false);
            self.refresh.restore |= sharp.granted();
        }
    }

    fn begin_sharp_key(&mut self, now: Time, frame: u32, originals: &[Outgoing]) {
        self.scale_before_sharp = None;
        // 提前编的这一帧没走过开编，下一帧的预算从它发布算起
        self.sent_start = Some(now);
        let bytes = Traffic::packets(originals).wire_bytes();
        if let Some(sharp) = self.sharp.as_mut().filter(|s| s.granted()) {
            let text = sharp.begin(now, frame, bytes);
            self.sharp_times.published = Some((now, frame));
            self.event(text);
        }
    }

    /// 接收端的结论。要等：按原尺寸出关键帧。先显示：照今天的路径走，量到的速率交给码率控制。
    fn hear_start_verdict(&mut self, now: Time, decision: start_hold::Decision) {
        let Some(ruling) = self
            .sharp
            .as_mut()
            .and_then(|s| s.on_verdict(now, decision.hold, decision.bps))
        else {
            return;
        };
        if decision.hold {
            self.scale_before_sharp = Some(self.scale.permille());
            self.scale.start_native();
            self.refresh.restore |= !self.sharp.as_ref().is_some_and(|s| s.rehearsing());
        }
        self.rule_sharp_start(now, ruling);
    }

    /// 用户操作引起的画面变化：清晰帧还要占很久就让路。
    fn yield_sharp_start(&mut self, now: Time) {
        if let Some(ruling) = self.sharp.as_mut().and_then(|s| s.on_operation(now)) {
            self.rule_sharp_start(now, ruling);
        }
    }

    /// 执行结论。已经在发的清晰帧撤掉：没发的包随 [`Self::wanted`] 从节奏器里清掉，
    /// 比例、预算间隔回到会话开头，下一帧就是今天的半分辨率关键帧。
    fn rule_sharp_start(&mut self, now: Time, ruling: sharp_start::Ruling) {
        if self.sharp.as_ref().is_some_and(|s| s.only_train()) {
            // 没有清晰起步，不记它的结论
            self.sharp_times.train = Some("unmeasured");
            self.sharp = None;
            self.event(ruling.text);
            return;
        }
        self.sharp_times.verdict = Some((now, ruling.verdict.key()));
        self.event(ruling.text);
        if !ruling.verdict.gives_up() {
            return;
        }
        let Some(sharp) = self.sharp.take() else {
            return;
        };
        if let Some(before) = self.scale_before_sharp.take() {
            self.scale.undo_native(before);
        }
        if sharp.owns(sharp.frame()) {
            self.scale.restart();
            if let Some(event) = self.flight.withdraw(sharp.frame()) {
                self.apply_settlement(now, event);
            }
            self.sent_start = None;
        }
        if let Some((bps, span)) = ruling.link {
            if ruling.verdict == sharp_start::Verdict::Aborted && bps > self.rate_bps() {
                self.network.legacy_probe(now, bps);
            } else {
                self.network.start_train(bps, span);
            }
            self.drain_notes(now);
        }
    }

    /// 首帧有了定论。送到了就把它的交付速率交给码率控制当下界，起步不用再从 1 Mbps 爬。
    fn settle_sharp_start(&mut self, now: Time, event: Settlement) {
        let Some(sharp) = self.sharp.as_mut() else {
            return;
        };
        sharp.on_offer_settled(now, event.id, event.result == Outcome::Delivered);
        if !sharp.owns(event.id) {
            return;
        }
        sharp.finish();
        self.sharp_times.settled = Some((now, event.result == Outcome::Delivered));
        let (bps, took) = (sharp.delivered_bps(), sharp.elapsed_ms(now));
        if event.result == Outcome::Delivered {
            self.event(format!(
                "清晰起步完成：首帧送到，交付 {} kbps，用时 {took} ms",
                bps / 1000
            ));
            self.network.legacy_probe(now, bps);
            self.drain_notes(now);
        } else {
            self.event(format!("清晰起步结束：首帧 {:?}", event.result));
            self.sharp = None;
            self.scale.restart();
        }
    }

    /// 原始画面尺寸为 `native` 时现在该按多大编码（采集端能在显卡上缩放时按它采，见 [`crate::scale::encode_size`]）。
    #[must_use]
    pub fn encode_size(&self, native: (u16, u16)) -> (u16, u16) {
        crate::scale::encode_size(native, self.scale.permille(), self.view)
    }

    /// 控制端报告了显示画面的区域（像素）；`(0, 0)` 或 `None` 表示不限（例如“原始大小”）。
    pub fn set_view(&mut self, view: Option<(u16, u16)>) {
        let view = view.filter(|(w, h)| *w > 0 && *h > 0);
        // 变了：画面不动也要按新尺寸编一帧（否则停着的画面一直是旧尺寸）
        if view != self.view {
            if self.last_frame != 0 {
                self.startup.stop();
            }
            self.cancel_refine();
            self.refresh.view = true;
            self.event(format!(
                "控制端显示区域 {:?} → {view:?}（像素，None 表示不限）",
                self.view
            ));
        }
        self.view = view;
    }

    /// 节奏器里的这个包还要不要发：它的帧已经有定论（送到了，或接收端已经放弃）就不发了，
    /// 免得节奏器一直在发没用的包、把新画面挡在后面（会话在每份反馈之后清一次节奏器）。
    #[must_use]
    pub fn wanted(&self, out: &Outgoing) -> bool {
        #[cfg(feature = "h264-recovery-preview")]
        if let Some(id) = out.key_preview_id() {
            return self
                .preview
                .as_ref()
                .and_then(|p| p.diverted)
                .is_some_and(|row| {
                    self.plan_policy.key_preview
                        && row.key == id
                        && self.reference.anchor() == id
                        && row.queued.is_some()
                        && self.flight.contains(row.source.0)
                        && self.flight.contains(id)
                });
        }
        out.fragment.is_none_or(|id| {
            self.flight.contains(id.0)
                && (out.kind != PacketKind::Retransmit
                    || self.network.attempts.retry(id) == Some(network::attempts::Retry::Queued))
        })
    }

    /// 诊断用：最早尚未结算的帧。实际判丢仍由发送端处理。
    #[must_use]
    pub fn oldest_unacked(&self) -> Option<u32> {
        self.flight.frames().next().map(|frame| frame.id)
    }

    /// 未结算帧的发送端时钟。供逐帧跟踪读取，不能由接收端仿真反写。
    pub fn pending_frames(&self) -> impl Iterator<Item = &Pending> {
        self.flight.frames()
    }

    /// 最近的关键帧还没确认（之后的帧都依赖它）。
    #[must_use]
    pub fn key_pending(&self) -> bool {
        self.flight.contains(self.reference.anchor())
    }

    /// 画面没变时还要不要按时交来（编码器在补清晰或要恢复）。
    #[must_use]
    pub fn wants_frame(&self) -> bool {
        self.frame_demand(false).wanted()
    }

    fn cancel_refine(&mut self) {
        self.refine_rate = None;
        self.refine_cancelled = true;
    }

    fn can_retry_refine(&self, now: Time) -> bool {
        self.refine_rate.is_some_and(|(quoted, minimum)| {
            // 操作间的短暂停顿不能再塞一帧。等满一轮静止探测，
            // 且必须是此后到达的新证据，不能靠旧的跟发限额到期触发。
            self.network.rate_age_us(now).is_some_and(|age| {
                age.saturating_add(IDLE_PROBE_FIRST_US) <= now.since(quoted)
                    && age <= self.cfg.policy.rate_stale_after_us
            }) && self.oldest_unacked().is_none()
                && self.notes.0.is_empty()
                && self.last_observation().is_some_and(|o| {
                    o.feedback.loss_permille == 0
                        && u64::from(o.feedback.queue_delay_us) < budget::QUEUE_TARGET_US
                })
                && self.budget_inputs(now).link_bps >= minimum
        })
    }

    /// 只读快照。需求合并在这里完成，采集端和仿真不各自决定要不要出帧。
    #[must_use]
    pub fn frame_demand(&self, changed: bool) -> Demand {
        Demand {
            changed,
            encoder: self
                .encoder
                .as_ref()
                .map_or(self.refine, |e| e.wants_refine())
                || (!changed && self.can_retry_refine(self.clock)),
            loss_notice: !self.notes.0.is_empty(),
            refresh: self.refresh,
        }
    }

    /// 网络画像。
    #[must_use]
    pub fn profile(&self) -> &Profile {
        self.network.profile()
    }

    /// 改网络画像（例如测出了更大的往返时间）。
    /// 更新一个数据报能放的字节数（路径 MTU 会变：丢包严重时 QUIC 会把它调小）。0 忽略。
    pub fn set_max_payload(&mut self, max_payload: usize) {
        if max_payload > 0 {
            self.cfg.max_payload = max_payload;
        }
    }

    /// 设置纠错方式（握手后按双方能力：都支持 RS 时用 RS）。
    pub fn set_fec(&mut self, fec: Fec) {
        self.fec = fec;
    }

    /// 现在用的画像名（日志用）。
    #[must_use]
    pub fn profile_name(&self) -> &'static str {
        self.network.profile().name
    }

    pub fn set_profile(&mut self, profile: Profile) {
        self.network.set_profile(profile);
    }

    /// 编码器接口沿用 on_lost。计数沿用触发恢复的帧数，不能据此推断网络丢失包数。
    fn notify_reference_recovery(&mut self, id: u32) {
        match self.encoder.as_mut() {
            Some(encoder) => encoder.on_lost(id),
            None => self.notes.0.push(id),
        }
        self.stats.lost = self.stats.lost.saturating_add(1);
    }

    /// 交来一帧画面。`changed` 表示画面和上一次交来的不同；`rtt_us` 是当前的往返时间估计。
    /// 返回要发出的数据报（可能为空：画面没变、清晰度也补完了）。
    pub fn on_frame(
        &mut self,
        start: impl Into<FrameStart>,
        screen: &Screen,
        changed: bool,
        rtt_us: u64,
    ) -> Result<Vec<Outgoing>, Error> {
        self.frame_with(start, changed, rtt_us, None, |encoder, job| {
            encoder.encode(job.frame_id, screen, changed, job.budget)
        })
    }

    /// 和 [`Self::on_frame`] 一样，交来的是一帧 [`Frame`]（CPU 画面、显卡画面；全模型仿真以后在这里交内容描述）。
    /// 编码器在发送端里时用（仿真）；产品的编码器在自己的线程上，走 [`Self::start_frame`]、[`encode_job`]、
    /// [`Self::finish_frame`]。
    ///
    /// # Errors
    /// 同 [`Self::on_frame`]。
    pub fn on_frame_any(
        &mut self,
        start: impl Into<FrameStart>,
        frame: &Frame,
        changed: bool,
        rtt_us: u64,
    ) -> Result<Vec<Outgoing>, Error> {
        self.frame_with(start, changed, rtt_us, None, |encoder, job| {
            encoder.encode_frame(job.frame_id, frame, changed, job.budget)
        })
    }

    /// 和 [`Self::on_frame`] 一样，交来的是内容描述（没有像素，全模型仿真用，见 [`ContentDesc`]）。
    ///
    /// # Errors
    /// 编码器不收内容描述；其余同 [`Self::on_frame`]。
    pub fn on_described(
        &mut self,
        start: impl Into<FrameStart>,
        content: &ContentDesc,
        changed: bool,
        rtt_us: u64,
    ) -> Result<Vec<Outgoing>, Error> {
        self.frame_with(start, changed, rtt_us, None, |encoder, job| {
            encoder.encode_described(job.frame_id, content, changed, job.budget)
        })
    }

    /// 同步编码的 RGB 对照，与延后完成的路径使用同一份同源判断和分片规则。
    pub fn on_rgb_frame(
        &mut self,
        start: impl Into<FrameStart>,
        screen: &std::sync::Arc<Screen>,
        changed: bool,
        rtt_us: u64,
        history: &mut crate::temporal::Source,
    ) -> Result<Vec<Outgoing>, Error> {
        self.frame_with(
            start,
            changed,
            rtt_us,
            Some((history, screen)),
            |encoder, job| encoder.encode(job.frame_id, screen, changed, job.budget),
        )
    }

    /// 一帧的全过程：开始（帧号、预算）→ `encode` 编这一帧 → 切片、纠错。画面是什么形式由 `encode` 决定。
    fn frame_with(
        &mut self,
        start: impl Into<FrameStart>,
        changed: bool,
        rtt_us: u64,
        rgb: Option<(&mut crate::temporal::Source, &std::sync::Arc<Screen>)>,
        encode: impl FnOnce(&mut dyn VideoEncoder, &FrameJob) -> Result<Option<EncodedFrame>, Error>,
    ) -> Result<Vec<Outgoing>, Error> {
        let start = start.into();
        let now = start.at;
        if changed {
            self.screen_changed(now);
        }
        let job = self.start_frame(start, rtt_us);
        let mut encoder = self.encoder.take().ok_or(Error::InvalidArgument(
            "编码器不在这里：用 start_frame / finish_frame",
        ))?;
        prepare(encoder.as_mut(), &job);
        let result =
            encode(encoder.as_mut(), &job).map(|encoded| (encoded, encoder.refine_status()));
        self.encoder = Some(encoder);
        let (encoded, refine) = result?;
        let hint = rgb.and_then(|(history, source)| {
            history.for_frame(job.frame_id, source, encoded.as_ref())
        });
        self.finish_with_hint(now, &job, encoded, refine, hint)
    }

    /// 开始一帧：判定超时丢失，分配帧号和字节预算，带上要交给编码器的通知。
    pub fn start_frame(&mut self, start: impl Into<FrameStart>, rtt_us: u64) -> FrameJob {
        let start = start.into();
        let now = start.at;
        self.touch(now);
        self.rtt_us = rtt_us;
        self.governor.on_start(now);
        self.expire_unacked(now);
        // 只给还没有定论的帧留着重传（接收端可能还在收）；已确认、已判丢的不再重传，由接收端的
        // 重传请求和“不再接受的帧号”决定什么时候停。不按“编出来多久”判断：节奏器要把一个大关键帧
        // 分一秒多发完（1 Mbps 传 120 KB），按 250 ms 截止的话关键帧尾部丢的包永远补不上，
        // 接收端等不齐只能作废，发送端再发一个同样大的关键帧（2026-11 微软轨迹 ms-05729 实测如此）。
        // WebRTC 的重传缓存也是按“实际发出之后”保留（`RtpPacketHistory`：至少 1 秒、3 个往返）。
        let oldest = self.oldest_unacked();
        while self
            .recent
            .front()
            .is_some_and(|k| oldest.is_none_or(|o| k.frame < o))
        {
            if let Some(k) = self.recent.pop_front() {
                self.network.attempts.forget(k.frame);
            }
        }
        let key_pending = self.key_pending();
        let before = self.scale.permille();
        let scale_permille = self
            .scale_rate(now)
            .map_or(before, |rate| self.scale.decide(now, rate, key_pending));
        if scale_permille != before {
            self.event(format!(
                "编码分辨率 {before}‰ → {scale_permille}‰：原尺寸关键帧按码率 {} kbps 估计送得完",
                self.rate_bps() / 1000
            ));
        }
        // 保留所有请求到预算做好为止，开编和只读观察使用同一份需求。
        let plan = self.frame_budget_at(now);
        let retry_refine =
            self.can_retry_refine(now) && plan.burst_limit.is_none() && !plan.rate_stale();
        self.refine_rate = None;
        self.refine_cancelled = false;
        #[cfg(feature = "network-trace")]
        diag::event(
            "frame.start",
            TraceKey::Frame(self.last_frame.wrapping_add(1).max(1)),
            || {
                format!(
                    "started_us={} retry_refine={} budget={} link_bps={} flight_bytes={} notes={}",
                    now.micros(),
                    retry_refine,
                    plan.frame.bytes,
                    plan.inputs.link_bps,
                    self.in_flight(),
                    self.notes.0.len()
                )
            },
        );
        #[cfg(feature = "network-trace")]
        if self.codec == Codec::H264 {
            diag::event(
                "rate.budget",
                TraceKey::Frame(self.last_frame.wrapping_add(1).max(1)),
                || {
                    let proof = self.network.receipt(now);
                    format!(
                        "receipt_us={:?} delivered_bps={:?} train={:?} change_bytes={:?} \
                         rate_age_us={:?} request_bps={} frame_bytes={}",
                        proof.map(|r| r.at.micros()),
                        proof.map(|r| r.delivered_bps),
                        proof.map(|r| r.train),
                        proof.map(|r| plan.change_bytes(r.support())),
                        plan.rate_age_us,
                        plan.inputs.link_bps,
                        plan.frame.bytes,
                    )
                },
            );
        }
        #[cfg(feature = "network-trace")]
        diag::event(
            "encoder.budget",
            TraceKey::Frame(self.last_frame.wrapping_add(1).max(1)),
            || {
                format!(
                    "rtt_us={rtt_us} scale_before={before} scale_after={scale_permille} \
                        key_pending={key_pending} reference={} fps={} flight_bytes={} plan={plan:?}",
                    self.reference.anchor(),self.fps(),self.in_flight(),
                )
            },
        );

        let (lost, feedback) = std::mem::take(&mut self.notes);
        self.refresh = Refresh::default();
        let fec = self.fec_permille();
        // 开编时冻结输入归属。编码期间的下一次采集不能改变该任务。
        let service = self.service_budget(start, &plan, fec);
        #[cfg(feature = "h264-plan-repair")]
        if !matches!(self.timing.scroll, planner::Scroll::Recovering { .. }) {
            // 正常开编已取走前台请求，晚到的反馈不能再为旧请求发预览。
            // 已经验证能表示滚动且预留了这幅底帧时，普通滚动帧也沿用受限补清。
            self.timing.scroll = if self.plan_policy.next_refinement
                && self.input_since.is_some()
                && self.reserved_for_current(now)
                && matches!(
                    self.timing.scroll,
                    planner::Scroll::Watching | planner::Scroll::Prepared { .. }
                ) {
                planner::Scroll::Recovering {
                    at: now,
                    early: false,
                }
            } else {
                planner::Scroll::Idle
            };
        }
        // 取回成品不提交新画面：还在等的变化保留原有计龄，也不占成对开编的额度。
        let delayed_window = if start.pickup {
            None
        } else {
            self.note_pair_start(start);
            // 同一编码任务只消费实际交给它的变化。后继已在采集时计过一次，
            // 不能再触发 screen_changed、提前领取预算，或把它的年龄重置为零。
            std::mem::replace(&mut self.input_since, start.following)
                .filter(|&start| now.since(start) >= Admission::recent_us(rtt_us))
                .map(|_| Admission::rate_window(rtt_us, plan.inputs.link_bps))
        };
        let tiles = self.tiles(
            now,
            service.filter(|_| delayed_window.is_none() && !plan.rate_stale()),
            plan.frame.bytes,
        );
        FrameJob {
            tiles,
            frame_id: self.last_frame.wrapping_add(1).max(1),
            budget: if tiles.tapered && tiles.refine_budget > 0 {
                tiles.refine_budget
            } else {
                plan.frame.bytes
            },
            delayed_window,
            service: service.filter(|_| delayed_window.is_none()),
            protection: (fec, plan.inputs.feedback.map_or(0, |r| r.loss_permille)),
            burst_limit: plan.burst_limit,
            key_qp: self.arm_sharp_key(now),
            direct_refine: self.direct_refine,
            short_changes: self.short_changes,
            retry_refine,
            lost,
            feedback,
            scale_permille,
            view: self.view,
            rate_stale: plan.rate_stale(),
            rate_bps: plan.encoder_bps,
            link_bps: plan.inputs.link_bps,
            started: now,
            interval_us: plan.interval_us,
            pickup: start.pickup,
        }
    }

    /// 仅显式开启的 H.264 跟踪记录原包送达窗口。控制器仍处理原始报告。
    pub fn observe_delivery(&mut self) {
        if self.codec == Codec::H264 {
            self.network.observe_delivery();
            #[cfg(feature = "network-trace")]
            self.network
                .track_receipts(self.cfg.policy.rate_stale_after_us);
        }
    }

    /// 切路时清空旧路径的放行量证据和帧限速，保留在途参考。
    pub fn delivery_path_changed(&mut self, now: Time) {
        self.cancel_refine();
        self.startup.stop();
        self.network.path_changed(now);
        self.decode_cadence.reset_path(now);
        self.tail_loss.reset_path();
        self.timing = planner::Timing::default();
        self.forecast = forecast::Forecast::default();
        for kept in &mut self.recent {
            kept.expedite_tail = false;
            kept.limit = None;
        }
    }

    /// 只读对照，覆盖一轮往返，或足以观察既有最小包数的帧间隔。
    #[must_use]
    pub fn original_delivery(&self, now: Time, interval_us: u64) -> Option<delivery::Evidence> {
        let minimum = interval_us.saturating_mul(u64::from(crate::framecc::MIN_ARRIVED_TO_RAISE));
        self.network.delivery(
            now,
            self.rtt_us.max(minimum),
            self.cfg.policy.rate_stale_after_us,
        )
    }

    /// 此刻开编这帧会用的分配。只取本机实测，既不启动任务也不推进计时。
    #[must_use]
    pub fn frame_budget_at(&self, now: Time) -> budget::FrameBudget {
        let mut plan = self.budget_inputs(now).allocate(
            self.frame_interval_us,
            self.sent_start.map(|at| now.since(at)),
            self.network.rate_age_us(now),
            self.cfg.policy,
        );
        // 上一独立帧尚未确认。提前编第一次输入只取一帧的份额，
        // 继续按实际开编间隔统计，不能再次使用等待期间累积的预算。
        if self.key_pending() && self.can_follow_repair(now) {
            plan.borrow_one_frame();
        } else if let Some(input) = self.borrowed_input() {
            match self.refinement_window(now, input) {
                Some(window) => plan.refine_within(window),
                None => plan.borrow_one_frame(),
            }
        }
        plan.account_decoder(self.decoder_work(now));
        plan
    }

    fn receipt_wait(&self) -> flight::Wait {
        let drain_bps = self
            .last_observation()
            .map(|o| u64::from(o.feedback.recv_bytes_per_s).saturating_mul(8))
            .filter(|bps| *bps > 0)
            .unwrap_or_else(|| self.rate_bps());
        flight::Wait::new(self.cfg.deadline_us, self.rtt_us, drain_bps)
    }

    /// H.264 静默实验。调用方只在无输入、无编码和节奏器已空时询问。
    /// 复用最短原片触发收端常规反馈。发出本身不能确认送达，也不能续期。
    pub fn take_quiet_retry(&mut self, now: Time) -> Option<Outgoing> {
        let first = self.flight.frames().next()?;
        let tail = self.recent.back()?;
        if first.id != tail.frame || first.requested.is_some() || first.progress.is_some() {
            return None;
        }
        let id = self.quiet_fragment(now, 0)?;
        if self.network.attempts.retry(id).is_some() {
            return None;
        }
        self.enqueue_quiet(now, id)
    }

    /// 迟迟等不到反馈的帧按丢失处理。会话循环每一轮都要调用（不能只在编下一帧时检查）：
    /// 关键帧没确认时 [`Self::in_flight_full`] 不让编新帧，如果只在编帧时判丢，
    /// 关键帧丢了一个包而接收端又发现不了（例如丢的是最后一片），就永远等下去，画面一直是黑的。
    ///
    /// 时限里加上这一帧按接收端实际收的速度传完要多久：
    /// 窄带宽上一个大关键帧要传一两秒，按固定时限判丢会重发新的关键帧，越堵越多，画面始终出不来。
    pub fn expire_unacked(&mut self, now: Time) {
        self.expire_unacked_with(now, |_| {});
    }

    /// 只报告本次实际到期的身份。等待到期不代表对方没有显示。
    pub fn expire_unacked_with(&mut self, now: Time, mut settled: impl FnMut(Settlement)) {
        self.touch(now);
        let wait = self.receipt_wait();
        while let Some(event) = self.flight.expire_first(now, wait) {
            self.apply_settlement(now, event);
            settled(event);
        }
    }

    /// 完成一帧：把编码结果切成分片、加校验分片，返回要发出的数据报。
    /// `refine` 是编码器报告的“画面不变时还要不要继续交画面”。
    pub fn finish_frame(
        &mut self,
        now: Time,
        job: &FrameJob,
        encoded: Option<EncodedFrame>,
        refine: impl Into<RefineStatus>,
    ) -> Result<Vec<Outgoing>, Error> {
        self.finish_with_hint(now, job, encoded, refine, None)
    }

    /// 仅供两端都选择紧凑帧头的 H.264 RGB 同源对照。普通会话使用 finish_frame。
    pub fn finish_with_hint(
        &mut self,
        now: Time,
        job: &FrameJob,
        encoded: Option<EncodedFrame>,
        refine: impl Into<RefineStatus>,
        hint: Option<Hint>,
    ) -> Result<Vec<Outgoing>, Error> {
        self.finish_capture(now, job, encoded, refine, hint, false)
    }

    /// 编码线程附上本任务实际看到的变化。静止补清和旧调用不能用作升帧依据。
    pub fn finish_capture(
        &mut self,
        now: Time,
        job: &FrameJob,
        encoded: Option<EncodedFrame>,
        refine: impl Into<RefineStatus>,
        hint: Option<Hint>,
        changed: bool,
    ) -> Result<Vec<Outgoing>, Error> {
        self.touch(now);
        let status = refine.into();
        self.refine = matches!(status, RefineStatus::Pending | RefineStatus::Deferred);
        self.refine_rate = match status {
            RefineStatus::WaitingForRate(rate)
                if !self.refine_cancelled
                    && !job.retry_refine
                    && encoded.is_none()
                    && rate > job.link_bps
                    && rate <= self.cfg.max_bps =>
            {
                Some((job.started, rate))
            }
            RefineStatus::Idle
            | RefineStatus::Pending
            | RefineStatus::Deferred
            | RefineStatus::WaitingForRate(_) => None,
        };
        let encode_us = std::mem::take(&mut self.encode_us);
        let open_us = std::mem::take(&mut self.open_us);
        // 清晰起步的首帧是有意超出码率预算的一次，不能当成“画面装不进预算”去降帧率、降分辨率
        let budget = match &encoded {
            Some(frame) if job.key_qp.is_some() => frame.payload.len(),
            Some(_) | None => job.budget,
        };
        let Some(mut encoded) = encoded else {
            #[cfg(feature = "network-trace")]
            diag::event("frame.finish", TraceKey::Frame(job.frame_id), || {
                format!(
                    "finished_us={} encoded=false status={status:?} retry_refine={} cancelled={} deferred={}",
                    now.micros(), job.retry_refine, self.refine_cancelled, status == RefineStatus::Deferred
                )
            });
            if status == RefineStatus::Deferred {
                self.deferred = true;
            }
            // 硬件收下了这一帧，成品稍后取回：这一拍从提交时刻算。
            // 会话先登记待取状态再结算任务，所以清理放在这里而不是登记处。
            if !self.timing.output_pending {
                self.timing.awaited = None;
            } else if !job.pickup {
                self.governor.on_submit(job.started);
                self.timing.awaited.get_or_insert(job.started);
            }
            return Ok(Vec::new());
        };
        #[cfg(feature = "network-trace")]
        diag::event("frame.finish", TraceKey::Frame(job.frame_id), || {
            format!(
                "finished_us={} encoded=true status={status:?} retry_refine={} encode_us={} bytes={} q={:?}",
                now.micros(), job.retry_refine, encode_us, encoded.payload.len(), encoded.qp
            )
        });
        if self.independent_tile && !encoded.key {
            return Err(Error::Inconsistent("delta after independent image"));
        }
        // 发了一帧：下一帧的预算从这一帧开始编的时刻算间隔
        self.startup.observe(encode_us);
        self.timing
            .observe(job.started, now, encoded.key, changed, encode_us);
        self.sent_start = Some(job.started);
        self.decode_cadence.started(job.started);
        self.frame_interval_us = job.interval_us;
        // 发了一帧：静止探测从头排（停下 2 秒后第一次），之前那一组的结果不再认（包串速率可能是这一帧的）
        // 一次后台补图不代表用户又动了，保留已有的静止探测退避。
        if !job.retry_refine || encoded.key {
            self.next_probe = Some(now.plus(IDLE_PROBE_FIRST_US));
            self.probe_gap = IDLE_PROBE_FIRST_US.saturating_mul(2);
        }
        if self.probing.take().is_some() {
            self.idle_verdict(ProbeVerdict::Aborted, "又开始发帧了，结果不用");
        }
        if self.codec == Codec::H264 && hint.is_some() {
            self.inter_cost.observe(encoded.key, encode_us);
        }
        // 取回的成品沿用提交时刻；带新提交的任务把自己记为下一笔待取。
        let awaited = self.timing.awaited.take();
        if job.pickup {
            // 手上攒着两帧时只记得一个提交时刻。第二次取回也没有新提交，不能占一拍
            let submitted = if self.steady_slots {
                awaited.or(self.governor.last_start())
            } else {
                awaited
            };
            if let Some(at) = submitted {
                self.governor.on_start(at);
            }
        } else if self.timing.output_pending {
            self.timing.awaited = Some(job.started);
        }
        self.governor.on_frame(
            now,
            encode_us,
            self.encode_hw,
            encoded.payload.len(),
            budget,
            encoded.qp,
        );
        if self.governor.can_recover_burst() {
            // 只在实际变化的硬编帧、近期反馈、低排队和足够交网余量下提前回来。
            // 任一缺测、换源关键帧、补清或重传压力都要重新积累证据。
            let safe = self.encode_hw
                && self.codec == Codec::H264
                && self.reports
                && changed
                && !encoded.key
                && !job.rate_stale
                && !job.retry_refine
                && job.lost.is_empty()
                && job.budget != 0
                && encoded.payload.len() <= job.budget.saturating_mul(2)
                && job.burst_limit.is_none()
                && job.scale_permille == crate::scale::FULL_PERMILLE
                && (1..=16_666).contains(&encode_us)
                && self.network.observation_age(now) <= 40_000
                && self.last_observation().is_some_and(|o| {
                    (1..=100_000).contains(&o.rtt_us)
                        && o.feedback.loss_permille == 0
                        && o.feedback.queue_delay_us <= 16_666
                        && o.in_flight.saturating_mul(8_000_000)
                            <= self.rate_bps().saturating_mul(o.rtt_us + 20_000)
                });
            self.governor
                .recover_burst(now, encoded.payload.len(), job.rate_bps, safe);
        }
        // 这一帧用掉了预算的八成以上：编码器是被码率卡着的（网络受限）
        if encoded.payload.len().saturating_mul(1000) >= budget.saturating_mul(NEAR_BUDGET_PERMILLE)
        {
            self.net_event(now, NetCause::FrameNearBudget);
        }
        if let Some(change) = self.governor.take_change() {
            self.event(change);
        }
        // 适配的最后一步：帧率已经到底、一直装不进预算 → 降分辨率（画面停下后升回、补清晰）
        if self.governor.overflowing_for(now) >= OVERFLOW_DOWN_US && self.scale.down(now) {
            self.governor.reset_overflow();
            self.event(format!(
                "编码分辨率 1000‰ → {}‰：帧率已经降到最低（{} 帧），画面还是装不进预算 {} 秒（这帧 {} 字节，预算 {}）；\
                 降分辨率是最后手段，画面停下后升回原尺寸",
                self.scale.permille(),
                self.governor.fps(),
                OVERFLOW_DOWN_US / 1_000_000,
                encoded.payload.len(),
                job.budget
            ));
        }
        let frame_header = FrameHeader::parse(&encoded.payload).ok().map(|(h, _)| h);
        if encoded.key {
            self.key_sent = Some((job.frame_id, now));
            // 编出来的尺寸在帧头里（缩放、按控制端窗口适配之后的）：原尺寸要多少码率按它推算
            let size = frame_header.map_or((0, 0), |h| (h.width, h.height));
            // 节奏器发这一帧的速率：送达速度接近它时只说明链路“至少这么快”
            let paced = self.network.rates().pacing_bps.filter(|_| self.reports);
            self.scale.on_keyframe(
                job.scale_permille,
                u64::try_from(encoded.payload.len()).unwrap_or(u64::MAX),
                size,
                paced,
            );
        }
        let frame_id = job.frame_id;
        // 混合会话按实际帧头选择传输依赖。块图独立于前一个视频包，
        // 其缓存底图由块图格式另行验证。与阶段反馈的身份校验保持一致。
        let tile = frame_header
            .as_ref()
            .is_some_and(|h| h.codec == Codec::Tile);
        let ref_frame = if encoded.key || self.codec == Codec::Tile || tile {
            frame_id
        } else {
            self.last_frame
        };
        let max = self.symbol_width();
        let (floor, loss) = job.protection;
        let protected = self.fec == Fec::Rs
            && job.burst_limit.is_some()
            && !encoded.key
            && self.codec == Codec::H264;
        let dependent = protected && self.awaiting_borrowed_input();
        let (max, ratio) = if protected {
            // 预算在开编时锁定。只有发布时仍依赖未结算的提前输入，
            // 才改变本帧分片形状。其余沿用原先的输入纠错比例。
            if dependent {
                protection::input_layout(encoded.payload.len(), max, loss, floor)
            } else {
                let data = encoded.payload.len().div_ceil(max.max(1)).max(1);
                (max, protection::input_redundancy(data, loss, floor))
            }
        } else if job.service.is_some() && now.since(job.started) >= job.interval_us {
            // 异步编码跨过报价周期。参考已经提交，普通列宽按当前保护要求结算，
            // 不向开编预算追溯收费，也不能继续按原报价削减校验填充。
            (max, self.fec_permille())
        } else {
            (max, floor)
        };
        let initial = max;
        let max = job
            .delayed_window
            .filter(|_| {
                self.codec == Codec::H264 && self.fec == Fec::Rs && !encoded.key && !protected
            })
            .map_or(max, |window| {
                protection::fit_window(encoded.payload.len(), max, ratio, window, job.budget)
            });
        // 像素一致只证明可复用画面。合并后的输入即使相同，也不借用补清晰的额度。
        let background = job
            .service
            .filter(|s| !s.has_input && !encoded.key && hint.is_some_and(Hint::same_as_previous));
        // 保护报价失效只影响分片布局，暂缓恢复资格仍按实际总量判定。
        let max = background
            .filter(|_| ratio == floor)
            .map_or(max, |service| {
                service.refine_width(encoded.payload.len(), max, job)
            });
        let offered = self.offer_sharp_key(now, job, &mut encoded, open_us);
        if offered.is_none()
            && !encoded.key
            && self.sharp.as_ref().is_some_and(|s| s.before_sharp())
        {
            start_hold::mark_coarse(&mut encoded.payload);
        }
        let mut packets = fragment(frame_id, ref_frame, &encoded.payload, max)?;
        // 先写入帧头再算校验，确保直达、补发和纠错恢复的内容一致。
        if let (Some(first), Some(hint)) = (packets.first_mut(), hint) {
            hint.pack(&mut first.data);
        }
        let data_count = packets.len();
        // 首帧兼当量链路的包串：原片太少时用校验包补足，丢一两个包也不用重传
        let ratio = if offered.is_some_and(|o| o != sharp_start::First::Plain) {
            let short = start_hold::TRAIN_PACKETS.saturating_sub(data_count);
            let need = short.saturating_mul(1000) / data_count.max(1);
            ratio.max(u16::try_from(need).unwrap_or(u16::MAX))
        } else {
            ratio
        };
        if let (Some(ring), Some(header)) = (&mut self.stage_identities, frame_header) {
            ring.register(crate::stage_feedback::Identity {
                frame: frame_id,
                reference: ref_frame,
                header,
            });
        }
        let ratio = self.small_ratio(now, data_count, ratio);
        let parity = match self.fec {
            Fec::Xor => parity_for(&packets, ratio),
            Fec::Rs => rs_parity_for(&packets, ratio),
        };
        #[cfg(feature = "h264-recovery-preview")]
        let (parity, repair_flag) = {
            let mut parity = parity;
            let mut flag = FLAG_PARITY;
            if let Some(assist) = self.preview.as_mut() {
                if self.fec == Fec::Rs && self.codec == Codec::H264 && hint.is_some() {
                    if assist.protect(
                        &packets,
                        &mut parity,
                        hint.is_some_and(Hint::same_as_previous),
                    ) {
                        flag |= preview::FLAG;
                        self.stats.office_protection =
                            self.stats.office_protection.saturating_add(1);
                    }
                } else {
                    *assist = preview::Encoder::default();
                }
            }
            (parity, flag)
        };
        #[cfg(not(feature = "h264-recovery-preview"))]
        let repair_flag = FLAG_PARITY;
        let request = if dependent && self.reports {
            reports::REQUEST_CONFIRMATION
        } else {
            0
        };
        let mut out: Vec<Outgoing> = packets
            .into_iter()
            .chain(parity)
            .map(|p| {
                let mut body = Writer::with_capacity(crate::proto::VIDEO_HEADER_LEN + p.data.len());
                p.header.encode(&mut body);
                body.bytes(&p.data);
                Outgoing {
                    flags: request | if p.parity { repair_flag } else { 0 },
                    body: body.into_vec(),
                    kind: PacketKind::Media,
                    fragment: Some((p.header.frame_id, p.header.frag_index)),
                }
            })
            .collect();
        self.add_small_copy(now, data_count, job, &mut out);
        // 仅当唯一判丢的是紧邻的同源帧时，才有可能凭迟到的肯定回执
        // 证明上一次独立帧修复多余。不能据此撤销修复或确认新参考。
        let idle_repair = self.codec == Codec::H264
            && encoded.key
            && job.lost.as_slice() == [self.last_frame]
            && hint.is_some_and(Hint::same_as_previous);
        self.network.attempts.publish(frame_id, data_count);
        let actual = Traffic::packets(&out);
        let wire = actual.media_bytes();
        let savings = initial
            .saturating_sub(max)
            .saturating_mul(out.len().saturating_sub(data_count));
        let cost = flight::Cost {
            body: wire,
            reference: u64::try_from(savings).unwrap_or(u64::MAX),
        };
        // 省下的校验仍为尾片留存，不用它恢复一次突发。
        let reserved = actual.wire_bytes().saturating_add(cost.reference);
        let deferred = std::mem::take(&mut self.deferred);
        let limit = self.frame_limit(now, frame_id, encoded.payload.len());
        #[cfg(feature = "h264-plan-repair")]
        self.timing.record_refinement(
            frame_id,
            background.map(|_| now.since(job.started).max(encode_us)),
        );
        // 只预测已完成编码的真实开销。输入及分片顺序、参考链和纠错比例均已确定。
        let risk = cfg!(feature = "h264-forecast-tail")
            && self.reports
            && self.codec == Codec::H264
            && self.forecast.publish(
                frame_id,
                now,
                actual.wire_bytes(),
                job.link_bps,
                now.since(job.started),
                self.rtt_us,
            );
        let expedite_tail = risk
            && !encoded.key
            && !job.rate_stale
            && hint.map_or(changed, |h| !h.same_as_previous())
            && !job.retry_refine
            && job.burst_limit.is_none()
            && job.lost.is_empty()
            && limit.is_none();
        if expedite_tail {
            self.stats.forecast_eligible = self.stats.forecast_eligible.saturating_add(1);
        }
        self.recent.push_back(Kept {
            expedite_tail,
            #[cfg(any(feature = "h264-plan-reserve", feature = "h264-plan-repair"))]
            refinement: background.is_some(),
            frame: frame_id,
            limit,
            resume: service::Resume::published(job, background.is_some(), deferred, reserved),
            input: job.frame_input(encoded.key, hint),
            following: if idle_repair {
                FollowingCapture::AwaitingReceipt(self.last_frame)
            } else if !encoded.key
                && job.burst_limit.is_some()
                && self.last_frame == self.reference.anchor()
            {
                // 这项任务已在开编时取得额度。编码期间的确认可以结清旧参考，
                // 不能结清还没发布的新帧。后续受限任务也不会再次借用。
                FollowingCapture::Borrowed
            } else {
                FollowingCapture::WaitForAck
            },
            published: now,
            bytes: u64::try_from(encoded.payload.len()).unwrap_or(u64::MAX),
            packets: out.get(..data_count).unwrap_or_default().to_vec(),
        });
        self.last_frame = frame_id;
        self.independent_tile = self.codec == Codec::H264
            && encoded.key
            && frame_header.is_some_and(|h| h.key && h.codec == Codec::Tile);
        if encoded.key {
            self.reference.publish_key(frame_id);
            self.stats.keyframes = self.stats.keyframes.saturating_add(1);
        }
        self.flight
            .publish(frame_id, now, cost, data_count, out.len());
        self.stats.frames = self.stats.frames.saturating_add(1);
        self.stats.video_bytes = self
            .stats
            .video_bytes
            .saturating_add(u64::try_from(encoded.payload.len()).unwrap_or(u64::MAX));
        self.stats.wire_bytes = self.stats.wire_bytes.saturating_add(wire);
        if let Some(first) = offered {
            let rtt = self.rtt_us;
            let packets = u32::try_from(out.len()).unwrap_or(u32::MAX);
            if let Some(sharp) = self.sharp.as_mut() {
                sharp.offer(frame_id, packets, wire, rtt, first);
                if first != sharp_start::First::Plain {
                    self.sharp_times.offered = Some(now);
                } else if packets < sharp_start::TRAIN {
                    self.sharp_times.train = Some("too_small");
                    self.sharp = None;
                    self.event(format!(
                        "起步量链路：首帧只有 {packets} 个包，量不出来，不量"
                    ));
                }
            }
        } else if job.key_qp.is_some() && encoded.key {
            // 异步硬编这次带回的可能是更早交的增量帧，清晰关键帧还在后面
            let originals = out.get(..data_count).unwrap_or_default();
            self.begin_sharp_key(now, frame_id, originals);
        }
        Ok(out)
    }

    /// 仅结算本会话显式请求的 H.264 增量帧。没有新的包测量，不能刷新估计器。
    pub fn on_delivery_confirmation(&mut self, now: Time, body: &[u8]) -> Result<Feedback, Error> {
        self.on_delivery_confirmation_with(now, body, |_| {})
    }

    /// 只观察补确认实际结算的帧，不产生新的链路采样。
    pub fn on_delivery_confirmation_with(
        &mut self,
        now: Time,
        body: &[u8],
        settled: impl FnMut(Settlement),
    ) -> Result<Feedback, Error> {
        let receipt = reports::decode_confirmation(body)?;
        let requested = self.codec == Codec::H264
            && self.reports
            && self.recent.iter().any(|k| {
                k.frame == receipt.floor
                    && k.packets
                        .first()
                        .is_some_and(|p| p.flags & reports::REQUEST_CONFIRMATION != 0)
            });
        if !requested {
            return Err(Error::Inconsistent("补确认没有对应的在途请求"));
        }
        // 补确认只能解除等待。任何未确认的前序帧仍由普通反馈或自己的期限结算。
        if self
            .flight
            .frames()
            .any(|f| f.id <= receipt.floor && !receipt.confirms(f.id))
        {
            return Err(Error::Inconsistent("补确认没有覆盖未结算的前序帧"));
        }
        if self.flight.contains(receipt.floor) {
            self.touch(now);
            self.acknowledge(now, &receipt, settled);
        }
        Ok(receipt)
    }

    fn note_decode(
        &mut self,
        now: Time,
        sent: crate::stage_feedback::SentIdentity,
        envelope: &crate::stage_feedback::Envelope,
    ) {
        use crate::stage_feedback::{DecodeResult, Record};
        if !self.reports || self.codec != Codec::H264 || self.cfg.fps > 60 {
            return;
        }
        let Record::ReceiveDone {
            result: DecodeResult::Picture,
            queue,
            service,
            ..
        } = envelope.record
        else {
            return;
        };
        let (Some(submitted), Some(age), Some(q), Some(s)) = (
            sent.first_submit,
            envelope.report_age.get(),
            queue.get(),
            service.get(),
        ) else {
            return;
        };
        let before = self.decode_cadence.interval(now);
        let nominal = 1_000_000 / u64::from(self.governor.fps().max(1));
        if self.decode_cadence.observe(
            now,
            submitted,
            u64::from(age),
            u64::from(q),
            u64::from(s),
            nominal,
        ) && cfg!(feature = "h264-forecast-tail")
        {
            self.forecast.decode(now, q, s);
        }
        if let (None, Some(interval)) = (before, self.decode_cadence.interval(now)) {
            self.mechanisms.decode_adapt = self.mechanisms.decode_adapt.saturating_add(1);
            self.event(format!(
                "解码排队限帧 frame={} queue_us={q} decode_us={s} interval_us={interval}",
                sent.identity.frame
            ));
        }
    }

    /// 统一处理 Control 通道：先完整校验外层，再且仅再消费一次原反馈。
    /// 阶段授权由本会话身份环唯一持有；只有认证协商后才能 enable。
    pub fn on_control_feedback(
        &mut self,
        now: Time,
        flags: u8,
        payload: &[u8],
        latest: &mut crate::stage_feedback::Latest,
    ) -> Result<ControlFeedback, Error> {
        use crate::stage_feedback::{Envelope, CONTROL_FLAG};
        if flags == 0 {
            return Ok(ControlFeedback {
                effect: FeedbackEffect::Network(self.on_feedback_datagram(now, payload)?),
                stage: StageDisposition::Absent,
            });
        }
        if flags == reports::DELIVERY_ONLY {
            self.on_delivery_confirmation(now, payload)?;
            return Ok(ControlFeedback {
                effect: FeedbackEffect::DeliveryOnly,
                stage: StageDisposition::Absent,
            });
        }
        if flags != CONTROL_FLAG || self.stage_identities.is_none() {
            return Err(Error::Inconsistent("未协商或未知的阶段控制标志"));
        }
        let envelope = Envelope::decode(payload)?;
        let network = envelope
            .feedback
            .as_deref()
            .map(|body| self.on_feedback_datagram(now, body))
            .transpose()?;
        let stage = self.on_stage_record(now, &envelope, latest);
        Ok(ControlFeedback {
            effect: network.map_or(FeedbackEffect::StageOnly, FeedbackEffect::Network),
            stage,
        })
    }

    /// 只处理外层里的阶段记录，不碰其中的网络反馈（[`Self::on_control_feedback`] 的后一半）。
    /// 仿真要逐项观察网络反馈的处理，自己拆外层，再把记录交到这里。
    pub fn on_stage_record(
        &mut self,
        now: Time,
        envelope: &crate::stage_feedback::Envelope,
        latest: &mut crate::stage_feedback::Latest,
    ) -> StageDisposition {
        let Some(sent) = self.stage_identity(envelope.record.identity()) else {
            return StageDisposition::Ignored;
        };
        match latest.observe(now, envelope.record, envelope.report_age) {
            Ok(true) => {
                if let Some(ring) = &mut self.stage_identities {
                    ring.accepted(envelope.record, now);
                }
                self.note_decode(now, sent, envelope);
                StageDisposition::Accepted
            }
            Ok(false) => StageDisposition::Ignored,
            Err(_) => StageDisposition::Rejected,
        }
    }

    /// 收到一个反馈数据报。返回要重传的分片。
    pub fn on_feedback_datagram(&mut self, now: Time, buf: &[u8]) -> Result<Vec<Outgoing>, Error> {
        self.on_feedback_with_repairs(now, buf, |_| {})
    }

    /// 处理相同的反馈，并按原请求顺序观察逐片补发决定。回调不能修改决定。
    pub fn on_feedback_with_repairs(
        &mut self,
        now: Time,
        buf: &[u8],
        observe: impl FnMut(repair::Decision),
    ) -> Result<Vec<Outgoing>, Error> {
        self.on_numbered_feedback(now, buf, None, observe)
    }

    /// H.264 实验。只有校验通过的网络回报才能更新发送端的序号历史。
    pub fn on_numbered_feedback(
        &mut self,
        now: Time,
        buf: &[u8],
        history: Option<(&mut repair::HeadGap, u32)>,
        observe: impl FnMut(repair::Decision),
    ) -> Result<Vec<Outgoing>, Error> {
        self.on_numbered_feedback_with(now, buf, history, observe, |_| {})
    }

    /// 同一次反馈的补片与帧结算各有独立只读观察口。拒绝报文不会重放旧结果。
    pub fn on_numbered_feedback_with(
        &mut self,
        now: Time,
        buf: &[u8],
        history: Option<(&mut repair::HeadGap, u32)>,
        observe: impl FnMut(repair::Decision),
        settled: impl FnMut(Settlement),
    ) -> Result<Vec<Outgoing>, Error> {
        let mut input = feedback_in::FeedbackIn::decode(buf, self.reports, self.probe_ids)?;
        let verdict = self
            .sharp
            .as_ref()
            .and_then(|_| start_hold::Decision::take(&mut input.requests));
        #[cfg(feature = "network-trace")]
        diag::event("feedback.accept", TraceKey::None, || {
            format!(
                "feedback={:?} extension={:?} requests={} rtt_us={} before_bps={} flight_bytes={}",
                input.feedback,
                input.extension,
                input.requests.len(),
                self.rtt_us,
                self.rate_bps(),
                self.in_flight()
            )
        });

        self.touch(now);
        let previous = self.network.recovery_trial(now);
        let draining = self.network.recovery_drain(now).is_some();
        let update = self
            .network
            .feedback(now, input.arrivals.as_ref(), self.rtt_us);
        if !draining {
            if let Some((id, bps)) = self.network.recovery_drain(now) {
                self.event(format!("大帧排空上限 frame={id} bps={bps}"));
            }
        }
        if let Some((id, bps)) = self
            .network
            .recovery_trial(now)
            .filter(|v| Some(*v) != previous)
        {
            self.event(format!(
                "大帧试发上限 frame={id} bps={}",
                bps.min(self.cfg.max_bps)
            ));
        }
        if let Some((bps, span, text)) = self
            .sharp
            .as_mut()
            .and_then(|s| s.take_train(now, &update.packets))
        {
            self.sharp_times.measured = Some((now, bps));
            self.sharp_times.train = Some("measured");
            self.event(text);
            // 收包比发包慢才说明链路只有这么宽；比估计高时和起步探测一样，直接当下界
            if bps > self.rate_bps() {
                self.network.legacy_probe(now, bps);
            } else {
                self.network.start_train(bps, span);
            }
            self.drain_notes(now);
        }
        if let Some(decision) = verdict {
            self.hear_start_verdict(now, decision);
        }
        let ruling = self
            .sharp
            .as_mut()
            .filter(|s| !input.feedback.confirms(s.frame()))
            .and_then(|s| s.on_report(now, &update.packets));
        if let Some(ruling) = ruling {
            self.rule_sharp_start(now, ruling);
        }
        self.observe_tail_loss(now, &input.feedback);
        self.apply_feedback(now, &input.feedback, input.extension, update, settled);
        let requests = repair::Requests::split(&input.requests, self.probe_ids, &self.recent);
        self.flight
            .report_pending(now, &requests.progress, &requests.missing, |id| {
                !self.network.attempts.received(id)
            });
        if self.plan_policy.burst_tail && self.reports && self.codec == Codec::H264 {
            self.timing.tails.observe(
                now,
                input.feedback.recv_bytes_per_s,
                input.feedback.queue_delay_us,
                self.rtt_us,
            );
            self.note_tail_requests(now, &requests);
        }
        // 已断链的旧片不重复占用补发额度。请求仍如实记录在途活动。
        #[cfg(feature = "h264-recovery-preview")]
        let requests = {
            let mut requests = requests;
            if let Some(row) = self.preview.as_ref().and_then(|p| p.diverted) {
                let before = requests.missing.len();
                requests.missing.retain(|&id| id != row.source);
                let removed = before.saturating_sub(requests.missing.len());
                self.stats.nack_requests = self
                    .stats
                    .nack_requests
                    .saturating_add(u32::try_from(removed).unwrap_or(u32::MAX));
            }
            requests
        };
        Ok(self.plan_repairs(now, &requests, history, observe))
    }

    fn plan_repairs(
        &mut self,
        now: Time,
        requests: &repair::Requests,
        history: Option<(&mut repair::HeadGap, u32)>,
        observe: impl FnMut(repair::Decision),
    ) -> Vec<Outgoing> {
        let path = self.path_budget(now);
        let mut round = repair::Round::from_path(now, path);
        let inventory = self.repair_inventory();
        if self.codec == Codec::H264 && self.reports {
            if let (Some((gap, seq)), Some(feedback)) = (history, path.feedback) {
                gap.consider(seq, feedback.floor, requests, &inventory, &mut round);
            }
        }
        let plan = round.plan(&requests.missing, &inventory, observe);
        #[cfg(feature = "h264-recovery-preview")]
        let plan = plan.key_preview(self, path.feedback);
        #[cfg(feature = "h264-plan-repair")]
        if plan.includes_scroll() {
            self.timing.scroll = planner::Scroll::Recovering {
                at: now,
                early: self.reserved_for_current(now),
            };
        } else if let Some(base) = plan.yielded_to {
            self.timing.yielded_to = Some((base, now));
        }
        self.stats.nack_requests = self
            .stats
            .nack_requests
            .saturating_add(u32::try_from(requests.missing.len()).unwrap_or(u32::MAX));
        let selected = plan.commit(&mut self.network.attempts, &mut self.stats);
        // 只有确实被额度挡住才退出应用受限，收到 NACK 本身不能证明拥塞。
        if selected.capped {
            self.net_event(now, NetCause::ResendCapped);
        }
        selected.packets
    }

    /// 记一条决定（最多攒 64 条，会话每秒取走），时间是最近一次交进来的时间（见 `clock`）。
    fn event(&mut self, text: String) {
        if self.events.len() < 64 {
            self.events.push((self.clock, text));
        }
    }

    /// 记下现在的时间：之后没有自己的 `now` 的地方记决定时用。时间不倒退。
    fn touch(&mut self, now: Time) {
        self.clock = self.clock.max(now);
    }

    /// 把估计器刚产生的说明（容量升降的原因）连同产生的时间 `now` 收进决定表：每次调用估计器之后立刻取，
    /// 时间才是它发生的时刻，不是会话每秒取走的时刻。
    fn drain_notes(&mut self, now: Time) {
        for note in self.network.take_notes() {
            self.events.push((now, note));
        }
    }

    /// 还没确认的字节数。
    #[must_use]
    pub fn in_flight(&self) -> u64 {
        self.flight.frames().map(|f| f.body_bytes).sum()
    }

    /// 取走这段时间里各个模块的决定和原因（码率、帧率、编码分辨率、网络画像），诊断日志用。
    pub fn take_events(&mut self) -> Vec<String> {
        self.take_timed_events()
            .into_iter()
            .map(|(_, text)| text)
            .collect()
    }

    /// 同 [`Self::take_events`]，每条带发生的时间（发送端时钟），按发生的先后。会话记录用。
    pub fn take_timed_events(&mut self) -> Vec<(Time, String)> {
        // 估计器里还没被取走的说明（没有经过上面的几个调用点产生的），按最近的时间算
        let now = self.clock;
        self.drain_notes(now);
        std::mem::take(&mut self.events)
    }

    /// 取走最近测完的帧和探测组（码率控制的每次测量，会话记录用，见 [`crate::estimator::FrameMeasure`]）。
    pub fn take_measures(&mut self) -> Vec<crate::estimator::FrameMeasure> {
        self.network.take_measures()
    }

    /// 带宽估计器的名字。
    #[must_use]
    pub fn estimator(&self) -> &'static str {
        self.network.name()
    }

    /// 码率控制现在处于哪个状态。frame-v1 没有显式状态机，一律 [`crate::estimator::RateState::Tracking`]
    /// （记录格式和量尺里的状态列还在，下一步删）。
    #[must_use]
    pub const fn rate_state(&self) -> crate::estimator::RateState {
        crate::estimator::RateState::Tracking
    }

    /// 最近一次交给估计器的观测（特征记录用）。
    #[must_use]
    pub const fn last_observation(&self) -> Option<Observation> {
        self.network.last_observation()
    }

    /// 纠错冗余比例（千分比）：画像给的值和按实测丢包率算的取大。
    ///
    /// 实测（2026-11-23，用户日志）：往返短时选“稳定”画像，纠错是 0，丢一个包就要等一个往返重传，
    /// 丢多了就重发关键帧；仿真 3% 丢包时冻结 8 次、关键帧 15 个。按丢包率的 3 倍加纠错
    /// （丢包低于 1% 时不加，最多 33%），大部分丢包当场补回，不用等重传。
    #[must_use]
    pub fn fec_permille(&self) -> u16 {
        budget::fec_permille(
            self.network.profile().fec_permille,
            self.last_observation().map(|o| o.feedback),
        )
    }

    // 在途下限沿用上一帧已发布的间隔，不能预支下一帧的额度。
    #[cfg(test)]
    fn frame_budget(&self) -> usize {
        self.budget_inputs(self.clock)
            .share(self.frame_interval_us)
            .bytes
    }

    fn observe(&mut self, now: Time, feedback: &Feedback, ext: Extension) {
        self.commit_observation(now, feedback, ext, |_| {});
    }

    fn commit_observation(
        &mut self,
        now: Time,
        feedback: &Feedback,
        ext: Extension,
        settled: impl FnMut(Settlement),
    ) {
        let limit = self.send_limit(now);
        let obs = Observation {
            feedback: *feedback,
            ext,
            rtt_us: self.rtt_us,
            in_flight: self.in_flight(),
            limit,
        };
        // 先记下在途期间的损失。同一份反馈可以同时结束这幅关键帧。
        if self.codec == Codec::H264 && self.key_pending() && feedback.loss_permille != 0 {
            self.scale.note_key_loss();
        }
        self.observe_probes(now, feedback.loss_permille, ext.train_bytes_per_s);
        self.network.observe(now, obs);
        // 取证必须在移除在途帧之前，恢复判断必须在结算之后。
        let delivered = self.latest_idle_delivery(now, feedback);
        self.acknowledge(now, feedback, settled);
        self.adapt_profile(feedback.loss_permille);
        self.restore_idle(now, delivered);
        #[cfg(feature = "network-trace")]
        diag::event("feedback.policy", TraceKey::None, || {
            format!(
                "loss_permille={} queue_us={} target_bps={} fps={} fec_permille={} \
                    flight_bytes={} reference={} scale_permille={} next_probe_us={:?}",
                feedback.loss_permille,
                feedback.queue_delay_us,
                self.rate_bps(),
                self.fps(),
                self.fec_permille(),
                self.in_flight(),
                self.reference.anchor(),
                self.scale.permille(),
                self.next_probe.map(Time::micros),
            )
        });
    }

    fn observe_probes(&mut self, now: Time, loss_permille: u16, train_bytes_per_s: u32) {
        // 还没开始起步探测就看到明显丢包：不探（有丢包的链路上探测结果不准，码率一下提上去之后在丢包里来回降：
        // 微软轨迹 ms-02560，8 Mbps、12% 随机丢包，卡顿 0 → 3 次）
        if self.start_probe.is_some_and(|p| p.started.is_none())
            && loss_permille >= FEC_FROM_LOSS_PERMILLE
        {
            self.start_probe = None;
            self.event(format!(
                "不做起步探测：有丢包（{}‰），按画面流量慢慢升码率",
                loss_permille
            ));
        }
        // 起步探测有了结果（画面照常在发：反馈里的包串速率可能是帧的，见 start_probe_result）
        if self.start_probe.is_some_and(|p| p.started.is_some()) && train_bytes_per_s > 0 {
            self.start_probe_result(now, u64::from(train_bytes_per_s).saturating_mul(8));
        }
        // 静止时的探测有了结果（探测之后没发过帧：这个包串速率就是探测组的）
        if self.probing.take_if(|_| train_bytes_per_s > 0).is_some() {
            let capacity = u64::from(train_bytes_per_s).saturating_mul(8);
            self.idle_verdict(
                ProbeVerdict::Confirmed,
                &format!("测得 {} kbps，链路没有明显变差，码率不变", capacity / 1000),
            );
        }
    }

    fn restore_idle(&mut self, now: Time, delivered: Option<(u64, u64)>) {
        // 画面停下了：半分辨率时在后台送原尺寸的关键帧（补清晰）
        let key_pending = self.key_pending();
        if self
            .scale
            .on_idle_with_receipt(now, self.rate_bps(), key_pending, delivered)
        {
            self.refresh.restore = true;
            self.event("编码分辨率升回原尺寸：画面停下了，后台送原尺寸关键帧".to_owned());
        }
    }

    fn adapt_profile(&mut self, loss_permille: u16) {
        if self.network.observe_loss(loss_permille) {
            self.stats.profile_switches = self.stats.profile_switches.saturating_add(1);
            self.event(format!(
                "网络画像 稳定 → 无线：连续两次反馈丢包 ≥ {}‰（这次 {loss_permille}‰），加纠错、随机丢包不再降码率",
                FEC_FROM_LOSS_PERMILLE
            ));
        }
    }

    /// 接收端的反馈（没有扩展测量时用）。
    pub fn on_feedback(&mut self, now: Time, feedback: &Feedback) {
        self.touch(now);
        self.observe(now, feedback, Extension::default());
    }

    /// 只用本次新确认的最新变化帧或细化帧。累计 floor、旧 ACK、纠错字节均不能充当新证据。
    fn latest_idle_delivery(&self, now: Time, feedback: &Feedback) -> Option<(u64, u64)> {
        if self.scale.permille() == crate::scale::FULL_PERMILLE
            || feedback.loss_permille != 0
            || feedback.delivered & 1 == 0
            || feedback.floor != self.last_frame
            || self.key_pending()
        {
            return None;
        }
        let id = self.flight.frames().next_back()?.id;
        let kept = self.recent.back()?;
        if id != feedback.floor
            || id == self.reference.anchor()
            || kept.frame != id
            || self.network.attempts.last_complete(kept.frame).is_none()
        {
            return None;
        }
        Some((kept.bytes, now.since(kept.published)))
    }

    fn acknowledge(&mut self, now: Time, feedback: &Feedback, mut settled: impl FnMut(Settlement)) {
        if let Some(latest) = self.recent.back_mut() {
            if let FollowingCapture::AwaitingReceipt(id) = latest.following {
                if feedback.confirms(id) {
                    latest.following = FollowingCapture::IdleRepair;
                }
            }
        }
        match self.encoder.as_mut() {
            Some(encoder) => encoder.on_feedback(feedback.floor, feedback.delivered),
            None => self.notes.1 = Some((feedback.floor, feedback.delivered)),
        }
        while let Some(event) = self.flight.settle_first(feedback) {
            self.apply_settlement(now, event);
            if event.result == Outcome::Delivered
                && event.id == feedback.floor
                && feedback.loss_permille == 0
            {
                self.check_scale_delivery(now, event.id);
            }
            settled(event);
        }
    }

    /// 只用本次结算的同一参考链后继帧。重放的 ACK 不会再次产生结算。
    fn check_scale_delivery(&mut self, now: Time, id: u32) {
        if self.scale.permille() == crate::scale::FULL_PERMILLE
            || self.codec != Codec::H264
            || !self.reports
            || self.key_pending()
            || id <= self.reference.anchor()
        {
            return;
        }
        let Some(frame) = self.recent.iter().rev().find(|f| f.frame == id) else {
            return;
        };
        if !self.network.complete_delivery(id, frame.published) {
            return;
        }
        let Some(rate) = self.scale_rate(now) else {
            return;
        };
        let elapsed = now.since(frame.published);
        if self
            .scale
            .restore_after_delivery(now, rate, frame.bytes, elapsed)
        {
            self.refresh.restore = true;
            self.event(format!(
                "编码分辨率升回原尺寸：后继帧 {id} 的原片完整交付，用时 {elapsed} µs"
            ));
        }
    }

    fn apply_settlement(&mut self, now: Time, event: Settlement) {
        use reference::Intent;
        let intent = self.reference.assess(event);
        self.network.end_recovery(event.id);
        if event.result == Outcome::Delivered && self.reports {
            if cfg!(feature = "h264-forecast-tail") {
                self.forecast.delivered(event.id, now);
            }
            if let Some(limit) = self
                .recent
                .iter()
                .rev()
                .find(|k| k.frame == event.id && now.since(k.published) <= 3_500_000)
                .and_then(|k| k.limit)
            {
                if let Some(rate) = self.network.delivered_limit(now, limit) {
                    self.event(format!("大帧延续 frame={} pacing_bps={rate}", event.id));
                }
            }
        }
        if event.result != Outcome::Delivered {
            if let Some(ring) = &mut self.stage_identities {
                ring.cancel(event.id);
            }
        }
        if matches!(intent, Intent::RecoverAbandoned | Intent::RecoverUnverified) {
            self.notify_reference_recovery(event.id);
        }
        self.settle_sharp_start(now, event);
        // 到期没有收到控制报，不能结束关键帧送达测量。
        if event.result == Outcome::Unconfirmed {
            return;
        }
        if let Some((_, sent)) = self.key_sent.filter(|(key, _)| *key == event.id) {
            if event.result == Outcome::Delivered {
                let took = self.delivery_us(now, event.id, sent);
                if self.network.attempts.retries(event.id).next().is_some() {
                    self.scale.note_key_resent();
                }
                self.scale.on_key_delivered(took, self.rtt_us);
            }
            self.key_sent = None;
        }
    }
}

/// 接收端的计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReceiverStats {
    /// Verified early jobs submitted to the ordered decode queue.
    pub office_early: u64,
    /// 解出并显示的帧数。
    pub decoded: u32,
    /// 因为缺参考帧而没解的帧数（等关键帧期间）。
    pub skipped: u32,
    /// 码流有问题、解码失败的帧数。
    pub bad: u32,
    /// 收齐的帧的字节数。
    pub video_bytes: u64,
    /// 收齐的帧数（不管能不能解）。
    pub assembled: u32,
    /// 收齐一帧用的时间（第一个分片到最后一个，微秒）之和与最大值：大帧突发、丢包重传时变长。
    pub assembly_us_sum: u64,
    /// 收齐一帧用的最长时间（微秒）；诊断日志取走后清零（见 [`MediaReceiver::take_assembly_max`]）。
    pub assembly_us_max: u64,
    /// 发出的重传请求（分片数）。
    pub nacks_sent: u32,
}

/// 接收端交出的一帧画面。
#[derive(Debug)]
pub struct Shown<'a> {
    /// 解码成功的这一帧自带的同源证据。
    pub hint: Option<Hint>,
    /// 帧号。
    pub frame_id: u32,
    /// 是否关键帧。
    pub key: bool,
    /// 画面。
    pub screen: &'a Screen,
}

/// 交给解码线程的一帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeJob {
    pub hint: Option<Hint>,
    /// 真实分片参考与本机组装完成时刻；不是SPS尺寸或跨机钟。
    pub ref_frame: u32,
    pub assembled_at: Time,
    /// 帧号。
    pub frame_id: u32,
    /// 帧头。
    pub header: FrameHeader,
    /// 码流。
    pub data: Vec<u8>,
    /// 收到这一帧第一个分片的时间（量“操作到画面”各段用，见 [`crate::reaction`]）。
    pub first_seen: Time,
}

/// 解码线程上的解码器。自己也记着有没有失败过：失败之后、关键帧到来之前的帧都不解，
/// 免得把接不上的帧交给解码器（接收端知道失败之前可能已经派出了几帧）。
pub struct DecodeWorker {
    display: crate::temporal::Presentation,
    decoder: Box<dyn VideoDecoder>,
    broken: bool,
}

impl std::fmt::Debug for DecodeWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodeWorker")
            .field("broken", &self.broken)
            .finish_non_exhaustive()
    }
}

impl DecodeWorker {
    /// 调用方已经交出上一幅结果，当前没有待解帧。
    pub fn prepare_output(&mut self) {
        self.decoder.prepare_output();
    }

    /// 创建。
    #[must_use]
    pub fn new(decoder: Box<dyn VideoDecoder>) -> Self {
        Self {
            decoder,
            display: crate::temporal::Presentation::default(),
            broken: false,
        }
    }

    /// 现在用的解码器（详情面板用）。
    #[must_use]
    pub fn backend(&self) -> String {
        self.decoder.backend()
    }

    /// 解一帧。返回要显示的画面（`None` 表示这一帧没有新画面）；失败或因为等关键帧而没解时返回错误。
    pub fn decode(&mut self, job: &DecodeJob) -> Result<Option<Picture>, Error> {
        let independent = job.header.key || job.header.codec == Codec::Tile;
        if self.broken && !independent {
            return Err(Error::Inconsistent("之前的帧解码失败，等关键帧"));
        }
        let result = self.decoder.decode_picture(&job.header, &job.data);
        self.broken = result.is_err();
        if self.decoder.synchronous_pixels() && job.header.codec == Codec::H264 {
            if let Ok(Some(picture)) = result {
                return Ok(Some(self.display.show(
                    job.frame_id,
                    job.header.key,
                    job.hint,
                    picture,
                )));
            }
        }
        self.display = crate::temporal::Presentation::default();
        result
    }

    /// 解码器里还有值得等的帧（见 [`VideoDecoder::awaiting_output`]）。
    #[must_use]
    pub fn awaiting_output(&self) -> bool {
        !self.broken && self.decoder.awaiting_output()
    }

    /// 等解码器的输出最多 `wait`。出错和解码失败一样：之后要等关键帧。
    ///
    /// # Errors
    /// 解码器出错。
    pub fn wait_output(&mut self, wait: std::time::Duration) -> Result<Option<Picture>, Error> {
        let result = self.decoder.wait_output(wait);
        self.broken = result.is_err();
        result
    }
}

/// 画面接收端。
///
/// 两种用法：解码器交给它（[`MediaReceiver::new`]），[`MediaReceiver::on_datagram`] 直接解出画面（仿真用）；
/// 或者解码器放在别的线程（[`MediaReceiver::detached`]），[`MediaReceiver::on_datagram_deferred`]
/// 交出解码任务，由 [`DecodeWorker`] 在解码线程上执行。
pub struct MediaReceiver {
    rgb_hints: Option<crate::temporal::ProofFormat>,
    #[cfg(feature = "h264-recovery-preview")]
    preview: Option<preview::Decoder>,
    confirmation_requested: Option<u32>,
    rgb_reference: Option<(u32, (u16, u16))>,
    decoder: Option<Box<dyn VideoDecoder>>,
    reassembler: Reassembler,
    tracker: DelayTracker,
    metrics: ReceiverMetrics,
    log: DeliveryLog,
    /// 最后交给解码器的帧号；`None` 表示要等关键帧。
    decoded: Option<u32>,
    stats: ReceiverStats,
    last_feedback: Option<Feedback>,
    /// 发到达报告（双方都支持 [`crate::proto::Caps::TRANSPORT_CC`]）。
    reports: bool,
    arrivals: ArrivalRecorder,
    /// 反馈里的探测结果带组号（见 [`Self::set_probe_ids`]）。
    probe_ids: bool,
    /// 清晰起步的接收端（见 [`Self::set_sharp_start`]），默认 `None`。
    start_hold: Option<start_hold::StartHold>,
}

impl std::fmt::Debug for MediaReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaReceiver")
            .field("decoded", &self.decoded)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl MediaReceiver {
    /// 创建。`deadline_us` 是一帧从第一个分片到收齐允许的时间。
    #[must_use]
    pub fn new(now: Time, deadline_us: u64, decoder: Box<dyn VideoDecoder>) -> Self {
        Self {
            decoder: Some(decoder),
            ..Self::detached(now, deadline_us)
        }
    }

    /// 创建，解码器放在别的线程（见类型说明）。
    #[must_use]
    pub fn detached(now: Time, deadline_us: u64) -> Self {
        Self {
            decoder: None,
            rgb_hints: None,
            #[cfg(feature = "h264-recovery-preview")]
            preview: None,
            confirmation_requested: None,
            rgb_reference: None,
            reassembler: Reassembler::new(deadline_us, 16),
            tracker: DelayTracker::new(now),
            metrics: ReceiverMetrics::new(),
            log: DeliveryLog::new(),
            decoded: None,
            stats: ReceiverStats::default(),
            last_feedback: None,
            reports: false,
            arrivals: ArrivalRecorder::new(),
            probe_ids: false,
            start_hold: None,
        }
    }

    /// 清晰起步，核心库默认关，两端会话协商到就打开（见 [`start_hold`]）。打开后每出一幅图先问 [`Self::start_display`]，
    /// 留着没显示时在 [`Self::start_release_at`] 问 [`Self::release_start`]。两端要一起打开。
    pub fn set_sharp_start(&mut self, on: bool) {
        self.start_hold = on.then(start_hold::StartHold::new);
    }

    /// 第 `frame` 帧解出来了：现在显示，还是先留着。
    pub fn start_display(&mut self, now: Time, frame: u32) -> StartDisplay {
        self.start_hold
            .as_mut()
            .map_or(StartDisplay::Show, |h| h.display(now, frame))
    }

    /// 留着的那一帧现在该显示了（到了时限、结论是不等，或用户在操作）。
    pub fn release_start(&mut self, now: Time) -> Option<u32> {
        self.start_hold.as_mut().and_then(|h| h.release(now))
    }

    /// 首帧等没等、为什么显示，诊断用。没协商清晰起步是 `None`。
    #[must_use]
    pub fn start_outcome(&self) -> Option<StartOutcome> {
        self.start_hold.as_ref().map(start_hold::StartHold::outcome)
    }

    /// 什么时候再来问 [`Self::release_start`]。
    #[must_use]
    pub fn start_release_at(&self) -> Option<Time> {
        self.start_hold.as_ref().and_then(|h| h.next_at())
    }

    /// 用户按键、输入文本或点击了：不再等清晰帧。接着问 [`Self::release_start`]。
    pub fn note_start_operation(&mut self, now: Time) {
        if let Some(hold) = &mut self.start_hold {
            hold.on_operation(now);
        }
    }

    /// 让没让首帧等清晰帧：等了是 `Some(true)`，立刻显示是 `Some(false)`，没协商或者没下过结论是 `None`。
    #[must_use]
    pub fn start_held(&self) -> Option<bool> {
        self.start_hold
            .as_ref()
            .and_then(start_hold::StartHold::held)
    }

    /// 清晰起步接收端的结论，写日志用。
    pub fn take_start_notes(&mut self) -> Vec<String> {
        self.start_hold
            .as_mut()
            .map_or_else(Vec::new, |h| h.take_notes())
    }

    fn start_reporting(&self) -> bool {
        self.start_hold.as_ref().is_some_and(|h| h.reporting())
    }

    /// 打开到达报告（握手时双方都支持 [`crate::proto::Caps::TRANSPORT_CC`]）。
    pub fn set_reports(&mut self, on: bool) {
        self.reports = on;
    }

    /// 计数。
    #[must_use]
    pub const fn stats(&self) -> ReceiverStats {
        self.stats
    }

    /// 只在双方已选用 H.264 紧凑帧头的实验中打开。默认仍严格按原帧头解析。
    pub fn enable_rgb_hints(&mut self) {
        self.enable_rgb_format(crate::temporal::ProofFormat::Motion);
    }

    /// 握手或仿真在收发两端选择相同的证明格式。切换时不能沿用旧会话尺寸。
    pub fn enable_rgb_format(&mut self, format: crate::temporal::ProofFormat) {
        if self.rgb_hints != Some(format) {
            self.rgb_reference = None;
            self.rgb_hints = Some(format);
        }
    }

    /// 最近显示的画面。
    #[must_use]
    pub fn screen(&self) -> Option<&Screen> {
        self.decoder.as_ref().and_then(|d| d.screen())
    }

    /// 设置纠错方式（和发送端一致，按握手协商）。
    pub fn set_fec(&mut self, fec: Fec) {
        self.reassembler.set_fec(fec);
    }

    /// 打开或关闭关键帧宽限（解码器是 H.264 时打开，见 [`crate::transport::Reassembler::set_keyframe_grace`]）。
    pub fn set_keyframe_grace(&mut self, on: bool) {
        self.reassembler.set_keyframe_grace(on);
    }

    /// 分片重组的计数（例如超时作废了多少帧）。
    #[must_use]
    pub const fn reassembly(&self) -> crate::transport::ReassemblyStats {
        self.reassembler.stats()
    }

    /// 收到一个视频数据报。`send_time`、`seq`、`flags` 来自数据报头。
    /// 收齐并解出帧时返回最新的一帧（一个数据报可能让几帧一起能解：参考帧补齐了，等它的帧跟着解）。
    /// 分片本身不合法时返回错误（调用方计为坏数据报）。
    pub fn on_datagram(
        &mut self,
        now: Time,
        send_time: Time,
        seq: u32,
        flags: u8,
        body: &[u8],
    ) -> Result<Option<Shown<'_>>, Error> {
        self.on_datagram_observed(now, send_time, seq, flags, body, |_, _, _, _| {})
    }

    /// 每张有像素输出的图都按解码顺序交给重建器，包括连带释放的中间帧。
    /// 回调不代表显示。只有返回的最后一张图可提交显示和计时。
    pub fn on_datagram_observed(
        &mut self,
        now: Time,
        send_time: Time,
        seq: u32,
        flags: u8,
        body: &[u8],
        mut decoded: impl FnMut(u32, bool, Option<Hint>, &Screen),
    ) -> Result<Option<Shown<'_>>, Error> {
        let jobs = self.assemble(now, send_time, seq, flags, body)?;
        if jobs.is_empty() {
            return Ok(None);
        }
        let decoder = self.decoder.as_mut().ok_or(Error::InvalidArgument(
            "解码器不在这里：用 on_datagram_deferred",
        ))?;
        let mut shown = None;
        let mut failed = false;
        for job in jobs {
            if failed {
                // 前一帧解失败了，接在它后面的帧也解不了
                self.stats.skipped = self.stats.skipped.saturating_add(1);
                #[cfg(feature = "h264-recovery-preview")]
                if !self
                    .preview
                    .as_ref()
                    .is_some_and(|a| a.waiting(job.frame_id))
                {
                    self.log.advance(job.frame_id);
                }
                #[cfg(not(feature = "h264-recovery-preview"))]
                self.log.advance(job.frame_id);
                continue;
            }
            match decoder.decode(&job.header, &job.data) {
                Ok(picture) => {
                    self.decoded = Some(job.frame_id);
                    #[cfg(feature = "h264-recovery-preview")]
                    let early = self
                        .preview
                        .as_mut()
                        .is_some_and(|v| v.decoded(job.frame_id));
                    #[cfg(not(feature = "h264-recovery-preview"))]
                    let early = false;
                    if !early {
                        self.log.delivered(job.frame_id);
                    }
                    if let Some(screen) = picture {
                        decoded(job.frame_id, job.header.key, job.hint, screen);
                        self.stats.decoded = self.stats.decoded.saturating_add(1);
                        shown = Some((job.frame_id, job.header.key, job.hint));
                    }
                }
                Err(_) => {
                    self.decoded = None;
                    self.stats.bad = self.stats.bad.saturating_add(1);
                    #[cfg(feature = "h264-recovery-preview")]
                    if !self
                        .preview
                        .as_ref()
                        .is_some_and(|a| a.waiting(job.frame_id))
                    {
                        self.log.advance(job.frame_id);
                    }
                    #[cfg(not(feature = "h264-recovery-preview"))]
                    self.log.advance(job.frame_id);
                    failed = true;
                    shown = None;
                }
            }
        }
        let screen = decoder.screen();
        Ok(shown
            .zip(screen)
            .map(|((frame_id, key, hint), screen)| Shown {
                hint,
                frame_id,
                key,
                screen,
            }))
    }

    /// 解码器放在别的线程时用：收齐帧、而且接得上时，返回交给解码线程的任务（按顺序，可能几帧一起：
    /// 参考帧补齐了，等它的帧跟着交出）。这些帧先算作送达；解码线程报告失败时调用 [`Self::decode_failed`]。
    pub fn on_datagram_deferred(
        &mut self,
        now: Time,
        send_time: Time,
        seq: u32,
        flags: u8,
        body: &[u8],
    ) -> Result<Vec<DecodeJob>, Error> {
        self.on_datagram_deferred_bounded(now, send_time, seq, flags, body, usize::MAX)
            .map(|(jobs, _)| jobs)
    }

    /// 解码队列仅有一个生产者。传入当前可用槽数，一个补片可能一次放行多帧。
    /// 返回能按序入队的任务，以及本次是否有帧因队列已满被拒绝。
    pub fn on_datagram_deferred_bounded(
        &mut self,
        now: Time,
        send_time: Time,
        seq: u32,
        flags: u8,
        body: &[u8],
        available: usize,
    ) -> Result<(Vec<DecodeJob>, bool), Error> {
        let mut jobs = self.assemble(now, send_time, seq, flags, body)?;
        for (index, job) in jobs.iter().enumerate() {
            if index < available {
                self.decoded = Some(job.frame_id);
                // Early jobs reserve their place in decode order. Only the
                // independently verified original may advance delivery.
                #[cfg(feature = "h264-recovery-preview")]
                if self
                    .preview
                    .as_mut()
                    .is_some_and(|p| p.decoded(job.frame_id))
                {
                    self.stats.office_early = self.stats.office_early.saturating_add(1);
                    continue;
                }
                self.log.delivered(job.frame_id);
            } else {
                // 未入队的帧不能确认送达，也不能再作为下一帧的参考。
                self.skip_missing_reference(job.frame_id);
            }
        }
        let overflow = jobs.len() > available;
        jobs.truncate(available);
        Ok((jobs, overflow))
    }

    /// 解码线程解出了一帧。
    pub const fn decode_succeeded(&mut self) {
        self.stats.decoded = self.stats.decoded.saturating_add(1);
    }

    /// 解码线程解失败了（或者因为之前失败过而没解）：之后等关键帧。
    pub const fn decode_failed(&mut self) {
        self.decoded = None;
        self.stats.bad = self.stats.bad.saturating_add(1);
    }

    fn ordinary_frames(
        &mut self,
        now: Time,
        packet: VideoPacket,
    ) -> Result<Vec<crate::transport::Frame>, Error> {
        let Some(first) = self.reassembler.push(now, packet)? else {
            return Ok(Vec::new());
        };
        Ok(std::iter::once(first)
            .chain(std::iter::from_fn(|| self.reassembler.take_ready()))
            .collect())
    }

    /// 独立预览走同一条网络和回报链，不进入参考帧重组。
    #[cfg(feature = "h264-plan-repair")]
    pub fn observe_scroll(&mut self, now: Time, header: &crate::proto::Header, size: usize) {
        self.record_arrival(now, header.send_time, header.seq, size);
    }

    fn record_arrival(&mut self, now: Time, send_time: Time, seq: u32, size: usize) {
        self.tracker.on_packet(now, send_time, seq, size);
        if self.reports {
            self.arrivals.on_packet(now, seq);
        }
    }

    /// 重组分片；收齐帧并且接得上时返回解码任务（按顺序）。
    fn assemble(
        &mut self,
        now: Time,
        send_time: Time,
        seq: u32,
        flags: u8,
        body: &[u8],
    ) -> Result<Vec<DecodeJob>, Error> {
        self.record_arrival(now, send_time, seq, body.len());
        // 探测用的填充包：记到达时间；开头 4 字节是组号，按组测包串速率（见 Caps::PROBE_TRAIN），
        // 第 9–12 字节是这一组一共几个包（老版本发的是 0：不知道）
        if flags & FLAG_PADDING != 0 {
            if let Some(id) = body.first_chunk::<4>() {
                let total = body
                    .get(8..12)
                    .and_then(|b| b.first_chunk::<4>())
                    .map_or(0, |b| u32::from_le_bytes(*b));
                self.metrics
                    .on_probe(now, send_time, u32::from_le_bytes(*id), total, body.len());
            }
            #[cfg(feature = "h264-recovery-preview")]
            if let Some(last) = self
                .decoded
                .filter(|id| self.reassembler.floor() == Some(*id))
            {
                if let Some(frame) = self
                    .preview
                    .as_mut()
                    .and_then(|rx| rx.probe_frame(now, last, body))
                {
                    return Ok(self.accept(frame, Some(last)).into_iter().collect());
                }
            }
            return Ok(Vec::new());
        }
        let mut r = Reader::new(body);
        let header = VideoHeader::decode(&mut r)?;
        self.metrics
            .on_packet(now, send_time, header.frame_id, body.len());
        if let Some(hold) = &mut self.start_hold {
            hold.on_packet(
                now,
                send_time,
                header.frame_id,
                body.len().saturating_add(HEADER_LEN),
            );
        }
        let packet = VideoPacket {
            header,
            parity: flags & FLAG_PARITY != 0,
            data: r.rest().to_vec(),
        };
        if packet.header.ref_frame == packet.header.frame_id {
            if let Some(hold) = &mut self.start_hold {
                if let Some(place) =
                    key_watch::Place::of(&packet.header, packet.parity, &packet.data)
                {
                    hold.on_key_packet(now, send_time, packet.header.frame_id, place);
                }
            }
        }
        let requested = (self.rgb_hints.is_some()
            && self.reports
            && flags & reports::REQUEST_CONFIRMATION != 0)
            .then_some(packet.header.frame_id);
        #[cfg(feature = "h264-recovery-preview")]
        if flags & preview::FLAG != 0 && self.preview.is_none() {
            return Err(Error::Inconsistent("未启用跨帧恢复"));
        }
        #[cfg(feature = "h264-recovery-preview")]
        let frames = if let Some(assist) = self.preview.as_mut() {
            assist.receive(
                now,
                &mut self.reassembler,
                packet,
                flags & preview::FLAG != 0,
                &mut self.log,
                self.decoded,
            )?
        } else {
            self.ordinary_frames(now, packet)?
        };
        #[cfg(not(feature = "h264-recovery-preview"))]
        let frames = self.ordinary_frames(now, packet)?;
        let mut jobs = Vec::with_capacity(frames.len());
        // 前一个交给解码器的帧（解码在后面做；按顺序判断接不接得上）
        #[cfg(feature = "h264-recovery-preview")]
        self.forget_expired_preview();
        let mut last = self.decoded;
        for frame in frames {
            if let Some(job) = self.accept(frame, last) {
                last = Some(job.frame_id);
                // 只认提出请求的该帧。一个包放行的其他参考不能继承这个请求。
                #[cfg(feature = "h264-recovery-preview")]
                let eligible = !self
                    .preview
                    .as_ref()
                    .is_some_and(|a| a.waiting(job.frame_id));
                #[cfg(not(feature = "h264-recovery-preview"))]
                let eligible = true;
                if eligible
                    && requested == last
                    && job.header.codec == Codec::H264
                    && !job.header.key
                {
                    self.confirmation_requested = last;
                }
                jobs.push(job);
            } else {
                last = None;
            }
        }
        Ok(jobs)
    }

    /// 收齐的一帧：记计数；接在 `last`（前一个交给解码器的帧）后面能解时返回解码任务，否则记为没送达。
    fn accept(
        &mut self,
        mut frame: crate::transport::Frame,
        last: Option<u32>,
    ) -> Option<DecodeJob> {
        let took = frame.completed.since(frame.first_seen);
        self.stats.assembled = self.stats.assembled.saturating_add(1);
        self.stats.assembly_us_sum = self.stats.assembly_us_sum.saturating_add(took);
        self.stats.assembly_us_max = self.stats.assembly_us_max.max(took);
        self.stats.video_bytes = self
            .stats
            .video_bytes
            .saturating_add(u64::try_from(frame.data.len()).unwrap_or(u64::MAX));
        #[cfg(feature = "h264-recovery-preview")]
        if self
            .preview
            .as_mut()
            .is_some_and(|p| p.unavailable(frame.frame_id))
        {
            self.skip_missing_reference(frame.frame_id);
            return None;
        }
        if let Some(hold) = &mut self.start_hold {
            hold.on_frame(frame.completed, frame.frame_id, &mut frame.data);
        }
        let hint = if let Some(format) = self.rgb_hints {
            let adjacent = frame.ref_frame.checked_add(1) == Some(frame.frame_id);
            // 缺参考时没有尺寸可以还原。先按相邻增量依赖判跳过，
            // 不能拿尚未展开的紧凑前缀当普通 H.264 帧头解析。
            if adjacent
                && last != Some(frame.ref_frame)
                && Hint::needs_reference_size(&frame.data, format)
            {
                self.skip_missing_reference(frame.frame_id);
                return None;
            }
            let size = self.rgb_reference.and_then(|(id, size)| {
                (adjacent && last == Some(id) && frame.ref_frame == id).then_some(size)
            });
            Hint::unpack_frame(&mut frame.data, size, format)
        } else {
            None
        };
        let Ok((fh, data)) = FrameHeader::parse(&frame.data) else {
            self.stats.bad = self.stats.bad.saturating_add(1);
            #[cfg(feature = "h264-recovery-preview")]
            if !self
                .preview
                .as_ref()
                .is_some_and(|a| a.waiting(frame.frame_id))
            {
                self.log.advance(frame.frame_id);
            }
            #[cfg(not(feature = "h264-recovery-preview"))]
            self.log.advance(frame.frame_id);
            return None;
        };
        // 视频编码的增量帧只能接在它参考的那一帧后面解；块编码的每一帧都能直接应用。
        let decodable = fh.key
            || fh.codec == Codec::Tile
            || last == Some(frame.ref_frame) && frame.ref_frame != frame.frame_id;
        if !decodable {
            self.skip_missing_reference(frame.frame_id);
            return None;
        }
        if self.rgb_hints.is_some() {
            self.rgb_reference =
                (fh.codec == Codec::H264).then_some((frame.frame_id, (fh.width, fh.height)));
        }
        Some(DecodeJob {
            hint,
            ref_frame: frame.ref_frame,
            assembled_at: frame.completed,
            frame_id: frame.frame_id,
            header: fh,
            data: data.to_vec(),
            first_seen: frame.first_seen,
        })
    }

    // 没交给解码器，不算送达，发送端据此补关键帧。
    fn skip_missing_reference(&mut self, id: u32) {
        self.decoded = None;
        self.stats.skipped = self.stats.skipped.saturating_add(1);
        #[cfg(feature = "h264-recovery-preview")]
        if !self.preview.as_ref().is_some_and(|a| a.waiting(id)) {
            self.log.advance(id);
        }
        #[cfg(not(feature = "h264-recovery-preview"))]
        self.log.advance(id);
    }

    #[cfg(feature = "h264-recovery-preview")]
    fn forget_expired_preview(&mut self) {
        if let (Some(decoder), Some(floor)) = (&mut self.preview, self.reassembler.floor()) {
            if decoder.abandoned(floor) {
                self.decoded = None;
                self.rgb_reference = None;
            }
        }
    }

    /// 让超时的帧作废。返回反馈里的 `floor`（据此判断有没有新情况要报告）和作废的帧号。
    pub fn settle(&mut self, now: Time) -> (u32, Vec<u32>) {
        let expired = self.reassembler.expire(now);
        #[cfg(feature = "h264-recovery-preview")]
        self.forget_expired_preview();
        if let Some(floor) = self.reassembler.floor() {
            self.log.advance(floor);
        }
        (self.log.snapshot().0, expired)
    }

    /// 有没有缺了一阵子的分片要请求重传。
    #[must_use]
    pub fn wants_nack(&self, now: Time) -> bool {
        !self.nacks(now, 1).is_empty()
    }

    /// 要请求重传的分片：这一帧第一片到了 10 ms，缺的全要（发送端按“发出之后过了往返加排队”决定真的重传哪些）。
    /// 按空洞和超时判丢（RFC 9002）试过：虚假重传少了很多，但丢一大片时恢复变慢（drop-while-idle 冻结 1666 ms），
    /// 先没用，见 docs/research/L-framework.md 6.9。
    fn nacks(&self, now: Time, limit: usize) -> Vec<(u32, u16)> {
        self.reassembler.missing(now, NACK_AFTER_US, limit)
    }

    /// 生成一个反馈数据报：反馈加上缺失分片的重传请求。
    pub fn feedback_datagram(&mut self, now: Time) -> Vec<u8> {
        let feedback = self.feedback(now);
        let mut nacks = self.nacks(now, MAX_NACKS);
        // 先给进度留位置，只对最终写进数据报的请求登记等待机会。
        let mut list = if self.probe_ids {
            self.reassembler.progress(PROGRESS_FRAMES)
        } else {
            Vec::new()
        };
        if self.reports {
            list.extend(self.start_hold.as_mut().and_then(|h| h.entry()));
        }
        nacks.truncate(MAX_NACKS.saturating_sub(list.len()));
        self.reassembler.requested(now, &nacks);
        self.stats.nacks_sent = self
            .stats
            .nacks_sent
            .saturating_add(u32::try_from(nacks.len()).unwrap_or(u32::MAX));
        list.extend(nacks);
        let nacks = list;
        if self.reports {
            let report = self.arrivals.report();
            return encode_feedback_v2(&feedback, &nacks, report.as_ref());
        }
        let ext = self.metrics.report();
        if self.probe_ids {
            // 只带运行中探测那个号段的结果：起步、静止探测照旧只看包串速率，它们的反馈和老格式逐字节相同
            let probe = self.metrics.take_probe_report().filter(|p| {
                p.id & (RUN_PROBE_ID_BASE | START_PROBE_ID_BASE | IDLE_PROBE_ID_BASE)
                    == RUN_PROBE_ID_BASE
            });
            return encode_feedback_ids(&feedback, &ext, &nacks, probe.as_ref());
        }
        encode_feedback(&feedback, &ext, &nacks)
    }

    /// 反馈里的探测结果带组号（握手时双方都支持 [`crate::proto::Caps::PROBE_ID`]）。带到达报告的反馈格式不带。
    pub const fn set_probe_ids(&mut self, on: bool) {
        self.probe_ids = on;
    }

    /// 取走这段时间收齐一帧用的最长时间（微秒），清零。
    pub fn take_assembly_max(&mut self) -> u64 {
        std::mem::take(&mut self.stats.assembly_us_max)
    }

    /// 生成一条反馈，同时让超时的帧作废。
    pub fn feedback(&mut self, now: Time) -> Feedback {
        self.settle(now);
        let sample = self.tracker.report(now);
        let (floor, delivered) = self.log.snapshot();
        let feedback = Feedback {
            floor,
            delivered,
            queue_delay_us: sample.queue_delay_us,
            loss_permille: sample.loss_permille,
            recv_bytes_per_s: sample.recv_bytes_per_s,
        };
        self.last_feedback = Some(feedback);
        feedback
    }

    /// 最近一次反馈（丢包率、排队延迟等，界面显示网络质量用）。
    #[must_use]
    pub const fn last_feedback(&self) -> Option<Feedback> {
        self.last_feedback
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::estimator::RateEstimator;
    use std::sync::{Arc, Mutex};

    mod activity;
    mod burst_tail;
    mod coordinator;
    mod idle_restore;
    #[cfg(feature = "h264-recovery-preview")]
    mod key_preview;
    mod large_frame;
    mod lifecycle;
    mod quiet_retry;
    #[cfg(feature = "network-trace")]
    mod repair_evidence;
    mod repair_window;
    mod rs_fit;
    mod scale_evidence;
    mod scale_supply;
    mod service;
    mod sharp_flow;
    mod stage_feedback;
    mod startup;
    mod tail_loss;
    #[cfg(feature = "network-trace")]
    mod trace_pipeline;

    /// 每帧都比预算大得多的编码器（满屏视频、窄带宽）。
    struct HugeEncoder;

    impl VideoEncoder for HugeEncoder {
        fn codec(&self) -> Codec {
            Codec::H264
        }
        fn encode(
            &mut self,
            _id: u32,
            s: &Screen,
            _changed: bool,
            _budget: usize,
        ) -> Result<Option<EncodedFrame>, Error> {
            let header = FrameHeader {
                codec: Codec::H264,
                key: false,
                width: s.width(),
                height: s.height(),
            };
            Ok(Some(EncodedFrame {
                payload: header.frame(&[0u8; 20_000]),
                key: false,
                qp: None,
            }))
        }
        fn on_feedback(&mut self, _floor: u32, _mask: u32) {}
        fn on_lost(&mut self, _frame_id: u32) {}
        fn wants_refine(&self) -> bool {
            false
        }
    }

    /// 适配的最后一步：帧率降到最低（5 帧）之后还一直装不进预算 2 秒，降分辨率，说明原因。
    #[test]
    fn content_that_never_fits_drops_resolution_as_the_last_resort() {
        let mut tx = MediaSender::new(
            SenderConfig {
                start_bps: 200_000,
                min_bps: 200_000,
                max_bps: 200_000,
                ..cfg()
            },
            Box::new(HugeEncoder),
        );
        tx.scale = ScalePolicy::full();
        let mut t = Time::ZERO;
        let mut events = Vec::new();
        for i in 0..600u32 {
            t = t.plus(33_334);
            if tx.due(t) {
                let _ = tx
                    .on_frame(t, &Screen::new(16, 16, i), true, 40_000)
                    .unwrap();
            }
            events.extend(tx.take_events());
            if tx.scale.permille() < crate::scale::FULL_PERMILLE {
                break;
            }
        }
        assert_eq!(tx.fps(), 5, "先把帧率降到最低");
        assert_eq!(tx.scale.permille(), crate::scale::START_PERMILLE);
        assert!(
            events.iter().any(|e| e.contains("降分辨率是最后手段")),
            "{events:?}"
        );
    }

    /// 交像素和交 [`Frame`] 是同一条路：同样的画面、同样的时刻，出来的数据报逐字节相同。
    #[test]
    fn frames_and_screens_take_the_same_path() {
        let screen = Screen::new(64, 64, 1);
        let mut other = screen.clone();
        other.fill(8, 8, 16, 16, 0x00ff_0000);
        let mut by_screen = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let mut by_frame = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        for (i, s) in [&screen, &other, &other].into_iter().enumerate() {
            let now = Time(u64::try_from(i).unwrap() * 40_000);
            let changed = i < 2;
            let a = by_screen.on_frame(now, s, changed, 10_000).unwrap();
            let b = by_frame
                .on_frame_any(now, &Frame::rgb(s.clone()), changed, 10_000)
                .unwrap();
            assert_eq!(a.len(), b.len());
            for (x, y) in a.iter().zip(&b) {
                assert_eq!(
                    (x.flags, &x.body, x.fragment),
                    (y.flags, &y.body, y.fragment)
                );
            }
            assert_eq!(by_screen.stats(), by_frame.stats());
        }
        // 内容描述：不收它的编码器（这里的测试编码器、块编码、真 H.264 后端）如实拒绝
        let content = ContentDesc {
            version: 1,
            size: (64, 64),
            area_pixels: Arc::from(Vec::new()),
            area_detail: Arc::from(Vec::new()),
            luma: Vec::new(),
            dirty: Vec::new(),
            moves: Vec::new(),
        };
        assert!(content.luma_at((64, 64)).is_none());
        assert!(by_frame
            .on_described(Time(200_000), &content, true, 10_000)
            .is_err());
        // 编码器不在发送端里（产品的用法）：两个入口都说明该走哪条路
        let mut detached = MediaSender::detached(cfg(), Codec::H264);
        assert!(detached
            .on_frame_any(Time(0), &Frame::rgb(screen), true, 10_000)
            .is_err());
    }

    /// 回归（2026-11-27 Mac 日志，`P-fps-bitrate.md` M2）：硬件编码器因为预算放不下把帧丢了，发送端什么都没发出去；
    /// 这是网络受限，不能判成应用受限（应用受限不升码率，画面一直停着）。
    /// 现在 frame-v1 不看发送量的限制原因，原因只进诊断记录（[`SendLimit`]）：记录里不能写错。
    #[test]
    fn frames_dropped_by_the_encoder_for_lack_of_budget_are_network_limited() {
        let screen = Screen::new(64, 64, 1);
        let acked = |id: u32| Feedback {
            floor: id,
            delivered: 1,
            ..Feedback::default()
        };
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.scale = ScalePolicy::full();
        let _ = tx.on_frame(Time(0), &screen, true, 10_000).unwrap();
        tx.observe(Time(50_000), &acked(1), Extension::default());
        // 600 ms 没有任何原因、也没发东西：应用受限
        let mut t = 50_000;
        while t < 700_000 {
            t += 25_000;
            tx.on_tick(Time(t));
        }
        tx.observe(Time(t), &acked(1), Extension::default());
        assert_eq!(tx.last_observation().unwrap().limit, SendLimit::App);
        // 编码器丢帧：网络受限，之后 500 ms 内的反馈都算网络受限
        tx.encoder_dropped(Time(t + 10_000));
        assert_eq!(
            tx.net_limited,
            Some((Time(t + 10_000), NetCause::EncoderDropped))
        );
        tx.observe(Time(t + 300_000), &acked(1), Extension::default());
        assert_eq!(
            tx.last_observation().unwrap().limit,
            SendLimit::Network(NetCause::EncoderDropped)
        );
    }

    #[test]
    fn busy_encoder_reports_other_constraints_without_touching_network_accounting() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.on_frame(Time(0), &Screen::new(64, 64, 1), true, 50_000)
            .unwrap();
        let before = (tx.clock, tx.net_limited, tx.stats());
        let slot = tx.request_frame(Time(100_000), true, true, true);
        assert!(slot.due && slot.pacer_busy && slot.admission.key_pending);
        assert_eq!(slot.transport(), Some(Block::Reference));
        assert_eq!(slot.decision(), Decision::Encoding);
        assert_eq!((tx.clock, tx.net_limited, tx.stats()), before);
        let blocked = tx.request_frame(Time(100_000), true, false, true);
        assert_eq!(blocked.decision(), Decision::Network(Block::Reference));
        assert_eq!(tx.net_limited, Some((Time(100_000), NetCause::KeyPending)));
    }

    /// 发送量受谁限制按原因判：有任何网络受限的原因就不算应用受限，500 ms 都没有、发出的量也少才算。
    #[test]
    fn the_send_limit_is_judged_by_cause_not_by_ratio() {
        let screen = Screen::new(64, 64, 1);
        let acked = |id: u32| Feedback {
            floor: id,
            delivered: 1,
            ..Feedback::default()
        };
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.scale = ScalePolicy::full();
        assert_eq!(
            tx.send_limit(Time(0)),
            SendLimit::Network(NetCause::Start),
            "会话刚开始：还没观察够"
        );
        // 没东西要编、没到时间：不编，也不算被网络拦下
        assert!(!tx.frame_gate(Time(0), false, false));
        assert!(tx.frame_gate(Time(0), true, false));
        let key = tx.on_frame(Time(0), &screen, true, 10_000).unwrap();
        assert!(!tx.frame_gate(Time(1_000), true, false), "没到下一帧的时间");
        assert_eq!(tx.net_limited, Some((Time(0), NetCause::FrameNearBudget)));
        // 关键帧没确认：该编帧时被拦下，记“关键帧还没确认”
        assert!(!tx.frame_gate(Time(40_000), true, false));
        assert_eq!(tx.net_limited, Some((Time(40_000), NetCause::KeyPending)));
        tx.observe(Time(50_000), &acked(1), Extension::default());
        assert_eq!(
            tx.last_observation().unwrap().limit,
            SendLimit::Network(NetCause::KeyPending)
        );
        // 之后 500 ms 什么原因都没有、几乎不发（预算桶攒满）：应用受限
        let mut t = 50_000;
        while t < 525_000 {
            t += 25_000;
            tx.on_tick(Time(t));
            assert_eq!(
                tx.send_limit(Time(t)),
                SendLimit::Network(NetCause::KeyPending),
                "{t}"
            );
        }
        tx.on_tick(Time(550_000));
        tx.observe(Time(550_000), &acked(1), Extension::default());
        assert_eq!(tx.last_observation().unwrap().limit, SendLimit::App);
        // 小帧（远不到预算的八成）照常发：还是应用受限
        assert!(tx.frame_gate(Time(560_000), true, false));
        let small = tx.on_frame(Time(560_000), &screen, true, 10_000).unwrap();
        tx.on_packet_sent(Time(560_000), 1, &small[0]);
        tx.observe(Time(580_000), &acked(2), Extension::default());
        assert_eq!(tx.last_observation().unwrap().limit, SendLimit::App);
        // 节奏器里上一帧没发完：记一次网络受限
        assert!(!tx.frame_gate(Time(600_000), true, true));
        assert_eq!(
            tx.net_limited,
            Some((Time(600_000), NetCause::FrameBlocked))
        );
        // 500 ms 没有原因，但发出的量接近码率（预算桶没判受限）：算网络受限
        let big = Outgoing {
            body: vec![0u8; 1_200],
            ..key[0].clone()
        };
        let mut t = 600_000;
        while t < 1_200_000 {
            t += 5_000;
            tx.on_packet_sent(Time(t), 2, &big);
        }
        assert_eq!(
            tx.send_limit(Time(t)),
            SendLimit::Network(NetCause::UsingRate)
        );
        // 编码分辨率低于原尺寸：一直算网络受限
        tx.scale = ScalePolicy::new();
        assert_eq!(
            tx.send_limit(Time(t)),
            SendLimit::Network(NetCause::ScaleReduced)
        );
    }

    /// 内容装不进预算（帧率降档）、重传被额度截断，都是网络受限的原因。
    #[test]
    fn overflowing_frames_and_capped_resends_are_network_limits() {
        let mut tx = MediaSender::new(
            SenderConfig {
                start_bps: 200_000,
                min_bps: 200_000,
                max_bps: 200_000,
                ..cfg()
            },
            Box::new(HugeEncoder),
        );
        tx.scale = ScalePolicy::full();
        let mut t = Time::ZERO;
        let mut first = Vec::new();
        for i in 0..20u32 {
            t = t.plus(33_334);
            if tx.frame_gate(t, true, false) {
                let out = tx
                    .on_frame(t, &Screen::new(16, 16, i), true, 40_000)
                    .unwrap();
                assert_eq!(tx.net_limited, Some((t, NetCause::FrameNearBudget)));
                if first.is_empty() {
                    first = out;
                }
            }
        }
        assert!(tx.fps() < 30, "装不进预算，帧率降档了");
        assert_eq!(
            tx.send_limit(t),
            SendLimit::Network(NetCause::FpsReduced),
            "降档期间一直算网络受限"
        );
        // 第一帧的分片都发出去了，接收端全要重传：额度（码率 × 40 ms = 1000 字节）只够补 3 片，其余截断
        for (i, o) in first.iter().enumerate() {
            tx.on_packet_sent(Time(40_000), u32::try_from(i).unwrap(), o);
        }
        let nacks: Vec<(u32, u16)> = (0..10).map(|i| (1, i)).collect();
        let fb = encode_feedback(&Feedback::default(), &Extension::default(), &nacks);
        let at = t.plus(1_000_000);
        let mut decisions = Vec::new();
        let again = tx
            .on_feedback_with_repairs(at, &fb, |d| decisions.push(d))
            .unwrap();
        assert_eq!(again.len(), 3);
        assert_eq!(tx.stats().resend_capped, 7);
        assert_eq!(decisions.len(), 4);
        let stop = decisions.last().unwrap();
        assert_eq!(stop.fragment, 3);
        assert_eq!(stop.reason, repair::Reason::Capped(7));
        assert!(stop.used_bytes >= stop.allowance_bytes);
        assert_eq!(tx.net_limited, Some((at, NetCause::ResendCapped)));
    }

    /// 起步探测的几种结束（链路不够宽、有丢包、探了没结果、探完）：都有结论、写进日志，起步探测都结束。
    #[test]
    fn the_start_probe_ends_in_every_way_with_a_logged_reason() {
        let screen = Screen::new(64, 64, 1);
        let acked = |id: u32, loss: u16| Feedback {
            floor: id,
            delivered: 1,
            loss_permille: loss,
            ..Feedback::default()
        };
        let begin = || {
            let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
            tx.set_start_probe(true);
            assert!(tx.start_probing());
            tx.on_frame(Time(0), &screen, true, 10_000).unwrap();
            // 本组测试从首Key已确认开始；未确认时禁止探测由真实收发链路回归覆盖。
            tx.on_feedback(Time(1_000), &acked(1, 0));
            tx
        };
        // 没有一帧证明链路是起步码率的 2 倍：不下结论、接着等，到 2 秒不探，写明
        let mut tx = begin();
        let start = tx.rate_bps();
        tx.on_tick(Time(0));
        tx.probe_on_candidate(Time(100_000), start * 19 / 10);
        assert!(tx.start_probing(), "证明不了的帧不下结论");
        assert!(tx.take_probes().is_empty());
        tx.on_tick(Time(START_PROBE_WAIT_MAX_US));
        assert!(!tx.start_probing());
        assert!(tx
            .take_events()
            .join("\n")
            .contains("不做起步探测：2 秒内没有一帧证明链路是起步码率的 2 倍"));
        // 门槛按起步码率算：等的时候码率被下界样本推高了也一样
        let mut tx = begin();
        tx.network.legacy_probe(Time(0), start * 3);
        assert!(tx.rate_bps() > start);
        tx.probe_on_candidate(Time(100_000), start * 2);
        assert!(tx.start_probing());
        assert_eq!(tx.take_probes().len(), 1, "2 倍起步码率：开始探");
        assert!(tx.take_events().join("\n").contains("原片试发候选"));
        // 有丢包：不探
        let mut tx = begin();
        tx.observe(Time(5_000), &acked(0, 50), Extension::default());
        assert!(!tx.start_probing());
        assert!(tx.take_events().join("\n").contains("不做起步探测：有丢包"));
        // 探了，到 1 秒没测到结果
        let mut tx = begin();
        tx.probe_on_candidate(Time(10_000), start * 2);
        assert!(tx.start_probing(), "在探");
        tx.on_tick(Time(10_000 + START_PROBE_MAX_US));
        assert!(!tx.start_probing());
        assert!(tx.take_events().join("\n").contains("没测到结果"));
        // 探了，有结论
        let mut tx = begin();
        tx.probe_on_candidate(Time(10_000), start * 2);
        tx.observe(
            Time(60_000),
            &Feedback::default(),
            Extension {
                train_bytes_per_s: 125_000,
                ..Extension::default()
            },
        );
        tx.on_tick(Time(10_000 + START_PROBE_MAX_US));
        assert!(!tx.start_probing());
        assert!(tx.take_events().join("\n").contains("起步探测 "));
        // 不开起步探测：不在探
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_start_probe(false);
        assert!(!tx.start_probing());
    }

    /// 没有在做起步探测时（没开、已经结束），探测的各个步骤都是空操作：不发探测组、不写日志、不动码率。
    /// 迟到的结果（比如结束之后才到的反馈）不能把已经结束的探测重新拉起来。
    #[test]
    fn start_probe_steps_do_nothing_when_no_start_probe_is_running() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let rate = tx.rate_bps();
        tx.take_events();
        tx.start_cluster(Time(0), 5_000_000);
        tx.start_probe_result(Time(1_000), 5_000_000);
        tx.start_probe_decide(Time(2_000));
        tx.finish_start_probe(Time(3_000));
        assert!(!tx.start_probing());
        assert!(tx.take_probes().is_empty());
        assert!(tx.take_events().is_empty());
        assert_eq!(tx.rate_bps(), rate);
        // 探测结束之后才到的结果同样不起作用
        let mut done = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        done.set_start_probe(true);
        done.finish_start_probe(Time(0));
        assert!(!done.start_probing());
        done.take_events();
        done.start_probe_result(Time(10_000), 9_000_000);
        assert!(!done.start_probing());
        assert!(done.take_events().is_empty());
    }

    #[test]
    fn matching_probe_id_closes_a_slow_round_without_reusing_an_older_result() {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        tx.set_reports(true);
        tx.set_start_probe(true);
        tx.probe_on_candidate(Time(1), tx.rate_bps() * 3);
        let first = tx.take_probes().pop().unwrap();
        let report = |id, bps| Effects {
            notes: Vec::new(),
            probes: vec![(id, bps)],
        };
        tx.apply_network(Time(50_000), report(first.id, first.target_bps));
        let second = tx.take_probes().pop().unwrap();
        let slow = first.target_bps / 2;
        tx.apply_network(Time(60_000), report(first.id, second.target_bps));
        assert_eq!(tx.start_probe.unwrap().round_bps, 0);
        assert!(tx.take_probes().is_empty());
        tx.start_probe_result(Time(70_000), slow);
        assert!(tx.start_probing(), "无组号仍需等迟报");
        let rate = tx.rate_bps();
        tx.apply_network(Time(80_000), report(second.id, slow));
        assert!(!tx.start_probing());
        assert!(tx.take_probes().is_empty());
        assert_eq!(tx.rate_bps(), rate, "估计器已结算，不能再抬码率");
    }

    /// 还没有往返时间时（会话刚开始，`rtt_us` 为 0）按 100 ms 估：这一组的结果回来的等待时间照样有明确的界。
    #[test]
    fn the_start_probe_wait_assumes_100ms_round_trip_before_one_is_measured() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        assert!(!tx.start_probe_settled(Time(10_000_000)), "没有起步探测");
        tx.set_start_probe(true);
        let wait = 100_000
            + START_PROBE_SPAN_US
            + START_PROBE_TICK_US
            + crate::framecc::PROBE_SETTLE_US
            + 20_000;
        assert!(!tx.start_probe_settled(Time(wait - 1)));
        assert!(tx.start_probe_settled(Time(wait)));
        // 量到往返时间之后按它算
        tx.rtt_us = 20_000;
        assert!(tx.start_probe_settled(Time(wait - 80_000)));
        assert!(!tx.start_probe_settled(Time(wait - 80_001)));
    }

    /// 决定带着发生的时间（不是会话取走的时间）；估计器的说明在调用估计器之后立刻取、用调用的时间；
    /// 文字日志用的 `take_events` 内容不变。
    #[test]
    fn decisions_and_estimator_notes_carry_the_time_they_happened() {
        let screen = Screen::new(64, 64, 1);
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_start_probe(true);
        tx.on_frame(Time(0), &screen, true, 10_000).unwrap();
        tx.on_feedback(
            Time(1_000),
            &Feedback {
                floor: 1,
                delivered: 1,
                ..Feedback::default()
            },
        );
        let start = tx.rate_bps();
        tx.on_tick(Time(0));
        tx.probe_on_candidate(Time(10_000), start * 2);
        tx.observe(
            Time(60_000),
            &Feedback::default(),
            Extension {
                train_bytes_per_s: 1_250_000,
                ..Extension::default()
            },
        );
        let end = 10_000 + START_PROBE_MAX_US;
        tx.on_tick(Time(end));
        // 取的时候已经是很久以后：时间还是当时的
        tx.on_tick(Time(end + 5_000_000));
        let timed = tx.take_timed_events();
        let find = |needle: &str| {
            timed
                .iter()
                .find(|(_, text)| text.contains(needle))
                .map(|(at, _)| at.micros())
        };
        assert_eq!(find("起步探测 "), Some(end), "{timed:?}");
        assert_eq!(
            find("容量 "),
            Some(end),
            "估计器的说明记在调用它的时刻：{timed:?}"
        );
        assert!(
            timed.windows(2).all(|w| w[0].0 <= w[1].0),
            "按发生的先后：{timed:?}"
        );
        // 同样的内容，文字日志的取法照旧
        let mut again = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        again.set_view(Some((640, 480)));
        assert_eq!(again.take_events().len(), 1);
        assert!(again.take_timed_events().is_empty(), "取走就清空");
        assert!(tx.take_measures().is_empty());
    }

    #[test]
    fn too_many_nacks_in_a_v2_feedback_are_rejected() {
        let fb = Feedback {
            floor: 1,
            delivered: 1,
            loss_permille: 0,
            queue_delay_us: 0,
            recv_bytes_per_s: 0,
        };
        let mut buf = encode_feedback_v2(&fb, &[], None);
        // 数据报头之后第一个字节是重传请求的个数：改成超过上限
        if let Some(count) = buf.get_mut(Feedback::LEN) {
            *count = u8::try_from(MAX_NACKS + 1).unwrap();
        }
        assert!(matches!(
            decode_feedback_v2(&buf),
            Err(Error::TooManyItems { .. })
        ));
    }

    #[test]
    fn demand_keeps_change_loss_and_view_together_until_the_job_takes_them() {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        assert!(!tx.frame_demand(false).wanted());
        tx.set_view(Some((640, 360)));
        tx.apply_settlement(
            Time::ZERO,
            Settlement {
                id: 7,
                result: Outcome::Abandoned,
            },
        );
        let demand = tx.frame_demand(true);
        assert!(demand.changed && demand.loss_notice && demand.refresh.view);
        assert!(!demand.refresh.restore && !demand.encoder);
        let blocked = tx.request_frame(Time(0), demand.wanted(), true, true);
        assert_eq!(blocked.decision(), Decision::Encoding);
        assert_eq!(tx.frame_demand(true), demand);
        let job = tx.start_frame(Time(1), 50_000);
        assert_eq!(job.lost, vec![7]);
        assert_eq!(job.view, Some((640, 360)));
        assert!(!tx.frame_demand(false).wanted());
        assert!(tx.frame_demand(true).wanted());
    }

    #[test]
    fn encoder_work_and_idle_restoration_are_independent_of_window_resize() {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        tx.refine = true;
        assert!(tx.frame_demand(false).encoder);
        tx.refine = false;
        tx.refresh.restore = true;
        let demand = tx.frame_demand(false);
        assert!(demand.wanted() && demand.refresh.restore);
        assert!(!demand.changed && !demand.encoder && !demand.refresh.view);
        tx.set_view(Some((640, 360)));
        let both = tx.frame_demand(false).refresh;
        assert!(both.view && both.restore);
        let _ = tx.start_frame(Time(1), 50_000);
        assert!(!tx.wants_frame());
    }

    #[test]
    fn a_new_view_size_asks_for_a_frame() {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        assert!(!tx.wants_frame());
        tx.set_view(Some((640, 360)));
        assert!(tx.wants_frame(), "窗口变了：画面不动也要按新尺寸编一帧");
        let job = tx.start_frame(Time(0), 10_000);
        assert_eq!(job.view, Some((640, 360)));
        assert!(!tx.wants_frame());
        tx.set_view(Some((640, 360)));
        assert!(!tx.wants_frame(), "没变不用编");
        tx.set_view(Some((0, 0)));
        assert!(tx.wants_frame(), "原始大小：不限");
        assert_eq!(tx.start_frame(Time(1), 10_000).view, None);
    }

    #[test]
    fn independent_images_charge_flight_and_restart_the_video_chain() {
        let coded = |codec, key| EncodedFrame {
            payload: FrameHeader {
                codec,
                key,
                width: 640,
                height: 360,
            }
            .frame(b"P4R1xxx"),
            key,
            qp: None,
        };
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let job = tx.start_frame(Time(0), 40_000);
        let packets = tx
            .finish_frame(Time(1), &job, Some(coded(Codec::Tile, true)), true)
            .unwrap();
        for (i, packet) in packets.iter().enumerate() {
            tx.on_packet_sent(Time(2), u32::try_from(i + 1).unwrap(), packet);
        }
        assert!(tx.key_pending());
        let admission = tx.admission(Time(3));
        assert!(!admission.key_pending);
        assert!(admission.recent_bytes > 0);
        let next = tx.start_frame(Time(4), 40_000);
        assert!(tx
            .finish_frame(Time(5), &next, Some(coded(Codec::H264, false)), true)
            .is_err());
        let restart = tx.start_frame(Time(6), 40_000);
        tx.finish_frame(Time(7), &restart, Some(coded(Codec::H264, true)), true)
            .unwrap();
        assert!(tx.admission(Time(8)).key_pending);
    }

    #[test]
    fn native_gpu_start_does_not_request_a_half_size_second_capture() {
        use crate::frame::{Nv12, TestGpuFrame};
        let size = (2240, 1400);
        let gpu = Frame::Gpu(Arc::new(TestGpuFrame::new(
            Nv12::new(size.0, size.1, vec![0; 2240 * 1400 * 3 / 2]).unwrap(),
        )));
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.screen_changed(Time::ZERO);
        tx.align_first_capture(&gpu, Some(size));
        assert_eq!(tx.encode_size(size), size);
        let job = tx.start_frame(Time::ZERO, 42_000);
        assert_eq!(job.scale_permille, crate::scale::FULL_PERMILLE);
        tx.finish_frame(
            Time(298_000),
            &job,
            Some(ownership_key_payload(24_000, size)),
            false,
        )
        .unwrap();
        tx.align_first_capture(&gpu, Some(size));
        assert_eq!(tx.encode_size(size), size);
        assert!(tx.scale.down(Time(3_000_000)));
        tx.align_first_capture(&gpu, Some(size));
        assert_eq!(tx.encode_size(size), (1120, 700));
    }

    #[test]
    fn startup_keeps_the_conservative_scale_without_native_gpu_pixels() {
        use crate::frame::{Nv12, TestGpuFrame};
        let gpu = Frame::Gpu(Arc::new(TestGpuFrame::new(
            Nv12::new(64, 32, vec![0; 3072]).unwrap(),
        )));
        let rgb = Frame::rgb(Screen::new(128, 64, 0));
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.align_first_capture(&gpu, None);
        tx.align_first_capture(&gpu, Some((128, 64)));
        tx.align_first_capture(&rgb, Some((128, 64)));
        assert_eq!(tx.encode_size((128, 64)), (64, 32));
    }

    /// 编码尺寸：开始半分辨率时放进控制端窗口；原尺寸时不看窗口。
    #[test]
    fn encode_size_follows_scale_and_view() {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_view(Some((800, 400)));
        assert_eq!(
            tx.encode_size((2880, 1800)),
            (640, 400),
            "半分辨率 1440×900 再放进窗口"
        );
        let mut full = MediaSender::detached(SenderConfig::default(), Codec::Tile);
        full.set_view(Some((800, 400)));
        assert_eq!(full.encode_size((2880, 1800)), (2880, 1800));
    }
    use crate::video::{EncodedFrame, TileDecoder, TileEncoder};

    /// 模拟视频编码的依赖关系：增量帧只记录和上一帧相比的“版本号”，
    /// 解码器发现版本接不上就报错。这样不需要真的 H.264 也能测接收端的等关键帧逻辑。
    #[derive(Debug, Default)]
    struct FakeEncoder {
        version: u32,
        force_key: bool,
        started: bool,
        lost: Vec<u32>,
    }

    impl VideoEncoder for FakeEncoder {
        fn codec(&self) -> Codec {
            Codec::H264
        }
        fn encode(
            &mut self,
            _id: u32,
            s: &Screen,
            changed: bool,
            budget: usize,
        ) -> Result<Option<EncodedFrame>, Error> {
            if !changed && !self.force_key && self.started {
                return Ok(None);
            }
            let key = self.force_key || !self.started;
            self.started = true;
            self.force_key = false;
            self.version += 1;
            let mut body = Writer::new();
            body.u32(self.version).u32(s.pixels()[0]);
            // 关键帧大一些，跨好几个分片
            let pad = if key { 3000 } else { 10 };
            body.bytes(&vec![0u8; pad.min(budget)]);
            let header = FrameHeader {
                codec: Codec::H264,
                key,
                width: s.width(),
                height: s.height(),
            };
            Ok(Some(EncodedFrame {
                payload: header.frame(&body.into_vec()),
                key,
                qp: None,
            }))
        }
        fn on_feedback(&mut self, _floor: u32, _mask: u32) {}
        fn on_lost(&mut self, frame_id: u32) {
            self.lost.push(frame_id);
            self.force_key = true;
        }
        fn wants_refine(&self) -> bool {
            self.force_key
        }
    }

    #[derive(Debug, Default)]
    struct FakeDecoder {
        version: Option<u32>,
        screen: Option<Screen>,
    }

    impl VideoDecoder for FakeDecoder {
        fn decode(&mut self, h: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
            let mut r = Reader::new(data);
            let (version, color) = (r.u32()?, r.u32()?);
            // 接收端保证只交来接得上的帧；这里只检查一下，并用一个特殊颜色模拟解码失败。
            assert!(
                h.key || self.version.map(|v| v + 1) == Some(version),
                "参考帧接不上"
            );
            if color == 0x00de_ad00 {
                return Err(Error::Inconsistent("模拟解码失败"));
            }
            self.version = Some(version);
            if color == 0x00ab_cdef {
                return Ok(None); // 模拟解码器暂时没有输出
            }
            self.screen = Some(Screen::new(h.width, h.height, color));
            Ok(self.screen.as_ref())
        }
        fn screen(&self) -> Option<&Screen> {
            self.screen.as_ref()
        }
    }

    fn confirm_packet_bound(tx: &mut MediaSender, bps: u64) {
        let now = Time(367_526);
        tx.confirm_successor(
            now,
            FrameObservation {
                frame: 1,
                sent_at: now,
                available_at: now,
                bps,
                kind: FrameEvidence::LowerBound,
            },
        );
    }

    /// 真实重放的输入：起步关键帧确认含一次重传，较低的完成速率不能压住后来的逐包证据。
    #[test]
    fn packet_capacity_evidence_releases_an_ack_limited_startup() {
        use crate::framecc::{FrameCc, Sample};

        let mut tx = MediaSender::detached(
            SenderConfig {
                start_bps: 1_000_000,
                min_bps: 100_000,
                max_bps: 30_000_000,
                profile: Profile::WIRELESS,
                ..cfg()
            },
            Codec::H264,
        );
        tx.scale.on_change(Time(0));
        tx.scale
            .on_keyframe(500, 5_148, (640, 360), Some(1_750_000));
        tx.scale.on_key_delivered(127_366, 51_000);
        assert_eq!(tx.start_frame(Time(127_366), 51_000).scale_permille, 500);
        // 仅有较高目标码率、没有新的收包证据时仍不能撤销护栏。
        assert_eq!(tx.scale.decide(Time(300_000), 4_795_338, false), 500);

        // 367526us：4/4包到达，FrameCc采纳AtLeast 1750000bps，容量1M→1.5M。
        let mut measured = FrameCc::new(Profile::WIRELESS, 1_000_000, 100_000, 30_000_000);
        measured.on_sample(Sample::AtLeast(218_750));
        tx.network = Network::new(Box::new(measured));
        assert_eq!(tx.rate_bps(), 1_050_000);
        confirm_packet_bound(&mut tx, 1_750_000);
        assert_eq!(
            tx.start_frame(Time(367_526), 51_000).scale_permille,
            1000,
            "实际逐包下界已证实原尺寸所需容量，不能仍被539297bps的旧ACK完成速率锁住"
        );
    }

    /// 比旧ACK速率稍高、但还不足以承担原尺寸的下界，不能凭启动目标强行升级。
    #[test]
    fn a_sub_full_size_packet_bound_does_not_release_the_ack_guard() {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        tx.scale.on_change(Time(0));
        tx.scale
            .on_keyframe(500, 5_148, (640, 360), Some(1_750_000));
        tx.scale.on_key_delivered(127_366, 51_000);
        confirm_packet_bound(&mut tx, 550_000);
        assert_eq!(tx.scale.decide(Time(367_526), 1_050_000, false), 500);
    }

    /// 保留既有窄带真实测量参数：300kbps的包流证据没有证明能承担原尺寸。
    #[test]
    fn narrow_packet_evidence_preserves_the_existing_resolution_guard() {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        tx.scale.on_change(Time(0));
        tx.scale
            .on_keyframe(500, 5_153, (640, 360), Some(1_225_000));
        tx.scale.on_key_delivered(187_790, 51_000);
        confirm_packet_bound(&mut tx, 300_000);
        assert_eq!(tx.scale.decide(Time(367_526), 700_000, false), 500);
        assert!(!tx.scale.on_idle(Time(700_000), 700_000, false));
    }

    /// 等于或弱于ACK速率的证据没有否定旧判断，不能触发升级。
    #[test]
    fn equal_or_weaker_packet_bounds_do_not_release_the_ack_guard() {
        for bound in [0, 539_296, 539_297] {
            let mut tx = MediaSender::detached(cfg(), Codec::H264);
            tx.scale.on_change(Time(0));
            tx.scale
                .on_keyframe(500, 5_148, (640, 360), Some(1_750_000));
            tx.scale.on_key_delivered(127_366, 51_000);
            confirm_packet_bound(&mut tx, bound);
            assert_eq!(tx.scale.decide(Time(367_526), 1_050_000, false), 500);
        }
    }

    /// 原有每像素要求的边界不移动：刚好证明够用可以升级，少1bps仍不够。
    #[test]
    fn packet_bounds_keep_the_existing_full_size_capacity_boundary() {
        for (bound, expected) in [(599_039, 500), (599_040, 1000)] {
            let mut tx = MediaSender::detached(cfg(), Codec::H264);
            tx.scale.on_change(Time(0));
            tx.scale
                .on_keyframe(500, 5_148, (640, 360), Some(1_750_000));
            tx.scale.on_key_delivered(127_366, 51_000);
            confirm_packet_bound(&mut tx, bound);
            assert_eq!(tx.scale.decide(Time(367_526), 1_050_000, false), expected);
        }
    }

    fn ownership_captured_feedback_body(hex: &str) -> Vec<u8> {
        assert_eq!(hex.len() % 2, 0);
        hex.as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    // 直接捕获的当前合成world协议前缀；只重放core传输元数据，不声称视频解码测试。
    #[test]
    fn ownership_a_real_narrow_report_keeps_the_existing_half_resolution_guard() {
        let mut sender = MediaSender::detached(
            SenderConfig {
                profile: Profile::STABLE,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        sender.set_reports(true);
        sender.set_probe_ids(true);
        sender.set_fec(Fec::Rs);
        sender.set_start_probe(true);
        sender.screen_changed(Time::ZERO);
        let first = sender.start_frame(Time::ZERO, 181_000);
        assert_eq!(
            (first.frame_id, first.scale_permille, first.budget),
            (1, 500, 2_624)
        );
        let out = sender
            .finish_frame(
                Time(112_650),
                &first,
                Some(EncodedFrame {
                    qp: Some(49),
                    ..ownership_key_payload(5_407, (720, 450))
                }),
                false,
            )
            .unwrap();
        assert_eq!(out.len(), 5);
        for (at, seq, bytes, index, parity) in [
            (112_650u64, 0u32, 1194usize, 0u16, false),
            (112_650u64, 1u32, 1194usize, 1u16, false),
            (112_650u64, 2u32, 1194usize, 2u16, false),
            (112_650u64, 3u32, 1194usize, 3u16, false),
            (112_650u64, 4u32, 791usize, 4u16, false),
        ] {
            let packet = out
                .iter()
                .find(|p| p.fragment == Some((1, index)) && (p.flags & FLAG_PARITY != 0) == parity)
                .unwrap();
            assert_eq!(packet.body.len() + HEADER_LEN, bytes);
            sender.on_packet_sent(Time(at), seq, packet);
        }
        let mut observed = Vec::new();
        for (at, body, expected_rtx) in [
            (312_986u64, "0000000000000000000000000000000014d8010000000180010100000000000000000003514c00010100", &[][..]),
            (331_361u64, "0000000000000000000031d700000000e54c040000000180020000000100020000000100030000000100040100000001000000000003832300010100", &[(5u32, 1194usize, 2u16), (6u32, 1194usize, 3u16), (7u32, 791usize, 4u16)][..]),
            (351_814u64, "00000000000000000000713200000001ca98020000000180040000000100040100000002000000000003c27e0002030066", &[][..]),
            (371_083u64, "00000001000000010000c6b4000000009696000100000004000000000004180000010100", &[][..]),
        ] {
            let bytes = ownership_captured_feedback_body(body);
            let resend = sender.on_feedback_datagram(Time(at), &bytes).unwrap();
            assert_eq!(resend.len(), expected_rtx.len());
            for (packet, (seq, bytes, index)) in resend.iter().zip(expected_rtx) {
                assert_eq!(packet.kind, PacketKind::Retransmit);
                assert_eq!(packet.fragment, Some((1, *index)));
                assert_eq!(packet.body.len() + HEADER_LEN, *bytes);
                sender.on_packet_sent(Time(at), *seq, packet);
            }
            observed.extend(sender.take_measures());
            assert!(sender.take_probes().is_empty(), "首Key未确认或有损取消，不能偷发probe");
        }
        assert_eq!(observed.len(), 1);
        let measured = observed[0];
        assert_eq!(measured.verdict, crate::record::MeasureVerdict::Capacity);
        assert_eq!(measured.sample_bps, 685_960);
        assert_eq!(measured.sent, 5);
        assert_eq!((measured.arrived, measured.lost), (5, 0));
        assert_eq!(sender.rate_bps(), 480_172);
        assert!(!sender.key_pending());
        let next = sender.start_frame(Time(399_996), 181_000);
        assert_eq!(next.frame_id, 2);
        assert_eq!(
            next.scale_permille, 500,
            "真实原始包证据与Key完成身份必须保持一致，不能用ACK完成率另立容量主人"
        );
    }

    // 以下为明确构造的协议边界，不冒称实测世界；FrameCc状态仅由on_sent/on_report形成。
    fn ownership_reported_frame(
        cc: &mut crate::framecc::FrameCc,
        frame: u32,
        count: u32,
        (sent_at, sent_gap): (u64, u64),
        (recv_at, recv_gap): (u64, u64),
        report_at: u64,
    ) -> crate::estimator::FrameMeasure {
        let mut results = Vec::new();
        for index in 0..count {
            let packet = SentPacket {
                seq: frame * 100 + index,
                send_time: Time(sent_at + u64::from(index) * sent_gap),
                size: 1_200,
                kind: PacketKind::Media,
                frame: Some(frame),
            };
            cc.on_sent(packet.send_time, &packet);
            cc.on_frame_packet_count(frame, std::num::NonZeroU32::new(count).unwrap());
            results.push(crate::cc::report::PacketResult {
                sent: packet,
                recv_time: Some(Time(recv_at + u64::from(index) * recv_gap)),
            });
        }
        cc.on_report(Time(report_at), &results, 51_000);
        let measures = cc.take_measures();
        assert_eq!(measures.len(), 1);
        measures[0]
    }

    fn ownership_key_payload(bytes: usize, size: (u16, u16)) -> EncodedFrame {
        // Core把编码产物当不透明字节；本unit保留完整合法帧头与长度，不声称编解码验证。
        assert!(bytes >= crate::video::FRAME_HEADER_LEN);
        EncodedFrame {
            payload: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: size.0,
                height: size.1,
            }
            .frame(&vec![0; bytes - crate::video::FRAME_HEADER_LEN]),
            key: true,
            qp: Some(47),
        }
    }

    fn ownership_sender_with_completed_key(
        cc: crate::framecc::FrameCc,
        size: (u16, u16),
        preceding_frame: u32,
        started: u64,
        ack_at: u64,
    ) -> MediaSender {
        let mut sender = MediaSender::detached(
            SenderConfig {
                start_bps: 1_000_000,
                profile: Profile::WIRELESS,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        // 注入的是由实际协议事件得到的组件状态，不伪造Measured标签或调用on_sample。
        sender.network = Network::new(Box::new(cc));
        // 编号接续已关闭的协议前缀，不把新Key伪装成旧frame编号重用。
        sender.last_frame = preceding_frame;
        sender.set_reports(true);
        sender.set_fec(Fec::Rs);
        sender.screen_changed(Time(started));
        let job = sender.start_frame(Time(started), 51_000);
        assert_eq!(job.scale_permille, 500);
        let out = sender
            .finish_frame(
                Time(started),
                &job,
                Some(ownership_key_payload(5_148, size)),
                false,
            )
            .unwrap();
        for (index, packet) in out.iter().enumerate() {
            sender.on_packet_sent(Time(started), u32::try_from(index).unwrap(), packet);
        }
        // 合法control-only ACK：本份无新到达报告，不能刷新逐包测量依据。
        // 它可出现在早先数据报告丢失后的重复frame状态反馈中。
        let feedback = Feedback {
            floor: job.frame_id,
            delivered: 1,
            ..Feedback::default()
        };
        sender
            .on_feedback_datagram(Time(ack_at), &encode_feedback_v2(&feedback, &[], None))
            .unwrap();
        assert!(!sender.key_pending());
        sender
    }

    #[test]
    fn ownership_a_weak_lower_bound_does_not_certify_a_higher_startup_prior() {
        let mut cc =
            crate::framecc::FrameCc::new(Profile::WIRELESS, 30_000_000, 100_000, 30_000_000);
        // 接收被压缩到1ms，但实际发送跨40ms：下界仅960kbps，不是30Mbps。
        let observed =
            ownership_reported_frame(&mut cc, 1, 5, (0, 10_000), (100_000, 250), 200_000);
        assert_eq!(observed.verdict, crate::record::MeasureVerdict::AtLeast);
        assert_eq!(observed.sample_bps, 960_000);
        assert_eq!(observed.capacity_after_bps, 30_000_000);
        assert_eq!(cc.rate_bps(), 21_000_000);
        // 1080p既有need=1347840bps；弱证据不足，快速Key ACK不能洗成高容量证据。
        let mut sender = ownership_sender_with_completed_key(cc, (960, 540), 1, 250_000, 310_000);
        assert_eq!(
            sender.start_frame(Time(333_330), 51_000).scale_permille,
            500,
            "960kbps原始下界不能被21Mbps启动后验或ACK完成率放大成已证实预算"
        );
    }

    #[test]
    fn ownership_a_raw_narrow_observation_limits_a_still_high_smoothed_posterior() {
        let mut cc =
            crate::framecc::FrameCc::new(Profile::WIRELESS, 20_000_000, 100_000, 30_000_000);
        let warm = ownership_reported_frame(&mut cc, 1, 20, (0, 480), (20_000, 400), 40_000);
        assert_eq!(warm.verdict, crate::record::MeasureVerdict::AtLeast);
        assert_eq!(warm.sample_bps, 20_000_000);
        let narrow =
            ownership_reported_frame(&mut cc, 2, 5, (100_000, 20), (120_000, 40_000), 300_000);
        assert_eq!(narrow.verdict, crate::record::MeasureVerdict::Capacity);
        assert_eq!(narrow.sample_bps, 240_000);
        assert!(narrow.capacity_after_bps > narrow.sample_bps);
        assert!(cc.rate_bps() > 599_040, "必须分得出后验和原始窄带证据");
        // 新Key耗时250ms，raw服务速率164736bps低于此前240kbps，不能解释成网络已恢复。
        let mut sender = ownership_sender_with_completed_key(cc, (640, 360), 2, 350_000, 600_000);
        assert_eq!(
            sender.start_frame(Time(633_327), 51_000).scale_permille,
            500,
            "Observed标签不等于硬下界，平滑后的高预算不能淹没raw窄带观测"
        );
    }

    #[test]
    fn ownership_packet_evidence_uses_the_existing_freshness_boundary() {
        let mut cc =
            crate::framecc::FrameCc::new(Profile::WIRELESS, 20_000_000, 100_000, 30_000_000);
        let observed = ownership_reported_frame(&mut cc, 1, 20, (0, 480), (20_000, 400), 40_000);
        assert_eq!(observed.sample_bps, 20_000_000);
        // 本地Span.last_send定义测量年龄；on_report available_at只决定何时可使用。
        let valid_until =
            observed.last_send.unwrap().micros() + ContentPolicy::OFFICE.rate_stale_after_us;
        // 新Key耗时120ms：raw服务速率343200bps，旧扣RTT商596869bps，均不足599040。
        for (at, expected) in [(valid_until, 1000), (valid_until + 1, 500)] {
            let mut sender =
                ownership_sender_with_completed_key(cc.clone(), (640, 360), 1, at - 120_000, at);
            assert_eq!(
                sender.start_frame(Time(at), 51_000).scale_permille,
                expected,
                "到期后刚收到Key ACK也不能给旧逐包证据重新标fresh"
            );
        }
    }

    #[test]
    fn ownership_keeps_the_existing_legacy_and_single_packet_bootstrap_behavior() {
        for reports in [false, true] {
            let mut sender = MediaSender::detached(
                SenderConfig {
                    profile: Profile::WIRELESS,
                    ..SenderConfig::default()
                },
                Codec::H264,
            );
            sender.set_reports(reports);
            sender.set_fec(Fec::Rs);
            sender.screen_changed(Time::ZERO);
            let job = sender.start_frame(Time::ZERO, 51_000);
            let out = sender
                .finish_frame(
                    Time::ZERO,
                    &job,
                    Some(ownership_key_payload(800, (640, 360))),
                    false,
                )
                .unwrap();
            assert_eq!(out.iter().filter(|p| p.flags & FLAG_PARITY == 0).count(), 1);
            for (index, packet) in out.iter().enumerate() {
                sender.on_packet_sent(Time::ZERO, u32::try_from(index).unwrap(), packet);
            }
            let ack = Feedback {
                floor: job.frame_id,
                delivered: 1,
                ..Feedback::default()
            };
            let bytes = if reports {
                let report = ArrivalReport {
                    base_seq: 0,
                    arrivals: out
                        .iter()
                        .enumerate()
                        .map(|(index, _)| Some(Time(20_000 + u64::try_from(index).unwrap() * 250)))
                        .collect(),
                };
                encode_feedback_v2(&ack, &[], Some(&report))
            } else {
                encode_feedback(&ack, &Extension::default(), &[])
            };
            sender.on_feedback_datagram(Time(60_000), &bytes).unwrap();
            assert!(!sender.key_pending());
            assert_eq!(sender.rate_bps(), 700_000);
            assert_eq!(
                sender.start_frame(Time(66_666), 51_000).scale_permille,
                1000,
                "兼容的单包交付成本分支保持原行为；不能假称已有逐包容量测量"
            );
        }
    }

    #[test]
    fn ownership_a_buffered_short_burst_does_not_turn_planned_pace_into_capacity_proof() {
        let mut sender = MediaSender::detached(
            SenderConfig {
                profile: Profile::STABLE,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        sender.set_reports(true);
        sender.set_fec(Fec::Rs);
        let mut receiver = MediaReceiver::detached(Time::ZERO, 250_000);
        receiver.set_reports(true);
        receiver.set_fec(Fec::Rs);
        sender.screen_changed(Time::ZERO);
        // 明确构造的协议fixture：基线传播RTT=正向40ms+反向11ms。
        // 这只是给既有接口的RTT输入，不把它泛化为任意生产RTT可扣除的传播下界。
        let first = sender.start_frame(Time::ZERO, 51_000);
        assert_eq!(first.scale_permille, 500);
        let out = sender
            .finish_frame(
                Time::ZERO,
                &first,
                Some(ownership_key_payload(5_148, (640, 360))),
                false,
            )
            .unwrap();
        assert_eq!(out.len(), 5);
        for (index, packet) in out.iter().enumerate() {
            assert_eq!(
                packet.body.len() + HEADER_LEN,
                if index < 4 { 1194 } else { 532 }
            );
            assert_eq!(packet.flags & FLAG_PARITY, 0);
            sender.on_packet_sent(Time::ZERO, u32::try_from(index).unwrap(), packet);
        }
        let mut jobs = Vec::new();
        let mut serialized_us = 0u64;
        for (index, packet) in out.iter().enumerate() {
            let seq = u32::try_from(index).unwrap();
            let bytes = packet.body.len() + HEADER_LEN;
            // 测试侧证明一种物理可行性：500kbps FIFO完成这批包需要84.928ms，
            // 加40ms正向传播，最后一个包124.928ms已经进socket。
            // 物理真值只在这里作因果assert，不作为controller/估计器的输入。
            serialized_us += u64::try_from(bytes).unwrap() * 8_000_000 / 500_000;
            let physical_arrival = Time(40_000 + serialized_us);
            // 接收线程调度延后到200ms，逐包读取积压数据；生产入口记录的是应用now。
            let read_at = Time(200_000 + u64::from(seq) * 250);
            assert!(physical_arrival < read_at);
            jobs.extend(
                receiver
                    .on_datagram_deferred(read_at, Time::ZERO, seq, packet.flags, &packet.body)
                    .unwrap(),
            );
        }
        assert_eq!(serialized_us, 84_928);
        assert_eq!(jobs.len(), 1);
        let job = jobs.first().unwrap();
        assert_eq!(
            (job.frame_id, job.header.key, job.data.len()),
            (first.frame_id, true, 5_142)
        );
        // 走生产解码线程入口的真实assemble/ACK路径，压缩内容在core仍是不透明字节。
        // 没有调用H.264 decoder，不冒称画质/真实decode通过。
        assert_eq!(receiver.stats().decoded, 0);
        let body = receiver.feedback_datagram(Time(201_000));
        let (ack, nacks, report) = decode_feedback_v2(&body).unwrap();
        assert_eq!(
            (ack.floor, ack.delivered, ack.loss_permille),
            (first.frame_id, 1, 0)
        );
        assert!(nacks.is_empty());
        let report = report.unwrap();
        assert_eq!(report.base_seq, 0);
        assert_eq!(
            report.arrivals,
            (0..5u64)
                .map(|index| Some(Time(200_000 + index * 250)))
                .collect::<Vec<_>>()
        );
        assert!(sender
            .on_feedback_datagram(Time(212_000), &body)
            .unwrap()
            .is_empty());
        let measured = sender.take_measures();
        assert_eq!(measured.len(), 1);
        assert_eq!(measured[0].verdict, crate::record::MeasureVerdict::AtLeast);
        assert_eq!(measured[0].sample_bps, 1_750_000);
        assert_eq!(measured[0].first_send, Some(Time::ZERO));
        assert_eq!(measured[0].last_send, Some(Time::ZERO));
        assert_eq!(
            measured[0]
                .last_recv
                .unwrap()
                .since(measured[0].first_recv.unwrap()),
            1_000
        );
        assert_eq!(sender.rate_bps(), 1_050_000);
        assert!(!sender.key_pending());
        assert_eq!(
            sender.start_frame(Time(233_331), 51_000).scale_permille,
            500,
            "计划1.75Mbps不能洗成实测容量：500kbps物理链路+应用批读取同样产生这份报告，仍须保护720p既有容量准入"
        );
    }

    fn closed_service_hex(hex: &str) -> Vec<u8> {
        hex.as_bytes()
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn closed_service_payload(bytes: usize, key: bool, qp: u8) -> EncodedFrame {
        EncodedFrame {
            payload: FrameHeader {
                codec: Codec::H264,
                key,
                width: 640,
                height: 360,
            }
            .frame(&vec![0; bytes - crate::video::FRAME_HEADER_LEN]),
            key,
            qp: Some(qp),
        }
    }

    fn closed_service_send(
        sender: &mut MediaSender,
        produced: &[(u32, Vec<Outgoing>)],
        frame: u32,
        index: u16,
        parity: bool,
        (at, seq, bytes): (Time, u32, usize),
    ) {
        let out = &produced.iter().find(|(id, _)| *id == frame).unwrap().1;
        let packet = out
            .iter()
            .find(|p| p.fragment == Some((frame, index)) && (p.flags & FLAG_PARITY != 0) == parity)
            .unwrap();
        assert_eq!(packet.body.len() + HEADER_LEN, bytes);
        sender.on_packet_sent(at, seq, packet);
    }

    // 已认证worst前缀，直到325410us；编码字节在core是不透明占位，长度/真实切片QP/帧头照捕获。
    // 未调用decoder，不声称新画质/用户模糊期通过；不再断言133ms必须全尺寸。
    fn closed_service_worst_through_partial_report() -> MediaSender {
        let mut sender = MediaSender::detached(
            SenderConfig {
                profile: Profile::WIRELESS,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        sender.set_reports(true);
        sender.set_probe_ids(true);
        sender.set_fec(Fec::Rs);
        sender.set_start_probe(true);
        sender.screen_changed(Time::ZERO);
        let mut produced = Vec::new();
        let job = sender.start_frame(Time(0), 51_000);
        assert_eq!(
            (job.frame_id, job.scale_permille, job.budget),
            (1, 500, 2_332),
            "捕获task的scale/budget不能漂移后仍喂旧640源"
        );
        let out = sender
            .finish_frame(
                Time(0),
                &job,
                Some(closed_service_payload(5148, true, 47)),
                true,
            )
            .unwrap();
        assert_eq!(out.len(), 6);
        produced.push((1, out));
        closed_service_send(&mut sender, &produced, 1, 0, false, (Time(0), 0, 1194));
        closed_service_send(&mut sender, &produced, 1, 1, false, (Time(0), 1, 1194));
        closed_service_send(&mut sender, &produced, 1, 2, false, (Time(0), 2, 1194));
        closed_service_send(&mut sender, &produced, 1, 3, false, (Time(0), 3, 1194));
        closed_service_send(&mut sender, &produced, 1, 4, false, (Time(0), 4, 532));
        closed_service_send(&mut sender, &produced, 1, 0, true, (Time(1_870), 5, 1200));
        let body = closed_service_hex("0000000000000000000000000000000189f2020000000180040000000100020100000000000000000000720900051b00051801");
        let resend = sender.on_feedback_datagram(Time(67_708), &body).unwrap();
        assert_eq!(resend.len(), 1);
        assert_eq!(resend[0].fragment, Some((1, 2)));
        assert_eq!(resend[0].body.len() + HEADER_LEN, 1194);
        sender.on_packet_sent(Time(67_708), 6, &resend[0]);
        assert!(sender.take_probes().is_empty());
        let body =
            closed_service_hex("0000000000000000000000000000000000000200000001800400000001000200");
        let resend = sender.on_feedback_datagram(Time(86_816), &body).unwrap();
        assert!(resend.is_empty(), "认证捕获在本份反馈没有RTX输出");
        assert!(sender.take_probes().is_empty());
        let body =
            closed_service_hex("0000000000000000000000000000000000000200000001800400000001000200");
        let resend = sender.on_feedback_datagram(Time(105_877), &body).unwrap();
        assert!(resend.is_empty(), "认证捕获在本份反馈没有RTX输出");
        assert!(sender.take_probes().is_empty());
        let body = closed_service_hex(
            "00000001000000010000013801f40000e54c000100000005000000000001786600020200",
        );
        let resend = sender.on_feedback_datagram(Time(127_366), &body).unwrap();
        assert!(resend.is_empty(), "认证捕获在本份反馈没有RTX输出");
        assert!(sender.take_probes().is_empty());
        let job = sender.start_frame(Time(133_332), 51_000);
        assert_eq!(
            (job.frame_id, job.scale_permille, job.budget),
            (2, 500, 3_682),
            "捕获task的scale/budget不能漂移后仍喂旧640源"
        );
        let out = sender
            .finish_frame(Time(133_332), &job, None, true)
            .unwrap();
        assert!(out.is_empty());
        let job = sender.start_frame(Time(166_665), 51_000);
        assert_eq!(
            (job.frame_id, job.scale_permille, job.budget),
            (2, 500, 3_682),
            "捕获task的scale/budget不能漂移后仍喂旧640源"
        );
        let out = sender
            .finish_frame(Time(166_665), &job, None, true)
            .unwrap();
        assert!(out.is_empty());
        let job = sender.start_frame(Time(199_998), 51_000);
        assert_eq!(
            (job.frame_id, job.scale_permille, job.budget),
            (2, 500, 3_682),
            "捕获task的scale/budget不能漂移后仍喂旧640源"
        );
        let out = sender
            .finish_frame(Time(199_998), &job, None, true)
            .unwrap();
        assert!(out.is_empty());
        let job = sender.start_frame(Time(233_331), 51_000);
        assert_eq!(
            (job.frame_id, job.scale_permille, job.budget),
            (2, 500, 3_682),
            "捕获task的scale/budget不能漂移后仍喂旧640源"
        );
        let out = sender
            .finish_frame(
                Time(233_331),
                &job,
                Some(closed_service_payload(4691, false, 42)),
                true,
            )
            .unwrap();
        assert_eq!(out.len(), 7);
        produced.push((2, out));
        closed_service_send(
            &mut sender,
            &produced,
            2,
            0,
            false,
            (Time(233_331), 7, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            2,
            1,
            false,
            (Time(233_331), 8, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            2,
            2,
            false,
            (Time(233_331), 9, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            2,
            3,
            false,
            (Time(233_331), 10, 1194),
        );
        closed_service_send(&mut sender, &produced, 2, 4, false, (Time(233_331), 11, 75));
        closed_service_send(
            &mut sender,
            &produced,
            2,
            0,
            true,
            (Time(233_331), 12, 1200),
        );
        closed_service_send(
            &mut sender,
            &produced,
            2,
            1,
            true,
            (Time(237_204), 13, 1200),
        );
        let job = sender.start_frame(Time(266_664), 51_000);
        assert_eq!(
            (job.frame_id, job.scale_permille, job.budget),
            (3, 500, 3_499),
            "捕获task的scale/budget不能漂移后仍喂旧640源"
        );
        let out = sender
            .finish_frame(
                Time(266_664),
                &job,
                Some(closed_service_payload(6652, false, 39)),
                true,
            )
            .unwrap();
        assert_eq!(out.len(), 8);
        produced.push((3, out));
        closed_service_send(
            &mut sender,
            &produced,
            3,
            0,
            false,
            (Time(266_664), 14, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            3,
            1,
            false,
            (Time(266_664), 15, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            3,
            2,
            false,
            (Time(266_664), 16, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            3,
            3,
            false,
            (Time(266_664), 17, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            3,
            4,
            false,
            (Time(266_664), 18, 1194),
        );
        closed_service_send(
            &mut sender,
            &produced,
            3,
            5,
            false,
            (Time(270_966), 19, 874),
        );
        closed_service_send(
            &mut sender,
            &produced,
            3,
            0,
            true,
            (Time(274_396), 20, 1200),
        );
        closed_service_send(
            &mut sender,
            &produced,
            3,
            1,
            true,
            (Time(279_137), 21, 1200),
        );
        let body = closed_service_hex(
            "000000020000000300000000011d00007fa5000100000007000000000003feed00076e0004021002",
        );
        let resend = sender.on_feedback_datagram(Time(307_534), &body).unwrap();
        assert!(resend.is_empty(), "认证捕获在本份反馈没有RTX输出");
        assert!(sender.take_probes().is_empty());
        let body = closed_service_hex("00000002000000030000044e000000047a7c01000000038005010000000e000000000004821900051f000c0a0714");
        let resend = sender.on_feedback_datagram(Time(325_410), &body).unwrap();
        assert!(resend.is_empty(), "认证捕获在本份反馈没有RTX输出");
        assert!(sender.take_probes().is_empty());
        assert!(!sender.key_pending());
        assert!(
            !sender.start_probing(),
            "原loss已经取消startup，partial观测不能重启它"
        );
        let measures = sender.take_measures();
        assert_eq!(
            measures.len(),
            2,
            "只有frame1/2完整结算，frame3只resolve5/6不能伪造第三样本"
        );
        assert!(measures.iter().all(|m| m.id != 3));
        assert_eq!(sender.rate_bps(), 1_575_000);
        sender
    }

    fn closed_service_expected_worst_partial() -> crate::estimator::ClosedService {
        crate::estimator::ClosedService {
            source: crate::estimator::ServiceSource::Frame(3),
            arrived_bytes: 5_970,
            first_send: Time(266_664),
            last_arrived_send: Time(266_664),
            available_at: Time(325_410),
            last_recv: Time(299_500),
        }
    }

    #[test]
    fn closed_service_real_worst_is_observable_before_the_sixth_original_is_resolved() {
        let sender = closed_service_worst_through_partial_report();
        let evidence = sender
            .network
            .closed_service(Time(325_410), ContentPolicy::OFFICE.rate_stale_after_us);
        assert_eq!(
            evidence,
            Some(closed_service_expected_worst_partial()),
            "缺少partial服务观测：5个已确认原包不必等待第6包或整帧ACK"
        );
        let service = evidence.unwrap();
        let closed_bps =
            service.arrived_bytes * 8_000_000 / service.available_at.since(service.first_send);
        assert_eq!(closed_bps, 812_991);
        assert!(closed_bps > 599_040, "沿用720p原need，不添加133ms升全门槛");
    }

    #[test]
    fn closed_service_repeated_reports_controls_and_queries_do_not_refresh_or_resample() {
        let mut sender = closed_service_worst_through_partial_report();
        let age = ContentPolicy::OFFICE.rate_stale_after_us;
        let expected = Some(closed_service_expected_worst_partial());
        assert_eq!(sender.network.closed_service(Time(325_410), age), expected);
        let rate = sender.rate_bps();
        // 完全相同wire报告再次进入真实history.resolve，不能把相同原包再算一遍。
        let repeated = closed_service_hex("00000002000000030000044e000000047a7c01000000038005010000000e000000000004821900051f000c0a0714");
        let _ = sender
            .on_feedback_datagram(Time(340_000), &repeated)
            .unwrap();
        let control = Feedback {
            floor: 2,
            delivered: 3,
            ..Feedback::default()
        };
        let _ = sender
            .on_feedback_datagram(Time(350_000), &encode_feedback_v2(&control, &[], None))
            .unwrap();
        for at in [350_000, 400_000, 500_000] {
            assert_eq!(sender.network.closed_service(Time(at), age), expected);
        }
        assert_eq!(sender.rate_bps(), rate);
        assert!(
            sender.take_measures().is_empty(),
            "重复报告/查询不能伪造第三次on_sample"
        );
        assert!(sender.take_probes().is_empty());
    }

    #[test]
    fn closed_service_unconfirmed_new_sends_do_not_extend_the_original_service_age() {
        let mut cc =
            crate::framecc::FrameCc::new(Profile::WIRELESS, 1_000_000, 100_000, 30_000_000);
        let mut arrived = Vec::new();
        for seq in 0..3u32 {
            let packet = SentPacket {
                seq,
                send_time: Time::ZERO,
                size: 1_200,
                kind: PacketKind::Media,
                frame: Some(1),
            };
            cc.on_sent(Time::ZERO, &packet);
            cc.on_frame_packet_count(1, std::num::NonZeroU32::new(4).unwrap());
            arrived.push(crate::cc::report::PacketResult {
                sent: packet,
                recv_time: Some(Time(40_000 + u64::from(seq) * 250)),
            });
        }
        cc.on_report(Time(100_000), &arrived, 51_000);
        assert!(cc.take_measures().is_empty());
        assert_eq!(cc.rate_bps(), 700_000, "partial服务不是独立完整容量样本");
        let expected = Some(crate::estimator::ClosedService {
            source: crate::estimator::ServiceSource::Frame(1),
            arrived_bytes: 3_600,
            first_send: Time::ZERO,
            last_arrived_send: Time::ZERO,
            available_at: Time(100_000),
            last_recv: Time(40_500),
        });
        let age = ContentPolicy::OFFICE.rate_stale_after_us;
        assert_eq!(cc.closed_service(Time(100_000), age), expected);
        let late = SentPacket {
            seq: 3,
            send_time: Time(1_900_000),
            size: 1_200,
            kind: PacketKind::Media,
            frame: Some(1),
        };
        cc.on_sent(late.send_time, &late);
        cc.on_frame_packet_count(1, std::num::NonZeroU32::new(4).unwrap());
        assert_eq!(
            cc.closed_service(Time(1_900_000), age),
            expected,
            "全部已发last_send变成1.9s，已达原包的服务源仍为合法Time0"
        );
        cc.on_report(Time(1_950_000), &[], 51_000);
        // 后来只确认第4包丢失，可以完成一次原样本，但不能新增已达服务或刷新其available。
        cc.on_report(
            Time(1_960_000),
            &[crate::cc::report::PacketResult {
                sent: late,
                recv_time: None,
            }],
            51_000,
        );
        assert_eq!(cc.take_measures().len(), 1);
        assert_eq!(
            cc.closed_service(Time(age), age),
            expected,
            "原2s边界仍有效"
        );
        assert_eq!(
            cc.closed_service(Time(age + 1), age),
            None,
            "未确认新发送、空报告与loss-only结算均不能洗掉原服务的过期身份"
        );
    }

    // 合成因果协议fixture；只测传输，核心payload不透明，不声称H.264解码/画质通过。
    fn probe_once_payload(bytes: usize, key: bool, scale: u16) -> EncodedFrame {
        EncodedFrame {
            payload: FrameHeader {
                codec: Codec::H264,
                key,
                width: u16::try_from(1280 * u32::from(scale) / 1000).unwrap(),
                height: u16::try_from(720 * u32::from(scale) / 1000).unwrap(),
            }
            .frame(&vec![0; bytes - crate::video::FRAME_HEADER_LEN]),
            key,
            qp: Some(47),
        }
    }

    fn probe_once_begin(reports: bool) -> (MediaSender, MediaReceiver, ProbeCluster, u32) {
        let mut sender = MediaSender::detached(
            SenderConfig {
                profile: Profile::STABLE,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        let mut receiver = MediaReceiver::detached(Time::ZERO, 250_000);
        sender.set_reports(reports);
        receiver.set_reports(reports);
        sender.set_fec(Fec::Rs);
        receiver.set_fec(Fec::Rs);
        sender.set_start_probe(true);
        sender.screen_changed(Time::ZERO);
        let job = sender.start_frame(Time::ZERO, 51_000);
        let bytes = if reports { 5_148 } else { 800 };
        let out = sender
            .finish_frame(
                Time::ZERO,
                &job,
                Some(probe_once_payload(bytes, true, job.scale_permille)),
                false,
            )
            .unwrap();
        assert_eq!(out.len(), if reports { 5 } else { 1 });
        assert!(sender.take_probes().is_empty());
        let mut jobs = Vec::new();
        for (i, packet) in out.iter().enumerate() {
            let seq = u32::try_from(i).unwrap();
            sender.on_packet_sent(Time::ZERO, seq, packet);
            jobs.extend(
                receiver
                    .on_datagram_deferred(
                        Time(20_000 + u64::from(seq) * 250),
                        Time::ZERO,
                        seq,
                        packet.flags,
                        &packet.body,
                    )
                    .unwrap(),
            );
        }
        assert_eq!(jobs.len(), 1);
        let body = receiver.feedback_datagram(Time(30_000));
        assert!(sender
            .on_feedback_datagram(Time(60_000), &body)
            .unwrap()
            .is_empty());
        assert!(!sender.key_pending());
        if reports {
            let measured = sender.take_measures();
            assert_eq!(measured.len(), 1);
            assert_eq!(measured[0].verdict, crate::record::MeasureVerdict::AtLeast);
            assert_eq!(measured[0].sample_bps, 1_750_000);
            assert_eq!(sender.rate_bps(), 1_050_000);
        } else {
            assert!(sender.take_measures().is_empty());
            assert_eq!(sender.rate_bps(), 700_000);
            // 旧无逐包报告格式没有frame bound入口；仅授予已确认首图后的既有准入callback，
            // 不设任何容量/sample/best状态。本test验证已启动legacy组的真实Receiver反馈结算兼容。
            sender.probe_on_candidate(Time(60_000), 1_400_000);
        }
        let mut clusters = sender.take_probes();
        assert_eq!(clusters.len(), 1);
        let cluster = clusters.pop().unwrap();
        assert_eq!(cluster.id, START_PROBE_ID_BASE | 1);
        assert_eq!(cluster.packets, 16);
        assert_eq!(
            cluster.target_bps,
            if reports { 4_200_000 } else { 2_800_000 }
        );
        (sender, receiver, cluster, u32::try_from(out.len()).unwrap())
    }

    fn probe_once_send_group(
        sender: &mut MediaSender,
        cluster: ProbeCluster,
        first_seq: u32,
    ) -> Vec<(Time, u32, Outgoing)> {
        let mut pacer = crate::pacer::Pacer::new(Time(60_000));
        pacer.push_probe(cluster);
        let gap = u64::from(crate::cc::probe::PROBE_PACKET_BYTES) * 8_000_000 / cluster.target_bps;
        let mut sent = Vec::new();
        for i in 0..cluster.packets {
            let at = Time(60_000 + u64::from(i) * gap);
            for packet in pacer.pop_ready(at, sender.pacing_bps(false)) {
                assert_eq!(packet.kind, PacketKind::Probe(cluster.id));
                assert_eq!(packet.body.len() + HEADER_LEN, 1_200);
                let seq = first_seq + u32::try_from(sent.len()).unwrap();
                sender.on_packet_sent(at, seq, &packet);
                sent.push((at, seq, packet));
            }
        }
        assert_eq!(sent.len(), 16);
        assert!(pacer.is_empty());
        sent
    }

    fn probe_once_follow_with_low_capacity(
        sender: &mut MediaSender,
        receiver: &mut MediaReceiver,
        first_seq: u32,
    ) -> crate::estimator::FrameMeasure {
        // 独立Key让合成fixture的参考/尺寸合法；不依赖上次preview是否已升尺寸。
        sender.screen_changed(Time(600_000));
        let job = sender.start_frame(Time(600_000), 51_000);
        let out = sender
            .finish_frame(
                Time(600_000),
                &job,
                Some(probe_once_payload(2_400, true, job.scale_permille)),
                false,
            )
            .unwrap();
        let data: Vec<_> = out.iter().filter(|p| p.flags & FLAG_PARITY == 0).collect();
        assert_eq!(data.len(), 3);
        assert_eq!(
            data.iter()
                .map(|p| p.body.len() + HEADER_LEN)
                .collect::<Vec<_>>(),
            vec![1194, 1194, 108]
        );
        for (i, packet) in out.iter().enumerate() {
            let seq = first_seq + u32::try_from(i).unwrap();
            sender.on_packet_sent(Time(600_000), seq, packet);
            let _ = receiver
                .on_datagram_deferred(
                    Time(620_000 + u64::try_from(i).unwrap() * 20_000),
                    Time(600_000),
                    seq,
                    packet.flags,
                    &packet.body,
                )
                .unwrap();
        }
        let body = receiver.feedback_datagram(Time(690_000));
        assert!(sender
            .on_feedback_datagram(Time(720_000), &body)
            .unwrap()
            .is_empty());
        let measured = sender.take_measures();
        assert_eq!(measured.len(), 1);
        assert!(!measured[0].probe);
        assert_eq!(measured[0].verdict, crate::record::MeasureVerdict::Capacity);
        assert_eq!(measured[0].sample_bps, 260_400);
        measured[0]
    }

    #[test]
    fn probe_once_modern_group_completion_must_not_weaken_the_next_capacity_response() {
        let mut outcomes = Vec::new();
        for keep_startup_orchestration in [false, true] {
            let (mut sender, mut receiver, cluster, first_seq) = probe_once_begin(true);
            if !keep_startup_orchestration {
                // 组已经排出；仅关闭调度，不改变估计器/待测组/网络输入。
                // 同一真实probe仍经FrameCc完整结算，构成单一容量提交对照。
                sender.set_start_probe(false);
            }
            let sent = probe_once_send_group(&mut sender, cluster, first_seq);
            for (i, (at, seq, packet)) in sent.iter().enumerate() {
                if i == 5 {
                    continue;
                } // 一个真实原probe丢失，不能过滤掉有损Capacity。
                let arrived = Time(100_000 + u64::try_from(i).unwrap() * 20_000);
                assert!(arrived > *at);
                assert!(receiver
                    .on_datagram_deferred(arrived, *at, *seq, packet.flags, &packet.body,)
                    .unwrap()
                    .is_empty());
            }
            let body = receiver.feedback_datagram(Time(420_000));
            let (_, _, report) = decode_feedback_v2(&body).unwrap();
            let report = report.unwrap();
            assert_eq!((report.base_seq, report.arrivals.len()), (first_seq, 16));
            assert_eq!(report.arrivals[5], None);
            assert!(sender
                .on_feedback_datagram(Time(450_000), &body)
                .unwrap()
                .is_empty());
            let measured = sender.take_measures();
            assert_eq!(measured.len(), 1);
            assert!(measured[0].probe);
            assert_eq!(measured[0].id, cluster.id);
            assert_eq!(
                (measured[0].sent, measured[0].arrived, measured[0].lost),
                (16, 15, 1)
            );
            assert_eq!(measured[0].verdict, crate::record::MeasureVerdict::Capacity);
            assert_eq!(measured[0].sample_bps, 448_000);
            assert_eq!(measured[0].rate_after_bps, 313_600);
            assert_eq!(
                sender.rate_bps(),
                313_600,
                "第二次提交同值时，眼前rate掩盖了状态改变"
            );
            assert!(!sender.start_probing());
            assert!(sender.take_probes().is_empty());
            let low = probe_once_follow_with_low_capacity(
                &mut sender,
                &mut receiver,
                first_seq + cluster.packets,
            );
            outcomes.push((low.sample_bps, sender.rate_bps()));
        }
        assert_eq!(outcomes[0], (260_400, 269_870), "单提交对照的合法后续降速");
        assert_eq!(outcomes[1], outcomes[0],
            "同一probe已由FrameCc结算，StartProbe结束不能再以best Probed改变后续低Capacity的输出速率");
    }

    #[test]
    fn probe_once_legacy_without_packet_reports_still_commits_its_receiver_result_once() {
        let (mut sender, mut receiver, cluster, first_seq) = probe_once_begin(false);
        let sent = probe_once_send_group(&mut sender, cluster, first_seq);
        for (i, (at, seq, packet)) in sent.iter().enumerate() {
            let arrived = Time(100_000 + u64::try_from(i).unwrap() * 6_000);
            assert!(arrived > *at);
            assert!(receiver
                .on_datagram_deferred(arrived, *at, *seq, packet.flags, &packet.body,)
                .unwrap()
                .is_empty());
        }
        let body = receiver.feedback_datagram(Time(200_000));
        let (_, ext, _) = decode_feedback(&body).unwrap();
        let observed_bps = u64::from(ext.train_bytes_per_s) * 8;
        assert!(observed_bps > 1_000_000);
        assert!(observed_bps * 1000 < cluster.target_bps * START_PROBE_FURTHER_PERMILLE);
        assert!(sender
            .on_feedback_datagram(Time(230_000), &body)
            .unwrap()
            .is_empty());
        assert!(!sender.start_probing());
        assert!(sender.take_probes().is_empty());
        assert!(
            sender.take_measures().is_empty(),
            "无逐包报告没有现代FrameCc组结算"
        );
        assert_eq!(
            sender.rate_bps(),
            observed_bps * 700 / 1000,
            "legacy仍须通过on_start_probe一次提交真实receiver结果，不能全局删回调"
        );
        // 后来开启报告只为用公开输出核验提交次数，不能只查看内部samples计数。
        sender.set_reports(true);
        receiver.set_reports(true);
        let low = probe_once_follow_with_low_capacity(
            &mut sender,
            &mut receiver,
            first_seq + cluster.packets,
        );
        let once_rate = (observed_bps * 500 + low.sample_bps * 500) / 1000 * 700 / 1000;
        assert_eq!(
            sender.rate_bps(),
            once_rate,
            "仅一个legacy测量后，第一次真实低Capacity应按第二个样本响应；漏提交或双提交均改变输出"
        );
    }

    #[test]
    fn input_retry_stays_within_office_cadence_and_expires_after_one_interval() {
        for (codec, fps, delay) in [
            (Codec::H264, 30, Some(Time(33_333))),
            (Codec::H264, 60, Some(Time(16_666))),
            (Codec::H264, 120, None),
            (Codec::Tile, 30, None),
        ] {
            let mut tx = MediaSender::detached(SenderConfig { fps, ..cfg() }, codec);
            assert_eq!(tx.input_retry_at(Time::ZERO), None);
            tx.governor.on_frame(Time::ZERO, 0, true, 100, 100, None);
            assert_eq!(tx.input_retry_at(Time(8_000)), delay);
            assert_eq!(tx.input_retry_at(Time(33_333)), None);
        }
    }

    fn cfg() -> SenderConfig {
        SenderConfig {
            max_payload: 400,
            ..SenderConfig::default()
        }
    }

    /// 把发送端的输出交给接收端，`drop` 决定丢哪些数据报。返回显示出的帧号。
    fn deliver(
        rx: &mut MediaReceiver,
        now: Time,
        out: &[Outgoing],
        drop: impl Fn(usize) -> bool,
    ) -> Vec<(u32, u32)> {
        let mut shown = Vec::new();
        for (i, o) in out.iter().enumerate() {
            if drop(i) {
                continue;
            }
            if let Some(s) = rx
                .on_datagram(now, now, u32::try_from(i).unwrap(), o.flags, &o.body)
                .unwrap()
            {
                shown.push((s.frame_id, s.screen.pixels()[0]));
            }
        }
        shown
    }

    #[test]
    fn tile_codec_round_trip() {
        let mut tx = MediaSender::new(cfg(), Box::new(TileEncoder::new()));
        let mut rx = MediaReceiver::new(Time::ZERO, 100_000, Box::new(TileDecoder::new()));
        assert_eq!(tx.codec(), Codec::Tile);
        assert!(tx.rate_bps() > 0);
        let mut screen = Screen::new(64, 48, 0x0011_2233);
        let mut t = Time::ZERO;
        for i in 0..3u32 {
            screen.fill(0, 0, 8, 8, i);
            let out = tx.on_frame(t, &screen, true, 10_000).unwrap();
            let shown = deliver(&mut rx, t, &out, |_| false);
            assert_eq!(shown.len(), 1);
            let fb = rx.feedback(t);
            tx.on_feedback(t, &fb);
            t = t.plus(33_000);
        }
        assert_eq!(rx.stats().decoded, 3);
        assert_eq!(tx.stats().frames, 3);
        assert!(tx.stats().wire_bytes > tx.stats().video_bytes);
        assert!(format!("{tx:?} {rx:?}").contains("Tile"));
    }

    #[test]
    fn lost_frame_waits_for_a_keyframe_and_never_shows_garbage() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let mut rx = MediaReceiver::new(Time::ZERO, 100_000, Box::new(FakeDecoder::default()));
        tx.set_profile(Profile {
            fec_permille: 0,
            ..Profile::STABLE
        });
        let mut t = Time::ZERO;
        let mut step =
            |tx: &mut MediaSender, rx: &mut MediaReceiver, color: u32, drop_all: bool| {
                let screen = Screen::new(32, 32, color);
                let out = tx.on_frame(t, &screen, true, 10_000).unwrap();
                let shown = deliver(rx, t, &out, |_| drop_all);
                let fb = rx.feedback(t.plus(1));
                tx.on_feedback(t.plus(1), &fb);
                t = t.plus(33_000);
                shown
            };
        assert_eq!(
            step(&mut tx, &mut rx, 1, false),
            vec![(1, 1)],
            "第一帧是关键帧"
        );
        assert!(rx.screen().is_some(), "显示的画面可以取到");
        assert_eq!(step(&mut tx, &mut rx, 2, false), vec![(2, 2)]);
        assert!(
            step(&mut tx, &mut rx, 3, true).is_empty(),
            "第 3 帧整帧丢了"
        );
        // 第 4 帧到了，但它参考的第 3 帧没有：不解，不显示
        assert!(step(&mut tx, &mut rx, 4, false).is_empty());
        assert_eq!(rx.stats().skipped, 1);
        // 发送端已经知道丢了：下一帧是关键帧，接收端恢复
        assert!(tx.wants_frame());
        assert_eq!(step(&mut tx, &mut rx, 5, false), vec![(5, 5)]);
        assert_eq!(tx.stats().keyframes, 2);
        assert_eq!(rx.stats().bad, 0, "从不把接不上的帧交给解码器");
        assert!(tx.stats().lost >= 1);
    }

    #[test]
    fn sustained_loss_adds_fec_and_switches_to_the_wireless_profile() {
        let mut tx = MediaSender::new(
            SenderConfig {
                profile: Profile::STABLE,
                ..cfg()
            },
            Box::new(FakeEncoder::default()),
        );
        assert_eq!(tx.fec_permille(), 0);
        let lossy = |loss| Feedback {
            loss_permille: loss,
            ..Feedback::default()
        };
        // 丢包低于 1%：不加纠错，不换画像
        tx.on_feedback(Time(1), &lossy(5));
        assert_eq!(tx.fec_permille(), 0);
        // 6% 丢包：纠错按 3 倍加到 18%；连续两次才换画像
        tx.on_feedback(Time(2), &lossy(60));
        assert_eq!(tx.fec_permille(), 180);
        assert_eq!(tx.stats().profile_switches, 0);
        tx.on_feedback(Time(3), &lossy(60));
        assert_eq!(tx.stats().profile_switches, 1);
        assert_eq!(tx.profile_name(), "wireless");
        // 换成“无线”后不再换；丢包很高时纠错封顶 33%
        tx.on_feedback(Time(4), &lossy(300));
        tx.on_feedback(Time(5), &lossy(300));
        assert_eq!(tx.fec_permille(), FEC_MAX_PERMILLE);
        assert_eq!(tx.stats().profile_switches, 1);
        // 丢包恢复：回到画像自带的纠错
        tx.on_feedback(Time(6), &lossy(0));
        assert_eq!(tx.fec_permille(), Profile::WIRELESS.fec_permille);
    }

    #[test]
    fn silence_counts_as_loss_and_old_losses_do_not_cause_extra_keyframes() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let screen = Screen::new(32, 32, 7);
        let _ = tx.on_frame(Time::ZERO, &screen, true, 10_000).unwrap(); // 1 关键帧
        let _ = tx.on_frame(Time(10), &screen, true, 10_000).unwrap(); // 2
                                                                       // 很久没有反馈：1、2 都判丢；2 在关键帧之后，要恢复
        let out = tx
            .on_frame(Time(1_000_000), &screen, false, 10_000)
            .unwrap();
        assert!(!out.is_empty(), "恢复用的关键帧");
        assert_eq!(tx.stats().keyframes, 2);
        // 关键帧 3 之前的帧再报丢：不再补关键帧
        tx.on_feedback(
            Time(1_000_100),
            &Feedback {
                floor: 2,
                delivered: 0,
                queue_delay_us: 0,
                loss_permille: 0,
                recv_bytes_per_s: 0,
            },
        );
        assert!(!tx.wants_frame());
        // 画面没变也没有要补的：不发
        assert!(tx
            .on_frame(Time(1_000_200), &screen, false, 10_000)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn bad_input_is_rejected_or_counted() {
        let mut rx = MediaReceiver::new(Time::ZERO, 100_000, Box::new(FakeDecoder::default()));
        assert!(
            rx.on_datagram(Time::ZERO, Time::ZERO, 0, 0, &[1, 2])
                .is_err(),
            "截断的分片头"
        );
        // 帧头不合法的整帧
        let packets = fragment(1, 1, &[9, 9, 9], 100).unwrap();
        let mut body = Writer::new();
        packets[0].header.encode(&mut body);
        body.bytes(&packets[0].data);
        assert!(rx
            .on_datagram(Time::ZERO, Time::ZERO, 1, 0, &body.into_vec())
            .unwrap()
            .is_none());
        assert_eq!(rx.stats().bad, 1);
        let mut rx = MediaReceiver::new(Time::ZERO, 100_000, Box::new(FakeDecoder::default()));
        // 解码器出错（版本接不上的增量帧冒充成关键帧之后的帧）
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let k = tx
            .on_frame(Time::ZERO, &Screen::new(8, 8, 1), true, 0)
            .unwrap();
        deliver(&mut rx, Time::ZERO, &k, |_| false);
        // 解码器暂时没有输出的帧也算送达
        let quiet = tx
            .on_frame(Time(1), &Screen::new(8, 8, 0x00ab_cdef), true, 0)
            .unwrap();
        assert!(deliver(&mut rx, Time(1), &quiet, |_| false).is_empty());
        let fb = rx.feedback(Time(2));
        assert_eq!(fb.floor, 2);
        assert_eq!(fb.delivered & 0b11, 0b11, "第 1、2 帧都算送达");
        let other = FakeEncoder {
            version: 41,
            started: true,
            ..FakeEncoder::default()
        };
        let mut tx2 = MediaSender::new(cfg(), Box::new(other));
        // 帧号从 1 开始，和接收端的参考帧对不上：按缺参考帧处理
        let p = tx2
            .on_frame(Time(3), &Screen::new(8, 8, 5), true, 0)
            .unwrap();
        assert!(deliver(&mut rx, Time(3), &p, |_| false).is_empty());
        // 解码器出错：不显示，之后等关键帧
        let k = tx
            .on_frame(Time(4), &Screen::new(8, 8, 0x00de_ad00), true, 0)
            .unwrap();
        assert!(deliver(&mut rx, Time(4), &k, |_| false).is_empty());
        assert_eq!(rx.stats().bad, 1);
    }

    #[test]
    fn feedback_datagram_round_trip_and_rejects_garbage() {
        let fb = Feedback {
            floor: 7,
            delivered: 3,
            queue_delay_us: 1,
            loss_permille: 2,
            recv_bytes_per_s: 9,
        };
        let ext = Extension {
            trend_tenth_ms: -5,
            groups: 3,
            train_bytes_per_s: 1,
        };
        assert_eq!(
            decode_feedback(&encode_feedback(&fb, &ext, &[])).unwrap(),
            (fb, ext, vec![])
        );
        let nacks: Vec<(u32, u16)> = (0..60).map(|i| (5, i)).collect();
        let (back, _, got) = decode_feedback(&encode_feedback(&fb, &ext, &nacks)).unwrap();
        assert_eq!((back, got.len()), (fb, MAX_NACKS), "最多带 {MAX_NACKS} 个");
        assert!(decode_feedback(&[0; 5]).is_err(), "截断");
        assert!(decode_feedback(&fb.encode()).is_err(), "缺扩展测量");
        let with_ext = encode_feedback(&fb, &ext, &[]);
        let mut zero = with_ext.clone();
        zero.push(0);
        assert!(decode_feedback(&zero).is_err(), "个数为 0");
        let mut short = with_ext;
        short.extend([2, 0, 0, 0, 1, 0, 1]);
        assert!(decode_feedback(&short).is_err(), "说有 2 个，只有 1 个");
    }

    #[test]
    fn a_whole_frame_request_resends_all_its_data_fragments() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_profile(Profile {
            fec_permille: 0,
            ..Profile::STABLE
        });
        let out = tx
            .on_frame(Time::ZERO, &Screen::new(16, 16, 3), true, 40_000)
            .unwrap();
        assert!(out.len() > 3);
        for (seq, o) in (0u32..).zip(&out) {
            tx.on_packet_sent(Time::ZERO, seq, o);
        }
        let fb = Feedback {
            floor: 0,
            delivered: 0,
            queue_delay_us: 0,
            loss_permille: 0,
            recv_bytes_per_s: 0,
        };
        // 接收端一个分片都没收到这一帧，只从后面的帧知道它存在：整帧重传，每个数据分片一份
        let whole = encode_feedback(&fb, &Extension::default(), &[(1, WHOLE_FRAME)]);
        let again = tx.on_feedback_datagram(Time(60_000), &whole).unwrap();
        assert_eq!(again.len(), out.len());
        assert!(again.iter().all(|o| o.kind == PacketKind::Retransmit));
        // 不认识的帧：什么也不发
        let unknown = encode_feedback(&fb, &Extension::default(), &[(9, WHOLE_FRAME)]);
        assert!(tx
            .on_feedback_datagram(Time(60_000), &unknown)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn feedback_separates_receipt_progress_and_duplicate_gap() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_reports(true);
        tx.set_probe_ids(true);
        let packets = tx
            .on_frame(Time(1), &Screen::new(16, 16, 3), true, 10_000)
            .unwrap();
        for (seq, packet) in (0..).zip(&packets) {
            tx.on_packet_sent(Time(2), seq, packet);
        }
        let wire = encode_feedback_v2(
            &Feedback::default(),
            &[(1, PROGRESS | 2), (1, 0), (1, 0)],
            None,
        );
        let mut reasons = Vec::new();
        let repairs = tx
            .on_feedback_with_repairs(Time(50_000), &wire, |d| reasons.push(d.reason))
            .unwrap();
        assert_eq!(
            reasons,
            [repair::Reason::Schedule, repair::Reason::RetryQueued]
        );
        assert_eq!(repairs.len(), 1);
        assert_eq!(tx.stats().nack_requests, 2);
        assert_eq!(tx.stats().retransmitted, 1);
        assert_eq!(
            tx.pending_frames().next().unwrap().progress,
            Some((Time(50_000), 2))
        );
        let ack = Feedback {
            floor: 1,
            delivered: 1,
            ..Feedback::default()
        };
        let wire = encode_feedback_v2(&ack, &[], None);
        tx.on_feedback_datagram(Time(60_000), &wire).unwrap();
        assert!(!tx.wanted(&repairs[0]));
        assert_eq!(tx.in_flight(), 0);
        assert_eq!(tx.stats().lost, 0);
    }

    #[test]
    fn invalid_feedback_cannot_advance_the_media_clock() {
        for (reports, ids) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
            tx.set_reports(reports);
            tx.set_probe_ids(ids);
            tx.on_frame(Time(5), &Screen::new(16, 16, 3), true, 40_000)
                .unwrap();
            let before = (tx.clock, tx.stats(), tx.in_flight());
            let ack = Feedback {
                floor: 1,
                delivered: 1,
                ..Feedback::default()
            };
            let valid = if reports {
                encode_feedback_v2(&ack, &[], None)
            } else {
                encode_feedback(&ack, &Extension::default(), &[])
            };
            for bad in [&[0][..], &valid[..valid.len() - 1]] {
                assert!(tx.on_feedback_datagram(Time(9_000_000), bad).is_err());
                assert_eq!((tx.clock, tx.stats(), tx.in_flight()), before);
                assert!(tx.last_observation().is_none());
            }
            tx.on_feedback_datagram(Time(20), &valid).unwrap();
            assert_eq!(tx.clock, Time(20));
            assert_eq!(tx.last_observation().unwrap().in_flight, before.2);
            assert_eq!(tx.in_flight(), 0);
        }
    }

    #[test]
    fn repair_observer_separates_missing_history_from_pacer_and_rtt_wait() {
        use repair::Reason;
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let packets = tx
            .on_frame(Time::ZERO, &Screen::new(16, 16, 1), true, 40_000)
            .unwrap();
        tx.on_packet_sent(Time(10_000), 0, &packets[0]);
        let fb = encode_feedback(
            &Feedback::default(),
            &Extension::default(),
            &[(1, 1), (1, 0), (1, 0), (9, 0), (1, 900)],
        );
        let mut log = Vec::new();
        let out = tx
            .on_feedback_with_repairs(Time(100_000), &fb, |d| log.push(d))
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].fragment, Some((1, 0)));
        assert_eq!(
            log.iter().map(|d| d.reason).collect::<Vec<_>>(),
            [
                Reason::OriginalQueued,
                Reason::Schedule,
                Reason::RetryQueued,
                Reason::UnknownFrame,
                Reason::UnknownFragment,
            ]
        );
        assert_eq!(log[1].sent, Some(Time(10_000)));
        assert_eq!(log[2].used_bytes, out[0].body.len() as u64);
        assert_eq!(tx.stats().resend_unsent, 4);
        tx.on_packet_sent(Time(110_000), 1, &out[0]);
        let short = encode_feedback(
            &Feedback {
                queue_delay_us: 5_000,
                ..Feedback::default()
            },
            &Extension::default(),
            &[(1, 0)],
        );
        log.clear();
        assert!(tx
            .on_feedback_with_repairs(Time(154_999), &short, |d| log.push(d))
            .unwrap()
            .is_empty());
        assert_eq!(log[0].reason, Reason::TooEarly);
        assert_eq!(log[0].sent, Some(Time(110_000)));
        assert_eq!(log[0].wait_us, 45_000);
        assert_eq!(
            tx.on_feedback_datagram(Time(155_000), &short)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn lost_fragments_are_retransmitted_once_per_rtt() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let mut rx = MediaReceiver::new(Time::ZERO, 250_000, Box::new(FakeDecoder::default()));
        tx.set_profile(Profile {
            fec_permille: 0,
            ..Profile::STABLE
        });
        let out = tx
            .on_frame(Time::ZERO, &Screen::new(16, 16, 3), true, 40_000)
            .unwrap();
        assert!(out.len() > 3, "关键帧跨好几个分片");
        // 丢第 2 片：收不齐
        assert!(deliver(&mut rx, Time::ZERO, &out, |i| i == 1).is_empty());
        assert!(!rx.wants_nack(Time(1_000)), "刚缺：可能只是乱序");
        assert!(rx.wants_nack(Time(20_000)));
        let fb = rx.feedback_datagram(Time(20_000));
        // 原包还在节奏器里没发（接收端只是还没收到）：不重传
        assert!(tx
            .on_feedback_datagram(Time(20_050), &fb)
            .unwrap()
            .is_empty());
        assert_eq!(tx.stats().resend_unsent, 1);
        // 节奏器发出了（含校验分片，不影响）；刚发出、还在路上时再要：不重传
        for (seq, o) in (0u32..).zip(&out) {
            tx.on_packet_sent(Time(20_000), seq, o);
        }
        assert!(tx
            .on_feedback_datagram(Time(30_000), &fb)
            .unwrap()
            .is_empty());
        // 发出后过了一个往返（40 ms）还没到：重传
        let again = tx.on_feedback_datagram(Time(60_100), &fb).unwrap();
        assert_eq!(
            again,
            vec![Outgoing {
                kind: PacketKind::Retransmit,
                ..out[1].clone()
            }],
            "只重传缺的那一片，标成重传"
        );
        // 重传还没发出去时再要：不重复排
        assert!(tx
            .on_feedback_datagram(Time(60_200), &fb)
            .unwrap()
            .is_empty());
        assert_eq!(tx.stats().retransmitted, 1);
        // 重传到了：整帧收齐、显示
        let shown = deliver(&mut rx, Time(60_000), &again, |_| false);
        assert_eq!(shown, vec![(1, 3)]);
        // 重传还在节奏器里没发出去：过了一个往返再要也不排第二份
        assert!(tx
            .on_feedback_datagram(Time(70_000), &fb)
            .unwrap()
            .is_empty());
        // 节奏器发出了；从实际发出算过了一个往返还缺（假设重传也丢了）：可以再发
        for o in &again {
            tx.on_packet_sent(Time(70_000), 9, o);
        }
        assert!(tx
            .on_feedback_datagram(Time(80_000), &fb)
            .unwrap()
            .is_empty());
        assert_eq!(
            tx.on_feedback_datagram(Time(120_000), &fb).unwrap().len(),
            1
        );
        // 过了截止时间：不再保留，不重传
        let _ = tx
            .on_frame(Time(400_000), &Screen::new(16, 16, 4), true, 40_000)
            .unwrap();
        assert!(tx
            .on_feedback_datagram(Time(400_100), &fb)
            .unwrap()
            .is_empty());
        assert!(tx.on_feedback_datagram(Time(400_200), &[1]).is_err());
    }

    fn borrowed_input_in_flight() -> MediaSender {
        published_loan(100)
    }

    fn published_loan(data_bytes: usize) -> MediaSender {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_reports(true);
        tx.set_fec(Fec::Rs);
        let early = |key| EncodedFrame {
            payload: FrameHeader {
                codec: Codec::H264,
                key,
                width: 1440,
                height: 900,
            }
            .frame(&vec![0; data_bytes]),
            key,
            qp: Some(41),
        };
        let key = tx.start_frame(Time(0), 180_000);
        tx.finish_frame(Time(1), &key, Some(early(true)), false)
            .unwrap();
        let mut loan = tx.start_frame(Time(2), 180_000);
        loan.burst_limit = Some(loan.budget);
        let input = tx
            .finish_frame(Time(3), &loan, Some(early(false)), true)
            .unwrap();
        for (idx, packet) in input.iter().enumerate() {
            tx.on_packet_sent(Time(4), u32::try_from(idx + 4).unwrap(), packet);
        }
        tx.on_feedback(Time(5), &input_receipt(1));
        assert!(tx.awaiting_borrowed_input());
        tx
    }

    fn input_receipt(floor: u32) -> Feedback {
        Feedback {
            floor,
            delivered: 1,
            loss_permille: 111,
            ..Feedback::default()
        }
    }

    #[test]
    fn refinement_budget_charges_the_unsettled_frame_once_from_its_first_departure() {
        let mut tx = published_loan(8_000);
        let now = Time(70_000);
        let preview = tx.frame_budget_at(now);
        let used = 8_006;
        assert!(preview.inputs.share(now.since(Time(4))).bytes < used);
        assert_eq!(
            preview.frame.bytes, preview.encoder.bytes,
            "不能再用上次已消费的份额"
        );
        assert!(
            preview.burst_limit.is_none(),
            "只有细化需求，不能伪造新输入"
        );
        let later = Time(175_004);
        let available = preview
            .inputs
            .share(later.since(Time(4)))
            .bytes
            .saturating_sub(used);
        let next = tx.frame_budget_at(later);
        let limit = next.inputs.share(next.interval_us).bytes;
        assert!(available > next.encoder.bytes && available < limit);
        assert_eq!(next.frame.bytes, available);
        assert_eq!(tx.start_frame(later, 180_000).budget, available);
    }

    #[test]
    fn refinement_budget_distinguishes_new_input_from_encoder_work() {
        for changed in [true, false] {
            let mut tx = borrowed_input_in_flight();
            if changed {
                tx.screen_changed(Time(65_000));
            }
            let now = Time(70_000);
            let plan = tx.frame_budget_at(now);
            let job = tx.start_frame(now, 180_000);
            assert_eq!(job.budget, plan.frame.bytes);
            assert_eq!(job.burst_limit, plan.burst_limit);
            assert!(tx.awaiting_borrowed_input(), "静止不能结算在途输入");
            if changed {
                assert_eq!(job.burst_limit, Some(plan.encoder.bytes));
            } else {
                assert_eq!(job.burst_limit, None, "上一份输入已发完，仅有细化工作");
                assert!(job.budget > plan.encoder.bytes);
            }
        }
    }

    // 同一份开编快照。过去的参考已经确认，但首张提前输入的回执可能在编码中到达。
    fn publish_short_input(received: bool) -> (MediaSender, Vec<u8>, Vec<Outgoing>) {
        let mut tx = borrowed_input_in_flight();
        tx.screen_changed(Time(65_000));
        let job = tx.start_frame(Time(70_000), 180_000);
        assert!(job.burst_limit.is_some() && tx.awaiting_borrowed_input());
        if received {
            tx.acknowledge(Time(100_000), &input_receipt(2), |_| {});
            assert!(!tx.awaiting_borrowed_input());
        }
        let payload = FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 1440,
            height: 900,
        }
        .frame(&(0..1311u16).map(|n| n.to_le_bytes()[0]).collect::<Vec<_>>());
        let encoded = EncodedFrame {
            payload: payload.clone(),
            key: false,
            qp: Some(41),
        };
        let packets = tx
            .finish_frame(Time(181_900), &job, Some(encoded), false)
            .unwrap();
        (tx, payload, packets)
    }

    fn first_input_report(received: bool, enabled: bool) -> (MediaReceiver, reports::Schedule) {
        after_reference_reports(received, enabled, 0)
    }

    fn after_reference_reports(
        received: bool,
        enabled: bool,
        count: u64,
    ) -> (MediaReceiver, reports::Schedule) {
        let (_, _, packets) = publish_short_input(received);
        let mut rx = MediaReceiver::detached(Time::ZERO, 300_000);
        rx.set_reports(true);
        rx.set_fec(Fec::Rs);
        if enabled {
            rx.enable_rgb_hints();
        }
        rx.decoded = Some(2);
        rx.log.delivered(2);
        let mut schedule = reports::Schedule::new(Time::ZERO);
        for n in 0..count {
            schedule.received();
            let report = schedule
                .poll(&mut rx, Time(100_000 + 20_000 * n))
                .report
                .unwrap();
            let (f, _, _) = decode_feedback_v2(&report.body).unwrap();
            assert_eq!((f.floor, f.delivered), (2, 1));
        }
        for (n, p) in packets.iter().enumerate() {
            // 已确认时交付原片，否则模拟先丢一原片一校验，再由 RS 恢复。
            if !received && matches!(n, 0 | 3) {
                continue;
            }
            rx.on_datagram_deferred(
                Time(275_000),
                Time(182_000),
                u32::try_from(n).unwrap(),
                p.flags,
                &p.body,
            )
            .unwrap();
            schedule.received();
        }
        let settled = schedule.poll(&mut rx, Time(280_000)).report.unwrap();
        let (f, _, report) = decode_feedback_v2(&settled.body).unwrap();
        assert_eq!((f.floor, f.delivered & 3), (3, 3));
        assert!(report.is_some());
        assert!(schedule.poll(&mut rx, Time(280_000)).report.is_none());
        (rx, schedule)
    }

    #[test]
    fn protected_input_respects_existing_opportunities_to_confirm_the_predecessor() {
        for reports in [0, 1, 2, 4] {
            let (mut rx, mut schedule) = after_reference_reports(false, true, reports);
            let echo = schedule.poll(&mut rx, Time(300_000)).report;
            assert_eq!(echo.is_some(), reports < 2, "已有 {reports} 份肯定位图");
        }
    }

    #[test]
    fn protected_input_requests_one_fresh_receipt_only_on_an_unsettled_dependency() {
        for (received, enabled) in [(true, true), (false, false), (false, true)] {
            let (mut rx, mut schedule) = first_input_report(received, enabled);
            let second = schedule.poll(&mut rx, Time(300_000)).report;
            assert_eq!(
                second.is_some(),
                enabled && !received,
                "received={received} enabled={enabled}"
            );
            if let Some(r) = second {
                let (f, nacks, report) = decode_feedback_v2(&r.body).unwrap();
                assert_eq!((f.floor, f.delivered & 3), (3, 3));
                assert!(nacks.is_empty() && report.is_none(), "不能重放到达样本");
            }
            assert!(schedule.poll(&mut rx, Time(320_000)).report.is_none());
        }
    }

    #[test]
    fn protected_input_normal_report_or_decoder_failure_cancels_confirmation() {
        for failed in [false, true] {
            let (mut rx, mut schedule) = first_input_report(false, true);
            if failed {
                rx.decode_failed();
            } else {
                schedule.received();
            }
            let second = schedule.poll(&mut rx, Time(300_000)).report;
            assert_eq!(
                second.map(|r| r.reason),
                (!failed).then_some(reports::Reason::Received)
            );
            assert!(schedule.poll(&mut rx, Time(320_000)).report.is_none());
        }
    }

    #[test]
    fn protected_input_receipt_cannot_turn_a_missing_predecessor_into_a_loss() {
        let (mut tx, _, _) = publish_short_input(false);
        let mut f = Feedback {
            floor: 3,
            delivered: 3,
            ..Feedback::default()
        };
        let mut invalid = vec![
            encode_feedback_v2(&f, &[(3, 0)], None),
            encode_feedback_v2(
                &Feedback {
                    queue_delay_us: 1,
                    ..f
                },
                &[],
                None,
            ),
            encode_feedback_v2(&Feedback { floor: 2, ..f }, &[], None),
            encode_feedback_v2(&Feedback { delivered: 2, ..f }, &[], None),
        ];
        f.delivered = 1;
        invalid.push(encode_feedback_v2(&f, &[], None));
        for bytes in invalid {
            assert!(tx.on_delivery_confirmation(Time(400_000), &bytes).is_err());
            assert!(tx.flight.contains(2) && tx.flight.contains(3));
            assert_eq!(tx.stats().lost, 0);
        }
    }

    #[test]
    fn protected_input_receipt_cannot_replace_a_newer_encoder_ack() {
        let (mut tx, _, _) = publish_short_input(false);
        let (mut rx, mut schedule) = first_input_report(false, true);
        let echo = schedule.poll(&mut rx, Time(300_000)).report.unwrap();
        let newer = Feedback {
            floor: 4,
            delivered: 7,
            ..Feedback::default()
        };
        tx.acknowledge(Time(350_000), &newer, |_| {});
        tx.on_delivery_confirmation(Time(390_000), &echo.body)
            .unwrap();
        assert_eq!(tx.notes.1, Some((4, 7)));
    }

    #[test]
    fn delivery_only_cancels_queued_retries_without_becoming_a_network_sample() {
        let (mut tx, _, mut retries) = publish_short_input(false);
        for retry in &mut retries {
            retry.kind = PacketKind::Retransmit;
        }
        let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
        pacer.push(retries);
        assert!(!pacer.is_empty());
        let before = tx.last_observation().unwrap().feedback;
        let (mut rx, mut schedule) = first_input_report(false, true);
        let echo = schedule.poll(&mut rx, Time(300_000)).report.unwrap();
        let receipt = tx
            .on_control_feedback(
                Time(390_000),
                echo.control_flags(),
                &echo.body,
                &mut crate::stage_feedback::Latest::default(),
            )
            .unwrap();
        FeedbackEffect::StageOnly.apply(&mut tx, &mut pacer);
        assert!(!pacer.is_empty(), "阶段快照无权清队列");
        receipt.effect.apply(&mut tx, &mut pacer);
        assert!(pacer.is_empty(), "送达后不能再交网");
        assert_eq!(tx.last_observation().unwrap().feedback, before);
    }

    #[test]
    fn protected_input_receipt_settles_without_erasing_last_loss_sample() {
        let (mut tx, _, _) = publish_short_input(false);
        let (mut rx, mut schedule) = first_input_report(false, true);
        let echo = schedule.poll(&mut rx, Time(300_000)).report.unwrap();
        let before = tx.last_observation().unwrap().feedback;
        assert_eq!(before.loss_permille, 111);
        let mut latest = crate::stage_feedback::Latest::default();
        let control = tx
            .on_control_feedback(Time(390_000), echo.control_flags(), &echo.body, &mut latest)
            .unwrap();
        assert!(!tx.awaiting_borrowed_input());
        assert!(!tx.flight.contains(3));
        assert_eq!(tx.last_observation().unwrap().feedback, before);
        assert_eq!(control.effect, FeedbackEffect::DeliveryOnly);
    }

    #[test]
    fn third_input_only_waits_for_an_unsettled_chain_after_protected_publication() {
        for received in [true, false] {
            let (mut tx, _, packets) = publish_short_input(received);
            let sent = Time(182_000);
            for (idx, packet) in packets.iter().enumerate() {
                tx.on_packet_sent(sent, u32::try_from(idx + 10).unwrap(), packet);
            }
            let changed = Time(189_063);
            tx.screen_changed(changed);
            assert_eq!(
                tx.admission(changed).blocked(),
                !received,
                "received={received}"
            );
            assert!(!tx.admission(sent.plus(tx.resend_after_us())).blocked());
        }
    }

    #[test]
    fn receipt_during_encoding_retires_extra_symbols_but_keeps_the_encoding_budget() {
        let (_, _, packets) = publish_short_input(true);
        assert_eq!(packets.len(), 3, "已确认的依赖不再增加两个包");
    }

    // 00309 第 44 帧。首个原片和一张校验片都没到，等来的第一次补发也没到。
    // 保持原有 H.264 码流以及首发线上预算，验证任意两处丢失。
    #[test]
    fn short_input_survives_two_erasures_inside_its_original_wire_budget() {
        let (_, payload, packets) = publish_short_input(false);
        let wire: usize = packets.iter().map(|p| p.body.len() + HEADER_LEN).sum();
        assert!(wire <= 1194 + 187 + 1200);
        for lost in 0..packets.len() {
            for other in lost + 1..packets.len() {
                let mut rx = Reassembler::new(180_000, 16);
                rx.set_fec(Fec::Rs);
                let mut restored = None;
                for (i, p) in packets.iter().enumerate().rev() {
                    if i == lost || i == other {
                        continue;
                    }
                    let mut reader = Reader::new(&p.body);
                    let packet = VideoPacket {
                        header: VideoHeader::decode(&mut reader).unwrap(),
                        parity: p.flags & FLAG_PARITY != 0,
                        data: reader.rest().to_vec(),
                    };
                    if let Some(frame) = rx.push(Time(1), packet).unwrap() {
                        restored = Some(frame.data);
                    }
                }
                assert_eq!(
                    restored.as_ref().map(Vec::len),
                    Some(payload.len()),
                    "丢 {lost} 和 {other}"
                );
                assert_eq!(restored.as_ref(), Some(&payload));
            }
        }
        assert_eq!(packets.len(), 5);
        assert_eq!(wire, 2367);
    }

    #[test]
    fn idle_repair_credit_requires_prior_positive_evidence_at_input() {
        check_idle_repair(None, false);
        check_idle_repair(Some(0), false);
        check_idle_repair(Some(1), false);
    }

    #[test]
    fn reference_ack_during_encoding_does_not_return_the_borrowed_input_budget() {
        check_idle_repair(Some(1), true);
    }

    fn check_idle_repair(prior_mask: Option<u32>, ack_during_encode: bool) {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        let mut encoder = FakeEncoder::default();
        let mut source = crate::temporal::Source::default();
        let pixels = Arc::new(Screen::new(16, 16, 1));
        let mut send = |tx: &mut MediaSender, now: Time, changed: bool| {
            let job = tx.start_frame(now, 180_000);
            let (mut encoded, refine) =
                encode_job(&mut encoder, &job, &Frame::Rgb(pixels.clone()), changed).unwrap();
            encoded.as_mut().unwrap().qp = Some(30);
            let hint = source.for_frame(job.frame_id, &pixels, encoded.as_ref());
            tx.finish_with_hint(now, &job, encoded, refine, hint)
                .unwrap()
        };
        let first = send(&mut tx, Time::ZERO, true);
        for packet in &first {
            tx.on_packet_sent(Time(1), 1, packet);
        }
        tx.screen_changed(Time(80_000));
        assert!(!tx.frame_gate(Time(90_000), true, false), "首图不投机");
        // 真实判丢导致的同源 IDR。未发完、无变化或有积压时都不得抢先。
        tx.expire_unacked(Time(5_000_000));
        let repair = send(&mut tx, Time(5_000_000), false);
        assert_eq!(tx.stats().keyframes, 2);
        assert!(!tx.frame_gate(Time(5_100_000), true, false));
        let prior = |delivered| Feedback {
            floor: 1,
            delivered,
            ..Feedback::default()
        };
        if let Some(mask) = prior_mask {
            tx.acknowledge(Time(5_105_000), &prior(mask), |_| {});
        }
        tx.screen_changed(Time(5_110_000));
        assert!(!tx.frame_gate(Time(5_110_000), true, false));
        for packet in &repair {
            tx.on_packet_sent(Time(5_120_000), 2, packet);
        }
        assert!(
            !tx.frame_gate(Time(5_145_000), true, false),
            "旧帧送达与修复帧出队都不能证明新参考到达过接收端"
        );
        tx.flight.report(Time(5_149_000), &[(2, 1)], &[]);
        assert!(!tx.frame_gate(Time(5_150_000), true, true));
        if prior_mask != Some(1) {
            assert!(!tx.frame_gate(Time(5_150_000), true, false), "之前没有确认");
            tx.acknowledge(Time(5_155_000), &prior(1), |_| {});
            tx.screen_changed(Time(5_160_000));
            assert!(!tx.frame_gate(Time(5_160_000), true, false), "不追认旧输入");
            return;
        }
        assert!(tx.frame_gate(Time(5_150_000), true, false));
        assert!(tx.key_pending(), "允许开编不能伪造确认");
        let plan = tx.frame_budget_at(Time(5_150_000));
        assert_eq!(
            plan.frame.bytes, plan.encoder.bytes,
            "提前的输入不能占用静止期累积的额度"
        );
        assert_eq!(plan.burst_limit, Some(plan.encoder.bytes));
        assert!(
            plan.interval_us > plan.encoder_interval_us,
            "保留真实平滑间隔"
        );
        let delivered = |floor| Feedback {
            floor,
            delivered: 1,
            ..Feedback::default()
        };
        let input = if ack_during_encode {
            let job = tx.start_frame(Time(5_150_000), 180_000);
            let (frame, refine) =
                encode_job(&mut encoder, &job, &Frame::Rgb(pixels), true).unwrap();
            tx.acknowledge(Time(5_210_000), &delivered(2), |_| {});
            tx.finish_frame(Time(5_260_000), &job, frame, refine)
                .unwrap()
        } else {
            let packets = send(&mut tx, Time(5_150_000), true);
            tx.screen_changed(Time(5_250_000));
            assert!(!tx.frame_gate(Time(5_250_000), true, false), "最多一帧");
            tx.acknowledge(Time(5_260_000), &delivered(2), |_| {});
            packets
        };
        assert!(!tx.key_pending());
        let pending = tx.frame_budget_at(Time(5_280_000));
        assert_eq!(
            pending.burst_limit,
            Some(pending.encoder.bytes),
            "参考确认不能当作提前帧已送达"
        );
        // 旧参考确认时，第一次输入可能刚发布，还没有交网。不能按其开编
        // 时刻认定它已经用完这一次网络服务时隙。
        let sent = Time(5_281_000);
        assert!(tx.due(sent), "原来的 CPU 计时仍然从开编起算");
        assert!(!tx.frame_gate(sent, true, false), "提前输入还没有交网");
        for (n, packet) in input.iter().enumerate() {
            tx.on_packet_sent(sent, u32::try_from(n + 3).unwrap(), packet);
        }
        let after = 1_000_000 / u64::from(tx.fps().max(1));
        let boundary = Time(sent.0 + after);
        if ack_during_encode {
            assert!(
                tx.frame_gate(sent, true, false),
                "同源细化由编码器自己的停手时钟决定"
            );
            tx.screen_changed(Time(sent.0 + 1));
        }
        assert!(
            !tx.frame_gate(Time(sent.0 + 1), true, false),
            "有新操作才合并连续输入"
        );
        assert!(!tx.frame_gate(Time(boundary.0 - 1), true, false));
        if ack_during_encode {
            assert!(
                tx.frame_gate(boundary, true, false),
                "按时归还，无须等待 ACK"
            );
        } else {
            tx.acknowledge(Time(boundary.0 - 1), &delivered(3), |_| {});
            assert!(
                tx.frame_gate(Time(boundary.0 - 1), true, false),
                "输入本身的 ACK 可以提前归还"
            );
        }
        tx.acknowledge(Time(boundary.0 + 1), &delivered(3), |_| {});
        assert_eq!(tx.frame_budget_at(Time(boundary.0 + 2)).burst_limit, None);
    }

    /// 关键帧发出后一直没有反馈（丢了一片，接收端发现不了）：会话循环判它丢失，
    /// 之后允许编新帧、并且要编（恢复），而不是一直等那个关键帧。
    #[test]
    fn unacked_keyframe_is_expired_even_when_nothing_new_is_encoded() {
        let mut remote = MediaSender::detached(cfg(), Codec::H264);
        let mut encoder = FakeEncoder::default();
        let screen = Screen::new(16, 16, 1);
        let job = remote.start_frame(Time::ZERO, 50_000);
        let (encoded, refine) =
            encode_job(&mut encoder, &job, &Frame::rgb(screen.clone()), true).unwrap();
        assert!(!remote
            .finish_frame(Time::ZERO, &job, encoded, refine)
            .unwrap()
            .is_empty());
        // 关键帧没确认：不编新帧
        assert!(remote.in_flight_full(Time(10_000)));
        // 画面静止，不再调用 start_frame；会话循环照常检查
        remote.expire_unacked(Time(100_000));
        assert!(remote.in_flight_full(Time(100_000)), "还没到时限");
        remote.expire_unacked(Time(5_000_000));
        assert!(!remote.in_flight_full(Time(5_000_000)), "判丢之后不再挡着");
        assert!(remote.wants_frame(), "要重新编关键帧");
        let job = remote.start_frame(Time(5_000_000), 50_000);
        assert_eq!(job.lost.len(), 1);
    }

    /// 使用已有有状态视频假编码器，增加描述输入和 ACK 后停止重复的契约行为。
    /// 输出仍由 FakeDecoder 真正解析；不能用只记调用次数的空实现替代任务执行。
    #[derive(Default)]
    struct DescribedEncoder {
        inner: FakeEncoder,
        awaiting: Option<u32>,
    }

    impl VideoEncoder for DescribedEncoder {
        fn codec(&self) -> Codec {
            self.inner.codec()
        }
        fn encode(
            &mut self,
            id: u32,
            screen: &Screen,
            changed: bool,
            budget: usize,
        ) -> Result<Option<EncodedFrame>, Error> {
            let encoded = self.inner.encode(id, screen, changed, budget)?;
            if encoded.is_some() {
                self.awaiting = Some(id);
            }
            Ok(encoded)
        }
        fn encode_described(
            &mut self,
            id: u32,
            content: &ContentDesc,
            changed: bool,
            budget: usize,
        ) -> Result<Option<EncodedFrame>, Error> {
            let color = u32::try_from(content.version)
                .map_err(|_| Error::InvalidArgument("描述版本超出测试编码器范围"))?;
            let screen = Screen::new(content.size.0, content.size.1, color);
            self.encode(id, &screen, changed, budget)
        }
        fn on_feedback(&mut self, floor: u32, mask: u32) {
            self.inner.on_feedback(floor, mask);
            if self
                .awaiting
                .is_some_and(|id| id <= floor && floor - id < 32 && mask >> (floor - id) & 1 == 1)
            {
                self.awaiting = None;
            }
        }
        fn on_lost(&mut self, id: u32) {
            self.inner.on_lost(id);
        }
        fn wants_refine(&self) -> bool {
            self.awaiting.is_some() || self.inner.wants_refine()
        }
    }

    #[test]
    fn described_jobs_execute_and_apply_feedback_and_loss_before_encoding() {
        let content = ContentDesc {
            version: 7,
            size: (16, 16),
            area_pixels: Arc::from(Vec::new()),
            area_detail: Arc::from(Vec::new()),
            luma: Vec::new(),
            dirty: Vec::new(),
            moves: Vec::new(),
        };
        let mut sender = MediaSender::detached(cfg(), Codec::H264);
        let mut encoder = DescribedEncoder::default();
        let mut decoder = FakeDecoder::default();
        let first = sender.start_frame(Time::ZERO, 10_000);
        let (encoded, refine) = encode_described_job(&mut encoder, &first, &content, true).unwrap();
        let encoded = encoded.unwrap();
        assert!(encoded.key && refine == RefineStatus::Pending);
        let (header, data) = FrameHeader::parse(&encoded.payload).unwrap();
        assert_eq!(
            decoder.decode(&header, data).unwrap().unwrap(),
            &Screen::new(16, 16, 7)
        );
        sender
            .finish_frame(Time::ZERO, &first, Some(encoded), refine)
            .unwrap();
        sender.on_feedback(
            Time(20_000),
            &Feedback {
                floor: first.frame_id,
                delivered: 1,
                queue_delay_us: 0,
                loss_permille: 0,
                recv_bytes_per_s: 0,
            },
        );
        let second = sender.start_frame(Time(40_000), 10_000);
        assert_eq!(second.feedback, Some((first.frame_id, 1)));
        let (encoded, refine) =
            encode_described_job(&mut encoder, &second, &content, false).unwrap();
        assert!(
            encoded.is_none() && refine == RefineStatus::Idle,
            "确认送达后同内容不再重复；漏转反馈会继续等待 ACK"
        );
        sender
            .finish_frame(Time(40_000), &second, encoded, refine)
            .unwrap();
        // 为了构造真实未确认丢失，先发一幅新的变化图，再由 MediaSender 的超时路径产生 lost 通知。
        let changed = ContentDesc {
            version: 8,
            ..content.clone()
        };
        let third = sender.start_frame(Time(80_000), 10_000);
        let (encoded, refine) = encode_described_job(&mut encoder, &third, &changed, true).unwrap();
        assert!(!encoded.as_ref().unwrap().key);
        sender
            .finish_frame(Time(80_000), &third, encoded, refine)
            .unwrap();
        sender.expire_unacked(Time(5_000_000));
        let recovery = sender.start_frame(Time(5_000_001), 10_000);
        assert_eq!(recovery.lost, vec![third.frame_id]);
        let (encoded, refine) =
            encode_described_job(&mut encoder, &recovery, &changed, false).unwrap();
        let encoded = encoded.unwrap();
        assert!(
            encoded.key && refine == RefineStatus::Pending,
            "先收到 lost 才能在静止时产生恢复关键帧"
        );
        let (header, data) = FrameHeader::parse(&encoded.payload).unwrap();
        assert_eq!(
            decoder.decode(&header, data).unwrap().unwrap(),
            &Screen::new(16, 16, 8)
        );
    }

    #[test]
    fn described_jobs_propagate_a_real_encoder_rejection() {
        let mut sender = MediaSender::detached(cfg(), Codec::Tile);
        let mut encoder = TileEncoder::new();
        let job = sender.start_frame(Time::ZERO, 10_000);
        let content = ContentDesc {
            version: 1,
            size: (16, 16),
            area_pixels: Arc::from(Vec::new()),
            area_detail: Arc::from(Vec::new()),
            luma: Vec::new(),
            dirty: Vec::new(),
            moves: Vec::new(),
        };
        assert!(encode_described_job(&mut encoder, &job, &content, true).is_err());
        assert_eq!(sender.stats().frames, 0);
    }

    fn known_total_endpoints(profile: Profile) -> (MediaSender, MediaReceiver, Vec<Outgoing>) {
        known_total_endpoints_with_bps(profile, SenderConfig::default().start_bps)
    }

    fn known_total_endpoints_with_bps(
        profile: Profile,
        start_bps: u64,
    ) -> (MediaSender, MediaReceiver, Vec<Outgoing>) {
        let mut sender = MediaSender::new(
            SenderConfig {
                max_payload: 400,
                profile,
                start_bps,
                ..SenderConfig::default()
            },
            Box::new(TileEncoder::new()),
        );
        let mut receiver = MediaReceiver::new(Time::ZERO, 250_000, Box::new(TileDecoder::new()));
        sender.set_reports(true);
        receiver.set_reports(true);
        let pixels: Vec<_> = (0..64 * 64u32)
            .map(|i| i.wrapping_mul(0x9e37_79b9) ^ i.rotate_left(11))
            .collect();
        let source = Screen::from_pixels(64, 64, pixels).unwrap();
        let out = sender
            .on_frame(Time(112_650), &source, true, 181_000)
            .unwrap();
        assert!(out.iter().filter(|o| o.flags & FLAG_PARITY == 0).count() >= 3);
        assert!(out.iter().map(|o| o.body.len()).sum::<usize>() >= 2_000);
        (sender, receiver, out)
    }

    /// 正常编码→实际发包→真解码→真实到达报告，不预先编一个未来帧来驱动采样。
    #[test]
    fn a_sent_and_reported_frame_is_measured_without_a_future_frame() {
        let (mut sender, mut receiver, out) = known_total_endpoints(Profile::STABLE);
        let initial_rate = sender.rate_bps();
        for (index, o) in out.iter().enumerate() {
            let seq = u32::try_from(index).unwrap();
            sender.on_packet_sent(Time(112_650), seq, o);
            receiver
                .on_datagram(
                    Time(203_000 + u64::from(seq) * 250),
                    Time(112_650),
                    seq,
                    o.flags,
                    &o.body,
                )
                .unwrap();
        }
        assert_eq!(receiver.stats().decoded, 1);
        let feedback = receiver.feedback_datagram(Time(220_000));
        sender
            .on_feedback_datagram(Time(312_301), &feedback)
            .unwrap();
        let measures = sender.take_measures();
        assert_eq!(
            measures.len(),
            1,
            "已发送且已对账完整的一帧，不能再等未来帧来证明其发送边界"
        );
        let count = u32::try_from(out.len()).unwrap();
        assert_eq!(
            (
                measures[0].id,
                measures[0].sent,
                measures[0].arrived,
                measures[0].lost
            ),
            (1, count, count, 0)
        );
        assert!(sender.rate_bps() > initial_rate);
    }

    /// 仅发送一部分时，已发部分全部有报告也不能提前结束；长应用间隔本身不能误判链路变窄。
    #[test]
    fn a_report_for_only_the_sent_prefix_does_not_close_a_larger_frame() {
        let (mut sender, mut receiver, out) = known_total_endpoints(Profile::STABLE);
        let initial_rate = sender.rate_bps();
        let prefix = 3;
        assert!(out.len() > prefix);
        for (index, o) in out.iter().take(prefix).enumerate() {
            let seq = u32::try_from(index).unwrap();
            sender.on_packet_sent(Time(112_650), seq, o);
            receiver
                .on_datagram(
                    Time(203_000 + u64::from(seq) * 250),
                    Time(112_650),
                    seq,
                    o.flags,
                    &o.body,
                )
                .unwrap();
        }
        let feedback = receiver.feedback_datagram(Time(220_000));
        sender
            .on_feedback_datagram(Time(312_301), &feedback)
            .unwrap();
        assert!(
            sender.take_measures().is_empty(),
            "expected total不是实际已发数，前缀完整不能提前采样"
        );
        assert_eq!(sender.rate_bps(), initial_rate);
        for (index, o) in out.iter().enumerate().skip(prefix) {
            let seq = u32::try_from(index).unwrap();
            sender.on_packet_sent(Time(320_000), seq, o);
            receiver
                .on_datagram(
                    Time(410_000 + u64::from(seq) * 250),
                    Time(320_000),
                    seq,
                    o.flags,
                    &o.body,
                )
                .unwrap();
        }
        let feedback = receiver.feedback_datagram(Time(430_000));
        sender
            .on_feedback_datagram(Time(520_000), &feedback)
            .unwrap();
        let measures = sender.take_measures();
        assert_eq!(measures.len(), 1);
        assert_eq!(measures[0].sent, u32::try_from(out.len()).unwrap());
        assert_eq!(
            sender.rate_bps(),
            initial_rate,
            "应用自己延后发送，分类护栏不能把它当链路容量下降"
        );
    }

    /// 校验与重传都走真实报告；只原始数据分片参与同一帧的测量计数，完成后RTX不能重开span。
    #[test]
    fn parity_and_retransmission_do_not_extend_or_reopen_the_original_frame_span() {
        let (mut sender, mut receiver, out) = known_total_endpoints(Profile::WIRELESS);
        let data_count = out.iter().filter(|o| o.flags & FLAG_PARITY == 0).count();
        assert!(out.len() > data_count, "无线画像必须实际产生校验分片");
        for (index, o) in out.iter().enumerate() {
            let seq = u32::try_from(index).unwrap();
            sender.on_packet_sent(Time(112_650), seq, o);
            receiver
                .on_datagram(
                    Time(203_000 + u64::from(seq) * 250),
                    Time(112_650),
                    seq,
                    o.flags,
                    &o.body,
                )
                .unwrap();
        }
        let feedback = receiver.feedback_datagram(Time(220_000));
        sender
            .on_feedback_datagram(Time(312_301), &feedback)
            .unwrap();
        let measures = sender.take_measures();
        assert_eq!(measures.len(), 1);
        let n = u32::try_from(data_count).unwrap();
        assert_eq!((measures[0].sent, measures[0].arrived), (n, n));
        let retransmit = Outgoing {
            kind: PacketKind::Retransmit,
            ..out[0].clone()
        };
        let seq = u32::try_from(out.len()).unwrap();
        sender.on_packet_sent(Time(350_000), seq, &retransmit);
        receiver
            .on_datagram(
                Time(440_000),
                Time(350_000),
                seq,
                retransmit.flags,
                &retransmit.body,
            )
            .unwrap();
        let feedback = receiver.feedback_datagram(Time(460_000));
        sender
            .on_feedback_datagram(Time(550_000), &feedback)
            .unwrap();
        assert!(
            sender.take_measures().is_empty(),
            "RTX有自己的发送史，不能把已终结的原始frame重开"
        );
    }

    fn probe_permission_endpoints() -> (MediaSender, MediaReceiver, Vec<Outgoing>) {
        let (mut sender, receiver, out) =
            known_total_endpoints_with_bps(Profile::WIRELESS, 2_000_000);
        sender.set_start_probe(true);
        (sender, receiver, out)
    }

    fn report_key_with_one_missing_data_packet(
        sender: &mut MediaSender,
        receiver: &mut MediaReceiver,
        out: &[Outgoing],
    ) -> Vec<Outgoing> {
        for (index, o) in out.iter().enumerate() {
            let seq = u32::try_from(index).unwrap();
            sender.on_packet_sent(Time(112_650), seq, o);
            // 丢一个数据片及全部校验，首报告仍能完整对账但首Key尚不能显示。
            if index != 2 && o.flags & FLAG_PARITY == 0 {
                receiver
                    .on_datagram(
                        Time(203_000 + u64::from(seq) * 250),
                        Time(112_650),
                        seq,
                        o.flags,
                        &o.body,
                    )
                    .unwrap();
            }
        }
        assert_eq!(receiver.stats().decoded, 0);
        let feedback = receiver.feedback_datagram(Time(240_000));
        let (decoded, _, _) = decode_feedback_v2(&feedback).unwrap();
        assert_eq!(
            (decoded.floor, decoded.loss_permille),
            (0, 0),
            "首份统计不能凭空知道整个序号窗口的丢包率"
        );
        let old_rate = sender.rate_bps();
        let resend = sender
            .on_feedback_datagram(Time(340_000), &feedback)
            .unwrap();
        let measures = sender.take_measures();
        assert_eq!(measures.len(), 1);
        assert!(measures[0].lost > 0 && measures[0].arrived >= 3);
        assert!(
            sender.rate_bps() > old_rate,
            "有丢失但有效的逐包容量样本仍必须采纳"
        );
        assert!(sender.key_pending() && !resend.is_empty());
        resend
    }

    fn emit_probe_packets(sender: &mut MediaSender, now: Time, seq: &mut u32) -> usize {
        let mut pacer = crate::pacer::Pacer::new(now);
        for cluster in sender.take_probes() {
            pacer.push_probe(cluster);
        }
        let out = pacer.pop_ready(now, sender.pacing_bps(false));
        let count = out
            .iter()
            .filter(|o| matches!(o.kind, PacketKind::Probe(_)))
            .count();
        for packet in out {
            sender.on_packet_sent(now, *seq, &packet);
            *seq = seq.wrapping_add(1);
        }
        count
    }

    #[test]
    fn a_ready_capacity_sample_does_not_send_probes_before_the_first_key_ack() {
        let (mut sender, mut receiver, out) = probe_permission_endpoints();
        let _resend = report_key_with_one_missing_data_packet(&mut sender, &mut receiver, &out);
        let mut seq = u32::try_from(out.len()).unwrap();
        assert_eq!(
            emit_probe_packets(&mut sender, Time(340_000), &mut seq),
            0,
            "测量就绪不代表允许探测：首Key未确认前不能让真实探测包占链路"
        );
    }

    #[test]
    fn loss_in_the_later_key_ack_cancels_a_probe_that_has_not_been_allowed_to_start() {
        let (mut sender, mut receiver, out) = probe_permission_endpoints();
        let resend = report_key_with_one_missing_data_packet(&mut sender, &mut receiver, &out);
        let mut seq = u32::try_from(out.len()).unwrap();
        // 真实重传补齐首Key；此前丢掉的校验序号使这份真实反馈报告后续丢包。
        for o in &resend {
            sender.on_packet_sent(Time(360_000), seq, o);
            receiver
                .on_datagram(Time(450_000), Time(360_000), seq, o.flags, &o.body)
                .unwrap();
            seq = seq.wrapping_add(1);
        }
        assert_eq!(receiver.stats().decoded, 1);
        let feedback = receiver.feedback_datagram(Time(470_000));
        let (decoded, _, _) = decode_feedback_v2(&feedback).unwrap();
        assert_eq!(decoded.floor, 1);
        assert!(
            decoded.loss_permille >= FEC_FROM_LOSS_PERMILLE,
            "必须是真实序号缺口产生的丢包反馈"
        );
        sender
            .on_feedback_datagram(Time(560_000), &feedback)
            .unwrap();
        assert!(!sender.key_pending());
        assert!(
            !sender.start_probing(),
            "ACK/loss必须先处理，不能提前arm而跳过原有丢包取消保护"
        );
        assert_eq!(emit_probe_packets(&mut sender, Time(560_000), &mut seq), 0);
    }

    #[test]
    fn a_loss_free_complete_key_ack_can_start_a_real_probe_after_the_ack() {
        let (mut sender, mut receiver, out) = probe_permission_endpoints();
        for (index, o) in out.iter().enumerate() {
            let seq = u32::try_from(index).unwrap();
            sender.on_packet_sent(Time(112_650), seq, o);
            receiver
                .on_datagram(
                    Time(203_000 + u64::from(seq) * 250),
                    Time(112_650),
                    seq,
                    o.flags,
                    &o.body,
                )
                .unwrap();
        }
        assert_eq!(receiver.stats().decoded, 1);
        let feedback = receiver.feedback_datagram(Time(240_000));
        let (decoded, _, _) = decode_feedback_v2(&feedback).unwrap();
        assert_eq!((decoded.floor, decoded.loss_permille), (1, 0));
        sender
            .on_feedback_datagram(Time(340_000), &feedback)
            .unwrap();
        assert!(!sender.key_pending());
        assert_eq!(sender.take_measures().len(), 1);
        let mut seq = u32::try_from(out.len()).unwrap();
        assert!(
            emit_probe_packets(&mut sender, Time(340_000), &mut seq) > 0,
            "不能靠禁用启动探测通过保护，已ACK且无损时仍应发真实probe包"
        );
    }

    #[test]
    fn detached_encoder_gives_the_same_packets_and_gets_the_notes() {
        let mut local = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let mut remote = MediaSender::detached(cfg(), Codec::H264);
        let mut encoder = FakeEncoder::default();
        assert_eq!(remote.codec(), Codec::H264);
        assert!(
            remote
                .on_frame(Time::ZERO, &Screen::new(8, 8, 1), true, 0)
                .is_err(),
            "编码器不在这里"
        );
        for (i, color) in [1u32, 2, 3].into_iter().enumerate() {
            let t = Time(u64::try_from(i).unwrap() * 33_000);
            let screen = Screen::new(16, 16, color);
            let a = local.on_frame(t, &screen, true, 10_000).unwrap();
            let job = remote.start_frame(t, 10_000);
            let (encoded, refine) =
                encode_job(&mut encoder, &job, &Frame::rgb(screen.clone()), true).unwrap();
            let b = remote.finish_frame(t, &job, encoded, refine).unwrap();
            assert_eq!(a, b, "两种用法发出的数据报一样");
        }
        // 判定丢失、收到确认：攒着，随下一个任务交给编码器
        let fb = Feedback {
            floor: 3,
            delivered: 0b110,
            queue_delay_us: 0,
            loss_permille: 0,
            recv_bytes_per_s: 0,
        };
        remote.on_feedback(Time(100_000), &fb);
        assert!(remote.wants_frame(), "有丢失要恢复");
        let job = remote.start_frame(Time(110_000), 10_000);
        assert_eq!(
            (job.lost.clone(), job.feedback),
            (vec![3], Some((3, 0b110)))
        );
        let (encoded, refine) = encode_job(
            &mut encoder,
            &job,
            &Frame::rgb(Screen::new(16, 16, 3)),
            false,
        )
        .unwrap();
        assert!(encoded.unwrap().key, "编码器收到了丢失通知，出关键帧");
        assert!(remote
            .finish_frame(Time(110_000), &job, None, refine)
            .unwrap()
            .is_empty());
        assert!(!remote.wants_frame());
    }

    #[test]
    fn full_decoder_queue_does_not_confirm_or_decode_a_broken_chain() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let mut rx = MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
        rx.set_keyframe_grace(true);
        let mut worker = DecodeWorker::new(Box::new(FakeDecoder::default()));
        let frame = |tx: &mut MediaSender, id: u32| {
            tx.on_frame(Time(u64::from(id)), &Screen::new(8, 8, id), true, 0)
                .unwrap()
        };
        let mut seq = 0;
        let mut receive = |rx: &mut MediaReceiver, packets: &[Outgoing], slots: usize| {
            let mut jobs = Vec::new();
            for p in packets {
                seq += 1;
                jobs.extend(
                    rx.on_datagram_deferred_bounded(
                        Time(10),
                        Time::ZERO,
                        seq,
                        p.flags,
                        &p.body,
                        slots.saturating_sub(jobs.len()),
                    )
                    .unwrap()
                    .0,
                );
            }
            jobs
        };
        let first = receive(&mut rx, &frame(&mut tx, 1), 1);
        worker.decode(&first[0]).unwrap();
        // 参考帧晚到，2 和 3 一起就绪，但解码线程只空出一个位置。
        let second = frame(&mut tx, 2);
        let third = frame(&mut tx, 3);
        assert!(receive(&mut rx, &third, 1).is_empty());
        let jobs = receive(&mut rx, &second, 1);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].frame_id, 2);
        worker.decode(&jobs[0]).unwrap();
        // 即使已经有空位，也不能把依赖 3 的帧交给解码器。
        assert!(receive(&mut rx, &frame(&mut tx, 4), 1).is_empty());
        let fb = rx.feedback(Time(11));
        assert!(fb.confirms(2));
        assert!(!fb.confirms(3) && !fb.confirms(4));
        assert_eq!((rx.stats().skipped, rx.stats().bad), (2, 0));
        tx.on_feedback(Time(11), &fb);
        let recovered = receive(&mut rx, &frame(&mut tx, 5), 1);
        assert!(recovered[0].header.key);
        assert_eq!(
            worker
                .decode(&recovered[0])
                .unwrap()
                .unwrap()
                .to_screen()
                .unwrap()
                .pixels()[0],
            5
        );
    }

    #[test]
    fn deferred_decoding_waits_for_a_keyframe_after_a_failure() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let mut rx = MediaReceiver::detached(Time::ZERO, 250_000);
        let mut worker = DecodeWorker::new(Box::new(FakeDecoder::default()));
        assert!(format!("{worker:?}").contains("broken"));
        assert!(rx.screen().is_none());
        let step = |tx: &mut MediaSender, rx: &mut MediaReceiver, color: u32, t: u64| {
            let out = tx
                .on_frame(Time(t), &Screen::new(8, 8, color), true, 0)
                .unwrap();
            let mut jobs = Vec::new();
            for (i, o) in out.iter().enumerate() {
                let seq = u32::try_from(i).unwrap();
                jobs.extend(
                    rx.on_datagram_deferred(Time(t), Time(t), seq, o.flags, &o.body)
                        .unwrap(),
                );
            }
            jobs
        };
        // 关键帧和一个增量帧都派出去了；解码器先解关键帧，再“解失败”增量帧
        let key = step(&mut tx, &mut rx, 1, 0);
        let bad = step(&mut tx, &mut rx, 0x00de_ad00, 1);
        let next = step(&mut tx, &mut rx, 3, 2);
        assert_eq!(
            worker
                .decode(&key[0])
                .unwrap()
                .unwrap()
                .to_screen()
                .unwrap()
                .pixels()[0],
            1
        );
        rx.decode_succeeded();
        assert!(worker.decode(&bad[0]).is_err());
        rx.decode_failed();
        // 接收端知道失败之前已经派出的下一帧：解码线程自己拒绝
        assert!(worker.decode(&next[0]).is_err());
        // 之后的增量帧：接收端不再派
        assert!(step(&mut tx, &mut rx, 4, 3).is_empty());
        assert_eq!((rx.stats().decoded, rx.stats().bad), (1, 1));
        // 一步式接口在没有解码器时报错
        let mut lone = MediaReceiver::detached(Time::ZERO, 250_000);
        let mut fresh = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let out = fresh
            .on_frame(Time::ZERO, &Screen::new(8, 8, 5), true, 0)
            .unwrap();
        let results: Vec<bool> = out
            .iter()
            .map(|o| {
                lone.on_datagram(Time::ZERO, Time::ZERO, 0, o.flags, &o.body)
                    .is_err()
            })
            .collect();
        assert_eq!(results.last(), Some(&true), "收齐时没有解码器可用");
        // 发送端知道丢失之后出关键帧，解码线程恢复
        let fb = rx.feedback(Time(5));
        tx.on_feedback(Time(5), &fb);
        let key = step(&mut tx, &mut rx, 6, 6);
        assert_eq!(
            worker
                .decode(&key[0])
                .unwrap()
                .unwrap()
                .to_screen()
                .unwrap()
                .pixels()[0],
            6
        );
    }

    #[test]
    fn idle_probes_back_off_and_a_result_is_not_taken_after_a_frame() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_idle_probe(true);
        // 还没发过帧：不探
        tx.on_tick(Time(5_000_000));
        assert!(tx.take_probes().is_empty());
        let screen = Screen::new(64, 64, 1);
        assert!(!tx
            .on_frame(Time(0), &screen, true, 10_000)
            .unwrap()
            .is_empty());
        // 停下不到 2 秒不探；2 秒探第一次（按码率的 4 倍发）
        tx.on_tick(Time(1_900_000));
        assert!(tx.take_probes().is_empty());
        tx.on_tick(Time(2_000_000));
        let first = tx.take_probes();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].id, IDLE_PROBE_ID_BASE | 1);
        assert_eq!(
            first[0].target_bps,
            (tx.rate_bps() * IDLE_PROBE_SCALE).min(cfg().max_bps)
        );
        // 结果：测得 320 kbps：frame-v1 不按它改码率（码率只由到达报告定），探测记一次“证实”结论
        let rate = tx.rate_bps();
        tx.observe(
            Time(2_050_000),
            &Feedback::default(),
            Extension {
                train_bytes_per_s: 40_000,
                ..Extension::default()
            },
        );
        assert_eq!(tx.rate_bps(), rate);
        assert_eq!(tx.stats().probes.idle_verdicts, [1, 0, 0, 0]);
        // 间隔翻倍：下一次在 4 秒后，再下一次 8 秒后
        tx.on_tick(Time(5_900_000));
        assert!(tx.take_probes().is_empty());
        tx.on_tick(Time(6_000_000));
        assert_eq!(tx.take_probes().len(), 1);
        tx.on_tick(Time(13_900_000));
        assert!(tx.take_probes().is_empty());
        tx.on_tick(Time(14_000_000));
        assert_eq!(tx.take_probes().len(), 1);
        // 发了帧：从头排；探测之后发过帧，之后的包串速率不算探测结果
        tx.on_frame(Time(14_100_000), &Screen::new(64, 64, 2), true, 10_000)
            .unwrap();
        let rate = tx.rate_bps();
        tx.observe(
            Time(14_200_000),
            &Feedback::default(),
            Extension {
                train_bytes_per_s: 10_000,
                ..Extension::default()
            },
        );
        assert_eq!(tx.rate_bps(), rate);
        tx.on_tick(Time(16_000_000));
        assert!(tx.take_probes().is_empty());
        tx.on_tick(Time(16_100_000));
        assert_eq!(tx.take_probes().len(), 1);
        // 对端不支持：不探
        let mut off = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        off.set_idle_probe(false);
        off.on_frame(Time(0), &screen, true, 10_000).unwrap();
        off.on_tick(Time(5_000_000));
        assert!(off.take_probes().is_empty());
    }

    /// “这一帧还活着”和“要重传”是两个信号：接收端报进度，发送端按进度增加刷新这一帧的存活时间，
    /// 进度标记不当成重传请求；对端是老版本时不发进度。
    #[test]
    fn progress_marks_keep_a_frame_alive_without_asking_for_retransmits() {
        let screen = Screen::new(64, 64, 1);
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_probe_ids(true);
        let key = tx.on_frame(Time(0), &screen, true, 10_000).unwrap();
        assert!(key.len() > 3);
        for (i, o) in key.iter().enumerate() {
            tx.on_packet_sent(Time(0), u32::try_from(i).unwrap(), o);
        }
        // 接收端：到了两片，报进度（新格式）
        let mut rx = MediaReceiver::new(Time::ZERO, 500_000, Box::new(FakeDecoder::default()));
        rx.set_probe_ids(true);
        for (i, o) in key.iter().take(2).enumerate() {
            rx.on_datagram(
                Time(5_000),
                Time(0),
                u32::try_from(i).unwrap(),
                o.flags,
                &o.body,
            )
            .unwrap();
        }
        let fb = rx.feedback_datagram(Time(6_000));
        let ((_, _, list), _) = decode_feedback_ids(&fb).unwrap();
        assert_eq!(
            list,
            vec![(1, PROGRESS | 2)],
            "还没到 10 ms：只有进度，没有重传请求"
        );
        // 发送端：进度不是重传请求，不重传；这一帧的存活时间刷新了
        let again = tx.on_feedback_datagram(Time(300_000), &fb).unwrap();
        assert!(again.is_empty());
        assert_eq!(tx.stats().nack_requests, 0);
        assert_eq!(
            tx.pending_frames().next().map(|f| (f.id, f.active_at())),
            Some((1, Time(300_000)))
        );
        // 同样的进度再报一次（没有新分片到）：不算进展，不刷新
        tx.on_feedback_datagram(Time(400_000), &fb).unwrap();
        assert_eq!(
            tx.pending_frames().next().map(Pending::active_at),
            Some(Time(300_000))
        );
        // 过了 10 ms：进度排在前面，后面是缺的分片（照旧全要）
        let fb = rx.feedback_datagram(Time(20_000));
        let ((_, _, list), _) = decode_feedback_ids(&fb).unwrap();
        assert_eq!(list[0], (1, PROGRESS | 2));
        assert_eq!(
            list.len(),
            1 + key.iter().filter(|o| o.flags & FLAG_PARITY == 0).count() - 2
        );
        assert!(list[1..].iter().all(|(_, frag)| frag & PROGRESS == 0));
        // 对端是老版本：不发进度
        let mut old = MediaReceiver::new(Time::ZERO, 500_000, Box::new(FakeDecoder::default()));
        old.on_datagram(Time(5_000), Time(0), 0, key[0].flags, &key[0].body)
            .unwrap();
        let (_, _, list) = decode_feedback(&old.feedback_datagram(Time(6_000))).unwrap();
        assert!(list.is_empty());
    }

    #[test]
    fn feedback_with_a_tagged_probe_result_round_trips() {
        let fb = Feedback {
            floor: 3,
            delivered: 5,
            queue_delay_us: 7,
            loss_permille: 9,
            recv_bytes_per_s: 11,
        };
        let ext = Extension {
            trend_tenth_ms: -4,
            groups: 6,
            train_bytes_per_s: 8,
        };
        let report = ProbeReport {
            id: RUN_PROBE_ID_BASE | 5,
            bytes_per_s: 123_456,
            packets: 62,
            done: true,
        };
        let many: Vec<(u32, u16)> = (0..MAX_NACKS)
            .map(|i| (9, u16::try_from(i).unwrap()))
            .collect();
        for nacks in [&[][..], &[(1, 2)][..], &[(1, 2), (3, 4)][..], &many[..]] {
            // 没有探测结果：和老格式逐字节相同
            let plain = encode_feedback_ids(&fb, &ext, nacks, None);
            assert_eq!(plain, encode_feedback(&fb, &ext, nacks));
            assert_eq!(
                decode_feedback_ids(&plain).unwrap(),
                ((fb, ext, nacks.to_vec()), None)
            );
            // 有探测结果：最后多 11 字节
            let tagged = encode_feedback_ids(&fb, &ext, nacks, Some(&report));
            assert_eq!(tagged.len(), plain.len() + ProbeReport::LEN);
            assert_eq!(
                decode_feedback_ids(&tagged).unwrap(),
                ((fb, ext, nacks.to_vec()), Some(report))
            );
            // 少一个字节就是坏包
            assert!(decode_feedback_ids(&tagged[..tagged.len() - 1]).is_err());
        }
    }

    /// 静止探测也是每组必有结论：证实、否定、超时（3 秒）、中止（又开始发帧）。
    #[test]
    fn a_numbered_idle_measurement_settles_only_its_group_without_second_rate_update() {
        for (strong, expected) in [(true, [1, 0, 0, 0]), (false, [0, 1, 0, 0])] {
            let mut tx = MediaSender::detached(cfg(), Codec::H264);
            tx.set_idle_probe(true);
            tx.set_reports(true);
            let job = tx.start_frame(Time::ZERO, 50_000);
            tx.finish_frame(
                Time::ZERO,
                &job,
                Some(ownership_key_payload(450, (64, 64))),
                false,
            )
            .unwrap();
            tx.on_tick(Time(IDLE_PROBE_FIRST_US));
            let group = tx.take_probes().pop().unwrap();
            let rate = tx.rate_bps();
            let measurement = if strong {
                group.target_bps
            } else {
                group.target_bps / 2
            };
            let report = |tx: &mut MediaSender, id| {
                tx.apply_network(
                    Time(IDLE_PROBE_FIRST_US + 70_000),
                    Effects {
                        notes: Vec::new(),
                        probes: vec![(id, measurement)],
                    },
                )
            };
            report(&mut tx, group.id + 1);
            assert_eq!(tx.stats().probes.idle_verdicts, [0; 4]);
            report(&mut tx, group.id);
            report(&mut tx, group.id);
            assert_eq!(tx.stats().probes.idle_verdicts, expected);
            assert_eq!(tx.rate_bps(), rate);
            tx.on_tick(Time(IDLE_PROBE_FIRST_US + IDLE_PROBE_TIMEOUT_US));
            assert_eq!(tx.stats().probes.idle_verdicts, expected);
        }
    }

    #[test]
    fn every_idle_probe_ends_with_a_verdict() {
        let train = |bps: u64| Extension {
            train_bytes_per_s: u32::try_from(bps / 8).unwrap(),
            ..Extension::default()
        };
        let screen = Screen::new(64, 64, 1);
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_idle_probe(true);
        tx.on_frame(Time(0), &screen, true, 10_000).unwrap();
        // 第一组（2 秒）：测得的容量够，证实
        tx.on_tick(Time(2_000_000));
        assert_eq!(tx.take_probes().len(), 1);
        tx.observe(Time(2_050_000), &Feedback::default(), train(3_000_000));
        // 第二组（6 秒）：3 秒没有结果，超时；之后迟到的包串速率不当成探测结果
        tx.on_tick(Time(6_000_000));
        assert_eq!(tx.take_probes().len(), 1);
        tx.on_tick(Time(8_975_000));
        assert_eq!(tx.stats().probes.idle_verdicts, [1, 0, 0, 0]);
        tx.on_tick(Time(9_000_000));
        assert_eq!(tx.stats().probes.idle_verdicts, [1, 0, 1, 0]);
        // 超时之后才到的结果照旧认（行为和没有时限时一样），但不再算一次结论
        tx.observe(Time(9_100_000), &Feedback::default(), train(3_000_000));
        assert_eq!(tx.stats().probes.idle_verdicts, [1, 0, 1, 0]);
        // 第三组（14 秒）：结果没回来就又开始发帧，中止
        tx.on_tick(Time(14_000_000));
        assert_eq!(tx.take_probes().len(), 1);
        tx.on_frame(Time(14_100_000), &Screen::new(64, 64, 2), true, 10_000)
            .unwrap();
        // 第四组：测得的容量再小也只是证实（frame-v1 不按静止探测的结果改码率，所以没有“否定”）
        tx.on_tick(Time(16_100_000));
        assert_eq!(tx.take_probes().len(), 1);
        tx.observe(Time(16_150_000), &Feedback::default(), train(320_000));
        let p = tx.stats().probes;
        assert_eq!(p.idle_sent, 4);
        assert_eq!(p.idle_verdicts, [2, 0, 1, 1]);
        let events = tx.take_events().join("\n");
        for text in [
            "静止探测结论 证实：测得 3000 kbps，链路没有明显变差，码率不变",
            "静止探测结论 超时：到时间没有结果",
            "静止探测（已按超时下过结论）之后：测得 3000 kbps",
            "静止探测结论 中止：又开始发帧了，结果不用",
        ] {
            assert!(events.contains(text), "{text}\n{events}");
        }
    }

    /// 起步有时间上限：第一个关键帧 2 秒还没确认就不探了。
    #[test]
    fn startup_ends_after_two_seconds_without_the_first_keyframe() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_start_probe(true);
        tx.on_tick(Time(100_000));
        tx.on_frame(Time(100_000), &Screen::new(64, 64, 1), true, 10_000)
            .unwrap();
        tx.on_tick(Time(2_075_000));
        assert!(tx.start_probing());
        tx.on_tick(Time(2_100_000));
        assert!(!tx.start_probing());
        assert!(tx.take_probes().is_empty());
    }

    #[test]
    fn probe_bytes_are_counted_by_kind() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let probe = |id: u32| Outgoing {
            flags: FLAG_PADDING,
            body: vec![0u8; 1_000],
            kind: PacketKind::Probe(id),
            fragment: None,
        };
        let size = u64::try_from(1_000 + HEADER_LEN).unwrap();
        tx.on_packet_sent(Time(0), 0, &probe(START_PROBE_ID_BASE | 1));
        tx.on_packet_sent(Time(0), 1, &probe(IDLE_PROBE_ID_BASE | 1));
        tx.on_packet_sent(Time(0), 2, &probe(IDLE_PROBE_ID_BASE | 2));
        for seq in 3..6 {
            tx.on_packet_sent(Time(0), seq, &probe(RUN_PROBE_ID_BASE | 1));
        }
        let p = tx.stats().probes;
        assert_eq!(
            (p.start_bytes, p.idle_bytes, p.run_bytes),
            (size, 2 * size, 3 * size)
        );
        assert_eq!(p.bytes(), 6 * size);
        let mut total = p;
        total.run_sent = 2;
        total.run_verdicts = [1, 0, 1, 0];
        total.merge(&total.clone());
        assert_eq!(total.bytes(), 12 * size);
        assert_eq!((total.run_sent, total.run_verdicts), (4, [2, 0, 2, 0]));
        let line = total.line(1_000_000);
        assert!(
            line.starts_with(&format!(
                "探测流量 {} B（起步 {}、静止 {}、运行中 {}），占全部流量 1.22%；运行中探测发出 4 轮（核实 0、周期 0），\
                 结论：证实 2、否定 0、超时 2、中止 0；静止探测 0 组",
                12 * size,
                2 * size,
                4 * size,
                6 * size
            )),
            "{line}"
        );
    }

    /// 起步探测：有一帧证明链路是起步码率的 2 倍才探；按 4 倍逐组往上探，探不上去就停，容量定为测得的值
    /// （frame-v1 的码率是容量的 70%，见 [`crate::framecc::UTIL_PERMILLE`]）。
    #[test]
    fn the_start_probe_climbs_until_the_link_saturates_after_a_fast_frame() {
        let train = |bps: u64| Extension {
            train_bytes_per_s: u32::try_from(bps / 8).unwrap(),
            ..Extension::default()
        };
        let screen = Screen::new(64, 64, 1);
        // 第一帧测得链路至少是起步码率的 `times` 倍
        let begin = |times: u64| {
            let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
            tx.set_start_probe(true);
            assert!(tx.start_probing());
            assert!(tx.due(Time(0)), "第一幅画面照常出");
            tx.on_tick(Time(0));
            assert!(tx.take_probes().is_empty(), "帧证明链路够宽之前不探");
            tx.on_frame(Time(0), &screen, true, 10_000).unwrap();
            tx.on_feedback(
                Time(1_000),
                &Feedback {
                    floor: 1,
                    delivered: 1,
                    ..Feedback::default()
                },
            );
            let start = tx.rate_bps();
            tx.probe_on_candidate(Time(10_000), start * times);
            tx
        };
        let mut tx = begin(2);
        let start = tx.rate_bps();
        // 第一组：码率的 4 倍，匀速发 30 ms
        let first = tx.take_probes();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].target_bps, start * START_PROBE_FIRST_SCALE);
        assert_eq!(first[0].id, START_PROBE_ID_BASE | 1);
        let bytes = first[0].target_bps * START_PROBE_SPAN_US / 8_000_000;
        assert_eq!(
            first[0].packets,
            u32::try_from(bytes / 1200)
                .unwrap()
                .max(START_PROBE_MIN_PACKETS)
        );
        // 老的反馈格式：探的时候不出新帧（包串速率分不清探测组和帧）；到达报告按组号测，帧照常出
        // （40 ms：离上一帧过了一个帧间隔，只剩探测在挡）
        assert!(!tx.due(Time(40_000)));
        tx.set_reports(true);
        assert!(tx.due(Time(40_000)));
        tx.set_reports(false);
        // 达到目标：按结果的 2 倍接着探
        let reach = first[0].target_bps;
        tx.observe(Time(60_000), &Feedback::default(), train(reach));
        let second = tx.take_probes();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].target_bps, 2 * reach);
        // 上一组收尾的结果晚到（不比上一组目标高、这一组的结果还不可能回来）：不下结论
        tx.observe(Time(70_000), &Feedback::default(), train(reach - 100_000));
        assert!(tx.start_probing());
        assert!(tx.take_probes().is_empty());
        // 这一组的结果：只到目标的 62%（不到七成）→ 探完，容量定为测得的值，又可以出帧了
        let got = 2 * reach * 62 / 100;
        tx.observe(Time(150_000), &Feedback::default(), train(got));
        assert!(!tx.start_probing());
        assert!(tx.take_probes().is_empty());
        assert_eq!(tx.rate_bps(), got * 7 / 10, "码率是测得容量的 70%");
        assert!(tx.due(Time(150_000)));
        assert!(tx
            .take_events()
            .iter()
            .any(|e| e.contains("起步探测") && e.contains(&format!("{} kbps", got / 1000))));
        // 结果比上一组目标高：一定是这一组的，马上算；比这一组目标还高的（帧的包串）按目标算
        let mut quick = begin(2);
        quick.observe(Time(40_000), &Feedback::default(), train(reach));
        quick.take_probes();
        quick.observe(Time(50_000), &Feedback::default(), train(got));
        assert!(!quick.start_probing());
        assert_eq!(quick.rate_bps(), got * 7 / 10);
        let mut capped = begin(2);
        capped.observe(Time(40_000), &Feedback::default(), train(reach));
        let target = capped.take_probes()[0].target_bps;
        capped.observe(Time(500_000), &Feedback::default(), train(target * 10));
        assert!(capped.take_probes()[0].target_bps <= cfg().max_bps);
        // 1 秒还没探完：按测到的定；什么都没测到：码率不动，写明
        // 一直没有结果：这一组的结果该回来的时候（往返 + 30 ms + 25 ms + 估计器结算前的 30 ms + 20 ms）就结束，码率不动，写明
        let mut slow = begin(2);
        slow.on_tick(Time(60_000));
        assert!(slow.start_probing());
        slow.on_tick(Time(150_000));
        assert!(!slow.start_probing());
        assert_eq!(slow.rate_bps(), start);
        assert!(slow.take_events().iter().any(|e| e.contains("没测到结果")));
        // 结果一直在来、一直达标（每组都按结果的 2 倍接着探）：最多 1 秒
        let mut long = begin(2);
        let mut t = 10_000;
        while long.start_probing() && t < 2_000_000 {
            t += 20_000;
            let target = long.take_probes().first().map(|c| c.target_bps);
            if let Some(target) = target {
                long.observe(Time(t), &Feedback::default(), train(target.min(2_000_000)));
            }
            long.on_tick(Time(t));
        }
        assert!(t <= 1_100_000, "{t}");
        // 上一组收尾的结果晚到、这一组再没有结果：到时间按这一轮收到的判（不干等到 1 秒）
        let mut late = begin(2);
        late.observe(Time(40_000), &Feedback::default(), train(reach));
        let target = late.take_probes()[0].target_bps;
        late.observe(Time(50_000), &Feedback::default(), train(reach - 100_000));
        assert!(late.start_probing());
        late.on_tick(Time(40_000 + 120_000));
        let round_kbps = (reach - 100_000) / 1000;
        assert!(
            !late.start_probing(),
            "目标 {target}，这一轮最高 {round_kbps} kbps 不到七成"
        );
        assert_eq!(
            late.rate_bps(),
            reach * 7 / 10,
            "容量按最高的一次结果（第一组达标的）"
        );
        // 帧只证明链路和起步码率差不多宽（窄带）：不探（等到 2 秒）
        let mut narrow = begin(1);
        assert!(narrow.take_probes().is_empty());
        narrow.on_tick(Time(START_PROBE_WAIT_MAX_US));
        assert!(!narrow.start_probing());
        assert!(narrow.take_probes().is_empty());
        assert!(narrow
            .take_events()
            .iter()
            .any(|e| e.contains("不做起步探测")));
        // 开头的反馈有明显丢包：不探
        let mut lossy = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        lossy.set_start_probe(true);
        lossy.on_frame(Time(0), &screen, true, 10_000).unwrap();
        let loss = Feedback {
            loss_permille: 50,
            ..Feedback::default()
        };
        lossy.observe(Time(5_000), &loss, Extension::default());
        assert!(!lossy.start_probing());
        assert!(lossy.take_events().iter().any(|e| e.contains("有丢包")));
        // 对端不支持：不探
        let mut off = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        off.set_start_probe(false);
        assert!(!off.start_probing());
    }

    #[test]
    fn expired_capacity_must_not_suppress_the_first_new_rate_sample() {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        let mut job = tx.start_frame(Time(1_000), 51_000);
        let changed = Hint::unpack(&mut [0x80, 24]);
        let same = Hint::unpack(&mut [0x81, 24]);
        assert_eq!(job.frame_input(false, changed), FrameInput::Changed);
        for expired in [false, true] {
            job.rate_stale = expired;
            assert_eq!(job.frame_input(false, same), FrameInput::Other);
            assert_eq!(job.frame_input(false, None), FrameInput::Other);
            assert_eq!(job.frame_input(true, changed), FrameInput::Other);
        }
        assert_eq!(
            job.frame_input(false, changed),
            FrameInput::ChangedAfterExpiry
        );
    }

    #[test]
    fn the_rate_goes_stale_after_a_quiet_spell() {
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        // 还没被证实过（会话开头）：不算过期
        assert!(!tx.start_frame(Time(0), 0).rate_stale);
        assert!(!tx.start_frame(Time(5_000_000), 0).rate_stale);
        // 送达速率只有估计的一成：不算证实
        let rate = u32::try_from(tx.rate_bps() / 8).unwrap();
        let fb = |recv| Feedback {
            recv_bytes_per_s: recv,
            ..Feedback::default()
        };
        tx.on_feedback(Time(5_100_000), &fb(rate / 10));
        assert!(!tx.start_frame(Time(9_000_000), 0).rate_stale);
        // 送达速率到了估计的一半：证实；之后 2 秒内还新鲜，超过就过期
        tx.on_feedback(Time(9_100_000), &fb(rate));
        assert!(!tx.start_frame(Time(11_000_000), 0).rate_stale);
        assert!(tx.start_frame(Time(11_200_000), 0).rate_stale);
        // 包串测到速率也算证实
        tx.observe(
            Time(11_300_000),
            &fb(0),
            Extension {
                train_bytes_per_s: 100_000,
                ..Extension::default()
            },
        );
        assert!(!tx.start_frame(Time(11_400_000), 0).rate_stale);
    }

    /// R6：每帧预算按实际出帧的间隔摊码率（照 WebRTC 按实测的输入帧率），帧率上限的间隔是下限、1/15 秒是上限；
    /// 交给编码器的码率不跟着预算放大。
    #[test]
    fn the_budget_follows_the_actual_frame_pace() {
        let fresh = MediaSender::detached(cfg(), Codec::H264).frame_budget();
        let cap_us = 1_000_000 / u64::from(cfg().fps);
        // 每隔 `gap_us` 出一帧（每帧都真的发出去），跑 `n` 帧，返回最后一帧的任务
        let run = |gap_us: u64, n: u64| {
            let mut tx = MediaSender::detached(cfg(), Codec::H264);
            let mut encoder = FakeEncoder::default();
            let frame = Frame::rgb(Screen::new(16, 16, 1));
            let mut last = None;
            for i in 0..n {
                let now = Time(i * gap_us);
                let job = tx.start_frame(now, 50_000);
                let (encoded, refine) = encode_job(&mut encoder, &job, &frame, true).unwrap();
                assert!(encoded.is_some());
                tx.finish_frame(now, &job, encoded, refine).unwrap();
                last = Some(job);
            }
            last.unwrap()
        };
        // 预算是原来的多少（千分比）
        let ratio = |job: &FrameJob| job.budget * 1000 / fresh;
        // 按帧率上限出帧：和原来逐字节相同
        let steady = run(cap_us, 30);
        assert_eq!(steady.budget, fresh);
        assert_eq!(steady.interval_us, cap_us);
        // 每秒 24 帧（帧率上限 30）：预算按 41.7 ms 摊，是原来的 1.25 倍
        let slow = run(41_667, 40);
        assert!((1240..=1260).contains(&ratio(&slow)), "{}", ratio(&slow));
        // 帧来得很稀：最多按 1/15 秒摊（原来的 2 倍）
        let sparse = run(500_000, 40);
        assert_eq!(sparse.interval_us, budget::BUDGET_MAX_INTERVAL_US);
        let sparse_ratio = ratio(&sparse);
        assert!((1990..=2010).contains(&sparse_ratio), "{sparse_ratio}");
        // 交给编码器的码率三种情况都一样：按帧率上限摊的预算乘回帧率
        let bps = u64::try_from(fresh).unwrap() * 8 * u64::from(cfg().fps);
        for job in [&steady, &slow, &sparse] {
            assert_eq!(job.rate_bps, bps);
        }
        // 平滑：一次长间隔只把间隔往上拉四分之一
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        let mut encoder = FakeEncoder::default();
        let frame = Frame::rgb(Screen::new(16, 16, 1));
        let job = tx.start_frame(Time::ZERO, 50_000);
        let (encoded, refine) = encode_job(&mut encoder, &job, &frame, true).unwrap();
        tx.finish_frame(Time::ZERO, &job, encoded, refine).unwrap();
        let job = tx.start_frame(Time(1_000_000), 50_000);
        assert_eq!(
            job.interval_us,
            cap_us + (budget::BUDGET_MAX_INTERVAL_US - cap_us).div_ceil(4),
            "{job:?}"
        );
        // 没发出去的帧（编码器说不用发）不算：下一帧的间隔还从上一个发出去的帧算
        tx.finish_frame(Time(1_000_000), &job, None, false).unwrap();
        let again = tx.start_frame(Time(1_000_000 + cap_us), 50_000);
        assert_eq!(again.interval_us, job.interval_us);
    }

    #[test]
    fn long_haul_job_discounts_only_the_extra_fec_before_reserving_queue_time() {
        let mut tx = MediaSender::detached(
            SenderConfig {
                profile: Profile::LONG_HAUL,
                ..cfg()
            },
            Codec::H264,
        );
        tx.on_feedback(
            Time(1),
            &Feedback {
                queue_delay_us: 50_000,
                loss_permille: 250,
                recv_bytes_per_s: 87_500,
                ..Feedback::default()
            },
        );
        // 700 kbps / 30 fps → 2916 B → 额外纠错 80‰ 后 2700 → 画像 2025 → 排队 506。
        let job = tx.start_frame(Time(2), 180_000);
        assert_eq!((job.link_bps, job.interval_us), (700_000, 33_333));
        assert_eq!((job.budget, job.rate_bps), (506, 121_440));
        assert!(!tx.start_frame(Time(2_000_001), 180_000).rate_stale);
        assert!(tx.start_frame(Time(2_000_002), 180_000).rate_stale);
    }

    #[test]
    fn budget_shrinks_as_the_queue_grows() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let full = tx.frame_budget();
        assert!(full > 0);
        let fb = |q| Feedback {
            floor: 0,
            delivered: 0,
            queue_delay_us: q,
            loss_permille: 0,
            recv_bytes_per_s: 0,
        };
        tx.on_feedback(Time(1), &fb(25_000));
        let half = tx.frame_budget();
        assert!(half < full && half > full / 3, "{full} {half}");
        tx.on_feedback(Time(2), &fb(200_000));
        assert!(
            tx.frame_budget() >= tx.frame_budget().min(full / 4),
            "最少保留四分之一"
        );
        assert!(tx.frame_budget() < half);
    }

    /// 带到达报告的反馈格式（发送端用网络控制器时）：反馈、重传请求、到达报告原样来回，坏数据报被拒绝。
    #[test]
    fn feedback_with_an_arrival_report_round_trips_and_rejects_garbage() {
        let fb = Feedback {
            floor: 9,
            delivered: 5,
            queue_delay_us: 3_000,
            loss_permille: 12,
            recv_bytes_per_s: 700_000,
        };
        let report = ArrivalReport {
            base_seq: 100,
            arrivals: vec![
                Some(Time(5_000)),
                None,
                Some(Time(5_250)),
                Some(Time(9_000)),
            ],
        };
        let nacks = [(7u32, 1u16), (7, 2)];
        let buf = encode_feedback_v2(&fb, &nacks, Some(&report));
        let (f, n, r) = decode_feedback_v2(&buf).unwrap();
        assert_eq!((f, n, r), (fb, nacks.to_vec(), Some(report)));
        // 没有报告（接收端还没收到过包）：最后一个字节是 0，解出来是 None
        let buf = encode_feedback_v2(&fb, &[], None);
        assert_eq!(buf.last(), Some(&0));
        assert_eq!(decode_feedback_v2(&buf).unwrap(), (fb, vec![], None));
        // 重传请求最多编 MAX_NACKS 个，多的丢掉
        let many: Vec<(u32, u16)> = (0..u32::try_from(MAX_NACKS).unwrap() + 5)
            .map(|i| (i, 0))
            .collect();
        let (_, n, _) = decode_feedback_v2(&encode_feedback_v2(&fb, &many, None)).unwrap();
        assert_eq!(n.len(), MAX_NACKS);
        // 伪造：声称有比上限还多的重传请求
        let mut forged = encode_feedback_v2(&fb, &[], None);
        forged[Feedback::LEN] = u8::try_from(MAX_NACKS + 1).unwrap();
        assert!(matches!(
            decode_feedback_v2(&forged),
            Err(Error::TooManyItems { .. })
        ));
        // 截断、多余的尾巴
        assert!(decode_feedback_v2(&buf[..3]).is_err());
        assert!(decode_feedback_v2(&buf[..buf.len() - 1]).is_err());
        let mut long = buf;
        long.push(0);
        assert!(
            decode_feedback_v2(&long).is_err(),
            "多出来的字节不能悄悄吞掉"
        );
    }

    /// 到达报告走通整条链：发送端记发送历史 → 接收端记到达 → 反馈带报告 → 发送端对账交给网络控制器。
    #[test]
    fn arrival_reports_flow_from_the_receiver_to_the_sender() {
        let mut tx = MediaSender::new(
            SenderConfig {
                estimator: EstimatorKind::FrameV1,
                ..cfg()
            },
            Box::new(FakeEncoder::default()),
        );
        let mut rx = MediaReceiver::new(Time::ZERO, 250_000, Box::new(FakeDecoder::default()));
        assert!(!tx.reports());
        tx.set_reports(true);
        rx.set_reports(true);
        assert!(tx.reports());
        assert_eq!(tx.estimator(), "frame-v1");
        let mut seq = 0u32;
        let mut last_fb = Vec::new();
        for i in 0..40u32 {
            let t = Time(u64::from(i) * 33_000);
            let out = tx
                .on_frame(t, &Screen::new(32, 32, i + 1), true, 10_000)
                .unwrap();
            for o in &out {
                tx.on_packet_sent(t, seq, o);
                rx.on_datagram(t.plus(20_000), t, seq, o.flags, &o.body)
                    .unwrap();
                seq += 1;
            }
            tx.on_tick(t);
            last_fb = rx.feedback_datagram(t.plus(25_000));
            let resend = tx.on_feedback_datagram(t.plus(45_000), &last_fb).unwrap();
            assert!(resend.is_empty(), "什么都没丢，不用重传");
        }
        assert_eq!(rx.stats().decoded, 40);
        assert_eq!(tx.stats().frames, 40);
        // 反馈里确实带着报告，报的是最近收到的包
        let (_, _, report) = decode_feedback_v2(&last_fb).unwrap();
        let report = report.expect("接收端收到过包，反馈里应当有报告");
        assert!(!report.arrivals.is_empty());
        assert!(report.arrivals.iter().all(Option::is_some), "没丢包");
        // 发送端的码率控制收到了对账后的报告：状态行里有 frame-v1 的容量，码率没有掉到底线
        let line = tx.controller_line().unwrap();
        assert!(line.contains("frame-v1 容量"), "{line}");
        // frame-v1 的码率是容量的 70%：容量没有往下掉
        let rate = tx.rate_bps();
        assert!(
            rate >= cfg().start_bps * crate::framecc::UTIL_PERMILLE / 1000,
            "{rate}"
        );
        // 会话开头没有应用受限那么久：没有要发的探测
        assert!(tx.take_probes().is_empty());
        // 坏反馈被拒绝，不影响后面的
        assert!(tx
            .on_feedback_datagram(Time(2_000_000), &[1, 2, 3])
            .is_err());
    }

    // 05604 滚动时，补齐前一帧的最后一片同时释放两张图。相邻位移要消费两张，
    // 但显示和计时只能消费最后一张。每次都核对解码器此刻的像素，避免复用最后一张。
    #[test]
    fn one_datagram_preserves_decode_order_but_only_shows_the_last_output() {
        let mut tx = MediaSender::new(
            SenderConfig {
                max_payload: 40,
                ..cfg()
            },
            Box::new(FakeEncoder::default()),
        );
        tx.set_profile(Profile {
            fec_permille: 0,
            ..Profile::STABLE
        });
        let mut rx = MediaReceiver::new(Time::ZERO, 1_000_000, Box::new(FakeDecoder::default()));
        rx.set_keyframe_grace(true);
        let t = Time(1_000);
        let mut encode = |color| tx.on_frame(t, &Screen::new(8, 8, color), true, 0).unwrap();
        let key = encode(1);
        let first = encode(2);
        let next = encode(3);
        let mut decoded = Vec::new();
        let mut displayed = Vec::new();
        let stream = key
            .iter()
            .chain(first.iter().skip(1))
            .chain(&next)
            .chain(first.first());
        for (seq, packet) in stream.enumerate() {
            let seq = u32::try_from(seq).unwrap();
            let shown = rx
                .on_datagram_observed(t, t, seq, packet.flags, &packet.body, |id, _, _, rgb| {
                    decoded.push((id, rgb.pixels()[0]));
                })
                .unwrap();
            if let Some(frame) = shown {
                displayed.push(frame.frame_id);
            }
        }
        assert_eq!(rx.stats().decoded, 3);
        assert_eq!(displayed, [1, 3]);
        assert_eq!(decoded, [(1, 1), (2, 2), (3, 3)]);
    }

    /// 一个数据报让好几帧一起能解（参考帧补齐了，等它的帧跟着交出）时，前一帧解失败，后面接在它后面的帧
    /// 不交给解码器（解码器会因为参考帧不对而出错），算跳过，发送端据此补关键帧。
    #[test]
    fn a_failed_decode_skips_the_frames_that_were_already_waiting_behind_it() {
        let mut tx = MediaSender::new(
            SenderConfig {
                max_payload: 40,
                ..cfg()
            },
            Box::new(FakeEncoder::default()),
        );
        tx.set_profile(Profile {
            fec_permille: 0,
            ..Profile::STABLE
        });
        let mut rx = MediaReceiver::new(Time::ZERO, 1_000_000, Box::new(FakeDecoder::default()));
        rx.set_keyframe_grace(true);
        let mut seq = 0u32;
        let mut give = |rx: &mut MediaReceiver, t: Time, o: &Outgoing| {
            seq += 1;
            rx.on_datagram(t, t, seq, o.flags, &o.body)
                .unwrap()
                .map(|s| s.frame_id)
        };
        let t = Time(1_000);
        let key = tx.on_frame(t, &Screen::new(8, 8, 1), true, 0).unwrap();
        assert_eq!(
            key.iter().filter_map(|o| give(&mut rx, t, o)).last(),
            Some(1)
        );
        // 第 2 帧（解码器会报错）有好几个分片，先丢掉第一个；第 3 帧整帧到齐，但要等第 2 帧
        let bad = tx
            .on_frame(t, &Screen::new(8, 8, 0x00de_ad00), true, 0)
            .unwrap();
        assert!(bad.len() >= 2, "第 2 帧要有好几个分片：{}", bad.len());
        let next = tx.on_frame(t, &Screen::new(8, 8, 3), true, 0).unwrap();
        for o in bad.iter().skip(1) {
            assert_eq!(give(&mut rx, t, o), None);
        }
        for o in &next {
            assert_eq!(give(&mut rx, t, o), None, "第 2 帧没齐，第 3 帧不能先解");
        }
        assert_eq!(rx.stats().bad, 0);
        // 第 2 帧最后一个分片到了：它解失败，第 3 帧跟着跳过，什么都不显示
        assert_eq!(give(&mut rx, t, &bad[0]), None);
        assert_eq!(rx.stats().bad, 1, "第 2 帧解码失败");
        assert_eq!(rx.stats().skipped, 1, "第 3 帧跟着跳过");
        assert_eq!(rx.stats().decoded, 1, "只有第 1 帧显示过");
        // 反馈里只有第 1 帧送达（位 0 是 floor 那一帧，往后依次是更早的帧），发送端据此补关键帧
        let fb = rx.feedback(t.plus(1));
        assert_eq!(fb.floor, 3);
        assert_eq!(fb.delivered & 0b111, 0b100);
    }

    /// 编码器：第 1、3 帧是关键帧，别的是增量帧；记下通知它丢了哪些帧。
    #[derive(Debug, Default)]
    struct KeyOnOddFrames {
        encoded: u32,
        lost: Arc<Mutex<Vec<u32>>>,
    }

    impl VideoEncoder for KeyOnOddFrames {
        fn codec(&self) -> Codec {
            Codec::H264
        }
        fn encode(
            &mut self,
            _id: u32,
            s: &Screen,
            _changed: bool,
            _budget: usize,
        ) -> Result<Option<EncodedFrame>, Error> {
            self.encoded += 1;
            let key = self.encoded % 2 == 1;
            let header = FrameHeader {
                codec: Codec::H264,
                key,
                width: s.width(),
                height: s.height(),
            };
            Ok(Some(EncodedFrame {
                payload: header.frame(&[7u8; 10]),
                key,
                qp: None,
            }))
        }
        fn on_feedback(&mut self, _floor: u32, _mask: u32) {}
        fn on_lost(&mut self, frame_id: u32) {
            self.lost.lock().unwrap().push(frame_id);
        }
        fn wants_refine(&self) -> bool {
            false
        }
    }

    /// 最近一个关键帧之前的帧丢了没关系（接收端从那个关键帧开始就能解）：不算丢，不通知编码器、不补关键帧。
    #[test]
    fn frames_before_the_latest_keyframe_are_not_counted_as_lost() {
        let lost = Arc::new(Mutex::new(Vec::new()));
        let encoder = KeyOnOddFrames {
            lost: lost.clone(),
            ..KeyOnOddFrames::default()
        };
        let mut tx = MediaSender::new(cfg(), Box::new(encoder));
        for i in 0..3u32 {
            let t = Time(u64::from(i) * 10_000);
            let out = tx
                .on_frame(t, &Screen::new(16, 16, i), true, 10_000)
                .unwrap();
            assert!(!out.is_empty());
        }
        assert_eq!(tx.stats().keyframes, 2, "第 1、3 帧是关键帧");
        // 三帧都一直没有反馈：都超时。第 1、2 帧在第 3 帧（关键帧）之前，只有第 3 帧算丢
        tx.expire_unacked(Time(60_000_000));
        assert_eq!(tx.stats().lost, 1);
        assert_eq!(*lost.lock().unwrap(), vec![3]);
    }

    /// 节奏器里的包还要不要发：帧还没有定论就要；送到了（或接收端已经放弃）就不发；探测的填充包不属于哪一帧，照发。
    #[test]
    fn a_queued_packet_is_dropped_once_its_frame_has_a_verdict() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        let mut rx = MediaReceiver::new(Time::ZERO, 100_000, Box::new(FakeDecoder::default()));
        let t = Time(1_000);
        let out = tx
            .on_frame(t, &Screen::new(16, 16, 1), true, 10_000)
            .unwrap();
        let first = out.first().unwrap().clone();
        assert_eq!(first.fragment.map(|(frame, _)| frame), Some(1));
        assert!(tx.wanted(&first), "第 1 帧还没确认");
        deliver(&mut rx, t, &out, |_| false);
        let fb = rx.feedback(t.plus(1));
        tx.on_feedback(t.plus(1), &fb);
        assert!(!tx.wanted(&first), "第 1 帧送到了，排队的包不用发了");
        let padding = Outgoing {
            fragment: None,
            ..first
        };
        assert!(tx.wanted(&padding), "探测的填充包不属于哪一帧");
    }

    /// 发送端把码率估计交给估计器、画像交给估计器：换画像、报名字都要转给它。
    #[test]
    fn the_sender_reports_the_estimator_name_and_hands_it_the_profile() {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        assert_eq!(tx.estimator(), "frame-v1");
        assert_eq!(tx.profile_name(), Profile::STABLE.name);
        tx.set_profile(Profile::WIRELESS);
        assert_eq!(tx.profile_name(), Profile::WIRELESS.name);
    }
}
