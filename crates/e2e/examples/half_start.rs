//! 半分辨率起步值不值：同一批世界，只换首帧尺寸（半分辨率起步，或原尺寸起步），真实 H.264，逐场一行 CSV。
//!
//! 用法：`cargo run --release -p peerdesk-e2e --example half_start -- [线程数] [why] > half-start.csv`
//! 加 `why` 参数改跑拆因对照：种子 1、单程 90 ms、20 Mbps，逐项去掉起步码率、编码耗时、链路时延和半分辨率。
//! `export 源目录 新目录`：把一批世界改成原尺寸起步另存，给 `batch` 跑（例如 144 场微软轨迹）。
//! 世界取自 `bench/user-startup-2026-12-10`，改链路速率、单程时延和种子；其余输入不动。
//! 局限：编码耗时模型不看分辨率，真机上半分辨率首帧编得更快，这里没算进去。

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use peerdesk_e2e::{
    world::{self, World},
    Action, NetworkPlan, Outcome, Scenario, SHARP_DB,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const WORLDS: [(&str, &str); 3] = [
    ("static", "570d3221b31545d8"),
    ("static-slow-encode", "cc66a4eff8ad467f"),
    ("switch", "cd192d2ff9fc7564"),
];
const RATES_KBPS: [u64; 8] = [300, 700, 1_000, 1_400, 2_000, 5_000, 20_000, 100_000];
const DELAYS_MS: [u64; 2] = [15, 90];
const SEEDS: u64 = 6;

#[derive(Clone, Copy)]
struct Case {
    workload: &'static str,
    file: &'static str,
    kbps: u64,
    delay_ms: u64,
    seed: u64,
    native: bool,
    start_kbps: u64,
}

/// 拆因：只看两个没过门槛的静止世界。
fn why() -> Vec<Case> {
    let mut all = Vec::new();
    for (workload, file) in WORLDS.into_iter().take(2) {
        for (kbps, delay_ms) in [(20_000, 90), (20_000, 0), (1_000_000, 90)] {
            for start_kbps in [1_000, 4_000, 20_000, 30_000] {
                for native in [false, true] {
                    all.push(Case {
                        workload,
                        file,
                        kbps,
                        delay_ms,
                        seed: 1,
                        native,
                        start_kbps,
                    });
                }
            }
        }
    }
    all
}

fn cases() -> Vec<Case> {
    let mut all = Vec::new();
    for (workload, file) in WORLDS {
        for kbps in RATES_KBPS {
            for delay_ms in DELAYS_MS {
                for seed in 1..=SEEDS {
                    for native in [false, true] {
                        all.push(Case {
                            workload,
                            file,
                            kbps,
                            delay_ms,
                            seed,
                            native,
                            start_kbps: 1_000,
                        });
                    }
                }
            }
        }
    }
    all
}

fn run(case: &Case) -> Result<(Scenario, Outcome)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/user-startup-2026-12-10/worlds")
        .join(format!("{}.world", case.file));
    let mut world = World::load(&path).map_err(|e| e.to_string())?;
    let s = &mut world.scenario;
    s.seed = case.seed;
    s.native_start = case.native;
    s.start_bps = case.start_kbps * 1000;
    s.trace = true;
    let NetworkPlan::Layout1(links) = &mut s.network else {
        return Err("要布局 1 的世界".into());
    };
    for (_, link) in links.iter_mut() {
        link.rate_bps = Some(case.kbps * 1000);
        link.delay_us = case.delay_ms * 1000;
    }
    let o = world.run().map_err(|e| e.to_string())?;
    Ok((world.scenario, o))
}

fn ms(us: Option<u64>) -> String {
    us.map_or("NA".to_owned(), |v| format!("{:.1}", v as f64 / 1000.0))
}

