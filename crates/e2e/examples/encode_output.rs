//! encode_output [--median-us 26000] [--seeds 1] <文件.world>...：同一个世界跑四遍，对照编码成品的交回方式。
//! - `file`：世界文件原样；
//! - `blocking`：编码耗时换成给定中位，阻塞到编完；
//! - `vt-async`：同样的耗时抽样，按 VideoToolbox 回调唤醒取成品（见 `peerdesk_e2e::encode_output`）；
//! - `vt-async/collect-first`：再加上有新变化在等时先取回成品。
//!
//! `--seeds N` 从世界自己的种子起连跑 N 个，所有样本合在一起统计，计数相加。每遍按操作分行，另有合计一行 `all`。单位 µs，没有样本为 NA。
//! `change_*` 是源画面变化到包含它的画面显示出来（按变化时刻归到阶段，第一幅画面不算；连续变化只从第一次还没显示的算起）；
//! `ready_*`、`taken_*` 是提交到就绪、就绪到取走（按提交时刻归到阶段）。
//! `shown`、`bytes` 是这些阶段显示的帧数和发出的数据报字节；`psnr_*` 是各阶段显示画面亮度 PSNR 分位按显示帧数加权的平均（dB），
//! `end_psnr` 是各阶段末的平均，`blurry_ms` 是发糊时间合计。
//! 两遍的帧数不同，抽到的耗时也就不是逐帧配对的。

use std::io::Write;
use std::path::Path;

use peerdesk_e2e::encode_output::{EncodeOutput, Spread};
use peerdesk_e2e::world::World;
use peerdesk_e2e::{run, Action, Outcome, Scenario};

/// 某个时刻属于哪种操作。
fn action_at(s: &Scenario, at_us: u64) -> Option<Action> {
    let interval = 1_000_000 / u64::from(s.fps.max(1));
    let mut end = 0u64;
    s.phases.iter().find_map(|p| {
        end = end.saturating_add(u64::from(p.frames).saturating_mul(interval));
        (at_us < end).then_some(p.action)
    })
}

fn columns(s: Option<Spread>) -> String {
    s.map_or_else(
        || "0,NA,NA,NA,NA".into(),
        |s| {
            format!(
                "{},{:.0},{},{},{}",
                s.count, s.mean_us, s.p50_us, s.p95_us, s.max_us
            )
        },
    )
}

/// 一遍里的一次运行。
struct Trial {
    scenario: Scenario,
    outcome: Outcome,
}

/// 某种操作（`None` 是全部）的一行。
fn row(trials: &[Trial], mode: &str, name: &str, only: Option<Action>) -> String {
    let keep = |a: Option<Action>| only.is_none() || a == only;
    let (mut change, mut ready, mut taken) = (Vec::new(), Vec::new(), Vec::new());
    let (mut shown, mut bytes, mut blurry) = (0u32, 0u64, 0.0);
    let (mut p10, mut p50, mut weight) = (0.0, 0.0, 0.0);
    let mut ends = Vec::new();
    let (mut frames, mut freezes, mut empty, mut earlier) = (0u32, 0u32, 0u32, 0u32);
    for t in trials {
        let (s, o) = (&t.scenario, &t.outcome);
        for (end, wait) in o.waits_end_us.iter().zip(&o.waits_us) {
            if keep(action_at(s, end.saturating_sub(*wait))) {
                change.push(*wait);
            }
        }
        for w in o.encode_output.iter().flat_map(|l| &l.waits) {
            if keep(action_at(s, w.submitted_us)) {
                ready.push(w.submit_to_ready_us);
                taken.push(w.ready_to_taken_us);
            }
        }
        for p in o.phases.iter().filter(|p| keep(Some(p.action))) {
            shown += p.frames_shown;
            bytes += p.bytes;
            if p.blurry_ms.is_finite() {
                blurry += p.blurry_ms;
            }
            if p.end_psnr.is_finite() {
                ends.push(p.end_psnr);
            }
            if p.frames_shown > 0 && p.shown_psnr_p10.is_finite() {
                let n = f64::from(p.frames_shown);
                p10 += p.shown_psnr_p10 * n;
                p50 += p.shown_psnr_p50 * n;
                weight += n;
            }
        }
        frames += o.frames;
        freezes += o.freezes;
        if let Some(l) = &o.encode_output {
            empty += l.empty_jobs;
            earlier += l.earlier_outputs;
        }
    }
    let ratio = |sum: f64, n: f64| {
        if n > 0.0 {
            format!("{:.2}", sum / n)
        } else {
            "NA".into()
        }
    };
    let world = trials.first().map_or("", |t| &t.scenario.name);
    format!(
        "\"{}\",{mode},{name},{},{},{},{shown},{bytes},{},{},{},{blurry:.0},{frames},{freezes},{empty},{earlier}",
        world.replace('"', "\"\""),
        columns(Spread::of(change)),
        columns(Spread::of(ready)),
        columns(Spread::of(taken)),
        ratio(p10, weight),
        ratio(p50, weight),
        ratio(ends.iter().sum(), ends.len() as f64),
    )
}

