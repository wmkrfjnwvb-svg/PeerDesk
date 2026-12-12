//! desktop_metrics <文件.world>...：按输入顺序输出真实 H.264 仿真的各阶段（从 1 编号）。
//! 在实验组选项之后加 --startup-events 可将首图发送节奏记录到标准错误。
//! 可选 --first-flight=prefix24|cabac24|cabac25|retry24|guard24|wire24|paced24|cold24|stall24|verified 只用于实验，输出追加实验组名。
//! first_picture_ms、first_shown_psnr 和 session_bad 是会话值，各行重复。
//! 码率含数据报头、纠错、重传、探测。时长按仿真时钟，阶段按实际显示、发送时刻计数。
//! PSNR 为亮度 dB，shown 分位按仿真器抽样。NA 表示不适用或未测到。
//! desktop 世界另带 target_fps、quality、usage_mode、sender_fps（模式生效后的配置值）。
//! 没有新显示时仍保留等待和冻结记录，不能用上阶段的画质或空样本的零延迟判达标。

//! --receiver-reports <新文件.csv> 显式回放解码反馈，附表一场仅一行，阶段表不变。

#[path = "desktop_metrics/peer.rs"]
mod peer;

use std::io::{self, Write};
use std::path::Path;

use peerdesk_core::media::FlightPolicy;
use peerdesk_e2e::world::World;
use peerdesk_e2e::{CodecKind, Outcome, Startup};

const HEADER: &str =
    "world_hash,name,seed,codec,width,height,phase,phase_count,action,requested_source_fps,\
source_frames,duration_us,frames_shown,displayed_fps,sent_datagram_bytes,sent_datagram_bps,\
first_picture_ms,first_shown_psnr,sharp_ms,shown_psnr_p10,shown_psnr_p50,end_psnr,blurry_ms,\
capture_to_display_p50_ms,capture_to_display_p95_ms,max_wait_ms,freezes,session_bad";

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

fn experiment(name: &str) -> Result<Startup, &'static str> {
    let (qp, main_cabac) = match name {
        "prefix24" => (24, false),
        "cabac24" | "retry24" | "guard24" | "wire24" | "paced24" | "cold24" | "stall24" => {
            (24, true)
        }
        "cabac25" => (25, true),
        _ => return Err("未知首图实验组"),
    };
    Ok(Startup {
        qp,
        early_feedback: Some(match name {
            "retry24" => FlightPolicy::Reprobe,
            "guard24" => FlightPolicy::Deadline,
            "wire24" => FlightPolicy::Wire,
            "paced24" => FlightPolicy::Paced,
            "cold24" => FlightPolicy::ColdLoss,
            "stall24" => FlightPolicy::Stalled,
            _ => FlightPolicy::Prefix,
        }),
        main_cabac,
    })
}

