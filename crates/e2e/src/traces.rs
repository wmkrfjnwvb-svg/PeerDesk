//! A3-3：轨迹成员（`docs/research/Q-redesign/a3-plan.md` 第 2 节）。真实测到的容量轨迹放进分段路径的世界，其余段按网络类型抽。
//!
//! - **微软 24 通**（`traces/ms-full/`，MIT / CC BY 4.0，见 `THIRD_PARTY_NOTICES.md`）：每一行“毫秒,带宽bps,丢包千分比”，
//!   只记变化的时刻。放在 B 出口下行（画面方向），从这一行的时刻起换成这一行的带宽和丢包（[`SegmentStep`]）；
//!   其余段按“Wi-Fi + 有线宽带、同国”抽（a3-plan 第 2 节）。
//! - **UCC 4G**（`traces/ucc-4g/`，CC BY 4.0，见 `scripts/ucc4g-traces.py`）：每秒的下行吞吐当 B 端（控制端在 4G 上）
//!   出口下行的容量。它是测量软件下载时的 TCP 吞吐，不是链路容量，按容量的**下界**用（`design.md` 1.10 节）；
//!   软件没在下载的秒（原始数据 `State` 是 `I`：采集时循环“下载、停 5 秒”）在转换时当缺值、沿用上一秒；
//!   在下载却是 0 的秒（每条 0–28 秒，火车上最多）是真的卡住或没信号，当断网。上行列只是下载时确认的流量（均值约 0.4 Mbps），
//!   不是上行能力，不用；上行仍是蜂窝类型的合成轨迹。每个种子从轨迹里不同的一秒开始（循环），同一条轨迹给出不同的片段。
//! - **Starlink**（`traces/starlink/`，CC BY 4.0，见 `scripts/starlink-traces.py`）：三次测量（三个不同的日子），每次 50 秒，
//!   下行、上行的单向延迟按 60 ms 一格的中位。放在 A 端（被控端在用 Starlink 的家里）出口段：上行走上行的轨迹、下行走下行的；
//!   速率、丢包和其余段按 Starlink 类型抽（这份数据只有延迟）。轨迹走完以后延迟停在最后一格（会话超过 50 秒时）。
//! - **5G**（a3-plan 第 19、20 节）：Lumos5G（`traces/lumos5g/`）和 5Gophers（`traces/5gophers/`，都是 CC BY 4.0）的每秒下行吞吐
//!   当 B 出口下行的容量（和 UCC 一样按下界用）；B 出口两个方向的延迟换成 5Gophers 毫米波 5G 到第一跳的 ping 轨迹
//!   （往返的一半当单程，**假设**上下行对称；探测间隔原文没写，按 ping 默认的 1 秒）。2019 年美国第一代 5G、只有下行，
//!   不代表今天的网络，也不代表中国的 5G；上行仍是蜂窝类型的合成轨迹。

use peerdesk_core::path::segments::Segment;
use peerdesk_core::path::{Capacity, Delay, Loss, Pdv, Trace};
use peerdesk_core::time::Time;

use crate::nettype::{sample, Access, NetType, Public};
use crate::{SegmentStep, SegmentedPlan};

/// 微软 24 通（名字，CSV）。
pub const MS_FULL: [(&str, &str); 24] = [
    ("ms-02530", include_str!("../traces/ms-full/ms-02530.csv")),
    ("ms-02560", include_str!("../traces/ms-full/ms-02560.csv")),
    ("ms-02605", include_str!("../traces/ms-full/ms-02605.csv")),
    ("ms-02617", include_str!("../traces/ms-full/ms-02617.csv")),
    ("ms-02621", include_str!("../traces/ms-full/ms-02621.csv")),
    ("ms-02626", include_str!("../traces/ms-full/ms-02626.csv")),
    ("ms-02651", include_str!("../traces/ms-full/ms-02651.csv")),
    ("ms-02683", include_str!("../traces/ms-full/ms-02683.csv")),
    ("ms-02703", include_str!("../traces/ms-full/ms-02703.csv")),
    ("ms-02706", include_str!("../traces/ms-full/ms-02706.csv")),
    ("ms-05684", include_str!("../traces/ms-full/ms-05684.csv")),
    ("ms-05690", include_str!("../traces/ms-full/ms-05690.csv")),
    ("ms-05692", include_str!("../traces/ms-full/ms-05692.csv")),
    ("ms-05697", include_str!("../traces/ms-full/ms-05697.csv")),
    ("ms-05706", include_str!("../traces/ms-full/ms-05706.csv")),
    ("ms-05716", include_str!("../traces/ms-full/ms-05716.csv")),
    ("ms-05719", include_str!("../traces/ms-full/ms-05719.csv")),
    ("ms-05729", include_str!("../traces/ms-full/ms-05729.csv")),
    ("ms-05735", include_str!("../traces/ms-full/ms-05735.csv")),
    ("ms-09217", include_str!("../traces/ms-full/ms-09217.csv")),
    ("ms-09235", include_str!("../traces/ms-full/ms-09235.csv")),
    ("ms-09236", include_str!("../traces/ms-full/ms-09236.csv")),
    ("ms-09261", include_str!("../traces/ms-full/ms-09261.csv")),
    ("ms-09401", include_str!("../traces/ms-full/ms-09401.csv")),
];

