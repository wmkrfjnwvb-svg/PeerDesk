//! 2026-11-30 用户实测“局域网 Win 控 Win”的复刻（量尺，先不设门槛）。
//!
//! 真实会话（被控端日志 05:15:23–05:16:49，87 秒）：1920×1080，局域网 Wi-Fi 容量约 25 Mbps，第 21 秒起别人在局域网上
//! 下载，RTT 从 15 ms 涨到 41–72 ms（排队常驻 30–65 ms、延迟趋势是平的、没有丢包），54 秒后撤掉。自己只发 20–200 kbps，
//! 码率却每次减半：11364 → 100 kbps，画面一直糊。网络参数和来源见 `peerdesk_e2e::homes::lan_replica_wifi`。
//!
//! 测量，手动运行（不进 CI）：
//! `PEERDESK_SEEDS=12 cargo test -p peerdesk-e2e --release --test lan_replica lan_replica_measure -- --ignored --exact --nocapture`
//! 另有：`PEERDESK_CROSS=0` 不加交叉流量（对照）、`PEERDESK_TRACE_DIR=目录` 每个种子存一份发送端的决定记录、
//! `PEERDESK_CROSS_MB` 交叉 TCP 的字节数（默认 164，约 54 秒），`PEERDESK_SEED=n` 只跑第 n 个种子。
#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::indexing_slicing,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

use peerdesk_core::adaptive::Profile;
use peerdesk_e2e::homes::{
    lan_replica, LAN_REPLICA_CROSS_END_US, LAN_REPLICA_CROSS_START_US, LAN_REPLICA_RATE_BPS,
};
use peerdesk_e2e::{
    run, Action, CodecKind, ContentPolicy, EstimatorKind, NetworkPlan, Outcome, Phase, Scenario,
};

const fn p(action: Action, frames: u32) -> Phase {
    Phase { action, frames }
}

/// 帧率：仿真用 30（产品能到 60；日志里轻操作时每秒 4–27 帧，到不了 30，所以帧率不是限制）。
const FPS: u32 = 30;
/// 码率“恢复”的线（比特每秒）：链路 25 Mbps，8 Mbps 够一个 1080p 大帧在预算里发完。
const RECOVERED_BPS: u64 = 8_000_000;
/// 码率“塌下”的线：低于它算塌（日志里最低 100 kbps，减半几次就穿过 1 Mbps）。
const COLLAPSED_BPS: u64 = 1_000_000;

/// 办公轻操作，照日志的节奏（会话第几秒，发的量）：
/// - 0–21 s 交叉流量之前：鼠标动（每秒 23 帧，每帧 0–1 KB，约 100 kbps）；
/// - 第 35 s：切页面，一帧 2.4 Mbps 的大帧（日志 05:15:58 `video_kbps` 2438），接着 2 秒停下；
/// - 第 55–56 s：切页面加滚动，3.9 Mbps、2.9 Mbps 各 1 秒（05:16:18、05:16:19），接着 2 秒停下；
/// - 第 57–75 s：每秒 3–4 帧、每帧约 3 KB 的零星小更新（05:16:21 之后 `video_kbps` 80–140，`fps` 3–5），用打字近似；
/// - 75 s 撤掉交叉流量之后：鼠标动、切一次页面、停 3 秒、鼠标动、停 3 秒。
fn workload() -> Vec<Phase> {
    vec![
        p(Action::Pointer, 300),  // 0–10 s
        p(Action::Switching, 3),  // 10 s 一次切换
        p(Action::Pointer, 300),  // 10–20 s
        p(Action::Pointer, 45),   // 20–21.5 s
        p(Action::Pointer, 400),  // 21.5–35 s 交叉流量期间的鼠标动
        p(Action::Switching, 3),  // 35 s 切页面
        p(Action::Idle, 60),      // 停下 2 秒（第一段停下）
        p(Action::Pointer, 400),  // 37–50 s
        p(Action::Pointer, 140),  // 50–55 s
        p(Action::Switching, 3),  // 55 s 切页面
        p(Action::Scrolling, 30), // 滚动 1 秒
        p(Action::Idle, 60),      // 停下 2 秒（第二段停下）
        p(Action::Typing, 90),    // 58–61 s 零星小更新
        p(Action::Pointer, 300),  // 61–71 s
        p(Action::Typing, 90),    // 71–74 s
        p(Action::Pointer, 30),   // 74–75 s
        p(Action::Pointer, 300),  // 75–85 s 撤掉之后
        p(Action::Switching, 3),  // 85 s 切页面
        p(Action::Idle, 90),      // 停下 3 秒（撤掉之后）
        p(Action::Pointer, 300),  // 88–98 s
        p(Action::Idle, 90),      // 停下 3 秒（收尾）
    ]
}

