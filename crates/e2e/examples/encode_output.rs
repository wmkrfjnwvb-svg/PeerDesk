//! encode_output [选项] <文件.world>...：同一个世界换着编码耗时、控制端解码耗时、成品交回方式跑，对照延迟花在哪。
//!
//! 选项的值用逗号隔开，各项全组合：
//! - `--encode`：编码耗时，默认 `intel-mac`；还有 `field-hw`、`openh264-office/<微秒>`、`qsv-windows/<微秒>`；
//! - `--view`：控制端解码耗时，默认 `zero`；还有 `readback`、`direct`；
//! - `--output`：成品交回方式，默认 `blocking,vt-async/no-collect,vt-async`（见 `peerdesk_e2e::encode_output`）；
//! - `--decode-feedback off`：控制端不回报解码计时，默认 `on`（和产品一样）；
//! - `--decode-pacing off`：关掉按解码耗时提前留够间隔，默认 `on`（和产品一样）；
//! - `--slow-decode off`：关掉一帧解 50 毫秒以上时的限帧，默认 `on`（和产品一样，两个要同开同关）；
//! - `--decode-steps 微秒/百分比,…`：从某一刻起解码耗时变成原来的百分之几；
//! - `--frames 文件`：另写一张逐帧表；
//! - `--decodes 文件`：另写一张控制端逐帧的到齐、开始解码、解完时刻；
//! - `--light on`：打开小帧少付间隔试验，默认 `off`；
//! - `--steady off`：关掉“节拍不随迟到的帧推迟”，默认 `on`（和产品一样）；
//! - `--arrival on`：源变化不落在帧拍上，到下一次 60 Hz 刷新才被采到，被控端按产品的循环重查，默认 `off`；
//! - `--session-fps N`：会话的帧率上限，0 是跟内容相同。`--arrival on` 时默认 60（产品的固定值）；
//! - `--band on`：打开容量回落试验，默认 `off`；
//! - `--measures 文件`：另写一张容量估计的逐次测量表；
//! - `--seeds N`：从世界自己的种子起连跑 N 个，样本合在一起统计，计数相加。
//!
//! 每种组合按操作分行，另有合计一行 `all`。单位 µs，没有样本为 NA。
//! - `change_*` 是源画面变化到包含它的画面显示出来（按变化时刻归到阶段，第一幅画面不算；连续变化只从第一次还没显示的算起）。
//! - `ready_*`、`taken_*` 是所有成品的提交到就绪、就绪到取走（按提交时刻归到阶段）。
//! - 其余分段（见 `peerdesk_e2e::stages`）只算 `change_*` 里那些画面，平均值加起来等于 `change_mean`，P95 不能相加。
//!   `network` 拆成 `delay`（链路设定的单程传播延迟）、`link`（瓶颈排队和串行发送）和 `jitter`（抖动，含不乱序时被前面的包挡住）。
//!   `gate` 拆成 `gate_cadence`、`gate_encoder`、`gate_network`；变化不是随第一次提交的帧显示的，拆不全。
//!   `local` 是 `change` 去掉 `delay`，`source` 再加上 `capture`（源变化到被采到）。分段只有异步交回时才有；布局 2 的世界拆不出这些，为 NA。
//! - `frame_*` 按每一个发出的帧算（按交给节奏器的时刻归到阶段）：`frame_bytes` 编码字节，`frame_target`、`frame_pace` 是那一刻的
//!   目标码率和节奏速率（kbps），`frame_pacer` 是交给节奏器到最后一个原片交给链路，`frame_link` 是再到它离开瓶颈。
//! - `net_lost`、`net_dropped` 是整场两个方向丢的包和瓶颈排队太长丢的包。
//! - `shown`、`bytes` 是这些阶段显示的帧数和发出的数据报字节；`psnr_*` 是各阶段显示画面亮度 PSNR 分位按显示帧数加权的平均（dB），
//!   `end_psnr` 是各阶段末的平均，`blurry_ms` 是发糊时间合计。
//!
//! 不同组合的帧数不同，抽到的耗时也就不是逐帧配对的。没有模拟采集回调、屏幕刷新和输入到画面变化的时间。

use std::io::Write;
use std::path::Path;

