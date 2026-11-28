//! A3-2c 核对（只在本地跑）：网络类型抽出来的东西和出处对得上吗（`docs/research/Q-redesign/a3-plan.md` 第 6 节）。
//!
//! 用法：`nettype_check [每类个数]`（默认 1000），输出 markdown。
//! 1. 每种接入各抽 N 个（两端同类型、同国公网），列 A 端上行、B 端下行、出口单程、上行队列的分位和 AQM 比例，旁边写出处的范围；
//! 2. Wi-Fi 两档（和 50/50 混合）：每档抽 200 个 B 端 Wi-Fi 局域网段（路由器 → 设备），每个真跑 10 分钟、每 20 ms 一个 200 字节的探测包，
//!    算“分钟均值”（单程减去这一段的固定传播延迟）的中位、P90、P99，和 > 200 ms 的包的比例，
//!    对照清华（MobiSys 2016：分钟均值中位 3 ms、P90 20 ms、P99 250 ms）和腾讯 BLADE（NSDI 2026：0.08%–1.34%）。
//!    注意两个出处量的东西和我们不完全一样（清华是往返还是单程、腾讯是“帧”不是包），对照是量级上的。

use std::io::Write as _;

use peerdesk_core::path::segments::Segment;
use peerdesk_core::path::{Delay, Path};
use peerdesk_core::time::Time;
use peerdesk_e2e::nettype::{sample, Access, NetType, Public, WifiLevel};

fn q(mut v: Vec<u64>, p: usize) -> u64 {
    v.sort_unstable();
    v.get(p * v.len().saturating_sub(1) / 100)
        .copied()
        .unwrap_or(0)
}

fn quantiles(v: &[u64], scale: u64) -> String {
    format!(
        "{} / {} / {}",
        q(v.to_vec(), 10) / scale,
        q(v.to_vec(), 50) / scale,
        q(v.to_vec(), 90) / scale
    )
}

/// 一段 Wi-Fi（路由器 → 设备）跑 10 分钟探测：（每分钟的平均排队 µs，> 200 ms 的包数，包数）。
fn wifi_probe(level: WifiLevel, seed: u64) -> (Vec<u64>, u64, u64) {
    const MINUTES: u64 = 10;
    let mut t = NetType::both(Access::WifiCable, Public::Domestic);
    t.b_wifi = level;
    let (plan, _) = sample(&t, seed, MINUTES * 60_000_000);
    let cfg = plan.start.segment(Segment::BLan).clone();
    let base = match cfg.forward.delay {
        Delay::Fixed(us) => us,
        Delay::Steps { initial_us, .. } | Delay::Periodic { initial_us, .. } => initial_us,
    };
    let mut path: Path<u64> = Path::new(seed, cfg);
    let mut sums = vec![(0u64, 0u64); usize::try_from(MINUTES).unwrap_or(0)];
    let (mut over, mut n) = (0u64, 0u64);
    let mut take = |sent: u64, at: u64| {
        let extra = at.saturating_sub(sent).saturating_sub(base);
        if let Some(m) = sums.get_mut(usize::try_from(sent / 60_000_000).unwrap_or(usize::MAX)) {
            m.0 += extra;
            m.1 += 1;
        }
        n += 1;
        over += u64::from(extra + base > 200_000);
    };
    for i in 0..MINUTES * 3_000 {
        let now = Time(i * 20_000);
        path.advance_to(now);
        // 只取到了时间的包：pop 会把路径的时钟推到它交出的包的到达时刻
        while path.peek_time().is_some_and(|t| t <= now) {
            let Some(d) = path.pop() else { break };
            take(d.payload, d.at.micros());
        }
        path.send(0, 1, 200, now.micros());
    }
    while let Some(d) = path.pop() {
        take(d.payload, d.at.micros());
    }
    (sums.iter().map(|(s, k)| s / (*k).max(1)).collect(), over, n)
}

fn main() {
    let n: u64 = std::env::args()
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000);
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "# 网络类型抽样的核对（每类 {n} 个）\n");
    let _ = writeln!(out, "分位都是 p10 / p50 / p90。\n");
    let _ = writeln!(
        out,
        "| 接入 | A 上行 Mbps | B 下行 Mbps | 出口单程 ms | A 上行队列 ms | AQM 比例 | 出处的范围 |\n|---|---|---|---|---|---|---|"
    );
    for a in Access::ALL {
        let t = NetType::both(a, Public::Domestic);
        let (mut up, mut down, mut ow, mut uq, mut aqm) = (vec![], vec![], vec![], vec![], 0u64);
        for seed in 0..n {
            let d = sample(&t, seed, 60_000_000).1;
            up.push(d.a.up_bps);
            down.push(d.b.down_bps);
            ow.push(d.a.egress_one_way_us);
            uq.push(d.a.up_queue_us);
            aqm += u64::from(d.a.up_aqm);
        }
        let source = match a {
            Access::Fiber => "上 20–1000、下 100–1000；单程 3–7；满载 +10–30（FCC fiber）",
            Access::WifiCable => "上 4–20、下 50–300；单程 6–12；上行 +65–230 或 AQM 15–30（M-Lab、FCC cable、Comcast）",
            Access::WifiDsl => "上 1–5、下 10–50；单程 11–17；上行 +150–690（FCC DSL）",
            Access::Cellular => "合成轨迹（假设）；单程 15–40；深队列",
            Access::Starlink => "假设的速率；单程 20–40 加边界尖峰",
            Access::Hotel => "限速 2–20（假设）；单程 5–15",
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {}% | {source} |",
            a.name(),
            quantiles(&up, 1_000_000),
            quantiles(&down, 1_000_000),
            quantiles(&ow, 1_000),
            quantiles(&uq, 1_000),
            aqm * 100 / n.max(1),
        );
    }
    let _ = writeln!(
        out,
        "\n## Wi-Fi 局域网段（路由器 → 设备），每档 200 个、每个 10 分钟（共 2000 个分钟均值）\n"
    );
    let _ = writeln!(
        out,
        "| 档 | 分钟均值（排队）中位 / P90 / P99 ms | > 200 ms 的包 | 出处 |\n|---|---|---|---|"
    );
    let mut all_means = Vec::new();
    let (mut all_over, mut all_n) = (0u64, 0u64);
    for (level, source) in [
        (WifiLevel::Quiet, "腾讯：周边 2 个 AP 0.08%"),
        (WifiLevel::Crowded, "腾讯：≥ 8 个 AP 1.34%"),
    ] {
        let mut means = Vec::new();
        let (mut over, mut total) = (0u64, 0u64);
        for seed in 0..200 {
            let (m, o, k) = wifi_probe(level, seed);
            means.extend(m);
            over += o;
            total += k;
        }
        all_means.extend(means.iter().copied());
        all_over += over;
        all_n += total;
        let _ = writeln!(
            out,
            "| {level:?} | {:.1} / {:.1} / {:.1} | {:.3}% | {source} |",
            q(means.clone(), 50) as f64 / 1e3,
            q(means.clone(), 90) as f64 / 1e3,
            q(means, 99) as f64 / 1e3,
            over as f64 * 100.0 / total.max(1) as f64
        );
    }
    let _ = writeln!(
        out,
        "| 50/50 混合 | {:.1} / {:.1} / {:.1} | {:.3}% | 清华：分钟均值中位 3、P90 20、P99 250 ms |",
        q(all_means.clone(), 50) as f64 / 1e3,
        q(all_means.clone(), 90) as f64 / 1e3,
        q(all_means, 99) as f64 / 1e3,
        all_over as f64 * 100.0 / all_n.max(1) as f64
    );
}
