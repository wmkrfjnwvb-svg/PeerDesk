//! 手机走蜂窝、经中继控 Mac（2026-12-06 实测的复刻）：网络、操作、编码器和量尺。
//!
//! 实测（产品负责人，Android 手机 4G/5G 控 Intel Mac，2880×1800，VideoToolbox 硬编，两端对称 NAT 走中继，
//! 04:08–04:13）：明显有延迟、不流畅。被控端记录和控制端日志对出来的情况：
//! - 往返约 45 ms，最高 179 ms；
//! - 持续发的时候手机每秒稳定收 330–400 个包（约 3.5–4 Mbps），隔一阵不发之后的第一秒能收 600–640 个；
//! - 安静之后的大帧整帧以 10–40 Mbps 到达（最大 209 KB 没丢一个包）；桶空时大帧丢 75–94% 的包；
//! - 容量估计中位 30 Mbps（上限），65% 的秒顶在上限，实际发出中位 426 kbps、最大 6.3 Mbps。
//!
//! 这是令牌桶限速（policer）的样子：桶满时一阵突发按线速过去，持续速率只有几 Mbps，超出的直接丢、不排队。
//! 产品负责人确认：中继在阿里云国内，固定带宽 3 Mbps。分析和数据见 `docs/research/V2-mobile-relay.md`。
//!
//! 网络变体：
//! - [`Bottleneck::RelayCap`]（主场景）：中继往手机方向的出口令牌桶（3 Mbps，桶深两档）+ 蜂窝下行（空口快）；
//!   进中继的方向不限速；
//! - 两路会话共用一个中继出口（[`shared`]，同一台中继上同时有两个人用）；
//! - [`Bottleneck::CellBatch`]（对照）：没有令牌桶，蜂窝下行本身只有约 4 Mbps、按时隙成批放行，接收端成批读包。
//!   用来说明“只有成批交付”解释不了实测（大帧不可能以线速到达）。
//!
//! 编码器用仿 VideoToolbox 的模型（[`crate::vt_like`]），复现“硬件编码器丢帧后的码率下限”。
use peerdesk_core::path::segments::Segment;
use peerdesk_core::path::{
    BottleneckConfig, Capacity, Delay, DirConfig, Loss, Noise, PathConfig, Policer, QueueLimit,
    Receiver,
};
use peerdesk_core::record::{Record, Recording};

use crate::content::Action;
use crate::vt_like::VtEvent;
use crate::{HwModel, NetworkPlan, Outcome, Phase, Scenario, SegmentedPlan, FREEZE_US};

/// 中继出口令牌桶的速率（比特每秒）：阿里云固定带宽 3 Mbps（产品负责人确认）。持续发的那几十秒手机每秒稳定收
/// 330–400 个包（04:12:30–04:12:45、04:13:01–04:13:06），速率平、不随发送端变，是限速的样子。
pub const RELAY_RATE_BPS: u64 = 3_000_000;
/// 令牌桶桶深的几档（字节）。记录里 66–110 KB 的帧在 15–36 ms 里整帧到达（起步探测 93 个包约 110 KB 测出
/// 24.9 Mbps，第 2 秒 66 KB 的帧收齐最长 14.9 ms），这两档是协调者定的；另有证据说桶可能更深：
/// 安静之后 209 KB 的帧没丢一个包（跨 95 ms，3 Mbps 只补得上 36 KB，桶至少约 174 KB），
/// 隔一阵不发之后第一秒多收约 250–280 个包。所以再跑一档 200 KB。
pub const RELAY_BURSTS: [u64; 3] = [66_000, 110_000, 200_000];
/// 蜂窝下行的空口速率（比特每秒）：桶满时 50–200 KB 的帧整帧到达的速率中位 27–35 Mbps（p10 约 12）。
pub const CELL_RATE_BPS: u64 = 25_000_000;
/// 一次放行机会的字节数：1 ms 一个时隙（TTI）按空口速率能放的量。
pub const CELL_TTI_BYTES: u64 = CELL_RATE_BPS / 8 / 1000;
/// 对照变体的蜂窝下行持续速率（比特每秒）：和令牌桶的持续速率一样，只是没有突发。
pub const BATCH_RATE_BPS: u64 = RELAY_RATE_BPS;
/// 对照变体一次放行的字节数：约 12 ms 才轮到一次，一次放 6 KB（基站调度给多个用户轮流分时隙）。
pub const BATCH_GRANT_BYTES: u64 = 6_000;
/// 对照变体接收端成批读包的间隔（微秒）。
pub const BATCH_READ_US: u64 = 10_000;
/// 帧率：Mac 采集是 60（记录文件头）。
pub const FPS: u32 = 60;

/// 手机一段的瓶颈是什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bottleneck {
    /// 中继出口令牌桶（主场景），桶深（字节）。
    RelayCap {
        /// 桶深（字节）。
        burst_bytes: u64,
    },
    /// 蜂窝成批交付，没有令牌桶（对照）。
    CellBatch,
}

