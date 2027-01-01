//! 异步硬编接进会话循环：驱动真实的 `MediaSender` 和真实的 H.264，用固定的耗时核对每一次派发。

use super::*;
use encode_output::{EncodeOutput, OutputLog, LIMIT_US, NORMAL_US};

fn scenario(name: &str, phases: &[(Action, u32)], median_us: u32) -> Scenario {
    let phases = phases
        .iter()
        .map(|&(action, frames)| Phase { action, frames })
        .collect();
    let mut s = completion_scenario(name, phases, median_us);
    s.encode_output = EncodeOutput::VtAsync;
    s
}

/// 60 fps 源、26 ms 硬编：编码赶不上源，常有新变化在等而成品已经就绪。
/// 节拍从迟到的帧重新计时才会这样；默认的节拍下，成品就绪时新变化已经能开编，单独取回没有机会发生。
fn overlapping() -> Scenario {
    let mut s = scenario("overlap", &[(Action::Scrolling, 180)], 26_000);
    s.steady_slots = false;
    s.fps = 60;
    s
}

#[test]
fn a_ready_output_is_collected_when_the_pending_change_cannot_start() {
    let s = overlapping();
    let mut rig = Rig::new(&s);
    let mut seen = 0;
    let collecting = |p: &Pair| p.pending && p.encoding.hw().unwrap().collecting();
    while rig.p.boundary().is_some() {
        rig.step();
        if !collecting(&rig.p) {
            continue;
        }
        let now = rig.p.now;
        // 变化开不了编才单独取：只取回的任务派出去了，变化还留在手上，成品当场取走、发出
        let frames = rig.p.tx.stats().frames;
        assert_eq!(rig.p.encoding.hw().unwrap().due(), Some(now));
        rig.step();
        assert_eq!(rig.p.now, now, "取回不花时间");
        assert_eq!(rig.p.tx.stats().frames, frames + 1, "成品立即发出");
        // 同一刻已经为变化重新问过调度
        let hw = rig.p.encoding.hw().unwrap();
        assert!(!hw.wants_attempt(now, || false), "{now:?}");
        seen += 1;
    }
    assert!(seen > 0);
}

/// 变化能开编时不单独取回：成品随新任务一起回来，新任务不用空等自己的输出。
#[test]
fn an_admitted_change_brings_the_ready_output_back_itself() {
    let s = overlapping();
    let mut rig = Rig::new(&s);
    let mut seen = 0;
    while rig.p.boundary().is_some() {
        rig.step();
        // 编码不会不花时间：带着新变化的任务刚派出去就到点，只能是队首早已就绪
        let hw = rig.p.encoding.hw().unwrap();
        seen += u32::from(hw.busy() && !hw.collecting() && hw.due() == Some(rig.p.now));
    }
    assert!(seen > 0);
}

#[test]
fn collecting_removes_the_wait_for_the_next_submission() {
    let mut s = overlapping();
    let (_, soon) = simulate(&s);
    s.encode_output = EncodeOutput::VtAsyncNoCollect;
    let (_, late) = simulate(&s);
    // 首图很大，开头的成品要等网络腾空，两种做法都一样，不算
    let worst = |l: &OutputLog| {
        let after = l.waits.iter().filter(|w| w.submitted_us > 300_000);
        after.map(|w| w.ready_to_taken_us).max().unwrap()
    };
    assert!(worst(&late) > 10_000, "{}", worst(&late));
    assert_eq!(worst(&soon), 0);
}

fn simulate(s: &Scenario) -> (Outcome, OutputLog) {
    let o = run(s).unwrap();
    assert_eq!(o.bad, 0, "真实 H.264 必须都能解");
    // 每次等待都拆得开，各段加起来正好是它
    let totals: Vec<u64> = o.stages.iter().map(stages::Stages::total).collect();
    assert_eq!(totals, o.waits_us);
    let log = o.encode_output.clone().unwrap();
    // 每个成品恰好发成一帧，按提交顺序取走
    assert_eq!(log.waits.len(), usize::try_from(o.frames).unwrap());
    assert!(log
        .waits
        .windows(2)
        .all(|w| w[0].submitted_us < w[1].submitted_us));
    (o, log)
}

