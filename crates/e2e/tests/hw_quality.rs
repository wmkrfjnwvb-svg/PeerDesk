//! 测量用（不进默认测试）：**真的编码器**在三种场景下的逐帧字节数、片 QP 和画质，见 `docs/research/H-hw-encoder-quality.md`。
//!
//! 为什么要它：端到端仿真只走软件编码（openh264，按 QP 补清晰直到收敛），硬件编码器的码控在编码器里面，
//! 仿真看不到。2026-11-29 用户实测（Windows Quick Sync）画面停下后一直糊，仿真里完全正常。
//!
//! 量的是产品的 `H264Encoder`（补清晰的逻辑在它里面），后端换成本机真的编码器：
//! - 本机的硬件编码器（Windows 的 Media Foundation 硬件 MFT、macOS 的 VideoToolbox、Linux 的 VA-API）；
//! - Windows 上另加系统自带的软件 H.264 MFT（CI 的机器没有显卡时，用它量同一套 `ICodecAPI`；它的码控不是 Quick Sync 的）；
//! - OpenH264（对照：补清晰能收敛的样子）。
//!
//! 画面是端到端测试用的仿真桌面（窗口、文字、视频区域），默认 2240×1400、60 帧（用户那台机器的尺寸）。按真实时间节拍交帧
//! （硬件编码器的码控和攒帧都跟真实时间有关）。场景：
//! - A 会话开头：第一帧按 1 Mbps 的预算，0.3 秒后预算升到 7.4 Mbps，画面一直不动（用户日志里的情况）；
//! - B 打字 2 秒、切一次窗口，然后停下：停下后 0.5、1、2、3 秒的画质；
//! - C 连续滚动：7.4 Mbps 和 20 Mbps 两档预算下，实际字节数占预算的多少。
//!
//! 每帧记：字节数、预算、片 QP（从码流里读，见 `peerdesk_media::slice_qp`）、填充数据的字节数；编完之后离线解码，
//! 算“控制端这一刻看到的画面”和“被控端这一刻的画面”之间的亮度 PSNR：整幅的，和只算边缘像素的（文字就是边缘，糊了先坏在这里）。
//! 异步的硬件编码器出帧晚一帧，画面在变的时候会吃一点亏；画面停下之后的数字不受影响。
//!
//! Windows 上还有两个测量：采集交来的显卡画面在显卡上拷给编码器、和读回内存再交，两条路的耗时和画质（`hw_quality/texture.rs`）；
//! Media Foundation 编码器交进去的一帧多久、晚几帧才交出来（`hw_quality/latency.rs`，上面“晚一帧”的说法要靠它量实）。
//!
//! 运行：`cargo test --release -p peerdesk-e2e --test hw_quality -- --ignored --nocapture`。
//! `PEERDESK_HWQ_SIZE=1280x720` 换尺寸；`PEERDESK_HWQ_CSV=目录` 另写逐帧表。
#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use peerdesk_core::policy::ContentPolicy;
use peerdesk_core::screen::Screen;
use peerdesk_core::video::{EncodeTiming, FrameHeader, VideoDecoder, VideoEncoder};
use peerdesk_e2e::{Action, RealisticDesktop};
use peerdesk_media::slice_qp::SliceQp;
use peerdesk_media::{H264Decoder, H264Encoder, HardwareEncoder, HardwareOpener};

const FPS: u32 = 60;
/// 每帧预算（字节）：码率 / 8 / 帧率。
const fn budget(bps: usize) -> usize {
    bps / 8 / FPS as usize
}
const START: usize = budget(1_000_000);
const MID: usize = budget(7_400_000);
const HIGH: usize = budget(20_000_000);

fn software_only(_: u32, _: u32, _: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Err("测量：只用软件编码".to_owned())
}

/// 时间线上的一段：做什么、多少拍、每帧预算。
#[derive(Clone, Copy)]
struct Step {
    action: Action,
    ticks: u32,
    budget: usize,
}

