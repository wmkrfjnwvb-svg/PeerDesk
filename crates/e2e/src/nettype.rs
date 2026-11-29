//! A3-2：网络类型和抽样器（`docs/research/Q-redesign/a3-plan.md` 第 1 节）。
//!
//! 一个网络类型 = 五段（A 局域网、A 出口、公网、B 出口、B 局域网）上每一层参数的**分布**；
//! [`sample`] 把（类型，种子）变成一个分段路径的世界（[`SegmentedPlan`]），同时交回抽到的参数（[`Drawn`]），给核对分布用（A3-2c）。
//!
//! 画面从 A 走到 B（A 是被控端）：A 出口段的正向是 A 的上行，B 出口段的正向是 B 的下行；
//! 局域网段的正向在 A 端是“设备 → 路由器”，在 B 端是“路由器 → 设备”。
//!
//! 出处是 `docs/research/industry-network-types.md`（下面写“类型调研第 N 节”）。没有一手数据的地方都标了**假设**，
//! 这些数 A4 用会话记录校准。分布的形状（a3-plan 第 1.1 节）：容量对数均匀，延迟均匀，队列是有 AQM / 没有 AQM 的两个分量的混合。
//!
//! 随机数：每一组参数一条自己的流（`stream_seed(种子, 正向, "a3/<组名>")`），改一组的抽法不动别的组；
//! 对数均匀用整数定点（Q40）的 ln、exp，只有加减乘除，跨平台逐位相同。

use peerdesk_core::path::rng::{stream_seed, Dir};
use peerdesk_core::path::segments::{Segment, SegmentRoute, SegmentedConfig};
use peerdesk_core::path::{
    Aqm, BottleneckConfig, Capacity, CrossOptions, CrossSpec, Delay, DirConfig, Loss, Noise,
    PathConfig, Pdv, Policer, QueueLimit, TcpConfig, Trace,
};
use peerdesk_core::sim::{Doze, Rng, Spikes};
use peerdesk_core::time::Time;

use crate::{SegmentCross, SegmentedPlan};

/// 接入类型（每一端一个，局域网段和出口段一起定；a3-plan 第 1.1 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Access {
    /// 有线 + 光纤。
    Fiber,
    /// Wi-Fi + 有线宽带（cable）。
    WifiCable,
    /// Wi-Fi + DSL。
    WifiDsl,
    /// 蜂窝（手机热点或固定无线接入）。合成的这一档按 4G 的范围；5G 毫米波用 Lumos5G 的轨迹成员（a3-plan 第 19 节）。
    Cellular,
    /// Starlink。
    Starlink,
    /// 酒店、咖啡馆、企业网：拥挤的 Wi-Fi 加限速的共享出口。
    Hotel,
}

impl Access {
    /// 全部，按固定顺序。
    pub const ALL: [Self; 6] = [
        Self::Fiber,
        Self::WifiCable,
        Self::WifiDsl,
        Self::Cellular,
        Self::Starlink,
        Self::Hotel,
    ];

    /// 名字（清单和报告里用）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Fiber => "fiber",
            Self::WifiCable => "wifi-cable",
            Self::WifiDsl => "wifi-dsl",
            Self::Cellular => "cellular",
            Self::Starlink => "starlink",
            Self::Hotel => "hotel",
        }
    }

    /// 可信度（a3-plan 第 1.1 节的最后一列）。
    #[must_use]
    pub const fn confidence(self) -> &'static str {
        match self {
            Self::Fiber => "高",
            Self::WifiCable | Self::WifiDsl => "中",
            Self::Cellular => "中低",
            Self::Starlink | Self::Hotel => "低",
        }
    }
}

/// 公网类型（中间一段；a3-plan 第 1.2 节，中继两档是主会话第 9 节加的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Public {
    /// 同城：单程 2–10 ms（假设）。
    Metro,
    /// 同国：单程 10–40 ms（FCC 空闲 RTT 的减法，类型调研第 3 节）。
    Domestic,
    /// 跨洋：单程 100–300 ms，丢包 0–0.5%（RFC 8868 的 150、300 ms 档）。
    Ocean,
    /// 经过同城中继：同城之上多绕一段（单程 +2–8 ms）加中继自己的排队（假设）。
    RelayMetro,
    /// 经过跨洋中继：跨洋之上多绕一段（单程 +10–30 ms）加中继自己的排队（假设）。
    RelayOcean,
}

impl Public {
    /// 全部，按固定顺序。
    pub const ALL: [Self; 5] = [
        Self::Metro,
        Self::Domestic,
        Self::Ocean,
        Self::RelayMetro,
        Self::RelayOcean,
    ];

    /// 名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Metro => "metro",
            Self::Domestic => "domestic",
            Self::Ocean => "ocean",
            Self::RelayMetro => "relay-metro",
            Self::RelayOcean => "relay-ocean",
        }
    }
}

/// Wi-Fi 拥挤程度（a3-plan 第 1.3 节）：两档的尖峰密度对上腾讯 BLADE（NSDI 2026）帧延迟 > 200 ms 的比例
/// 0.08%（周边 2 个 AP）和 1.34%（≥ 8 个 AP）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WifiLevel {
    /// 安静。
    Quiet,
    /// 拥挤。
    Crowded,
}

/// 一端家里（或办公室里）的其他流量（a3-plan 第 1.4 节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Home {
    /// 有人看视频：这一端出口下行一阵一阵的下载。
    pub video: bool,
    /// 有人上传（云盘同步）：这一端出口上行一条长 TCP。
    pub upload: bool,
    /// 有人开网页：这一端出口下行 RFC 8868 的短连接。
    pub web: bool,
}

/// 出口队列的 AQM 怎么定（a3-plan 第 1.1 节：比例没有数据，先取 50%；主会话第 9 节要求做 0% 和 100% 的敏感性检查）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AqmMix {
    /// 每个出口队列按 50% 抽（假设）；美国线缆上行除外，默认开 DOCSIS-PIE（见 `access` 里线缆的注释）。
    Half,
    /// 都没有 AQM（丢尾）。
    Never,
    /// 都开 AQM（CoDel；线缆上行是 DOCSIS-PIE）。
    Always,
}

/// 哪一端。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum End {
    /// 被控端（画面的发送端）。
    A,
    /// 控制端。
    B,
}

