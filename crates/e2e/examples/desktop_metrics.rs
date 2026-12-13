//! desktop_metrics <文件.world>...：按输入顺序输出真实 H.264 仿真的各阶段（从 1 编号）。
//! --until-first 只观察到首次呈现或场景结束，输出单独的错误计数与停止时刻，不能代替整场。
//! 在实验组选项之后加 --startup-events 可将首图发送节奏记录到标准错误。
//! 可选 --first-flight=prefix24|cabac24|cabac25|retry24|guard24|wire24|paced24|cold24|stall24|verified 只用于实验，输出追加实验组名。
//! first_picture_ms、first_shown_psnr 和 session_bad 是会话值，各行重复。
//! 码率含数据报头、纠错、重传、探测。时长按仿真时钟，阶段按实际显示、发送时刻计数。
//! PSNR 为亮度 dB，shown 分位按仿真器抽样。NA 表示不适用或未测到。
//! desktop 世界另带 target_fps、quality、usage_mode、sender_fps（模式生效后的配置值）。
//! 没有新显示时仍保留等待和冻结记录，不能用上阶段的画质或空样本的零延迟判达标。

use std::io::{self, Write};
use std::path::Path;

use peerdesk_core::media::FlightPolicy;
use peerdesk_e2e::world::World;
use peerdesk_e2e::{CodecKind, FirstVisible, LayerMode, Outcome, Startup};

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
        "fresh-progress" | "bounded-progress" | "calibrated-wide" | "calibrated-rows"
        | "short-progress" | "arrival-progress" | "short-rows" | "arrival-rows"
        | "arrival-ramp" | "verified-ramp" | "verified-layer" => (30, true),
        "arrival28" => (28, true),
        "carry25" => (25, true),
        "carry27" => (27, true),
        "carry28" => (28, true),
        "carry29" => (29, true),
        "palette25" => (25, true),
        "palette27" => (27, true),
        "palette28" => (28, true),
        "palette29" => (29, true),
        _ => return Err("未知首图实验组"),
    };
    Ok(Startup {
        qp,
        early_feedback: Some(match name {
            "arrival-rows" | "arrival-ramp" | "arrival28" => FlightPolicy::ArrivalClock,
            "short-rows" => FlightPolicy::ShortTrain,
            "short-progress" => FlightPolicy::ShortProgress,
            "calibrated-rows" => FlightPolicy::Calibrated,
            "calibrated-wide" => FlightPolicy::CalibratedWide,
            "bounded-progress" => FlightPolicy::BoundedProgress,
            "fresh-progress" => FlightPolicy::FreshProgress,
            "arrival-progress" => FlightPolicy::ArrivalProgress,
            "retry24" => FlightPolicy::Reprobe,
            "guard24" => FlightPolicy::Deadline,
            "wire24" => FlightPolicy::Wire,
            "paced24" => FlightPolicy::Paced,
            "cold24" => FlightPolicy::ColdLoss,
            "stall24" => FlightPolicy::Stalled,
            "verified-ramp" | "verified-layer" | "carry25" | "carry27" | "carry28" | "carry29"
            | "palette25" | "palette27" | "palette28" | "palette29" => FlightPolicy::Windowed,
            _ => FlightPolicy::Prefix,
        }),
        main_cabac,
        layer: match name {
            "verified-layer" => LayerMode::Checked,
            "arrival-ramp" | "verified-ramp" => LayerMode::CheckedRamp,
            "fresh-progress" | "bounded-progress" | "calibrated-wide" | "calibrated-rows"
            | "short-progress" | "arrival-progress" | "short-rows" | "arrival-rows" => {
                LayerMode::CheckedRows
            }
            "arrival28" => LayerMode::Continuous,
            _ if name.starts_with("carry") => LayerMode::Continuous,
            _ if name.starts_with("palette") => LayerMode::First,
            _ => LayerMode::Off,
        },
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

// 一行一个世界，不能把缺少首次显示当作 0 ms 或用后一幅图代替。
const FIRST_HEADER: &str = "world_hash,name,seed,codec,width,height,frame_id,captured_us,displayed_us,last_change_us,capture_psnr,current_psnr,session_bad";

const PREFIX_HEADER: &str = "world_hash,name,seed,codec,width,height,frame_id,captured_us,displayed_us,last_change_us,capture_psnr,current_psnr,prefix_bad,until_us";

fn first_display_row(world: &World, outcome: &Outcome) -> String {
    display_evidence(world, outcome.first_visible, outcome.bad)
}

fn display_evidence(world: &World, visible: Option<FirstVisible>, bad: u32) -> String {
    let s = &world.scenario;
    let name = s.name.replace('"', "\"\"");
    let sample = visible.map_or_else(
        || String::from("NA,NA,NA,NA,NA,NA"),
        |p| {
            format!(
                "{},{},{},{},{},{}",
                p.frame_id,
                p.captured_us,
                p.displayed_us,
                p.last_change_us,
                p.capture_psnr,
                p.current_psnr
            )
        },
    );
    format!(
        "{},\"{name}\",{},{},{},{},{sample},{}",
        world.hash,
        s.seed,
        s.codec.name(),
        s.width,
        s.height,
        bad
    )
}

fn startup_events(name: &str, trace: &[String]) -> io::Result<()> {
    let mut log = io::stderr().lock();
    for event in trace
        .iter()
        .filter(|line| line.contains("首图探测") || line.contains("首图网络入口"))
    {
        writeln!(log, "{name} {event}")?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut paths = std::env::args_os().skip(1).peekable();
    let arm = paths
        .peek()
        .and_then(|v| v.to_str())
        .and_then(|s| s.strip_prefix("--first-flight="))
        .map(str::to_owned);
    // 保留完整实验名写入 CSV，避免将两个序列化模型识别为相同实验。
    let integrated = arm.as_deref().and_then(|a| a.strip_prefix("fluid-"));
    let startup = override_for(integrated.or(arm.as_deref()))?;
    if integrated.is_some() && startup.is_none() {
        return Err("逐段积分只接受显式首图实验".into());
    }
    if arm.is_some() {
        paths.next();
    }
    let events = paths.next_if(|v| v == "--startup-events").is_some();
    let first_only = paths.next_if(|v| v == "--first-visible").is_some();
    let prefix = paths.next_if(|v| v == "--until-first").is_some();
    if prefix && (first_only || integrated.is_some() || startup.is_none()) {
        return Err("快速诊断须单独指定布局一的首图实验，不能与整场输出或容量积分混用".into());
    }
    if events && arm.is_none() {
        return Err("只允许对明确指定的首图实验记录节奏".into());
    }
    if paths.peek().is_none() {
        return Err("用法：desktop_metrics <文件.world>...".into());
    }
    let mut output = io::stdout().lock();
    let mut desktop = None;
    for path in paths {
        let mut world = World::load(Path::new(&path))?;
        if events {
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
                let heading = if prefix {
                    PREFIX_HEADER
                } else if first_only {
                    FIRST_HEADER
                } else {
                    HEADER
                };
                writeln!(output, "{heading}{keys}{arm_key}")?;
                desktop = Some(explicit);
            }
        }
        let suffix = settings.map_or_else(String::new, |[target, quality, mode]| {
            format!(",{target},{quality},{mode},{}", s.sender_fps())
        });
        let label = arm.as_ref().map_or_else(String::new, |s| format!(",{s}"));
        if prefix {
            let observed = world.startup_prefix(startup.ok_or("快速诊断缺少实验设置")?)?;
            if events {
                startup_events(&s.name, &observed.trace)?;
            }
            let sample = display_evidence(&world, observed.visible, observed.bad);
            writeln!(output, "{sample},{}{suffix}{label}", observed.until_us)?;
            continue;
        }
        let outcome = match startup {
            Some(setting) => world.run_startup_model(setting, integrated.is_some())?,
            None => world.run()?,
        };
        if events {
            startup_events(&s.name, &outcome.trace)?;
        }
        if first_only {
            writeln!(
                output,
                "{}{suffix}{label}",
                first_display_row(&world, &outcome)
            )?;
            continue;
        }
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
    fn first_visible_pairs_original_with_the_current_desktop(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut world = fixture();
        world.scenario.trace = true;
        world.scenario.phases = vec![
            Phase {
                action: Action::Idle,
                frames: 1,
            },
            Phase {
                action: Action::Scrolling,
                frames: 29,
            },
        ];
        world.scenario.network = NetworkPlan::Layout1(vec![(
            0,
            Link {
                delay_us: 140_000,
                ..Link::lan()
            },
        )]);
        let outcome = world.run_startup_model(experiment("arrival-rows")?, false)?;
        let first = outcome.first_visible.ok_or("未记录首次呈现")?;
        let prefix = world.startup_prefix(experiment("arrival-rows")?)?;
        assert_eq!(prefix.until_us, first.displayed_us);
        assert_eq!(prefix.visible, outcome.first_visible);
        assert_eq!(prefix.bad, 0);
        assert!(prefix.trace.iter().any(|e| e.contains("首图网络入口")));
        assert!(first.current_psnr < first.capture_psnr);
        let row = first_display_row(&world, &outcome);
        assert_eq!(row.split(',').count(), FIRST_HEADER.split(',').count());
        assert!(row.ends_with(&format!(",{},{},0", first.capture_psnr, first.current_psnr)));
        assert!(first.capture_psnr >= 38.0);
        assert_eq!(Some(first.capture_psnr), outcome.first_shown_psnr);
        assert_eq!(first.captured_us, 0);
        assert!(first.displayed_us >= 140_000);
        assert!(first.displayed_us >= first.last_change_us);
        assert!(first.last_change_us > first.captured_us);
        assert!(outcome.bad == 0);
        Ok(())
    }

    #[test]
    fn first_visible_is_absent_when_there_is_no_display() -> Result<(), Box<dyn std::error::Error>>
    {
        let mut world = fixture();
        world.scenario.network = NetworkPlan::Layout1(vec![(
            0,
            Link {
                up: false,
                ..Link::lan()
            },
        )]);
        let outage = world.run()?;
        assert!(outage.first_visible.is_none());
        let prefix = world.startup_prefix(experiment("short-progress")?)?;
        assert!(prefix.visible.is_none());
        assert_eq!(
            prefix.until_us,
            8 * (1_000_000 / u64::from(world.scenario.fps))
        );
        assert!(first_display_row(&world, &outage).ends_with(",NA,NA,NA,NA,NA,NA,0"));
        Ok(())
    }

    #[test]
    fn prefix_requires_the_original_h264_network_and_valid_encoder_parameters(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut world = fixture();
        let mut startup = experiment("arrival-progress")?;
        let full = world.run_startup(startup)?;
        assert_eq!(world.startup_prefix(startup)?.visible, full.first_visible);
        world.scenario.network = world.scenario.network.to_layout2(false);
        assert!(world.startup_prefix(startup).is_err());
        startup.qp = u8::MAX;
        assert!(fixture().startup_prefix(startup).is_err());
        Ok(())
    }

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
        let rows = experiment("arrival-rows")?;
        assert_eq!(rows.layer, LayerMode::CheckedRows);
        assert_eq!(rows.early_feedback, Some(FlightPolicy::ArrivalClock));
        assert!(rows.main_cabac && rows.qp == 30);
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