impl Bottleneck {
    /// 名字。
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::RelayCap { burst_bytes } => format!("relay-cap-{}k", burst_bytes / 1000),
            Self::CellBatch => "cell-batch".to_owned(),
        }
    }

    /// 画面方向真实的持续容量（比特每秒）：估计要对准的值。
    #[must_use]
    pub const fn sustained_bps(self) -> u64 {
        match self {
            Self::RelayCap { .. } => RELAY_RATE_BPS,
            Self::CellBatch => BATCH_RATE_BPS,
        }
    }
}

fn fixed(us: u64) -> Delay {
    Delay::Fixed(us)
}

fn dir(capacity: Capacity, limit_us: u64, delay_us: u64) -> DirConfig {
    DirConfig {
        bottleneck: BottleneckConfig {
            capacity,
            limit: QueueLimit::delay(limit_us),
            ..BottleneckConfig::default()
        },
        delay: fixed(delay_us),
        ..DirConfig::default()
    }
}

/// 五段路径。正向（A → B）是 Mac → 中继 → 手机。单程合计约 21 ms，往返约 43 ms（实测约 45 ms）。
#[must_use]
pub fn plan(b: Bottleneck) -> SegmentedPlan {
    let mut plan = SegmentedPlan::default();
    // Mac 家里的宽带：上行 20 Mbps、下行 100 Mbps，到运营商 4 ms
    *plan.start.segment_mut(Segment::AEgress) = PathConfig {
        forward: dir(
            Capacity::Constant {
                rate_bps: 20_000_000,
            },
            50_000,
            4_000,
        ),
        reverse: dir(
            Capacity::Constant {
                rate_bps: 100_000_000,
            },
            50_000,
            4_000,
        ),
    };
    // 公网到中继再出来：单程 10 ms，路由上 0–3 ms 的不乱序抖动
    let mut public = DirConfig {
        delay: fixed(10_000),
        noise: Noise {
            jitter_us: 3_000,
            fifo_jitter: true,
            ..Noise::default()
        },
        ..DirConfig::default()
    };
    let reverse = public.clone();
    if let Bottleneck::RelayCap { burst_bytes } = b {
        // 中继云主机往手机方向的出口：固定带宽，令牌桶，超出的直接丢（不排队，见 `peerdesk_core::path::Policer`）。
        // 进中继的方向不限速（反向只有反馈）。
        public.policer = Some(Policer {
            rate_bps: RELAY_RATE_BPS,
            burst_bytes,
        });
    }
    *plan.start.segment_mut(Segment::Public) = PathConfig {
        forward: public,
        reverse,
    };
    // 蜂窝：下行按时隙放行，4 ms 不乱序抖动；上行 5 Mbps，手机发出的包实测丢 1.5%（集中在忙的几秒，成串）
    let down = match b {
        Bottleneck::RelayCap { .. } => DirConfig {
            noise: Noise {
                jitter_us: 4_000,
                fifo_jitter: true,
                ..Noise::default()
            },
            // 基站缓冲深：令牌桶一次放过 200 KB 时在 25 Mbps 上排约 64 ms（实测往返最高 179 ms）
            ..dir(
                Capacity::Poisson {
                    rate_bps: CELL_RATE_BPS,
                    opportunity_bytes: CELL_TTI_BYTES,
                },
                300_000,
                7_000,
            )
        },
        Bottleneck::CellBatch => DirConfig {
            noise: Noise {
                jitter_us: 4_000,
                fifo_jitter: true,
                ..Noise::default()
            },
            receiver: Receiver {
                batch_us: BATCH_READ_US,
                ..Receiver::default()
            },
            ..dir(
                Capacity::Poisson {
                    rate_bps: BATCH_RATE_BPS,
                    opportunity_bytes: BATCH_GRANT_BYTES,
                },
                300_000,
                7_000,
            )
        },
    };
    let up = DirConfig {
        loss: Loss::Burst {
            loss_ppm: 15_000,
            avg_burst_milli: 3_000,
        },
        ..dir(
            Capacity::Constant {
                rate_bps: 5_000_000,
            },
            300_000,
            7_000,
        )
    };
    *plan.start.segment_mut(Segment::BEgress) = PathConfig {
        forward: down,
        reverse: up,
    };
    plan
}

fn phase(action: Action, tenths: u32) -> Phase {
    Phase {
        action,
        frames: tenths * FPS / 10,
    }
}

