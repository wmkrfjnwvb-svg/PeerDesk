//! desktop_metrics [--temporal] [--frames 新明细.csv] [--decode-log 解码.csv] <文件.world>...：按输入顺序输出真实 H.264 仿真的各阶段（从 1 编号）。
//! first_picture_ms、first_shown_psnr 和 session_bad 是会话值，各行重复。
//! 码率含数据报头、纠错、重传、探测。时长按仿真时钟，阶段按实际显示、发送时刻计数。
//! PSNR 为亮度 dB，shown 分位按仿真器抽样。NA 表示不适用或未测到。
//! 只要有一个世界打开异步硬编（`encode_output vt-async`），每行末尾就多出 vt_ 开头的列：成品“提交到就绪”
//! “就绪到取走”的分布，单位 µs，是会话值，各行重复；没打开的世界填 NA。都没打开时表头和各行与以前相同。
//! 没有新显示时仍保留等待和冻结记录，不能用上阶段的画质或空样本的零延迟判达标。

use std::io::{self, Write};
use std::path::Path;

use peerdesk_e2e::encode_output::{EncodeOutput, Spread};
use peerdesk_e2e::quality::Event;
use peerdesk_e2e::world::World;
use peerdesk_e2e::{CodecKind, Outcome};

const HEADER: &str =
    "world_hash,backend,name,seed,codec,width,height,phase,phase_count,action,requested_source_fps,\
source_frames,duration_us,frames_shown,displayed_fps,sent_datagram_bytes,sent_datagram_bps,\
first_picture_ms,first_shown_psnr,sharp_ms,shown_psnr_p10,shown_psnr_p50,end_psnr,blurry_ms,\
capture_to_display_p50_ms,capture_to_display_p95_ms,max_wait_ms,freezes,session_bad";

const ASYNC_HEADER: &str = ",vt_outputs,vt_submit_to_ready_mean_us,vt_submit_to_ready_p50_us,\
vt_submit_to_ready_p95_us,vt_submit_to_ready_max_us,vt_ready_to_taken_mean_us,\
vt_ready_to_taken_p50_us,vt_ready_to_taken_p95_us,vt_ready_to_taken_max_us";

/// 异步硬编的附加列，带前导逗号。没有成品时个数为 0、时间为 NA。
fn async_columns(outcome: &Outcome) -> String {
    let log = outcome.encode_output.as_ref();
    let count = log.map_or_else(|| "NA".into(), |l| l.waits.len().to_string());
    let spread = |s: Option<Spread>| {
        s.map_or_else(
            || "NA,NA,NA,NA".into(),
            |s| format!("{},{},{},{}", s.mean_us, s.p50_us, s.p95_us, s.max_us),
        )
    };
    format!(
        ",{count},{},{}",
        spread(log.and_then(|l| l.submit_to_ready())),
        spread(log.and_then(|l| l.ready_to_taken()))
    )
}

fn value(x: Option<f64>) -> String {
    x.filter(|v| v.is_finite())
        .map_or_else(|| "NA".into(), |v| v.to_string())
}

fn rows(world: &World, outcome: &Outcome) -> Vec<String> {
    let s = &world.scenario;
    let interval = 1_000_000 / u64::from(s.fps);
    let name = format!("\"{}\"", s.name.replace('"', "\"\""));
    s.phases
        .iter()
        .zip(&outcome.phases)
        .enumerate()
        .map(|(i, (source, p))| {
            let duration = u64::from(source.frames) * interval;
            let rate = |n: f64| value((duration > 0).then(|| n * 1e6 / duration as f64));
            let shown = |v| value((p.frames_shown > 0).then_some(v));
            [
                world.hash.clone(),
                "simulated-core".into(),
                name.clone(),
                s.seed.to_string(),
                outcome.codec.name().into(),
                s.width.to_string(),
                s.height.to_string(),
                (i + 1).to_string(),
                s.phases.len().to_string(),
                p.action.name().into(),
                s.fps.to_string(),
                source.frames.to_string(),
                duration.to_string(),
                p.frames_shown.to_string(),
                rate(f64::from(p.frames_shown)),
                p.bytes.to_string(),
                rate(p.bytes as f64 * 8.0),
                value(outcome.first_picture_ms),
                value(outcome.first_shown_psnr),
                value(p.sharp_ms.filter(|_| p.frames_shown > 0)),
                shown(p.shown_psnr_p10),
                shown(p.shown_psnr_p50),
                shown(p.end_psnr),
                value(Some(p.blurry_ms)),
                shown(p.latency_ms.0),
                shown(p.latency_ms.1),
                value((p.frames_shown > 0 || p.max_wait_ms > 0.0).then_some(p.max_wait_ms)),
                p.freezes.to_string(),
                outcome.bad.to_string(),
            ]
            .join(",")
        })
        .collect()
}

