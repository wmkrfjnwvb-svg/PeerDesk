//! 设计稿的动态与静止回归。真实软编、分片、回解，固定虚拟时钟和预算，无排队、无丢包。
//! PEERDESK_DESIGN_OUT 指向一个新目录可留存逐帧 CSV 和原尺寸 PNG。
#[path = "design_pixels/chart.rs"]
mod chart;
#[path = "design_pixels/continuation.rs"]
mod continuation;
#[path = "design_pixels/low_rate.rs"]
mod low_rate;
#[path = "design_pixels/pipe.rs"]
mod pipe;

use chart::{Chart, Errors};
use peerdesk_core::{policy::UsageMode, scale::ViewLimit, screen::Screen};
use peerdesk_e2e::{Action, RealisticDesktop};
use std::{io::Write, path::Path};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const WIDTH: u16 = 1600;
const HEIGHT: u16 = 900;
const HZ: u16 = 60;
const STOP: u16 = HZ;
const END: u16 = STOP + 5 * HZ;

#[test]
fn chroma_is_measured_even_when_luma_matches() -> Result<()> {
    let chart = Chart::at(STOP);
    let mut source = Screen::new(WIDTH, HEIGHT, 0);
    chart.paint(&mut source);
    assert_eq!(chart.compare(&source, &source), Errors::default());
    // 两种墨色只差不到 1 级亮度。全部去色，文字和灰阶仍然不变。
    let mut washed = source.clone();
    chart.erase_color(&mut washed);
    let loss = chart.compare(&source, &washed);
    assert_eq!((loss.text, loss.gray, loss.tint), (0.0, 0.0, 0.0));
    assert!(loss.line > 1000.0 && loss.edge > 1000.0);
    assert!(!loss.within(Errors::default()));
    let mut tinted = source.clone();
    chart.tint_gray(&mut tinted);
    let cast = chart.compare(&source, &tinted);
    assert!(cast.tint > 0.0 && cast.gray > 0.0);
    assert_eq!((cast.line, cast.edge, cast.text), (0.0, 0.0, 0.0));
    let sampled = pipe::sampled(&source)?;
    let i420 = chart.compare(&source, &sampled);
    assert!(i420.line > i420.edge && i420.line > 0.0);
    Ok(())
}

