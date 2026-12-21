//! 软件编码（openh264）的逐帧 QP 控制：编码器缓冲约一帧（`docs/research/L-framework.md` T6）。
//!
//! 为什么不用 openh264 自己的码控（2026-11 对照源码和实测）：
//! - 屏幕内容模式下第一帧关键帧的 QP 按每像素比特查表（720p 低码率固定 34，最高 37），不跟目标码率，
//!   720p 桌面关键帧 92 KB，340 kbps 的链路上要 2 秒多。
//! - P 帧的基准 QP 被夹在 `[iMinQp, iMinQp]`（`WelRcPictureInitScc`），只在“场景大变 + 缓冲满”时才往上加；
//!   粗编一帧之后码控的缓冲状态里没有那一帧，下一帧按 QP 12 把整幅画面重编一遍（实测 46.8 KB）。
//! - 运行中改 QP 范围要重建编码器（必出关键帧）。
//!
//! 所以软件编码关掉 openh264 的码控（`RC_OFF_MODE`），每帧由这里定 QP（`iDLayerQp` 运行中可改、不重建）：
//! - **关键帧**：按“每百万像素多少字节”的估计和“大约每 7 个 QP 大小减半”，取装得进时限的最低 QP
//!   （大帧规则，照 Chromium 远程桌面 `ShouldDropQualityForLargeFrame`：发不完就粗编，之后补清晰）。
//! - **画面在变**：按上一帧实际大小和目标比，大了快加（每帧最多 +10，外部码控分配未降时首次超支最多 +3）、小了慢减（每帧最多 −2），
//!   和“一帧缓冲”的码控一样（Sunshine 的 NVENC/FFmpeg 路径 `vbvBufferSize = 码率 / 帧率`）。
//! - **静止后第一帧变化**：按变化面积估计这一帧多大（整屏变化约等于关键帧的 0.8），和关键帧一样装进时限
//!   （Chromium 按“更新面积”判断大帧）。不知道面积时用上一次画面在变时的 QP，不用补清晰补到的低 QP
//!   （否则整屏切换按 QP 12 编，实测 49 KB；高熵内容甚至超出 openh264 的码流缓冲、编码失败）。
//! - **画面停下（补清晰）**：每帧把 QP 降一点，降多少按估计让这一帧的补充量不超过一帧的预算，一直补到最小 QP
//!   （Chromium：补到量化值最小为止）；但降一步的量超过链路约 200 ms 能传的（大帧时限的 2 倍）就停：窄带上
//!   低 QP 降一步就是几十 KB，传几秒，用户一动新画面就排在它后面。

/// 最小 QP：补清晰补到这里为止（再小几乎看不出区别，白费流量）。
/// openh264 每层固定 QP 的默认值（`SVC_QUALITY_BASE_QP`）：新开的编码器第一帧就是按它编的。
/// 放在这里而不是 `soft`：仿真的假后端照 openh264 的属性时也要它，手机端不带 `soft` 时也编得过。
pub const DEFAULT_LAYER_QP: u8 = 26;
pub const MIN_QP: u8 = 12;
/// 最大 QP。
pub const MAX_QP: u8 = 51;
/// 估计大小时的基准 QP：实测 720p 办公桌面关键帧在 QP 34 时约 100 KB / 百万像素。
const BASE_QP: u8 = 34;
/// 关键帧大小的初始估计（QP 34 时每百万像素多少字节）：实测 720p 桌面 92.5 KB（0.92 百万像素），
/// 和 Chromium 远程桌面的 `kEstimatedBytesPerMegapixel`（100 KB）一致。
pub const KEY_BYTES_PER_MEGAPIXEL: u64 = 100_000;
/// QP 每减 1 帧大约变大多少（千分比）：实测 QP 34→51 大小约每 7 个 QP 减半，2^(1/7) ≈ 1.104。
const QP_STEP_PERMILLE: u64 = 1104;
/// 画面在变时 QP 每帧最多加多少、减多少。
const MAX_UP: i32 = 10;
/// 宽带、连上以后（见 [`QpControl::set_cap`]）变化帧每帧最多升几个 QP：照 Chrome `H264RateController`
/// （`media/gpu/h264_rate_controller.cc:797-807`，上限 max(上一帧 + 3, …)）。一下升 10 会出锯齿：一帧超了预算就糊一大截。
const CAPPED_MAX_UP: i32 = 3;
/// 宽带、连上以后变化帧和关键帧的 QP 上限：产品负责人 11-30 定的规则“只有刚连上可以先糊后清楚，连上以后滚动、
/// 切换、刷新不能先糊”。11-30 日志（Mac 2880×1800）里看着清楚的帧 QP 25–29，出方块的 39–42；Chrome 桌面的上限是 35
/// （`mf_video_encoder_util.h:119`）。30 是初值，按用户实测的日志标定。
pub const WIDE_MAX_QP: u8 = 30;
const MAX_DOWN: i32 = 2;
/// 关键帧最低 QP：再低关键帧大得不成比例，清晰度靠之后补。
const KEY_MIN_QP: u8 = 22;
/// 整幅画面都变了的增量帧大约是同 QP 关键帧的多少（千分比）：实测整屏切换的增量帧是关键帧的
/// 0.68–0.86（QP 34–51），取 0.8。
const CHANGE_OF_KEY_PERMILLE: u64 = 800;
/// 画面变了这么多（千分比）以上算整屏变化（编出来远超时限时重编成关键帧，见 [`QpControl::overshoot_qp`]）。
pub const LARGE_CHANGE_PERMILLE: u64 = 500;
/// 整屏变化编出来超过大帧时限这么多倍就重编（见 [`QpControl::overshoot_qp`]）。
const OVERSHOOT_TIMES: u64 = 2;
/// 补清晰时一帧的补充量最多是预算的几倍：1 倍，补清晰正好用满链路；再多会占满在途上限，画面一动新帧就得排在补清晰的帧后面。
const REFINE_BUDGET_FACTOR: u64 = 1;
/// 补清晰降一个 QP 的估计补充量超过大帧时限的这么多倍就不再降（停在当前清晰度）。
/// 以前预算再小也“至少降 1”：QP 越低降一步越贵（整幅画面重编，降一步约多出关键帧的十分之一），窄带上
/// 一帧补清晰编出 35–40 KB（107–161 kbps 的链路要传两三秒，2026-11 微软轨迹实测），这时用户一动，新画面就排在它后面。
pub const REFINE_STEP_KEY_TIMES: u64 = 2;

/// 这一帧是哪种。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 关键帧。
    Key,
    /// 画面变了的增量帧。
    Change,
    /// 画面没变、补清晰的增量帧。
    Refine,
}

/// 编完的一帧在画面上编了哪些地方（给 [`QpControl::on_frame`] 更新 QP 表）。抽样点见
/// [`crate::content::AreaSampler`]（每 16 像素一个点，约每个宏块一个）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coded<'a> {
    /// 整幅都是新编的（关键帧、尺寸变了）：每个抽样点的细节量。
    Whole(&'a [u32]),
    /// 增量帧：每个抽样点变了没有，和它们的细节量（一一对应）。
    Changed(&'a [bool], &'a [u32]),
    /// 画面没变（补清晰）。
    Unchanged,
    /// 不知道（没抽样：硬件编码）：QP 表作废，按整幅画面估计。
    Unknown,
}

/// QP 表：画面各处上一次按什么 QP 编的，每个抽样点一格，带着它的细节量。补清晰、变化帧里静止的部分按它估计
/// “降到 QP q 要多编多少”：只有比 q 粗的地方要重编。
///
/// 没有它时按“整幅画面都在当前 QP”估计。窄带上画面大部分早就补清楚了，只有刚变过的一块是粗的，这样估计比实际大
/// 好几倍（1 Mbps 的微软轨迹 ms-02651：补清晰的帧估 13–16 KB，实际 0.7–3 KB），降一步就被
/// [`REFINE_STEP_KEY_TIMES`] 拦住，停在 QP 26–48，停下后一直不清晰。反过来，没变的地方比这一帧粗时增量帧也会
/// 顺带重编它们（openh264 固定 QP 时静止宏块的残差不为零就编），按整幅估计看不出来哪里粗。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QpMap {
    /// 每个抽样点上一次编的 QP。
    qp: Vec<u8>,
    /// 每个抽样点的细节量（帧的大小大致按细节分布，和变化面积按细节加权同一个道理）。
    detail: Vec<u32>,
}

impl QpMap {
    /// 编完一帧（QP `qp`）：新编的点记成 `qp`；没变的点比 `qp` 粗的跟着重编成 `qp`，比它细的不动。
    fn commit(&mut self, coded: Coded<'_>, qp: u8) {
        match coded {
            Coded::Changed(changed, detail)
                if changed.len() == self.qp.len() && detail.len() == self.qp.len() =>
            {
                for ((q, c), (d, new)) in self
                    .qp
                    .iter_mut()
                    .zip(changed)
                    .zip(self.detail.iter_mut().zip(detail))
                {
                    *q = if *c { qp } else { (*q).min(qp) };
                    *d = *new;
                }
            }
            // 点数和表对不上（尺寸刚变、表还是空的）：这一帧当整幅新编
            Coded::Whole(detail) | Coded::Changed(_, detail) => {
                self.qp = vec![qp; detail.len()];
                self.detail = detail.to_vec();
            }
            Coded::Unchanged => {
                for q in &mut self.qp {
                    *q = (*q).min(qp);
                }
            }
            Coded::Unknown => {
                self.qp.clear();
                self.detail.clear();
            }
        }
    }

