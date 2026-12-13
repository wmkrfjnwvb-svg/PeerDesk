//! 诊断用：跑一个世界文件，打开事件记录，把会话的时间线写出来，供两个版本对着看（为什么这里冻结了）。
//!
//! 用法：`cargo run --release -p peerdesk-e2e --example trace -- <世界文件> <输出目录> [--preview-idr|--retry-window|--short-first] [--packets]`
//!
//! 输出目录里：
//! - `--packets` 另写 `datagrams.csv`、`feedback.csv`，供核对媒体包与协议反馈；
//! - `frames.csv`：真实 H.264 各帧的编码、发送、结算与呈现（微秒）；
//! - `trace.txt`：事件（降码率、状态切换、探测、冻结……），每行带仿真时刻；
//! - `features.csv`：每份反馈一行（码率、排队、送达速率、状态，以及仿真知道的真实容量和真实排队）；
//! - `phases.txt`：每个阶段的开始时刻、操作、冻结次数、最长等待。
//!
//! 默认只读，和批量运行器同一世界、同一策略的指纹相同。显式选项切换首图实验。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use peerdesk_e2e::world::World;
use peerdesk_e2e::{fingerprint, Bootstrap, FeatureRow};

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::File::create(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}：{e}", path.display()))
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let packets = args.len() > 2 && args.last().is_some_and(|v| v == "--packets");
    if packets {
        args.pop();
    }
    let usage = || {
        let _ = writeln!(
            std::io::stderr(),
            "用法：trace <世界文件> <输出目录> [--preview-idr|--retry-window|--short-first] [--packets]"
        );
        ExitCode::from(2)
    };
    let (Some(world), Some(out)) = (args.first(), args.get(1)) else {
        return usage();
    };
    let bootstrap = if let Some(flag) = args.get(2) {
        let Some(mode) = Bootstrap::from_flag(flag).filter(|_| args.len() == 3) else {
            return usage();
        };
        mode
    } else {
        Bootstrap::Off
    };
    match run(Path::new(world), &PathBuf::from(out), bootstrap, packets) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(std::io::stderr(), "{e}");
            ExitCode::FAILURE
        }
    }
}

fn run(world: &Path, out: &Path, bootstrap: Bootstrap, packets: bool) -> Result<(), String> {
    let mut w = World::load(world).map_err(|e| e.to_string())?;
    w.scenario.trace = true;
    w.scenario.trace_packets = packets;
    w.scenario.bootstrap = bootstrap;
    // 和批量运行器一样：PEERDESK_ESTIMATOR 设了就换估计器；旧名字明确报错
    if let Ok(n) = std::env::var("PEERDESK_ESTIMATOR") {
        w.scenario.estimator = peerdesk_core::estimator::EstimatorKind::parse(&n)
            .map_err(|e| format!("PEERDESK_ESTIMATOR：{e}"))?;
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let o = peerdesk_e2e::run(&w.scenario).map_err(|e| e.to_string())?;
    if let Some(path) = &o.frame_path {
        if let Some(trace) = &path.packets {
            let create = |name| {
                std::fs::File::create(out.join(name))
                    .map(std::io::BufWriter::new)
                    .map_err(|e| e.to_string())
            };
            trace
                .write_video(create("datagrams.csv")?)
                .map_err(|e| e.to_string())?;
            trace
                .write_feedback(create("feedback.csv")?)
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