fn write_events(writer: &mut impl Write, world: &World, events: &[Event]) -> io::Result<()> {
    for event in events {
        // 一个 .world 当前只运行一对端点、一块屏幕。换路不会重建会话。
        write!(writer, "{},{},1,1,", world.hash, world.scenario.seed)?;
        match event {
            Event::Source { source, at_us } => {
                writeln!(writer, "{source},source,{at_us},NA,NA,NA,NA")?
            }
            Event::Shown {
                source,
                at_us,
                frame_id,
                captured_source,
                captured_us,
                psnr,
            } => {
                writeln!(
                    writer,
                    "{source},shown,{at_us},{frame_id},{captured_source},{captured_us},{}",
                    value(Some(*psnr))
                )?;
            }
            Event::End { source, at_us } => writeln!(writer, "{source},end,{at_us},NA,NA,NA,NA")?,
        }
    }
    Ok(())
}

/// 异步解码的实际入队、开工和计费来自同一次回放。输出在整场结束后写入。
fn write_decode(writer: &mut impl Write, world: &World, outcome: &Outcome) -> io::Result<()> {
    for r in &outcome.decode.records {
        writeln!(
            writer,
            "{},{},{},{},{},{},{},{},{}",
            world.hash,
            r.frame_id,
            r.enqueued.micros(),
            r.started.micros(),
            r.ready.micros(),
            r.wall_us,
            r.charged_us,
            r.completed,
            r.shown
        )?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paths = std::env::args_os().skip(1).peekable();
    let temporal = paths.peek().is_some_and(|name| name == "--temporal");
    if temporal {
        paths.next();
    }
    let mut frames = if paths.peek().is_some_and(|name| name == "--frames") {
        paths.next();
        let file = std::fs::File::create_new(paths.next().ok_or("缺少明细路径")?)?;
        let mut writer = io::BufWriter::new(file);
        writeln!(writer, "world_hash,seed,session,screen,source,event,at_us,frame_id,captured_source,captured_us,luma_psnr_db")?;
        Some(writer)
    } else {
        None
    };
    let mut decode = if paths.peek().is_some_and(|name| name == "--decode-log") {
        paths.next();
        let file = std::fs::File::create_new(paths.next().ok_or("缺少解码日志路径")?)?;
        let mut writer = io::BufWriter::new(file);
        writeln!(writer, "world_hash,frame_id,enqueued_us,started_us,ready_us,wall_us,charged_us,completed,shown")?;
        Some(writer)
    } else {
        None
    };
    if paths.len() == 0 {
        return Err(
            "用法：desktop_metrics [--temporal] [--frames 新明细.csv] [--decode-log 解码.csv] <文件.world>...".into(),
        );
    }
    let mut output = io::stdout().lock();
    let paths: Vec<_> = paths.collect();
    // 读不进来的文件留给下面按顺序报错
    let has_async = paths.iter().any(|path| {
        World::load(Path::new(path))
            .is_ok_and(|w| w.scenario.encode_output != EncodeOutput::Blocking)
    });
    let extra = if has_async { ASYNC_HEADER } else { "" };
    writeln!(output, "{HEADER}{extra}")?;
    for path in paths {
        let mut world = World::load(Path::new(&path))?;
        if world.scenario.codec != CodecKind::H264 {
            return Err(format!("{}：只接受真实 H.264 世界", world.scenario.name).into());
        }
        if world.scenario.fps > 1_000_000 {
            return Err("源帧间隔小于仿真时钟精度".into());
        }
        world.scenario.temporal = temporal;
        world.scenario.trace = frames.is_some();
        let outcome = world.run()?;
        if frames.is_some() {
            let (eligible, dispatched) = outcome.forecast_tail_counts;
            writeln!(
                io::stderr(),
                "forecast_eligible={eligible} forecast_tails={dispatched}"
            )?;
        }
        if let Some(writer) = &mut frames {
            write_events(
                writer,
                &world,
                outcome.quality.as_deref().ok_or("缺逐帧观测")?,
            )?;
        }
        if let Some(writer) = &mut decode {
            write_decode(writer, &world, &outcome)?;
        }
        let extra = if has_async {
            async_columns(&outcome)
        } else {
            String::new()
        };
        for row in rows(&world, &outcome) {
            writeln!(output, "{row}{extra}")?;
        }
    }
    if let Some(mut writer) = frames {
        writer.flush()?;
    }
    if let Some(mut writer) = decode {
        writer.flush()?;
    }
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::sim::Link;
    use peerdesk_e2e::{Action, NetworkPlan, Phase, Scenario};

    fn fixture() -> World {
        let mut scenario = Scenario::fixed(
            "test",
            vec![
                Phase {
                    action: Action::Scrolling,
                    frames: 8,
                },
                Phase {
                    action: Action::Idle,
                    frames: 0,
                },
            ],
        );
        scenario.width = 320;
        scenario.height = 240;
        World {
            hash: "abc".into(),
            scenario,
        }
    }

    #[test]
    fn decode_log_preserves_unfinished_work_and_real_charge(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use peerdesk_core::Time;
        use peerdesk_e2e::decode_time::DecodeRecord;
        let world = fixture();
        let mut outcome = world.run()?;
        let mut bytes = Vec::new();
        write_decode(&mut bytes, &world, &outcome)?;
        assert!(bytes.is_empty());
        outcome.decode.records.push(DecodeRecord {
            frame_id: 3,
            enqueued: Time(1),
            started: Time(6),
            ready: Time(106),
            wall_us: 70,
            charged_us: 100,
            completed: false,
            shown: false,
        });
        write_decode(&mut bytes, &world, &outcome)?;
        assert_eq!(bytes, b"abc,3,1,6,106,70,100,false,false\n");
        Ok(())
    }

    #[test]
    fn async_columns_match_their_header() -> Result<(), Box<dyn std::error::Error>> {
        use peerdesk_e2e::encode_time::EncodeTime;
        let columns = |s: &str| s.split(',').count();
        let mut world = fixture();
        let off = async_columns(&world.run()?);
        assert_eq!(columns(&off), columns(ASYNC_HEADER));
        assert!(off.split(',').skip(1).all(|v| v == "NA"));
        world.scenario.encode_time = EncodeTime::Openh264Office { median_us: 26_000 };
        world.scenario.encode_output = EncodeOutput::VtAsync;
        let outcome = world.run()?;
        let on = async_columns(&outcome);
        assert_eq!(columns(&on), columns(ASYNC_HEADER));
        let log = outcome.encode_output.ok_or("没有观测")?;
        assert!(!log.waits.is_empty());
        assert!(on.starts_with(&format!(",{},", log.waits.len())));
        Ok(())
    }

    // 仅用于场景名不含逗号的测试。
    fn field<'a>(row: &'a str, key: &str) -> Result<&'a str, &'static str> {
        assert_eq!(HEADER.split(',').count(), row.split(',').count());
        HEADER
            .split(',')
            .zip(row.split(','))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
            .ok_or("缺列")
    }

    #[test]
    fn display_and_traffic_use_the_same_phase_clock() -> Result<(), Box<dyn std::error::Error>> {
        let world = fixture();
        let outcome = world.run()?;
        let lines = rows(&world, &outcome);
        assert_eq!(lines.len(), 2);
        let first = lines.first().ok_or("缺首行")?;
        let actual = outcome.phases.first().ok_or("缺首阶段")?;
        assert!(actual.frames_shown > 0 && actual.bytes > 0);
        assert_eq!(field(first, "duration_us")?, "266664");
        assert_eq!(
            field(first, "displayed_fps")?.parse::<f64>()?,
            f64::from(actual.frames_shown) * 1e6 / 266664.0
        );
        assert_eq!(
            field(first, "sent_datagram_bps")?.parse::<f64>()?,
            actual.bytes as f64 * 8e6 / 266664.0
        );
        assert_eq!(
            field(first, "first_shown_psnr")?.parse::<f64>()?,
            outcome.first_shown_psnr.ok_or("没首图")?
        );

        // 空阶段不能借用上一阶段的画质样本，也不能用空分布的 0 ms 延迟。
        let idle = lines.last().ok_or("缺末行")?;
        assert_eq!(field(idle, "phase")?, "2");
        assert_eq!(field(idle, "phase_count")?, "2");
        for key in [
            "displayed_fps",
            "sent_datagram_bps",
            "shown_psnr_p10",
            "capture_to_display_p95_ms",
            "end_psnr",
            "sharp_ms",
        ] {
            assert_eq!(field(idle, key)?, "NA", "{key}");
        }
        Ok(())
    }

    #[test]
    fn outage_has_zero_fps_but_no_picture_or_latency() -> Result<(), Box<dyn std::error::Error>> {
        let mut world = fixture();
        world.scenario.network = NetworkPlan::Layout1(vec![(
            0,
            Link {
                up: false,
                ..Link::lan()
            },
        )]);
        let lines = rows(&world, &world.run()?);
        let row = lines.first().ok_or("缺首行")?;
        assert_eq!(field(row, "displayed_fps")?, "0");
        for key in [
            "first_picture_ms",
            "first_shown_psnr",
            "blurry_ms",
            "max_wait_ms",
            "capture_to_display_p50_ms",
            "shown_psnr_p10",
        ] {
            assert_eq!(field(row, key)?, "NA", "{key}");
        }
        Ok(())
    }

    #[test]
    fn escapes_scenario_names() -> Result<(), Box<dyn std::error::Error>> {
        let mut world = fixture();
        world.scenario.name = "a,\"b\"".into();
        let lines = rows(&world, &world.run()?);
        assert!(lines
            .first()
            .ok_or("缺首行")?
            .starts_with("abc,\"a,\"\"b\"\"\","));
        Ok(())
    }
}
