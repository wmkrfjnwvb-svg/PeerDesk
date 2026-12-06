//! 临时（不提交）：把被控端记录里的测量和帧导成 CSV，离线核对估计器。
//! 用法：`pdsr_measures <被控端.pdsr> <测量.csv> <帧.csv>`
use peerdesk_core::record::{FrameOutcome, Record, Recording};
use std::io::Write;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let (Some(src), Some(mout), Some(fout)) = (args.get(1), args.get(2), args.get(3)) else {
        return Err("用法：pdsr_measures <被控端.pdsr> <测量.csv> <帧.csv>".into());
    };
    let bytes = std::fs::read(src).map_err(|e| e.to_string())?;
    let rec = Recording::parse(&bytes).map_err(|e| e.to_string())?;
    let mut m = std::fs::File::create(mout).map_err(|e| e.to_string())?;
    let mut f = std::fs::File::create(fout).map_err(|e| e.to_string())?;
    let _ = writeln!(
        m,
        "at_us,probe,id,sent,arrived,lost,bytes,send_span_us,recv_span_us,pace_Bps,jitter_us,verdict,sample_bps,stretch_us,cap_before,cap_after,rate_after"
    );
    let _ = writeln!(
        f,
        "at_us,id,outcome,bytes,key_reason,budget,scale,w,h,hw,qp,rate_bps,link_bps"
    );
    for e in &rec.entries {
        match &e.record {
            Record::Measure(x) => {
                let _ = writeln!(
                    m,
                    "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                    e.at_us,
                    u8::from(x.probe),
                    x.id,
                    x.sent,
                    x.arrived,
                    x.lost,
                    x.bytes,
                    x.send_span_us,
                    x.recv_span_us,
                    x.pace_bytes_per_s,
                    x.jitter_us,
                    x.verdict.name(),
                    x.sample_bps,
                    x.stretch_us,
                    x.capacity_before_bps,
                    x.capacity_after_bps,
                    x.rate_after_bps
                );
            }
            Record::Frame(x) => {
                let (outcome, b) = match x.outcome {
                    FrameOutcome::Sent { bytes } => ("sent", bytes),
                    FrameOutcome::DroppedByEncoder => ("dropped", 0),
                    FrameOutcome::NoOutput => ("none", 0),
                    FrameOutcome::NoFrameUnknown => ("unknown", 0),
                };
                let (w, h) = x.size.unwrap_or((0, 0));
                let _ = writeln!(
                    f,
                    "{},{},{},{},{},{},{},{},{},{},{},{},{}",
                    e.at_us,
                    x.frame_id,
                    outcome,
                    b,
                    x.key_reason.replace(',', ";"),
                    x.budget_bytes.map_or(String::new(), |v| v.to_string()),
                    x.scale_permille.map_or(String::new(), |v| v.to_string()),
                    w,
                    h,
                    u8::from(x.hardware),
                    x.qp.map_or(String::new(), |v| v.to_string()),
                    x.rate_bps.map_or(String::new(), |v| v.to_string()),
                    x.link_bps.map_or(String::new(), |v| v.to_string())
                );
            }
            _ => {}
        }
    }
    Ok(())
}
