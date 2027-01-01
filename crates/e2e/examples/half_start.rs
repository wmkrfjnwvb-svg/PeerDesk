//! 起步方式对比：同一批世界，只换起步方式（半分辨率、原尺寸、清晰起步），真实 H.264，逐场一行 CSV。
//!
//! 用法：`cargo run --release -p peerdesk-e2e --example half_start -- [线程数] [why|half|native|sharp|ladder|both|native-sharp [场景]] > half-start.csv`
//! 加 `why` 参数改跑拆因对照：种子 1、单程 90 ms、20 Mbps，逐项去掉起步码率、编码耗时、链路时延和半分辨率。
//! `one 场景 kbps 单程毫秒 种子 起步方式`：只跑一场，打印事件和逐帧表。
//! `world 世界文件 种子 起步方式`：跑一个现成的世界，只换起步方式，打印同样的内容。
//! `export 源目录 新目录 起步方式`：把一批世界改成这种起步另存，给 `batch` 跑（例如 144 场微软轨迹）。
//! 世界取自 `bench/user-startup-2026-12-10`，改链路速率、单程时延和种子；其余输入不动。
//! 局限：编码耗时模型不看分辨率，真机上半分辨率首帧编得更快，这里没算进去。

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use peerdesk_e2e::decode_time::DecodeTime;
use peerdesk_e2e::{
    world::{self, World},
    Action, NetworkPlan, Outcome, Scenario, SHARP_DB,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const WORLDS: [(&str, &str); 7] = [
    ("static", "570d3221b31545d8"),
    ("static-slow-encode", "cc66a4eff8ad467f"),
    ("switch", "cd192d2ff9fc7564"),
    ("switch-zero-encode", "cd192d2ff9fc7564"),
    ("switch-early", "cd192d2ff9fc7564"),
    ("switch-early-zero-encode", "cd192d2ff9fc7564"),
    ("switch-early-input", "cd192d2ff9fc7564"),
];
const RATES_KBPS: [u64; 8] = [300, 700, 1_000, 1_400, 2_000, 5_000, 20_000, 100_000];
const DELAYS_MS: [u64; 2] = [15, 90];
const SEEDS: u64 = 6;

/// 起步方式：今天的半分辨率、原尺寸（码率预算内）、清晰起步。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Half,
    Native,
    Sharp,
    /// 半分辨率起步，补清晰一步到位。
    Ladder,
    /// 清晰起步加补清晰一步到位。
    Both,
    /// 原尺寸起步（显卡采集的真机）加清晰起步。
    NativeSharp,
}

impl Start {
    const ALL: [Self; 6] = [
        Self::Half,
        Self::Native,
        Self::Sharp,
        Self::Ladder,
        Self::Both,
        Self::NativeSharp,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Half => "half",
            Self::Native => "native",
            Self::Sharp => "sharp",
            Self::Ladder => "ladder",
            Self::Both => "both",
            Self::NativeSharp => "native-sharp",
        }
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    fn native(self) -> bool {
        matches!(self, Self::Native | Self::NativeSharp)
    }

    fn apply(self, s: &mut Scenario) {
        s.native_start = self.native();
        s.sharp_start = matches!(self, Self::Sharp | Self::Both | Self::NativeSharp);
        s.direct_refine = matches!(self, Self::Ladder | Self::Both);
    }
}

#[derive(Clone, Copy)]
struct Case {
    workload: &'static str,
    file: &'static str,
    kbps: u64,
    delay_ms: u64,
    seed: u64,
    arm: Start,
    start_kbps: u64,
}

/// 拆因：只看两个没过门槛的静止世界。
fn why() -> Vec<Case> {
    let mut all = Vec::new();
    for (workload, file) in WORLDS.into_iter().take(2) {
        for (kbps, delay_ms) in [(20_000, 90), (20_000, 0), (1_000_000, 90)] {
            for start_kbps in [1_000, 4_000, 20_000, 30_000] {
                for arm in [Start::Half, Start::Native] {
                    all.push(Case {
                        workload,
                        file,
                        kbps,
                        delay_ms,
                        seed: 1,
                        arm,
                        start_kbps,
                    });
                }
            }
        }
    }
    all
}