/// UCC 4G 子集（名字，CSV）：五种移动场景各两条（最长的），火车、开车再各加 6 条、公交再加 4 条（波动大的，按数据挑，
/// a3-plan 第 22 节），各 600 秒（公交第 4 条 510 秒）。
pub const UCC_4G: [(&str, &str); 26] = [
    (
        "ucc4g-static-1",
        include_str!("../traces/ucc-4g/ucc4g-static-1.csv"),
    ),
    (
        "ucc4g-static-2",
        include_str!("../traces/ucc-4g/ucc4g-static-2.csv"),
    ),
    (
        "ucc4g-pedestrian-1",
        include_str!("../traces/ucc-4g/ucc4g-pedestrian-1.csv"),
    ),
    (
        "ucc4g-pedestrian-2",
        include_str!("../traces/ucc-4g/ucc4g-pedestrian-2.csv"),
    ),
    (
        "ucc4g-car-1",
        include_str!("../traces/ucc-4g/ucc4g-car-1.csv"),
    ),
    (
        "ucc4g-car-2",
        include_str!("../traces/ucc-4g/ucc4g-car-2.csv"),
    ),
    (
        "ucc4g-car-3",
        include_str!("../traces/ucc-4g/ucc4g-car-3.csv"),
    ),
    (
        "ucc4g-car-4",
        include_str!("../traces/ucc-4g/ucc4g-car-4.csv"),
    ),
    (
        "ucc4g-car-5",
        include_str!("../traces/ucc-4g/ucc4g-car-5.csv"),
    ),
    (
        "ucc4g-car-6",
        include_str!("../traces/ucc-4g/ucc4g-car-6.csv"),
    ),
    (
        "ucc4g-car-7",
        include_str!("../traces/ucc-4g/ucc4g-car-7.csv"),
    ),
    (
        "ucc4g-car-8",
        include_str!("../traces/ucc-4g/ucc4g-car-8.csv"),
    ),
    (
        "ucc4g-bus-1",
        include_str!("../traces/ucc-4g/ucc4g-bus-1.csv"),
    ),
    (
        "ucc4g-bus-2",
        include_str!("../traces/ucc-4g/ucc4g-bus-2.csv"),
    ),
    (
        "ucc4g-bus-3",
        include_str!("../traces/ucc-4g/ucc4g-bus-3.csv"),
    ),
    (
        "ucc4g-bus-4",
        include_str!("../traces/ucc-4g/ucc4g-bus-4.csv"),
    ),
    (
        "ucc4g-bus-5",
        include_str!("../traces/ucc-4g/ucc4g-bus-5.csv"),
    ),
    (
        "ucc4g-bus-6",
        include_str!("../traces/ucc-4g/ucc4g-bus-6.csv"),
    ),
    (
        "ucc4g-train-1",
        include_str!("../traces/ucc-4g/ucc4g-train-1.csv"),
    ),
    (
        "ucc4g-train-2",
        include_str!("../traces/ucc-4g/ucc4g-train-2.csv"),
    ),
    (
        "ucc4g-train-3",
        include_str!("../traces/ucc-4g/ucc4g-train-3.csv"),
    ),
    (
        "ucc4g-train-4",
        include_str!("../traces/ucc-4g/ucc4g-train-4.csv"),
    ),
    (
        "ucc4g-train-5",
        include_str!("../traces/ucc-4g/ucc4g-train-5.csv"),
    ),
    (
        "ucc4g-train-6",
        include_str!("../traces/ucc-4g/ucc4g-train-6.csv"),
    ),
    (
        "ucc4g-train-7",
        include_str!("../traces/ucc-4g/ucc4g-train-7.csv"),
    ),
    (
        "ucc4g-train-8",
        include_str!("../traces/ucc-4g/ucc4g-train-8.csv"),
    ),
];

