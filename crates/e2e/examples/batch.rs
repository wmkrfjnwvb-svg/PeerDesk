//! 批量运行器（只在本地跑，不进 CI、不进安装包）：输入一批世界文件（[`peerdesk_e2e::world`]），并行跑，
//! 每个会话输出一行 CSV。
//!
//! 用法：`batch [--archive 新目录] [--temporal] [--office30] [--virtual-decode] [--jobs N] [--out 文件.csv] [--codec 名字] [--byte-model 名字] [--byte-noise 名字] [--layout 2|2-loss-first] <世界文件或目录>...`
//! - `--codec`、`--byte-model`、`--byte-noise`：把读进来的每个世界换一档再跑（世界文件本身不改）。三档对账时用同一批
//!   L1 的世界文件跑出 L0.5、L0 的各种配置；`session` 列是不随这三样变的会话身份，汇总脚本（`scripts/a1-reconcile.py`）靠它对上。
//! - `--layout`：把布局 1 的世界按 `NetworkPlan::to_layout2` 换成布局 2 再跑（A2-3 的对照）；`2-loss-first` 把丢包放回瓶颈之前。
//!   换了档的世界哈希会变，`source_hash` 列是读进来的文件的哈希，布局 1 和布局 2 的两份 CSV 按它配对。
//! - 目录：取其中所有 `*.world`（不递归），按文件名排序；参数里的顺序保留。
//! - 输出按输入顺序，不按完成顺序（同一批输入每次输出的行顺序相同）。默认写标准输出，`--out` 写文件。
//! - `--archive`：真实 H.264 每个世界保存单场网络追踪及同次指标，按世界哈希建目录，不覆盖旧结果。
//! - `--jobs`：并行的线程数，默认是机器的核数。
//! - 某个世界出错（读不出来、哈希对不上、仿真失败）：那一行的 `error` 列写原因，其余列空，最后退出码非 0。
//!
//! 为什么用线程而不是多进程：`run()` 没有可变的全局状态（静态变量只有三处：RS 纠错的查表，进程内只初始化一次；
//! 节奏器倍数的环境变量，只读；操作时间线的缓存，有锁，只影响速度、不影响结果），而且 `cargo test` 本来就在一个进程里
//! 并行跑着几十个会话，指纹和单个跑的一致；线程省掉进程启动和结果回传。
//!
//! 墙上耗时（`wall_ms`）是这个会话在它那条线程上用掉的时间；并行时核被别的会话抢占，会偏大。量速度用 `--jobs 1`。
//!
//! 列：见 [`HEADER`]。`stalls` 是“卡顿”（画面变化到显示的等待减去 `base_one_way_ms` 超过 200 ms 的次数），
//! `picture_latency_*` 是等待本身的分位（“画面延迟”）；`freezes` 照旧是绝对的等待超过 200 ms（门槛用它）。`fingerprint` 和 `PEERDESK_E2E_FINGERPRINTS` 里每行最后那个数相同（那个文件还会记场景的身份）。
//! `rate_p50_kbps`、`rate_p5_kbps` 按反馈的条数算（偏向有动静的时段，留着和以前的数对照）；
//! `rate_time_p50_kbps`、`rate_time_p5_kbps` 按时间加权。`window_bytes` 是每两秒窗口发出的字节，分号隔开。

#[path = "trace/record.rs"]
mod record;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use peerdesk_core::estimator::{ProbeVerdict, RateState};
use peerdesk_e2e::world::{World, EXTENSION};
use peerdesk_e2e::{fingerprint, Action, ByteModelKind, ByteNoise, CodecKind, Outcome};