/// 操作（约 85 秒）：开头在手机宽度上点、打字；之后放大，在原生分辨率上滚动、切窗口（弹窗开合），中间夹着点击和打字。
/// 时间写在每一行（秒）。
#[must_use]
pub fn phases() -> Vec<Phase> {
    use Action::{Idle, Pointer, Scrolling, Toggle, Typing};
    vec![
        phase(Idle, 10),      // 0–1 第一幅画面
        phase(Pointer, 20),   // 1–3
        phase(Typing, 30),    // 3–6
        phase(Toggle, 5),     // 6–6.5 点一下，弹出菜单
        phase(Typing, 20),    // 6.5–8.5
        phase(Idle, 40),      // 8.5–12.5 停 4 秒
        phase(Pointer, 20),   // 12.5–14.5
        phase(Typing, 40),    // 14.5–18.5
        phase(Toggle, 5),     // 18.5–19
        phase(Scrolling, 40), // 19–23
        phase(Idle, 50),      // 23–28
        phase(Toggle, 5),     // 28–28.5
        phase(Typing, 45),    // 28.5–33
        phase(Idle, 50),      // 33–38
        phase(Pointer, 30),   // 38–41 （38 秒双指放大到 3916×2447）
        phase(Scrolling, 40), // 41–45
        phase(Idle, 60),      // 45–51
        phase(Typing, 20),    // 51–53 （51 秒缩回 2996×1872）
        phase(Scrolling, 50), // 53–58
        phase(Toggle, 5),     // 58–58.5
        phase(Scrolling, 50), // 58.5–63.5
        phase(Toggle, 5),     // 63.5–64
        phase(Typing, 30),    // 64–67
        phase(Scrolling, 50), // 67–72
        phase(Toggle, 5),     // 72–72.5
        phase(Scrolling, 50), // 72.5–77.5
        phase(Idle, 75),      // 77.5–85
    ]
}

/// 控制端报告的画面区域（双指缩放），按实测的顺序：1080×607、1080×674、2263×1414、3916×2447、2996×1872。
#[must_use]
pub fn views() -> Vec<(u64, (u16, u16))> {
    vec![
        (0, (1080, 607)),
        (1_300_000, (1080, 674)),
        (2_500_000, (2263, 1414)),
        (38_000_000, (3916, 2447)),
        (51_000_000, (2996, 1872)),
    ]
}

/// 场景：2880×1800 高分屏（逻辑 1440×900），60 帧，仿 VideoToolbox 编码，办公内容策略，起步探测打开。
/// 码率上限是产品的 30 Mbps；评估“中继告诉两端每个会话最多能用多少”时把 `max_bps` 设成那个值。
#[must_use]
pub fn scenario(seed: u64, b: Bottleneck) -> Scenario {
    let mut s = Scenario::fixed(&format!("mobile-{}-{seed}", b.name()), phases());
    s.width = 2880;
    s.height = 1800;
    s.fps = FPS;
    s.hidpi = 2;
    s.seed = seed;
    s.network = NetworkPlan::Segmented(Box::new(plan(b)));
    s.views = views();
    s.hw = HwModel::VtLike;
    s
}

/// 两路会话共用一个中继出口：各自的 Mac 和手机，同一个令牌桶。第二路晚 `offset_us` 开始，内容种子不同。
#[must_use]
pub fn shared(seed: u64, burst_bytes: u64, offset_us: u64) -> crate::MultiScenario {
    let b = Bottleneck::RelayCap { burst_bytes };
    let pair = |n: u64, start_us: u64| crate::PairSpec {
        scenario: Scenario {
            name: format!("mobile-shared-{}k-{seed}-{n}", burst_bytes / 1000),
            seed: seed.wrapping_mul(1000).wrapping_add(n),
            ..scenario(seed, b)
        },
        start_us,
        reverse: false,
        extra_delay_us: 0,
    };
    crate::MultiScenario {
        network: NetworkPlan::Segmented(Box::new(plan(b))),
        seed,
        pairs: vec![pair(0, 0), pair(1, offset_us)],
    }
}

/// 会话时长（微秒）。
#[must_use]
pub fn duration_us(s: &Scenario) -> u64 {
    let frames: u64 = s.phases.iter().map(|p| u64::from(p.frames)).sum();
    frames * 1_000_000 / u64::from(s.fps.max(1))
}

/// 一次卡顿（等待超过 [`FREEZE_US`]）的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// 尺寸变了的关键帧（控制端画面区域、编码分辨率）。
    Resize,
    /// 有帧丢了之后的关键帧。
    LossKey,
    /// 别的原因的关键帧。
    OtherKey,
    /// 帧超过了自己的预算，或者收齐用了 500 ms 以上。
    BigFrame,
    /// 硬件编码器整帧丢了。
    EncoderDrop,
    /// 等的时候发送端有 500 ms 以上没发帧（在途满、等确认）。
    NotSent,
    /// 说不清。
    Other,
}

impl Cause {
    /// 全部（汇总按它列）。
    pub const ALL: [Self; 7] = [
        Self::Resize,
        Self::LossKey,
        Self::OtherKey,
        Self::BigFrame,
        Self::EncoderDrop,
        Self::NotSent,
        Self::Other,
    ];