    /// 画面上最粗的地方的 QP（表是空的为 `None`）。
    fn top(&self) -> Option<u8> {
        self.qp.iter().copied().max()
    }

    /// 静止的部分（`changed` 里没变的点；`None` 为全部）按上一次编的 QP 分桶的细节量。表是空的、或者点数对不上为 `None`。
    fn statics(&self, changed: Option<&[bool]>) -> Option<Statics> {
        if self.qp.is_empty() || changed.is_some_and(|c| c.len() != self.qp.len()) {
            return None;
        }
        let mut st = Statics {
            weight: [0; QP_SLOTS],
            total: 0,
        };
        for (i, (q, d)) in self.qp.iter().zip(&self.detail).enumerate() {
            let d = u64::from(*d);
            st.total = st.total.saturating_add(d);
            if changed.and_then(|c| c.get(i)).copied().unwrap_or(false) {
                continue;
            }
            if let Some(w) = st.weight.get_mut(usize::from(*q)) {
                *w = w.saturating_add(d);
            }
        }
        Some(st)
    }
}

/// QP 的取值个数（0 到 [`MAX_QP`]）。
const QP_SLOTS: usize = 52;

/// 画面静止的部分按上一次编的 QP 分桶：`weight[q]` 是 QP 为 q 的静止抽样点的细节量之和，`total` 是整幅画面的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Statics {
    weight: [u64; QP_SLOTS],
    total: u64,
}

impl Statics {
    /// 静止部分里最粗的 QP（没有静止的部分为 [`MIN_QP`]：没有可补的）。
    fn top(&self) -> u8 {
        self.weight
            .iter()
            .rposition(|w| *w > 0)
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(MIN_QP)
    }

    /// 静止部分降到 QP `q` 大约要多编多少字节：比 q 粗的点从它的 QP 补到 q，补充量按整幅关键帧在两个 QP 下的
    /// 大小差（`key_at`）、按细节分摊。全部点都在同一个 QP `now` 时等于 `key_at(q) − key_at(now)`（原来的均匀估计）。
    fn more(&self, q: u8, key_at: impl Fn(u8) -> u64) -> u64 {
        let at_q = key_at(q);
        let sum = self
            .weight
            .iter()
            .enumerate()
            .skip(usize::from(q).saturating_add(1))
            .filter(|(_, w)| **w > 0)
            .fold(0u64, |acc, (s, w)| {
                let s = u8::try_from(s).unwrap_or(MAX_QP);
                acc.saturating_add(w.saturating_mul(at_q.saturating_sub(key_at(s))))
            });
        sum / self.total.max(1)
    }
}

/// 开编时的路径排队。上一帧只在交付编码结果时更新，空编、等待或暂缓不参与。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Queue {
    Unknown,
    Unreported,
    Below,
    /// 已启用办公运动策略，且没有正在重组的更早参考帧。
    OfficeBelow,
    Recovering,
    Full(Pressure),
}

impl Queue {
    pub(crate) fn low_change(office_motion: bool, partial: bool) -> Self {
        if office_motion && !partial {
            Self::OfficeBelow
        } else {
            Self::Below
        }
    }
}

/// 旧校验只影响上一帧变化后的调粗。连续细化只问同样的发送成本是否付得起。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pressure {
    Ordinary,
    PriorParity,
    CannotRepeat,
    PriorInput(u64),
}

/// 只在输入后的首个细化，或其费用获准后又只收到更早校验时沿用同一基准。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefineBase {
    Independent,
    Input(u64),
    Carried(u64),
}

impl RefineBase {
    fn input(self, prior_parity: bool) -> Option<u64> {
        match self {
            Self::Input(n) => Some(n),
            Self::Carried(n) => prior_parity.then_some(n),
            Self::Independent => None,
        }
    }
}

/// 外部码控交给软件编码器的净媒体码率。帧率可以改变，单帧字节数不能代替码率。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Allocation {
    pub size: (u16, u16),
    pub bps: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overrun {
    First { allocation: Allocation, target: u64 },
    Continued,
}

/// 只影响下一次开编。单步进展是已经获准的最低开销，额外细化的偏差另记。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Previous {
    Reset,
    Change {
        bytes: u64,
        qp: u8,
        first_target: Option<u64>,
        spare: u64,
        overrun: Option<Overrun>,
    },
    Refine,
    QueuedRefine {
        bytes: u64,
        extra: u64,
        limited: bool,
        base: RefineBase,
    },
}

/// 一次开编的只读输入。试算本身不能改变上一帧的记录。
#[derive(Clone, Copy)]
pub(crate) struct Budget {
    pub target: u64,
    pub key_allowed: u64,
    pub queue: Queue,
    pub external: Option<Allocation>,
}

/// 逐帧 QP 控制。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QpControl {
    /// 当前画面大致的 QP（上一帧用的）。
    qp: Option<u8>,
    /// 关键帧大小的估计（QP 34 时每百万像素多少字节），每出一个关键帧更新。
    key_density: u64,
    /// 上一次画面在变时用的 QP。
    change_qp: Option<u8>,
    max_qp: u8,
    /// 变化帧、关键帧的 QP 上限（宽带、连上以后才有，见 [`Self::set_cap`]）。
    cap: Option<u8>,
    /// 画面各处上一次按什么 QP 编的（见 [`QpMap`]）。
    map: QpMap,
    /// 画面停下了（见 [`Self::on_still`]），之后还没编过帧。
    stopped: bool,
    previous: Previous,
    /// 补清晰一帧最多补多少字节（见 [`Self::set_refine_step`]）。
    refine_step: Option<u64>,
}

impl Default for QpControl {
    fn default() -> Self {
        Self::new(MAX_QP)
    }
}

/// `bytes` 在 QP `from` 时的大小，换算到 QP `to` 时大约多大（每 7 个 QP 减半）。
fn rescale(bytes: u64, from: u8, to: u8) -> u64 {
    let mut b = bytes;
    if to < from {
        for _ in to..from {
            b = b.saturating_mul(QP_STEP_PERMILLE) / 1000;
        }
    } else {
        for _ in from..to {
            b = b.saturating_mul(1000) / QP_STEP_PERMILLE;
        }
    }
    b
}

/// 先按常规预算试算。在启动期持续变化时，只用实测的临时余量减少极粗的
/// 量化。QP 42 是试验上限（比宽带稳态高 12 级），预算不足时优先守住时限。
/// 这是上一帧模型的预测，不是硬编码输出大小的保证。
pub(crate) fn startup_change(q: u8, target: u64, available: u64) -> u8 {
    const STARTUP_MAX: u8 = WIDE_MAX_QP + 12;
    if q <= STARTUP_MAX || target == 0 || target >= available {
        return q;
    }
    (STARTUP_MAX..q)
        .find(|&finer| rescale(target, q, finer) <= available)
        .unwrap_or(q)
}

/// 同一次试算的中间值。只保留标量，不带图像、抽样点或 QP 表。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Choice {
    pub source: &'static str,
    pub candidate: u8,
    pub qp: u8,
    pub step: Option<Step>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Step {
    pub top: u8,
    pub floor: u8,
    pub limit: Option<u64>,
    pub last_bytes: Option<u64>,
    // 降到 floor 实际接受的累计增量。最后一次试算可能被拒绝。
    pub accepted_bytes: Option<u64>,
    pub stop: &'static str,
}

impl QpControl {
    /// 只把实际交付过的同源帧长度交给本次发送预算定价。
    pub(crate) fn full_queue(
        &self,
        prior_parity: bool,
        covers_growth: impl FnOnce(u64, u64) -> bool,
        can_repeat: impl FnOnce(u64) -> bool,
    ) -> Queue {
        let pressure = match self.previous {
            Previous::QueuedRefine { base, bytes, .. } => match base.input(prior_parity) {
                Some(input) if covers_growth(input, bytes) => Pressure::PriorInput(input),
                Some(_) | None => {
                    if can_repeat(bytes) {
                        Pressure::Ordinary
                    } else {
                        Pressure::CannotRepeat
                    }
                }
            },
            Previous::Change { .. } if prior_parity => Pressure::PriorParity,
            Previous::Reset | Previous::Refine | Previous::Change { .. } => Pressure::Ordinary,
        };
        Queue::Full(pressure)
    }

    /// 连续排满时，裸码流已用尽两拍，或上次超支且保护后的成本无法重复，只准基础单步。
    /// 没有到达样本时只计上次额外细化的超支，实测排队回落后解除约束。
    fn refine_allowance(&self, target: u64, queue: Queue) -> u64 {
        let budget = target.saturating_mul(REFINE_BUDGET_FACTOR);
        let Previous::QueuedRefine {
            bytes,
            extra,
            limited,
            ..
        } = self.previous
        else {
            return budget;
        };
        let charge = match queue {
            // 输入已结清，细化相对输入的新增开销在净额度内。沿用输入的排队不能再给这次细化记一笔超支。
            Queue::Full(Pressure::PriorInput(_)) => 0,
            Queue::Full(pressure)
                if bytes / 2 >= budget
                    || (bytes > budget && (limited || pressure == Pressure::CannotRepeat)) =>
            {
                budget
            }
            // 更早的参考仍在组帧。低排队样本可放行单步，但还不能证明最近的单步已经送完。
            Queue::Recovering if limited => budget,
            Queue::Unreported => extra,
            Queue::Unknown
            | Queue::Below
            | Queue::OfficeBelow
            | Queue::Recovering
            | Queue::Full(_) => 0,
        };
        budget.saturating_sub(charge)
    }

