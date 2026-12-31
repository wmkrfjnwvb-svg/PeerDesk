//! encode_output [--median-us 26000] <文件.world>...：同一个世界跑三遍，对照编码成品的交回方式。
//! - `file`：世界文件原样；
//! - `blocking`：编码耗时换成给定中位，阻塞到编完；
//! - `vt-async`：同样的耗时抽样，按 VideoToolbox 回调唤醒取成品（见 `peerdesk_e2e::encode_output`）。
//!
//! 每遍按操作分行，另有合计一行 `all`。单位 µs，没有样本为 NA。
//! `change_*` 是源画面变化到包含它的画面显示出来（按变化时刻归到阶段，第一幅画面不算；连续变化只从第一次还没显示的算起）；
//! `ready_*`、`taken_*` 是提交到就绪、就绪到取走（按提交时刻归到阶段）。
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

/// 一遍的各行：每种出现过的操作，最后是合计。
fn rows(s: &Scenario, mode: &str, o: &Outcome) -> Vec<String> {
    let changes: Vec<(Option<Action>, u64)> = o
        .waits_end_us
        .iter()
        .zip(&o.waits_us)
        .map(|(end, wait)| (action_at(s, end.saturating_sub(*wait)), *wait))
        .collect();
    let outputs: Vec<_> = o
        .encode_output
        .iter()
        .flat_map(|l| &l.waits)
        .map(|w| (action_at(s, w.submitted_us), *w))
        .collect();
    let (empty, earlier) = o
        .encode_output
        .as_ref()
        .map_or((0, 0), |l| (l.empty_jobs, l.earlier_outputs));
    Action::ALL
        .iter()
        .filter(|(_, a)| s.phases.iter().any(|p| p.action == *a))
        .map(|(name, a)| (*name, Some(*a)))
        .chain([("all", None)])
        .map(|(name, only)| {
            let keep = |a: Option<Action>| only.is_none() || a == only;
            let change = Spread::of(changes.iter().filter(|(a, _)| keep(*a)).map(|(_, w)| *w));
            let ready = outputs.iter().filter(|(a, _)| keep(*a));
            let taken = ready.clone().map(|(_, w)| w.ready_to_taken_us);
            format!(
                "\"{}\",{mode},{name},{},{},{},{},{},{empty},{earlier}",
                s.name.replace('"', "\"\""),
                columns(change),
                columns(Spread::of(ready.map(|(_, w)| w.submit_to_ready_us))),
                columns(Spread::of(taken)),
                o.frames,
                o.freezes,
            )
        })
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).peekable();
    let mut median_us = 26_000;
    if args.peek().is_some_and(|a| a == "--median-us") {
        args.next();
        median_us = args
            .next()
            .and_then(|v| v.to_str()?.parse().ok())
            .ok_or("--median-us 后面要一个整数（微秒）")?;
    }
    if args.len() == 0 {
        return Err("用法：encode_output [--median-us 26000] <文件.world>...".into());
    }
    let mut out = std::io::stdout().lock();
    let group = |n: &str| {
        ["count", "mean", "p50", "p95", "max"]
            .map(|k| format!("{n}_{k}"))
            .join(",")
    };
    writeln!(
        out,
        "world,mode,action,{},{},{},session_frames,session_freezes,session_empty_jobs,session_earlier_outputs",
        group("change"),
        group("ready"),
        group("taken")
    )?;
    for path in args {
        let file = World::load(Path::new(&path))?.scenario;
        let mut blocking = file.clone();
        blocking.encode_time = file.encode_time.with_median(median_us);
        blocking.encode_output = EncodeOutput::Blocking;
        let mut vt = blocking.clone();
        vt.encode_output = EncodeOutput::VtAsync;
        for (mode, s) in [("file", &file), ("blocking", &blocking), ("vt-async", &vt)] {
            for row in rows(s, mode, &run(s)?) {
                writeln!(out, "{row}")?;
            }
        }
    }
    Ok(())
}