pub(crate) fn scenario(seed: u64, cross: bool, bytes: u64) -> Scenario {
    let mut s = Scenario::fixed("lan-replica", workload());
    s.width = 1920;
    s.height = 1080;
    s.fps = FPS;
    // 真 OpenH264：画面是真像素。日志里是 Quick Sync 硬编，仿真里没有硬编，差别见报告
    s.codec = CodecKind::H264;
    s.profile = Profile::STABLE;
    s.estimator = EstimatorKind::PRODUCT;
    s.start_bps = ContentPolicy::OFFICE.start_bps;
    s.seed = seed;
    s.trace = true;
    s.network = NetworkPlan::Segmented(Box::new(lan_replica(cross.then_some(bytes))));
    s
}

/// 一行“降码率 A → B kbps”里的两个数。
fn cut_of(line: &str) -> Option<(u64, u64)> {
    let rest = line.split("降码率 ").nth(1)?;
    let mut parts = rest.split(' ');
    let from = parts.next()?.parse().ok()?;
    let to = parts.nth(1)?.parse().ok()?;
    Some((from, to))
}

/// 5% 分位（排序后第 n/20 个）；空为 0。
fn p5(sorted: &[u64]) -> u64 {
    sorted.get(sorted.len() / 20).copied().unwrap_or(0)
}

/// 排好序的数里第 `per_mille`‰ 处的那个；空为 0。
fn pick(sorted: &[f64], per_mille: usize) -> f64 {
    let i = (sorted.len() * per_mille / 1000).min(sorted.len().saturating_sub(1));
    sorted.get(i).copied().unwrap_or(0.0)
}

/// 一次运行里量尺要的数字。
#[derive(Debug, Default, Clone)]
struct Sample {
    freezes: u32,
    max_wait_ms: f64,
    /// 交叉流量期间（开始后 2 秒到撤掉）：最低码率、5% 分位（kbps）。
    during_min: u64,
    during_p5: u64,
    /// 交叉流量期间码率低于 1 Mbps 的反馈占比（%）。
    during_low_pct: f64,
    /// 撤掉之后（到结束）：最低码率、5% 分位（kbps）。
    after_min: u64,
    after_p5: u64,
    /// 塌下（码率第一次低于 1 Mbps，交叉流量开始之后）的时刻（秒）；没塌为 `None`。
    collapsed_s: Option<f64>,
    /// 塌下之后第一次回到 8 Mbps 以上的时刻（秒）；没回来为 `None`。
    recovered_s: Option<f64>,
    /// 停下的阶段里没变清晰的次数：交叉流量期间 / 撤掉之后。
    unsharp_during: u32,
    unsharp_after: u32,
    /// 交叉流量期间“趋势正常”的降码率次数，其中降幅过半的次数。
    cuts_normal_trend: u32,
    cuts_deep: u32,
    /// 交叉流量期间真实排队（瓶颈）的中位、90% 分位、最大（毫秒）。
    queue_p50: f64,
    queue_p90: f64,
    queue_max: f64,
    /// 接收端报告的排队读数（和日志的 `queue_ms` 同一个量）：交叉流量之前（2–20 s）、期间的中位和 90% 分位（毫秒）。
    rep_pre: (f64, f64),
    rep_during: (f64, f64),
    /// 真实排队最后一次高于 20 ms 的时刻（秒）：交叉流量实际撤掉的时刻的近似。
    cross_end_s: f64,
    /// 交叉流量期间我们自己的包被丢尾丢掉的个数、自己发出的平均码率（kbps）。
    own_queue_dropped: u64,
    /// 交叉的 TCP 送达的字节数（MB）。
    cross_mb: f64,
}