    /// 只按实编结果结算，试算、轮询、等待均不消耗首次超支的机会。
    fn change_overrun(&self, bytes: u64, budget: Budget) -> Option<Overrun> {
        let allocation = budget.external?;
        if bytes <= budget.target {
            return None;
        }
        if !self.stopped
            && matches!(
                self.previous,
                Previous::Change {
                    overrun: Some(_),
                    ..
                }
            )
        {
            return Some(Overrun::Continued);
        }
        Some(Overrun::First {
            allocation,
            target: budget.target,
        })
    }

    fn committed(&self, kind: Kind, bytes: u64, qp: u8, budget: Budget) -> Previous {
        match (kind, budget.queue) {
            (Kind::Change, queue) => Previous::Change {
                bytes,
                qp,
                overrun: self.change_overrun(bytes, budget),
                // 只留上一个低排队变化帧的实付差额，不跨帧累积。
                spare: if queue == Queue::OfficeBelow && self.cap.is_some() {
                    budget.target.saturating_sub(bytes)
                } else {
                    0
                },
                first_target: (matches!(queue, Queue::Below | Queue::OfficeBelow)
                    && matches!(
                        self.previous,
                        Previous::Refine | Previous::QueuedRefine { .. }
                    ))
                .then_some(budget.target),
            },
            (Kind::Refine, Queue::Full(_) | Queue::Recovering) => {
                self.queued_refine(bytes, qp, budget)
            }
            (Kind::Refine, _) => Previous::Refine,
            (Kind::Key, _) => Previous::Reset,
        }
    }

    fn queued_refine(&self, bytes: u64, qp: u8, budget: Budget) -> Previous {
        let limited = self.refine_allowance(budget.target, budget.queue) == 0;
        let allowance = budget.target.saturating_mul(REFINE_BUDGET_FACTOR);
        // 恢复期只带走仍然超额的受限单步。确认排空或单步已装下即可结清。
        if budget.queue == Queue::Recovering && (!limited || bytes <= allowance) {
            return Previous::Refine;
        }
        let extra = if self.qp.is_some_and(|top| top.saturating_sub(qp) > 1) {
            bytes.saturating_sub(allowance)
        } else {
            0
        };
        Previous::QueuedRefine {
            bytes,
            extra,
            limited,
            base: match self.previous {
                Previous::Change { bytes: input, .. } => RefineBase::Input(input),
                Previous::Reset | Previous::Refine | Previous::QueuedRefine { .. } => {
                    if let Queue::Full(Pressure::PriorInput(input)) = budget.queue {
                        RefineBase::Carried(input)
                    } else {
                        RefineBase::Independent
                    }
                }
            },
        }
    }

    fn limit_change(&self, budget: Budget, first_target: Option<u64>) -> bool {
        // 旧校验引起的排队只有同时压低目标时才可能放大调粗幅度。
        if self.cap.is_some()
            || (first_target.is_some_and(|before| budget.target < before)
                && budget.queue == Queue::Full(Pressure::PriorParity))
        {
            return true;
        }
        // 连续变化时，单个大帧不一定代表后续各帧的成本。只缓升一次；
        // 码率或单帧分配下调时，立即按正常幅度响应。
        let Previous::Change {
            overrun: Some(Overrun::First { allocation, target }),
            ..
        } = self.previous
        else {
            return false;
        };
        budget.target >= target
            && budget
                .external
                .is_some_and(|now| now.size == allocation.size && now.bps >= allocation.bps)
    }

    /// 创建，QP 不超过 `max_qp`（夹在 [`MIN_QP`, `MAX_QP`]）。
    #[must_use]
    pub fn new(max_qp: u8) -> Self {
        Self {
            qp: None,
            key_density: KEY_BYTES_PER_MEGAPIXEL,
            change_qp: None,
            max_qp: max_qp.clamp(MIN_QP, MAX_QP),
            cap: None,
            map: QpMap::default(),
            stopped: false,
            previous: Previous::Reset,
            refine_step: None,
        }
    }

    /// 同一次开编同时替换变化帧上限与细化单步，不能从上一帧继承其中一项。
    pub(crate) fn set_limits(&mut self, cap: Option<u8>, refine_step: Option<u64>) {
        self.cap = cap;
        self.refine_step = refine_step;
    }

    /// 设变化帧、关键帧的 QP 上限（`None` 不限）：有上限时变化帧每帧最多升 [`CAPPED_MAX_UP`]，
    /// 宁可帧大一点、晚几十毫秒也不出方块。补清晰的帧不受影响（它们本来就往下补）。
    pub fn set_cap(&mut self, cap: Option<u8>) {
        self.set_limits(cap, self.refine_step);
    }

    /// 设补清晰一帧最多补多少字节（`None`：按大帧时限的 [`REFINE_STEP_KEY_TIMES`] 倍）。编码器按链路码率给
    /// “链路约 200 ms 传得完的量”：大帧时限按编码码率算，编码码率扣过安全余量、纠错和排队，只有链路的七成左右，
    /// 按它限的话补清晰实际只能占链路 70 ms，窄带上停在 QP 30 多补不下去（R6 之后微软轨迹清晰的阶段 3.4 → 2.7）。
    pub fn set_refine_step(&mut self, bytes: Option<u64>) {
        self.set_limits(self.cap, bytes);
    }

    /// 画面确认停下之后的第一帧变化（编码器在编它之前调，和开始补清晰同一个判断）：按“静止后第一帧变化”估计，
    /// 不再按停下前最后一帧变化的大小推。停了这么久，再变的多半是别处（切换窗口、弹出对话框），链路也可能变了。
    /// 补清晰的帧本来就会让下一帧走这条路；停下之前 QP 已经到底、没有补清晰的帧时要靠这里。
    /// 反例（#70）：打字时 QP 降到 12，静止时链路 20 → 2 Mbps，切换窗口那帧按“连续变化”推出 QP 12，
    /// 面积保护最多提到 [`KEY_MIN_QP`]，编出 146 KB，等了 813 ms。
    pub fn on_still(&mut self) {
        self.stopped = true;
    }

    /// QP `q` 在上限之内（没有上限时总是）。
    #[must_use]
    pub fn allows(&self, q: u8) -> bool {
        self.cap.is_none_or(|c| q <= c)
    }

    /// 上次开编隔得久，但采集仍在连续变化。历史字节仍能表明超支方向，
    /// 不足以预测合并后这一帧的大小，所以只试探一级，不能突破任何 QP 上限。
    pub(crate) fn delayed_change(&self, planned: u8, budget: u64) -> Option<(u8, u64)> {
        let Previous::Change { bytes, qp, .. } = self.previous else {
            return None;
        };
        if !self.stopped || planned != qp || budget == 0 || bytes <= budget {
            return None;
        }
        let next = self.capped(Kind::Change, qp.saturating_add(1).min(self.max_qp));
        (next > planned).then_some((next, bytes))
    }

    /// 按上限夹一下（补清晰的帧不夹）。
    #[must_use]
    pub fn capped(&self, kind: Kind, q: u8) -> u8 {
        match (kind, self.cap) {
            (Kind::Key | Kind::Change, Some(c)) => q.min(c),
            (Kind::Key | Kind::Change | Kind::Refine, _) => q,
        }
    }

    /// 当前画面的 QP（还没编过为 `None`）。
    #[must_use]
    pub const fn qp(&self) -> Option<u8> {
        self.qp
    }

    /// 画面上最粗的地方的 QP（补清晰从这里往下补）：有 QP 表时按表，没有时（硬件编码不抽样）按上一帧。还没编过为 `None`。
    #[must_use]
    pub fn top(&self) -> Option<u8> {
        self.map.top().or(self.qp)
    }

    /// 补清晰补完了没有（最粗的地方也到了最小 QP）。
    #[must_use]
    pub fn converged(&self) -> bool {
        self.top().is_some_and(|q| q <= MIN_QP)
    }

    /// `pixels` 个像素的关键帧在 QP `qp` 时估计多大。
    #[must_use]
    pub fn key_bytes(&self, pixels: u64, qp: u8) -> u64 {
        rescale(
            self.key_density.saturating_mul(pixels) / 1_000_000,
            BASE_QP,
            qp,
        )
    }

    /// 装得进 `allowed` 字节的最低 QP（不低于 `floor`）：`bytes_at(q)` 估计 QP 为 q 时多大。
    fn fit(&self, floor: u8, allowed: u64, bytes_at: impl Fn(u8) -> u64) -> u8 {
        let mut q = floor.max(MIN_QP);
        while q < self.max_qp && bytes_at(q) > allowed.max(1) {
            q += 1;
        }
        q
    }