#[test]
fn short_encodes_return_with_their_own_job() {
    // 形状的最大值约 2.06 倍中位：8 ms 时最多 16.5 ms，窗口内都出得来
    let (o, log) = simulate(&scenario("fast", &[(Action::Scrolling, 60)], 8_000));
    assert!(o.frames >= 50, "{}", o.frames);
    assert!(log.waits.iter().all(|w| w.submit_to_ready_us <= NORMAL_US));
    assert!(log.waits.iter().all(|w| w.ready_to_taken_us == 0));
    assert_eq!(
        (log.empty_jobs, log.earlier_outputs, log.untaken),
        (0, 0, 0)
    );
}

/// 逐步推进一对端点，在每次任务结束、成品就绪附近检查状态。
struct Rig<'a> {
    p: Pair<'a>,
    net: Shared<Net<Packet>>,
    steps: Steps<Link>,
}

impl<'a> Rig<'a> {
    fn new(s: &'a Scenario) -> Self {
        let spec = Spec {
            motion: None,
            s,
            start: Time::ZERO,
            reverse: false,
            extra: 0,
        };
        let NetworkPlan::Layout1(links) = &s.network else {
            panic!("布局 1");
        };
        Self {
            p: Pair::new(&spec, 0, false).unwrap(),
            net: Shared::new(Net::new(s.seed), vec![0]),
            steps: Steps::new(links.clone()),
        }
    }

    /// 和 `drive` 同样的先后，走一轮。
    fn step(&mut self) {
        let boundary = self.p.boundary().unwrap();
        let when = [self.p.next_timer(), self.net.peek_time()]
            .into_iter()
            .flatten()
            .fold(boundary, Time::min);
        self.net.advance_to(when);
        self.p.arrive_at(when);
        if when == boundary {
            self.p.on_boundary(&mut self.net, &mut self.steps).unwrap();
            return;
        }
        self.p.wake(&mut self.net).unwrap();
        while self.net.peek_time().is_some_and(|t| t <= when) {
            let d = self.net.pop().unwrap();
            let (header, body) = decode_datagram(&d.payload.bytes).unwrap();
            let size = d.payload.bytes.len();
            self.p
                .deliver(&mut self.net, d.to, size, &header, body)
                .unwrap();
        }
        self.p.serve_output(&mut self.net).unwrap();
    }

