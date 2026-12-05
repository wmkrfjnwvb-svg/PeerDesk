//! grab：无损采集屏幕，给 Folio 阶段 0 采 Mac、Windows 语料用（CI 上跑，见 capture/ci_scenes.py）。
//!
//! 子命令：
//!   record --seconds S [--fps 30] --out 文件.fgr   按固定节拍取最新画面，只存变了的帧
//!   pack 输入 输出.fgp [级别]                       重新打包（上传前，压得更小）
//!   unpack 文件                                     展开成 bgr0 写到标准输出（接 folio-stage0 analyze/static）
//!   info 文件                                       宽、高、帧率、节拍数、变了的帧数
//!   frame 文件 节拍 输出.bmp                        取一帧存成图片
//!   import 宽 高 帧率 输出.fgr                      从标准输入读 bgr0 存成录制文件（本地核对格式用）
//!   env                                             显示器、可选的显示模式、缩放、字体平滑、权限
//!   setmode 1x|2x                                   换显示模式（macOS：普通/HiDPI；Windows：1920×1080）
//!   dpi 百分比 | cleartype-on | win-list | win-top 标题 | win-move 标题 x y w h   （只有 Windows）

mod fmt;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;
#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "macos")]
use mac as sys;
#[cfg(windows)]
use win as sys;
#[cfg(target_os = "linux")]
use x11 as sys;

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// 一个采集后端。
pub trait Backend {
    /// 画面尺寸（物理像素）。
    fn size(&self) -> (u32, u32);
    /// 系统有新画面时写进 `out`（bgr0，`宽×高×4` 字节，第 4 字节是 0）并返回 `true`；没有新的返回 `false`。
    fn poll(&mut self, out: &mut Vec<u8>) -> Result<bool, String>;
    /// 用的是哪条采集路径（写进日志）。
    fn describe(&self) -> String;
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn record(args: &[String]) -> Result<(), String> {
    let seconds: f64 = arg(args, "--seconds")
        .and_then(|s| s.parse().ok())
        .ok_or("record 需要 --seconds")?;
    let fps: u32 = arg(args, "--fps").and_then(|s| s.parse().ok()).unwrap_or(30);
    let out = arg(args, "--out").ok_or("record 需要 --out")?;
    if !(1..=120).contains(&fps) || !(0.1..=600.0).contains(&seconds) {
        return Err("帧率或时长超出范围".into());
    }
    let mut backend = sys::open()?;
    let (w, h) = backend.size();
    println!("采集路径：{}", backend.describe());
    println!("画面 {w}x{h}，{fps} fps，{seconds} 秒");
    let mut buf = Vec::new();
    // 第一帧：最多等 5 秒
    let opened = Instant::now();
    loop {
        if backend.poll(&mut buf)? {
            break;
        }
        if opened.elapsed() > Duration::from_secs(5) {
            return Err("5 秒内没有拿到第一帧".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut writer = fmt::RawWriter::create(Path::new(out), w, h, fps).map_err(|e| e.to_string())?;
    let ticks = (seconds * f64::from(fps)).round() as u32;
    let interval = Duration::from_secs(1) / fps;
    let mut prev = buf.clone();
    writer.frame(0, buf.clone()).map_err(|e| e.to_string())?;
    // 统计：系统交来的新画面数、内容真的变了的帧数、迟到超过一个节拍的次数、每秒变了的帧数的最大值
    let (mut delivered, mut changed, mut late) = (1u32, 1u32, 0u32);
    let (mut sec_changed, mut max_sec_changed, mut worst_late) = (0u32, 0u32, Duration::ZERO);
    let t0 = Instant::now();
    for tick in 1..ticks {
        let due = t0 + interval * tick;
        let now = Instant::now();
        if now < due {
            std::thread::sleep(due - now);
        } else if now - due > interval {
            late += 1;
            worst_late = worst_late.max(now - due);
        }
        if tick % fps == 0 {
            max_sec_changed = max_sec_changed.max(sec_changed);
            sec_changed = 0;
        }
        if backend.poll(&mut buf)? {
            delivered += 1;
            if buf != prev {
                changed += 1;
                sec_changed += 1;
                writer.frame(tick, buf.clone()).map_err(|e| e.to_string())?;
                std::mem::swap(&mut prev, &mut buf);
            }
        }
    }
    max_sec_changed = max_sec_changed.max(sec_changed);
    let bytes = writer.finish(ticks).map_err(|e| e.to_string())?;
    println!(
        "节拍 {ticks}，系统交来新画面 {delivered} 次，内容变了 {changed} 帧，一秒里最多变 {max_sec_changed} 帧"
    );
    println!(
        "迟到超过一个节拍 {late} 次（最久 {:.1} ms），文件 {:.1} MB",
        worst_late.as_secs_f64() * 1000.0,
        bytes as f64 / 1e6
    );
    // 采集本身跟不上（迟到多）或者系统几乎不交新画面时，这段语料的帧间变化不可信：明说，退出码 3。
    if late * 20 > ticks {
        println!("警告：迟到的节拍超过 5%，这段语料的时间轴不可信");
        std::process::exit(3);
    }
    Ok(())
}

/// 把 bgr0 流存成录制文件：和 `record` 走同一个写入器，用现成的 Linux 语料核对格式无损、量压缩后的大小。
fn import(w: u32, h: u32, fps: u32, out: &str) -> Result<(), String> {
    use std::io::Read;
    let len = (w as usize) * (h as usize) * 4;
    let mut writer = fmt::RawWriter::create(Path::new(out), w, h, fps).map_err(|e| e.to_string())?;
    let mut stdin = std::io::stdin().lock();
    let (mut buf, mut prev) = (vec![0u8; len], Vec::new());
    let mut tick = 0u32;
    while stdin.read_exact(&mut buf).is_ok() {
        for p in buf.chunks_exact_mut(4) {
            p[3] = 0;
        }
        if buf != prev {
            writer.frame(tick, buf.clone()).map_err(|e| e.to_string())?;
            prev.clone_from(&buf);
        }
        tick += 1;
    }
    let bytes = writer.finish(tick).map_err(|e| e.to_string())?;
    println!("读入 {tick} 帧，文件 {:.1} MB", bytes as f64 / 1e6);
    Ok(())
}

fn info(path: &str) -> Result<(), String> {
    let mut r = fmt::Reader::open(Path::new(path)).map_err(|e| e.to_string())?;
    let (mut frames, mut last) = (0u32, 0u32);
    while let Some(t) = r.next_frame().map_err(|e| e.to_string())? {
        frames += 1;
        last = t;
    }
    let (ticks, complete) = match r.ticks {
        Some(t) => (t, true),
        None => (last + 1, false),
    };
    println!(
        "w={} h={} fps={} ticks={} frames={} complete={}",
        r.w, r.h, r.fps, ticks, frames, complete
    );
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    let cmd = args.first().map(String::as_str).unwrap_or("");
    let rest = args.get(1..).unwrap_or_default();
    let pos = |i: usize| rest.get(i).map(String::as_str).ok_or("参数不够");
    match cmd {
        "record" => record(rest),
        "pack" => {
            let level = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(12);
            let started = Instant::now();
            let (ticks, frames, bytes) =
                fmt::pack(Path::new(pos(0)?), Path::new(pos(1)?), level).map_err(|e| e.to_string())?;
            println!(
                "打包：节拍 {ticks}，帧 {frames}，{:.2} MB，用时 {:.1} 秒",
                bytes as f64 / 1e6,
                started.elapsed().as_secs_f64()
            );
            Ok(())
        }
        "unpack" => {
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::with_capacity(1 << 22, stdout.lock());
            let n = fmt::unpack(Path::new(pos(0)?), &mut out).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            eprintln!("展开 {n} 帧");
            Ok(())
        }
        "info" => info(pos(0)?),
        "import" => {
            let n = |i: usize| pos(i).and_then(|s| s.parse::<u32>().map_err(|_| "不是数字"));
            import(n(0)?, n(1)?, n(2)?, pos(3)?)
        }
        "frame" => {
            let tick: u32 = pos(1)?.parse().map_err(|_| "节拍号不是数字")?;
            let t = fmt::frame_bmp(Path::new(pos(0)?), tick, Path::new(pos(2)?))
                .map_err(|e| e.to_string())?;
            println!("存了节拍 {tick} 时的画面（内容来自节拍 {t}）");
            Ok(())
        }
        "env" => sys::env(),
        other => sys::command(other, rest),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(why) = run(&args) {
        eprintln!("错误：{why}");
        std::process::exit(1);
    }
}