use peerdesk_e2e::decode_time::{DecodeStep, DecodeTime};
use peerdesk_e2e::encode_output::{EncodeOutput, Spread};
use peerdesk_e2e::encode_time::EncodeTime;
use peerdesk_e2e::stages::{FrameSend, Stages};
use peerdesk_e2e::world::World;
use peerdesk_e2e::{run, Action, NetworkPlan, Outcome, Scenario};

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

/// 分段的列名和取法；第二个参数是那一刻链路的单程传播延迟。
type Stage = (&'static str, fn(&Stages, Option<u64>) -> Option<u64>);
const STAGES: [Stage; 15] = [
    ("capture", |s, _| Some(s.capture)),
    ("gate", |s, _| Some(s.gate)),
    ("gate_cadence", |s, _| Some(s.blocked.cadence)),
    ("gate_encoder", |s, _| Some(s.blocked.encoder)),
    ("gate_network", |s, _| Some(s.blocked.network)),
    ("encode", |s, _| Some(s.encode)),
    ("pickup", |s, _| Some(s.taken)),
    ("send", |s, _| Some(s.send)),
    ("decode_queue", |s, _| Some(s.decode_queue)),
    ("decode", |s, _| Some(s.decode)),
    ("link", |s, _| s.link),
    ("jitter", |s, delay| {
        Some(s.network.saturating_sub(s.link?).saturating_sub(delay?))
    }),
    ("delay", |s, delay| Some(s.network.min(delay?))),
    ("local", |s, delay| {
        Some(s.total().saturating_sub(s.network.min(delay?)))
    }),
    ("source", |s, delay| {
        Some(s.capture + s.total().saturating_sub(s.network.min(delay?)))
    }),
];

/// 逐帧的列名和取法。
type Field = (&'static str, fn(&FrameSend) -> Option<u64>);
const FRAMES: [Field; 5] = [
    ("frame_bytes", |f| Some(f.bytes)),
    ("frame_target", |f| Some(f.target_bps / 1_000)),
    ("frame_pace", |f| Some(f.pace_bps / 1_000)),
    ("frame_pacer", |f| {
        Some(f.sent_us?.saturating_sub(f.taken_us))
    }),
    ("frame_link", |f| {
        Some(f.depart_us?.saturating_sub(f.sent_us?))
    }),
];

/// 某个时刻链路设定的单程传播延迟。
fn delay_at(s: &Scenario, at_us: u64) -> Option<u64> {
    let NetworkPlan::Layout1(links) = &s.network else {
        return None;
    };
    let past = links.iter().take_while(|(from, _)| *from <= at_us);
    past.last().map(|(_, link)| link.delay_us)
}

/// 某种操作（`None` 是全部）的一行。
fn row(trials: &[Trial], mode: &str, name: &str, only: Option<Action>) -> String {
    let keep = |a: Option<Action>| only.is_none() || a == only;
    let (mut change, mut ready, mut taken) = (Vec::new(), Vec::new(), Vec::new());
    let mut parts: [Vec<u64>; STAGES.len()] = Default::default();
    let mut sends: [Vec<u64>; FRAMES.len()] = Default::default();
    let (mut lost, mut dropped) = (0, 0);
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
        for w in &o.stages {
            if keep(action_at(s, w.changed_us)) {
                let delay = delay_at(s, w.sent_us);
                for (values, (_, read)) in parts.iter_mut().zip(&STAGES) {
                    values.extend(read(w, delay));
                }
            }
        }
        for f in &o.sends {
            if keep(action_at(s, f.taken_us)) {
                for (values, (_, read)) in sends.iter_mut().zip(&FRAMES) {
                    values.extend(read(f));
                }
            }
        }
        lost += o.net.lost;
        dropped += o.net.queue_dropped;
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
        "\"{}\",{mode},{name},{},{},{},{},{},{shown},{bytes},{},{},{},{blurry:.0},{frames},{freezes},{empty},{earlier},{lost},{dropped}",
        world.replace('"', "\"\""),
        columns(Spread::of(change)),
        columns(Spread::of(ready)),
        columns(Spread::of(taken)),
        parts.map(|v| columns(Spread::of(v))).join(","),
        sends.map(|v| columns(Spread::of(v))).join(","),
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

/// 一场的逐帧表。
fn write_frames(out: &mut impl Write, mode: &str, t: &Trial) -> std::io::Result<()> {
    let or_na = |v: Option<u64>| v.map_or_else(|| "NA".to_owned(), |v| v.to_string());
    for f in &t.outcome.sends {
        let action = action_at(&t.scenario, f.taken_us);
        let mut names = Action::ALL.iter();
        let name = names
            .find(|(_, a)| Some(*a) == action)
            .map_or("NA", |(name, _)| *name);
        writeln!(
            out,
            "\"{}\",{mode},{},{name},{},{},{},{},{},{},{},{},{},{}",
            t.scenario.name.replace('"', "\"\""),
            t.scenario.seed,
            f.taken_us,
            u8::from(f.key),
            f.bytes,
            f.wire_bytes,
            f.target_bps,
            f.pace_bps,
            or_na(f.sent_us),
            or_na(f.depart_us),
            f.fps,
            or_na(f.decode_interval_us)
        )?;
    }
    Ok(())
}

/// 一场里控制端逐帧的解码。
fn write_decodes(out: &mut impl Write, mode: &str, t: &Trial) -> std::io::Result<()> {
    let (world, seed) = (t.scenario.name.replace('"', "\"\""), t.scenario.seed);
    for r in &t.outcome.decode.records {
        writeln!(
            out,
            "\"{world}\",{mode},{seed},{},{},{},{}",
            r.frame_id,
            r.enqueued.micros(),
            r.started.micros(),
            r.ready.micros()
        )?;
    }
    Ok(())
}

/// 一场里容量估计的逐次测量，前面加上世界和种子。只写第一次的表头。
fn write_measures(out: &mut impl Write, header: &mut bool, t: &Trial) -> std::io::Result<()> {
    let path = t.outcome.frame_path.as_ref();
    let Some(log) = path.and_then(|p| p.departures.as_ref()) else {
        return Ok(());
    };
    let mut table = Vec::new();
    log.write_measures(&mut table)?;
    let table = String::from_utf8_lossy(&table);
    let mut lines = table.lines();
    if let Some(names) = lines.next().filter(|_| std::mem::take(header)) {
        writeln!(out, "world,seed,{names}")?;
    }
    let (world, seed) = (t.scenario.name.replace('"', "\"\""), t.scenario.seed);
    for line in lines {
        writeln!(out, "\"{world}\",{seed},{line}")?;
    }
    Ok(())
}

fn switch(value: &str) -> Result<bool, String> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("只能是 on 或 off：{value}")),
    }
}