/// 一遍的各行：每种出现过的操作，最后是合计。
fn rows(trials: &[Trial], mode: &str) -> Vec<String> {
    let used = |a: Action| {
        trials
            .iter()
            .any(|t| t.scenario.phases.iter().any(|p| p.action == a))
    };
    Action::ALL
        .iter()
        .filter(|(_, a)| used(*a))
        .map(|(name, a)| (*name, Some(*a)))
        .chain([("all", None)])
        .map(|(name, only)| row(trials, mode, name, only))
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).peekable();
    let (mut median_us, mut seeds) = (26_000, 1);
    while let Some(name) = args.next_if(|a| a.to_str().is_some_and(|a| a.starts_with("--"))) {
        let value = args
            .next()
            .and_then(|v| v.to_str()?.parse::<u32>().ok())
            .ok_or("选项后面要一个整数")?;
        match name.to_str() {
            Some("--median-us") => median_us = value,
            Some("--seeds") => seeds = value.max(1),
            Some(_) | None => return Err("只有 --median-us 和 --seeds 两个选项".into()),
        }
    }
    if args.len() == 0 {
        return Err("用法：encode_output [--median-us 26000] [--seeds 1] <文件.world>...".into());
    }
    let mut out = std::io::stdout().lock();
    let group = |n: &str| {
        ["count", "mean", "p50", "p95", "max"]
            .map(|k| format!("{n}_{k}"))
            .join(",")
    };
    writeln!(
        out,
        "world,mode,action,{},{},{},shown,bytes,psnr_p10,psnr_p50,end_psnr,blurry_ms,session_frames,session_freezes,session_empty_jobs,session_earlier_outputs",
        group("change"),
        group("ready"),
        group("taken")
    )?;
    for path in args {
        let file = World::load(Path::new(&path))?.scenario;
        for (mode, output) in [
            ("file", None),
            ("blocking", Some(EncodeOutput::Blocking)),
            ("vt-async", Some(EncodeOutput::VtAsync)),
            (
                "vt-async/collect-first",
                Some(EncodeOutput::VtAsyncCollectFirst),
            ),
        ] {
            let mut trials = Vec::new();
            for i in 0..u64::from(seeds) {
                let mut scenario = file.clone();
                scenario.seed = file.seed.saturating_add(i);
                if let Some(output) = output {
                    scenario.encode_time = file.encode_time.with_median(median_us);
                    scenario.encode_output = output;
                }
                let outcome = run(&scenario)?;
                trials.push(Trial { scenario, outcome });
            }
            for row in rows(&trials, mode) {
                writeln!(out, "{row}")?;
            }
        }
    }
    Ok(())
}