// verified 只标注同一次正常调用，不可替换成固定 QP 实验，否则会绕过像素回解。
fn override_for(arm: Option<&str>) -> Result<Option<Startup>, &'static str> {
    match arm {
        None => Ok(None),
        Some("verified") if cfg!(feature = "clear-start") => Ok(None),
        Some("verified") => Err("verified 需要启用 peerdesk-e2e/clear-start"),
        Some(name) => experiment(name).map(Some),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paths = std::env::args_os().skip(1).peekable();
    let report = if paths.next_if(|v| v == "--receiver-reports").is_some() {
        Some(paths.next().ok_or("缺少回报文件名")?)
    } else {
        None
    };
    let peer_trace = report.is_some() && paths.next_if(|v| v == "--decoder-events").is_some();
    let arm = paths
        .peek()
        .and_then(|v| v.to_str())
        .and_then(|s| s.strip_prefix("--first-flight="))
        .map(str::to_owned);
    let startup = override_for(arm.as_deref())?;
    if arm.is_some() {
        paths.next();
    }
    let events = paths.next_if(|v| v == "--startup-events").is_some();
    if events && arm.is_none() {
        return Err("只允许对明确指定的首图实验记录节奏".into());
    }
    if paths.peek().is_none() {
        return Err("用法：desktop_metrics <文件.world>...".into());
    }
    if report.is_some() && arm.is_some() {
        return Err("解码反馈与首图实验需要分别运行".into());
    }
    let mut feedback = report.map(std::fs::File::create_new).transpose()?;
    if let Some(log) = &mut feedback {
        writeln!(log, "{}", peer::HEADER)?;
    }
    let mut output = io::stdout().lock();
    let mut desktop = None;
    for path in paths {
        let mut world = World::load(Path::new(&path))?;
        if events || peer_trace {
            world.scenario.trace = true;
        }
        if world.scenario.codec != CodecKind::H264 {
            return Err(format!("{}：只接受真实 H.264 世界", world.scenario.name).into());
        }
        if world.scenario.fps > 1_000_000 {
            return Err("源帧间隔小于仿真时钟精度".into());
        }
        let s = &world.scenario;
        let settings = s.target.settings(s.policy)?;
        let explicit = settings.is_some();
        match desktop {
            Some(first) if first != explicit => {
                return Err("请分开导出历史世界和桌面档位世界".into())
            }
            Some(_) => {}
            None => {
                let keys = if explicit {
                    ",target_fps,quality,usage_mode,sender_fps"
                } else {
                    ""
                };
                let arm_key = if arm.is_some() { ",first_flight" } else { "" };
                writeln!(output, "{HEADER}{keys}{arm_key}")?;
                desktop = Some(explicit);
            }
        }
        let suffix = settings.map_or_else(String::new, |[target, quality, mode]| {
            format!(",{target},{quality},{mode},{}", s.sender_fps())
        });
        let outcome = match startup {
            Some(setting) => world.run_startup(setting)?,
            None => match &mut feedback {
                Some(log) => peer::record(&world, log)?,
                None => world.run()?,
            },
        };
        if peer_trace {
            for event in outcome.trace.iter().filter(|s| {
                s.contains("解码积压") || s.contains("解码核对") || s.contains("解码反馈过期")
            }) {
                writeln!(io::stderr().lock(), "{} {}", world.hash, event)?;
            }
        }
        if events {
            for event in outcome
                .trace
                .iter()
                .filter(|line| line.contains("首图探测"))
            {
                writeln!(io::stderr().lock(), "{} {}", s.name, event)?;
            }
        }
        let label = arm.as_ref().map_or_else(String::new, |s| format!(",{s}"));
        for row in rows(&world, &outcome) {
            writeln!(output, "{row}{suffix}{label}")?;
        }
    }
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::sim::Link;
    use peerdesk_e2e::{Action, NetworkPlan, Phase, Scenario};

    #[test]
    fn experiment_names_cannot_silently_select_a_different_arm() -> Result<(), &'static str> {
        assert!(override_for(None)?.is_none());
        assert!(override_for(Some("wire24"))?.is_some());
        if cfg!(feature = "clear-start") {
            assert!(override_for(Some("verified"))?.is_none());
        } else {
            assert!(override_for(Some("verified")).is_err());
        }
        assert!(experiment("").is_err());
        assert!(experiment("cabac26").is_err());
        assert_eq!(
            experiment("retry24")?.early_feedback,
            Some(FlightPolicy::Reprobe)
        );
        assert_eq!(
            experiment("wire24")?.early_feedback,
            Some(FlightPolicy::Wire)
        );
        let base = experiment("prefix24")?;
        assert!(
            base.early_feedback == Some(FlightPolicy::Prefix) && !base.main_cabac && base.qp == 24
        );
        for (name, qp) in [("cabac24", 24), ("cabac25", 25)] {
            let s = experiment(name)?;
            assert!(s.early_feedback == Some(FlightPolicy::Prefix) && s.main_cabac && s.qp == qp);
        }
        Ok(())
    }

    #[test]
    fn reverse_log_bills_one_session_and_preserves_phase_count(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut input = fixture();
        let mut log = Vec::new();
        assert!(peer::record(&input, &mut log).is_err());
        assert!(log.is_empty());
        input.scenario.decode_time =
            peerdesk_e2e::decode_time::DecodeTime::model(20_000).ok_or("invalid service")?;
        let result = peer::record(&input, &mut log)?;
        assert_eq!(rows(&input, &result).len(), 2);
        let text = std::str::from_utf8(&log)?;
        assert_eq!(text.lines().count(), 1);
        let mut fields = text.trim_end().split(',');
        assert_eq!(fields.next(), Some("abc"));
        let data = fields.map(str::parse).collect::<Result<Vec<u64>, _>>()?;
        let [offered, completed, pending, _, reverse, extra, reports, accepted, ignored, rejected] =
            data[..]
        else {
            return Err("回报字段不完整".into());
        };
        assert_eq!(peer::HEADER.split(',').count(), data.len() + 1);
        assert_eq!(offered, completed + pending);
        assert!(completed > 0 && reports > 0 && reports <= completed);
        assert_eq!(result.flow.feedback_bytes, reverse);
        assert!(extra > 0 && extra < reverse);
        assert!(accepted > 0 && accepted + ignored + rejected <= reports);
        Ok(())
    }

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
