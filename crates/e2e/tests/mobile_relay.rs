//! 手机走蜂窝、经中继控 Mac 的量尺（`peerdesk_e2e::mobile`）：每个变体 12 个种子，按均值加两倍标准误汇总。
//! 耗时长（2880×1800、60 帧真编码），不进 CI：
//!
//! ```text
//! cargo test -p peerdesk-e2e --release --test mobile_relay -- --ignored --nocapture
//! ```
//!
//! 环境变量：
//! - `PEERDESK_SEEDS`：种子数（默认 12）；`PEERDESK_SEED_FROM`：从哪个种子开始（默认 1）；
//! - `PEERDESK_MOBILE_VARIANTS`：跑哪几个，逗号分开（默认 `66k,110k,200k,shared,batch`）；
//!   `shared` 是两路会话共用 110 KB 的桶，`batch` 是没有令牌桶、蜂窝成批交付的对照；
//! - `PEERDESK_MOBILE_MAX_BPS`：码率上限（默认产品的 30 Mbps）。评估“中继告诉两端每个会话最多能用多少”时设成那个值；
//! - `PEERDESK_MOBILE_OUT`：目录，每次运行写一份被控端记录（`<变体>-<种子>[-<对>].pdsr`，可以用 `pdsr_report` 看）；
//! - `PEERDESK_MOBILE_DETAIL=1`：逐条列出每次卡顿和原因；
//! - `PEERDESK_THREADS`：并行几个（默认 4）；
//! - `PEERDESK_MOBILE_MERGE`：以前的输出文件（逗号分开），把里面码率上限相同的 `RUN` 行合进汇总。每跑完一次就输出一行
//!   `RUN …`（这一次的全部汇总项），一批被打断时只补跑缺的种子（`PEERDESK_SEED_FROM`），再合起来汇总；
//!   `PEERDESK_MOBILE_VARIANTS` 为空时只汇总、不跑。
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::print_stdout
)]

use peerdesk_e2e::mobile::{self, Bottleneck, Cause, Report};
use peerdesk_e2e::{run_multi_recorded, run_recorded, vt_like};
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::{Arc, Mutex};