/// 一个网络类型（一个格子）：两端的接入、中间的公网、Wi-Fi 档、家里的流量、切网络。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NetType {
    /// A 端接入。
    pub a: Access,
    /// B 端接入。
    pub b: Access,
    /// 公网。
    pub public: Public,
    /// A 端 Wi-Fi 的档（A 端接入不用 Wi-Fi 时不用）。
    pub a_wifi: WifiLevel,
    /// B 端 Wi-Fi 的档。
    pub b_wifi: WifiLevel,
    /// A 端家里的流量。
    pub a_home: Home,
    /// B 端家里的流量。
    pub b_home: Home,
    /// 切网络：哪一端在会话中间切到哪种接入（a3-plan 第 1.5 节）。
    pub switch: Option<(End, Access)>,
    /// AQM 的比例。
    pub aqm: AqmMix,
}

impl NetType {
    /// 两端同一种接入、安静的 Wi-Fi、家里没有别的流量、不切网络、AQM 按 50%。
    #[must_use]
    pub const fn both(access: Access, public: Public) -> Self {
        Self {
            a: access,
            b: access,
            public,
            a_wifi: WifiLevel::Quiet,
            b_wifi: WifiLevel::Quiet,
            a_home: Home {
                video: false,
                upload: false,
                web: false,
            },
            b_home: Home {
                video: false,
                upload: false,
                web: false,
            },
            switch: None,
            aqm: AqmMix::Half,
        }
    }
}

/// 一端抽到的参数（核对分布用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EndDrawn {
    /// 局域网段的速率（比特每秒；理想局域网是 0，表示不限）。
    pub lan_bps: u64,
    /// 局域网段的单程（微秒）。
    pub lan_one_way_us: u64,
    /// 出口的上行、下行平均速率（比特每秒；轨迹类是轨迹的平均）。
    pub up_bps: u64,
    /// 下行。
    pub down_bps: u64,
    /// 出口单程（微秒；Starlink 是第一个周期的）。
    pub egress_one_way_us: u64,
    /// 上行、下行的队列上限（微秒）。
    pub up_queue_us: u64,
    /// 下行队列上限。
    pub down_queue_us: u64,
    /// 上行、下行是否开 AQM。
    pub up_aqm: bool,
    /// 下行是否开 AQM。
    pub down_aqm: bool,
}

/// 抽到的参数（核对分布用，报告里可以追到每个数）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Drawn {
    /// A 端。
    pub a: EndDrawn,
    /// B 端。
    pub b: EndDrawn,
    /// 公网单程（微秒）。
    pub public_one_way_us: u64,
    /// 公网丢包（百万分比）。
    pub public_loss_ppm: u32,
    /// 交叉流（段，说明）。
    pub cross: Vec<(Segment, String)>,
    /// 切网络：（时刻微秒，中断微秒）。
    pub switch: Option<(u64, u64)>,
}

// ---------------------------------------------------------------- 抽样的工具

/// Q40 定点的 1。
const ONE: u128 = 1 << 40;
/// ln 2，Q40（0.6931471805599453 × 2^40 四舍五入）。
const LN2: u128 = 762_123_384_786;

/// ln(x)，x 是 Q40 且不小于 1：先除到 [1, 2)，再用 ln m = 2·atanh((m − 1)/(m + 1)) 的级数。
fn ln_q(mut x: u128) -> u128 {
    let mut k: u128 = 0;
    while x >= 2 * ONE {
        x >>= 1;
        k += 1;
    }
    let t = ((x.saturating_sub(ONE)) << 40) / (x + ONE);
    let t2 = (t * t) >> 40;
    let mut term = t;
    let mut sum: u128 = 0;
    for i in 0..30u128 {
        sum += term / (2 * i + 1);
        term = (term * t2) >> 40;
    }
    2 * sum + k * LN2
}

/// exp(y)，y 是 Q40 且不小于 0：y = n·ln2 + f，exp(f) 用泰勒级数，再左移 n 位。
fn exp_q(y: u128) -> u128 {
    let n = y / LN2;
    let f = y - n * LN2;
    let mut term = ONE;
    let mut sum = ONE;
    for i in 1..30u128 {
        term = (term * f) >> 40;
        term /= i;
        sum += term;
    }
    sum << n.min(60)
}

/// 一组参数的随机数流。
#[derive(Debug, Clone)]
struct Draw {
    rng: Rng,
}

impl Draw {
    fn new(seed: u64, group: &str) -> Self {
        Self {
            rng: Rng::new(stream_seed(seed, Dir::Forward, &format!("a3/{group}"))),
        }
    }

    /// [lo, hi] 里均匀。
    fn uniform(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.rng.below(hi.saturating_sub(lo).saturating_add(1))
    }

    /// [lo, hi] 里对数均匀（lo > 0）。
    fn log_uniform(&mut self, lo: u64, hi: u64) -> u64 {
        let lo = lo.max(1);
        if hi <= lo {
            return lo;
        }
        let ratio = (u128::from(hi) << 40) / u128::from(lo);
        let u = (u128::from(self.rng.below(1_000_000)) << 40) / 1_000_000;
        let y = (u * ln_q(ratio)) >> 40;
        let v = (u128::from(lo) * exp_q(y)) >> 40;
        u64::try_from(v).unwrap_or(hi).clamp(lo, hi)
    }

    /// 千分之 `permille` 的概率为真。
    fn chance(&mut self, permille: u16) -> bool {
        self.rng.chance(permille)
    }

    /// 从几个里均匀挑一个。
    fn pick<T: Copy>(&mut self, items: &[T]) -> Option<T> {
        let n = u64::try_from(items.len()).unwrap_or(0);
        let i = usize::try_from(self.rng.below(n.max(1))).unwrap_or(0);
        items.get(i).copied()
    }
}

const MS: u64 = 1_000;
const MBPS: u64 = 1_000_000;

// ---------------------------------------------------------------- 各段

/// 一个方向的瓶颈：匀速 `rate_bps`，队列上限 `queue_us`，开不开 CoDel。
fn bottleneck(capacity: Capacity, queue_us: u64, aqm: bool) -> BottleneckConfig {
    BottleneckConfig {
        capacity,
        limit: QueueLimit::delay(queue_us),
        aqm: if aqm { Aqm::codel() } else { Aqm::TailDrop },
    }
}

