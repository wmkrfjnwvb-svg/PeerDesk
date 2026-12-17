use super::*;
use peerdesk_core::{
    frame::Frame,
    video::{Codec, EncodeTiming, EncodedFrame, Pace},
};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Copy)]
enum Metadata {
    Software,
    Hardware,
    GpuWait,
    ChangesWhileBusy,
}

/// 原生 H264 码流和编码决策保持真实；只有计时元数据由测试夹具控制，
/// 不代表 GPU 基准测试或实测硬件服务时间模型。
struct TimingInput {
    inner: Box<dyn VideoEncoder>,
    hardware: Arc<AtomicBool>,
    wait_us: u64,
    reset_software_on_encode: bool,
}
impl VideoEncoder for TimingInput {
    fn codec(&self) -> Codec {
        self.inner.codec()
    }
    fn encode(
        &mut self,
        id: u32,
        screen: &Screen,
        changed: bool,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        if self.reset_software_on_encode {
            self.hardware.store(false, Ordering::Relaxed);
        }
        self.inner.encode(id, screen, changed, budget)
    }
    fn encode_frame(
        &mut self,
        id: u32,
        frame: &Frame,
        changed: bool,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        if self.reset_software_on_encode {
            self.hardware.store(false, Ordering::Relaxed);
        }
        self.inner.encode_frame(id, frame, changed, budget)
    }
    fn on_feedback(&mut self, floor: u32, mask: u32) {
        self.inner.on_feedback(floor, mask);
    }
    fn on_lost(&mut self, id: u32) {
        self.inner.on_lost(id);
    }
    fn wants_refine(&self) -> bool {
        self.inner.wants_refine()
    }
    fn set_scale(&mut self, value: u16) {
        self.inner.set_scale(value);
    }
    fn set_view(&mut self, view: Option<(u16, u16)>) {
        self.inner.set_view(view);
    }
    fn set_rate_stale(&mut self, stale: bool) {
        self.inner.set_rate_stale(stale);
    }
    fn set_pace(&mut self, pace: Pace) {
        self.inner.set_pace(pace);
    }
    fn backend(&self) -> String {
        self.inner.backend()
    }
    fn convert_micros(&self) -> u64 {
        self.inner.convert_micros()
    }
    fn timing(&self) -> EncodeTiming {
        let mut t = self.inner.timing();
        t.hardware = self.hardware.load(Ordering::Relaxed);
        if self.wait_us > 0 {
            t.wait_us = self.wait_us;
            t.convert_us = t.convert_us.max(self.wait_us);
        }
        t
    }
}

struct SeenTask {
    started: Time,
    ready: Time,
    timing: EncodeTiming,
    output: bool,
    bytes: usize,
    budget: usize,
}
struct Observation {
    outcome: Outcome,
    fps: u32,
    tasks: Vec<SeenTask>,
}

fn input(name: &str, zero: bool) -> Scenario {
    let mut s = Scenario::fixed(
        name,
        vec![Phase {
            action: Action::Pointer,
            frames: if zero { 12 } else { 210 },
        }],
    );
    s.width = 320;
    s.height = 240;
    s.start_bps = 30_000_000;
    s.max_bps = 30_000_000;
    s.start_probe = false;
    s.trace = true;
    if !zero {
        s.encode_time = encode_time::EncodeTime::Openh264Office { median_us: 150_000 };
    }
    s.network = NetworkPlan::Layout1(vec![(
        0,
        Link {
            rate_bps: None,
            delay_us: 0,
            jitter_us: 0,
            ..Link::lan()
        },
    )]);
    s
}

/// 使用 Pair 的正常边界、计时器和数据报回调，不加载 World 文件或运行器。
/// 测试可在不增加产品配置项的情况下提供计时来源。
fn observe(s: &Scenario, metadata: Metadata) -> Observation {
    let spec = Spec {
        motion: None,
        s,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
    };
    let mut p = Pair::new(&spec, 0, false).unwrap();
    let hardware = Arc::new(AtomicBool::new(matches!(metadata, Metadata::Hardware)));
    if let Encoding::Delayed { encoder, .. } = &mut p.encoding {
        let inner = std::mem::replace(encoder, Box::new(TileEncoder::new()));
        *encoder = Box::new(TimingInput {
            inner,
            hardware: Arc::clone(&hardware),
            wait_us: if matches!(metadata, Metadata::GpuWait) {
                140_000
            } else {
                0
            },
            reset_software_on_encode: matches!(metadata, Metadata::ChangesWhileBusy),
        });
    }
    let mut net = Shared::new(Net::new(s.seed), vec![0]);
    let NetworkPlan::Layout1(links) = &s.network else {
        panic!("unit fixture uses layout1");
    };
    let mut steps = Steps::new(links.clone());
    let mut tasks = Vec::new();
    let mut last_start = None;
    let mut iterations = 0;
    loop {
        let boundary = p.boundary();
        let other = [p.next_timer(), net.peek_time()]
            .into_iter()
            .flatten()
            .min();
        let when = match (boundary, other) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, _) => break,
        };
        p.account(&net, when);
        net.advance_to(when);
        p.arrive_at(when);
        if boundary == Some(when) {
            p.on_boundary(&mut net, &mut steps).unwrap();
        } else {
            p.wake(&mut net).unwrap();
            while net.peek_time().is_some_and(|t| t <= when) {
                let d = net.pop().unwrap();
                let (header, body) = decode_datagram(&d.payload.bytes).unwrap();
                p.deliver(&mut net, d.to, d.payload.bytes.len(), &header, body)
                    .unwrap();
            }
        }
        if let Encoding::Delayed {
            pending: Some(task),
            ..
        } = &p.encoding
        {
            if last_start != Some(task.job.started) {
                tasks.push(SeenTask {
                    started: task.job.started,
                    ready: task.ready,
                    timing: task.timing,
                    output: task.encoded.is_some(),
                    bytes: task.encoded.as_ref().map_or(0, |f| f.payload.len()),
                    budget: task.job.budget,
                });
                last_start = Some(task.job.started);
            }
            // 完成时重新读取会看到错误的硬件标记。
            if matches!(metadata, Metadata::ChangesWhileBusy) {
                hardware.store(true, Ordering::Relaxed);
            }
        }
        iterations += 1;
        assert!(iterations < 100_000, "single Pair unit must terminate");
    }
    Observation {
        fps: p.tx.fps(),
        outcome: p.outcome.take().unwrap().outcome,
        tasks,
    }
}