/// 编出来的一帧。
struct Out {
    tick: u32,
    payload: Vec<u8>,
    key: bool,
    changed: bool,
    budget: usize,
    qp: Option<u8>,
    filler: usize,
    /// 离线解码之后填：整幅 PSNR、边缘 PSNR。
    psnr: (f64, f64),
    /// `encode` 返回这个输出时的诊断快照；异步硬件输出未必对应当前输入帧。
    timing: EncodeTiming,
    /// 完整 `VideoEncoder::encode` 调用耗时，仅对返回 `Some(frame)` 的调用记录。
    call_wall_us: u64,
}

#[derive(Clone, Copy)]
struct TimingSample {
    timing: EncodeTiming,
    call_wall_us: u64,
}

impl Out {
    const fn timing_sample(&self) -> TimingSample {
        TimingSample {
            timing: self.timing,
            call_wall_us: self.call_wall_us,
        }
    }
}

fn collect_timing(
    label: &str,
    outs: &[Out],
    first: &mut Vec<(String, TimingSample)>,
    rest: &mut Vec<TimingSample>,
) {
    if let Some((startup, remaining)) = outs.split_first() {
        first.push((label.to_owned(), startup.timing_sample()));
        rest.extend(remaining.iter().map(Out::timing_sample));
    }
}

/// 按真实时间节拍把时间线交给编码器。返回编出的帧和实际用的后端名字。
fn run(open: HardwareOpener, size: (u16, u16), steps: &[Step]) -> (Vec<Out>, String) {
    let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let mut enc = H264Encoder::with_max_bps(FPS, ContentPolicy::OFFICE.max_bps)
        .with_hardware(open)
        .with_policy(&ContentPolicy::OFFICE);
    let mut parser = SliceQp::new();
    let mut outs = Vec::new();
    let started = Instant::now();
    let (mut tick, mut id) = (0u32, 0u32);
    for step in steps {
        for _ in 0..step.ticks {
            // 第一拍是会话的第一帧：画面“变了”
            let changed = desk.step(step.action).unwrap() || tick == 0;
            let call_started = Instant::now();
            let result = enc.encode(id + 1, desk.screen(), changed, step.budget);
            let call_wall_us =
                u64::try_from(call_started.elapsed().as_micros()).unwrap_or(u64::MAX);
            if let Some(frame) = result.unwrap() {
                id += 1;
                let timing = enc.timing();
                let (_, data) = FrameHeader::parse(&frame.payload).unwrap();
                let read = parser.frame(data);
                outs.push(Out {
                    tick,
                    key: frame.key,
                    changed,
                    budget: step.budget,
                    qp: read.qp,
                    filler: read.filler_bytes,
                    payload: frame.payload,
                    psnr: (0.0, 0.0),
                    timing,
                    call_wall_us,
                });
            }
            tick += 1;
            let due = Duration::from_micros(u64::from(tick) * 1_000_000 / u64::from(FPS));
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                std::thread::sleep(wait);
            }
        }
    }
    (outs, enc.backend_name())
}

fn luma(screen: &Screen) -> Vec<f32> {
    screen
        .pixels()
        .iter()
        .map(|p| {
            0.299 * ((p >> 16) & 0xff) as f32
                + 0.587 * ((p >> 8) & 0xff) as f32
                + 0.114 * (p & 0xff) as f32
        })
        .collect()
}

/// 源画面的亮度和边缘像素（左右、上下相邻像素的亮度差之和超过 64：文字笔画、窗口边框）。
struct Source {
    luma: Vec<f32>,
    edge: Vec<bool>,
}

impl Source {
    fn of(screen: &Screen) -> Self {
        let (w, h) = (usize::from(screen.width()), usize::from(screen.height()));
        let luma = luma(screen);
        let mut edge = vec![false; luma.len()];
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let i = y * w + x;
                let grad = (luma[i + 1] - luma[i - 1]).abs() + (luma[i + w] - luma[i - w]).abs();
                edge[i] = grad > 64.0;
            }
        }
        Self { luma, edge }
    }

    /// （整幅 PSNR，边缘 PSNR）。
    fn psnr(&self, shown: &Screen) -> (f64, f64) {
        let shown = luma(shown);
        let (mut all, mut edges, mut n) = (0f64, 0f64, 0u32);
        for ((a, b), edge) in self.luma.iter().zip(&shown).zip(&self.edge) {
            let d = f64::from(a - b).powi(2);
            all += d;
            if *edge {
                edges += d;
                n += 1;
            }
        }
        let db = |sum: f64, count: f64| 10.0 * (255.0f64 * 255.0 / (sum / count).max(1e-3)).log10();
        (
            db(all, self.luma.len() as f64),
            db(edges, f64::from(n.max(1))),
        )
    }
}

