//! 诊断用：跑一个世界文件，打开事件记录，把会话的时间线写出来，供两个版本对着看（为什么这里冻结了）。
//!
//! 用法：`cargo run --release -p peerdesk-e2e --example trace -- [--temporal] [--departures] [--encode] [--withhold-confirmations] <世界文件> <输出目录>`
//!
//! `--withhold-confirmations` 仅作机制对照。收发和计费照常，只在回报抵达后，
//! 跳过额外确认的控制处理。withheld.csv 单列实到时刻，未处理不代表丢失。
//!
//! 输出目录里：
//! - `frames.csv`：真实 H.264 各帧的编码、发送、结算与呈现（微秒）；
//! - `--departures` 在 H.264 另写出开编机会 opportunities.csv、逐包交网 pacing.csv、接收到达 arrivals.csv、回程 feedback.csv、容量测量 measures.csv 与调试事件 debug.csv，另记阶段末采集及实显对照 freshness.csv。
//! - `encode.log`：仅 `--encode`，真实软件 H.264 各任务的预算、QP、重编和细化判断；
//! - `trace.txt`：事件（降码率、状态切换、探测、冻结……），每行带仿真时刻；
//! - `features.csv`：每份反馈一行（码率、排队、送达速率、状态，以及仿真知道的真实容量和真实排队）；
//! - `phases.txt`：每个阶段的开始时刻、操作、冻结次数、最长等待。
//!
//! 只读，不改会话：和批量运行器跑同一个世界，结果逐字节相同（指纹一样）。

#[path = "trace/network.rs"]
mod network;

use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use peerdesk_e2e::world::World;
use peerdesk_e2e::{fingerprint, FeatureRow};

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::File::create(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}：{e}", path.display()))
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    temporal: bool,
    departures: bool,
    encode: bool,
    withhold: bool,
    network: bool,
    slow: bool,
}