/// 汇总表的一行：名字和从一次运行里取数的办法。
type Row = (&'static str, fn(&Report) -> u64);

#[derive(Debug, Clone)]
struct Job {
    variant: String,
    seed: u64,
}

/// 一路会话一次运行的结果。跑完马上写成一行 `RUN …`（[`Saved::encode`]），之后可以读回来合进汇总
/// （`PEERDESK_MOBILE_MERGE`）：一批跑到一半被打断时，跑完的不用重跑。
#[derive(Debug, Clone, PartialEq)]
struct Saved {
    variant: String,
    seed: u64,
    pair: usize,
    max_bps: u64,
    /// 按 [`rows`] 的顺序。
    values: Vec<u64>,
    /// 按 [`Cause::ALL`] 的顺序：超过 200 ms 的次数、超过 1 s 的次数。
    causes: Vec<(u64, u64)>,
    /// 关键帧：原因、个数、最大的字节数。
    keys: Vec<(String, u64, u64)>,
}

impl Saved {
    fn new(job: &Job, pair: usize, max_bps: u64, r: &Report) -> Self {
        let count = |c: Cause, min_ms: u64| {
            u64::try_from(
                r.stalls
                    .iter()
                    .filter(|s| s.cause == c && s.wait_ms > min_ms)
                    .count(),
            )
            .unwrap()
        };
        Self {
            variant: job.variant.clone(),
            seed: job.seed,
            pair,
            max_bps,
            values: rows().iter().map(|(_, f)| f(r)).collect(),
            causes: Cause::ALL
                .iter()
                .map(|c| (count(*c, 200), count(*c, 1000)))
                .collect(),
            keys: r
                .keyframes
                .iter()
                .map(|(reason, n, med, max)| (reason.clone(), *n, *med.max(max)))
                .collect(),
        }
    }

    fn encode(&self) -> String {
        let join = |v: &[u64]| v.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        let causes: Vec<String> = self
            .causes
            .iter()
            .map(|(a, b)| format!("{a}/{b}"))
            .collect();
        let keys: Vec<String> = self
            .keys
            .iter()
            .map(|(reason, n, max)| format!("{reason}={n}={max}"))
            .collect();
        format!(
            "RUN\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            self.variant,
            self.seed,
            self.pair,
            self.max_bps,
            join(&self.values),
            causes.join(","),
            keys.join("|")
        )
    }

    /// 读回 [`Self::encode`] 写的一行；别的行（或者行的格式对不上，例如汇总项改过）是 `None`。
    fn decode(line: &str) -> Option<Self> {
        // 只去掉换行：没有关键帧时最后一栏是空的，行尾的制表符不能去掉
        let f: Vec<&str> = line.trim_end_matches(['\n', '\r']).split('\t').collect();
        let [tag, variant, seed, pair, max_bps, values, causes, keys] = f.as_slice() else {
            return None;
        };
        if *tag != "RUN" {
            return None;
        }
        let values: Vec<u64> = values
            .split(',')
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        let causes: Vec<(u64, u64)> = causes
            .split(',')
            .map(|c| {
                let (a, b) = c.split_once('/')?;
                Some((a.parse().ok()?, b.parse().ok()?))
            })
            .collect::<Option<_>>()?;
        let keys: Vec<(String, u64, u64)> = keys
            .split('|')
            .filter(|k| !k.is_empty())
            .map(|k| {
                let mut it = k.rsplitn(3, '=');
                let max = it.next()?.parse().ok()?;
                let n = it.next()?.parse().ok()?;
                Some((it.next()?.to_owned(), n, max))
            })
            .collect::<Option<_>>()?;
        if values.len() != rows().len() || causes.len() != Cause::ALL.len() {
            return None;
        }
        Some(Self {
            variant: (*variant).to_owned(),
            seed: seed.parse().ok()?,
            pair: pair.parse().ok()?,
            max_bps: max_bps.parse().ok()?,
            values,
            causes,
            keys,
        })
    }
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
    let burst = |v: &str| {
        v.trim_end_matches('k')
            .parse::<u64>()
            .ok()
            .map(|k| k * 1000)
    };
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
                let mine: Vec<vt_like::VtEvent> =
                    log.iter().copied().filter(|e| e.pair == i).collect();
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

/// 汇总表的各行：名字和从一次运行里取数的办法。改了这里，以前写下的 `RUN` 行就读不回来了（个数对不上）。
fn rows() -> Vec<Row> {
    vec![
        ("冻结 >1 s（次）", |r| r.freezes_1s),
        ("卡顿 >200 ms（次）", |r| r.stalls_200ms),
        ("最长等待 ms", |r| r.max_wait_ms),
        ("等待 p50 ms", |r| r.wait_ms.0),
        ("等待 p95 ms", |r| r.wait_ms.1),
        ("操作到画面 p50 ms", |r| r.input_ms.0),
        ("操作到画面 p95 ms", |r| r.input_ms.1),
        ("容量估计 中位 kbps", |r| r.estimate_kbps.0),
        ("容量估计 p95 kbps", |r| r.estimate_kbps.1),
        ("容量估计 最大 kbps", |r| r.estimate_kbps.2),
        ("估计÷真实 中位 ‰", |r| r.ratio_permille.0),
        ("估计÷真实 p95 ‰", |r| r.ratio_permille.1),
        ("估计 >1.5 倍的时间 ‰", |r| r.over_permille.0),
        ("估计 >2 倍的时间 ‰", |r| r.over_permille.1),
        ("码率 中位 kbps", |r| r.rate_kbps.0),
        ("帧大小 p50 B", |r| r.frame_bytes.0),
        ("帧大小 p90 B", |r| r.frame_bytes.1),
        ("帧大小 最大 B", |r| r.frame_bytes.2),
        ("收齐 p50 ms", |r| r.assembly_ms.0),
        ("收齐 p95 ms", |r| r.assembly_ms.1),
        ("收齐 最大 ms", |r| r.assembly_ms.2),
        ("编码器 交帧", |r| r.vt.0),
        ("编码器 丢帧", |r| r.vt.1),
        ("编码器 给的码率 中位 kbps", |r| r.vt.2),
        ("编码器 给的码率 最大 kbps", |r| r.vt.3),
        ("编码器 码率≥20M 的交帧 ‰", |r| r.vt.4),
    ]
}

fn summary(variant: &str, rs: &[Saved]) {
    let seeds: std::collections::BTreeSet<u64> = rs.iter().map(|r| r.seed).collect();
    println!(
        "\n## {variant}（{} 次，种子 {:?}）",
        rs.len(),
        seeds.iter().collect::<Vec<_>>()
    );
    for (i, (name, _)) in rows().iter().enumerate() {
        let v: Vec<f64> = rs.iter().map(|r| r.values[i] as f64).collect();
        let (m, e) = mean_2se(&v);
        println!("  {name:<34} {m:>9.1} ± {e:<7.1}");
    }
    // 关键帧按原因（全部运行合计）
    let mut keys: Vec<(String, u64, u64)> = Vec::new();
    for r in rs {
        for (reason, n, max) in &r.keys {
            match keys.iter_mut().find(|k| &k.0 == reason) {
                Some(k) => {
                    k.1 += n;
                    k.2 = k.2.max(*max);
                }
                None => keys.push((reason.clone(), *n, *max)),
            }
        }
    }
    println!("  关键帧（{} 次合计）：", rs.len());
    for (reason, n, max) in &keys {
        println!("    {reason}：{n} 个，最大 {} KB", max / 1000);
    }
    // 卡顿原因
    for (label, long) in [("卡顿 >200 ms", false), ("冻结 >1 s", true)] {
        let parts: Vec<String> = Cause::ALL
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let n: u64 = rs
                    .iter()
                    .map(|r| {
                        let (a, b) = r.causes[i];
                        if long {
                            b
                        } else {
                            a
                        }
                    })
                    .sum();
                format!("{} {n}", c.name())
            })
            .collect();
        println!("  {label} 的原因（合计）：{}", parts.join("，"));
    }
}

