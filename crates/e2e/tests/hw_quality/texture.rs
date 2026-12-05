//! 测量用（Windows，不进默认测试）：采集交来的显卡画面怎么交给 Media Foundation 硬件编码器，两条路对比。
//!
//! - **显卡上拷**（产品现在走的路）：采集的 NV12 共享纹理在显卡上拷进编码器自己的纹理，CPU 不碰像素；
//! - **读回内存**（以前的路；编码器不在同一块显卡上、或显卡上拷失败时还走它）：读回 NV12（2240×1400 是 4.7 MB），
//!   拷进 Media Foundation 的内存缓冲区，编码器再传回显卡。用户日志里这一步每帧 4.0–4.9 ms。
//!
//! 画面是仿真桌面（打字、滚动、切窗口、停下），在显卡上按采集同样的步骤变成 NV12：`peerdesk_platform::TextureSource`
//! 用的是桌面复制同一个 `GpuConverter`、同样的共享纹理，只是 BGRA 画面由我们写进纹理、不用桌面复制，也不要显示器
//! （办公室那台的运行程序作为服务跑在会话 0，枚举不到显示器；建在第一块硬件显卡上）。两条路都走产品的 `H264Encoder`，
//! 读回那条只是给编码器套了一层只说“读回”的外壳，别的完全一样。按真实时间节拍交帧。
//!
//! 每个编码任务记：准备画面的时间（显卡上拷 / 读回，`EncodeTiming::convert_us`）、其中等锁或等显卡的时间、
//! 编码器本身的时间；编完离线解码，算和源画面的亮度 PSNR（整幅、边缘）。读回那条路的“准备画面”只是读回，
//! 拷进 Media Foundation 内存缓冲区的那一次算在“编码器本身”里（和产品的统计一样分），两条路比总账看“准备加编码”。
//!
//! 门槛：显卡上拷这条路整幅 PSNR 的平均值不比读回差 0.5 dB 以上。同样的像素、同样的编码器，差了就是拷贝或同步错了
//! （没拿到锁时拷的是没写过的显存，拷早了是上一帧的画面）。另外两条路必须真的走了各自的路（看每个任务的 `input`）。
//!
//! 运行（和画质测量同一个测试程序，办公室那台机器上 `[qsv]` 提交跑）：
//! `cargo test --release -p peerdesk-e2e --test hw_quality gpu_texture -- --ignored --nocapture`。

use std::time::{Duration, Instant};

use peerdesk_core::frame::{Frame, GpuHandle};
use peerdesk_core::policy::ContentPolicy;
use peerdesk_core::video::{EncodeTiming, InputPath, VideoEncoder};
use peerdesk_e2e::{Action, RealisticDesktop};
use peerdesk_media::{GpuInput, H264Encoder, HardwareEncoder, HardwareOpener};
use peerdesk_platform::TextureSource;

use super::{quantile, replay, size_from_env, Out, Step, FPS, MID};

/// 编码器的日志打到测量输出里（“视频编码：”那几行：打开了哪个编码器、显卡画面怎么交、回退的原因）。
/// 回退必须有原因：哪个任务没走该走的路，对着这些行就能查到。
struct ShowLogs;

impl log::Log for ShowLogs {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        println!("    [日志 {}] {}", record.level(), record.args());
    }
    fn flush(&self) {}
}

static LOGS: ShowLogs = ShowLogs;

/// 套在真的编码器外面，只说“读回内存再交”，别的都照转：量读回那条路。
#[derive(Debug)]
struct MemoryOnly(Box<dyn HardwareEncoder>);

impl HardwareEncoder for MemoryOnly {
    fn name(&self) -> &str {
        self.0.name()
    }
    fn size(&self) -> (u32, u32) {
        self.0.size()
    }
    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.0.encode(nv12, bps, force_key)
    }
    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.0.poll()
    }
    fn drain(&mut self) -> Result<(), String> {
        self.0.drain()
    }
    fn gpu_input(&self, _handle: &GpuHandle) -> GpuInput {
        GpuInput::Readback("测量：读回那条路".to_owned())
    }
    fn last_rejected(&self) -> bool {
        self.0.last_rejected()
    }
    fn qp_floor(&self) -> Option<u8> {
        self.0.qp_floor()
    }
    fn set_qp(&mut self, qp: u8) {
        self.0.set_qp(qp);
    }
    fn give_up_qp(&mut self) {
        self.0.give_up_qp();
    }
    fn describe(&self) -> Vec<String> {
        self.0.describe()
    }
    fn take_set_failures(&mut self) -> u32 {
        self.0.take_set_failures()
    }
    fn own_rate_control_needs_help(&self) -> bool {
        self.0.own_rate_control_needs_help()
    }
}