fn cases(arms: &[Start], only: Option<&str>) -> Vec<Case> {
    let mut all = Vec::new();
    for (workload, file) in WORLDS
        .into_iter()
        .filter(|w| only.is_none_or(|name| name == w.0))
    {
        for kbps in RATES_KBPS {
            for delay_ms in DELAYS_MS {
                for seed in 1..=SEEDS {
                    for &arm in arms {
                        all.push(Case {
                            workload,
                            file,
                            kbps,
                            delay_ms,
                            seed,
                            arm,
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
    case.arm.apply(s);
    s.start_bps = case.start_kbps * 1000;
    s.trace = true;
    // 换窗世界的两个变体：编码不花时间；首帧还在路上时（约 0.3 秒）就换窗
    if case.workload.ends_with("zero-encode") {
        s.encode_time = peerdesk_e2e::encode_time::EncodeTime::default();
    }
    // `input` 结尾的把换窗当成用户点击，两端按操作处理
    s.switch_input = case.workload.ends_with("input");
    if case.workload.starts_with("switch-early") {
        s.phases.first_mut().ok_or("世界没有阶段")?.frames = 10;
    }
    // `fixed` 按本机墙钟取大，机器忙时同一个种子几次跑出来不一样，三种起步没法比
    if let DecodeTime::Fixed { floor_us } = s.decode_time {
        s.decode_time = DecodeTime::Exact { us: floor_us };
    }
    let NetworkPlan::Layout1(links) = &mut s.network else {
        return Err("要布局 1 的世界".into());
    };
    // 接收端按批交付的链路（Wi-Fi 聚合），看首帧包串量得准不准
    let batch_us = std::env::var("HALF_START_BATCH_US").map_or(Ok(0), |v| v.parse())?;
    for (_, link) in links.iter_mut() {
        link.rate_bps = Some(case.kbps * 1000);
        link.delay_us = case.delay_ms * 1000;
        link.batch_us = batch_us;
    }
    let o = world.run().map_err(|e| e.to_string())?;
    Ok((world.scenario, o))
}

/// 清晰起步走过的结论和时刻，例如 `确认@219>完成@311`。
fn states(trace: &[String]) -> String {
    let mut path = Vec::new();
    for line in trace {
        let Some((head, text)) = line.split_once("] 清晰起步") else {
            continue;
        };
        let at = head.trim_start_matches('[').trim_end_matches("ms").trim();
        let name = text
            .strip_prefix("结论 ")
            .and_then(|t| t.split('：').next())
            .or_else(|| text.starts_with("完成").then_some("完成"))
            .or_else(|| text.starts_with("结束").then_some("结束"));
        if let Some(name) = name {
            path.push(format!("{name}@{at}"));
        }
    }
    if path.is_empty() {
        "-".to_owned()
    } else {
        path.join(">")
    }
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
    // 换窗到第一幅换窗后画面显示出来（不管清不清晰）
    let mut answer = None;
    let mut final_db = f64::NAN;
    let mut keys = 0u32;
    for line in lines {
        let f: Vec<&str> = line.split(',').collect();
        let get = |i: usize| f.get(i).copied().ok_or("逐帧表缺列");
        keys += u32::from(get(key)? == "true");
        // 编码耗时为 0 的世界同步编码，逐帧表没有尺寸：半分辨率起步的第二个关键帧就是换尺寸那一帧
        let native = match get(scale)? {
            "1000" => true,
            "NA" => case.arm.native() || keys >= 2,
            _ => false,
        };
        let Ok(at_us) = get(shown)?.parse::<u64>() else {
            continue;
        };
        let psnr: f64 = get(db)?.parse()?;
        first.get_or_insert((at_us, psnr));
        let after = get(captured)?.parse::<u64>()? >= changed;
        if after {
            answer.get_or_insert(at_us - changed);
        }
        if psnr >= SHARP_DB {
            sharp.get_or_insert(at_us);
            if after {
                settled.get_or_insert(at_us - changed);
            }
        }
        if native {
            full.get_or_insert(at_us);
        }
        final_db = psnr;
    }
    Ok(format!(
        "{},{},{},{},{},{},{},{:.2},{},{},{},{:.2},{},{:.1},{},{},{},{},{},{}",
        case.workload,
        case.kbps,
        case.delay_ms,
        case.seed,
        case.start_kbps,
        case.arm.name(),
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
        o.retransmitted,
        states(&o.trace),
        ms(answer),
    ))
}

/// 目录里的每个世界换成 `arm` 起步，另存到新目录（文件名是新内容的哈希）。
fn export(from: &Path, to: &Path, arm: Start) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == world::EXTENSION) {
            let mut world = World::load(&path).map_err(|e| e.to_string())?;
            arm.apply(&mut world.scenario);
            world::export(to, &world.scenario).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some([_, from, to, arm]) = args
        .get(1..)
        .filter(|a| a.first().is_some_and(|m| m == "export"))
    {
        let arm = Start::named(arm)
            .ok_or("起步方式是 half、native、sharp、ladder、both、native-sharp")?;
        return export(Path::new(from), Path::new(to), arm);
    }
    if let [_, mode, path, seed, arm] = args.as_slice() {
        if mode != "world" {
            return Err("用法见文件开头".into());
        }
        let arm = Start::named(arm)
            .ok_or("起步方式是 half、native、sharp、ladder、both、native-sharp")?;
        let mut world = World::load(Path::new(path)).map_err(|e| e.to_string())?;
        world.scenario.seed = seed.parse()?;
        world.scenario.trace = true;
        arm.apply(&mut world.scenario);
        let outcome = world.run().map_err(|e| e.to_string())?;
        for line in &outcome.trace {
            writeln!(io::stdout(), "{line}")?;
        }
        if let Some(path) = &outcome.frame_path {
            path.write(&mut io::stdout())?;
        }
        let case = Case {
            workload: "world",
            file: "",
            kbps: 0,
            delay_ms: 0,
            seed: world.scenario.seed,
            arm,
            start_kbps: world.scenario.start_bps / 1000,
        };
        writeln!(io::stdout(), "{}", row(&case, &world.scenario, &outcome)?)?;
        return Ok(());
    }
    if let [_, mode, workload, kbps, delay, seed, arm] = args.as_slice() {
        if mode != "one" {
            return Err("用法见文件开头".into());
        }
        let &(workload, file) = WORLDS
            .iter()
            .find(|w| w.0 == workload)
            .ok_or("没有这个场景")?;
        let case = Case {
            workload,
            file,
            kbps: kbps.parse()?,
            delay_ms: delay.parse()?,
            seed: seed.parse()?,
            arm: Start::named(arm)
                .ok_or("起步方式是 half、native、sharp、ladder、both、native-sharp")?,
            start_kbps: 1_000,
        };
        let (scenario, outcome) = run(&case)?;
        for line in &outcome.trace {
            writeln!(io::stdout(), "{line}")?;
        }
        if let Some(path) = &outcome.frame_path {
            path.write(&mut io::stdout())?;
        }
        writeln!(io::stdout(), "{}", row(&case, &scenario, &outcome)?)?;
        return Ok(());
    }
    let jobs = std::env::args().nth(1).map_or(Ok(4), |v| v.parse())?;
    let only = std::env::args().nth(3);
    let only = only.as_deref();
    let all = match std::env::args().nth(2).as_deref() {
        Some("why") => why(),
        Some(name) => cases(
            &[Start::named(name)
                .ok_or("起步方式是 half、native、sharp、ladder、both、native-sharp")?],
            only,
        ),
        None => cases(&Start::ALL, only),
    };
    let next = AtomicUsize::new(0);
    let out = Mutex::new(io::stdout());
    let say = |line: &str| -> io::Result<()> {
        let mut out = out.lock().map_err(|_| io::Error::other("输出锁坏了"))?;
        writeln!(out, "{line}")?;
        out.flush()
    };
    say("workload,kbps,delay_ms,seed,start_kbps,start,first_ms,first_db,sharp_ms,last_change_to_sharp_ms,native_shown_ms,final_db,freezes,max_wait_ms,sent_bytes,queue_dropped,keyframes,retransmitted,states,change_to_first_ms")?;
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