fn measure_one(seed: u64, cross: bool, bytes: u64) -> Sample {
    let o: Outcome = run(&scenario(seed, cross, bytes)).unwrap();
    // 调试：PEERDESK_TRACE_DIR 指向一个目录时，每个种子存一份发送端的决定记录
    if let Some(dir) = std::env::var_os("PEERDESK_TRACE_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("trace-{seed}.txt")), o.trace.join("\n")).unwrap();
    }
    let from_ms = LAN_REPLICA_CROSS_START_US / 1000;
    let to_ms = LAN_REPLICA_CROSS_END_US / 1000;
    let rate = |a: u64, b: u64| -> Vec<u64> {
        let mut v: Vec<u64> = o
            .features
            .iter()
            .filter(|f| f.t_ms >= a && f.t_ms < b)
            .map(|f| f.rate_bps / 1000)
            .collect();
        v.sort_unstable();
        v
    };
    let during = rate(from_ms + 2_000, to_ms);
    let after = rate(to_ms, u64::MAX);
    let collapsed = o
        .features
        .iter()
        .find(|f| f.t_ms >= from_ms && f.rate_bps < COLLAPSED_BPS)
        .map(|f| f.t_ms);
    let recovered = collapsed.and_then(|c| {
        o.features
            .iter()
            .find(|f| f.t_ms > c && f.rate_bps >= RECOVERED_BPS)
            .map(|f| f.t_ms)
    });
    // 停下的阶段：按阶段起点判属于哪一边
    let mut frame = 0u32;
    let (mut unsharp_during, mut unsharp_after) = (0, 0);
    for (plan, ph) in workload().iter().zip(&o.phases) {
        let start_ms = u64::from(frame) * 1000 / u64::from(FPS);
        frame += plan.frames;
        if ph.action == Action::Idle && ph.sharp_ms.is_none() {
            if start_ms >= from_ms && start_ms < to_ms {
                unsharp_during += 1;
            } else if start_ms >= to_ms {
                unsharp_after += 1;
            }
        }
    }
    let mut cuts_normal = 0;
    let mut cuts_deep = 0;
    for l in &o.trace {
        if !l.contains("降码率") || !l.contains("趋势正常") {
            continue;
        }
        cuts_normal += 1;
        if cut_of(l).is_some_and(|(a, b)| b.saturating_mul(2) <= a) {
            cuts_deep += 1;
        }
    }
    let mut q: Vec<f64> = o
        .features
        .iter()
        .filter(|f| f.t_ms >= from_ms + 2_000 && f.t_ms < to_ms)
        .map(|f| f.true_queue_us as f64 / 1000.0)
        .collect();
    q.sort_by(f64::total_cmp);
    let at = |per_mille: usize| pick(&q, per_mille);
    let reported = |a: u64, b: u64| -> (f64, f64) {
        let mut v: Vec<f64> = o
            .features
            .iter()
            .filter(|f| f.t_ms >= a && f.t_ms < b)
            .map(|f| f64::from(f.queue_us) / 1000.0)
            .collect();
        v.sort_by(f64::total_cmp);
        (pick(&v, 500), pick(&v, 900))
    };
    let cross_end_s = o
        .features
        .iter()
        .filter(|f| f.t_ms >= from_ms && f.true_queue_us > 20_000)
        .map(|f| f.t_ms)
        .max()
        .map_or(0.0, |t| t as f64 / 1000.0);
    let own_dropped = o.segments.first().map_or(0, |s| s.stats.queue_dropped);
    Sample {
        freezes: o.freezes,
        max_wait_ms: o.max_wait_ms,
        during_min: during.first().copied().unwrap_or(0),
        during_p5: p5(&during),
        during_low_pct: 100.0 * during.iter().filter(|r| **r < COLLAPSED_BPS / 1000).count() as f64
            / during.len().max(1) as f64,
        after_min: after.first().copied().unwrap_or(0),
        after_p5: p5(&after),
        collapsed_s: collapsed.map(|t| t as f64 / 1000.0),
        recovered_s: recovered.map(|t| t as f64 / 1000.0),
        unsharp_during,
        unsharp_after,
        cuts_normal_trend: cuts_normal,
        cuts_deep,
        queue_p50: at(500),
        queue_p90: at(900),
        queue_max: q.last().copied().unwrap_or(0.0),
        own_queue_dropped: own_dropped,
        rep_pre: reported(2_000, from_ms),
        rep_during: reported(from_ms + 2_000, to_ms),
        cross_end_s,
        cross_mb: o
            .cross
            .first()
            .map_or(0.0, |c| c.delivered_bytes as f64 / 1e6),
    }
}

