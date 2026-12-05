//! 测量用（Windows，不进默认测试）：控制端 Windows 解码（`MfDecoder`）的**解码延迟**——交进去的一帧多久拿到画面，
//! 其中读回（取画面、Lock2D、拷进内存）占多少。
//!
//! 为什么（2026-12-05）：产品负责人要评估把 Chrome 的 D3D11 硬件解码（`D3D11VideoDecoder`）移植进来，避免用户走软解
//! “速度慢”。移植之前先量清楚现在的 Windows 解码：走的是显卡 DXVA 还是 CPU，一帧要多久，慢在解码还是读回。
//! 见 `docs/research/P-win-d3d11-decoder.md`。只量不判（没有门槛）。
//!
//! 码流：真实感桌面（`RealisticDesktop`），产品的 `MfEncoder`（硬件优先，没有硬件编码器时改用系统软件 MFT，表头写明）
//! 编出来，编码在测量之前做完，不计入解码时间。解码走产品路径 `MfDecoder::open()` + `decode_nv12`；
//! 对照是同一个解码器不交 D3D 管理器、强制 CPU 解（`MfDecoder::open_cpu_only`，只给测试用，产品默认行为不变）。
//!
//! 读回方式（2026-12-05 实机：`Lock2D` 读回占 90% 以上，见 `d3d_readback.rs`）对比四行：显卡 DXVA 加 `Lock2D`（旧路径）、
//! 加暂存纹理（`CopySubresourceRegion` 进 `D3D11_USAGE_STAGING` 再 `Map`，现在的默认）、经中间默认纹理再进暂存纹理、
//! 强制 CPU 解，再加一行我们自己的 D3D11 解码器（`d3d11dec.rs`，步骤 3）。另有 `readback_paths_give_identical_nv12`：同一段码流走各条读回路径和我们自己的 D3D11 解码器，逐帧逐字节比较，有差别就打印帧号和第一个不同的坐标。
//!
//! 两种节奏（每种用一个新开的解码器）：
//! - **每拍都交**（60 Hz，滚动画面 120 帧）：像产品一样只在交帧时取，看当次调用交出画面的比例；交完再问一次、排空，
//!   看后面还攒着几帧。
//! - **隔 500 ms 交一帧**（打字，10 帧）：当次没交出来就每 1 ms 问一次（最多 300 ms），再不出就排空，
//!   看这一帧是当次交出、问到、排空才出来，还是不出。
//!
//! 每帧记：交进去到拿到画面的毫秒数，其中读回单独计时（`MfDecoder::take_read_time`），解码本身 = 总时间 - 读回。
//! 第 0 帧（含解码器和显卡会话的启动）单列，不进分位数。尺寸 2240×1400 和 1920×1080，`PEERDESK_HWQ_SIZE=宽x高` 只量一个。
//! 输出里只有解码器名称、尺寸和耗时，不打印机器名、地址、用户名。
//!
//! 运行：`cargo test --release -p peerdesk-e2e --test hw_quality decode_latency -- --ignored --nocapture`。

use std::time::{Duration, Instant};

use peerdesk_e2e::{Action, RealisticDesktop};
use peerdesk_media::dec_surface::ReadbackMode;
use peerdesk_media::{HardwareEncoder, MfDecodeProbe, ReadSplit};

use super::{quantile, size_from_env, FPS};

/// 每拍都交的帧数（2 秒）。
const TICK_FRAMES: usize = 120;
/// 滚动时轮着用的画面数（每帧都变）。
const RING: usize = 24;
/// 隔一阵交一帧时的帧数。
const SPARSE_FRAMES: usize = 10;
/// 隔多久交一帧。
const SPARSE_GAP: Duration = Duration::from_millis(500);
/// 当次没交出来时，不交帧、只问最多问多久（之后排空）。
const ASK_FOR: Duration = Duration::from_millis(300);
/// 编码码率（20 Mbps，和 `encode_latency` 一样）。
const BPS: u64 = 20_000_000;