fn header() -> String {
    let mut cols: Vec<String> = [
        "world_hash",
        "session",
        "name",
        "codec",
        "byte_model",
        "sim_s",
        "wall_ms",
        "frames",
        "keyframes",
        "freezes",
        "max_wait_ms",
        "first_picture_ms",
        "skipped",
        "bad",
        "recoveries",
        "retransmitted",
        "sent_bytes",
        "net_lost",
        "net_queue_dropped",
        "rate_p50_kbps",
        "rate_p5_kbps",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    cols.extend(
        RateState::ALL
            .iter()
            .map(|s| format!("state_{}_permille", s.name())),
    );
    cols.extend(
        [
            "probe_run_sent",
            "probe_verify_rounds",
            "probe_periodic_rounds",
        ]
        .map(str::to_owned),
    );
    cols.extend(
        ProbeVerdict::ALL
            .iter()
            .map(|v| format!("probe_run_{}", v.name())),
    );
    cols.extend(
        [
            "probe_idle_sent",
            "probe_bytes",
            "sharp_ms",
            // 对账用（A1 第五步加的）：场景的身份三样、Outcome::tally 的六样
            "seed",
            "estimator",
            "byte_noise",
            "rate_time_p50_kbps",
            "rate_time_p5_kbps",
            "rate_cuts",
            "rate_deep_cuts",
            "fps_changes",
            "window_bytes",
            "fingerprint",
            // A2-3 加的：随机数布局，读进来的文件的哈希（换档之前）
            "rng_layout",
            "source_hash",
            // 分段路径每段正向排队（毫秒，A → B 五段，分号隔开；不是分段路径为 -）
            "seg_mean_queue_ms",
            "seg_max_queue_ms",
            "base_one_way_ms",
            "picture_latency_p50_ms",
            "picture_latency_p95_ms",
            "stalls",
            // 清晰度（内容在变时显示出来的画面）：各阶段逐帧 PSNR 的 10% 分位取最差的、取平均（dB），发糊时间合计（毫秒）
            "shown_psnr_p10_min",
            "shown_psnr_p10_mean",
            "blurry_ms",
            "error",
        ]
        .map(str::to_owned),
    );
    cols.join(",")
}

/// CSV 字段：含逗号、引号、换行时加引号。
fn field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

/// 仿真的总时长（微秒）：每个阶段每帧 `1_000_000 / fps`，和 `run()` 里的步长一样。
fn sim_us(world: &World) -> u64 {
    let frames: u64 = world
        .scenario
        .phases
        .iter()
        .map(|p| u64::from(p.frames))
        .sum();
    frames.saturating_mul(1_000_000 / u64::from(world.scenario.fps.max(1)))
}

fn rate_percentiles(o: &Outcome) -> (u64, u64) {
    let mut rates: Vec<u64> = o.features.iter().map(|f| f.rate_bps / 1000).collect();
    rates.sort_unstable();
    let at = |permille: usize| {
        rates
            .get(rates.len().saturating_mul(permille) / 1000)
            .copied()
            .unwrap_or(0)
    };
    (at(500), at(50))
}

/// 每段一个数，分号隔开；没有分段时为 `-`。
fn segment_column(o: &Outcome, f: impl Fn(&peerdesk_e2e::SegmentTruth) -> f64) -> String {
    if o.segments.is_empty() {
        return "-".to_owned();
    }
    o.segments
        .iter()
        .map(|s| format!("{:.1}", f(s)))
        .collect::<Vec<_>>()
        .join(";")
}

fn row(world: &World, o: &Outcome, wall_ms: f64, source: &str) -> String {
    let (p50, p5) = rate_percentiles(o);
    // A3 的“卡顿”和“画面延迟”（a3-plan 第 15 节）：画面变化到显示的等待减去这条路的基础单程超过 200 ms 算一次卡顿；
    // 画面延迟是等待本身的分位。不进指纹，门槛照旧用 `freezes`（绝对的等待）
    let base = world.scenario.network.base_one_way_us();
    let stalls = o
        .waits_us
        .iter()
        .filter(|w| w.saturating_sub(base) > peerdesk_e2e::FREEZE_US)
        .count();
    let mut sorted = o.waits_us.clone();
    sorted.sort_unstable();
    let latency = |p: usize| {
        let i = (sorted.len().saturating_sub(1) * p).div_ceil(100);
        sorted
            .get(i)
            .map_or("-".to_owned(), |w| format!("{:.1}", *w as f64 / 1000.0))
    };
    let p10: Vec<f64> = o
        .phases
        .iter()
        .map(|p| p.shown_psnr_p10)
        .filter(|v| v.is_finite())
        .collect();
    let clarity = if p10.is_empty() {
        ("-".to_owned(), "-".to_owned(), "-".to_owned())
    } else {
        (
            format!("{:.2}", p10.iter().copied().fold(f64::INFINITY, f64::min)),
            format!("{:.2}", p10.iter().sum::<f64>() / p10.len() as f64),
            format!(
                "{:.0}",
                o.phases
                    .iter()
                    .map(|p| p.blurry_ms)
                    .filter(|v| v.is_finite())
                    .sum::<f64>()
            ),
        )
    };
    let sharp: Vec<String> = o
        .phases
        .iter()
        .filter(|p| p.action == Action::Idle)
        // 每个停下阶段一项，没变清晰的写 `-`：两份 CSV 才能按阶段对齐（汇总脚本求和时本来就跳过 `-`）
        .map(|p| p.sharp_ms.map_or("-".to_owned(), |ms| format!("{ms:.0}")))
        .collect();
    let mut cols = vec![
        world.hash.clone(),
        peerdesk_e2e::world::session_key(&world.scenario).unwrap_or_default(),
        field(&world.scenario.name),
        o.codec.name().to_owned(),
        world.scenario.byte_model.name().to_owned(),
        format!("{:.3}", sim_us(world) as f64 / 1e6),
        format!("{wall_ms:.1}"),
        o.frames.to_string(),
        o.keyframes.to_string(),
        o.freezes.to_string(),
        format!("{:.1}", o.max_wait_ms),
        o.first_picture_ms
            .map_or("-".to_owned(), |v| format!("{v:.1}")),
        o.skipped.to_string(),
        o.bad.to_string(),
        o.recoveries.to_string(),
        o.retransmitted.to_string(),
        o.sent_bytes.to_string(),
        o.net.lost.to_string(),
        o.net.queue_dropped.to_string(),
        p50.to_string(),
        p5.to_string(),
    ];
    cols.extend(
        RateState::ALL
            .iter()
            .map(|s| o.states.share_permille(*s).to_string()),
    );
    cols.extend([
        o.probes.run_sent.to_string(),
        o.probes.verify_rounds.to_string(),
        o.probes.periodic_rounds.to_string(),
    ]);
    cols.extend(ProbeVerdict::ALL.iter().map(|v| {
        o.probes
            .run_verdicts
            .get(v.index())
            .copied()
            .unwrap_or(0)
            .to_string()
    }));
    cols.extend([
        o.probes.idle_sent.to_string(),
        o.probes.bytes().to_string(),
        if sharp.is_empty() {
            "-".to_owned()
        } else {
            sharp.join(";")
        },
        world.scenario.seed.to_string(),
        o.estimator.to_owned(),
        world.scenario.byte_noise.name().to_owned(),
        (o.tally.rate_time_p50_bps / 1000).to_string(),
        (o.tally.rate_time_p5_bps / 1000).to_string(),
        o.tally.rate_cuts.to_string(),
        o.tally.rate_deep_cuts.to_string(),
        o.tally.fps_changes.to_string(),
        // 每个两秒窗口发出的字节，分号隔开
        o.tally
            .window_bytes
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(";"),
        format!("{:016x}", fingerprint(o)),
        world.scenario.network.layout().to_string(),
        source.to_owned(),
        segment_column(o, |s| s.mean_queue_ms),
        segment_column(o, |s| s.max_queue_ms),
        format!("{:.1}", base as f64 / 1000.0),
        latency(50),
        latency(95),
        stalls.to_string(),
        clarity.0,
        clarity.1,
        clarity.2,
        String::new(),
    ]);
    cols.join(",")
}

/// 出错的一行：哈希（读得出来的话）、名字（文件名）、错误，其余列空。
fn error_row(label: &str, why: &str) -> String {
    let blanks = header().matches(',').count().saturating_sub(1);
    format!(
        "{},{}{}",
        field(label),
        ",".repeat(blanks),
        field(&why.replace('\n', " "))
    )
}

fn run_one(path: &Path, tier: &Tier, archive: Option<&Path>) -> Result<String, String> {
    let world = World::load(path).map_err(|e| e.to_string())?;
    let source = world.hash.clone();
    let world = if tier.is_set() {
        world
            .retiered(tier.codec, tier.byte_model, tier.byte_noise)
            .map_err(|e| format!("{}：换档失败：{e}", world.hash))?
    } else {
        world
    };
    // PEERDESK_ESTIMATOR 设了就整批换估计器（以后有第二个估计器时做 A/B）。现在只认 frame、frame-v1；
    // 已经删掉的旧名字（v1、gcc、legacy）明确报错，不悄悄当成 frame-v1 跑
    let mut world = world;
    if let Ok(name) = std::env::var("PEERDESK_ESTIMATOR") {
        world.scenario.estimator = peerdesk_core::estimator::EstimatorKind::parse(&name)
            .map_err(|e| format!("PEERDESK_ESTIMATOR：{e}"))?;
    }
    let world = match tier.layout2 {
        Some(loss_first) => world
            .with_layout2(loss_first)
            .map_err(|e| format!("{}：换布局失败：{e}", world.hash))?,
        None => world,
    };
    let mut world = world;
    world.scenario.temporal = tier.temporal;
    world.scenario.office30 = tier.office30;
    world.scenario.virtual_decode = tier.virtual_decode;
    let started = Instant::now();
    let folder = archive.map(|root| root.join(&world.hash));
    let outcome = if let Some(dir) = &folder {
        if world.scenario.codec != CodecKind::H264 {
            return Err("--archive 仅适用于真实软件 H.264 世界".to_owned());
        }
        std::fs::create_dir(dir).map_err(|e| format!("{}：{e}", dir.display()))?;
        std::fs::write(
            dir.join("temporal.txt"),
            if tier.temporal {
                "temporal=1\n"
            } else {
                "temporal=0\n"
            },
        )
        .map_err(|e| e.to_string())?;
        if tier.virtual_decode {
            std::fs::write(dir.join("virtual-decode.txt"), "virtual-decode=1\n")
                .map_err(|e| e.to_string())?;
        }
        if tier.office30 {
            std::fs::write(dir.join("office30.txt"), "office30=1\n").map_err(|e| e.to_string())?;
        }
        world.scenario.trace = true;
        world.scenario.trace_departures = true;
        record::capture(&world, dir, Some("network.csv.gz"), true, false)?
    } else {
        world.run().map_err(|e| format!("{}：{e}", world.hash))?
    };
    let line = row(
        &world,
        &outcome,
        started.elapsed().as_secs_f64() * 1000.0,
        &source,
    );
    if let Some(dir) = folder {
        let tmp = dir.join("result.tmp");
        std::fs::write(&tmp, format!("{}\n{line}\n", header()))
            .and_then(|()| std::fs::rename(tmp, dir.join("result.csv")))
            .map_err(|e| format!("{}：{e}", dir.display()))?;
    }
    Ok(line)
}

fn collect(args: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for arg in args {
        if arg.is_dir() {
            let mut inside: Vec<PathBuf> = std::fs::read_dir(arg)
                .map_err(|e| format!("读目录 {} 失败：{e}", arg.display()))?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
                .collect();
            inside.sort();
            files.extend(inside);
        } else {
            files.push(arg.clone());
        }
    }
    Ok(files)
}

/// 把读进来的每个世界换一档再跑（对账用）：给了哪一样就换哪一样。
#[derive(Clone, Copy, Default)]
struct Tier {
    temporal: bool,
    office30: bool,
    virtual_decode: bool,
    codec: Option<CodecKind>,
    byte_model: Option<ByteModelKind>,
    byte_noise: Option<ByteNoise>,
    /// 换成布局 2：`Some(丢包在瓶颈之前)`。
    layout2: Option<bool>,
}

impl Tier {
    const fn is_set(&self) -> bool {
        self.codec.is_some() || self.byte_model.is_some() || self.byte_noise.is_some()
    }
}

struct Options {
    jobs: usize,
    archive: Option<PathBuf>,
    out: Option<PathBuf>,
    inputs: Vec<PathBuf>,
    tier: Tier,
}

fn parse_args() -> Result<Options, String> {
    let mut jobs = std::thread::available_parallelism().map_or(1, usize::from);
    let (mut out, mut inputs) = (None, Vec::new());
    let mut archive = None;
    let mut tier = Tier::default();
    let named = |what: &str, v: Option<String>| v.ok_or(format!("{what} 后面要跟名字"));
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--archive" if archive.is_none() => {
                let dir = args
                    .next()
                    .filter(|s| !s.starts_with("--") && !s.is_empty())
                    .ok_or("--archive 后面要跟新目录名")?;
                archive = Some(PathBuf::from(dir));
            }
            "--temporal" => tier.temporal = true,
            "--office30" => tier.office30 = true,
            "--virtual-decode" => tier.virtual_decode = true,
            "--jobs" => {
                let v = args.next().ok_or("--jobs 后面要跟线程数")?;
                jobs = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or(format!("--jobs {v:?} 不对，应当是正整数"))?;
            }
            "--out" => out = Some(PathBuf::from(args.next().ok_or("--out 后面要跟文件名")?)),
            "--codec" => {
                let v = named("--codec", args.next())?;
                tier.codec = Some(peerdesk_e2e::world::codec_named(&v).ok_or(format!(
                    "--codec {v:?} 不认识（tile、h264、h264-l05、h264-l0）"
                ))?);
            }
            "--byte-model" => {
                let v = named("--byte-model", args.next())?;
                tier.byte_model = Some(
                    ByteModelKind::ALL
                        .iter()
                        .find(|(n, _)| *n == v)
                        .map(|(_, m)| *m)
                        .ok_or(format!("--byte-model {v:?} 不认识"))?,
                );
            }
            "--byte-noise" => {
                let v = named("--byte-noise", args.next())?;
                tier.byte_noise = Some(
                    ByteNoise::ALL
                        .iter()
                        .find(|(n, _)| *n == v)
                        .map(|(_, m)| *m)
                        .ok_or(format!("--byte-noise {v:?} 不认识（default、within、off）"))?,
                );
            }
            "--layout" => {
                let v = named("--layout", args.next())?;
                tier.layout2 = Some(match v.as_str() {
                    "2" => false,
                    "2-loss-first" => true,
                    _ => return Err(format!("--layout {v:?} 不认识（2、2-loss-first）")),
                });
            }
            "--help" | "-h" => return Err(String::new()),
            flag if flag.starts_with("--") => return Err(format!("不认识的参数 {flag}")),
            path => inputs.push(PathBuf::from(path)),
        }
    }
    if inputs.is_empty() {
        return Err("没有给世界文件或目录".to_owned());
    }
    Ok(Options {
        jobs,
        archive,
        out,
        inputs,
        tier,
    })
}