/// 读以前的输出里的 `RUN` 行（只要码率上限相同的）。
fn merged(files: &str, max_bps: u64) -> Vec<Saved> {
    files
        .split(',')
        .filter(|f| !f.is_empty())
        .flat_map(|f| {
            std::fs::read_to_string(f)
                .expect("读以前的输出")
                .lines()
                .filter_map(Saved::decode)
                .filter(|r| r.max_bps == max_bps)
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn a_saved_run_reads_back() {
    let saved = Saved {
        variant: "110k".into(),
        seed: 7,
        pair: 1,
        max_bps: 3_000_000,
        values: (0..u64::try_from(rows().len()).unwrap()).collect(),
        causes: vec![(3, 1); Cause::ALL.len()],
        keys: vec![("有帧丢了（接收端解不了后面的帧）".into(), 4, 405_098)],
    };
    assert_eq!(Saved::decode(&saved.encode()), Some(saved.clone()));
    let none = Saved {
        keys: Vec::new(),
        ..saved
    };
    assert_eq!(Saved::decode(&none.encode()), Some(none));
    assert_eq!(Saved::decode("110k 种子 1 跑完 209 s"), None);
    assert_eq!(
        Saved::decode("RUN\t110k\t1\t0\t3000000\t1,2\t\t"),
        None,
        "汇总项个数对不上"
    );
}

#[test]
#[ignore = "耗时长：2880×1800、60 帧，每个变体 12 个种子；手动跑"]
fn mobile_relay() {
    let seeds = env_u64("PEERDESK_SEEDS", 12);
    let first = env_u64("PEERDESK_SEED_FROM", 1);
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
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect();
    let mut jobs: Vec<Job> = Vec::new();
    for v in &variants {
        for seed in first..first + seeds {
            jobs.push(Job {
                variant: v.clone(),
                seed,
            });
        }
    }
    jobs.reverse();
    let queue = Arc::new(Mutex::new(jobs));
    let results: Arc<Mutex<Vec<Saved>>> = Arc::new(Mutex::new(Vec::new()));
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
                    // 跑完一个就写下来（一次写完，不和别的线程交错）：被打断时跑完的不白跑
                    let mut text = format!(
                        "{} 种子 {} 跑完 {:.0} s\n",
                        job.variant,
                        job.seed,
                        t.elapsed().as_secs_f64()
                    );
                    let saved: Vec<Saved> = rs
                        .iter()
                        .enumerate()
                        .map(|(i, r)| Saved::new(&job, i, max_bps, r))
                        .collect();
                    for (i, (r, sv)) in rs.iter().zip(&saved).enumerate() {
                        writeln!(text, "{}", sv.encode()).unwrap();
                        if !detail {
                            continue;
                        }
                        for st in &r.stalls {
                            writeln!(
                                text,
                                "    {} 种子 {} 对 {i}：{} ms 起等 {} ms（{:?}）{}：{}",
                                job.variant,
                                job.seed,
                                st.since_ms,
                                st.wait_ms,
                                st.action,
                                st.cause.name(),
                                st.detail
                            )
                            .unwrap();
                        }
                        // 离线拆“操作到画面”和编码器丢帧用的逐条记录（制表符分隔，没有的值写 -）
                        let opt = |v: Option<u64>| v.map_or("-".to_owned(), |v| v.to_string());
                        for x in &r.inputs {
                            writeln!(
                                text,
                                "IN\t{}\t{}\t{i}\t{:?}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                                job.variant,
                                job.seed,
                                x.action,
                                x.since_us,
                                x.wait_us,
                                opt(x.encoded_us),
                                opt(x.queued_us),
                                opt(x.first_sent_us),
                                opt(x.last_sent_us),
                                x.drops,
                                opt(x.first_drop_us),
                                x.bytes,
                                u8::from(x.key)
                            )
                            .unwrap();
                        }
                        for d in &r.drops {
                            writeln!(
                                text,
                                "DROP\t{}\t{}\t{i}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}x{}",
                                job.variant,
                                job.seed,
                                d.at_us,
                                d.bps,
                                d.qp,
                                d.max_qp,
                                d.predicted,
                                d.fill,
                                d.window,
                                d.size.0,
                                d.size.1
                            )
                            .unwrap();
                        }
                    }
                    let mut stdout = std::io::stdout().lock();
                    stdout.write_all(text.as_bytes()).unwrap();
                    stdout.flush().unwrap();
                    drop(stdout);
                    results.lock().unwrap().extend(saved);
                })
                .unwrap()
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let mut results = Arc::try_unwrap(results).unwrap().into_inner().unwrap();
    // 合进以前跑完的（同一个变体、种子、对，这次跑的为准）
    let earlier = merged(
        &std::env::var("PEERDESK_MOBILE_MERGE").unwrap_or_default(),
        max_bps,
    );
    for r in earlier {
        if !results
            .iter()
            .any(|x| (&x.variant, x.seed, x.pair) == (&r.variant, r.seed, r.pair))
        {
            results.push(r);
        }
    }
    results.sort_by_key(|a| (a.variant.clone(), a.seed, a.pair));
    println!(
        "# 手机走中继（码率上限 {} kbps，这次跑了 {:.0} 分钟）",
        max_bps / 1000,
        started.elapsed().as_secs_f64() / 60.0
    );
    let mut names: Vec<String> = variants.clone();
    for r in &results {
        if !names.contains(&r.variant) {
            names.push(r.variant.clone());
        }
    }
    for v in &names {
        let rs: Vec<Saved> = results
            .iter()
            .filter(|r| &r.variant == v)
            .cloned()
            .collect();
        summary(v, &rs);
    }
}