    /// 往下补清晰，按预算 `budget` 字节一帧能补到多少。`step_cap` 为 `Some` 时（补清晰的帧）至少降 1——除非降一步的
    /// 补充量就超过它（链路一次装不下这么大的一帧，停在原处）；为 `None` 时（变化帧顺带重编静止的部分）只降到预算
    /// 装得下的地方，一步也装不下就不降。补充量：有 QP 表（`statics`）时只算比目标粗的静止部分，从其中最粗的
    /// 地方往下补；没有时当整幅画面都在 `now`，补充量是“整幅画面从 now 到 q 多出来的大小”。
    fn refine_floor(
        &self,
        now: u8,
        budget: u64,
        pixels: u64,
        step_cap: Option<u64>,
        statics: Option<&Statics>,
    ) -> Step {
        let key_at = |q| self.key_bytes(pixels, q);
        let top = statics.map_or(now, Statics::top);
        let more_at = |q: u8| match statics {
            Some(st) => st.more(q, key_at),
            None => key_at(q).saturating_sub(key_at(now)),
        };
        let mut step = Step {
            top,
            floor: top,
            limit: step_cap,
            last_bytes: None,
            accepted_bytes: None,
            stop: "minimum",
        };
        while step.floor > MIN_QP {
            let q = step.floor;
            let more = more_at(q - 1);
            step.last_bytes = Some(more);
            // 补清晰的第一步：链路装得下就降，预算不够也降（下一帧接着用预算）
            let free = step_cap.is_some_and(|cap| q == top && more <= cap);
            if step_cap.is_some_and(|cap| more > cap) {
                step.stop = "cap";
                break;
            }
            if more > budget && !free {
                step.stop = "budget";
                break;
            }
            step.floor -= 1;
            step.accepted_bytes = Some(more);
            if more > budget {
                step.stop = "first_over_budget";
                break;
            }
        }
        step
    }

    /// 这一帧用的 QP。`target` 是这一帧的目标字节数；`key_allowed` 是大帧最多多大（大帧规则的时限
    /// 按目标码率换算的字节数）；`pixels` 是画面像素数；`changed_permille` 是画面变了多少（千分比，不知道为
    /// `None`）；`changed` 是这一帧变了的抽样点（和 [`Coded::Changed`] 同一套点，`None` 表示没有变的点或者不知道）。
    #[must_use]
    pub fn next(
        &self,
        kind: Kind,
        target: u64,
        key_allowed: u64,
        pixels: u64,
        changed_permille: Option<u64>,
        changed: Option<&[bool]>,
    ) -> u8 {
        self.choose(
            kind,
            Budget {
                target,
                key_allowed,
                queue: Queue::Unknown,
                external: None,
            },
            pixels,
            changed_permille,
            changed,
        )
        .qp
    }

    /// 连续变化沿用实编字节，限制相邻两次开编的调节幅度。
    fn adjust_change(&self, bytes: u64, q: u8, first_target: Option<u64>, budget: Budget) -> u8 {
        let target = budget.target;
        let mut delta = 0i32;
        let mut b = bytes.max(1);
        let max_up = if self.limit_change(budget, first_target) {
            CAPPED_MAX_UP
        } else {
            MAX_UP
        };
        while b > target && delta < max_up {
            b = b.saturating_mul(1000) / QP_STEP_PERMILLE;
            delta += 1;
        }
        while b.saturating_mul(QP_STEP_PERMILLE) / 1000 <= target && delta > -MAX_DOWN {
            b = b.saturating_mul(QP_STEP_PERMILLE) / 1000;
            delta -= 1;
        }
        let q = i32::from(q) + delta;
        u8::try_from(q.clamp(i32::from(MIN_QP), i32::from(self.max_qp))).unwrap_or(self.max_qp)
    }

    // 变化的这块区域整个换成新内容（不能靠运动补偿）时，QP 为 q 估计多大
    fn renewed(&self, pixels: u64, area: u64, q: u8) -> u64 {
        self.key_bytes(pixels, q)
            .saturating_mul(area.min(1000))
            .saturating_mul(CHANGE_OF_KEY_PERMILLE)
            / 1_000_000
    }

    fn change_candidate(
        &self,
        budget: Budget,
        pixels: u64,
        changed_permille: Option<u64>,
    ) -> (u8, &'static str) {
        let key_allowed = budget.key_allowed;
        let source;
        let now = self.qp.unwrap_or(BASE_QP);
        let q = match self.previous {
            // 上一帧也是在变的增量帧（中间没停过）：按它的实际大小和目标比修正
            Previous::Change {
                bytes,
                qp: q,
                first_target,
                ..
            } if !self.stopped => {
                source = "previous";
                let q = self.adjust_change(bytes, q, first_target, budget);
                // 降到 KEY_MIN_QP 以下时：这块区域突然整个换掉（拖动窗口之后马上切换窗口）也要装得进
                // 大帧时限，最多提到 KEY_MIN_QP。不按面积估计一直在变的帧：滚动、视频靠运动补偿，
                // 比按面积估计的小得多（实测窄带上逐帧按面积估计，视频和拖动之后的画面明显更糊）
                match changed_permille {
                    Some(area) if q < KEY_MIN_QP => q.max(
                        self.fit(MIN_QP, key_allowed, |x| self.renewed(pixels, area, x))
                            .min(KEY_MIN_QP),
                    ),
                    Some(_) | None => q,
                }
            }
            // 静止后第一帧变化：按变化面积估计大小，装进大帧时限（大面积和关键帧一样不低于 KEY_MIN_QP：
            // 高熵画面按 QP 12 整屏编会超出 openh264 的码流缓冲）；不知道面积时用上一次在变时的 QP
            Previous::Reset
            | Previous::Change { .. }
            | Previous::Refine
            | Previous::QueuedRefine { .. } => match changed_permille {
                Some(area) => {
                    source = "area";
                    self.fit(
                        if area >= LARGE_CHANGE_PERMILLE {
                            KEY_MIN_QP
                        } else {
                            MIN_QP
                        },
                        key_allowed,
                        |x| self.renewed(pixels, area, x),
                    )
                }
                None => {
                    source = "history";
                    self.change_qp.unwrap_or(now).max(now)
                }
            },
        };
        (q, source)
    }

    // 持续变化时，每帧剩余的字节可能很多，却始终不够把静止区域补一级。
    // 只在普通预算一步都补不动时，合用相邻两帧的额度。先按上帧实发量
    // 折算变化区域的开销，再看静止区域能否降一级，合计仍要装进大帧时限。
    fn use_change_spare(
        &self,
        budget: Budget,
        candidate: u8,
        pixels: u64,
        area: u64,
        step: &mut Step,
    ) {
        let Previous::Change {
            bytes, qp, spare, ..
        } = self.previous
        else {
            return;
        };
        if self.stopped
            || self.cap.is_none()
            || budget.queue != Queue::OfficeBelow
            || spare == 0
            || candidate >= qp
            || step.top != qp
            || step.floor != qp
        {
            return;
        }
        let Some(more) = step.last_bytes else {
            return;
        };
        let available = budget
            .target
            .saturating_add(spare.min(budget.target))
            .min(budget.key_allowed);
        let motion = rescale(bytes, qp, qp - 1);
        // 运动补偿失效时，变化区域整块重编和静止区域补一级也要合计装得下。
        let renewed = self.renewed(pixels, area, qp - 1);
        if more <= available.saturating_sub(motion)
            && more <= budget.key_allowed.saturating_sub(renewed)
        {
            step.floor -= 1;
            step.accepted_bytes = Some(more);
            step.stop = "change_spare";
        }
    }

    pub(crate) fn choose(
        &self,
        kind: Kind,
        mut budget: Budget,
        pixels: u64,
        changed_permille: Option<u64>,
        changed: Option<&[bool]>,
    ) -> Choice {
        budget.target = budget.target.max(1);
        let Budget {
            target,
            key_allowed,
            queue,
            ..
        } = budget;
        let statics = self.map.statics(changed);
        let source;
        let mut step = None;
        let candidate = match kind {
            Kind::Key => {
                source = "key";
                self.fit(KEY_MIN_QP, key_allowed, |q| self.key_bytes(pixels, q))
            }
            Kind::Change => {
                let now = self.qp.unwrap_or(BASE_QP);
                let (q, origin) = self.change_candidate(budget, pixels, changed_permille);
                source = origin;
                // 比当前画面的 QP 低：静止的部分也会跟着重编（等于补清晰），只能低到预算补得动的程度。不像补清晰的帧
                // 那样“至少降 1”：以前这里也至少降 1，打字时 QP 一路往下推到画面的 QP 以下，每次都把整幅静止画面重编细
                // 一级，1 Mbps 上一个字 15–30 KB（预算 3–10 KB），冻结（微软轨迹 1ed9306e2831ab8d，2026-12-04）
                let mut floor = self.refine_floor(now, target, pixels, None, statics.as_ref());
                if let (Some(_), Some(_), Some(area @ 1..LARGE_CHANGE_PERMILLE)) =
                    (changed, statics, changed_permille)
                {
                    self.use_change_spare(budget, q, pixels, area, &mut floor);
                }
                step = Some(floor);
                q
            }
            Kind::Refine => {
                source = "refine";
                let floor = self.refine_floor(
                    self.qp.unwrap_or(BASE_QP),
                    self.refine_allowance(target, queue),
                    pixels,
                    Some(
                        self.refine_step
                            .unwrap_or_else(|| key_allowed.saturating_mul(REFINE_STEP_KEY_TIMES)),
                    ),
                    statics.as_ref(),
                );
                step = Some(floor);
                floor.floor
            }
        };
        let qp = step.map_or(candidate, |s| candidate.max(s.floor));
        Choice {
            source,
            candidate,
            step,
            qp: self.capped(kind, qp.clamp(MIN_QP, self.max_qp)),
        }
    }