/// 离线重放：同一条时间线再走一遍（仿真桌面是确定的），逐帧解码，算每一帧和每个采样时刻的画质。
/// 返回各采样拍上的（整幅，边缘）PSNR。
fn replay(size: (u16, u16), steps: &[Step], outs: &mut [Out], marks: &[u32]) -> Vec<(f64, f64)> {
    let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let mut dec = H264Decoder::new().unwrap();
    let mut source = Source::of(desk.screen());
    let mut shown: Option<Screen> = None;
    let mut at_marks = Vec::new();
    let (mut tick, mut next) = (0u32, 0usize);
    for step in steps {
        for _ in 0..step.ticks {
            if desk.step(step.action).unwrap() {
                source = Source::of(desk.screen());
            }
            while next < outs.len() && outs[next].tick == tick {
                let (header, data) = FrameHeader::parse(&outs[next].payload).unwrap();
                if let Some(picture) = dec.decode(&header, data).unwrap() {
                    shown = Some(picture.clone());
                }
                if let Some(s) = &shown {
                    outs[next].psnr = source.psnr(s);
                }
                next += 1;
            }
            if marks.contains(&tick) {
                at_marks.push(shown.as_ref().map_or((0.0, 0.0), |s| source.psnr(s)));
            }
            tick += 1;
        }
    }
    at_marks
}

fn quantile(mut v: Vec<f64>, p: usize) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v[p * (v.len() - 1) / 100]
}

fn p50_p95(samples: &[TimingSample], value: impl Fn(&TimingSample) -> u64) -> (f64, f64) {
    let values: Vec<f64> = samples.iter().map(|sample| value(sample) as f64).collect();
    (quantile(values.clone(), 50), quantile(values, 95))
}

fn timing_summary(first: &[(String, TimingSample)], rest: &[TimingSample]) -> String {
    let mut text = String::from(
        "\n计时（μs）：仅统计返回 Some(frame) 的 encode 调用；setup 与纯 codec-only 时间不可从 EncodeTiming 单独取得。\n",
    );
    for (label, sample) in first {
        let mode = if sample.timing.hardware {
            "hardware (hardware=true)"
        } else {
            "software (hardware=false)"
        };
        let _ = writeln!(
            text,
            "  首个输出 {label} [{mode}, {}]：setup=不可测，scale_us={}，convert_us={}，wait_us={}（已包含于 convert_us），encode_us={}（按 EncodeTiming 字段，不等同纯 codec-only），call_wall_us={}",
            sample.timing.input.describe(),
            sample.timing.scale_us,
            sample.timing.convert_us,
            sample.timing.wait_us,
            sample.timing.encode_us,
            sample.call_wall_us,
        );
    }
    for hardware in [false, true] {
        let samples: Vec<_> = rest
            .iter()
            .copied()
            .filter(|sample| sample.timing.hardware == hardware)
            .collect();
        if samples.is_empty() {
            continue;
        }
        let mode = if hardware {
            "hardware (hardware=true)"
        } else {
            "software (hardware=false)"
        };
        let input = samples[0].timing.input.describe();
        let (scale_50, scale_95) = p50_p95(&samples, |s| s.timing.scale_us);
        let (convert_50, convert_95) = p50_p95(&samples, |s| s.timing.convert_us);
        let (encode_50, encode_95) = p50_p95(&samples, |s| s.timing.encode_us);
        let (wait_50, wait_95) = p50_p95(&samples, |s| s.timing.wait_us);
        let (wall_50, wall_95) = p50_p95(&samples, |s| s.call_wall_us);
        let _ = writeln!(
            text,
            "  其余实际输出 n={} [{mode}, {input}]：scale_us p50/p95={scale_50:.0}/{scale_95:.0}，convert_us={convert_50:.0}/{convert_95:.0}，encode_us 字段={encode_50:.0}/{encode_95:.0}，wait_us={wait_50:.0}/{wait_95:.0}，call_wall_us={wall_50:.0}/{wall_95:.0}",
            samples.len(),
        );
    }
    text.push_str(
        "  encode_us 是 EncodeTiming 原字段：软件 fresh prime 可能是后端 compute_us；硬件 RGB 路径可含 NV12 打包并与 convert_us 重叠。setup/pure codec-only 无独立字段。异步硬件样本对应返回输出的调用，不保证是产生该帧的输入调用；字段不相加。\n",
    );
    text
}