/// 理想局域网：1 Gbps，单程 0.25 ms，没有噪声。
fn ideal_lan() -> (PathConfig, u64, u64) {
    let dir = DirConfig {
        bottleneck: bottleneck(
            Capacity::Constant {
                rate_bps: 1_000 * MBPS,
            },
            10 * MS,
            false,
        ),
        delay: Delay::Fixed(250),
        ..DirConfig::default()
    };
    (PathConfig::symmetric(dir), 1_000 * MBPS, 250)
}

/// Wi-Fi 局域网段（a3-plan 第 1.3 节）。`toward_device` 是“路由器 → 设备”的方向（省电唤醒只在这个方向）。
/// - 速率：安静 30–300 Mbps、拥挤 10–100 Mbps，对数均匀（**假设**：类型调研第 2 节没有可用的分布）；
/// - 单程 1–3 ms（假设）；
/// - 不乱序抖动：RFC 8868 的 NR-BPDV，标准差安静 1–2 ms、拥挤 2–5 ms（假设）；
/// - 尖峰：每次 100 ms、延迟 200–400 ms（每次在一半到全部之间，平均 300 ms），平均间隔安静 250 s、拥挤 15 s，
///   使“延迟 > 200 ms 的时间比例”对上腾讯的两个数 0.08% 和 1.34%（长度和幅度是**假设**）。
///   比例 =（尖峰长度 + 平均延迟 − 200 ms）÷ 间隔 =（100 + 100）ms ÷ 间隔：Wi-Fi 的抖动不乱序，尖峰结束之后发的包
///   还排在被延迟的包后面，超过 200 ms 的时段比尖峰本身长（A3-2c 第一次核对时按 100 ms ÷ 间隔算，拥挤档量出来 2.4%，是这个原因）；
/// - 省电唤醒（只在路由器 → 设备）：30% 的设备开（**假设**，笔记本电池模式；手机的数是 Tip 40–205 ms，电脑没有数据），
///   空闲 100 ms 后睡、醒来最多 40–205 ms；
/// - 随机丢包 0–1%。
fn wifi_lan(d: &mut Draw, level: WifiLevel, a_end: bool) -> (PathConfig, u64, u64) {
    let (rate, pdv_std, every) = match level {
        WifiLevel::Quiet => (
            d.log_uniform(30 * MBPS, 300 * MBPS),
            d.uniform(1_000, 2_000),
            250_000 * MS,
        ),
        WifiLevel::Crowded => (
            d.log_uniform(10 * MBPS, 100 * MBPS),
            d.uniform(2_000, 5_000),
            15_000 * MS,
        ),
    };
    let one_way = d.uniform(MS, 3 * MS);
    let loss = u32::try_from(d.uniform(0, 10_000)).unwrap_or(0);
    let doze = d.chance(300).then(|| Doze {
        idle_us: 100 * MS,
        wake_us: d.uniform(40 * MS, 205 * MS),
    });
    let dir = |doze: Option<Doze>| DirConfig {
        bottleneck: bottleneck(Capacity::Constant { rate_bps: rate }, 50 * MS, false),
        loss: if loss == 0 {
            Loss::None
        } else {
            Loss::Independent { ppm: loss }
        },
        delay: Delay::Fixed(one_way),
        noise: Noise {
            spikes: Some(Spikes {
                every_us: every,
                length_us: 100 * MS,
                max_us: 400 * MS,
            }),
            doze,
            pdv: Some(Pdv { std_us: pdv_std }),
            ..Noise::default()
        },
        ..DirConfig::default()
    };
    // A 端：正向是设备 → 路由器；B 端：正向是路由器 → 设备
    let cfg = if a_end {
        PathConfig {
            forward: dir(None),
            reverse: dir(doze),
        }
    } else {
        PathConfig {
            forward: dir(doze),
            reverse: dir(None),
        }
    };
    (cfg, rate, one_way)
}

/// 出口队列：没有 AQM 时队列上限在 [lo, hi] 里均匀；有 AQM 时开 CoDel，上限取 hi（CoDel 自己把排队压在目标附近）。
fn egress_queue(d: &mut Draw, mix: AqmMix, lo: u64, hi: u64) -> (u64, bool) {
    let aqm = match mix {
        AqmMix::Half => d.chance(500),
        AqmMix::Never => false,
        AqmMix::Always => true,
    };
    let q = d.uniform(lo, hi);
    (if aqm { hi } else { q }, aqm)
}

/// 美国线缆上行的队列：默认（`Half`、`Always`）开 DOCSIS-PIE，上限取 `hi`；`Never` 时丢尾，上限在 [lo, hi] 里均匀。
/// 照样抽一次 `chance`，让后面各参数的随机数和改之前一样（只有上行的 AQM 变了）。
fn cable_upstream_queue(d: &mut Draw, mix: AqmMix, lo: u64, hi: u64) -> (u64, bool) {
    let _ = d.chance(500);
    let q = d.uniform(lo, hi);
    match mix {
        AqmMix::Half | AqmMix::Always => (hi, true),
        AqmMix::Never => (q, false),
    }
}

/// 合成的蜂窝容量轨迹：会话平均 `mean_bps`，每秒一段，每段是平均的 0.3–1.7 倍（对数均匀），共 `secs` 段，重复。
/// **假设**：A3-3 换成 UCC 4G 的吞吐轨迹（a3-plan 第 10 节）。
fn cellular_trace(d: &mut Draw, mean_bps: u64, secs: u64) -> Trace {
    let segments = (0..secs.max(1))
        .map(|_| {
            let f = d.log_uniform(300, 1_700);
            (1_000 * MS, mean_bps / 1_000 * f)
        })
        .collect();
    Trace {
        segments,
        repeat: true,
    }
}