    /// 名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Resize => "尺寸变了的关键帧",
            Self::LossKey => "丢帧后的关键帧",
            Self::OtherKey => "别的关键帧",
            Self::BigFrame => "超预算的大帧",
            Self::EncoderDrop => "编码器丢帧",
            Self::NotSent => "发送端没发",
            Self::Other => "说不清",
        }
    }

    /// 由关键帧的原因分类。
    #[must_use]
    pub fn of_key(reason: &str) -> Self {
        if reason.contains("尺寸") || reason.contains("窗口") || reason.contains("分辨率") {
            Self::Resize
        } else if reason.contains("丢") {
            Self::LossKey
        } else {
            Self::OtherKey
        }
    }
}

/// 一次卡顿。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stall {
    /// 画面变的时刻（毫秒）。
    pub since_ms: u64,
    /// 等了多久（毫秒）。
    pub wait_ms: u64,
    /// 当时的操作。
    pub action: Action,
    /// 原因。
    pub cause: Cause,
    /// 说明（相关帧的大小、收齐用时、关键帧原因）。
    pub detail: String,
}

/// 时间加权的分位：`segs` 是（值, 持续微秒）。
#[must_use]
pub fn weighted_quantile(segs: &[(u64, u64)], permille: u64) -> u64 {
    let mut v: Vec<(u64, u64)> = segs.iter().copied().filter(|s| s.1 > 0).collect();
    v.sort_unstable();
    let total: u64 = v.iter().map(|s| s.1).sum();
    let want = total.saturating_mul(permille) / 1000;
    let mut acc = 0u64;
    for (value, us) in &v {
        acc = acc.saturating_add(*us);
        if acc > want {
            return *value;
        }
    }
    v.last().map_or(0, |s| s.0)
}

/// 普通分位（不加权）。
#[must_use]
pub fn quantile(values: &[u64], permille: u64) -> u64 {
    let mut v = values.to_vec();
    v.sort_unstable();
    let n = u64::try_from(v.len()).unwrap_or(0);
    let i =
        usize::try_from((n.saturating_mul(permille) / 1000).min(n.saturating_sub(1))).unwrap_or(0);
    v.get(i).copied().unwrap_or(0)
}

/// 一次运行的汇总。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// 超过 1 秒的冻结。
    pub freezes_1s: u64,
    /// 超过 [`FREEZE_US`] 的等待。
    pub stalls_200ms: u64,
    /// 最长等待（毫秒）。
    pub max_wait_ms: u64,
    /// 全部等待的 p50 / p95（毫秒）。
    pub wait_ms: (u64, u64),
    /// 输入阶段（点、打字、开合弹窗）的“操作到画面” p50 / p95（毫秒）。
    pub input_ms: (u64, u64),
    /// 关键帧：（原因, 个数, 字节中位, 最大字节）。
    pub keyframes: Vec<(String, u64, u64, u64)>,
    /// 帧大小 p50 / p90 / 最大（字节）。
    pub frame_bytes: (u64, u64, u64),
    /// 收齐用时 p50 / p95 / 最大（毫秒）。
    pub assembly_ms: (u64, u64, u64),
    /// 容量估计（时间加权）中位 / p95 / 最大（kbps）。
    pub estimate_kbps: (u64, u64, u64),
    /// 估计 ÷ 真实持续容量（千分比，时间加权）：中位、p95。
    pub ratio_permille: (u64, u64),
    /// 估计高于真实持续容量 1.5 倍、2 倍的时间占比（千分比）。
    pub over_permille: (u64, u64),
    /// 码率（逐帧）中位 / 最大（kbps）。
    pub rate_kbps: (u64, u64),
    /// 编码器：交帧次数、丢帧次数、给的码率中位 / 最大（kbps）、给的码率在 20 Mbps 以上的交帧占比（千分比）。
    pub vt: (u64, u64, u64, u64, u64),
    /// 每次卡顿。
    pub stalls: Vec<Stall>,
    /// 每次输入（打字、指针、开关）的等待拆开（[`split_input`]）。
    pub inputs: Vec<InputSplit>,
    /// 硬件编码器整帧丢掉的每一次（看为什么丢）。
    pub drops: Vec<VtEvent>,
}

/// 一次输入等待拆成几段（都从画面变的那一刻算起，微秒）：
/// 画面变了 → 显示它的那一帧从编码器出来（`encoded`）→ 交给节奏器（`queued`）→ 第一个、最后一个数据分片发出
/// （`first_sent`、`last_sent`）→ 显示（`wait`）。没有的段为 `None`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputSplit {
    /// 当时的操作。
    pub action: Action,
    /// 画面变的时刻。
    pub since_us: u64,
    /// 等了多久。
    pub wait_us: u64,
    pub encoded_us: Option<u64>,
    pub queued_us: Option<u64>,
    pub first_sent_us: Option<u64>,
    pub last_sent_us: Option<u64>,
    /// 其间硬件编码器整帧丢了几次，第一次丢在什么时候（从画面变的时刻算）。
    pub drops: u32,
    pub first_drop_us: Option<u64>,
    /// 显示它的那一帧：字节、是不是关键帧。
    pub bytes: u64,
    pub key: bool,
}