    fn until(&mut self, mut stop: impl FnMut(&Pair<'_>) -> bool) {
        for _ in 0..10_000 {
            self.step();
            if stop(&self.p) {
                return;
            }
        }
        panic!("没有等到");
    }
}

#[test]
fn late_output_wakes_an_idle_session() {
    // 只有首图有变化。帧间隔 1 秒，常规节拍不会来帮忙取
    let mut s = scenario("late", &[(Action::Idle, 2)], 80_000);
    s.fps = 1;
    let delay = encode_time::Sampler::new(s.encode_time, s.seed, 0)
        .unwrap()
        .next_us();
    assert!(delay > LIMIT_US);
    let mut rig = Rig::new(&s);
    rig.step();
    assert!(rig.p.encoding.busy());
    rig.until(|p| !p.encoding.busy());
    assert_eq!(rig.p.now, Time(LIMIT_US), "没有新画面，等满上限后空手结束");
    assert_eq!(rig.p.tx.stats().frames, 0);
    assert!(!rig.p.pending);
    rig.until(|p| p.now >= Time(delay));
    assert_eq!(rig.p.now, Time(delay), "就绪的那一刻被唤醒");
    // 首图取回之前，没变的画面也会再提交一遍（产品没开“首图试取”时如此），带回的是第一次的成品
    rig.until(|p| p.tx.stats().frames == 1);
    assert_eq!(rig.p.now, Time(delay));
    let log = rig.p.encoding.hw_mut().unwrap().take_log();
    assert_eq!(log.waits.len(), 1);
    assert_eq!(log.waits[0].submitted_us, 0);
    assert_eq!(log.waits[0].submit_to_ready_us, delay);
    assert_eq!((log.empty_jobs, log.earlier_outputs), (1, 1));
}

#[test]
fn pending_changes_take_the_previous_output_one_behind() {
    // 每帧都变，每次都等不到：手上总有下一个变化，任务带回的是上一次提交
    let s = scenario("behind", &[(Action::Scrolling, 90)], 45_000);
    let (o, log) = simulate(&s);
    assert!(log.empty_jobs > 0 && log.earlier_outputs > 20, "{log:?}");
    assert!(log.waits.iter().any(|w| w.ready_to_taken_us > 0));
    // 采集到显示从成品自己的提交算起，不能短于它的“提交到就绪”
    let least = log
        .waits
        .iter()
        .map(|w| w.submit_to_ready_us)
        .min()
        .unwrap();
    assert!(o.phases[0].latency_ms.0 >= least as f64 / 1_000.0);
    assert_eq!(o.waits_us.len(), o.waits_end_us.len());
}

#[test]
fn a_change_during_the_wait_ends_the_job_at_the_normal_window() {
    let mut s = scenario("newer", &[(Action::Scrolling, 60)], 200_000);
    // 帧间隔 10 ms：等待期间一定有更新的画面
    s.fps = 100;
    let mut rig = Rig::new(&s);
    rig.step();
    rig.until(|p| p.now > Time::ZERO && p.encoding.ready() != Some(Time(LIMIT_US)));
    assert_eq!(rig.p.now, Time(10_000));
    assert_eq!(rig.p.encoding.ready(), Some(Time(NORMAL_US)));
}

#[test]
fn everything_submitted_is_taken_once_the_screen_stops() {
    let s = scenario(
        "settle",
        &[(Action::Scrolling, 30), (Action::Idle, 60)],
        45_000,
    );
    let (o, log) = simulate(&s);
    assert_eq!(log.untaken, 0, "{log:?}");
    // 首图以后从低尺寸升回原尺寸时重开编码会话，旧会话里的那一帧作废
    assert!(log.discarded <= 1, "{log:?}");
    assert!(o.phases[1].sharp_ms.is_some(), "停下后仍要补清晰");
}

#[test]
fn model_needs_a_real_encode_time() {
    let mut s = scenario("bad", &[(Action::Idle, 1)], 26_000);
    s.encode_time = encode_time::EncodeTime::Zero;
    assert!(run(&s).is_err());
}

/// 关着的时候和写死的旧基准一致：W18 前两个阶段（指针、滚动）各取 1 秒。
#[test]
fn off_is_the_default_and_leaves_no_trace() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/office-1223/W18.world");
    let mut s = world::World::load(std::path::Path::new(path))
        .unwrap()
        .scenario;
    assert_eq!(s.encode_output, EncodeOutput::Blocking);
    // 旧基准早于清晰起步
    s.sharp_start = false;
    s.phases.truncate(2);
    for p in &mut s.phases {
        p.frames = 30;
    }
    // 后来默认打开的几个改动本来就会改结果，关掉才能和当时比
    (s.small_copies, s.tail_probe) = (false, false);
    (s.limiter_proof, s.short_changes) = (false, false);
    (s.ack_probe, s.size_proof) = (false, false);
    s.key_loss_proof = false;
    let o = run(&s).unwrap();
    assert!(o.encode_output.is_none());
    assert_eq!(fingerprint(&o), W18_HEAD_FINGERPRINT);
}

/// 加异步模型之前的提交（a7895fd0）上算出来的指纹。
const W18_HEAD_FINGERPRINT: u64 = 0xd328_9b19_66a1_5ced;