/// 一端的出口段（`PathConfig` 的正向是“画面方向”：A 端是上行，B 端是下行）和局域网段。
#[allow(clippy::too_many_lines)]
fn access(
    seed: u64,
    end: End,
    access: Access,
    wifi: WifiLevel,
    mix: AqmMix,
    duration_us: u64,
    tag: &str,
) -> (PathConfig, PathConfig, EndDrawn) {
    let mut d = Draw::new(seed, &format!("{tag}/{}", access.name()));
    let a_end = end == End::A;
    let mut drawn = EndDrawn::default();
    let (lan, lan_bps, lan_one_way) = match access {
        Access::Fiber | Access::Cellular | Access::Starlink => ideal_lan(),
        Access::WifiCable | Access::WifiDsl => wifi_lan(&mut d, wifi, a_end),
        Access::Hotel => wifi_lan(&mut d, WifiLevel::Crowded, a_end),
    };
    drawn.lan_bps = lan_bps;
    drawn.lan_one_way_us = lan_one_way;
    // （上行 DirConfig，下行 DirConfig）
    let (up, down) = match access {
        // 有线 + 光纤：下行 100–1000、上行 20–1000 Mbps（不超过下行）；单程 3–7 ms；满载多出 +10 到 +30 ms
        // （类型调研第 3 节 FCC fiber）。下行队列没有数，**假设**同上行
        Access::Fiber => {
            let down_bps = d.log_uniform(100 * MBPS, 1_000 * MBPS);
            let up_bps = d.log_uniform(20 * MBPS, 1_000 * MBPS).min(down_bps);
            let one_way = d.uniform(3 * MS, 7 * MS);
            let (uq, ua) = egress_queue(&mut d, mix, 10 * MS, 30 * MS);
            let (dq, da) = egress_queue(&mut d, mix, 10 * MS, 30 * MS);
            fill(&mut drawn, up_bps, down_bps, one_way, (uq, ua), (dq, da));
            (
                fixed_dir(up_bps, uq, ua, one_way),
                fixed_dir(down_bps, dq, da, one_way),
            )
        }
        // Wi-Fi + 有线宽带：下行 50–300、上行 4–20 Mbps；单程 6–12 ms；上行队列 +65 到 +230 ms（没有 AQM），
        // 下行 50–380 ms（类型调研第 1、3、4 节：M-Lab P75、FCC cable、Comcast AQM）。
        // 上行 AQM：默认 DOCSIS-PIE（目标 10 ms）。出处 RFC 8034 第 2 节：DOCSIS 3.1 规范“mandates that cable modems implement”
        // PIE 的一个变体（上行），DOCSIS 3.0 只是推荐；第 4.1 节：运营商不设时目标 10 ms。RFC 没有说默认开着、也没有部署比例
        // （还写了“can be disabled if needed”），所以“美国线缆上行都开着 PIE”是**假设**：按 3.1 调制解调器、不关来算。
        // 敏感性检查（`AqmMix::Never`）时上行丢尾。下行（CMTS）不在 RFC 8034 里，还是按 50% 抽 CoDel（**假设**）
        Access::WifiCable => {
            let down_bps = d.log_uniform(50 * MBPS, 300 * MBPS);
            let up_bps = d.log_uniform(4 * MBPS, 20 * MBPS);
            let one_way = d.uniform(6 * MS, 12 * MS);
            let (uq, ua) = cable_upstream_queue(&mut d, mix, 65 * MS, 230 * MS);
            let (dq, da) = egress_queue(&mut d, mix, 50 * MS, 380 * MS);
            fill(&mut drawn, up_bps, down_bps, one_way, (uq, ua), (dq, da));
            let mut up = fixed_dir(up_bps, uq, false, one_way);
            if ua {
                up.bottleneck.aqm = Aqm::docsis_pie();
            }
            (up, fixed_dir(down_bps, dq, da, one_way))
        }
        // Wi-Fi + DSL：下行 10–50、上行 1–5 Mbps；单程 11–17 ms；上行队列 +150 到 +690 ms（类型调研第 3 节 FCC DSL）。
        // 下行队列没有数，**假设**和有线一样 50–380 ms
        Access::WifiDsl => {
            let down_bps = d.log_uniform(10 * MBPS, 50 * MBPS);
            let up_bps = d.log_uniform(MBPS, 5 * MBPS);
            let one_way = d.uniform(11 * MS, 17 * MS);
            let (uq, ua) = egress_queue(&mut d, mix, 150 * MS, 690 * MS);
            let (dq, da) = egress_queue(&mut d, mix, 50 * MS, 380 * MS);
            fill(&mut drawn, up_bps, down_bps, one_way, (uq, ua), (dq, da));
            (
                fixed_dir(up_bps, uq, ua, one_way),
                fixed_dir(down_bps, dq, da, one_way),
            )
        }
        // 4G/5G：容量按合成轨迹（会话平均下行 5–50 Mbps、上行是下行的 1/4–1/2，**假设**；A3-3 换成 UCC 4G 轨迹）；
        // 单程 15–40 ms；深队列（在途 > 1 MB 的报道）：字节上限 1–3 MB、时间上限 1 s；空闲 10 s 后第一个包多等
        // 300–550 ms（RRC 提升；空闲门限 10 s 是**假设**）（类型调研第 5 节）
        Access::Cellular => {
            let down_mean = d.log_uniform(5 * MBPS, 50 * MBPS);
            let up_mean = down_mean / d.uniform(2, 4);
            let one_way = d.uniform(15 * MS, 40 * MS);
            let bytes = d.uniform(1_000_000, 3_000_000);
            let secs = duration_us.div_ceil(1_000 * MS).max(1);
            let up_trace = cellular_trace(&mut d, up_mean, secs);
            let down_trace = cellular_trace(&mut d, down_mean, secs);
            let wake = d.uniform(300 * MS, 550 * MS);
            let dir = |trace: Trace| DirConfig {
                bottleneck: BottleneckConfig {
                    capacity: Capacity::Trace(trace),
                    limit: QueueLimit {
                        max_delay_us: Some(1_000 * MS),
                        max_bytes: Some(bytes),
                    },
                    aqm: Aqm::TailDrop,
                },
                delay: Delay::Fixed(one_way),
                noise: Noise {
                    doze: Some(Doze {
                        idle_us: 10_000 * MS,
                        wake_us: wake,
                    }),
                    ..Noise::default()
                },
                ..DirConfig::default()
            };
            fill(
                &mut drawn,
                up_mean,
                down_mean,
                one_way,
                (1_000 * MS, false),
                (1_000 * MS, false),
            );
            (dir(up_trace), dir(down_trace))
        }
        // Starlink（A3-3 按真实测量校准，2026-11-29）：Garcia、Sundberg、Brunstrom 的单向延迟数据
        // （ACM LEONET 2025，doi:10.5281/zenodo.16275284，CC BY 4.0；瑞典 Karlstad 一个无遮挡的终端，2025 年 4 月；
        // `scripts/starlink-traces.py`，每个方向 60 次测量、每次 50 秒）：
        // - 中位单向：下行 25.3–29.3 ms、上行 30.0–37.5 ms（各次测量中位的 p10–p90）；
        // - 15 秒周期之间几乎没有台阶（周期内中位的变化：下行 ±0.9 ms，上行 −3.4 到 +0.5 ms）。原来按类型调研写的
        //   “每个周期 20–40 ms 重抽”和这份数据不符，改了；
        // - 每 15 秒一阵尖峰：每个 15 秒周期里“100 ms 中位比整体中位高 5 ms 以上”的最长一段，起点绝大多数落在周期里
        //   同一个位置（下行 136 个有段的周期里 87 个、上行 180 个里 93 个在第 7–8 秒；按 +20 ms 的门槛，上行 171 个里 147 个），
        //   就是边界。下行约 75% 的周期有（136/180），长度 p50 100 ms、p90 400 ms，高出 p50 11–14 ms、p90 40–46 ms；
        //   上行每个周期都有，长度 p50 200–300 ms、p90 0.5–1.3 s，高出 p50 44–69 ms、p90 126–132 ms（范围是 +5、+10、+20 ms 三个门槛
        //   量出来的差别）。这里用对数均匀抽：下行 75% 的周期有、长度 30–400 ms、高出 4–45 ms；上行长度 100–1500 ms、高出 25–180 ms；
        // 会话开始的相位在 [0, 15 s) 均匀。速率（下行每周期 50–200、上行 5–20 Mbps）仍是**假设**，这份数据只有延迟。
        // 丢包 0.4%、突发平均 1.5 个包（约 65% 的丢包事件只丢一个，类型调研第 1 节）：这份数据的缺号不一定是丢包，没法校准
        Access::Starlink => {
            let phase = d.uniform(0, 15_000 * MS - 1);
            let periods = duration_us.div_ceil(15_000 * MS) + 1;
            let mut up_segments = Vec::new();
            let mut down_segments = Vec::new();
            let up_base = d.uniform(30_000, 37_500);
            let down_base = d.uniform(25_300, 29_300);
            let (mut up_steps, mut down_steps) = (Vec::new(), Vec::new());
            up_segments.push((phase, d.log_uniform(5 * MBPS, 20 * MBPS)));
            down_segments.push((phase, d.log_uniform(50 * MBPS, 200 * MBPS)));
            for k in 0..periods {
                let at = phase + k * 15_000 * MS;
                // 这个周期的小台阶：上行 −3 到 +1 ms，下行 ±1 ms
                let up_level = (up_base + d.uniform(0, 4 * MS)).saturating_sub(3 * MS);
                let down_level = (down_base + d.uniform(0, 2 * MS)).saturating_sub(MS);
                let (ul, uh) = (
                    d.log_uniform(100 * MS, 1_500 * MS),
                    d.log_uniform(25 * MS, 180 * MS),
                );
                let down_spike = d.chance(750);
                let (dl, dh) = (
                    d.log_uniform(30 * MS, 400 * MS),
                    d.log_uniform(4 * MS, 45 * MS),
                );
                let dh = if down_spike { dh } else { 0 };
                up_steps.push((Time(at), up_level + uh));
                up_steps.push((Time(at + ul), up_level));
                down_steps.push((Time(at), down_level + dh));
                down_steps.push((Time(at + dl), down_level));
                up_segments.push((15_000 * MS, d.log_uniform(5 * MBPS, 20 * MBPS)));
                down_segments.push((15_000 * MS, d.log_uniform(50 * MBPS, 200 * MBPS)));
            }
            let mean = |segs: &[(u64, u64)]| {
                let total: u64 = segs.iter().map(|(t, _)| *t).sum();
                let bits: u128 = segs
                    .iter()
                    .map(|(t, r)| u128::from(*t) * u128::from(*r))
                    .sum();
                u64::try_from(bits / u128::from(total.max(1))).unwrap_or(0)
            };
            let (up_mean, down_mean) = (mean(&up_segments), mean(&down_segments));
            let dir =
                |segments: Vec<(u64, u64)>, initial_us: u64, steps: Vec<(Time, u64)>| DirConfig {
                    bottleneck: bottleneck(
                        Capacity::Trace(Trace {
                            segments,
                            repeat: false,
                        }),
                        100 * MS,
                        false,
                    ),
                    loss: Loss::Burst {
                        loss_ppm: 4_000,
                        avg_burst_milli: 1_500,
                    },
                    delay: Delay::Steps { initial_us, steps },
                    ..DirConfig::default()
                };
            fill(
                &mut drawn,
                up_mean,
                down_mean,
                up_base,
                (100 * MS, false),
                (100 * MS, false),
            );
            (
                dir(up_segments, up_base, up_steps),
                dir(down_segments, down_base, down_steps),
            )
        }
        // 酒店、咖啡馆：共享出口按人限速（令牌桶，上下行各 2–20 Mbps，桶深 64 KB，**假设**），后面是 100 Mbps 的共享出口；
        // 单程 5–15 ms；别的客人的流量另外挂交叉流（见 [`sample`]）。类型调研第 7 节：没有现代公开测量
        Access::Hotel => {
            let up_bps = d.log_uniform(2 * MBPS, 20 * MBPS);
            let down_bps = d.log_uniform(2 * MBPS, 20 * MBPS);
            let one_way = d.uniform(5 * MS, 15 * MS);
            let (uq, ua) = egress_queue(&mut d, mix, 50 * MS, 200 * MS);
            let (dq, da) = egress_queue(&mut d, mix, 50 * MS, 200 * MS);
            fill(&mut drawn, up_bps, down_bps, one_way, (uq, ua), (dq, da));
            let dir = |rate_bps: u64, q: u64, aqm: bool| DirConfig {
                policer: Some(Policer {
                    rate_bps,
                    burst_bytes: 64_000,
                }),
                ..fixed_dir(100 * MBPS, q, aqm, one_way)
            };
            (dir(up_bps, uq, ua), dir(down_bps, dq, da))
        }
    };
    let egress = if a_end {
        PathConfig {
            forward: up,
            reverse: down,
        }
    } else {
        PathConfig {
            forward: down,
            reverse: up,
        }
    };
    (lan, egress, drawn)
}