/// 把一次等待按 [`InputSplit`] 拆开。`vt` 是这一对的交帧记录。
#[must_use]
pub fn split_input(o: &Outcome, vt: &[VtEvent], w: &crate::WaitRecord) -> InputSplit {
    let since = w.since_us;
    let frame = usize::try_from(w.frame_id)
        .ok()
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| o.frame_log.get(i));
    let rel = |t: Option<u64>| t.map(|t| t.saturating_sub(since));
    let end = frame.map_or(since.saturating_add(w.wait_us), |f| f.at_us);
    let dropped: Vec<u64> = vt
        .iter()
        .filter(|e| e.dropped && e.at_us >= since && e.at_us <= end)
        .map(|e| e.at_us)
        .collect();
    InputSplit {
        action: w.action,
        since_us: since,
        wait_us: w.wait_us,
        encoded_us: rel(frame.map(|f| f.at_us)),
        queued_us: rel(frame.and_then(|f| f.queued_us)),
        first_sent_us: rel(frame.and_then(|f| f.first_sent_us)),
        last_sent_us: rel(frame.and_then(|f| f.last_sent_us)),
        drops: u32::try_from(dropped.len()).unwrap_or(u32::MAX),
        first_drop_us: rel(dropped.first().copied()),
        bytes: frame.map_or(0, |f| f.bytes),
        key: frame.is_some_and(|f| f.key),
    }
}

/// 估计的时间线：（时刻, 容量估计），取自记录里的测量。
#[must_use]
pub fn estimates(record: &[u8]) -> Vec<(u64, u64)> {
    let Ok(rec) = Recording::parse(record) else {
        return Vec::new();
    };
    let mut v: Vec<(u64, u64)> = rec
        .entries
        .iter()
        .filter_map(|e| {
            if let Record::Measure(m) = &e.record {
                Some((e.at_us, m.capacity_after_bps))
            } else {
                None
            }
        })
        .collect();
    v.sort_by_key(|x| x.0);
    v
}

/// 由时间线得到分段（值, 持续），到 `end_us` 为止。
#[must_use]
pub fn segments(series: &[(u64, u64)], end_us: u64) -> Vec<(u64, u64)> {
    series
        .iter()
        .zip(
            series
                .iter()
                .skip(1)
                .map(|x| x.0)
                .chain(std::iter::once(end_us)),
        )
        .map(|((at, value), next)| (*value, next.saturating_sub(*at)))
        .collect()
}

const INPUT: [Action; 3] = [Action::Typing, Action::Pointer, Action::Toggle];

