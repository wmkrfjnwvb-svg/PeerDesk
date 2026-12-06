//! 手机走蜂窝、经中继控 Mac 的量尺（`peerdesk_e2e::mobile`）：每个变体 12 个种子，按均值加两倍标准误汇总。
//! 耗时长（2880×1800、60 帧真编码），不进 CI：
//!
//! ```text
//! cargo test -p peerdesk-e2e --release --test mobile_relay -- --ignored --nocapture
//! ```
//!
//! 环境变量：
//! - `PEERDESK_SEEDS`：种子数（默认 12）；
//! - `PEERDESK_MOBILE_VARIANTS`：跑哪几个，逗号分开（默认 `66k,110k,200k,shared,batch`）；
//!   `shared` 是两路会话共用 110 KB 的桶，`batch` 是没有令牌桶、蜂窝成批交付的对照；
//! - `PEERDESK_MOBILE_MAX_BPS`：码率上限（默认产品的 30 Mbps）。评估“中继告诉两端每个会话最多能用多少”时设成那个值；
//! - `PEERDESK_MOBILE_OUT`：目录，每次运行写一份被控端记录（`<变体>-<种子>[-<对>].pdsr`，可以用 `pdsr_report` 看）；
//! - `PEERDESK_MOBILE_DETAIL=1`：逐条列出每次卡顿和原因；
//! - `PEERDESK_THREADS`：并行几个（默认 4）。
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use peerdesk_e2e::mobile::{self, Bottleneck, Cause, Report};
use peerdesk_e2e::{run_multi_recorded, run_recorded, vt_like};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
struct Job {
    variant: String,
    seed: u64,
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// 跑一个（变体, 种子），交回每一对的汇总。
fn run_one(job: &Job, max_bps: u64, out: Option<&str>) -> Vec<Report> {
    let _ = vt_like::take_log();
    let burst = |v: &str| v.trim_end_matches('k').parse::<u64>().ok().map(|k| k * 1000);
    let save = |name: String, bytes: &[u8]| {
        if let Some(dir) = out {
            std::fs::write(format!("{dir}/{name}.pdsr"), bytes).unwrap();
        }
    };
    if job.variant == "shared" {
        let mut m = mobile::shared(job.seed, 110_000, 0);
        for p in &mut m.pairs {
            p.scenario.max_bps = max_bps;
        }
        let end = mobile::duration_us(&m.pairs[0].scenario);
        let runs = run_multi_recorded(&m).unwrap();
        let log = vt_like::take_log();
        return runs
            .iter()
            .enumerate()
            .map(|(i, (o, rec))| {
                save(format!("shared-{}-{i}", job.seed), rec);
                let mine: Vec<vt_like::VtEvent> = log.iter().copied().filter(|e| e.pair == i).collect();
                mobile::analyse(o, rec, &mine, mobile::RELAY_RATE_BPS, end)
            })
            .collect();
    }
    let b = if job.variant == "batch" {
        Bottleneck::CellBatch
    } else {
        Bottleneck::RelayCap {
            burst_bytes: burst(&job.variant).expect("变体名"),
        }
    };
    let mut s = mobile::scenario(job.seed, b);
    s.max_bps = max_bps;
    let end = mobile::duration_us(&s);
    let (o, rec) = run_recorded(&s).unwrap();
    save(format!("{}-{}", job.variant, job.seed), &rec);
    let log = vt_like::take_log();
    vec![mobile::analyse(&o, &rec, &log, b.sustained_bps(), end)]
}

/// 均值和两倍标准误。
fn mean_2se(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    if v.is_empty() {
        return (0.0, 0.0);
    }
    let mean = v.iter().sum::<f64>() / n;
    let var = if v.len() > 1 {
        v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)
    } else {
        0.0
    };
    (mean, 2.0 * (var / n).sqrt())
}