fn fixed_dir(rate_bps: u64, queue_us: u64, aqm: bool, one_way_us: u64) -> DirConfig {
    DirConfig {
        bottleneck: bottleneck(Capacity::Constant { rate_bps }, queue_us, aqm),
        delay: Delay::Fixed(one_way_us),
        ..DirConfig::default()
    }
}

fn fill(
    d: &mut EndDrawn,
    up_bps: u64,
    down_bps: u64,
    one_way: u64,
    up: (u64, bool),
    down: (u64, bool),
) {
    d.up_bps = up_bps;
    d.down_bps = down_bps;
    d.egress_one_way_us = one_way;
    (d.up_queue_us, d.up_aqm) = up;
    (d.down_queue_us, d.down_aqm) = down;
}

/// 公网段：（配置，单程，丢包 ppm）。
fn public(seed: u64, p: Public) -> (PathConfig, u64, u32) {
    let mut d = Draw::new(seed, &format!("public/{}", p.name()));
    let (one_way, loss, relay) = match p {
        Public::Metro => (d.uniform(2 * MS, 10 * MS), 0, false),
        Public::Domestic => (d.uniform(10 * MS, 40 * MS), 0, false),
        Public::Ocean => (d.uniform(100 * MS, 300 * MS), d.uniform(0, 5_000), false),
        Public::RelayMetro => (
            d.uniform(2 * MS, 10 * MS) + d.uniform(2 * MS, 8 * MS),
            0,
            true,
        ),
        Public::RelayOcean => (
            d.uniform(100 * MS, 300 * MS) + d.uniform(10 * MS, 30 * MS),
            d.uniform(0, 5_000),
            true,
        ),
    };
    let loss = u32::try_from(loss).unwrap_or(0);
    // 中继自己的排队：不乱序的 0–3 ms 均匀抖动（**假设**）
    let dir = DirConfig {
        loss: if loss == 0 {
            Loss::None
        } else {
            Loss::Independent { ppm: loss }
        },
        delay: Delay::Fixed(one_way),
        noise: Noise {
            jitter_us: if relay { 3 * MS } else { 0 },
            fifo_jitter: relay,
            ..Noise::default()
        },
        ..DirConfig::default()
    };
    (PathConfig::symmetric(dir), one_way, loss)
}