    /// 一帧整屏变化编出来 `bytes` 字节（用的 QP 是 `qp`），超过大帧时限 `allowed` 的 [`OVERSHOOT_TIMES`] 倍时，
    /// 按它的实际大小推算装得进时限的 QP（不低于关键帧的下限）；不用重编（没超，或者 QP 已经到顶）时为 `None`。
    /// 照 libvpx 屏幕内容实时模式（`vp9_encodedframe_overshoot`）：场景切换超出太多，用更高的 QP 重编这一帧。
    #[must_use]
    pub fn overshoot_qp(&self, bytes: u64, qp: u8, allowed: u64) -> Option<u8> {
        if bytes <= allowed.saturating_mul(OVERSHOOT_TIMES) || qp >= self.max_qp {
            return None;
        }
        Some(
            self.fit(KEY_MIN_QP.max(qp.saturating_add(1)), allowed, |q| {
                rescale(bytes, qp, q)
            }),
        )
    }

    /// 编完一帧：`bytes` 字节、用的 QP `qp`、`pixels` 个像素，编了画面的哪些地方（`coded`，更新 QP 表）。
    pub fn on_frame(&mut self, kind: Kind, bytes: u64, qp: u8, pixels: u64, coded: Coded<'_>) {
        self.commit_frame(
            kind,
            bytes,
            qp,
            pixels,
            coded,
            Budget {
                target: bytes,
                key_allowed: bytes,
                queue: Queue::Unknown,
                external: None,
            },
        );
    }

    pub(crate) fn commit_frame(
        &mut self,
        kind: Kind,
        bytes: u64,
        qp: u8,
        pixels: u64,
        coded: Coded<'_>,
        budget: Budget,
    ) {
        self.previous = self.committed(kind, bytes, qp, budget);
        self.map.commit(coded, qp);
        if kind == Kind::Key {
            // 换算回 QP 34 的“每百万像素多少字节”，下一个关键帧按它估计
            let density = bytes.saturating_mul(1_000_000) / pixels.max(1);
            self.key_density = rescale(density, qp, BASE_QP).max(1);
        }
        // 补清晰的帧不会把画面变糊：补完的画面质量取两者的好的那个
        self.qp = Some(match (kind, self.qp) {
            (Kind::Refine, Some(now)) => now.min(qp),
            _ => qp,
        });
        if kind == Kind::Change {
            self.change_qp = Some(qp);
        }
        self.stopped = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P720: u64 = 1280 * 720;

    #[test]
    fn continuous_change_prices_one_static_step_against_two_paid_frames() {
        // 1080p 滚动的实测预算和编码字节；用两个抽样点模拟变化、静止区域。
        let pixels = 1920 * 1080;
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Key, 33_462, 51, pixels, Coded::Unknown);
        c.set_cap(Some(WIDE_MAX_QP));
        let previous = Budget {
            target: 51_703,
            key_allowed: 151_320,
            queue: Queue::low_change(true, false),
            external: None,
        };
        let next = Budget {
            target: 52_424,
            key_allowed: 154_377,
            queue: Queue::low_change(true, false),
            external: None,
        };
        let coded = Coded::Changed(&[true, false], &[145, 855]);
        c.commit_frame(Kind::Change, 3_976, 21, pixels, coded, previous);
        let choose = |control: &QpControl, budget, area| {
            control.choose(
                Kind::Change,
                budget,
                pixels,
                Some(area),
                Some(&[true, false]),
            )
        };
        let low = choose(&c, next, 122);
        assert_eq!((low.candidate, low.qp), (19, 20));
        let more = low.step.unwrap().accepted_bytes.unwrap();
        assert!(more > next.target);
        // 变化区按 24% 换新，单独能发完，连同静止区却会超支。
        let renewal = c.renewed(pixels, 240, 20);
        assert!(renewal <= next.key_allowed && renewal + more > next.key_allowed);
        assert_eq!(choose(&c, next, 240).qp, 21);
        let cost = more + renewal;
        let at_limit = |key_allowed| {
            choose(
                &c,
                Budget {
                    key_allowed,
                    ..next
                },
                240,
            )
            .qp
        };
        assert_eq!(at_limit(cost - 1), 21);
        assert_eq!(at_limit(cost), 20);
        for queue in [
            Queue::low_change(false, false),
            Queue::low_change(true, true),
            Queue::Recovering,
            Queue::Unreported,
            Queue::Unknown,
            Queue::Full(Pressure::Ordinary),
        ] {
            assert_eq!(choose(&c, Budget { queue, ..next }, 122).qp, 21);
        }
        assert_eq!(
            choose(&c, next, LARGE_CHANGE_PERMILLE).step.unwrap().floor,
            21
        );
        c.on_still();
        assert_eq!(choose(&c, next, 122).qp, 21);
        // 新一帧没有余额，不能再用上上帧的。
        c.commit_frame(
            Kind::Change,
            3_976,
            21,
            pixels,
            coded,
            Budget {
                target: 3_976,
                ..previous
            },
        );
        assert_eq!(choose(&c, next, 122).qp, 21);
    }

    #[test]
    fn keyframes_fit_the_time_limit() {
        let c = QpControl::new(MAX_QP);
        // 估计：QP 34 时 92 KB
        assert_eq!(c.key_bytes(P720, BASE_QP), 92_160);
        // 时限内能发 100 KB：不用粗编，取最低的 22（下限）以上能装下的
        let rich = c.next(Kind::Key, 3_000, 10_000_000, P720, None, None);
        assert_eq!(rich, KEY_MIN_QP);
        // 只能发 10 KB：要粗编到 51 附近
        let poor = c.next(Kind::Key, 1_000, 10_000, P720, None, None);
        assert!(poor >= 45, "{poor}");
        assert!(c.key_bytes(P720, poor) <= 10_000 || poor == MAX_QP);
        // 上限
        assert_eq!(
            QpControl::new(40).next(Kind::Key, 1, 1, P720, None, None),
            40
        );
    }

    #[test]
    fn changing_frames_track_the_target_and_learn_keyframe_size() {
        let mut c = QpControl::new(MAX_QP);
        // 关键帧实际只有估计的一半：下一次估计跟着变小
        c.on_frame(Kind::Key, 46_000, BASE_QP, P720, Coded::Unknown);
        assert!(c.key_bytes(P720, BASE_QP) < 60_000);
        // 刚出过关键帧：沿用它的 QP
        assert_eq!(c.next(Kind::Change, 2_000, 0, P720, None, None), BASE_QP);
        // 一帧大了 8 倍：QP 加约 21，但每帧最多 +10
        c.on_frame(Kind::Change, 16_000, 30, P720, Coded::Unknown);
        assert_eq!(c.next(Kind::Change, 2_000, 0, P720, None, None), 40);
        // 一帧比目标小很多：每帧最多 −2；但比当前画面的 QP 低就等于补清晰，只能低到预算补得动的程度：
        // 预算一步也补不动就不降（不像补清晰的帧那样至少降 1），预算够时降满 2
        c.on_frame(Kind::Change, 100, 40, P720, Coded::Unknown);
        assert_eq!(c.next(Kind::Change, 2_000, 0, P720, None, None), 40);
        assert_eq!(c.next(Kind::Change, 1_000_000, 0, P720, None, None), 38);
        // 正好：不动
        c.on_frame(Kind::Change, 2_000, 39, P720, Coded::Unknown);
        assert_eq!(c.next(Kind::Change, 2_000, 0, P720, None, None), 39);
        // 夹在范围里
        c.on_frame(Kind::Change, 1, MIN_QP, P720, Coded::Unknown);
        assert_eq!(c.next(Kind::Change, 2_000, 0, P720, None, None), MIN_QP);
    }

