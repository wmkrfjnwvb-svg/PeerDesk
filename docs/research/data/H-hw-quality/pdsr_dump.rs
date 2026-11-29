use peerdesk_core::record::{Record, Recording, FrameOutcome};
fn main() {
    for path in std::env::args().skip(1) {
        let b = std::fs::read(&path).unwrap();
        let rec = match Recording::parse(&b) { Ok(r) => r, Err(e) => { println!("#ERR {path} {e:?}"); continue; } };
        let m = &rec.meta;
        println!("#META {path} role={:?} os={:?} codec={:?} fps={:?} start_bps={:?} max_bps={:?} wall={} ver={:?} commit={:?} stats={:?}", m.role, m.os, m.codec, m.fps, m.start_bps, m.max_bps, m.wall_start_us, m.program_version, m.commit, rec.stats);
        for e in &rec.entries {
            match &e.record {
                Record::Frame(f) => {
                    let (o, bytes) = match f.outcome { FrameOutcome::Sent{bytes} => ("sent", bytes), FrameOutcome::DroppedByEncoder => ("dropped",0), FrameOutcome::NoOutput => ("none",0), FrameOutcome::NoFrameUnknown => ("unk",0) };
                    let t = f.timing;
                    println!("F,{},{},{:?},{},{},{},{:?},{},{},{},{},{},{}", e.at_us, f.frame_id, f.class, o, bytes, f.budget_bytes.map_or(-1, |x| x as i64), f.size, t.map_or(0,|x|x.took_us), t.map_or(0,|x|x.encode_us), t.map_or(0,|x|x.convert_us), f.captured_ago_us.map_or(-1,|x| x as i64), f.hardware, f.key_reason);
                }
                Record::Feedback(f) => println!("B,{},{},{},{:?},{:?},{},{}", e.at_us, f.rate_bps, f.rtt_us, f.state, f.limit, f.loss_permille, f.recv_bytes_per_s),
                Record::ViewFrame(v) => println!("V,{},{},{:?},{},{}", e.at_us, v.frame_id, v.result, v.decode_us, v.present_us),
                Record::Reaction(r) => println!("R,{},{},{},{}", e.at_us, r.count, r.median_us, r.max_us),
                _ => {}
            }
        }
    }
}