/// 交叉流更像真实的几项（a3-plan 第 1.4 节，A3-1）：在会话前 10 s 里随机开始；确认抖动上限 0–2 ms；
/// 到服务器多走 5–40 ms 单程（**假设**：家用下载和云盘同步的服务器距离）。
fn cross_options(d: &mut Draw) -> CrossOptions {
    CrossOptions {
        start_jitter_us: 10_000 * MS,
        ack_jitter_us: d.uniform(0, 2 * MS),
        extra_one_way_us: d.uniform(5 * MS, 40 * MS),
    }
}

/// 一端家里的流量挂到这一端的出口段上。下行在 A 端是反向、在 B 端是正向；上行反过来。
fn home_traffic(
    seed: u64,
    end: End,
    home: Home,
    cross: &mut Vec<SegmentCross>,
    drawn: &mut Vec<(Segment, String)>,
) {
    let (segment, down, up, tag) = match end {
        End::A => (Segment::AEgress, Dir::Reverse, Dir::Forward, "a"),
        End::B => (Segment::BEgress, Dir::Forward, Dir::Reverse, "b"),
    };
    let mut d = Draw::new(seed, &format!("home/{tag}"));
    if home.video {
        // 有人看视频：自适应码率按块取流。码率档 3/8/15/25 Mbps（720p 到 4K），每块 2–4 s，块大小 = 码率 × 块长；
        // 两块之间的空闲按指数分布、均值一个块长（稳态时一块取完等到下一块该取）。档位和块长是**假设**
        let rate = d
            .pick(&[3 * MBPS, 8 * MBPS, 15 * MBPS, 25 * MBPS])
            .unwrap_or(8 * MBPS);
        let chunk_us = d.uniform(2_000 * MS, 4_000 * MS);
        let bytes = rate / 8 * chunk_us / (1_000 * MS);
        let opts = cross_options(&mut d);
        cross.push(SegmentCross {
            segment,
            dir: down,
            spec: CrossSpec::Bursts {
                cfg: TcpConfig::default(),
                connections: 1,
                min_bytes: bytes * 9 / 10,
                max_bytes: bytes * 11 / 10,
                mean_off_us: chunk_us,
                start_on: true,
                start: Time::ZERO,
            },
            opts,
        });
        drawn.push((
            segment,
            format!("video {} Mbps chunk {} ms", rate / MBPS, chunk_us / MS),
        ));
    }
    if home.upload {
        // 有人上传（云盘同步）：一条发不完的长 TCP
        let opts = cross_options(&mut d);
        cross.push(SegmentCross {
            segment,
            dir: up,
            spec: CrossSpec::Tcp {
                cfg: TcpConfig::default(),
                start: Time::ZERO,
                bytes: None,
            },
            opts,
        });
        drawn.push((segment, "upload".to_owned()));
    }
    if home.web {
        // 有人开网页：RFC 8868 第 5.1 节的短连接（30–50 KB，空闲均值 10 s）；一阵 6 个连接（浏览器对一个站点的并发，**假设**）
        let opts = cross_options(&mut d);
        cross.push(SegmentCross {
            segment,
            dir: down,
            spec: CrossSpec::Bursts {
                cfg: TcpConfig::default(),
                connections: 6,
                min_bytes: 30_000,
                max_bytes: 50_000,
                mean_off_us: 10_000 * MS,
                start_on: false,
                start: Time::ZERO,
            },
            opts,
        });
        drawn.push((segment, "web".to_owned()));
    }
}