#[test]
fn every_mode_must_recover_the_edited_design() -> Result<()> {
    let out = std::env::var_os("PEERDESK_DESIGN_OUT").map(std::path::PathBuf::from);
    if let Some(dir) = &out {
        std::fs::create_dir(dir)?;
    }
    let mut failures = Vec::new();
    let hd = ViewLimit::ALL
        .into_iter()
        .find(|v| v.size() == (1280, 720))
        .ok_or("缺少 720p 档位")?;
    for (bps, view) in [
        (20_000_000, None),
        (low_rate::BPS, None),
        (20_000_000, Some(hd)),
    ] {
        for mode in [UsageMode::Everyday, UsageMode::Design] {
            let name = format!(
                "{mode:?}-{}k-{}",
                bps / 1000,
                if view.is_some() { "720p" } else { "native" }
            );
            let folder = out.as_ref().map(|dir| dir.join(&name));
            if let Some(dir) = &folder {
                std::fs::create_dir(dir)?;
            }
            if let Err(error) = run(&name, mode, bps, view, folder.as_deref()) {
                failures.push(format!("{name}: {error}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

fn save(dir: Option<&Path>, file: &str, screen: &Screen) -> Result<()> {
    if let Some(dir) = dir {
        let rgb: Vec<u8> = screen
            .pixels()
            .iter()
            .flat_map(|pixel| {
                let [_, r, g, b] = pixel.to_be_bytes();
                [r, g, b]
            })
            .collect();
        peerdesk_e2e::report::write_png(
            &dir.join(file),
            u32::from(screen.width()),
            u32::from(screen.height()),
            &rgb,
        )?;
    }
    Ok(())
}

fn compare(chart: &Chart, source: &Screen, frame: &Screen) -> Result<Errors> {
    if (frame.width(), frame.height()) == (WIDTH, HEIGHT) {
        Ok(chart.compare(source, frame))
    } else {
        Ok(chart.compare(source, &frame.upscale(WIDTH, HEIGHT)?))
    }
}

fn baselines(source: &Screen, target: (u16, u16), dir: Option<&Path>) -> Result<(Errors, Errors)> {
    let chart = Chart::at(STOP);
    save(dir, "edited.png", source)?;
    let input = source.downscale(target.0, target.1)?;
    let sampled = pipe::sampled(&input)?;
    let (reference, _) = pipe::reference(&input, 12)?;
    save(dir, "i420.png", &sampled)?;
    save(dir, "reference.png", &reference)?;
    Ok((
        compare(&chart, source, &sampled)?,
        compare(&chart, source, &reference)?,
    ))
}

struct Reading {
    tick: u16,
    size: (u16, u16),
    totals: peerdesk_core::media::SenderStats,
    error: Errors,
    slice_qp: Option<u8>,
}

impl Reading {
    fn csv(&self) -> String {
        let stats = self.totals;
        format!(
            "{},{},{},{},{},{},{},{},{}",
            self.tick,
            stats.frames,
            stats.keyframes,
            self.size.0,
            self.size.1,
            stats.video_bytes,
            stats.wire_bytes,
            self.error.csv(),
            self.slice_qp
                .map_or_else(|| "NA".to_owned(), |qp| qp.to_string())
        )
    }
}

// 验收和独立续编共享同一条输入时间线、帧闸门和解码回送。
fn play(
    mode: UsageMode,
    bps: u64,
    view: Option<ViewLimit>,
    mut visit: impl FnMut(u16, &Screen, Screen, &pipe::Pipe) -> Result<()>,
) -> Result<Screen> {
    let mut pipe = pipe::Pipe::new(mode, bps, view)?;
    let mut desktop = RealisticDesktop::new(WIDTH, HEIGHT, 1)?;
    let mut source = desktop.screen().clone();
    for tick in 0..=END {
        let chart = Chart::at(tick);
        if tick <= STOP {
            desktop.step(Action::Scrolling)?;
            source.clone_from(desktop.screen());
            chart.paint(&mut source);
        }
        let Some(frame) = pipe.step(tick, &source, tick <= STOP)? else {
            continue;
        };
        visit(tick, &source, frame, &pipe)?;
    }
    Ok(source)
}

fn run(
    name: &str,
    mode: UsageMode,
    bps: u64,
    view: Option<ViewLimit>,
    dir: Option<&Path>,
) -> Result<()> {
    let mut readings = Vec::new();
    let mut trace = (bps == low_rate::BPS && view.is_none()).then(low_rate::Trace::default);
    let mut last = None;
    let target = view.map_or((WIDTH, HEIGHT), ViewLimit::size);
    let source = play(mode, bps, view, |tick, source, frame, pipe| {
        if let Some(trace) = &mut trace {
            trace.record(name, tick, source, &frame, pipe)?;
        }
        if tick >= STOP && last.is_none() {
            save(dir, "first-edit.png", &frame)?;
        }
        readings.push(Reading {
            tick,
            size: (frame.width(), frame.height()),
            totals: pipe.tx.stats(),
            slice_qp: pipe.slice_qp,
            error: compare(&Chart::at(tick), source, &frame)?,
        });
        if tick >= STOP {
            last = Some(frame);
        }
        Ok(())
    })?;
    if let Some(trace) = trace {
        trace.finish(name, &source)?;
    }
    let (sampled, reference) = baselines(&source, target, dir)?;
    save(dir, "last.png", &last.ok_or("编辑后没有新画面")?)?;
    report(name, mode, &readings, target, sampled, reference, dir)
}

fn report(
    name: &str,
    mode: UsageMode,
    readings: &[Reading],
    target: (u16, u16),
    sampled: Errors,
    reference: Errors,
    dir: Option<&Path>,
) -> Result<()> {
    if let Some(dir) = dir {
        let mut csv = std::fs::File::create(dir.join("frames.csv"))?;
        writeln!(csv,"tick,frames,keys,width,height,video_bytes,body_bytes,text_y,line_c,edge_c,gray_y,gray_c,slice_qp")?;
        for reading in readings {
            writeln!(csv, "{}", reading.csv())?;
        }
    }
    let moving = readings.partition_point(|r| r.tick < STOP);
    let (moving_frames, idle) = readings.split_at(moving);
    let motion = moving_frames.last().ok_or("运动阶段没有画面")?;
    let motion_error = Errors::mean(moving_frames.iter().map(|r| r.error));
    let final_frame = idle.last().ok_or("静止阶段没有画面")?;
    let stable = idle
        .iter()
        .rev()
        .take_while(|r| r.size == target && r.error.within(reference))
        .last();
    let recovered = stable.map_or_else(
        || "NA".into(),
        |r| format!("{:.1}", f64::from(r.tick - STOP) * 1000.0 / f64::from(HZ)),
    );
    let summary = format!("{name} move_frames={moving} move_bytes={} frames={} keys={} bytes={} size={:?} recovered_ms={recovered} move_mse={} i420={} reference={} final={}",
        motion.totals.video_bytes, final_frame.totals.frames, final_frame.totals.keyframes, final_frame.totals.video_bytes,
        final_frame.size, motion_error.csv(), sampled.csv(), reference.csv(), final_frame.error.csv());
    writeln!(std::io::stdout().lock(), "{summary}")?;
    if let Some(dir) = dir {
        std::fs::write(dir.join("summary.txt"), &summary)?;
    }
    if readings
        .iter()
        .any(|r| r.size.0 > target.0 || r.size.1 > target.1)
    {
        return Err("超出尺寸上限".into());
    }
    if moving > usize::try_from(mode.sending_fps(u32::from(HZ)))? {
        return Err("运动阶段超出发送目标".into());
    }
    if stable.is_none() {
        return Err(format!("编辑后 5 秒未达到参考尺寸和五项误差要求，{summary}").into());
    }
    Ok(())
}
