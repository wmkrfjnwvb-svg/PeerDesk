//! A single native simulation. No output directory is silently reused.
use peerdesk_e2e::{
    rtc::{self, desktop::Mode},
    world::World,
};
use std::{env, fs, io::Write, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let (mut input, mut out, mut mode, mut relay, mut fps) = (None, None, None, None, None);
    let mut ipv6 = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--world" => input = Some(PathBuf::from(args.next().ok_or("missing world")?)),
            "--out" => out = Some(PathBuf::from(args.next().ok_or("missing output")?)),
            "--mode" => {
                mode = Some(match args.next().as_deref() {
                    Some("replay") => Mode::Original,
                    Some("marker") => Mode::Marked,
                    Some("text") => Mode::Text,
                    _ => return Err("mode: replay, marker or text".into()),
                })
            }
            "--route" => {
                relay = Some(match args.next().as_deref() {
                    Some("direct") => false,
                    Some("relay") => true,
                    _ => return Err("route: direct or relay".into()),
                })
            }
            "--ipv6" => ipv6 = true,
            "--fps" => fps = Some(args.next().ok_or("missing fps")?.parse::<u32>()?),
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    let mode = mode.ok_or("missing --mode")?;
    let relay = relay.ok_or("missing --route")?;
    let input = input.ok_or("missing --world")?;
    let out = out.ok_or("missing --out")?;
    if out.exists() {
        for entry in out.read_dir()? {
            let entry = entry?;
            if entry.file_name() != "process.log" || !entry.file_type()?.is_file() {
                return Err("output is nonempty".into());
            }
        }
    }
    fs::create_dir_all(&out)?;
    let result = (|| -> Result<Option<bool>, Box<dyn std::error::Error>> {
        let mut world = World::load(&input)?;
        let s = &mut world.scenario;
        if let Some(rate) = fps {
            if !matches!(rate, 30 | 60) || s.fps == 0 {
                return Err("invalid frame rate override".into());
            }
            // Maintain phase durations across 30/60 Hz runs.
            for p in &mut s.phases {
                p.frames = u32::try_from(
                    (u64::from(p.frames) * u64::from(rate)).div_ceil(u64::from(s.fps)),
                )?;
            }
            s.fps = rate;
        }
        fs::copy(&input, out.join("input.world"))?;
        fs::write(
            out.join("WEBRTC.lock"),
            include_str!("../../../rtc/WEBRTC.lock"),
        )?;
        let mut info = fs::File::create(out.join("run.txt"))?;
        writeln!(
            info,
            "world={} seed={} fps={} mode={mode:?} relay={relay} ipv6={ipv6}",
            world.hash, s.seed, s.fps
        )?;
        writeln!(info,"clock=simulated display_hz=60 phases=16 max_control_tick_us=1000 codec_wall_time=reported_separately handshake=ideal")?;
        rtc::run(s, &out, mode, relay, ipv6)
    })();
    let (status, reason) = match &result {
        Ok(Some(true)) => ("pass", "scene criteria satisfied".to_string()),
        Ok(Some(false)) => ("fail", "one or more failed scene criteria".to_string()),
        Ok(None) => ("unknown", "incomplete measurements".to_string()),
        Err(e) => ("unknown", e.to_string().replace(['\t', '\r', '\n'], " ")),
    };
    fs::write(
        out.join("result.tsv"),
        format!("status\treason\n{status}\t{reason}\n"),
    )?;
    result.map(|_| ())
}