/// Lumos5G 子集（名字，CSV）：毫米波 5G 的下行吞吐，步行、开车各四条（`scripts/lumos5g-traces.py`）。
pub const LUMOS5G: [(&str, &str); 8] = [
    (
        "lumos5g-walking-1",
        include_str!("../traces/lumos5g/lumos5g-walking-1.csv"),
    ),
    (
        "lumos5g-walking-2",
        include_str!("../traces/lumos5g/lumos5g-walking-2.csv"),
    ),
    (
        "lumos5g-walking-3",
        include_str!("../traces/lumos5g/lumos5g-walking-3.csv"),
    ),
    (
        "lumos5g-walking-4",
        include_str!("../traces/lumos5g/lumos5g-walking-4.csv"),
    ),
    (
        "lumos5g-driving-1",
        include_str!("../traces/lumos5g/lumos5g-driving-1.csv"),
    ),
    (
        "lumos5g-driving-2",
        include_str!("../traces/lumos5g/lumos5g-driving-2.csv"),
    ),
    (
        "lumos5g-driving-3",
        include_str!("../traces/lumos5g/lumos5g-driving-3.csv"),
    ),
    (
        "lumos5g-driving-4",
        include_str!("../traces/lumos5g/lumos5g-driving-4.csv"),
    ),
];

/// 5Gophers 子集（名字，CSV）：三家运营商同时开车测的两条（每家一个文件，126 秒；T-Mobile 两条去掉末尾测量停了的一段后 109、34 秒）和步行的一条（603 秒，
/// 有 5G/4G 和切换标记，32 次切换）（`scripts/5gophers-traces.py`）。
pub const FIVEGOPHERS: [(&str, &str); 7] = [
    (
        "5gophers-driving-1-sprint",
        include_str!("../traces/5gophers/5gophers-driving-1-sprint.csv"),
    ),
    (
        "5gophers-driving-1-tmobile",
        include_str!("../traces/5gophers/5gophers-driving-1-tmobile.csv"),
    ),
    (
        "5gophers-driving-1-verizon",
        include_str!("../traces/5gophers/5gophers-driving-1-verizon.csv"),
    ),
    (
        "5gophers-driving-2-sprint",
        include_str!("../traces/5gophers/5gophers-driving-2-sprint.csv"),
    ),
    (
        "5gophers-driving-2-tmobile",
        include_str!("../traces/5gophers/5gophers-driving-2-tmobile.csv"),
    ),
    (
        "5gophers-driving-2-verizon",
        include_str!("../traces/5gophers/5gophers-driving-2-verizon.csv"),
    ),
    (
        "5gophers-walking",
        include_str!("../traces/5gophers/5gophers-walking.csv"),
    ),
];

/// 5Gophers 毫米波 5G 到第一跳的 10 条 ping（第几个，往返微秒）。
pub const FIVEGOPHERS_PING: [&str; 10] = [
    include_str!("../traces/5gophers/5gophers-ping-5g-01.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-02.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-03.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-04.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-05.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-06.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-07.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-08.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-09.csv"),
    include_str!("../traces/5gophers/5gophers-ping-5g-10.csv"),
];

/// Starlink 子集（名字，下行 CSV，上行 CSV）。
pub const STARLINK: [(&str, &str, &str); 3] = [
    (
        "starlink-2025-04-11-15-16-16",
        include_str!("../traces/starlink/starlink-2025-04-11-15-16-16-dl.csv"),
        include_str!("../traces/starlink/starlink-2025-04-11-15-16-16-ul.csv"),
    ),
    (
        "starlink-2025-04-15-18-56-16",
        include_str!("../traces/starlink/starlink-2025-04-15-18-56-16-dl.csv"),
        include_str!("../traces/starlink/starlink-2025-04-15-18-56-16-ul.csv"),
    ),
    (
        "starlink-2025-04-20-18-46-16",
        include_str!("../traces/starlink/starlink-2025-04-20-18-46-16-dl.csv"),
        include_str!("../traces/starlink/starlink-2025-04-20-18-46-16-ul.csv"),
    ),
];