fn qp_text(qp: Option<u8>) -> String {
    qp.map_or_else(|| "?".to_owned(), |q| q.to_string())
}

/// 一段静止期（从 `from` 拍到 `to` 拍）里补清晰的帧：个数、总字节、最后一帧。
fn refine_line(outs: &[Out], from: u32, to: u32) -> String {
    let frames: Vec<&Out> = outs
        .iter()
        .filter(|o| o.tick > from && o.tick < to && !o.changed)
        .collect();
    let Some(last) = frames.last() else {
        return "补清晰 0 帧".to_owned();
    };
    let bytes: usize = frames.iter().map(|o| o.payload.len()).sum();
    let allowed: usize = frames.iter().map(|o| o.budget).sum();
    let filler: usize = frames.iter().map(|o| o.filler).sum();
    let sizes: Vec<String> = frames
        .iter()
        .take(16)
        .map(|o| format!("{}", o.payload.len()))
        .collect();
    let qps: Vec<String> = frames.iter().take(16).map(|o| qp_text(o.qp)).collect();
    format!(
        "补清晰 {} 帧共 {} KB（这些帧的预算合计 {} KB，其中填充数据 {} B），最后一帧在停下后 {:.2} 秒：{} B、QP {}、边缘 PSNR {:.1} dB\n    前 16 帧字节：{}\n    前 16 帧 QP：{}",
        frames.len(),
        bytes / 1000,
        allowed / 1000,
        filler,
        f64::from(last.tick - from) / f64::from(FPS),
        last.payload.len(),
        qp_text(last.qp),
        last.psnr.1,
        sizes.join(" "),
        qps.join(" "),
    )
}

fn marks_line(names: &[&str], values: &[(f64, f64)]) -> String {
    names
        .iter()
        .zip(values)
        .map(|(n, (all, edge))| format!("{n} {all:.1}/{edge:.1}"))
        .collect::<Vec<_>>()
        .join("，")
}