    #[test]
    fn refine_steps_down_within_budget_until_converged() {
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Key, 14_000, 51, P720, Coded::Unknown);
        assert!(!c.converged());
        // 预算很小：每帧至少降 1；预算大：一次降很多
        let small = c.next(Kind::Refine, 500, u64::MAX, P720, None, None);
        assert_eq!(small, 50);
        let big = c.next(Kind::Refine, 1_000_000, u64::MAX, P720, None, None);
        assert_eq!(big, MIN_QP);
        // 一直补：QP 单调降到最小
        let mut last = 51;
        for _ in 0..200 {
            let q = c.next(Kind::Refine, 2_000, u64::MAX, P720, None, None);
            assert!(q <= last);
            c.on_frame(Kind::Refine, 2_000, q, P720, Coded::Unknown);
            last = q;
            if c.converged() {
                break;
            }
        }
        assert!(c.converged());
        // 补清晰的帧不会让画面“变糊”：用了更高的 QP 也记更好的那个
        c.on_frame(Kind::Refine, 10, 30, P720, Coded::Unknown);
        assert_eq!(c.qp(), Some(MIN_QP));
        // 补完之后画面突然整屏变化：按面积估计、装进大帧时限，不按补到的 QP 12 编
        let whole = c.next(Kind::Change, 1_000, 10_000, P720, Some(1000), None);
        assert!(whole >= 40, "{whole}");
        // 只变了一小块（打字）：低 QP 也装得下
        assert_eq!(
            c.next(Kind::Change, 1_000, 10_000, P720, Some(2), None),
            MIN_QP
        );
        // 不知道面积：用上一次在变时的 QP（这里还没有过，用当前的）
        assert_eq!(
            c.next(Kind::Change, 1_000, 10_000, P720, None, None),
            MIN_QP
        );
        c.on_frame(Kind::Change, 1_000, 33, P720, Coded::Unknown);
        c.on_frame(Kind::Refine, 10, 20, P720, Coded::Unknown);
        assert_eq!(c.next(Kind::Change, 1_000, 10_000, P720, None, None), 33);
        assert_eq!(QpControl::default().qp(), None);
    }

    #[test]
    fn change_at_the_exact_target_skips_rounding_and_an_affordable_step_is_inclusive() {
        let c = QpControl::default();
        let budget = |target| Budget {
            target,
            ..allowance(Queue::Below)
        };
        // 22 B 正好装下。若先调粗再调回，两次整除会让它看起来还能再降一级。
        assert_eq!(c.adjust_change(22, 30, None, budget(22)), 30);
        // 降一级的估计刚好等于目标，允许这一步。
        assert_eq!(c.adjust_change(1000, 30, None, budget(1104)), 29);
    }

    fn external(target: u64, bps: u64, size: (u16, u16)) -> Budget {
        Budget {
            target,
            key_allowed: target,
            queue: Queue::Unknown,
            external: Some(Allocation { size, bps }),
        }
    }

    #[test]
    fn first_external_overrun_limits_only_the_next_continuous_change() {
        let mut c = QpControl::default();
        let pixels = 640 * 360;
        let frame = external(1093, 276_667, (640, 360));
        let next = |c: &QpControl| c.choose(Kind::Change, frame, pixels, None, None).qp;
        c.commit_frame(Kind::Change, 3154, 42, pixels, Coded::Unknown, frame);
        assert_eq!(next(&c), 45);
        assert_eq!(next(&c), 45, "试算不能提前消耗一次缓升");
        c.commit_frame(Kind::Change, 3154, 45, pixels, Coded::Unknown, frame);
        assert_eq!(next(&c), 51);
        c.commit_frame(Kind::Change, 3154, 35, pixels, Coded::Unknown, frame);
        assert_eq!(next(&c), 45, "连续第三次超支仍按常规调粗");
        c.commit_frame(Kind::Change, 1093, 35, pixels, Coded::Unknown, frame);
        assert_eq!(next(&c), 35);
        c.commit_frame(Kind::Change, 3154, 35, pixels, Coded::Unknown, frame);
        assert_eq!(next(&c), 38);
    }

    #[test]
    fn a_smaller_allocation_resize_or_non_external_path_keeps_the_normal_response() {
        let mut c = QpControl::default();
        let pixels = 640 * 360;
        let frame = external(1093, 276_667, (640, 360));
        let next = |c: &QpControl, budget| c.choose(Kind::Change, budget, pixels, None, None).qp;
        c.commit_frame(Kind::Change, 3154, 35, pixels, Coded::Unknown, frame);
        assert_eq!(next(&c, external(1100, 278_000, (640, 360))), 38);
        for budget in [
            external(1092, 276_667, (640, 360)),
            external(1100, 276_666, (640, 360)),
            external(1093, 276_667, (360, 640)),
            Budget {
                external: None,
                ..frame
            },
        ] {
            assert_eq!(next(&c, budget), 45);
        }
        c.set_cap(Some(37));
        assert_eq!(next(&c, frame), 37);
        c.set_cap(None);
        c.on_still();
        assert_eq!(next(&c, frame), 35);
        for kind in [Kind::Key, Kind::Refine] {
            c.commit_frame(Kind::Change, 3154, 35, pixels, Coded::Unknown, frame);
            c.commit_frame(kind, 3154, 35, pixels, Coded::Unknown, frame);
            assert_eq!(next(&c, frame), 35);
        }
        c.on_frame(Kind::Change, 3154, 35, pixels, Coded::Unknown);
        assert_eq!(next(&c, frame), 45, "硬件回报没有软件码控分配");
    }

    #[test]
    fn each_job_replaces_both_limits_even_when_leaving_a_wide_link() {
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Key, 14_000, 40, P720, Coded::Unknown);
        let step = c.key_bytes(P720, 39) - c.key_bytes(P720, 40);
        c.set_limits(Some(WIDE_MAX_QP), Some(step));
        assert!(!c.allows(MAX_QP));
        assert_eq!(c.next(Kind::Refine, 500, 500, P720, None, None), 39);
        c.set_limits(None, None);
        assert!(c.allows(MAX_QP));
        assert_eq!(c.next(Kind::Refine, 500, 500, P720, None, None), 40);
    }

    #[test]
    fn refine_stops_where_one_step_would_take_the_link_too_long() {
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Key, 14_000, 40, P720, Coded::Unknown);
        // 窄带（大帧时限 500 字节，约 40 kbps）：降一步要多出约 1.5 KB，链路一次装不下，停在 40
        let step = c.key_bytes(P720, 39) - c.key_bytes(P720, 40);
        assert!(step > 500 * REFINE_STEP_KEY_TIMES, "{step}");
        assert_eq!(c.next(Kind::Refine, 100, 500, P720, None, None), 40);
        // 时限够装下这一步：照常至少降 1
        assert_eq!(c.next(Kind::Refine, 500, step, P720, None, None), 39);
        // 编码器按链路给了单步上限：用它，不按大帧时限
        c.set_refine_step(Some(step));
        assert_eq!(c.next(Kind::Refine, 500, 500, P720, None, None), 39);
        c.set_refine_step(Some(step - 1));
        assert_eq!(c.next(Kind::Refine, 500, u64::MAX, P720, None, None), 40);
        c.set_refine_step(None);
        // 宽带：一直补到最小 QP
        for _ in 0..100 {
            let q = c.next(Kind::Refine, 20_000, 1_000_000, P720, None, None);
            c.on_frame(Kind::Refine, 20_000, q, P720, Coded::Unknown);
        }
        assert!(c.converged());
    }

    #[test]
    fn low_qp_while_changing_only_if_the_changing_region_could_be_renewed_in_time() {
        // 拖动窗口：变化 20%，帧很小，按上一帧推算要降到 12
        let drag = |allowed, area| {
            let mut c = QpControl::new(MAX_QP);
            c.on_frame(Kind::Change, 500, 14, P720, Coded::Unknown);
            c.next(Kind::Change, 1_000_000, allowed, P720, area, None)
        };
        let drag = |allowed| drag(allowed, Some(200));
        // 窄一些的链路（时限 46 KB）：这块区域突然整个换掉按 QP 12 要 120 KB 以上，提到 KEY_MIN_QP
        assert_eq!(drag(46_000), KEY_MIN_QP);
        // 宽的链路（时限 1 MB）：装得下，和不看面积一样往下降
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Change, 500, 14, P720, Coded::Unknown);
        let free = c.next(Kind::Change, 1_000_000, 1_000_000, P720, None, None);
        assert!(free < 14);
        assert_eq!(drag(1_000_000), free);
        // 中间：提到刚好装得下的 QP
        let mid = drag(100_000);
        assert!(mid > MIN_QP && mid < KEY_MIN_QP, "{mid}");
        // QP 本来就不低于 KEY_MIN_QP（窄带）：不管面积，按上一帧推算
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Change, 15_000, 26, P720, Coded::Unknown);
        assert_eq!(
            c.next(Kind::Change, 30_000, 1_000, P720, Some(1000), None),
            25
        );
    }

    #[test]
    fn the_qp_map_tracks_where_the_picture_is_coarse() {
        let mut m = QpMap::default();
        assert_eq!(m.top(), None);
        assert_eq!(m.statics(None), None);
        // 关键帧：四个点都按 40 编
        m.commit(Coded::Whole(&[10, 10, 10, 10]), 40);
        assert_eq!(m.top(), Some(40));
        // 第一个点变了、按 30 编；其余没变的也比 30 粗，跟着重编成 30
        m.commit(
            Coded::Changed(&[true, false, false, false], &[10, 10, 10, 30]),
            30,
        );
        assert_eq!(m.qp, vec![30, 30, 30, 30]);
        assert_eq!(m.detail, vec![10, 10, 10, 30]);
        // 补清晰到 20；之后第二个点变了、按 36 编：没变的比 36 细，不动
        m.commit(Coded::Unchanged, 20);
        m.commit(
            Coded::Changed(&[false, true, false, false], &[10, 10, 10, 30]),
            36,
        );
        assert_eq!(m.qp, vec![20, 36, 20, 20]);
        assert_eq!(m.top(), Some(36));
        // 静止的部分：按 QP 分桶；这一帧变了的点不算
        let st = m.statics(Some(&[false, false, true, false])).unwrap();
        assert_eq!((st.total, st.weight[20], st.weight[36]), (60, 40, 10));
        assert_eq!(st.top(), 36);
        // 点数对不上：算不了
        assert_eq!(m.statics(Some(&[true])), None);
        // 全都变了：没有可补的
        let all = m.statics(Some(&[true, true, true, true])).unwrap();
        assert_eq!(all.top(), MIN_QP);
        assert_eq!(all.more(MIN_QP, |q| u64::from(MAX_QP - q) * 1000), 0);
        // 点数和表对不上的变化帧：当整幅新编
        m.commit(Coded::Changed(&[true], &[5]), 33);
        assert_eq!((m.qp.clone(), m.detail.clone()), (vec![33], vec![5]));
        // 不知道编了哪里：表作废
        m.commit(Coded::Unknown, 33);
        assert_eq!(m.top(), None);
    }

    #[test]
    fn refine_cost_counts_only_the_coarse_parts() {
        let key = |q: u8| rescale(100_000, BASE_QP, q);
        // 整幅都在 30：和原来的均匀估计一样
        let mut m = QpMap::default();
        m.commit(Coded::Whole(&[7; 10]), 30);
        let st = m.statics(None).unwrap();
        assert_eq!(st.more(25, key), key(25) - key(30));
        assert_eq!(st.more(30, key), 0);
        // 十个点里只有一个在 30，其余已经补到 12：补到 25 的量是均匀估计的十分之一
        m.commit(Coded::Unchanged, MIN_QP);
        m.commit(
            Coded::Changed(
                &[
                    true, false, false, false, false, false, false, false, false, false,
                ],
                &[7; 10],
            ),
            30,
        );
        let st = m.statics(None).unwrap();
        assert_eq!(st.more(25, key), (key(25) - key(30)) / 10);
        // 补清晰：预算一样，有表时一帧补得深得多
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Key, 90_000, 30, P720, Coded::Whole(&[7; 10]));
        let uniform = c.next(Kind::Refine, 20_000, 40_000, P720, None, None);
        c.on_frame(Kind::Refine, 20_000, MIN_QP, P720, Coded::Unchanged);
        c.on_frame(
            Kind::Change,
            9_000,
            30,
            P720,
            Coded::Changed(
                &[
                    true, false, false, false, false, false, false, false, false, false,
                ],
                &[7; 10],
            ),
        );
        assert_eq!(c.top(), Some(30));
        let mapped = c.next(Kind::Refine, 20_000, 40_000, P720, None, None);
        assert!(mapped < uniform, "{mapped} {uniform}");
        // 补完：最粗的地方也到了最小 QP
        c.on_frame(Kind::Refine, 1_000, MIN_QP, P720, Coded::Unchanged);
        assert!(c.converged());
        // 变化帧：静止的部分已经很细，不拦着变化帧降 QP；静止部分粗时拦着
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Key, 90_000, MIN_QP, P720, Coded::Whole(&[7; 10]));
        c.on_frame(
            Kind::Change,
            500,
            20,
            P720,
            Coded::Changed(
                &[
                    true, false, false, false, false, false, false, false, false, false,
                ],
                &[7; 10],
            ),
        );
        let fine = c.next(
            Kind::Change,
            15_000,
            1_000_000,
            P720,
            None,
            Some(&[
                true, false, false, false, false, false, false, false, false, false,
            ]),
        );
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Key, 90_000, 40, P720, Coded::Whole(&[7; 10]));
        c.on_frame(
            Kind::Change,
            500,
            20,
            P720,
            Coded::Changed(
                &[
                    true, false, false, false, false, false, false, false, false, false,
                ],
                &[7; 10],
            ),
        );
        let coarse = c.next(
            Kind::Change,
            15_000,
            1_000_000,
            P720,
            None,
            Some(&[
                true, false, false, false, false, false, false, false, false, false,
            ]),
        );
        assert!(fine < coarse, "{fine} {coarse}");
    }

    #[test]
    fn the_first_change_after_a_still_period_is_sized_by_its_area_not_by_the_last_change() {
        // 打字把 QP 降到了 12（小帧），之后停下、没有补清晰的帧；再变时弹出一个占 20% 的窗口，时限只有 7 KB
        let after = |still: bool| {
            let mut c = QpControl::new(MAX_QP);
            c.on_frame(Kind::Change, 2_400, MIN_QP, P720, Coded::Unknown);
            if still {
                c.on_still();
            }
            c.next(Kind::Change, 4_800, 7_000, P720, Some(200), None)
        };
        // 不知道停过：按上一帧推出 12，面积保护最多提到 KEY_MIN_QP
        assert_eq!(after(false), KEY_MIN_QP);
        // 知道停过：按面积装进时限
        let q = after(true);
        let c = QpControl::new(MAX_QP);
        let renewed = |q| c.key_bytes(P720, q) * 200 * CHANGE_OF_KEY_PERMILLE / 1_000_000;
        assert!(renewed(q) <= 7_000 && renewed(q - 1) > 7_000, "{q}");
        // 编过一帧之后就不再算“停过”
        let mut c = QpControl::new(MAX_QP);
        c.on_frame(Kind::Change, 2_400, MIN_QP, P720, Coded::Unknown);
        c.on_still();
        c.on_frame(Kind::Change, 2_400, MIN_QP, P720, Coded::Unknown);
        assert_eq!(
            c.next(Kind::Change, 4_800, 7_000, P720, Some(200), None),
            KEY_MIN_QP
        );
    }

    const FULL: Queue = Queue::Full(Pressure::Ordinary);

    fn old_parity(c: &QpControl) -> Queue {
        let mut priced = false;
        let queue = c.full_queue(
            true,
            |_, _| false,
            |_| {
                priced = true;
                false
            },
        );
        assert!(!priced, "变化帧不应试算细化支出");
        queue
    }

    fn allowance(queue: Queue) -> Budget {
        Budget {
            target: 670,
            key_allowed: 5000,
            queue,
            external: None,
        }
    }

    fn choose(c: &QpControl, kind: Kind, target: u64, queue: Queue) -> u8 {
        let pixels = if kind == Kind::Change { P720 } else { 10_000 };
        let key_allowed = if kind == Kind::Change { 800 } else { 5000 };
        c.choose(
            kind,
            Budget {
                target,
                key_allowed,
                queue,
                external: None,
            },
            pixels,
            None,
            None,
        )
        .qp
    }

    #[test]
    fn an_empty_report_does_not_cancel_the_cost_of_discretionary_refinement() {
        let mut c = QpControl::default();
        c.on_frame(Kind::Refine, 230, 24, 10_000, Coded::Unchanged);
        let frame = Budget {
            target: 817,
            key_allowed: 817,
            queue: FULL,
            external: None,
        };
        c.commit_frame(Kind::Refine, 3029, 20, 10_000, Coded::Unchanged, frame);
        assert_eq!(c.refine_allowance(3269, Queue::Unreported), 1057);
        assert_eq!(c.refine_allowance(3269, Queue::Below), 3269);
        assert_eq!(c.refine_allowance(3269, Queue::Unknown), 3269);
        c.commit_frame(Kind::Refine, 3029, 19, 10_000, Coded::Unchanged, frame);
        assert_eq!(c.refine_allowance(3269, Queue::Unreported), 3269);
    }

    #[test]
    fn legacy_parity_does_not_explain_an_overshoot_when_the_new_target_grew() {
        let mut c = QpControl::default();
        c.on_frame(Kind::Refine, 1950, 41, P720, Coded::Unchanged);
        let budget = Budget {
            target: 190,
            key_allowed: 800,
            queue: Queue::Below,
            external: None,
        };
        c.commit_frame(Kind::Change, 325, 41, P720, Coded::Unknown, budget);
        assert_eq!(choose(&c, Kind::Change, 197, old_parity(&c)), 46);
        assert_eq!(
            choose(&c, Kind::Change, 190, old_parity(&c)),
            choose(&c, Kind::Change, 190, FULL)
        );
    }

    #[test]
    fn a_partial_overshoot_does_not_force_a_single_step() {
        let mut c = QpControl::default();
        let budget = Budget {
            target: 803,
            key_allowed: 803,
            queue: FULL,
            external: None,
        };
        c.commit_frame(Kind::Refine, 1394, 26, 10_000, Coded::Unchanged, budget);
        assert_eq!(c.refine_allowance(803, FULL), 803);
        c.commit_frame(Kind::Refine, 1606, 26, 10_000, Coded::Unchanged, budget);
        assert_eq!(c.refine_allowance(803, FULL), 0);
    }

    #[test]
    fn only_the_first_refinement_can_use_the_settled_inputs_quote() {
        let budget = Budget {
            target: 489,
            ..allowance(FULL)
        };
        for bytes in [678, 1072, 1110, 1176] {
            let mut c = QpControl::default();
            c.commit_frame(Kind::Change, 1110, 51, P720, Coded::Unknown, budget);
            c.commit_frame(Kind::Refine, bytes, 48, P720, Coded::Unchanged, budget);
            let fresh = c.full_queue(false, |_, _| false, |_| false);
            assert_eq!(c.refine_allowance(489, fresh), 0);
            let old = c.full_queue(
                false,
                |input, actual| {
                    assert_eq!((input, actual), (1110, bytes));
                    actual <= input
                },
                |_| false,
            );
            assert_eq!(
                c.refine_allowance(489, old),
                if bytes <= 1110 { 489 } else { 0 }
            );
            c.commit_frame(
                Kind::Refine,
                600,
                46,
                P720,
                Coded::Unchanged,
                Budget {
                    queue: old,
                    ..budget
                },
            );
            assert_eq!(
                c.refine_allowance(489, c.full_queue(false, |_, _| true, |_| false)),
                0
            );
        }
    }

    #[test]
    fn late_parity_can_extend_a_quote_but_never_raise_its_base() {
        let mut c = QpControl::default();
        let mut budget = Budget {
            target: 491,
            ..allowance(FULL)
        };
        c.commit_frame(Kind::Change, 1056, 51, P720, Coded::Unknown, budget);
        c.commit_frame(Kind::Refine, 1180, 48, P720, Coded::Unchanged, budget);
        budget.queue = c.full_queue(false, |_, _| true, |_| false);
        c.commit_frame(Kind::Refine, 1238, 46, P720, Coded::Unchanged, budget);
        let covered = |input, actual| {
            assert_eq!(input, 1056);
            actual <= 1238
        };
        budget.queue = c.full_queue(true, covered, |_| false);
        assert_eq!(c.refine_allowance(491, budget.queue), 491);
        c.commit_frame(Kind::Refine, 1562, 44, P720, Coded::Unchanged, budget);
        let over = c.full_queue(true, covered, |_| false);
        assert_eq!(c.refine_allowance(491, over), 0);
    }

    #[test]
    fn partial_overshoot_still_needs_room_for_two_protected_frames() {
        let mut c = QpControl::default();
        let budget = Budget {
            target: 691,
            key_allowed: 1036,
            queue: FULL,
            external: None,
        };
        c.commit_frame(Kind::Refine, 1176, 27, 10_000, Coded::Unchanged, budget);
        let congested = c.full_queue(
            false,
            |_, _| false,
            |len| {
                assert_eq!(len, 1176);
                false
            },
        );
        assert_eq!(c.refine_allowance(691, congested), 0);
        assert_eq!(c.refine_allowance(1176, congested), 1176);
        assert_eq!(
            c.refine_allowance(691, c.full_queue(false, |_, _| false, |_| true)),
            691
        );
        assert_eq!(c.refine_allowance(691, Queue::Below), 691);
    }

    #[test]
    fn a_sample_from_a_partial_ancestor_cannot_release_the_last_limited_step() {
        let mut c = QpControl::default();
        let frame = Budget {
            target: 675,
            key_allowed: 1013,
            queue: FULL,
            external: None,
        };
        c.commit_frame(Kind::Refine, 1744, 23, 10_000, Coded::Unchanged, frame);
        c.commit_frame(Kind::Refine, 646, 22, 10_000, Coded::Unchanged, frame);
        let partial = Queue::Recovering;
        assert_eq!(c.refine_allowance(675, partial), 0);
        assert_eq!(c.refine_allowance(675, Queue::Below), 675);
        c.commit_frame(
            Kind::Refine,
            280,
            21,
            10_000,
            Coded::Unchanged,
            Budget {
                queue: partial,
                ..frame
            },
        );
        assert_eq!(c.refine_allowance(675, partial), 675);
    }

    #[test]
    fn a_limited_step_during_recovery_still_pays_for_its_actual_size() {
        for (bytes, allowed) in [(1176, 0), (675, 675)] {
            let mut c = QpControl::default();
            let full = Budget {
                target: 675,
                key_allowed: 1013,
                queue: FULL,
                external: None,
            };
            c.commit_frame(Kind::Refine, 1744, 23, 10_000, Coded::Unchanged, full);
            c.commit_frame(Kind::Refine, 646, 22, 10_000, Coded::Unchanged, full);
            c.commit_frame(
                Kind::Refine,
                bytes,
                21,
                10_000,
                Coded::Unchanged,
                Budget {
                    queue: Queue::Recovering,
                    ..full
                },
            );
            assert_eq!(c.refine_allowance(675, FULL), allowed);
            assert_eq!(c.refine_allowance(675, Queue::Recovering), allowed);
            assert_eq!(c.refine_allowance(675, Queue::Below), 675);
        }
    }

    #[test]
    fn the_base_step_must_fit_before_extra_refinement_resumes() {
        let mut c = QpControl::default();
        let frame = Budget {
            target: 803,
            key_allowed: 803,
            queue: FULL,
            external: None,
        };
        c.commit_frame(Kind::Refine, 1948, 20, 10_000, Coded::Unchanged, frame);
        assert_eq!(c.refine_allowance(803, FULL), 0);
        c.commit_frame(Kind::Refine, 1351, 19, 10_000, Coded::Unchanged, frame);
        assert_eq!(c.refine_allowance(803, FULL), 0);
        assert_eq!(c.refine_allowance(803, Queue::Below), 803);
        c.commit_frame(Kind::Refine, 803, 18, 10_000, Coded::Unchanged, frame);
        assert_eq!(c.refine_allowance(803, FULL), 803);
    }

    #[test]
    fn parity_does_not_hide_a_queue_that_was_full_before_the_input() {
        let mut c = QpControl::default();
        c.on_frame(Kind::Refine, 1956, 41, P720, Coded::Unchanged);
        c.commit_frame(Kind::Change, 528, 41, P720, Coded::Unknown, allowance(FULL));
        assert_eq!(choose(&c, Kind::Change, 194, old_parity(&c)), 51);
    }

    #[test]
    fn a_new_queue_cannot_bill_work_admitted_while_the_link_was_clear() {
        for earlier in [Queue::Below, Queue::Unknown] {
            let mut c = QpControl::default();
            c.commit_frame(
                Kind::Refine,
                1672,
                25,
                10_000,
                Coded::Unchanged,
                allowance(earlier),
            );
            let normal = choose(&c, Kind::Refine, 670, Queue::Below);
            assert!(normal < 24);
            assert_eq!(choose(&c, Kind::Refine, 670, FULL), normal);
        }
    }

    #[test]
    fn queued_refinement_pays_the_previous_excess_before_taking_another_step() {
        let mut c = QpControl::default();
        c.commit_frame(
            Kind::Refine,
            1672,
            25,
            10_000,
            Coded::Unchanged,
            allowance(FULL),
        );
        let normal = choose(&c, Kind::Refine, 670, Queue::Below);
        assert!(normal < 24);
        assert_eq!(choose(&c, Kind::Refine, 670, FULL), 24);
        c.commit_frame(
            Kind::Refine,
            670,
            25,
            10_000,
            Coded::Unchanged,
            allowance(FULL),
        );
        assert_eq!(choose(&c, Kind::Refine, 670, FULL), normal);
        c.commit_frame(
            Kind::Change,
            1672,
            25,
            10_000,
            Coded::Unknown,
            allowance(FULL),
        );
        assert_eq!(choose(&c, Kind::Refine, 670, FULL), normal);
    }

    #[test]
    fn old_parity_cannot_drive_the_full_jump_after_refinement() {
        let mut c = QpControl::default();
        c.on_frame(Kind::Refine, 2054, 25, P720, Coded::Unchanged);
        c.commit_frame(
            Kind::Change,
            618,
            42,
            P720,
            Coded::Unknown,
            allowance(Queue::Below),
        );
        assert_eq!(choose(&c, Kind::Change, 214, FULL), 51);
        assert_eq!(choose(&c, Kind::Change, 214, old_parity(&c)), 45);
        c.commit_frame(
            Kind::Change,
            618,
            42,
            P720,
            Coded::Unknown,
            allowance(Queue::Below),
        );
        assert_eq!(choose(&c, Kind::Change, 214, old_parity(&c)), 51);
    }

    #[test]
    fn a_scene_change_far_over_the_limit_is_re_encoded_at_a_qp_from_its_real_size() {
        let c = QpControl::new(MAX_QP);
        // 拖动之后切换整个窗口：按 QP 12 编出 200 KB，时限 75 KB 的 2 倍都超了 → 按实际大小推 QP
        let q = c.overshoot_qp(200_000, MIN_QP, 75_000).unwrap();
        assert!(
            q >= KEY_MIN_QP && rescale(200_000, MIN_QP, q) <= 75_000,
            "{q}"
        );
        assert!(rescale(200_000, MIN_QP, q - 1) > 75_000 || q == KEY_MIN_QP);
        // 超得不多：不重编
        assert_eq!(c.overshoot_qp(140_000, MIN_QP, 75_000), None);
        // QP 已经到顶：重编也小不了
        assert_eq!(c.overshoot_qp(200_000, MAX_QP, 1_000), None);
        // 已经很高的 QP：至少再高 1
        assert_eq!(c.overshoot_qp(1_000_000, 50, 1), Some(MAX_QP));
    }

    #[test]
    fn the_wide_cap_limits_change_and_key_frames_and_slows_the_climb() {
        let mut c = QpControl::new(MAX_QP);
        assert!(c.allows(51));
        assert_eq!(c.capped(Kind::Change, 45), 45);
        c.set_cap(Some(WIDE_MAX_QP));
        assert!(c.allows(WIDE_MAX_QP) && !c.allows(WIDE_MAX_QP + 1));
        assert_eq!(c.capped(Kind::Change, 45), WIDE_MAX_QP);
        assert_eq!(c.capped(Kind::Key, 45), WIDE_MAX_QP);
        assert_eq!(c.capped(Kind::Refine, 45), 45, "补清晰不夹");
        // 上一帧 QP 20、超了预算 10 倍：没有上限时一下升好几步，有上限时最多升 3
        c.on_frame(Kind::Change, 100_000, 20, 1_000_000, Coded::Unknown);
        let capped = c.next(Kind::Change, 10_000, 1_000_000, 1_000_000, None, None);
        assert!(capped <= 23, "{capped}");
        c.set_cap(None);
        let free = c.next(Kind::Change, 10_000, 1_000_000, 1_000_000, None, None);
        assert!(free > 23, "{free}");
    }
}
