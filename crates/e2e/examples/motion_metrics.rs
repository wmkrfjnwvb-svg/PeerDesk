//! 单阶段 H.264 视频的独立高刷实验。不会写回 world、旧 CSV 或结果指纹。
#[path = "motion_metrics/panel.rs"]
mod panel;

use panel::{sample, Picture};
use peerdesk_e2e::motion::{replay, Mode, Replay, RATES};
use peerdesk_e2e::quality::Event;
use peerdesk_e2e::world::World;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn quantile<T: ToString>(sorted: &[T], percent: usize) -> String {
    sorted
        .get(sorted.len().saturating_sub(1) * percent / 100)
        .map_or_else(|| "NA".into(), ToString::to_string)
}

fn save_captures(dir: &Path, run: &Replay, identity: &str) -> Result<()> {
    let mut ticks = BufWriter::new(File::create_new(dir.join("captures.csv"))?);
    writeln!(ticks, "captured_us,video_frame,effective_fps,decision,budget_interval_us,link_bps,stale,has_output")?;
    let mut limits = BufWriter::new(File::create_new(dir.join("limits.csv"))?);
    writeln!(
        limits,
        "template_hash,seed,mode,source_fps,target_fps,captured_us,cpu_fps,fit_fps,transport_ready"
    )?;
    let mut wall = BufWriter::new(File::create_new(dir.join("wall.csv"))?);
    writeln!(wall, "captured_us,encode_wall_us")?;
    for c in &run.captures {
        let detail = c.budget.as_ref().map_or_else(
            || "NA,NA,NA,NA".into(),
            |b| {
                format!(
                    "{},{},{},{}",
                    b.interval_us, b.link_bps, b.stale, b.has_output
                )
            },
        );
        writeln!(
            ticks,
            "{},{},{},{},{detail}",
            c.at_us, c.video_frame, c.effective_fps, c.decision
        )?;
        writeln!(
            limits,
            "{identity},{},{},{},{}",
            c.at_us, c.limits.cpu_fps, c.limits.fit_fps, c.transport_ready
        )?;
        if let Some(us) = c.wall_us {
            writeln!(wall, "{},{us}", c.at_us)?;
        }
    }
    ticks.flush()?;
    wall.flush()?;
    limits.flush()?;
    let path = run.outcome.frame_path.as_ref().ok_or("缺逐帧路径")?;
    let table = |name: &str| File::create_new(dir.join(name)).map(BufWriter::new);
    path.write(table("frames.csv")?)?;
    if let Some(log) = &path.departures {
        // 复用同一拍的准入结论和真实出队记录。这里不重问发送端。
        log.write_opportunities(table("opportunities.csv")?)?;
        log.write(table("pacing.csv")?)?;
        log.write_arrivals(table("arrivals.csv")?)?;
        log.receipts.write_feedback(table("feedback.csv")?)?;
        log.debug.write(table("debug.csv")?)?;
        // 探测协调器的截止决定和逐包结算不一定在同一拍。
        let mut trace = table("trace.txt")?;
        for event in &run.outcome.trace {
            writeln!(trace, "{event}")?;
        }
        trace.flush()?;
    }
    Ok(())
}

fn pictures(events: &[Event]) -> Result<Vec<Picture>> {
    let mut shown = Vec::new();
    for event in events {
        if let Event::Shown {
            at_us,
            frame_id,
            captured_us,
            psnr,
            ..
        } = *event
        {
            if !psnr.is_finite() {
                return Err(format!("帧 {frame_id} 缺同源亮度画质").into());
            }
            shown.push(Picture {
                at: at_us,
                id: frame_id,
                captured: captured_us,
                psnr,
            });
        }
    }
    Ok(shown)
}

fn sample_displays(dir: &Path, run: &Replay, identity: &str) -> Result<()> {
    let o = &run.outcome;
    let shown = pictures(o.quality.as_deref().ok_or("缺交付序列")?)?;
    let mut output = BufWriter::new(File::create_new(dir.join("samples.csv"))?);
    writeln!(output, "hz,sampled_us,frame_id")?;
    let mut summary = io::stdout().lock();
    writeln!(summary, "template_hash,seed,mode,source_fps,target_fps,hz,duration_us,captures,starts,encoded,assembled,decoded,skipped,bad,delivered,sampled,sent_bytes,sent_mbps,delivered_fps,sampled_fps,sampled_psnr_p10,sampled_gap_p95_us,sampled_gap_p99_us,capture_to_sample_p95_us,delivery_freezes")?;
    let starts = run
        .captures
        .iter()
        .filter(|c| c.decision == "start")
        .count();
    let seconds = run.duration_us as f64 / 1e6;
    for hz in RATES {
        let picks = sample(&shown, hz, run.duration_us);
        let mut gaps = Vec::new();
        let mut delays = Vec::new();
        let mut quality = Vec::new();
        let mut last = None;
        for (at, p) in &picks {
            writeln!(output, "{hz},{at},{}", p.id)?;
            if let Some(previous) = last.replace(*at) {
                gaps.push(*at - previous);
            }
            quality.push(p.psnr);
            delays.push(*at - p.captured);
        }
        quality.sort_unstable_by(f64::total_cmp);
        delays.sort_unstable();
        gaps.sort_unstable();
        writeln!(
            summary,
            "{identity},{hz},{},{},{starts},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            run.duration_us,
            run.captures.len(),
            o.frames,
            run.assembled,
            run.decoded,
            o.skipped,
            o.bad,
            shown.len(),
            picks.len(),
            o.sent_bytes,
            o.sent_bytes as f64 * 8.0 / run.duration_us as f64,
            shown.len() as f64 / seconds,
            picks.len() as f64 / seconds,
            quantile(&quality, 10),
            quantile(&gaps, 95),
            quantile(&gaps, 99),
            quantile(&delays, 95),
            o.freezes
        )?;
    }
    output.flush()?;
    summary.flush()?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [file, target, mode, dir, options @ ..] = args.as_slice() else {
        return Err(
            "用法：motion_metrics 视频.world 发送上限fps legacy|exact|uniform 新目录 [--departures] [--probe-clock|--phase-clock] [--motion-credit]".into(),
        );
    };
    let mut world = World::load(Path::new(file))?;
    let options = match options {
        [rest @ .., last] if last == "--motion-credit" => {
            world.scenario.motion_credit = true;
            rest
        }
        args => args,
    };
    let options = match options {
        [rest @ .., last] if last == "--probe-clock" => {
            world.scenario.probe_clock = true;
            rest
        }
        [rest @ .., last] if last == "--phase-clock" => {
            world.scenario.phase_clock = true;
            rest
        }
        args => args,
    };
    world.scenario.trace_departures = match options {
        [] => false,
        [flag] if flag == "--departures" => true,
        _ => return Err("仅支持一次 --departures".into()),
    };
    let target = target.parse()?;
    let s = &world.scenario;
    let identity = format!("{},{},{mode},{},{target}", world.hash, s.seed, s.fps);
    let plan = match mode.as_str() {
        "legacy" => Mode::Legacy,
        "exact" => Mode::Exact,
        "uniform" => Mode::Uniform,
        _ => return Err("未知时钟和内容组合".into()),
    };
    let dir = Path::new(dir);
    std::fs::create_dir(dir)?;
    let run = replay(s, target, plan)?;
    save_captures(dir, &run, &identity)?;
    sample_displays(dir, &run, &identity)
}