/// 一个后端跑完三个场景，返回报告和实际用的后端名字。
fn measure(
    open: HardwareOpener,
    size: (u16, u16),
    csv: Option<&std::path::Path>,
) -> (String, String) {
    let sec = |s: f64| (s * f64::from(FPS)) as u32;
    let mut text = String::new();
    let mut timing_first = Vec::new();
    let mut timing_rest = Vec::new();
    let mut table = String::from("scene,tick,key,changed,bytes,budget,qp,filler,psnr,psnr_edge\n");
    let mut dump = |scene: &str, outs: &[Out]| {
        for o in outs {
            let _ = writeln!(
                table,
                "{scene},{},{},{},{},{},{},{},{:.2},{:.2}",
                o.tick,
                u8::from(o.key),
                u8::from(o.changed),
                o.payload.len(),
                o.budget,
                qp_text(o.qp),
                o.filler,
                o.psnr.0,
                o.psnr.1
            );
        }
    };

    // A：会话开头，画面一直不动
    let steps = [
        Step {
            action: Action::Idle,
            ticks: sec(0.3),
            budget: START,
        },
        Step {
            action: Action::Idle,
            ticks: sec(3.0),
            budget: MID,
        },
    ];
    let marks = [0, sec(0.5), sec(1.0), sec(2.0), sec(3.0)];
    let (mut outs, name) = run(open, size, &steps);
    collect_timing("A 开头静止", &outs, &mut timing_first, &mut timing_rest);
    let at = replay(size, &steps, &mut outs, &marks);
    let first = &outs[0];
    let _ = writeln!(
        text,
        "A 开头静止（预算 {START} B/帧，0.3 秒后 {MID} B/帧）：首帧 {} B（预算的 {:.1} 倍）、QP {}\n    画质 整幅/边缘 PSNR dB：{}\n    {}",
        first.payload.len(),
        first.payload.len() as f64 / first.budget as f64,
        qp_text(first.qp),
        marks_line(&["首帧", "0.5 秒", "1 秒", "2 秒", "3 秒"], &at),
        refine_line(&outs, 0, sec(3.3)),
    );
    dump("A", &outs);

    // B：打字 2 秒，切一次窗口，然后停下
    let stop = sec(2.0) + 1;
    let steps = [
        Step {
            action: Action::Typing,
            ticks: sec(2.0),
            budget: MID,
        },
        Step {
            action: Action::Switching,
            ticks: 1,
            budget: MID,
        },
        Step {
            action: Action::Idle,
            ticks: sec(3.0),
            budget: MID,
        },
    ];
    let marks = [
        stop,
        stop + sec(0.5),
        stop + sec(1.0),
        stop + sec(2.0),
        stop + sec(3.0) - 1,
    ];
    let (mut outs, _) = run(open, size, &steps);
    collect_timing("B 打字后停下", &outs, &mut timing_first, &mut timing_rest);
    let at = replay(size, &steps, &mut outs, &marks);
    let typing: Vec<&Out> = outs
        .iter()
        .filter(|o| o.tick < sec(2.0) && o.changed && !o.key)
        .collect();
    let _ = writeln!(
        text,
        "B 打字 2 秒、切窗口、停下（预算 {MID} B/帧）：打字时 {} 帧，字节中位 {:.0}，QP 中位 {:.0}，边缘 PSNR 中位 {:.1} dB\n    停下后画质 整幅/边缘 PSNR dB：{}\n    {}",
        typing.len(),
        quantile(typing.iter().map(|o| o.payload.len() as f64).collect(), 50),
        quantile(typing.iter().filter_map(|o| o.qp.map(f64::from)).collect(), 50),
        quantile(typing.iter().map(|o| o.psnr.1).collect(), 50),
        marks_line(&["刚停下", "0.5 秒", "1 秒", "2 秒", "3 秒"], &at),
        refine_line(&outs, stop - 1, stop + sec(3.0)),
    );
    dump("B", &outs);

    // C：连续滚动，两档预算
    for (label, per_frame) in [("7.4 Mbps", MID), ("20 Mbps", HIGH)] {
        let steps = [Step {
            action: Action::Scrolling,
            ticks: sec(2.0),
            budget: per_frame,
        }];
        let (mut outs, _) = run(open, size, &steps);
        collect_timing(
            &format!("C 连续滚动 {label}"),
            &outs,
            &mut timing_first,
            &mut timing_rest,
        );
        let _ = replay(size, &steps, &mut outs, &[]);
        // 头半秒是开头（关键帧、码控还没稳），不算
        let steady: Vec<&Out> = outs
            .iter()
            .filter(|o| o.tick >= sec(0.5) && !o.key)
            .collect();
        let ratio: Vec<f64> = steady
            .iter()
            .map(|o| o.payload.len() as f64 / o.budget as f64)
            .collect();
        let _ = writeln!(
            text,
            "C 连续滚动 2 秒（{label}，预算 {per_frame} B/帧）：{} 帧（{} 拍），字节/预算 p10 {:.2} / p50 {:.2} / p90 {:.2}，QP 中位 {:.0}，PSNR 整幅/边缘 中位 {:.1}/{:.1} dB，填充数据 {} B",
            steady.len(),
            sec(1.5),
            quantile(ratio.clone(), 10),
            quantile(ratio.clone(), 50),
            quantile(ratio, 90),
            quantile(steady.iter().filter_map(|o| o.qp.map(f64::from)).collect(), 50),
            quantile(steady.iter().map(|o| o.psnr.0).collect(), 50),
            quantile(steady.iter().map(|o| o.psnr.1).collect(), 50),
            steady.iter().map(|o| o.filler).sum::<usize>(),
        );
        dump(&format!("C-{label}"), &outs);
    }
    if let Some(dir) = csv {
        let file: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(dir.join(format!("hwq-{file}.csv")), table);
    }
    text.push_str(&timing_summary(&timing_first, &timing_rest));
    (text, name)
}