/// CSV 的数据行（跳过 `#` 注释和空行），每行按逗号拆成整数；拆不出来的行不要。
fn numbers(csv: &str) -> Vec<Vec<u64>> {
    csv.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(|l| {
            l.split(',')
                .map(|x| x.trim().parse::<u64>().ok())
                .collect::<Option<Vec<u64>>>()
        })
        .collect()
}

/// 微软的一通：（毫秒，带宽 bps，丢包千分比）。
#[must_use]
pub fn ms_rows(csv: &str) -> Vec<(u64, u64, u32)> {
    numbers(csv)
        .into_iter()
        .filter_map(|r| match r[..] {
            [ms, bps, loss] => Some((ms, bps, u32::try_from(loss).unwrap_or(1000))),
            _ => None,
        })
        .collect()
}

/// 微软的一通放进世界：B 出口下行按轨迹换带宽和丢包，其余段按“Wi-Fi + 有线、同国”抽。
#[must_use]
pub fn ms_member(csv: &str, seed: u64, duration_us: u64) -> SegmentedPlan {
    let (mut plan, _) = sample(
        &NetType::both(Access::WifiCable, Public::Domestic),
        seed,
        duration_us,
    );
    let base = plan.start.segment(Segment::BEgress).clone();
    let with = |bps: u64, loss: u32| {
        let mut cfg = base.clone();
        cfg.forward.bottleneck.capacity = Capacity::Constant { rate_bps: bps };
        cfg.forward.loss = if loss == 0 {
            Loss::None
        } else {
            Loss::Independent {
                ppm: loss.saturating_mul(1000),
            }
        };
        cfg
    };
    for (ms, bps, loss) in ms_rows(csv) {
        let at = ms.saturating_mul(1000);
        if at == 0 {
            *plan.start.segment_mut(Segment::BEgress) = with(bps, loss);
        } else if at < duration_us {
            plan.steps.push((
                at,
                SegmentStep {
                    segment: Segment::BEgress,
                    config: with(bps, loss),
                    up: true,
                },
            ));
        }
    }
    plan
}

/// UCC 4G 的一条：每秒的下行吞吐（比特每秒）。
#[must_use]
pub fn ucc_downlink(csv: &str) -> Vec<u64> {
    numbers(csv)
        .into_iter()
        .filter_map(|r| match r[..] {
            [_, dl, _] => Some(dl.saturating_mul(1000)),
            _ => None,
        })
        .collect()
}

/// UCC 4G 的一条放进世界：被控端 Wi-Fi + 有线宽带，控制端在 4G 上（核心用户的格子），同国；
/// B 出口下行的容量换成这条轨迹（从第 `seed mod 长度` 秒开始，循环）。
#[must_use]
pub fn ucc_member(csv: &str, seed: u64, duration_us: u64) -> SegmentedPlan {
    downlink_member(&ucc_downlink(csv), seed, duration_us)
}

/// Lumos5G 的一条放进世界：和 [`ucc_member`] 一样，控制端在 5G 毫米波上，B 出口下行的容量换成这条轨迹。
/// 吞吐是 iPerf 连续下载的 TCP 吞吐，按容量的下界用；为 0 的秒（每条 3–14 秒）当断网（毫米波被遮挡）；
/// 掉回 4G 的秒照样留着（a3-plan 第 19 节）。B 出口的延迟换成 5Gophers 的毫米波 ping（[`fivegophers_delay`]）。
/// 上行没有数据，仍是蜂窝类型的合成轨迹，可信度低。
#[must_use]
pub fn lumos_member(csv: &str, seed: u64, duration_us: u64) -> SegmentedPlan {
    // 同 UCC 的三列（秒、下行 kbps、第三列），下行的取法一样
    five_g(downlink_member(&ucc_downlink(csv), seed, duration_us), seed)
}

/// 5Gophers 的一条：每秒的下行吞吐（比特每秒），第二列（开车的两列、步行的四列都一样）。
#[must_use]
pub fn per_second_downlink(csv: &str) -> Vec<u64> {
    numbers(csv)
        .into_iter()
        .filter_map(|r| match r[..] {
            [_, dl, ..] => Some(dl.saturating_mul(1000)),
            [] | [_] => None,
        })
        .collect()
}