fn prerequisites(o: &Observation, s: &Scenario) {
    assert!(o.tasks.len() >= 20 && o.outcome.frames >= 20);
    assert_eq!(o.outcome.bad, 0, "real H264 must decode");
    assert!(o.outcome.phases[0].frames_shown >= 20);
    assert!(
        o.tasks.iter().all(|t| !t.output || t.bytes <= t.budget * 2),
        "fit pressure must not explain FPS changes"
    );
    let mut expected = encode_time::Sampler::new(s.encode_time, s.seed, 0).unwrap();
    for task in &o.tasks {
        assert_eq!(task.ready.since(task.started), expected.next_us());
    }
}

#[test]
fn modeled_software_service_reaches_the_public_cpu_fps_decision() {
    let s = input("encode-governor-software", false);
    let o = observe(&s, Metadata::Software);
    prerequisites(&o, &s);
    assert!(o
        .tasks
        .iter()
        .all(|t| !t.timing.hardware && t.timing.wait_us == 0));
    assert!(
        o.fps < s.fps,
        "encode-governor: completed software model service must lower public CPU FPS"
    );
    assert!(
        o.outcome.trace.iter().any(|x| x.contains("CPU 跟不上")),
        "resource cause must be CPU, not frame size"
    );
    assert!(o.outcome.tally.fps_changes > 0);
}

#[test]
fn completed_task_uses_its_own_timing_snapshot_with_resource_guards() {
    let s = input("encode-governor-snapshot", false);
    let o = observe(&s, Metadata::ChangesWhileBusy);
    prerequisites(&o, &s);
    assert!(o
        .tasks
        .iter()
        .all(|t| !t.timing.hardware && t.timing.wait_us == 0));
    assert!(o.fps < s.fps, "encode-governor: completion must consume the saved task timing, not later hardware metadata");
    assert!(o.outcome.trace.iter().any(|x| x.contains("CPU 跟不上")));
    // 只控制元数据：原生码流路径仍真实，不代表实测 GPU 时间。
    for metadata in [Metadata::Hardware, Metadata::GpuWait] {
        let guard = observe(&s, metadata);
        prerequisites(&guard, &s);
        assert_eq!(
            guard.fps, s.fps,
            "hardware threshold or GPU wait must not be treated as software CPU overuse"
        );
        assert!(!guard.outcome.trace.iter().any(|x| x.contains("CPU 跟不上")));
    }
    no_output_consumes_one_completion_without_sender_state();
}

fn no_output_consumes_one_completion_without_sender_state() {
    let mut s = input("encode-governor-none", false);
    s.codec = CodecKind::Tile;
    s.phases = vec![Phase {
        action: Action::Idle,
        frames: 30,
    }];
    let spec = Spec {
        motion: None,
        s: &s,
        start: Time::ZERO,
        reverse: false,
        extra: 0,
    };
    let mut p = Pair::new(&spec, 0, false).unwrap();
    let pixels = p.stage.snapshot().1 .0;
    let mut tile = TileEncoder::new();
    assert!(tile
        .encode(1, &pixels, true, usize::MAX / 2)
        .unwrap()
        .is_some());
    tile.on_feedback(1, 1);
    if let Encoding::Delayed { encoder, .. } = &mut p.encoding {
        *encoder = Box::new(tile);
    }
    let mut net = Shared::new(Net::new(s.seed), vec![0]);
    let NetworkPlan::Layout1(links) = &s.network else {
        panic!("单元测试需要 layout1 网络")
    };
    let mut steps = Steps::new(links.clone());
    p.on_boundary(&mut net, &mut steps).unwrap();
    let ready = p.encoding.ready().unwrap();
    let Encoding::Delayed {
        pending: Some(task),
        ..
    } = &p.encoding
    else {
        panic!("real None task is pending");
    };
    assert!(task.encoded.is_none());
    let mut expected = encode_time::Sampler::new(s.encode_time, s.seed, 0).unwrap();
    assert_eq!(ready.micros(), expected.next_us());
    p.now = ready;
    assert!(p.release_encoded().unwrap());
    assert!(!p.encoding.busy());
    assert!(!p.release_encoded().unwrap(), "completion is consumed once");
    assert_eq!(p.tx.stats().frames, 0);
    assert_eq!(p.tx.in_flight(), 0);
    assert!(!p.tx.key_pending());
    assert_eq!(p.tx.fps(), s.fps);
}