/// 按输入顺序往外写：第 i 个会话的结果先放进格子，从头起连续到齐的行写出去。
struct Ordered {
    slots: Vec<Option<String>>,
    printed: usize,
    sink: Box<dyn Write + Send>,
}

impl Ordered {
    fn put(&mut self, i: usize, line: String) {
        if let Some(slot) = self.slots.get_mut(i) {
            *slot = Some(line);
        }
        while let Some(Some(line)) = self.slots.get(self.printed) {
            let _ = writeln!(self.sink, "{line}");
            self.printed += 1;
        }
    }
}

fn main() -> ExitCode {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(why) => {
            if !why.is_empty() {
                let _ = writeln!(std::io::stderr(), "{why}");
            }
            let _ = writeln!(
                std::io::stderr(),
                "用法：batch [--archive 新目录] [--temporal] [--office30] [--virtual-decode] [--jobs N] [--out 文件.csv] [--codec 名字] [--byte-model 名字] [--byte-noise 名字] [--layout 2|2-loss-first] <世界文件或目录>...\n\
                 后四个参数把读进来的每个世界换一档再跑（对账用），世界文件本身不改"
            );
            return ExitCode::from(2);
        }
    };
    let files = match collect(&opts.inputs) {
        Ok(f) => f,
        Err(why) => {
            let _ = writeln!(std::io::stderr(), "{why}");
            return ExitCode::FAILURE;
        }
    };
    let archive = opts.archive.as_deref();
    if let Some(dir) = archive {
        if let Err(e) = std::fs::create_dir(dir) {
            let _ = writeln!(std::io::stderr(), "无法新建归档目录 {}：{e}", dir.display());
            return ExitCode::FAILURE;
        }
    }
    let mut sink: Box<dyn Write + Send> = match &opts.out {
        Some(p) => match std::fs::File::create(p) {
            Ok(f) => Box::new(std::io::BufWriter::new(f)),
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "建文件 {} 失败：{e}", p.display());
                return ExitCode::FAILURE;
            }
        },
        None => Box::new(std::io::stdout()),
    };
    let _ = writeln!(sink, "{}", header());

    // 结果按输入顺序输出：完成的先放着，前面的都到齐了再往外写
    let next = AtomicUsize::new(0);
    let ordered = Mutex::new(Ordered {
        slots: vec![None; files.len()],
        printed: 0,
        sink,
    });
    let failed = AtomicUsize::new(0);
    let tier = opts.tier;
    let started = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..opts.jobs.min(files.len().max(1)) {
            let _ = scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(path) = files.get(i) else { break };
                let line = match run_one(path, &tier, archive) {
                    Ok(line) => line,
                    Err(why) => {
                        let _ = failed.fetch_add(1, Ordering::Relaxed);
                        error_row(&path.display().to_string(), &why)
                    }
                };
                ordered
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .put(i, line);
            });
        }
    });
    if let Ok(mut guard) = ordered.lock() {
        let _ = guard.sink.flush();
    }
    let failed = failed.load(Ordering::Relaxed);
    let _ = writeln!(
        std::io::stderr(),
        "{} 个世界，{} 个失败，{} 个线程，墙上 {:.1} 秒",
        files.len(),
        failed,
        opts.jobs,
        started.elapsed().as_secs_f64()
    );
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