/// 酒店的共享出口上别的客人的流量：上下行各一阵一阵的下载/上传（1–3 个连接、0.5–5 MB、空闲均值 2 s，**假设**）。
fn hotel_guests(
    seed: u64,
    end: End,
    cross: &mut Vec<SegmentCross>,
    drawn: &mut Vec<(Segment, String)>,
) {
    let (segment, tag) = match end {
        End::A => (Segment::AEgress, "a"),
        End::B => (Segment::BEgress, "b"),
    };
    let mut d = Draw::new(seed, &format!("guests/{tag}"));
    for dir in Dir::BOTH {
        let connections = u32::try_from(d.uniform(1, 3)).unwrap_or(1);
        let opts = cross_options(&mut d);
        cross.push(SegmentCross {
            segment,
            dir,
            spec: CrossSpec::Bursts {
                cfg: TcpConfig::default(),
                connections,
                min_bytes: 500_000,
                max_bytes: 5_000_000,
                mean_off_us: 2_000 * MS,
                start_on: false,
                start: Time::ZERO,
            },
            opts,
        });
        drawn.push((segment, format!("guests {connections}")));
    }
}

/// （类型，种子）→ 分段路径的世界，和抽到的参数。`duration_us` 是会话长度（轨迹、Starlink 的阶跃、切网络的时刻要用）。
#[must_use]
pub fn sample(t: &NetType, seed: u64, duration_us: u64) -> (SegmentedPlan, Drawn) {
    let (a_lan, a_egress, a_drawn) = access(seed, End::A, t.a, t.a_wifi, t.aqm, duration_us, "a");
    let (b_lan, b_egress, b_drawn) = access(seed, End::B, t.b, t.b_wifi, t.aqm, duration_us, "b");
    let (mid, public_one_way_us, public_loss_ppm) = public(seed, t.public);
    let mut drawn = Drawn {
        a: a_drawn,
        b: b_drawn,
        public_one_way_us,
        public_loss_ppm,
        ..Drawn::default()
    };
    let mut cross = Vec::new();
    home_traffic(seed, End::A, t.a_home, &mut cross, &mut drawn.cross);
    home_traffic(seed, End::B, t.b_home, &mut cross, &mut drawn.cross);
    for (end, access) in [(End::A, t.a), (End::B, t.b)] {
        if access == Access::Hotel {
            hotel_guests(seed, end, &mut cross, &mut drawn.cross);
        }
    }
    let mut routes = Vec::new();
    if let Some((end, to)) = t.switch {
        // 切网络（a3-plan 第 1.5 节）：在会话的 20%–80% 之间随机一刻，这一端的局域网和出口都断 0.2–5 s（**假设**），
        // 恢复时换成新接入的参数，发一次“路径变了”
        let mut d = Draw::new(seed, "switch");
        let at = d.uniform(duration_us / 5, duration_us * 4 / 5);
        let down_us = d.uniform(200 * MS, 5_000 * MS);
        let wifi = match end {
            End::A => t.a_wifi,
            End::B => t.b_wifi,
        };
        let (lan, egress, _) = access(seed, end, to, wifi, t.aqm, duration_us, "switch");
        let (lan_seg, egress_seg) = match end {
            End::A => (Segment::ALan, Segment::AEgress),
            End::B => (Segment::BLan, Segment::BEgress),
        };
        routes.push(SegmentRoute {
            at: Time(at),
            down_us,
            down: vec![lan_seg, egress_seg],
            new: vec![(lan_seg, lan), (egress_seg, egress)],
        });
        drawn.switch = Some((at, down_us));
    }
    let plan = SegmentedPlan {
        start: SegmentedConfig {
            segments: [a_lan, a_egress, mid, b_egress, b_lan],
        },
        steps: Vec::new(),
        routes,
        cross,
    };
    (plan, drawn)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn fixed_point_ln_and_exp_are_accurate() {
        // ln 2、ln 10、exp(1)、exp(ln 1000) 对到 1e-9 以内
        let close = |q: u128, want: f64| {
            let got = q as f64 / ONE as f64;
            assert!((got - want).abs() < 1e-9 * want.max(1.0), "{got} vs {want}");
        };
        close(ln_q(2 * ONE), std::f64::consts::LN_2);
        close(ln_q(10 * ONE), std::f64::consts::LN_10);
        close(ln_q(ONE), 0.0);
        close(exp_q(ONE), std::f64::consts::E);
        close(exp_q(0), 1.0);
        close(exp_q(ln_q(1_000 * ONE)), 1_000.0);
    }

    #[test]
    fn draws_stay_in_range_and_log_uniform_has_the_geometric_median() {
        let mut d = Draw::new(1, "t");
        let mut v: Vec<u64> = (0..20_000).map(|_| d.log_uniform(10, 1_000)).collect();
        assert!(v.iter().all(|x| (10..=1_000).contains(x)));
        v.sort_unstable();
        let median = v[v.len() / 2];
        // 对数均匀的中位是 sqrt(10 × 1000) = 100
        assert!((95..=105).contains(&median), "{median}");
        // 四分位是 10^(1.5) ≈ 31.6 和 10^(2.5) ≈ 316
        assert!((30..=34).contains(&v[v.len() / 4]), "{}", v[v.len() / 4]);
        assert!(
            (300..=333).contains(&v[v.len() * 3 / 4]),
            "{}",
            v[v.len() * 3 / 4]
        );
        assert_eq!(d.log_uniform(5, 5), 5);
        assert_eq!(d.log_uniform(0, 0), 1);
        let u: Vec<u64> = (0..1_000).map(|_| d.uniform(3, 7)).collect();
        assert!(u.iter().all(|x| (3..=7).contains(x)) && u.contains(&3) && u.contains(&7));
        assert_eq!(d.pick::<u8>(&[]), None);
    }

    #[test]
    fn every_access_and_public_type_samples_a_plan() {
        for a in Access::ALL {
            for p in Public::ALL {
                let mut t = NetType::both(a, p);
                t.b_home = Home {
                    video: true,
                    upload: true,
                    web: true,
                };
                t.a_home.upload = true;
                let (plan, drawn) = sample(&t, 7, 30_000_000);
                assert!(drawn.a.up_bps > 0 && drawn.b.down_bps > 0, "{a:?} {p:?}");
                assert!(drawn.public_one_way_us >= 2_000);
                let guests = if a == Access::Hotel { 4 } else { 0 };
                assert_eq!(plan.cross.len(), 4 + guests, "{a:?}");
                assert!(plan.cross.iter().all(|c| c.opts.extra_one_way_us >= 5_000));
                assert!(plan.routes.is_empty());
                // 同一个（类型，种子）抽出来的完全相同
                assert_eq!(sample(&t, 7, 30_000_000), (plan, drawn));
            }
        }
    }

    #[test]
    fn a_switch_schedules_one_route_change_inside_the_session() {
        let mut t = NetType::both(Access::WifiCable, Public::Domestic);
        t.switch = Some((End::B, Access::Cellular));
        let (plan, drawn) = sample(&t, 3, 60_000_000);
        let (at, down) = drawn.switch.unwrap();
        assert!((12_000_000..=48_000_000).contains(&at));
        assert!((200_000..=5_000_000).contains(&down));
        assert_eq!(plan.routes.len(), 1);
        assert_eq!(plan.routes[0].down, vec![Segment::BLan, Segment::BEgress]);
        assert!(matches!(
            plan.routes[0].new[1].1.forward.bottleneck.capacity,
            Capacity::Trace(_)
        ));
        let mut a = t;
        a.switch = Some((End::A, Access::Fiber));
        assert_eq!(sample(&a, 3, 60_000_000).0.routes[0].down[0], Segment::ALan);
    }

    #[test]
    fn aqm_mix_is_respected() {
        let count = |mix| {
            (0..200)
                .map(|seed| {
                    let mut t = NetType::both(Access::WifiCable, Public::Metro);
                    t.aqm = mix;
                    let d = sample(&t, seed, 10_000_000).1;
                    usize::from(d.a.up_aqm) + usize::from(d.b.down_aqm)
                })
                .sum::<usize>()
        };
        assert_eq!(count(AqmMix::Never), 0);
        assert_eq!(count(AqmMix::Always), 400);
        // 线缆上行默认都开 PIE（200 个），下行按一半抽
        let half = count(AqmMix::Half);
        assert!((260..=340).contains(&half), "{half}");
    }

    /// 每种接入抽出来的世界都能真跑（块编码，5 秒），世界文件写出读回逐字节相同。
    #[test]
    fn sampled_worlds_run_and_round_trip() {
        use crate::{run, world, Action, CodecKind, NetworkPlan, Phase, Scenario};
        for a in Access::ALL {
            let mut t = NetType::both(Access::WifiCable, Public::Domestic);
            t.a = a;
            t.b_home.video = true;
            t.switch = Some((End::B, Access::Cellular));
            let (plan, _) = sample(&t, 11, 5_000_000);
            let mut s = Scenario::fixed(
                &format!("a3-{}", a.name()),
                vec![
                    Phase {
                        action: Action::Typing,
                        frames: 90,
                    },
                    Phase {
                        action: Action::Idle,
                        frames: 60,
                    },
                ],
            );
            s.codec = CodecKind::Tile;
            s.network = NetworkPlan::Segmented(Box::new(plan));
            let text = world::to_text(&s).unwrap();
            assert_eq!(
                world::to_text(&world::from_text(&text).unwrap()).unwrap(),
                text
            );
            let o = run(&s).unwrap();
            assert!(o.frames > 0 && o.first_picture_ms.is_some(), "{a:?}");
            // 5 秒的会话里中断最长 5 秒，恢复可能在会话结束之后：最多一次“路径变了”
            assert!(o.route_changes.len() <= 1, "{a:?}");
        }
    }

    /// A3-2c：每种接入抽 1000 个，抽到的参数都在 a3-plan 第 1.1 节的范围里（出处见各分支的注释），
    /// 光纤、DSL 上行的 AQM 比例在 50% 附近，线缆上行都开 PIE。
    #[test]
    fn drawn_parameters_stay_in_the_source_ranges() {
        let within = |v: u64, lo: u64, hi: u64| (lo..=hi).contains(&v);
        for a in Access::ALL {
            let t = NetType::both(a, Public::Domestic);
            let mut aqm = 0;
            for seed in 0..1_000 {
                let d = sample(&t, seed, 30_000_000).1;
                let (up, down, ow, q) = (
                    d.a.up_bps,
                    d.b.down_bps,
                    d.a.egress_one_way_us,
                    d.a.up_queue_us,
                );
                let ok = match a {
                    Access::Fiber => {
                        within(up, 20 * MBPS, 1_000 * MBPS)
                            && within(down, 100 * MBPS, 1_000 * MBPS)
                            && within(ow, 3 * MS, 7 * MS)
                            && within(q, 10 * MS, 30 * MS)
                    }
                    Access::WifiCable => {
                        within(up, 4 * MBPS, 20 * MBPS)
                            && within(down, 50 * MBPS, 300 * MBPS)
                            && within(ow, 6 * MS, 12 * MS)
                            && within(q, 65 * MS, 230 * MS)
                    }
                    Access::WifiDsl => {
                        within(up, MBPS, 5 * MBPS)
                            && within(down, 10 * MBPS, 50 * MBPS)
                            && within(ow, 11 * MS, 17 * MS)
                            && within(q, 150 * MS, 690 * MS)
                    }
                    Access::Cellular => {
                        within(down, 5 * MBPS, 50 * MBPS) && within(ow, 15 * MS, 40 * MS)
                    }
                    Access::Starlink => {
                        within(down, 50 * MBPS, 200 * MBPS)
                            && within(up, 5 * MBPS, 20 * MBPS)
                            && within(ow, 20 * MS, 40 * MS)
                    }
                    Access::Hotel => within(up, 2 * MBPS, 20 * MBPS) && within(ow, 5 * MS, 15 * MS),
                };
                assert!(ok, "{a:?} seed {seed}: {d:?}");
                aqm += usize::from(d.a.up_aqm);
                assert!(within(d.public_one_way_us, 10 * MS, 40 * MS));
            }
            if matches!(a, Access::Fiber | Access::WifiDsl) {
                assert!((440..=560).contains(&aqm), "{a:?} {aqm}");
            }
            if a == Access::WifiCable {
                assert_eq!(aqm, 1_000, "线缆上行默认都开 PIE");
            }
        }
    }

    #[test]
    fn names_and_confidence() {
        assert_eq!(Access::ALL.map(Access::name).len(), 6);
        assert_eq!(Access::Starlink.confidence(), "低");
        assert_eq!(Access::Fiber.confidence(), "高");
        assert_eq!(Access::WifiDsl.confidence(), "中");
        assert_eq!(Access::Cellular.confidence(), "中低");
        assert_eq!(Public::ALL.map(Public::name)[4], "relay-ocean");
    }
}
