//! Replay observed encoder outputs and historical control rates without inventing
//! missing source captures or delivery receipts. See scripts/office30/real/README.md.
use peerdesk_core::{
    cc::report::PacketKind, governor::FpsGovernor, media::Outgoing, pacer::Pacer, Time,
};
use std::{
    collections::BTreeMap,
    error::Error,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
    path::Path,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const PERIOD: u64 = 1_000_000 / 30;
const PAYLOAD: usize = peerdesk_core::proto::MAX_DATAGRAM - peerdesk_core::proto::HEADER_LEN;

fn col<'a>(fields: &[&'a str], n: usize) -> Result<&'a str> {
    Ok(*fields.get(n).ok_or("missing column")?)
}

fn num(fields: &[&str], n: usize) -> Result<Option<u64>> {
    let v = col(fields, n)?;
    if v.is_empty() {
        Ok(None)
    } else {
        Ok(Some(v.parse()?))
    }
}

fn csv(
    root: &Path,
    file: &str,
    header: &str,
    mut consume: impl FnMut(&[&str]) -> Result<()>,
) -> Result<()> {
    let mut lines = BufReader::new(File::open(root.join(file))?).lines();
    if lines.next().transpose()?.as_deref() != Some(header) {
        return Err("unexpected schema".into());
    }
    for line in lines {
        let row = line?;
        let fields: Vec<_> = row.split(',').collect();
        if fields.len() != header.split(',').count() {
            return Err("invalid column count".into());
        }
        consume(&fields)?;
    }
    Ok(())
}

#[derive(Default)]
struct Observation {
    id: u32,
    done: u64,
    capture: Option<u64>,
    encode: Option<u64>,
    bytes: usize,
    kind: u8,
    budget: Option<usize>,
    qp: Option<u8>,
    hardware: bool,
    fps: Option<u64>,
    cap: Option<u64>,
    wait: Option<u64>,
    served: Option<u64>,
    start_rate: Option<u64>,
}

impl Observation {
    fn parse(row: &[&str]) -> Result<Self> {
        let frame = Self {
            id: col(row, 1)?.parse()?,
            done: col(row, 2)?.parse()?,
            capture: num(row, 3)?,
            encode: num(row, 4)?,
            bytes: col(row, 5)?.parse()?,
            kind: col(row, 6)?.parse()?,
            fps: num(row, 14)?,
            budget: num(row, 15)?.map(usize::try_from).transpose()?,
            qp: num(row, 16)?.map(u8::try_from).transpose()?,
            hardware: col(row, 17)? == "1",
            ..Self::default()
        };
        if frame.bytes == 0
            || frame.bytes > 64 * 1024 * 1024
            || frame.kind > 2
            || frame.capture.is_some_and(|t| t > frame.done)
        {
            return Err("invalid historical frame".into());
        }
        Ok(frame)
    }
}

// A single video-only FIFO. A rate sample affects only the time following its
// observation. No extrapolation past the end of the recorded events.
fn drain(
    pacer: &mut Pacer,
    as_of: &mut Time,
    frames: &mut [Observation],
    through: Time,
    rate: u64,
) -> Result<()> {
    if through < *as_of {
        return Err("clock moved backwards".into());
    }
    let mut now = *as_of;
    *as_of = through;
    if rate == 0 {
        return Ok(());
    }
    while let Some(at) = pacer.next_due(now, rate).filter(|at| *at <= through) {
        if at < now {
            return Err("dispatch preceded enqueue".into());
        }
        now = at;
        let batch = pacer.dispatch(at, rate);
        if batch.packets.is_empty() {
            return Err("pacer made no progress".into());
        }
        for packet in batch.packets {
            let (id, last) = packet.fragment.ok_or("missing fragment identity")?;
            let frame = frames
                .get_mut(usize::try_from(id)?)
                .ok_or("bad frame index")?;
            if last == 1 {
                frame.served = Some(at.micros());
            }
        }
    }
    // Settle the partial service interval at the old rate before a change.
    let batch = pacer.dispatch(through, rate);
    if !batch.packets.is_empty() {
        return Err("unaccounted dispatch".into());
    }
    Ok(())
}