fn inputs(args: &[String]) -> Option<(&Path, &Path, Options)> {
    let [flags @ .., world, out] = args else {
        return None;
    };
    if world.starts_with("--") || out.starts_with("--") {
        return None;
    }
    let mut opts = Options::default();
    for flag in flags {
        match flag.as_str() {
            "--network" if !opts.network => opts.network = true,
            "--slow" if !opts.slow => opts.slow = true,
            "--temporal" if !opts.temporal => opts.temporal = true,
            "--departures" if !opts.departures => opts.departures = true,
            "--encode" if !opts.encode => opts.encode = true,
            "--withhold-confirmations" if !opts.withhold => opts.withhold = true,
            _ => return None,
        }
    }
    opts.network |= opts.slow;
    opts.encode |= opts.network;
    opts.departures |= opts.network;
    if opts.withhold && !(opts.temporal && opts.departures) {
        return None;
    }
    Some((Path::new(world), Path::new(out), opts))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((world, out, opts)) = inputs(&args) else {
        let _ = writeln!(
            std::io::stderr(),
            "用法：trace [--network] [--slow] [--temporal] [--departures] [--encode] [--withhold-confirmations] <世界文件> <输出目录>"
        );
        return ExitCode::from(2);
    };
    match run(world, out, opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(world: &Path, out: &Path, opts: Options) -> Result<(), String> {
    let mut w = World::load(world).map_err(|e| e.to_string())?;
    if opts.encode && w.scenario.codec != peerdesk_e2e::CodecKind::H264 {
        return Err("--encode 只适用于真实软件 H.264 世界".into());
    }
    if opts.withhold && w.scenario.codec != peerdesk_e2e::CodecKind::H264 {
        return Err("额外确认的机制对照只适用于真实软件 H.264 世界".into());
    }
    w.scenario.withhold_confirmations = opts.withhold;
    w.scenario.trace = true;
    w.scenario.temporal = opts.temporal;
    w.scenario.trace_departures = opts.departures;
    // 和批量运行器一样：PEERDESK_ESTIMATOR 设了就换估计器；旧名字明确报错
    if let Ok(n) = std::env::var("PEERDESK_ESTIMATOR") {
        w.scenario.estimator = peerdesk_core::estimator::EstimatorKind::parse(&n)
            .map_err(|e| format!("PEERDESK_ESTIMATOR：{e}"))?;
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let run = || peerdesk_e2e::run(&w.scenario).map_err(|e| e.to_string());
    let run = || {
        if opts.network {
            network::capture(&out.join("network.csv"), &w.hash, opts.slow, run)
        } else {
            run()
        }
    };
    let o = if opts.encode {
        let (result, log) = peerdesk_media::with_h264_encode_log(run);
        write(&out.join("encode.log"), &log)?;
        result?
    } else {
        run()?
    };
    if let Some(path) = &o.frame_path {
        if let Some(log) = &path.departures {
            let file =
                std::fs::File::create(out.join("freshness.csv")).map_err(|e| e.to_string())?;
            log.freshness
                .write(std::io::BufWriter::new(file))
                .map_err(|e| e.to_string())?;
            if opts.withhold {
                let file =
                    std::fs::File::create(out.join("withheld.csv")).map_err(|e| e.to_string())?;
                log.receipts
                    .write_withheld(std::io::BufWriter::new(file))
                    .map_err(|e| e.to_string())?;
            }
            let file = std::fs::File::create(out.join("debug.csv")).map_err(|e| e.to_string())?;
            log.debug
                .write(std::io::BufWriter::new(file))
                .map_err(|e| e.to_string())?;
            let file =
                std::fs::File::create(out.join("opportunities.csv")).map_err(|e| e.to_string())?;
            log.write_opportunities(std::io::BufWriter::new(file))
                .map_err(|e| e.to_string())?;
            let file =
                std::fs::File::create(out.join("arrivals.csv")).map_err(|e| e.to_string())?;
            log.write_arrivals(std::io::BufWriter::new(file))
                .map_err(|e| e.to_string())?;
            let file =
                std::fs::File::create(out.join("feedback.csv")).map_err(|e| e.to_string())?;
            log.receipts
                .write_feedback(std::io::BufWriter::new(file))
                .map_err(|e| e.to_string())?;
            let file =
                std::fs::File::create(out.join("measures.csv")).map_err(|e| e.to_string())?;
            log.write_measures(std::io::BufWriter::new(file))
                .map_err(|e| e.to_string())?;
            let file = std::fs::File::create(out.join("pacing.csv")).map_err(|e| e.to_string())?;
            log.write(std::io::BufWriter::new(file))
                .map_err(|e| e.to_string())?;
        }
        let file = std::fs::File::create(out.join("frames.csv")).map_err(|e| e.to_string())?;
        path.write(std::io::BufWriter::new(file))
            .map_err(|e| e.to_string())?;
    }
    write(&out.join("trace.txt"), &(o.trace.join("\n") + "\n"))?;
    let mut csv = String::from(FeatureRow::HEADER);
    csv.push('\n');
    for f in &o.features {
        csv.push_str(&f.csv());
        csv.push('\n');
    }
    write(&out.join("features.csv"), &csv)?;
    let interval_us = 1_000_000 / u64::from(w.scenario.fps.max(1));
    let mut start_us = 0u64;
    let mut phases = String::from("开始ms\t操作\t冻结\t最长等待ms\t千比特每秒\n");
    for (p, r) in w.scenario.phases.iter().zip(&o.phases) {
        phases.push_str(&format!(
            "{}\t{:?}\t{}\t{:.0}\t{}\n",
            start_us / 1000,
            r.action,
            r.freezes,
            r.max_wait_ms,
            r.kbps
        ));
        start_us = start_us.saturating_add(u64::from(p.frames).saturating_mul(interval_us));
    }
    phases.push_str(&format!(
        "合计冻结 {}，最长等待 {:.0} ms，指纹 {:016x}\n",
        o.freezes,
        o.max_wait_ms,
        fingerprint(&o)
    ));
    write(&out.join("phases.txt"), &phases)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_includes_every_diagnostic_without_enabling_an_algorithm() {
        let args = ["--slow", "x.world", "out"].map(String::from);
        let (_, _, opts) = inputs(&args).unwrap();
        assert!(opts.slow && opts.network && opts.departures && opts.encode);
        assert!(!opts.temporal && !opts.withhold);
        let args = ["--network", "--network", "x.world", "out"].map(String::from);
        assert!(inputs(&args).is_none());
    }

    #[test]
    fn encode_is_opt_in_and_can_join_the_other_logs() {
        let args = ["--encode", "--departures", "--temporal", "a.world", "out"].map(String::from);
        let (_, _, opts) = inputs(&args).unwrap();
        assert!(opts.departures && opts.temporal && opts.encode);
        let twice = ["--encode", "--encode", "a.world", "out"].map(String::from);
        assert!(inputs(&twice).is_none());
        let just = ["--encode", "a.world", "out"].map(String::from);
        let (_, _, opts) = inputs(&just).unwrap();
        assert!(!opts.departures && !opts.temporal && opts.encode);
    }

    #[test]
    fn withholding_confirmation_requires_both_temporal_and_packet_logs() {
        let parse = |flags: &[&str]| {
            let mut args: Vec<String> = flags.iter().map(ToString::to_string).collect();
            args.extend(["x.world".to_owned(), "out".to_owned()]);
            inputs(&args).is_some()
        };
        let hold = "--withhold-confirmations";
        assert!(!parse(&[hold, "--departures"]));
        assert!(!parse(&["--temporal", hold]));
        assert!(!parse(&["--temporal", hold, "--departures", hold]));
        assert!(parse(&[hold, "--temporal", "--departures"]));
    }

    #[test]
    fn departures_are_independent_of_temporal_and_duplicates_are_invalid() {
        let args = ["--departures", "a.world", "out"].map(String::from);
        let (_, _, opts) = inputs(&args).unwrap();
        assert!(opts.departures && !opts.temporal);
        let both = ["--departures", "--temporal", "a.world", "out"].map(String::from);
        let (_, _, opts) = inputs(&both).unwrap();
        assert!(opts.departures && opts.temporal);
        let twice = ["--departures", "--departures", "a.world", "out"].map(String::from);
        assert!(inputs(&twice).is_none());
    }

    #[test]
    fn temporal_is_explicit_and_never_takes_the_place_of_a_world() {
        let plain = ["a.world", "out"].map(String::from);
        let temporal = ["--temporal", "a.world", "out"].map(String::from);
        let (world, out, enabled) = inputs(&plain).unwrap();
        assert_eq!(enabled, Options::default());
        assert_eq!(
            inputs(&temporal),
            Some((
                world,
                out,
                Options {
                    temporal: true,
                    ..Options::default()
                }
            ))
        );
        assert!(inputs(&["--temporal".into(), "out".into()]).is_none());
        assert!(inputs(&["other".into(), "world".into(), "out".into()]).is_none());
    }
}