/// 画面尺寸：`PEERDESK_HWQ_SIZE=宽x高`，默认 2240×1400（用户那台机器的尺寸）。
fn size_from_env() -> (u16, u16) {
    std::env::var("PEERDESK_HWQ_SIZE")
        .ok()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse().ok()?, h.parse().ok()?))
        })
        .unwrap_or((2240u16, 1400u16))
}

/// 显卡画面交给 Media Foundation 编码器的两条路（显卡上拷、读回内存）对比，见 `hw_quality/texture.rs`。
#[cfg(windows)]
#[path = "hw_quality/texture.rs"]
mod texture;

/// Media Foundation 编码器交进去的一帧多久、晚几帧才交出来，见 `hw_quality/latency.rs`。
#[cfg(windows)]
#[path = "hw_quality/latency.rs"]
mod latency;

/// Windows 解码（`MfDecoder`）一帧多久、读回占多少，见 `hw_quality/decode_latency.rs`。
#[cfg(windows)]
#[path = "hw_quality/decode_latency.rs"]
mod decode_latency;

/// D3D11 解码器的注入测试：丢帧、等关键帧、IDR 恢复，见 `hw_quality/stream_faults.rs`。
#[cfg(windows)]
#[path = "hw_quality/stream_faults.rs"]
mod stream_faults;

// 发送端的“闸门”在哪（不只是 Windows：回环和发送调用那几项哪个系统都能量）
#[path = "hw_quality/send_gate.rs"]
mod send_gate;

#[test]
#[ignore = "测量用，要按真实时间跑约 1 分钟一个后端：cargo test --release -p peerdesk-e2e --test hw_quality -- --ignored --nocapture"]
fn hardware_encoder_quality() {
    let size = size_from_env();
    let csv = std::env::var_os("PEERDESK_HWQ_CSV").map(std::path::PathBuf::from);
    println!("# 真编码器的画质测量：{}×{}，{FPS} 帧", size.0, size.1);
    #[cfg(windows)]
    for line in peerdesk_media::mf_codec_api_report(u32::from(size.0), u32::from(size.1)) {
        println!("{line}");
    }
    let mut backends: Vec<(&str, HardwareOpener)> =
        vec![("本机硬件编码器", peerdesk_media::open_system_hardware)];
    #[cfg(windows)]
    {
        backends.push((
            "Windows 自带的软件 H.264 MFT（质量模式，逐帧 QP）",
            peerdesk_media::open_software_mft,
        ));
        backends.push((
            "Windows 自带的软件 H.264 MFT（恒定码率）",
            peerdesk_media::open_software_mft_cbr,
        ));
    }
    backends.push(("OpenH264（对照）", software_only));
    let mut seen: Vec<String> = Vec::new();
    for (label, open) in backends {
        // 打不开时产品会改用 OpenH264：先看打不打得开，打不开就写明原因，不把 OpenH264 的数字记在它名下
        if label != "OpenH264（对照）" {
            if let Err(why) = open(u32::from(size.0), u32::from(size.1), FPS, 1_000_000) {
                println!("\n## {label}：没有（{why}）");
                continue;
            }
        }
        let (text, name) = measure(open, size, csv.as_deref());
        // 硬件打不开时产品改用 OpenH264：这种重复不再列（软件 MFT 的两种模式名字一样，都要列）
        if name.contains("OpenH264") && seen.contains(&name) {
            println!("\n## {label}：实际用的是 {name}，和上面重复，不再列");
            continue;
        }
        println!("\n## {label}：{name}\n{text}");
        seen.push(name);
    }
}