/// 逗号隔开的一列值。
fn list<T>(text: &str, parse: impl Fn(&str) -> Option<T>) -> Result<Vec<T>, String> {
    text.split(',')
        .map(|one| parse(one).ok_or_else(|| format!("认不出：{one}")))
        .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).peekable();
    let mut encodes = vec![EncodeTime::INTEL_MAC];
    let mut views = vec![DecodeTime::Zero];
    let mut outputs = vec![
        EncodeOutput::Blocking,
        EncodeOutput::VtAsyncNoCollect,
        EncodeOutput::VtAsync,
    ];
    let (mut seeds, mut frames, mut measures) = (1u64, None, None);
    let (mut band, mut light, mut arrival) = (false, false, false);
    let mut short = None;
    let (mut steady, mut session_fps) = (true, None);
    let (mut reporting, mut steps, mut decodes) = (true, Vec::new(), None);
    let (mut slow_decode, mut decode_pacing) = (true, true);
    while let Some(name) = args.next_if(|a| a.to_str().is_some_and(|a| a.starts_with("--"))) {
        let value = args.next().and_then(|v| v.into_string().ok());
        let value = value.ok_or("选项后面要一个值")?;
        match name.to_str() {
            Some("--encode") => encodes = list(&value, EncodeTime::profile)?,
            Some("--view") => views = list(&value, DecodeTime::parse)?,
            Some("--output") => outputs = list(&value, EncodeOutput::parse)?,
            Some("--frames") => frames = Some(std::fs::File::create(&value)?),
            Some("--decode-feedback") => reporting = switch(&value)?,
            Some("--decode-pacing") => decode_pacing = switch(&value)?,
            Some("--slow-decode") => slow_decode = switch(&value)?,
            Some("--decode-steps") => {
                steps = DecodeStep::parse_list(&value).ok_or("--decode-steps 认不出")?;
            }
            Some("--decodes") => decodes = Some(std::fs::File::create(&value)?),
            Some("--measures") => measures = Some(std::fs::File::create(&value)?),
            Some("--band") => band = switch(&value)?,
            Some("--light") => light = switch(&value)?,
            Some("--short") => short = Some(switch(&value)?),
            Some("--steady") => steady = switch(&value)?,
            Some("--arrival") => arrival = switch(&value)?,
            Some("--session-fps") => session_fps = Some(value.parse::<u32>()?),
            Some("--seeds") => seeds = value.parse::<u64>()?.max(1),
            Some(_) | None => {
                return Err(
                    "选项只有 --encode、--view、--output、--band、--light、--short、--steady、--arrival、--session-fps、--decode-feedback、--decode-pacing、--slow-decode、--decode-steps、--frames、--decodes、--measures、--seeds"
                        .into(),
                )
            }
        }
    }
    if args.len() == 0 {
        return Err("用法：encode_output [--encode 列表] [--view 列表] [--output 列表] [--band on|off] [--light on|off] [--short on|off] [--steady on|off] [--arrival on|off] [--session-fps N] [--decode-feedback on|off] [--decode-pacing on|off] [--slow-decode on|off] [--decode-steps 列表] [--frames 文件] [--decodes 文件] [--measures 文件] [--seeds N] <文件.world>...".into());
    }
    let mut out = std::io::stdout().lock();
    let group = |n: &str| {
        ["count", "mean", "p50", "p95", "max"]
            .map(|k| format!("{n}_{k}"))
            .join(",")
    };
    writeln!(
        out,
        "world,mode,action,{},{},{},{},{},shown,bytes,psnr_p10,psnr_p50,end_psnr,blurry_ms,session_frames,session_freezes,session_empty_jobs,session_earlier_outputs,net_lost,net_dropped",
        group("change"),
        group("ready"),
        group("taken"),
        STAGES.map(|(n, _)| group(n)).join(","),
        FRAMES.map(|(n, _)| group(n)).join(",")
    )?;
    if let Some(file) = &mut frames {
        writeln!(file, "world,mode,seed,action,taken_us,key,bytes,wire_bytes,target_bps,pace_bps,sent_us,depart_us,fps,decode_interval_us")?;
    }
    if let Some(file) = &mut decodes {
        writeln!(
            file,
            "world,mode,seed,frame,enqueued_us,started_us,ready_us"
        )?;
    }
    let mut header = true;
    for path in args {
        let file = World::load(Path::new(&path))?.scenario;
        for (&encode, &view, &output) in encodes
            .iter()
            .flat_map(|e| views.iter().map(move |v| (e, v)))
            .flat_map(|(e, v)| outputs.iter().map(move |o| (e, v, o)))
        {
            let mut trials = Vec::new();
            for i in 0..seeds {
                let mut scenario = file.clone();
                scenario.seed = file.seed.saturating_add(i);
                scenario.encode_time = encode;
                scenario.decode_time = view;
                scenario.decode_steps.clone_from(&steps);
                scenario.decode_feedback = reporting;
                scenario.slow_decode = slow_decode;
                scenario.decode_pacing = decode_pacing;
                scenario.encode_output = output;
                scenario.band_samples = band;
                scenario.light_slots = light;
                scenario.short_changes = short.unwrap_or(file.short_changes);
                scenario.steady_slots = steady;
                scenario.arrival_jitter = arrival;
                scenario.session_fps =
                    session_fps.unwrap_or(if arrival { 60 } else { file.session_fps });
                if measures.is_some() {
                    (scenario.trace, scenario.trace_departures) = (true, true);
                }
                let outcome = run(&scenario)?;
                trials.push(Trial { scenario, outcome });
            }
            let mode = format!("{}+{}+{}", encode.name(), view.name(), output.name());
            if let Some(file) = &mut frames {
                for t in &trials {
                    write_frames(file, &mode, t)?;
                }
            }
            if let Some(file) = &mut decodes {
                for t in &trials {
                    write_decodes(file, &mode, t)?;
                }
            }
            if let Some(file) = &mut measures {
                for t in &trials {
                    write_measures(file, &mut header, t)?;
                }
            }
            for row in rows(&trials, &mode) {
                writeln!(out, "{row}")?;
            }
        }
    }
    Ok(())
}