/// 汇总一次运行：`record` 是 [`crate::run_recorded`] 的记录，`vt` 是这次的交帧（[`crate::vt_like::take_log`]），
/// `truth_bps` 是真实持续容量，`end_us` 是会话时长。
#[must_use]
pub fn analyse(o: &Outcome, record: &[u8], vt: &[VtEvent], truth_bps: u64, end_us: u64) -> Report {
    let waits: Vec<u64> = o.wait_log.iter().map(|w| w.wait_us).collect();
    let input: Vec<u64> = o
        .wait_log
        .iter()
        .filter(|w| INPUT.contains(&w.action))
        .map(|w| w.wait_us)
        .collect();
    let mut keys: Vec<(String, Vec<u64>)> = Vec::new();
    for f in o.frame_log.iter().filter(|f| f.key) {
        let reason = if f.key_reason.is_empty() {
            "（没说）"
        } else {
            f.key_reason
        };
        match keys.iter_mut().find(|(r, _)| r == reason) {
            Some((_, v)) => v.push(f.bytes),
            None => keys.push((reason.to_owned(), vec![f.bytes])),
        }
    }
    let bytes: Vec<u64> = o.frame_log.iter().map(|f| f.bytes).collect();
    let assembly: Vec<u64> = o.frame_log.iter().filter_map(|f| f.assembly_us).collect();
    let segs = segments(&estimates(record), end_us);
    let truth = truth_bps.max(1);
    let ratio: Vec<(u64, u64)> = segs
        .iter()
        .map(|(v, us)| (v.saturating_mul(1000) / truth, *us))
        .collect();
    let total: u64 = segs.iter().map(|s| s.1).sum::<u64>().max(1);
    let over = |x: u64| {
        ratio
            .iter()
            .filter(|(r, _)| *r > x)
            .map(|s| s.1)
            .sum::<u64>()
            .saturating_mul(1000)
            / total
    };
    let rates: Vec<u64> = o.frame_log.iter().map(|f| f.rate_bps).collect();
    let vt_bps: Vec<u64> = vt.iter().map(|e| e.bps).collect();
    let n = u64::try_from(vt.len()).unwrap_or(0);
    let high = u64::try_from(vt.iter().filter(|e| e.bps >= 20_000_000).count()).unwrap_or(0);
    let count = |pred: &dyn Fn(u64) -> bool| {
        u64::try_from(waits.iter().filter(|w| pred(**w)).count()).unwrap_or(0)
    };
    Report {
        freezes_1s: count(&|w| w > 1_000_000),
        stalls_200ms: count(&|w| w > FREEZE_US),
        max_wait_ms: waits.iter().copied().max().unwrap_or(0) / 1000,
        wait_ms: (quantile(&waits, 500) / 1000, quantile(&waits, 950) / 1000),
        input_ms: (quantile(&input, 500) / 1000, quantile(&input, 950) / 1000),
        keyframes: keys
            .into_iter()
            .map(|(r, v)| {
                let max = v.iter().copied().max().unwrap_or(0);
                (
                    r,
                    u64::try_from(v.len()).unwrap_or(0),
                    quantile(&v, 500),
                    max,
                )
            })
            .collect(),
        frame_bytes: (
            quantile(&bytes, 500),
            quantile(&bytes, 900),
            bytes.iter().copied().max().unwrap_or(0),
        ),
        assembly_ms: (
            quantile(&assembly, 500) / 1000,
            quantile(&assembly, 950) / 1000,
            assembly.iter().copied().max().unwrap_or(0) / 1000,
        ),
        estimate_kbps: (
            weighted_quantile(&segs, 500) / 1000,
            weighted_quantile(&segs, 950) / 1000,
            segs.iter().map(|s| s.0).max().unwrap_or(0) / 1000,
        ),
        ratio_permille: (
            weighted_quantile(&ratio, 500),
            weighted_quantile(&ratio, 950),
        ),
        over_permille: (over(1500), over(2000)),
        rate_kbps: (
            quantile(&rates, 500) / 1000,
            rates.iter().copied().max().unwrap_or(0) / 1000,
        ),
        vt: (
            n,
            u64::try_from(vt.iter().filter(|e| e.dropped).count()).unwrap_or(0),
            quantile(&vt_bps, 500) / 1000,
            vt_bps.iter().copied().max().unwrap_or(0) / 1000,
            high.saturating_mul(1000) / n.max(1),
        ),
        stalls: o
            .wait_log
            .iter()
            .filter(|w| w.wait_us > FREEZE_US)
            .map(|w| classify(o, vt, w.since_us, w.wait_us, w.action, w.frame_id))
            .collect(),
        inputs: o
            .wait_log
            .iter()
            .filter(|w| INPUT.contains(&w.action))
            .map(|w| split_input(o, vt, w))
            .collect(),
        drops: vt.iter().copied().filter(|e| e.dropped).collect(),
    }
}

