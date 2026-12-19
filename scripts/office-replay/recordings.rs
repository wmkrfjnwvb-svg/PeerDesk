//! Private pipeline: relative microseconds and numeric media metrics only.
//! Do not log paths, session IDs, user input, free text or network addresses.
use peerdesk_core::record::{FrameClass, Record, Recording, ViewResult};
use std::io::{self, Write};
fn main() -> io::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    for path in std::env::args_os().skip(1) {
        let name = std::path::Path::new(&path)
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap();
        assert!(name.starts_with('P') && name[1..].bytes().all(|b| b.is_ascii_digit()));
        let bytes = std::fs::read(path.as_os_str())?;
        let Ok(r) = Recording::parse(&bytes) else {
            writeln!(out, "X,{name}")?;
            continue;
        };
        writeln!(
            out,
            "M,{name},{:?},{},{},{},{}",
            r.meta.role,
            r.meta.fps.unwrap_or_default(),
            r.stats.bad_blocks,
            r.stats.bad_records,
            u8::from(r.stats.truncated_tail)
        )?;
        for e in r.entries {
            let t = e.at_us;
            match e.record {
                Record::Frame(f) => {
                    if let Some(bytes) = f.sent_bytes() {
                        let kind = match f.class {
                            FrameClass::Key => 1,
                            FrameClass::Refine => 2,
                            FrameClass::Content => 0,
                        };
                        let (width, height) = f.size.unwrap_or_default();
                        writeln!(
                            out,
                            "F,{t},{},{kind},{bytes},{},{},{},{},{},{width},{height}",
                            f.frame_id,
                            f.budget_bytes.unwrap_or(0),
                            f.qp.unwrap_or(255),
                            u8::from(f.hardware),
                            f.timing.map_or(0, |v| v.encode_us),
                            f.captured_ago_us.unwrap_or_default()
                        )?;
                    } else {
                        writeln!(out, "N,{t},{}", f.frame_id)?;
                    }
                }
                Record::Feedback(b) => writeln!(
                    out,
                    "B,{t},{},{},{},{},{},{}",
                    b.rtt_us,
                    b.queue_delay_us,
                    b.loss_permille,
                    b.in_flight_bytes,
                    b.rate_bps,
                    b.floor
                )?,
                Record::ViewFrame(v) => writeln!(
                    out,
                    "V,{t},{},{},{},{},{}",
                    v.frame_id,
                    u8::from(v.result == ViewResult::Shown),
                    v.decode_us,
                    v.present_us,
                    v.first_packet_ago_us.unwrap_or_default()
                )?,
                Record::Measure(m) if !m.probe => writeln!(
                    out,
                    "P,{t},{},{},{},{},{},{},{}",
                    m.id, m.sent, m.arrived, m.lost, m.send_span_us, m.recv_span_us, m.bytes
                )?,
                Record::Transport(tcp) => writeln!(
                    out,
                    "T,{t},{},{},{},{},{},{}",
                    tcp.app_sent,
                    tcp.frames_sent,
                    tcp.cwnd_bytes,
                    tcp.lost_packets,
                    tcp.congestion_events,
                    tcp.mtu
                )?,
                Record::Retransmit(rt) => writeln!(
                    out,
                    "R,{t},{},{},{}",
                    rt.requested, rt.resent, rt.lost_frames
                )?,
                Record::Gap(_) => writeln!(out, "G,{t}")?,
                Record::End(_) => writeln!(out, "E,{t}")?,
                _ => (),
            }
        }
    }
    out.flush()
}