fn row(case: &Case, s: &Scenario, o: &Outcome) -> Result<String> {
    let path = o.frame_path.as_ref().ok_or("没有逐帧记录")?;
    let mut csv = Vec::new();
    path.write(&mut csv)?;
    let text = String::from_utf8(csv)?;
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().ok_or("逐帧表是空的")?.split(',').collect();
    let col = |name: &str| {
        head.iter()
            .position(|h| *h == name)
            .ok_or(format!("逐帧表没有 {name}"))
    };
    let (captured, key, scale) = (col("captured_us")?, col("key")?, col("scale_permille")?);
    let (shown, db) = (col("shown_us")?, col("luma_psnr_db")?);
    // 最后一次换窗的时刻；一直静止时是 0
    let step = 1_000_000 / u64::from(s.fps);
    let (mut at, mut changed) = (0, 0);
    for phase in &s.phases {
        if phase.action != Action::Idle {
            changed = at;
        }
        at += u64::from(phase.frames) * step;
    }
    let (mut first, mut sharp, mut full, mut settled) = (None, None, None, None);
    let mut final_db = f64::NAN;
    let mut keys = 0u32;
    for line in lines {
        let f: Vec<&str> = line.split(',').collect();
        let get = |i: usize| f.get(i).copied().ok_or("逐帧表缺列");
        keys += u32::from(get(key)? == "true");
        // 编码耗时为 0 的世界同步编码，逐帧表没有尺寸：半分辨率起步的第二个关键帧就是换尺寸那一帧
        let native = match get(scale)? {
            "1000" => true,
            "NA" => case.native || keys >= 2,
            _ => false,
        };
        let Ok(at_us) = get(shown)?.parse::<u64>() else {
            continue;
        };
        let psnr: f64 = get(db)?.parse()?;
        first.get_or_insert((at_us, psnr));
        if psnr >= SHARP_DB {
            sharp.get_or_insert(at_us);
            if get(captured)?.parse::<u64>()? >= changed {
                settled.get_or_insert(at_us - changed);
            }
        }
        if native {
            full.get_or_insert(at_us);
        }
        final_db = psnr;
    }
    Ok(format!(
        "{},{},{},{},{},{},{},{:.2},{},{},{},{:.2},{},{:.1},{},{},{}",
        case.workload,
        case.kbps,
        case.delay_ms,
        case.seed,
        case.start_kbps,
        if case.native { "native" } else { "half" },
        ms(first.map(|f| f.0)),
        first.map_or(f64::NAN, |f| f.1),
        ms(sharp),
        ms(settled),
        ms(full),
        final_db,
        o.freezes,
        o.max_wait_ms,
        o.sent_bytes,
        o.net.queue_dropped,
        o.keyframes,
    ))
}

/// 目录里的每个世界改成原尺寸起步，另存到新目录（文件名是新内容的哈希）。
fn export(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == world::EXTENSION) {
            let mut world = World::load(&path).map_err(|e| e.to_string())?;
            world.scenario.native_start = true;
            world::export(to, &world.scenario).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let [_, mode, from, to] = args.as_slice() {
        if mode != "export" {
            return Err("用法见文件开头".into());
        }
        return export(Path::new(from), Path::new(to));
    }
    let jobs = std::env::args().nth(1).map_or(Ok(4), |v| v.parse())?;
    let all = if std::env::args().nth(2).as_deref() == Some("why") {
        why()
    } else {
        cases()
    };
    let next = AtomicUsize::new(0);
    let out = Mutex::new(io::stdout());
    let say = |line: &str| -> io::Result<()> {
        let mut out = out.lock().map_err(|_| io::Error::other("输出锁坏了"))?;
        writeln!(out, "{line}")?;
        out.flush()
    };
    say("workload,kbps,delay_ms,seed,start_kbps,start,first_ms,first_db,sharp_ms,last_change_to_sharp_ms,native_shown_ms,final_db,freezes,max_wait_ms,sent_bytes,queue_dropped,keyframes")?;
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs)
            .map(|_| {
                scope.spawn(|| -> Result<()> {
                    while let Some(case) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let (scenario, outcome) = run(case)?;
                        say(&row(case, &scenario, &outcome)?)?;
                    }
                    Ok(())
                })
            })
            .collect();
        for w in workers {
            w.join().map_err(|_| "线程崩溃")??;
        }
        Ok(())
    })
}