fn line(name: &str, rs: &[Report], f: impl Fn(&Report) -> u64) -> String {
    let v: Vec<f64> = rs.iter().map(|r| f(r) as f64).collect();
    let (m, e) = mean_2se(&v);
    format!("  {name:<34} {m:>9.1} ± {e:<7.1}")
}

fn summary(variant: &str, rs: &[Report]) {
    println!("\n## {variant}（{} 次）", rs.len());
    let rows: Vec<(&str, Box<dyn Fn(&Report) -> u64>)> = vec![
        ("冻结 >1 s（次）", Box::new(|r: &Report| r.freezes_1s)),
        ("卡顿 >200 ms（次）", Box::new(|r: &Report| r.stalls_200ms)),
        ("最长等待 ms", Box::new(|r: &Report| r.max_wait_ms)),
        ("等待 p50 ms", Box::new(|r: &Report| r.wait_ms.0)),
        ("等待 p95 ms", Box::new(|r: &Report| r.wait_ms.1)),
        ("操作到画面 p50 ms", Box::new(|r: &Report| r.input_ms.0)),
        ("操作到画面 p95 ms", Box::new(|r: &Report| r.input_ms.1)),
        ("容量估计 中位 kbps", Box::new(|r: &Report| r.estimate_kbps.0)),
        ("容量估计 p95 kbps", Box::new(|r: &Report| r.estimate_kbps.1)),
        ("容量估计 最大 kbps", Box::new(|r: &Report| r.estimate_kbps.2)),
        ("估计÷真实 中位 ‰", Box::new(|r: &Report| r.ratio_permille.0)),
        ("估计÷真实 p95 ‰", Box::new(|r: &Report| r.ratio_permille.1)),
        ("估计 >1.5 倍的时间 ‰", Box::new(|r: &Report| r.over_permille.0)),
        ("估计 >2 倍的时间 ‰", Box::new(|r: &Report| r.over_permille.1)),
        ("码率 中位 kbps", Box::new(|r: &Report| r.rate_kbps.0)),
        ("帧大小 p50 B", Box::new(|r: &Report| r.frame_bytes.0)),
        ("帧大小 p90 B", Box::new(|r: &Report| r.frame_bytes.1)),
        ("帧大小 最大 B", Box::new(|r: &Report| r.frame_bytes.2)),
        ("收齐 p50 ms", Box::new(|r: &Report| r.assembly_ms.0)),
        ("收齐 p95 ms", Box::new(|r: &Report| r.assembly_ms.1)),
        ("收齐 最大 ms", Box::new(|r: &Report| r.assembly_ms.2)),
        ("编码器 交帧", Box::new(|r: &Report| r.vt.0)),
        ("编码器 丢帧", Box::new(|r: &Report| r.vt.1)),
        ("编码器 给的码率 中位 kbps", Box::new(|r: &Report| r.vt.2)),
        ("编码器 给的码率 最大 kbps", Box::new(|r: &Report| r.vt.3)),
        ("编码器 码率≥20M 的交帧 ‰", Box::new(|r: &Report| r.vt.4)),
    ];
    for (name, f) in &rows {
        println!("{}", line(name, rs, f));
    }
    // 关键帧按原因（全部运行合计）
    let mut keys: Vec<(String, u64, Vec<u64>)> = Vec::new();
    for r in rs {
        for (reason, n, med, max) in &r.keyframes {
            match keys.iter_mut().find(|k| &k.0 == reason) {
                Some(k) => {
                    k.1 += n;
                    k.2.push(*med);
                    k.2.push(*max);
                }
                None => keys.push((reason.clone(), *n, vec![*med, *max])),
            }
        }
    }
    println!("  关键帧（{} 次合计）：", rs.len());
    for (reason, n, sizes) in &keys {
        println!(
            "    {reason}：{n} 个，各次中位/最大里最大的 {} KB",
            sizes.iter().max().unwrap_or(&0) / 1000
        );
    }
    // 卡顿原因
    for (label, min_ms) in [("卡顿 >200 ms", 200u64), ("冻结 >1 s", 1000)] {
        let parts: Vec<String> = Cause::ALL
            .iter()
            .map(|c| {
                let n: usize = rs
                    .iter()
                    .map(|r| r.stalls.iter().filter(|s| s.cause == *c && s.wait_ms > min_ms).count())
                    .sum();
                format!("{} {n}", c.name())
            })
            .collect();
        println!("  {label} 的原因（合计）：{}", parts.join("，"));
    }
}

