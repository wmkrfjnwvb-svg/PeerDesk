//! cargo run --release -p peerdesk-e2e --example startup_flight > flight.csv
//! 只改首图。实际解码后比较像素。整场的队列峰值取自帧末采样，探测决策写标准错误。

use peerdesk_core::media::FlightPolicy::{Deadline, Prefix, Reprobe, Wire};
use peerdesk_e2e::{run_startup, world::World, Outcome, Startup};
use std::io::{self, Write};
use std::path::Path;

fn value(x: Option<f64>) -> String {
    x.filter(|v| v.is_finite())
        .map_or_else(|| "NA".into(), |v| v.to_string())
}

fn row(world: &World, arm: &str, o: Outcome) -> io::Result<()> {
    let sharp = o.phases.first().and_then(|p| p.sharp_ms);
    let queue = o.flow.queue_us.iter().max().copied();
    writeln!(
        io::stdout().lock(),
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        world.hash,
        o.name,
        arm,
        value(o.first_received_us.map(|v| v as f64 / 1000.0)),
        value(o.first_picture_ms),
        value(o.first_shown_psnr),
        value(sharp),
        o.sent_bytes,
        queue.map_or_else(|| "NA".into(), |q| q.to_string()),
        o.net.queue_dropped,
        o.retransmitted,
        o.recoveries,
        o.bad,
        o.freezes,
        o.max_wait_ms,
        o.frames
    )?;
    for line in o.trace.iter().filter(|s| s.contains("首图探测")) {
        writeln!(io::stderr().lock(), "{} {arm} {line}", o.name)?;
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/user-startup-2026-12-10/worlds");
    writeln!(io::stdout().lock(), "world_hash,name,arm,first_received_ms,first_picture_ms,first_shown_psnr,first_idle_sharp_ms,sent_datagram_bytes,sampled_peak_queue_us,queue_drops,retransmitted,recoveries,bad,freezes,max_wait_ms,frames_sent")?;
    for id in [
        "570d3221b31545d8",
        "cc66a4eff8ad467f",
        "9d01761e1ce7a25d",
        "cd192d2ff9fc7564",
    ] {
        let mut world = World::load(&dir.join(format!("{id}.world")))?;
        row(&world, "baseline", world.run()?)?;
        world.scenario.trace = true;
        for (arm, qp, early_feedback, main_cabac) in [
            ("native24", 24, None, false),
            ("prefix24", 24, Some(Prefix), false),
            ("prefix15", 15, Some(Prefix), false),
            ("prefix25", 25, Some(Prefix), false),
            ("cabac24", 24, Some(Prefix), true),
            ("cabac25", 25, Some(Prefix), true),
            ("guard24", 24, Some(Deadline), true),
            ("wire24", 24, Some(Wire), true),
            ("retry24", 24, Some(Reprobe), true),
            ("cabac15", 15, Some(Prefix), true),
        ] {
            row(
                &world,
                arm,
                run_startup(
                    &world.scenario,
                    Startup {
                        qp,
                        early_feedback,
                        main_cabac,
                        palette: false,
                        carry: false,
                    },
                )?,
            )?;
        }
    }
    Ok(())
}