fn mean_se(v: &[f64]) -> (f64, f64) {
    let n = v.len().max(1) as f64;
    let m = v.iter().sum::<f64>() / n;
    let var = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
    (m, (var / n).sqrt())
}

#[test]
#[ignore = "测量用，手动运行（见文件头注释）"]
fn lan_replica_measure() {
    let seeds: u64 = std::env::var("PEERDESK_SEEDS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(12);
    let cross = std::env::var("PEERDESK_CROSS").map_or(true, |v| v != "0");
    // 25 Mbps 满速 54 秒的字节数；TCP 实际吞吐略低（我们自己的流量、头部），按 PEERDESK_CROSS_MB 校准
    let mb: u64 = std::env::var("PEERDESK_CROSS_MB")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(164);
    let bytes = mb * 1_000_000;
    // 诊断：PEERDESK_SEED=n 只跑第 n 个种子（配合 PEERDESK_TRACE_DIR 看一次塌下）
    let jobs: Vec<u64> = match std::env::var("PEERDESK_SEED")
        .ok()
        .and_then(|n| n.parse().ok())
    {
        Some(one) => vec![one],
        None => (1..=seeds).collect(),
    };
    let workers = std::env::var("PEERDESK_JOBS")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .or_else(|| std::thread::available_parallelism().ok().map(usize::from))
        .unwrap_or(1)
        .clamp(1, jobs.len());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::new());
    let started = std::time::Instant::now();
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(seed) = jobs.get(i).copied() else {
                    break;
                };
                let s = measure_one(seed, cross, bytes);
                done.lock().unwrap().push((seed, s));
            });
        }
    });
    let mut done = done.into_inner().unwrap();
    done.sort_by_key(|(seed, _)| *seed);
    println!(
        "局域网 Win 控 Win 复刻：{seeds} 个种子，容量 {} Mbps，交叉流量 {}（{:.0}–{:.0} s）",
        LAN_REPLICA_RATE_BPS / 1_000_000,
        if cross { "开" } else { "关" },
        LAN_REPLICA_CROSS_START_US as f64 / 1e6,
        LAN_REPLICA_CROSS_END_US as f64 / 1e6
    );
    println!("| 种子 | 冻结 | 最长等待 ms | 期间最低 kbps | 期间 5% kbps | 之后最低 kbps | 之后 5% kbps | 塌下 s | 恢复 s | 塌下到恢复 s | 没清晰（期间/之后） | 趋势正常的降码率（过半） | 排队 p50/p90/max ms | 报告排队 之前/期间 p50,p90 ms | 自己被丢 | 交叉送达 MB / 撤掉 s |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    let fmt = |v: Option<f64>| v.map_or("无".to_owned(), |x| format!("{x:.1}"));
    for (seed, s) in &done {
        let dur = match (s.collapsed_s, s.recovered_s) {
            (Some(c), Some(r)) => format!("{:.1}", r - c),
            (Some(_), None) => "未恢复".to_owned(),
            _ => "没塌".to_owned(),
        };
        println!(
            "| {seed} | {} | {:.0} | {} | {} | {} | {} | {} | {} | {dur} | {}/{} | {} ({}) | {:.0}/{:.0}/{:.0} | {:.0},{:.0} / {:.0},{:.0} | {} | {:.0} / {:.0} |",
            s.freezes,
            s.max_wait_ms,
            s.during_min,
            s.during_p5,
            s.after_min,
            s.after_p5,
            fmt(s.collapsed_s),
            fmt(s.recovered_s),
            s.unsharp_during,
            s.unsharp_after,
            s.cuts_normal_trend,
            s.cuts_deep,
            s.queue_p50,
            s.queue_p90,
            s.queue_max,
            s.rep_pre.0,
            s.rep_pre.1,
            s.rep_during.0,
            s.rep_during.1,
            s.own_queue_dropped,
            s.cross_mb,
            s.cross_end_s,
        );
    }
    let all: Vec<&Sample> = done.iter().map(|(_, s)| s).collect();
    let col = |f: &dyn Fn(&Sample) -> f64| -> (f64, f64) {
        mean_se(&all.iter().map(|s| f(s)).collect::<Vec<_>>())
    };
    let line = |name: &str, f: &dyn Fn(&Sample) -> f64| {
        let (m, se) = col(f);
        println!("{name}：{m:.1} ± {se:.1}（均值 ± 标准误）");
    };
    println!("\n汇总（{} 次）：", all.len());
    line("冻结次数", &|s| f64::from(s.freezes));
    line("最长等待 ms", &|s| s.max_wait_ms);
    line("期间最低码率 kbps", &|s| s.during_min as f64);
    line("期间 5% 分位码率 kbps", &|s| s.during_p5 as f64);
    line("期间码率低于 1 Mbps 的时间占比 %", &|s| {
        s.during_low_pct
    });
    line("之后最低码率 kbps", &|s| s.after_min as f64);
    line("之后 5% 分位码率 kbps", &|s| s.after_p5 as f64);
    line("趋势正常的降码率次数", &|s| {
        f64::from(s.cuts_normal_trend)
    });
    line("其中降幅过半", &|s| f64::from(s.cuts_deep));
    line("停下后没变清晰（期间）", &|s| {
        f64::from(s.unsharp_during)
    });
    line("停下后没变清晰（之后）", &|s| {
        f64::from(s.unsharp_after)
    });
    line("交叉期间真实排队中位 ms", &|s| s.queue_p50);
    line("交叉期间真实排队 p90 ms", &|s| s.queue_p90);
    line("报告排队 交叉之前 p50 ms", &|s| s.rep_pre.0);
    line("报告排队 交叉之前 p90 ms", &|s| s.rep_pre.1);
    line("报告排队 交叉期间 p50 ms", &|s| s.rep_during.0);
    line("报告排队 交叉期间 p90 ms", &|s| s.rep_during.1);
    line("交叉流量实际撤掉的时刻 s", &|s| s.cross_end_s);
    line("交叉期间自己被丢尾的包", &|s| {
        s.own_queue_dropped as f64
    });
    let collapsed = all.iter().filter(|s| s.collapsed_s.is_some()).count();
    let recovered: Vec<f64> = all
        .iter()
        .filter_map(|s| Some(s.recovered_s? - s.collapsed_s?))
        .collect();
    let (rm, rse) = mean_se(&recovered);
    println!(
        "码率塌到 1 Mbps 以下：{collapsed}/{} 次；塌下后回到 8 Mbps 以上：{}/{collapsed} 次，用时 {rm:.1} ± {rse:.1} s，最慢 {:.1} s",
        all.len(),
        recovered.len(),
        recovered.iter().copied().fold(0.0, f64::max),
    );
    let before_end = all
        .iter()
        .filter(|s| {
            s.recovered_s
                .is_some_and(|r| r * 1000.0 < LAN_REPLICA_CROSS_END_US as f64 / 1000.0)
        })
        .count();
    println!("其中在交叉流量撤掉之前就回来的：{before_end} 次");
    println!("用时 {:.0} 秒", started.elapsed().as_secs_f64());
}
