//! 单场与批量共用一次执行和同一套输出。归档关闭所有文件后才允许发布指标行。

#[path = "network.rs"]
mod network;

use peerdesk_e2e::world::World;
use peerdesk_e2e::{fingerprint, FeatureRow};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

fn write(path: &Path, text: &str) -> Result<(), String> {
    File::create(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .map_err(|e| format!("{}：{e}", path.display()))
}

fn table(
    out: &Path,
    name: &str,
    emit: impl FnOnce(&mut BufWriter<File>) -> io::Result<()>,
) -> Result<(), String> {
    let path = out.join(name);
    let save = || {
        let mut writer = BufWriter::new(File::create(&path)?);
        emit(&mut writer)?;
        writer.flush()
    };
    save().map_err(|e| format!("{}：{e}", path.display()))
}

pub(super) fn capture(
    w: &World,
    out: &Path,
    network_log: Option<&str>,
    encode: bool,
    slow: bool,
) -> Result<peerdesk_e2e::Outcome, String> {
    let run = || w.run().map_err(|e| e.to_string());
    let run = || {
        if let Some(file) = network_log {
            network::capture(&out.join(file), &w.hash, slow, run)
        } else {
            run()
        }
    };
    let o = if encode {
        let (result, log) = peerdesk_media::with_h264_encode_log(run);
        write(&out.join("encode.log"), &log)?;
        result?
    } else {
        run()?
    };
    if let Some(plan) = w.scenario.picture_plan().map_err(str::to_owned)? {
        table(out, "picture_plan.csv", |file| {
            peerdesk_e2e::picture::write_plan(file, &w.scenario, plan)
        })?;
    }
    if let Some(path) = &o.frame_path {
        if let Some(log) = &path.departures {
            table(out, "freshness.csv", |file| log.freshness.write(file))?;
            if w.scenario.withhold_confirmations {
                table(out, "withheld.csv", |file| {
                    log.receipts.write_withheld(file)
                })?;
            }
            table(out, "debug.csv", |file| log.debug.write(file))?;
            table(out, "opportunities.csv", |file| {
                log.write_opportunities(file)
            })?;
            table(out, "arrivals.csv", |file| log.write_arrivals(file))?;
            table(out, "feedback.csv", |file| {
                log.receipts.write_feedback(file)
            })?;
            table(out, "measures.csv", |file| log.write_measures(file))?;
            table(out, "pacing.csv", |file| log.write(file))?;
        }
        table(out, "frames.csv", |file| path.write(file))?;
    }
    if w.scenario.decode_time != peerdesk_e2e::decode_time::DecodeTime::Zero {
        table(out, "decode.csv", |file| o.decode.write(file))?;
        table(out, "decode_totals.csv", |file| {
            writeln!(
                file,
                "unfinished,feedback_bytes,stage_added_wire_bytes,accepted"
            )?;
            writeln!(
                file,
                "{},{},{},{}",
                o.decode.unfinished.len(),
                o.flow.feedback_bytes,
                o.decode.stage_added_wire_bytes,
                o.decode.receipts.len()
            )
        })?;
        if w.scenario.stage_timing {
            table(out, "decode_receipts.csv", |file| {
                o.decode.write_receipts(file)
            })?;
        }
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
    Ok(o)
}