fn memory_only(w: u32, h: u32, fps: u32, bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Ok(Box::new(MemoryOnly(peerdesk_media::open_system_hardware(
        w, h, fps, bps,
    )?)))
}

/// 按真实时间节拍把时间线交给编码器（显卡画面）。返回编出的帧、每个编码任务的分段计时和后端名字。
fn run(
    open: HardwareOpener,
    source: &TextureSource,
    size: (u16, u16),
    steps: &[Step],
) -> (Vec<Out>, Vec<EncodeTiming>, String) {
    let mut desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let mut enc = H264Encoder::with_max_bps(FPS, ContentPolicy::OFFICE.max_bps)
        .with_hardware(open)
        .with_policy(&ContentPolicy::OFFICE);
    let mut frame: Option<Frame> = None;
    let (mut outs, mut timed) = (Vec::new(), Vec::new());
    let started = Instant::now();
    let (mut tick, mut id) = (0u32, 0u32);
    for step in steps {
        for _ in 0..step.ticks {
            // 第一拍是会话的第一帧：画面“变了”。变了才重新放进显卡、转换（和采集一样：桌面复制只在变了时交）
            let changed = desk.step(step.action).unwrap() || tick == 0;
            if changed || frame.is_none() {
                frame = Some(source.frame(desk.screen()).unwrap());
            }
            let current = frame.as_ref().unwrap();
            let got = enc
                .encode_frame(id + 1, current, changed, step.budget)
                .unwrap();
            // 只取了硬件攒着的帧的那几次没有准备画面、没有编码（宽为 0），不算编码任务
            let timing = enc.timing();
            if timing.width > 0 {
                timed.push(timing);
            }
            if let Some(f) = got {
                id += 1;
                outs.push(Out {
                    tick,
                    key: f.key,
                    changed,
                    budget: step.budget,
                    qp: None,
                    filler: 0,
                    payload: f.payload,
                    psnr: (0.0, 0.0),
                });
            }
            tick += 1;
            let due = Duration::from_micros(u64::from(tick) * 1_000_000 / u64::from(FPS));
            if let Some(wait) = due.checked_sub(started.elapsed()) {
                std::thread::sleep(wait);
            }
        }
    }
    (outs, timed, enc.backend_name())
}

/// 一组微秒数的 p50 / p90 / 最大，写成毫秒。
fn spread(v: Vec<f64>) -> String {
    let max = v.iter().copied().fold(0.0, f64::max);
    format!(
        "{:.2} / {:.2} / {:.2} ms",
        quantile(v.clone(), 50) / 1000.0,
        quantile(v, 90) / 1000.0,
        max / 1000.0
    )
}

fn mean(v: impl Iterator<Item = f64>) -> f64 {
    let (sum, n) = v.fold((0.0, 0u32), |(s, n), x| (s + x, n + 1));
    sum / f64::from(n.max(1))
}

/// 一条路的结果：报告和整幅 PSNR 的平均值。`want` 是这条路每个硬件编码任务该走的交法。
fn report(
    label: &str,
    name: &str,
    outs: &[Out],
    timed: &[EncodeTiming],
    want: InputPath,
) -> (String, f64) {
    let hw: Vec<&EncodeTiming> = timed.iter().filter(|t| t.hardware).collect();
    // 没走该走的路的任务：第几个、报的是哪条路、准备和编码各用了多久（都是 0 说明这一次根本没干活）
    let wrong: Vec<String> = timed
        .iter()
        .enumerate()
        .filter(|(_, t)| t.hardware && t.input != want)
        .map(|(i, t)| {
            format!(
                "第 {} 个（共 {}）：{}，准备 {} µs，编码器 {} µs",
                i + 1,
                timed.len(),
                t.input.describe(),
                t.convert_us,
                t.encode_us
            )
        })
        .collect();
    assert!(
        !hw.is_empty() && wrong.is_empty(),
        "{label}：{} 个硬件编码任务里有 {} 个没走“{}”（软件编码的任务 {} 个）：{}。原因看上面“视频编码：”那几行日志",
        hw.len(),
        wrong.len(),
        want.describe(),
        timed.len() - hw.len(),
        wrong.join("；"),
    );
    // 这台机器有硬件编码器：中途改用软件编码（硬件出错）也是没走该走的路，不能只看剩下的硬件任务
    assert_eq!(
        timed.len(),
        hw.len(),
        "{label}：{} 个编码任务里有 {} 个是软件编码（硬件编码器中途出错了），原因看上面“硬件编码失败”那一行日志",
        timed.len(),
        timed.len() - hw.len(),
    );
    let prep = |f: fn(&EncodeTiming) -> u64| hw.iter().map(|t| f(t) as f64).collect::<Vec<f64>>();
    let all = mean(outs.iter().map(|o| o.psnr.0));
    let edge = mean(outs.iter().map(|o| o.psnr.1));
    let text = format!(
        "## {label}：{name}\n    编码任务 {} 个（硬件 {}），出帧 {} 个（关键帧 {}），帧大小中位 {:.0} B\n    \
         准备画面 p50/p90/最大 {}；其中等锁、等显卡 {}\n    编码器本身 {}；准备加编码 {}\n    \
         PSNR 平均 整幅 {all:.2} dB / 边缘 {edge:.2} dB（最低 整幅 {:.2} dB）",
        timed.len(),
        hw.len(),
        outs.len(),
        outs.iter().filter(|o| o.key).count(),
        quantile(outs.iter().map(|o| o.payload.len() as f64).collect(), 50),
        spread(prep(|t| t.convert_us)),
        spread(prep(|t| t.wait_us)),
        spread(prep(|t| t.encode_us)),
        spread(prep(|t| t.convert_us + t.encode_us)),
        outs.iter().map(|o| o.psnr.0).fold(f64::INFINITY, f64::min),
    );
    (text, all)
}