/// 一次卡顿的原因，从逐帧记录里找（顺序就是优先级）：
/// 1. 等的时候发出的第一个关键帧（含结束等待的那一帧）：按它的原因分尺寸变了、丢帧后、别的；
/// 2. 有帧超过自己的预算，或结束等待的帧收齐用了 500 ms 以上：超预算的大帧；
/// 3. 等的时候硬件编码器整帧丢过：编码器丢帧；
/// 4. 等的时候有 500 ms 以上没发帧：发送端没发；
/// 5. 都不是：说不清。
#[must_use]
pub fn classify(
    o: &Outcome,
    vt: &[VtEvent],
    since: u64,
    wait: u64,
    action: Action,
    frame_id: u32,
) -> Stall {
    let end = since.saturating_add(wait);
    let during: Vec<&crate::FrameRecord> = o
        .frame_log
        .iter()
        .filter(|f| f.at_us >= since && f.at_us <= end)
        .collect();
    let last = usize::try_from(frame_id)
        .ok()
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| o.frame_log.get(i));
    let describe = |f: &crate::FrameRecord| {
        format!(
            "{} ms 编的{} {} KB（预算 {} KB，QP {}，{}×{}）收齐 {} ms",
            f.at_us / 1000,
            if f.key { "关键帧" } else { "帧" },
            f.bytes / 1000,
            f.budget / 1000,
            f.qp.map_or("-".to_owned(), |q| q.to_string()),
            f.size.0,
            f.size.1,
            f.assembly_us
                .map_or("-".to_owned(), |a| (a / 1000).to_string()),
        )
    };
    // 等待开始前编的、开始后才显示的帧：后面的帧堵在它身后（例如 3 Mbps 上 480 KB 的全屏关键帧要发
    // 1.3 秒）。先看它们：只看等待期间编的帧，会把原因记到堵在后面的普通帧头上。
    let blocking: Vec<&crate::FrameRecord> = o
        .frame_log
        .iter()
        .filter(|f| f.at_us < since && f.shown_us.is_some_and(|s| s > since))
        .collect();
    let over = |f: &&crate::FrameRecord| f.budget > 0 && f.bytes > u64::from(f.budget);
    let key = blocking
        .iter()
        .chain(&during)
        .copied()
        .find(|f| f.key);
    let big = blocking
        .iter()
        .chain(&during)
        .copied()
        .find(over)
        .or_else(|| last.filter(|f| f.assembly_us.is_some_and(|a| a >= 500_000)));
    let drops = vt
        .iter()
        .filter(|e| e.dropped && e.at_us >= since && e.at_us <= end)
        .count();
    let mut sent: Vec<u64> = during.iter().map(|f| f.at_us).collect();
    sent.insert(0, since);
    sent.push(end);
    let longest_gap = sent.windows(2).filter_map(|w| match w {
        [a, b] => Some(b.saturating_sub(*a)),
        _ => None,
    });
    let longest_gap = longest_gap.max().unwrap_or(0);
    let (cause, detail) = if let Some(k) = key {
        (
            Cause::of_key(k.key_reason),
            format!("{}：{}", k.key_reason, describe(k)),
        )
    } else if let Some(f) = big {
        (Cause::BigFrame, describe(f))
    } else if drops > 0 {
        (Cause::EncoderDrop, format!("编码器丢了 {drops} 帧"))
    } else if longest_gap >= 500_000 {
        (
            Cause::NotSent,
            format!("最长 {} ms 没发帧", longest_gap / 1000),
        )
    } else {
        (
            Cause::Other,
            last.map_or_else(|| "没有结束的帧".to_owned(), describe),
        )
    };
    Stall {
        since_ms: since / 1000,
        wait_ms: wait / 1000,
        action,
        cause,
        detail,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::{FrameRecord, WaitRecord};

    fn frame(at_us: u64, bytes: u64, key: bool, reason: &'static str, budget: u32) -> FrameRecord {
        FrameRecord {
            at_us,
            bytes,
            key,
            key_reason: reason,
            qp: Some(30),
            size: (2880, 1800),
            budget,
            rate_bps: 3_000_000,
            changed: true,
            assembly_us: Some(20_000),
            shown_us: None,
            queued_us: None,
            first_sent_us: None,
            last_sent_us: None,
        }
    }

    #[test]
    fn the_plan_puts_the_bucket_on_the_relay_and_the_batching_on_the_phone() {
        let a = plan(Bottleneck::RelayCap {
            burst_bytes: 110_000,
        });
        let public = a.start.segment(Segment::Public);
        assert_eq!(
            public.forward.policer,
            Some(Policer {
                rate_bps: RELAY_RATE_BPS,
                burst_bytes: 110_000
            })
        );
        // 进中继的方向不限速
        assert_eq!(public.reverse.policer, None);
        let b = plan(Bottleneck::CellBatch);
        assert_eq!(b.start.segment(Segment::Public).forward.policer, None);
        let cell = &b.start.segment(Segment::BEgress).forward;
        assert_eq!(cell.receiver.batch_us, BATCH_READ_US);
        assert_eq!(
            cell.bottleneck.capacity,
            Capacity::Poisson {
                rate_bps: BATCH_RATE_BPS,
                opportunity_bytes: BATCH_GRANT_BYTES
            }
        );
        // 两个变体的持续容量一样
        let cap = Bottleneck::RelayCap {
            burst_bytes: 66_000,
        };
        assert_eq!(cap.sustained_bps(), Bottleneck::CellBatch.sustained_bps());
        assert_eq!(Bottleneck::CellBatch.name(), "cell-batch");
        assert_eq!(cap.name(), "relay-cap-66k");
        let m = shared(4, 110_000, 5_000_000);
        assert_eq!(m.pairs.len(), 2);
        assert_eq!(m.pairs[1].start_us, 5_000_000);
        assert_ne!(m.pairs[0].scenario.seed, m.pairs[1].scenario.seed);
        assert_ne!(m.pairs[0].scenario.name, m.pairs[1].scenario.name);
        // 上行丢包、往返约 43 ms
        assert!(matches!(
            a.start.segment(Segment::BEgress).reverse.loss,
            Loss::Burst {
                loss_ppm: 15_000,
                ..
            }
        ));
        let s = scenario(3, cap);
        assert_eq!(s.network.base_one_way_us(), 21_000);
        assert_eq!(
            (s.width, s.height, s.fps, s.hidpi, s.seed),
            (2880, 1800, 60, 2, 3)
        );
        assert_eq!(s.hw, HwModel::VtLike);
        assert_eq!(s.views.len(), 5);
        assert_eq!(duration_us(&s), 85_000_000);
    }

    #[test]
    fn quantiles_weight_by_time() {
        // 1 Mbps 持续 9 秒、30 Mbps 持续 1 秒：中位 1 Mbps，p95 30 Mbps
        let segs = segments(&[(0, 1_000_000), (9_000_000, 30_000_000)], 10_000_000);
        assert_eq!(segs, vec![(1_000_000, 9_000_000), (30_000_000, 1_000_000)]);
        assert_eq!(weighted_quantile(&segs, 500), 1_000_000);
        assert_eq!(weighted_quantile(&segs, 950), 30_000_000);
        assert_eq!(weighted_quantile(&[], 500), 0);
        assert_eq!(quantile(&[5, 1, 3], 500), 3);
        assert_eq!(quantile(&[], 500), 0);
        assert!(estimates(b"not a record").is_empty());
    }

    #[test]
    fn stalls_are_explained_by_the_frames_around_them() {
        let mut o = crate::run(&Scenario::fixed(
            "t",
            vec![Phase {
                action: Action::Idle,
                frames: 3,
            }],
        ))
        .unwrap();
        o.frame_log = vec![
            frame(1_000_000, 200_000, true, "控制端窗口大小变了", 50_000),
            frame(2_000_000, 120_000, false, "", 50_000),
            frame(3_000_000, 5_000, false, "", 50_000),
            frame(
                4_000_000,
                5_000,
                true,
                "有帧丢了（接收端解不了后面的帧）",
                50_000,
            ),
        ];
        o.frame_log[2].assembly_us = Some(800_000);
        let wait = |since_us, wait_us, frame_id| WaitRecord {
            since_us,
            wait_us,
            action: Action::Scrolling,
            frame_id,
        };
        o.wait_log = vec![
            wait(900_000, 1_200_000, 1),
            wait(1_900_000, 300_000, 2),
            wait(2_900_000, 300_000, 3),
            wait(3_900_000, 300_000, 4),
            wait(5_000_000, 300_000, 4),
            wait(6_000_000, 900_000, 9),
            wait(7_000_000, 100_000, 4),
        ];
        o.wait_log[5].action = Action::Typing;
        let vt = [VtEvent {
            pair: 0,
            at_us: 5_100_000,
            bps: 30_000_000,
            size: (2880, 1800),
            dropped: true,
            bytes: 0,
            key: false,
            qp: 30,
            max_qp: 30,
            predicted: 0,
            fill: 0,
            window: 0,
        }];
        let r = analyse(&o, b"", &vt, 4_000_000, 10_000_000);
        let causes: Vec<Cause> = r.stalls.iter().map(|s| s.cause).collect();
        assert_eq!(
            causes,
            vec![
                Cause::Resize,
                Cause::BigFrame,
                Cause::BigFrame,
                Cause::LossKey,
                Cause::EncoderDrop,
                Cause::NotSent,
            ]
        );
        assert!(
            r.stalls[0].detail.contains("200 KB"),
            "{}",
            r.stalls[0].detail
        );
        assert_eq!((r.freezes_1s, r.stalls_200ms, r.max_wait_ms), (1, 6, 1200));
        assert_eq!(r.input_ms, (900, 900));
        assert_eq!(r.keyframes.len(), 2);
        assert_eq!(r.frame_bytes.2, 200_000);
        assert_eq!(r.assembly_ms.2, 800);
        assert_eq!(r.vt, (1, 1, 30_000, 30_000, 1000));
        // 没有记录：估计为 0
        assert_eq!(r.estimate_kbps, (0, 0, 0));
        for c in Cause::ALL {
            assert!(!c.name().is_empty());
        }
        assert_eq!(Cause::of_key("编码器自己出的"), Cause::OtherKey);
        // 说不清：等的时候有帧在发、不是关键帧、没超预算
        let s = classify(&o, &[], 2_950_000, 100_000, Action::Typing, 3);
        assert_eq!(s.cause, Cause::BigFrame);
        let s = classify(&o, &[], 3_100_000, 300_000, Action::Typing, 0);
        assert_eq!(s.cause, Cause::Other);

        // 等待开始前编的大关键帧还没显示：原因记在它头上，不记在堵在它后面的普通帧头上
        let mut resize = frame(12_180_000, 482_000, true, "编码分辨率变了", 9_000);
        resize.shown_us = Some(14_000_000);
        let mut small = frame(13_000_000, 12_000, false, "", 8_000);
        small.shown_us = Some(14_100_000);
        let mut done = frame(12_000_000, 5_000, false, "", 8_000);
        done.shown_us = Some(12_100_000);
        o.frame_log = vec![done, resize, small];
        let s = classify(&o, &[], 12_499_000, 1_600_000, Action::Pointer, 3);
        assert_eq!(s.cause, Cause::Resize, "{}", s.detail);
        assert!(s.detail.contains("482 KB"), "{}", s.detail);
        // 显示得比等待开始早的帧不算
        o.frame_log[1].shown_us = Some(12_400_000);
        o.frame_log[1].budget = 0;
        let s = classify(&o, &[], 12_499_000, 1_600_000, Action::Pointer, 3);
        assert_eq!(s.cause, Cause::BigFrame, "{}", s.detail);
        assert!(s.detail.contains("12 KB"), "{}", s.detail);
    }
}
