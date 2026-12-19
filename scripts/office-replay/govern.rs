//! Replay immutable frame sizes, budgets and stage feedback. No claim that the next
//! frame would remain identical under a different decision.
use peerdesk_core::{
    governor::{FpsGovernor, OutputQuality},
    media::office::Capacity,
    record::{FrameClass, Record, Recording, Role},
    Time,
};
use std::{collections::HashMap, fs, io::Write, path::Path};
type Ack = (u64, u32, u32, u32, u32);
fn main() {
    let root = std::env::args().nth(1).unwrap();
    let root = Path::new(&root);
    let mut changes = std::env::args_os().nth(2).map(|out| {
        let mut file = fs::File::create_new(out).unwrap();
        writeln!(file, "seed,frame,time_us,from_fps,to_fps,burst_recovery").unwrap();
        file
    });
    let mut remotes = HashMap::<String, Vec<Ack>>::new();
    for l in fs::read_to_string(root.join("remote.csv"))
        .unwrap()
        .lines()
        .skip(1)
    {
        let v: Vec<_> = l.split(',').collect();
        let row = (
            v[1].parse().unwrap(),
            v[2].parse().unwrap(),
            v[3].parse().unwrap(),
            v[4].parse().unwrap(),
            v[5].parse().unwrap(),
        );
        remotes.entry(v[0].to_owned()).or_default().push(row);
    }
    let mut files: Vec<_> = fs::read_dir(root.join("pdsr"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "pdsr"))
        .collect();
    files.sort();
    println!("seed,mode,n,feedback,accepted,eligible,drops,min_fps,protected_frames");
    for path in files {
        let r = Recording::parse(&fs::read(&path).unwrap()).unwrap();
        if r.meta.role != Role::Host {
            continue;
        }
        let id = path.file_stem().unwrap().to_str().unwrap();
        let fps = r.meta.fps.unwrap_or(60);
        let mut rem = remotes.remove(id).unwrap_or_default();
        rem.sort();
        let mut stages = HashMap::new();
        for e in &r.entries {
            if let Record::Measure(m) = &e.record {
                if !m.probe {
                    if let Some(age) = m.first_send_ago_us {
                        stages.insert(m.id, e.at_us.saturating_sub(age));
                    }
                }
            }
        }
        let mut events = r.entries;
        events.sort_by_key(|e| e.at_us);
        for mode in ["old", "raw", "guard"] {
            let mut gov = FpsGovernor::new(fps);
            let mut capacity = Capacity::default();
            let (mut downs, mut lowest, mut n, mut k, mut accepted, mut eligible, mut protected) =
                (0, fps, 0, 0, 0, 0, 0);
            let mut sizes = HashMap::new();
            for e in &events {
                let now = Time(e.at_us);
                while k < rem.len() && rem[k].0 <= e.at_us {
                    let (at, frame, age, q, dt) = rem[k];
                    k += 1;
                    let size = sizes.get(&frame).copied().unwrap_or((0, 0));
                    let elapsed = stages
                        .get(&frame)
                        .and_then(|t| at.checked_sub(*t))
                        .unwrap_or(u64::MAX);
                    if capacity.picture(Time(at), size, elapsed, age, q, dt) {
                        capacity.confirm_picture(frame);
                        accepted += 1
                    }
                }
                match &e.record {
                    Record::Feedback(v) => capacity.network(now, v.queue_delay_us, v.loss_permille),
                    Record::Frame(f) => {
                        let Some(len) = f.sent_bytes() else { continue };
                        let budget = f.budget_bytes.unwrap_or_default() as usize;
                        let age = u64::from(f.captured_ago_us.unwrap_or_default());
                        let us = f.timing.map_or(0, |t| t.encode_us);
                        sizes.insert(f.frame_id, f.size.unwrap_or((0, 0)));
                        n += 1;
                        capacity.task(now, f.size.unwrap_or_default(), f.hardware, age);
                        let hw = f.hardware;
                        let mut quality = OutputQuality::Encoder(if hw { None } else { f.qp });
                        if fps == 60 && hw && f.class == FrameClass::Content {
                            if mode == "raw" {
                                quality = OutputQuality::Encoder(f.qp);
                            }
                            if mode == "guard" && age > 0 && age <= 33_333 {
                                if let Some(q) = f.qp {
                                    quality = capacity.output_quality(now, q);
                                    eligible += u32::from(capacity.spare(now));
                                }
                            }
                        }
                        let before = gov.fps();
                        gov.on_start(Time(e.at_us.saturating_sub(age)));
                        gov.on_output(now, u64::from(us), hw, len as usize, budget, quality);
                        if mode == "guard" {
                            let sample =
                                f.qp.filter(|_| {
                                    fps == 60
                                        && hw
                                        && f.class == FrameClass::Content
                                        && (1..=33_333).contains(&age)
                                })
                                .map(|q| (q, len as usize, budget));
                            capacity.observe_fit(now, &mut gov, before, f.frame_id, sample);
                        }
                        let after = gov.fps();
                        let event = gov.take_change();
                        if mode == "guard" && after != before {
                            if let Some(log) = &mut changes {
                                let recovery =
                                    event.is_some_and(|s| s.starts_with("office_burst_recovered"));
                                writeln!(
                                    log,
                                    "{id},{},{},{before},{after},{}",
                                    f.frame_id,
                                    e.at_us,
                                    u8::from(recovery)
                                )
                                .unwrap();
                            }
                        }
                        if after < before {
                            downs += 1;
                        }
                        if capacity.interval_us(now) > 30_000 {
                            protected += 1;
                        }
                        lowest = lowest.min(after);
                    }
                    _ => {}
                }
            }
            println!("{id},{mode},{n},{k},{accepted},{eligible},{downs},{lowest},{protected}");
        }
    }
}