/// 画面是怎么拿到的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// 交这一帧的那次 `decode_nv12` 当次就交出来了。
    SameCall,
    /// 不交帧、只问，问到的。
    Asked,
    /// 排空之后才出来。
    Drained,
    /// 都不出。
    Never,
}

/// 一帧的结果。
struct Row {
    how: How,
    /// 交进去到拿到画面（或放弃）的毫秒数。
    total_ms: f64,
    /// 其中读回的毫秒数。
    read_ms: f64,
    /// 读回里等显卡拷完（`Map` 返回前）的毫秒数（`Lock2D` 路径不分，是 0）。
    wait_ms: f64,
    /// 读回里 CPU 从映射内存拷出的毫秒数（同上）。
    copy_ms: f64,
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// p50 / p95 / 最大。
fn spread(v: &[f64]) -> String {
    if v.is_empty() {
        return "—".to_owned();
    }
    let max = v.iter().copied().fold(0.0, f64::max);
    format!(
        "{:.2} / {:.2} / {:.2}",
        quantile(v.to_vec(), 50),
        quantile(v.to_vec(), 95),
        max
    )
}

/// 编码（不计时）：每帧交给编码器，取回编好的帧，最后排空。返回按顺序的码流和实际用的编码器名称。
fn encode_stream(frames: &[Vec<u8>], size: (u32, u32), pace: bool) -> (Vec<Vec<u8>>, String) {
    encode_stream_with_keys(frames, size, pace, &[0])
}

/// 同 [`encode_stream`]，`keys` 里的帧号强制出关键帧（注入测试要中途的 IDR）。
pub(super) fn encode_stream_with_keys(
    frames: &[Vec<u8>],
    size: (u32, u32),
    pace: bool,
    keys: &[usize],
) -> (Vec<Vec<u8>>, String) {
    let (mut enc, how): (Box<dyn HardwareEncoder>, &str) =
        match peerdesk_media::open_system_hardware(size.0, size.1, FPS, BPS) {
            Ok(e) => (e, "硬件"),
            Err(why) => {
                println!("  （没有硬件编码器：{why}；改用系统软件 H.264 MFT 出码流）");
                (
                    peerdesk_media::open_software_mft(size.0, size.1, FPS, BPS).unwrap(),
                    "软件 MFT",
                )
            }
        };
    let name = format!("{how}：{}", enc.name());
    let mut out = Vec::new();
    let started = Instant::now();
    for (i, nv12) in frames.iter().enumerate() {
        if pace {
            let due = Duration::from_micros(i as u64 * 1_000_000 / u64::from(FPS));
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                std::thread::sleep(wait);
            }
        }
        if let Some((data, _)) = enc.encode(nv12, BPS, keys.contains(&i)).unwrap() {
            if !data.is_empty() {
                out.push(data);
            }
        }
        while let Some((data, _)) = enc.poll().unwrap() {
            if !data.is_empty() {
                out.push(data);
            }
        }
    }
    enc.drain().unwrap();
    let wait_until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < wait_until {
        match enc.poll().unwrap() {
            Some((data, _)) if !data.is_empty() => out.push(data),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    (out, name)
}

/// 交一帧，记结果。`ask` 为真时当次没交出来就问、排空（隔一阵交一帧的节奏）。
fn feed(dec: &mut MfDecodeProbe, data: &[u8], ask: bool) -> Row {
    let at = Instant::now();
    let (got, mut read) = dec.decode(data).unwrap();
    let row = |how: How, read: ReadSplit| Row {
        how,
        total_ms: ms(at.elapsed()),
        read_ms: ms(read.total),
        wait_ms: ms(read.map_wait),
        copy_ms: ms(read.cpu_copy),
    };
    if got.is_some() {
        return row(How::SameCall, read);
    }
    if !ask {
        return row(How::Never, read);
    }
    while at.elapsed() < ASK_FOR {
        let (got, r) = dec.poll().unwrap();
        read.add(r);
        if got.is_some() {
            return row(How::Asked, read);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    dec.drain().unwrap();
    let (got, r) = dec.poll().unwrap();
    read.add(r);
    row(
        if got.is_some() {
            How::Drained
        } else {
            How::Never
        },
        read,
    )
}

/// 门槛的基线：系统解码器（Media Foundation）加暂存纹理读回、60 Hz 每拍都交、总时间 p50（毫秒），办公室 Intel Iris Xe，
/// 2026-12-05 运行 47531016122。我们自己的 D3D11 解码器必须不比它慢。**只升不降**：换了更快的实现就把这里调小，不许调大。
const BASELINE_P50_MS: [((u16, u16), f64); 2] = [((2240, 1400), 8.86), ((1920, 1080), 5.76)];
/// 做门槛的行（`openers` 里的名称）和节奏。
const GATE_BASE: &str = "DXVA + 暂存纹理（默认）";
const GATE_OURS: &str = "D3D11 解码器（自己的）";
const GATE_CADENCE: &str = "60 Hz 每拍都交";

/// 门槛的一行：一种解码器在 60 Hz 节奏下，第 1 帧起交出画面的各帧总时间，和当次交出的帧数。
struct GateRow<'a> {
    size: (u16, u16),
    label: &'a str,
    totals: Vec<f64>,
    same: usize,
    frames: usize,
}

fn gate_row<'a>(size: (u16, u16), label: &'a str, rows: &[Row]) -> GateRow<'a> {
    let rest = rows.get(1..).unwrap_or(&[]);
    GateRow {
        size,
        label,
        totals: rest
            .iter()
            .filter(|r| r.how != How::Never)
            .map(|r| r.total_ms)
            .collect(),
        same: rest.iter().filter(|r| r.how == How::SameCall).count(),
        frames: rest.len(),
    }
}

/// 成对测量的结果：（尺寸，我们每帧的总时间，系统解码器每帧的总时间）。
type PairRow = ((u16, u16), Vec<f64>, Vec<f64>);

/// 成对测量的节拍（30 Hz）：两个解码器各解一遍要 2 × 一帧的时间，60 Hz 的 16.7 ms 放不下 2240×1400 的两遍。
const PAIR_TICK: Duration = Duration::from_micros(33_333);

/// 成对测量：同一次运行里，同一帧交替让两个解码器各解一遍（偶数帧系统解码器先，奇数帧我们先，抵消先后顺序和显卡时钟的影响），
/// 返回第 1 帧起每帧的（我们的总时间，系统解码器的总时间）。
fn paired_run(stream: &[Vec<u8>]) -> Result<(Vec<f64>, Vec<f64>), String> {
    let mut ours = MfDecodeProbe::d3d11()?;
    let mut base = MfDecodeProbe::with_readback(ReadbackMode::Staging)?;
    let (mut o, mut b) = (Vec::new(), Vec::new());
    let started = Instant::now();
    for (i, data) in stream.iter().enumerate() {
        if let Some(wait) =
            (PAIR_TICK * u32::try_from(i).unwrap_or(0)).checked_sub(started.elapsed())
        {
            std::thread::sleep(wait);
        }
        let time = |dec: &mut MfDecodeProbe| {
            let at = Instant::now();
            let got = dec.decode(data).unwrap().0;
            (ms(at.elapsed()), got.is_some())
        };
        let ((to, so), (tb, sb)) = if i % 2 == 0 {
            let tb = time(&mut base);
            (time(&mut ours), tb)
        } else {
            let to = time(&mut ours);
            (to, time(&mut base))
        };
        // 第 0 帧含启动，不进统计；没出画面的帧两边都不算（成对）
        if i > 0 && so && sb {
            o.push(to);
            b.push(tb);
        }
    }
    Ok((o, b))
}

/// 一个节奏下的汇总（第 0 帧单列）。
fn summarize(label: &str, rows: &[Row], tail: usize) -> String {
    let first = rows.first();
    let rest = rows.get(1..).unwrap_or(&[]);
    let total: Vec<f64> = rest
        .iter()
        .filter(|r| r.how != How::Never)
        .map(|r| r.total_ms)
        .collect();
    let read: Vec<f64> = rest
        .iter()
        .filter(|r| r.how != How::Never)
        .map(|r| r.read_ms)
        .collect();
    let wait: Vec<f64> = rest
        .iter()
        .filter(|r| r.how != How::Never)
        .map(|r| r.wait_ms)
        .collect();
    let copy: Vec<f64> = rest
        .iter()
        .filter(|r| r.how != How::Never)
        .map(|r| r.copy_ms)
        .collect();
    let decode_only: Vec<f64> = rest
        .iter()
        .filter(|r| r.how != How::Never)
        .map(|r| (r.total_ms - r.read_ms).max(0.0))
        .collect();
    let count = |how: How| rest.iter().filter(|r| r.how == how).count();
    format!(
        "| {label} | {} | {} | {} | {} | {} | {}/{}/{}/{} | {tail} | {} |",
        spread(&total),
        spread(&decode_only),
        spread(&read),
        spread(&wait),
        spread(&copy),
        count(How::SameCall),
        count(How::Asked),
        count(How::Drained),
        count(How::Never),
        first.map_or_else(
            || "—".to_owned(),
            |r| format!("{:.1}（读回 {:.1}）", r.total_ms, r.read_ms)
        ),
    )
}

/// 每拍都交（60 Hz）：像产品一样只在交帧时取；交完后再问、排空，看还攒着几帧。返回（各帧结果，交完后才出来的帧数）。
fn every_tick(dec: &mut MfDecodeProbe, stream: &[Vec<u8>]) -> (Vec<Row>, usize) {
    let mut rows = Vec::new();
    let started = Instant::now();
    for (i, data) in stream.iter().enumerate() {
        let due = Duration::from_micros(i as u64 * 1_000_000 / u64::from(FPS));
        if let Some(wait) = due.checked_sub(started.elapsed()) {
            std::thread::sleep(wait);
        }
        rows.push(feed(dec, data, false));
    }
    let mut tail = 0;
    let asked_until = Instant::now() + ASK_FOR;
    while Instant::now() < asked_until {
        if dec.poll().unwrap().0.is_some() {
            tail += 1;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    dec.drain().unwrap();
    while dec.poll().unwrap().0.is_some() {
        tail += 1;
    }
    (rows, tail)
}

/// 隔一阵交一帧：当次没交出来就问、排空。
fn sparse(dec: &mut MfDecodeProbe, stream: &[Vec<u8>]) -> (Vec<Row>, usize) {
    let mut rows = Vec::new();
    for data in stream {
        let at = Instant::now();
        rows.push(feed(dec, data, true));
        if let Some(rest) = (at + SPARSE_GAP).checked_duration_since(Instant::now()) {
            std::thread::sleep(rest);
        }
    }
    (rows, 0)
}

#[test]
#[ignore = "测量用，要 Windows，按真实时间跑约 1 分钟：cargo test --release -p peerdesk-e2e --test hw_quality decode_latency -- --ignored --nocapture"]
fn decode_latency_of_media_foundation_decoder() {
    let sizes: Vec<(u16, u16)> = if std::env::var_os("PEERDESK_HWQ_SIZE").is_some() {
        vec![size_from_env()]
    } else {
        vec![(2240, 1400), (1920, 1080)]
    };
    // 门槛用：60 Hz 节奏下各解码器各帧的总时间；成对测量的结果
    let mut gate: Vec<GateRow> = Vec::new();
    let mut pairs: Vec<PairRow> = Vec::new();
    for size in sizes.iter().copied() {
        // 事先转好 NV12：滚动 RING 张轮着用，打字每 6 步（两个字）一张
        let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
        let mut ring = Vec::new();
        let (mut w, mut h) = (0, 0);
        for _ in 0..RING {
            let _ = desk.step(Action::Scrolling).unwrap();
            let (fw, fh, nv12) = peerdesk_media::screen_to_nv12(desk.screen());
            (w, h) = (fw, fh);
            ring.push(nv12);
        }
        let scroll: Vec<Vec<u8>> = ring.iter().cycle().take(TICK_FRAMES).cloned().collect();
        let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
        let mut typed = Vec::new();
        for _ in 0..SPARSE_FRAMES {
            for _ in 0..6 {
                let _ = desk.step(Action::Typing).unwrap();
            }
            typed.push(peerdesk_media::screen_to_nv12(desk.screen()).2);
        }
        let (scroll_stream, enc_name) = encode_stream(&scroll, (w, h), true);
        let (typed_stream, _) = encode_stream(&typed, (w, h), false);
        let bytes = |s: &[Vec<u8>]| s.iter().map(Vec::len).sum::<usize>() / s.len().max(1);
        println!(
            "\n# Windows 解码延迟：{w}×{h}；码流由 {enc_name} 编出：滚动 {} 帧（平均 {} 字节/帧）、打字 {} 帧（平均 {} 字节/帧）",
            scroll_stream.len(),
            bytes(&scroll_stream),
            typed_stream.len(),
            bytes(&typed_stream),
        );
        println!(
            "\n单位 ms，“总时间 / 解码本身 / 读回 / 读回·Map 等显卡 / 读回·CPU 拷出”各列是 p50 / p95 / 最大（第 0 帧不计）；“当次/问到/排空/不出”是第 1 帧起各有几帧；\
             “交完后才出来”是交完最后一帧后问和排空又拿到几个画面。\n"
        );
        println!(
            "| 解码器 · 节奏 | 总时间 | 解码本身 | 读回 | 读回·Map 等显卡 | 读回·CPU 拷出 | 当次/问到/排空/不出 | 交完后才出来 | 第 0 帧 |\n|---|---|---|---|---|---|---|---|---|"
        );
        type Open = fn() -> Result<MfDecodeProbe, String>;
        type Run = fn(&mut MfDecodeProbe, &[Vec<u8>]) -> (Vec<Row>, usize);
        let openers: [(&str, Open); 5] = [
            ("DXVA + Lock2D（旧）", || {
                MfDecodeProbe::with_readback(ReadbackMode::Lock2d)
            }),
            ("DXVA + 暂存纹理（默认）", || {
                MfDecodeProbe::with_readback(ReadbackMode::Staging)
            }),
            ("DXVA + 中间纹理 + 暂存", || {
                MfDecodeProbe::with_readback(ReadbackMode::ViaDefault)
            }),
            ("强制 CPU", MfDecodeProbe::cpu_only),
            // 我们自己的状态机加 D3D11 后端（步骤 3，PEERDESK_D3D11_DECODE=1 才进产品）
            ("D3D11 解码器（自己的）", MfDecodeProbe::d3d11),
        ];
        let cadences: [(&str, Run, &[Vec<u8>]); 2] = [
            ("60 Hz 每拍都交", every_tick, &scroll_stream),
            ("隔 500 ms 一帧", sparse, &typed_stream),
        ];
        for (label, open) in openers {
            for (cadence, run, stream) in cadences {
                match open() {
                    Ok(mut dec) => {
                        let name = dec.name().to_owned();
                        let (rows, tail) = run(&mut dec, stream);
                        if cadence == GATE_CADENCE && (label == GATE_BASE || label == GATE_OURS) {
                            gate.push(gate_row(size, label, &rows));
                        }
                        println!(
                            "{}",
                            summarize(&format!("{label}：{name} · {cadence}"), &rows, tail)
                        );
                    }
                    Err(why) => {
                        println!("| {label} · {cadence} | 打不开：{why} | | | | | | | |");
                        if label == GATE_OURS {
                            // 打不开不能算“没有数据所以过了”
                            panic!("{size:?}：D3D11 解码器打不开，门槛没法判：{why}");
                        }
                    }
                }
            }
        }
        // 成对测量（门槛用）：同一次运行里交替让两个解码器各解一遍
        match paired_run(&scroll_stream) {
            Ok((o, b)) => pairs.push((size, o, b)),
            Err(why) => panic!("{size:?}：成对测量打不开解码器，门槛没法判：{why}"),
        }
    }
    check_gate(&sizes, &gate, &pairs);
}

/// 门槛（办公室的 hw_quality 跑，CI 跑不了真实的 D3D11 路径）。量尺的道理见 `peerdesk_e2e::gate_stats`：
/// 1. **成对**：同一次运行里每帧交替让两个解码器各解一遍，每帧的差（我们 - 系统解码器）显著大于 0 才失败
///    （平均差减两倍标准误差仍大于 0）；
/// 2. **对记录的基线**（[`BASELINE_P50_MS`]）：60 Hz 下总时间 p50 超过基线加两倍标准误差才失败（标准误差取自本次运行的帧间波动）；
/// 3. **每帧当次交出**（不攒帧）：硬性，一帧都不许差。
fn check_gate(sizes: &[(u16, u16)], gate: &[GateRow], pairs: &[PairRow]) {
    use peerdesk_e2e::gate_stats::{
        above_baseline, median_se, paired, percentile, significantly_slower, summarize,
    };
    let mut failures = Vec::new();
    for size in sizes {
        if !gate.iter().any(|g| g.size == *size && g.label == GATE_OURS) {
            failures.push(format!("{size:?}：没有 D3D11 解码器的数据"));
        }
        if !pairs.iter().any(|p| p.0 == *size) {
            failures.push(format!("{size:?}：没有成对测量的数据"));
        }
    }
    for g in gate.iter().filter(|g| g.label == GATE_OURS) {
        let (w, h) = g.size;
        let p50 = percentile(&g.totals, 50);
        let se = median_se(&g.totals);
        let recorded = BASELINE_P50_MS.iter().find(|b| b.0 == g.size).map(|b| b.1);
        println!(
            "门槛 {w}×{h}：D3D11 解码器 60 Hz p50 {p50:.2} ms（p50 的标准误差 {se:.2}）；记录的基线 {}；当次交出 {}/{}",
            recorded.map_or("—".to_owned(), |b| format!("{b:.2} ms")),
            g.same,
            g.frames
        );
        if let Some(b) = recorded.filter(|b| above_baseline(p50, *b, se)) {
            failures.push(format!(
                "{w}×{h}：p50 {p50:.2} ms 超过记录的基线 {b:.2} ms 加两倍标准误差（{:.2}）",
                2.0 * se
            ));
        }
        if g.same != g.frames {
            failures.push(format!(
                "{w}×{h}：只有 {}/{} 帧当次交出，解码器在攒帧",
                g.same, g.frames
            ));
        }
    }
    for (size, ours, base) in pairs {
        let (w, h) = size;
        let diff = paired(ours, base);
        let (o, b) = (summarize(ours), summarize(base));
        println!(
            "成对 {w}×{h}：{} 帧；D3D11 解码器 {:.2} ms，系统解码器 {:.2} ms；每帧差（我们 - 系统）平均 {:+.2} ms，标准误差 {:.2}，下界 {:+.2} ms",
            diff.n,
            o.mean,
            b.mean,
            diff.mean,
            diff.se,
            diff.mean - 2.0 * diff.se
        );
        if diff.n < 30 {
            failures.push(format!("{w}×{h}：成对的帧只有 {} 个，判不了", diff.n));
        } else if significantly_slower(&diff) {
            failures.push(format!(
                "{w}×{h}：D3D11 解码器比系统解码器显著地慢：每帧平均慢 {:.2} ms（标准误差 {:.2}）",
                diff.mean, diff.se
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "解码延迟门槛没过：\n{}",
        failures.join("\n")
    );
}

/// 一路读回方式把整段码流解出来的所有画面（按输出顺序）：每次交帧取当次的，最后问一遍、排空再取完。
pub(super) fn collect(
    open: impl FnOnce() -> Result<MfDecodeProbe, String>,
    stream: &[Vec<u8>],
) -> Result<(String, Vec<peerdesk_core::frame::Nv12>), String> {
    let mut dec = open()?;
    let name = dec.name().to_owned();
    let mut out = Vec::new();
    for data in stream {
        if let (Some(f), _) = dec.decode(data)? {
            out.push(f);
        }
    }
    dec.drain()?;
    while let (Some(f), _) = dec.poll()? {
        out.push(f);
    }
    Ok((name, out))
}

/// 两帧第一个不同字节的说明（帧内坐标）；完全相同时 `None`。
pub(super) fn first_difference(
    a: &peerdesk_core::frame::Nv12,
    b: &peerdesk_core::frame::Nv12,
) -> Option<String> {
    if (a.width(), a.height()) != (b.width(), b.height()) {
        return Some(format!(
            "尺寸不同：{}×{} 对 {}×{}",
            a.width(),
            a.height(),
            b.width(),
            b.height()
        ));
    }
    let w = usize::from(a.width());
    let luma = w * usize::from(a.height());
    let at = a.data().iter().zip(b.data()).position(|(x, y)| x != y)?;
    let (x, y) = (a.data().get(at)?, b.data().get(at)?);
    Some(if at < luma {
        format!("亮度 x={} y={}（{x} 对 {y}）", at % w, at / w)
    } else {
        let j = at - luma;
        format!(
            "色度 x={} y={} 分量 {}（{x} 对 {y}）",
            j % w / 2,
            j / w,
            if j % 2 == 0 { "U" } else { "V" }
        )
    })
}

#[test]
#[ignore = "测量用，要 Windows：cargo test --release -p peerdesk-e2e --test hw_quality readback_paths_give_identical_nv12 -- --ignored --nocapture"]
fn readback_paths_give_identical_nv12() {
    let size = if std::env::var_os("PEERDESK_HWQ_SIZE").is_some() {
        size_from_env()
    } else {
        (2240, 1400)
    };
    let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let mut frames = Vec::new();
    let (mut w, mut h) = (0, 0);
    for i in 0..60 {
        let _ = desk
            .step(if i % 3 == 0 {
                Action::Typing
            } else {
                Action::Scrolling
            })
            .unwrap();
        let (fw, fh, nv12) = peerdesk_media::screen_to_nv12(desk.screen());
        (w, h) = (fw, fh);
        frames.push(nv12);
    }
    let (stream, enc_name) = encode_stream(&frames, (w, h), false);
    println!(
        "\n# 读回路径逐字节比较：{w}×{h}，{} 帧，码流由 {enc_name} 编出",
        stream.len()
    );
    let (ref_name, reference) = collect(
        || MfDecodeProbe::with_readback(ReadbackMode::Lock2d),
        &stream,
    )
    .unwrap();
    println!("基准：{ref_name}，{} 个画面", reference.len());
    let mut bad = 0;
    type Open = fn() -> Result<MfDecodeProbe, String>;
    let paths: [Open; 3] = [
        || MfDecodeProbe::with_readback(ReadbackMode::Staging),
        || MfDecodeProbe::with_readback(ReadbackMode::ViaDefault),
        // 我们自己的 D3D11 解码器（和系统解码器解同一段码流，H.264 解码是规范确定的，应当逐字节相同）
        MfDecodeProbe::d3d11,
    ];
    for open in paths {
        let (name, got) = collect(open, &stream).unwrap();
        let mut differing = 0;
        if got.len() != reference.len() {
            println!(
                "  {name}：画面个数 {} 对基准 {}",
                got.len(),
                reference.len()
            );
            differing += 1;
        }
        for (i, (a, b)) in reference.iter().zip(&got).enumerate() {
            if let Some(why) = first_difference(a, b) {
                println!("  {name}：第 {i} 帧不同，第一个不同的位置：{why}");
                differing += 1;
            }
        }
        println!(
            "{name}：{} 帧比较，{differing} 处不同",
            got.len().min(reference.len())
        );
        bad += differing;
    }
    assert_eq!(
        bad, 0,
        "读回路径或 D3D11 解码器的 NV12 和系统解码器（Lock2D）不一致，是 bug，先查原因"
    );
}