fn pixels_hash(s: &Screen) -> u64 {
    s.pixels().iter().fold(0xcbf2_9ce4_8422_2325u64, |h, p| {
        p.to_le_bytes().iter().fold(h, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    })
}
#[test]
fn zero_inline_observations_and_native_input_remain_unchanged() {
    let s = input("encode-governor-zero", true);
    let o = observe(&s, Metadata::Software);
    assert_eq!(o.fps, s.fps);
    assert!(o.tasks.is_empty());
    assert!(o.outcome.frames > 0 && o.outcome.phases[0].frames_shown > 0);
    println!(
        "ZERO_OUTCOME,{}",
        report::json(&o.outcome).replace('\n', "")
    );
    for (i, p) in o.outcome.phases.iter().enumerate() {
        println!(
            "ZERO_PIXELS,{i},{},{},{},{},{},{}",
            p.snapshot.0.width(),
            p.snapshot.0.height(),
            p.snapshot.1.width(),
            p.snapshot.1.height(),
            pixels_hash(&p.snapshot.0),
            pixels_hash(&p.snapshot.1)
        );
    }
    println!("ZERO_FPS,{}", o.fps);
}

#[test]
fn completion_wake_resamples_pending_changes_without_moving_the_source_clock() {
    let mut original = input("completion-wake", false);
    original.phases[0].frames = 42;
    let before = world::to_text(&original).unwrap();
    assert!(!before.contains("completion_wake"));
    let explicit = before.replace("rng_layout ", "completion_wake 1\nrng_layout ");
    assert!(world::from_text(&explicit.replace("wake 1", "wake 2")).is_err());
    let mut enabled = world::from_text(&explicit).unwrap();
    assert_eq!(world::to_text(&enabled).unwrap(), explicit);
    assert_ne!(
        world::session_key(&original).unwrap(),
        world::session_key(&enabled).unwrap()
    );
    enabled.trace = true;
    enabled.trace_departures = true;
    let prior = observe(&original, Metadata::Software);
    let fresh = observe(&enabled, Metadata::Software);
    let interval = 1_000_000 / u64::from(original.fps);
    assert!(prior
        .tasks
        .iter()
        .all(|t| t.started.micros() % interval == 0));
    assert!(
        fresh.tasks.windows(2).any(|tasks| {
            tasks[0].ready == tasks[1].started && tasks[1].started.micros() % interval != 0
        }),
        "编码期间的变化在发布后应立刻触发一次重新采集"
    );
    assert!(fresh.tasks.windows(2).all(|p| p[0].ready <= p[1].started));
    assert!(fresh
        .tasks
        .iter()
        .all(|t| t.started.micros() < 42 * interval));
    assert_eq!(fresh.outcome.bad, 0);
    let mut bytes = Vec::new();
    let log = fresh.outcome.frame_path.unwrap().departures.unwrap();
    log.write_opportunities(&mut bytes).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let mut retries = 0;
    for row in text.lines().skip(1) {
        let (time, flags) = row.split_once(',').unwrap();
        if time.parse::<u64>().unwrap() % interval != 0 {
            assert!(flags.starts_with("false,true,"), "{row}");
            retries += 1;
        }
    }
    assert!(retries > 0);
}

#[test]
fn completion_wake_never_creates_changes_or_manufactures_inline_work() {
    let mut idle = input("unchanged", false);
    idle.phases[0] = Phase {
        action: Action::Idle,
        frames: 30,
    };
    for mut source in [idle, input("inline", true)] {
        let before = run(&source).unwrap();
        source.completion_wake = true;
        let after = run(&source).unwrap();
        assert_eq!(fingerprint(&before), fingerprint(&after));
    }
}

#[test]
fn completion_wake_uses_current_video_without_advancing_its_timeline() {
    let mut s = input("completion-source", false);
    s.phases[0] = Phase {
        action: Action::Video,
        frames: 30,
    };
    s.completion_wake = true;
    let replay = motion::replay(&s, 30, motion::Mode::Uniform).unwrap();
    assert_eq!(replay.duration_us, 1_000_000);
    let mut current = 0;
    let mut sources = 0;
    let mut extra = 0;
    for row in replay.captures {
        if row.at_us == sources * 1_000_000 / 30 {
            current = row.video_frame;
            sources += 1;
        } else {
            assert_eq!(row.video_frame, current);
            extra += 1;
        }
    }
    assert_eq!(sources, 30);
    assert!(extra > 0);
}