/// 5Gophers 的一条放进世界：和 [`lumos_member`] 一样（控制端在 5G 上，B 出口下行的容量换成这条，延迟换成毫米波 ping）。
/// 开车的是 8 条 TCP 的合计吞吐，比单条 TCP 更接近链路容量，仍按下界用；步行的切换和掉回 4G 的秒都在吞吐里。
#[must_use]
pub fn fivegophers_member(csv: &str, seed: u64, duration_us: u64) -> SegmentedPlan {
    five_g(
        downlink_member(&per_second_downlink(csv), seed, duration_us),
        seed,
    )
}

/// 只有“秒、下行 kbps”两列的 4G 轨迹（5Gophers 的 4G 原地测量）：和 [`ucc_member`] 一样放进世界。
#[must_use]
pub fn downlink_only_member(csv: &str, seed: u64, duration_us: u64) -> SegmentedPlan {
    downlink_member(&per_second_downlink(csv), seed, duration_us)
}

/// 两个独立的截断半正态（标准差 1，截在 3）之和的中位，千分之一为单位（数值模拟 40 万次：1.4836）。
const HALF_NORMAL_PAIR_MEDIAN_MILLI: u64 = 1_484;

/// 5G 毫米波的延迟：第 `seed mod 10` 条 ping 拟合出的（单程基础延迟微秒，每个方向的 NR-BPDV）。
///
/// - 基础：最小往返的一半（**假设**上下行对称）；
/// - 抖动：往返超出最小值的部分当两个方向各一个不乱序的有界抖动（RFC 8868 的 NR-BPDV，截断半正态）之和，
///   标准差按中位对上：σ = 超出部分的中位 ÷ 1.484。10 条拟合出 2.4–7.8 ms（RFC 8868 推荐 5 ms）。
///   真实数据的尾巴比半正态重：模型的 P95 是数据的 0.4–1.0 倍（a3-plan 第 20 节）。
///
/// 为什么不按每秒一个样本做阶跃：ping 是每秒一个包对逐包延迟的抽样（5G 的调度、HARQ 重传是逐包的），不是持续一秒的水平。
/// 第一次这样做了，延迟每秒跳 10–20 ms 被拥塞控制当成排队在涨：同一个世界码率停在 6.5 Mbps、12 次停下都没变清晰，
/// 换成固定延迟就到 11.8 Mbps、8 次变清晰（a3-plan 第 20 节的对照实验）。
#[must_use]
pub fn fivegophers_delay(seed: u64) -> (u64, Pdv) {
    let n = u64::try_from(FIVEGOPHERS_PING.len()).unwrap_or(1).max(1);
    let csv = FIVEGOPHERS_PING
        .get(usize::try_from(seed % n).unwrap_or(0))
        .copied()
        .unwrap_or("");
    let mut rtts: Vec<u64> = numbers(csv)
        .into_iter()
        .filter_map(|r| match r[..] {
            [_, rtt] => Some(rtt),
            _ => None,
        })
        .collect();
    rtts.sort_unstable();
    let min = rtts.first().copied().unwrap_or(0);
    let median = rtts.get(rtts.len() / 2).copied().unwrap_or(min);
    let std_us = (median - min) * 1_000 / HALF_NORMAL_PAIR_MEDIAN_MILLI;
    (min / 2, Pdv { std_us })
}

fn five_g(mut plan: SegmentedPlan, seed: u64) -> SegmentedPlan {
    let (base_us, pdv) = fivegophers_delay(seed);
    let egress = plan.start.segment_mut(Segment::BEgress);
    for dir in [&mut egress.forward, &mut egress.reverse] {
        dir.delay = Delay::Fixed(base_us);
        dir.noise.pdv = Some(pdv);
    }
    plan
}

/// 控制端在蜂窝上、B 出口下行的容量换成这条每秒的轨迹（比特每秒），从第 `seed mod 长度` 秒开始循环。
fn downlink_member(dl: &[u64], seed: u64, duration_us: u64) -> SegmentedPlan {
    let mut t = NetType::both(Access::WifiCable, Public::Domestic);
    t.b = Access::Cellular;
    let (mut plan, _) = sample(&t, seed, duration_us);
    let n = u64::try_from(dl.len()).unwrap_or(0).max(1);
    let offset = usize::try_from(seed % n).unwrap_or(0);
    let segments: Vec<(u64, u64)> = dl
        .iter()
        .skip(offset)
        .chain(dl.iter().take(offset))
        .map(|bps| (1_000_000, *bps))
        .collect();
    plan.start
        .segment_mut(Segment::BEgress)
        .forward
        .bottleneck
        .capacity = Capacity::Trace(Trace {
        segments,
        repeat: true,
    });
    plan
}