#[test]
#[ignore = "耗时长：2880×1800、60 帧，每个变体 12 个种子；手动跑"]
fn mobile_relay() {
    let seeds = env_u64("PEERDESK_SEEDS", 12);
    let max_bps = env_u64("PEERDESK_MOBILE_MAX_BPS", 30_000_000);
    let threads = usize::try_from(env_u64("PEERDESK_THREADS", 4)).unwrap();
    let detail = std::env::var("PEERDESK_MOBILE_DETAIL").is_ok_and(|v| v == "1");
    let out = std::env::var("PEERDESK_MOBILE_OUT").ok();
    if let Some(dir) = &out {
        std::fs::create_dir_all(dir).unwrap();
    }
    let variants: Vec<String> = std::env::var("PEERDESK_MOBILE_VARIANTS")
        .unwrap_or_else(|_| "66k,110k,200k,shared,batch".into())
        .split(',')
        .map(str::to_owned)
        .collect();
    let mut jobs: Vec<Job> = Vec::new();
    for v in &variants {
        for seed in 1..=seeds {
            jobs.push(Job {
                variant: v.clone(),
                seed,
            });
        }
    }
    jobs.reverse();
    let queue = Arc::new(Mutex::new(jobs));
    let results: Arc<Mutex<Vec<(Job, Vec<Report>)>>> = Arc::new(Mutex::new(Vec::new()));
    let started = std::time::Instant::now();
    let handles: Vec<_> = (0..threads)
        .map(|_| {
            let (queue, results, out) = (Arc::clone(&queue), Arc::clone(&results), out.clone());
            std::thread::Builder::new()
                .stack_size(64 << 20)
                .spawn(move || loop {
                    let Some(job) = queue.lock().unwrap().pop() else {
                        return;
                    };
                    let t = std::time::Instant::now();
                    let rs = run_one(&job, max_bps, out.as_deref());
                    eprintln!(
                        "{} 种子 {} 跑完 {:.0} s：冻结 {:?}，估计中位 {:?} kbps",
                        job.variant,
                        job.seed,
                        t.elapsed().as_secs_f64(),
                        rs.iter().map(|r| r.freezes_1s).collect::<Vec<_>>(),
                        rs.iter().map(|r| r.estimate_kbps.0).collect::<Vec<_>>()
                    );
                    results.lock().unwrap().push((job, rs));
                })
                .unwrap()
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let mut results = Arc::try_unwrap(results).unwrap().into_inner().unwrap();
    results.sort_by(|a, b| (a.0.variant.clone(), a.0.seed).cmp(&(b.0.variant.clone(), b.0.seed)));
    println!(
        "# 手机走中继（码率上限 {} kbps，{} 个种子，{:.0} 分钟）",
        max_bps / 1000,
        seeds,
        started.elapsed().as_secs_f64() / 60.0
    );
    for v in &variants {
        let rs: Vec<Report> = results
            .iter()
            .filter(|(j, _)| &j.variant == v)
            .flat_map(|(_, r)| r.iter().cloned())
            .collect();
        summary(v, &rs);
        if detail {
            for (j, rs) in results.iter().filter(|(j, _)| &j.variant == v) {
                for (i, r) in rs.iter().enumerate() {
                    for s in &r.stalls {
                        println!(
                            "    种子 {} 对 {i}：{} ms 起等 {} ms（{:?}）{}：{}",
                            j.seed,
                            s.since_ms,
                            s.wait_ms,
                            s.action,
                            s.cause.name(),
                            s.detail
                        );
                    }
                }
            }
        }
    }
}