#[test]
fn viewer_decode_time_is_part_of_the_wait_and_repeats_exactly() {
    let mut s = scenario("viewer", &[(Action::Scrolling, 60)], 8_000);
    s.encode_time = encode_time::EncodeTime::FieldHw;
    let (none, _) = simulate(&s);
    assert!(none.stages.iter().all(|w| w.decode + w.decode_queue == 0));
    s.decode_time = decode_time::DecodeTime::Direct;
    let (direct, _) = simulate(&s);
    assert!(!direct.stages.is_empty());
    assert!(direct.stages.iter().all(|w| w.decode == 1_300));
    s.decode_time = decode_time::DecodeTime::Readback;
    let (readback, log) = simulate(&s);
    let least = readback.stages.iter().map(|w| w.decode).min().unwrap();
    assert!(least >= 5_245, "{least}");
    let (again, log_again) = simulate(&s);
    assert_eq!(
        (fingerprint(&readback), log),
        (fingerprint(&again), log_again)
    );
    assert_eq!(readback.stages, again.stages);
}

/// 控制端解不过来：回报解码计时后，被控端按“解码排队限帧”放宽，队列不再越积越长；不回报就没有限。
#[test]
fn reported_decode_times_let_the_host_slow_down_for_a_busy_viewer() {
    let mut s = scenario("busy-viewer", &[(Action::Scrolling, 180)], 8_000);
    s.fps = 60;
    s.encode_time = encode_time::EncodeTime::FieldHw;
    s.decode_time = decode_time::DecodeTime::Direct;
    // 一秒后每帧要 26 ms
    s.decode_steps = decode_time::DecodeStep::parse_list("1000000/2000").unwrap();
    let run = |feedback: bool| {
        let mut s = s.clone();
        s.decode_feedback = feedback;
        let (o, _) = simulate(&s);
        let limited = o.sends.iter().filter(|f| f.decode_interval_us.is_some());
        let first = limited.map(|f| f.taken_us).min();
        let longest = o.decode.records.iter().map(|r| r.started.since(r.enqueued));
        (first, longest.max().unwrap())
    };
    let (never, growing) = run(false);
    let (first, bounded) = run(true);
    assert_eq!(never, None);
    assert!(
        first.is_some_and(|at| (1_000_000..1_600_000).contains(&at)),
        "{first:?}"
    );
    assert!(bounded * 2 < growing, "{bounded} {growing}");
}

/// 变化不落在帧拍上：源头随机，采到的时刻落在屏幕刷新上，被挡下的变化不等下一次变化就重查。
#[test]
fn an_off_beat_change_is_captured_at_the_next_refresh() {
    let phases = [(Action::Typing, 60), (Action::Scrolling, 90)];
    let mut s = scenario("off-beat", &phases, 14_000);
    s.fps = 30;
    s.arrival_jitter = true;
    s.session_fps = 60;
    let (o, _) = simulate(&s);
    assert!(o.stages.len() > 60);
    let seen = |keep: fn(&stages::Stages) -> bool| o.stages.iter().any(keep);
    assert!(o.stages.iter().all(|w| w.changed_us % HOST_TICK_US == 0));
    assert!(o.stages.iter().all(|w| w.capture <= HOST_TICK_US));
    assert!(seen(|w| w.capture < 4_000) && seen(|w| w.capture > 12_000));
    let again = simulate(&s).0;
    assert_eq!(again.waits_us, o.waits_us);
}

/// 60 帧的连续滚动，编码偶尔拖过一拍。节拍不随迟到的帧推迟时，采到的画面几乎不用等。
#[test]
fn steady_slots_stop_continuous_motion_from_waiting_out_of_phase() {
    let mut s = scenario("steady", &[(Action::Scrolling, 240)], 11_000);
    s.fps = 60;
    s.arrival_jitter = true;
    let mut cadence = |on: bool| {
        s.steady_slots = on;
        let (o, _) = simulate(&s);
        let sum: u64 = o.stages.iter().map(|w| w.blocked.cadence).sum();
        (sum, o.frames)
    };
    let (before, frames) = cadence(false);
    let (after, more) = cadence(true);
    assert!(after * 4 < before, "{before} {after}");
    assert!(more >= frames, "{frames} {more}");
}