#[test]
#[ignore = "测量用，要 Windows 上的硬件编码器，按真实时间跑约 10 秒：cargo test --release -p peerdesk-e2e --test hw_quality gpu_texture -- --ignored --nocapture"]
fn gpu_texture_input_matches_readback_quality() {
    let size = size_from_env();
    println!(
        "# 显卡画面交给 Media Foundation 编码器：显卡上拷 vs 读回内存，{}×{}，{FPS} 帧",
        size.0, size.1
    );
    if log::set_logger(&LOGS).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    let source = TextureSource::open(size).unwrap();
    // 先问这台机器上的编码器能不能在显卡上直接取：不能就说清楚为什么（门槛量的是这条路，不能拿读回的数字顶）
    let probe =
        peerdesk_media::open_system_hardware(u32::from(size.0), u32::from(size.1), FPS, 7_400_000)
            .map_err(|why| format!("这台机器没有能用的硬件编码器：{why}"))
            .unwrap();
    let desk = RealisticDesktop::new(size.0, size.1, 1).unwrap();
    let handle = match source.frame(desk.screen()).unwrap() {
        Frame::Gpu(g) => g.handle(),
        Frame::Rgb(_) => GpuHandle::None,
    };
    let decision = probe.gpu_input(&handle);
    println!("编码器：{}；显卡画面怎么交：{decision:?}", probe.name());
    for line in probe.describe() {
        println!("    {line}");
    }
    drop(probe);
    assert_eq!(
        decision,
        GpuInput::GpuCopy,
        "这台机器上显卡画面不能在显卡上直接交给编码器"
    );

    let sec = |s: f64| (s * f64::from(FPS)) as u32;
    let steps = [
        Step {
            action: Action::Typing,
            ticks: sec(1.0),
            budget: MID,
        },
        Step {
            action: Action::Scrolling,
            ticks: sec(1.0),
            budget: MID,
        },
        Step {
            action: Action::Switching,
            ticks: 1,
            budget: MID,
        },
        Step {
            action: Action::Idle,
            ticks: sec(1.0),
            budget: MID,
        },
    ];
    let paths: [(&str, HardwareOpener, InputPath); 2] = [
        (
            "显卡上拷",
            peerdesk_media::open_system_hardware,
            InputPath::GpuCopy,
        ),
        ("读回内存", memory_only, InputPath::Readback),
    ];
    let mut results = Vec::new();
    for (label, open, want) in paths {
        let (mut outs, timed, name) = run(open, &source, size, &steps);
        let _ = replay(size, &steps, &mut outs, &[]);
        let (text, psnr) = report(label, &name, &outs, &timed, want);
        println!("\n{text}");
        results.push(psnr);
    }
    let (copied, read) = (results[0], results[1]);
    println!(
        "\n显卡上拷比读回 PSNR 差 {:+.2} dB（门槛：不比读回差 0.5 dB 以上）",
        copied - read
    );
    assert!(
        copied >= read - 0.5,
        "显卡上拷的画质比读回差 {:.2} dB：拷贝或同步有错",
        read - copied
    );
}