fn show(v: Option<u64>) -> String {
    v.map_or_else(String::new, |n| n.to_string())
}

fn session(
    source: &str,
    frames: &mut [Observation],
    rates: &[(u64, u64)],
    out: &mut impl Write,
) -> Result<()> {
    let mut clock = FpsGovernor::new(if frames.first().and_then(|f| f.fps) == Some(60) {
        60
    } else {
        30
    });
    let mut last = None;
    let mut cursor = 0;
    let mut rate = 0;
    let mut pacer = Pacer::new(Time::ZERO);
    let mut as_of = Time::ZERO;
    let mut previous = 0;
    for i in 0..frames.len() {
        let done = frames.get(i).ok_or("missing frame")?.done;
        if done < previous {
            return Err("out of order frame".into());
        }
        previous = done;
        while let Some(&(at, next)) = rates.get(cursor).filter(|(at, _)| *at < done) {
            if rate != next && next > 0 {
                drain(&mut pacer, &mut as_of, frames, Time(at), rate)?;
                rate = next;
            }
            cursor += 1;
        }
        drain(&mut pacer, &mut as_of, frames, Time(done), rate)?;
        let frame = frames.get_mut(i).ok_or("missing frame")?;
        if i + 1 != usize::try_from(frame.id)? {
            return Err("frame sequence gap".into());
        }
        // One-step replay conditions on the actual outputs. It does not move the
        // next capture or use the next frame's measurements to decide this one.
        if let Some(start) = frame.encode.and_then(|us| done.checked_sub(us)).map(Time) {
            if last.is_some_and(|t| start < t) {
                last = None;
            }
            let (open, target) = clock.window(last, PERIOD);
            if frame.kind == 0 && matches!(frame.fps, Some(30 | 60)) {
                frame.cap = Some(u64::from(clock.fps().min(30)));
                frame.wait = last.map(|_| if start < open { target.since(start) } else { 0 });
            }
            clock.on_start_with_service(start, PERIOD);
            let elapsed = Time(done).since(start);
            if let Some(budget) = frame.budget.filter(|&b| b != 0 && frame.kind == 0) {
                clock.on_frame(
                    Time(done),
                    elapsed,
                    frame.hardware,
                    frame.bytes,
                    budget,
                    if frame.hardware { None } else { frame.qp },
                );
            } else {
                clock.on_non_motion(Time(done), elapsed, frame.hardware);
            }
            last = Some(start);
        } else {
            // Missing service cannot join two independent overrun streaks.
            clock.interrupt_load();
            last = None;
        }
        if rate == 0 {
            continue;
        }
        frame.start_rate = Some(rate);
        let id = u32::try_from(i)?;
        let packets = (0..frame.bytes)
            .step_by(PAYLOAD)
            .map(|b| Outgoing {
                flags: 0,
                kind: PacketKind::Media,
                fragment: Some((id, u16::from(b + PAYLOAD >= frame.bytes))),
                body: vec![0; (frame.bytes - b).min(PAYLOAD)],
            })
            .collect();
        pacer.push(packets);
        // Dispatch any available credit even for the final observed timestamp.
        drain(&mut pacer, &mut as_of, frames, Time(done), rate)?;
    }
    for &(at, next) in rates.iter().skip(cursor) {
        drain(&mut pacer, &mut as_of, frames, Time(at), rate)?;
        if next > 0 {
            rate = next;
        }
    }
    for f in frames {
        writeln!(
            out,
            "{source},{},{},{},{},{},{}",
            f.id,
            f.done,
            show(f.cap),
            show(f.wait),
            show(f.start_rate),
            show(f.served.map(|at| at.saturating_sub(f.done)))
        )?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let root = std::env::args_os()
        .nth(1)
        .ok_or("expected input directory")?;
    let dir = Path::new(&root);
    let mut rates = BTreeMap::<String, Vec<(u64, u64)>>::new();
    csv(
        dir,
        "feedback.csv",
        "source,at_us,rtt_us,queue_us,loss_permille,in_flight_bytes,rate_bps,floor",
        |v| {
            let timeline = rates.entry(col(v, 0)?.to_owned()).or_default();
            let at = col(v, 1)?.parse()?;
            if timeline.last().is_some_and(|&(t, _)| at < t) {
                return Err("out of order feedback".into());
            }
            timeline.push((at, col(v, 6)?.parse()?));
            Ok(())
        },
    )?;
    let mut source = String::new();
    let mut frames = Vec::new();
    let mut out = BufWriter::new(File::create_new(
        std::env::args_os().nth(2).ok_or("expected output path")?,
    )?);
    writeln!(
        out,
        "source,frame_id,done_us,motion_cap,clock_wait_us,service_bps,paced_us"
    )?;
    csv(dir,"frames.csv","source,frame_id,done_us,capture_us,encode_us,bytes,kind,rate_bps,rtt_us,feedback_us,settled_us,queue_us,loss_permille,in_flight_bytes,fps,budget_bytes,qp,hardware",|v| {
        let id = col(v,0)?;
        if id != source {
            if !frames.is_empty() {
                session(&source,&mut frames,rates.get(&source).map_or(&[],Vec::as_slice),&mut out)?;
                frames.clear();
            }
            source = id.to_owned();
        }
        frames.push(Observation::parse(v)?);
        Ok(())
    })?;
    if frames.is_empty() {
        return Err("empty archive".into());
    }
    session(
        &source,
        &mut frames,
        rates.get(&source).map_or(&[], Vec::as_slice),
        &mut out,
    )?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn output(id: u32, done: u64, bytes: usize) -> Observation {
        Observation {
            id,
            done,
            encode: Some(1_000),
            bytes,
            fps: Some(60),
            budget: Some(10_000),
            ..Observation::default()
        }
    }

    #[test]
    fn missing_refinement_timing_breaks_the_overrun_sequence() -> Result<()> {
        // P0263, frames 110–114, preserving only the relevant event pattern.
        let mut frames = (1..=5)
            .map(|id| output(id, u64::from(id) * 40_000, 30_000))
            .collect::<Vec<_>>();
        frames[2].kind = 2;
        frames[2].encode = None;
        session("P0263", &mut frames, &[], &mut Vec::new())?;
        assert_eq!(frames[4].cap, Some(30));
        Ok(())
    }

    #[test]
    fn a_final_frame_can_finish_on_the_last_recorded_event() -> Result<()> {
        let mut frames = [output(1, 2_000, 1_000)];
        session("P0001", &mut frames, &[(1, 8_000_000)], &mut Vec::new())?;
        assert_eq!(frames[0].served, Some(2_000));
        Ok(())
    }

    #[test]
    fn service_is_causal_and_an_unfinished_frame_has_no_completion() -> Result<()> {
        let mut frames = [
            output(1, 2_000, 1_000),
            output(2, 4_000, 30_000),
            output(3, 6_000, 1_000),
        ];
        session(
            "P0001",
            &mut frames,
            &[(3_000, 8_000_000), (7_000, 8_000_000)],
            &mut Vec::new(),
        )?;
        assert_eq!(frames[0].start_rate, None);
        assert_eq!(frames[1].start_rate, Some(8_000_000));
        assert_eq!(frames[1].served, None);
        assert_eq!(frames[2].served, None);
        assert_eq!(frames[1].wait, Some(31_333));
        Ok(())
    }

    #[test]
    fn idle_tokens_cannot_send_a_future_frame_or_ignore_a_rate_change() -> Result<()> {
        let play = |rate| -> Result<_> {
            let mut frames = [output(1, 100_000, 30_000), output(2, 200_000, 1_000)];
            session(
                "P0001",
                &mut frames,
                &[(1, 8_000_000), (101_000, rate), (250_000, rate)],
                &mut Vec::new(),
            )?;
            Ok(frames.map(|f| f.served))
        };
        let slow = play(4_000_000)?;
        let fast = play(16_000_000)?;
        assert!(slow[0] > fast[0] && fast[0] > Some(100_000));
        assert_eq!(slow[1], Some(200_000));
        assert_eq!(fast[1], Some(200_000));
        Ok(())
    }
}