/// Starlink 的一条：（毫秒，单向延迟微秒）→ 延迟阶跃。
fn starlink_delay(csv: &str) -> Delay {
    let rows: Vec<(u64, u64)> = numbers(csv)
        .into_iter()
        .filter_map(|r| match r[..] {
            [ms, us] => Some((ms, us)),
            _ => None,
        })
        .collect();
    let initial_us = rows.first().map_or(0, |r| r.1);
    Delay::Steps {
        initial_us,
        steps: rows
            .iter()
            .skip(1)
            .map(|(ms, us)| (Time(ms.saturating_mul(1000)), *us))
            .collect(),
    }
}

/// Starlink 的一次测量放进世界：被控端在 Starlink 上（控制端 Wi-Fi + 有线宽带，同国），A 出口的上行、下行延迟换成测量的。
#[must_use]
pub fn starlink_member(dl_csv: &str, ul_csv: &str, seed: u64, duration_us: u64) -> SegmentedPlan {
    let mut t = NetType::both(Access::WifiCable, Public::Domestic);
    t.a = Access::Starlink;
    let (mut plan, _) = sample(&t, seed, duration_us);
    let egress = plan.start.segment_mut(Segment::AEgress);
    egress.forward.delay = starlink_delay(ul_csv);
    egress.reverse.delay = starlink_delay(dl_csv);
    plan
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn every_trace_parses() {
        for (name, csv) in MS_FULL {
            let rows = ms_rows(csv);
            assert!(!rows.is_empty() && rows[0].0 == 0, "{name}");
            assert!(rows.windows(2).all(|w| w[0].0 < w[1].0), "{name}");
        }
        for (name, csv) in UCC_4G {
            let dl = ucc_downlink(csv);
            assert!((500..=600).contains(&dl.len()), "{name}");
            assert!(dl.iter().sum::<u64>() > 0, "{name}");
        }
        for (name, csv) in LUMOS5G {
            let dl = ucc_downlink(csv);
            assert!((250..=600).contains(&dl.len()), "{name}");
            // 毫米波：平均几百 Mbps
            let mean = dl.iter().sum::<u64>() / u64::try_from(dl.len()).unwrap();
            assert!(
                (100_000_000..1_500_000_000).contains(&mean),
                "{name} {mean}"
            );
        }
        assert!(ms_rows("# x\n1,2\nbad,1,2\n").is_empty());
        for (name, csv) in FIVEGOPHERS {
            let dl = per_second_downlink(csv);
            assert!((34..=603).contains(&dl.len()), "{name}");
            assert!(dl.iter().sum::<u64>() > 0, "{name}");
        }
        assert!(per_second_downlink("1\n").is_empty());
        for csv in FIVEGOPHERS_PING {
            let n = numbers(csv).len();
            assert!((60..=63).contains(&n));
        }
        for (name, dl, ul) in STARLINK {
            for csv in [dl, ul] {
                let Delay::Steps { initial_us, steps } = starlink_delay(csv) else {
                    panic!("{name}")
                };
                // 50 秒、60 ms 一格；单向延迟在 15–300 ms 之间
                assert!(steps.len() >= 830, "{name}");
                assert!(
                    steps.iter().all(|(_, us)| (15_000..300_000).contains(us)),
                    "{name}"
                );
                assert!((15_000..100_000).contains(&initial_us), "{name}");
            }
        }
    }

    #[test]
    fn ms_members_follow_their_trace() {
        // ms-02560 的丢包每一步都在变：每一行（第一行除外）在会话里都是一次换参数
        let csv = MS_FULL[1].1;
        let rows = ms_rows(csv);
        let plan = ms_member(csv, 1, 30_000_000);
        let inside = rows
            .iter()
            .filter(|r| r.0 > 0 && r.0 * 1000 < 30_000_000)
            .count();
        assert_eq!(plan.steps.len(), inside);
        assert!(plan
            .steps
            .iter()
            .all(|(_, s)| s.segment == Segment::BEgress && s.up));
        let first = plan
            .start
            .segment(Segment::BEgress)
            .forward
            .bottleneck
            .capacity
            .clone();
        assert_eq!(
            first,
            Capacity::Constant {
                rate_bps: rows[0].1
            }
        );
        // 整通一个值的（ms-02530）：没有换参数
        assert!(ms_member(MS_FULL[0].1, 1, 30_000_000).steps.is_empty());
    }

    #[test]
    fn ucc_members_rotate_the_trace_by_seed() {
        let csv = UCC_4G[4].1;
        let dl = ucc_downlink(csv);
        let cap = |seed| {
            let c = ucc_member(csv, seed, 30_000_000)
                .start
                .segment(Segment::BEgress)
                .forward
                .bottleneck
                .capacity
                .clone();
            let Capacity::Trace(t) = c else {
                panic!("{c:?}")
            };
            t
        };
        let (a, b) = (cap(0), cap(7));
        assert_eq!(a.segments.len(), 600);
        assert_eq!(a.segments[0], (1_000_000, dl[0]));
        assert_eq!(b.segments[0], (1_000_000, dl[7]));
        assert!(a.repeat);
    }

    /// 成员能真跑（块编码，5 秒）：换参数最多的两通（ms-02560、ms-09235）、整通一个值的一通，UCC 车上和火车上各一条。
    #[test]
    fn every_member_runs() {
        use crate::{run, Action, CodecKind, NetworkPlan, Phase, Scenario};
        let go = |name: &str, plan: SegmentedPlan| {
            let mut s = Scenario::fixed(
                name,
                vec![Phase {
                    action: Action::Typing,
                    frames: 150,
                }],
            );
            s.codec = CodecKind::Tile;
            s.network = NetworkPlan::Segmented(Box::new(plan));
            let o = run(&s).unwrap();
            assert!(o.frames > 0, "{name}");
        };
        // 单元测试里每类只跑几条（全部 34 条要一分多钟）；全部成员在 A3-4 的总体里跑
        for (name, csv) in [MS_FULL[1], MS_FULL[20], MS_FULL[0]] {
            go(name, ms_member(csv, 1, 5_000_000));
        }
        for (name, csv) in [UCC_4G[4], UCC_4G[19]] {
            go(name, ucc_member(csv, 1, 5_000_000));
        }
        let (name, csv) = LUMOS5G[4];
        go(name, lumos_member(csv, 1, 5_000_000));
        let (name, dl, ul) = STARLINK[0];
        go(name, starlink_member(dl, ul, 1, 5_000_000));
        let (name, csv) = FIVEGOPHERS[6];
        go(name, fivegophers_member(csv, 1, 5_000_000));
    }

    /// 5G 的延迟：最小往返的一半加两个方向的 NR-BPDV，σ 按往返超出最小值的中位拟合；B 出口两个方向一样，别的段不动。
    #[test]
    fn five_g_members_take_the_mmwave_ping_delay() {
        let mut rtts: Vec<u64> = numbers(FIVEGOPHERS_PING[3]).iter().map(|r| r[1]).collect();
        rtts.sort_unstable();
        let (base, pdv) = fivegophers_delay(13);
        assert_eq!(base, rtts[0] / 2);
        assert_eq!(pdv.std_us, (rtts[rtts.len() / 2] - rtts[0]) * 1000 / 1484);
        // 10 条都在 2–8 ms
        for seed in 0..10 {
            let (base, pdv) = fivegophers_delay(seed);
            assert!((9_000..11_000).contains(&base), "{seed} {base}");
            assert!((2_000..8_000).contains(&pdv.std_us), "{seed} {pdv:?}");
        }
        let p = fivegophers_member(FIVEGOPHERS[0].1, 3, 130_000_000);
        let b = p.start.segment(Segment::BEgress);
        let (base, pdv) = fivegophers_delay(3);
        assert_eq!(b.forward.delay, Delay::Fixed(base));
        assert_eq!(b.forward.noise.pdv, Some(pdv));
        assert_eq!(b.reverse.delay, b.forward.delay);
        assert_eq!(b.reverse.noise.pdv, Some(pdv));
        let l = lumos_member(LUMOS5G[0].1, 3, 130_000_000);
        assert_eq!(
            l.start.segment(Segment::BEgress).forward.noise,
            b.forward.noise
        );
    }
}
