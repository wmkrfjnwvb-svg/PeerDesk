use super::*;

const MS: u64 = 1_000;

/// 不停地更新：每 `step` 微秒一次，往返固定，返回最后的速率。
fn run(rate: &mut SideRate, from: u64, to: u64, step: u64, rtt: u64, video: Option<Video>) {
    let mut t = from;
    while t <= to {
        rate.update(Time(t), rtt, video);
        t += step;
    }
}

#[test]
fn window_grows_one_packet_per_rtt_when_no_queue() {
    let mut r = SideRate::new();
    // 往返一直 40 ms（没有排队）：10 个往返后窗口约多 10 个包
    run(&mut r, 0, 400 * MS, 10 * MS, 40 * MS, None);
    let grown = r.window() - INITIAL_WINDOW;
    assert!((9 * MSS..=11 * MSS).contains(&grown), "{grown}");
    assert_eq!(r.queue_us(), 0);
    // 速率 = 窗口 / 往返
    assert_eq!(r.rate_bps(), r.window() * 8 * 1_000_000 / (40 * MS));
}

#[test]
fn queue_over_twice_the_target_halves_the_window_per_rtt() {
    let mut r = SideRate::new();
    run(&mut r, 0, 4_000 * MS, 10 * MS, 40 * MS, None);
    let before = r.window();
    // 往返升到 40 + 30 ms（排队 30 ms = 两倍目标）：一次按整个往返更新，窗口减半
    let t0 = 4_000 * MS;
    r.update(Time(t0 + 70 * MS), 70 * MS, None);
    let after = r.window();
    assert!(after.abs_diff(before / 2) <= MSS, "{before} -> {after}");
    // 分两次（各半个往返）更新：复利，约为 (3/4)² = 0.5625
    let mut s = SideRate::new();
    run(&mut s, 0, 4_000 * MS, 10 * MS, 40 * MS, None);
    s.update(Time(t0 + 35 * MS), 70 * MS, None);
    s.update(Time(t0 + 70 * MS), 70 * MS, None);
    assert!(
        s.window().abs_diff(before * 9 / 16) <= MSS,
        "{before} -> {}",
        s.window()
    );
    assert_eq!(r.queue_us(), 30 * MS);
}

#[test]
fn queue_between_target_and_double_cuts_in_proportion() {
    let mut r = SideRate::new();
    run(&mut r, 0, 4_000 * MS, 10 * MS, 40 * MS, None);
    let before = r.window();
    // 排队 22.5 ms：超出目标一半，一个往返减 1/4
    let t0 = 4_000 * MS;
    r.update(Time(t0 + 62_500), 62_500, None);
    let after = r.window();
    let expect = before - before / 4;
    assert!(
        after.abs_diff(expect) <= MSS,
        "{before} -> {after}, want ~{expect}"
    );
}

#[test]
fn window_never_below_two_packets() {
    let mut r = SideRate::new();
    run(&mut r, 0, 10_000 * MS, 50 * MS, 40 * MS, None);
    // 往返一直很高（还在最小往返的记忆期内）：窗口一路收到两个包
    run(&mut r, 10_050 * MS, 15_000 * MS, 50 * MS, 500 * MS, None);
    assert_eq!(r.window(), 2 * MSS);
    // 两个包的窗口在 500 ms 往返上低于下限：按下限
    assert_eq!(r.rate_bps(), FLOOR_BPS);
}

#[test]
fn busy_video_drops_to_the_floor_at_once_and_active_video_lowers_the_target() {
    let mut r = SideRate::new();
    let idle = Some(Video { busy: false });
    let busy = Some(Video { busy: true });
    // 画面一直静止：只看延迟，窗口一路涨
    run(&mut r, 0, 20_000 * MS, 10 * MS, 20 * MS, idle);
    let free = r.rate_bps();
    assert!(free > 5_000_000, "{free}");
    // 画面开始发：下一次更新就降到下限
    r.update(Time(20_010 * MS), 20 * MS, busy);
    assert_eq!(r.rate_bps(), FLOOR_BPS);
    // 桶里的令牌也不超过下限速率的桶深（两个包）
    assert!(r.take(usize::MAX) <= 2 * 1_200);
    // 一帧发完：回到按延迟算的速率
    r.update(Time(20_020 * MS), 20 * MS, idle);
    assert!(r.rate_bps() > 5_000_000, "{}", r.rate_bps());
    // 画面活跃时排队 10 ms 已经超过目标（5 ms）：收窗；静止时同样的排队还在目标以内：加窗
    let before = r.window();
    r.update(Time(20_050 * MS), 30 * MS, idle);
    assert!(r.window() < before, "{before} -> {}", r.window());
    let mut still = SideRate::new();
    run(&mut still, 0, 20_000 * MS, 10 * MS, 20 * MS, idle);
    let before = still.window();
    still.update(Time(20_030 * MS), 30 * MS, idle);
    assert!(still.window() > before);
    // 一秒没再发：算静止，目标回到 15 ms
    let w = r.window();
    r.update(Time(21_030 * MS), 30 * MS, idle);
    assert!(r.window() > w);
}

#[test]
fn old_minimum_rtt_is_forgotten_after_the_window() {
    let mut r = SideRate::new();
    r.update(Time(0), 20 * MS, None);
    // 之后往返一直 60 ms：10 秒内排队算 40 ms，过了 10 秒新的最小往返是 60 ms，排队回到 0
    r.update(Time(5_000 * MS), 60 * MS, None);
    assert_eq!(r.queue_us(), 40 * MS);
    r.update(Time(10_500 * MS), 60 * MS, None);
    assert_eq!(r.queue_us(), 0);
    // 同一秒里的更小值替换这一格
    r.update(Time(10_600 * MS), 50 * MS, None);
    r.update(Time(10_700 * MS), 60 * MS, None);
    assert_eq!(r.queue_us(), 10 * MS);
}

#[test]
fn idle_gap_counts_as_at_most_one_rtt() {
    let mut a = SideRate::new();
    a.update(Time(0), 40 * MS, None);
    // 隔了 1 分钟才又有数据要发：窗口只按一个往返涨，令牌不超过桶深
    a.update(Time(60_000 * MS), 40 * MS, None);
    assert_eq!(a.window(), INITIAL_WINDOW + MSS);
    let depth = (a.rate_bps() * DEPTH_US / 8_000_000).max(2 * MSS);
    assert!(a.take(usize::MAX) as u64 <= depth);
}

#[test]
fn tokens_are_handed_out_a_packet_at_a_time_or_the_small_rest() {
    let mut r = SideRate::new();
    r.update(Time(0), 40 * MS, None);
    // 刚开始桶是空的：不给，告诉要等多久
    assert_eq!(r.take(10_000), 0);
    let wait = r.wait_us(10_000);
    assert_eq!(wait, (MSS * 8_000_000).div_ceil(r.rate_bps()));
    // 等够了：至少一个包
    r.update(Time(wait), 40 * MS, None);
    let got = r.take(10_000);
    assert!(got >= 1_200, "{got}");
    // 不到一个包的剩余：令牌够就全给
    r.update(Time(wait + 2 * MS), 40 * MS, None);
    let small = r.take(100);
    assert!(small == 100 || r.wait_us(100) > 0);
    // 不要就不给
    assert_eq!(r.take(0), 0);
    assert_eq!(SideRate::default().rate_bps(), FLOOR_BPS);
}

#[test]
fn helpers_saturate_and_never_divide_by_zero() {
    assert_eq!(mul_div(u64::MAX, u64::MAX, 1), u64::MAX);
    assert_eq!(mul_div(10, 10, 0), 100);
    assert_eq!(per_second(1, 1), 1_000_000);
    assert_eq!(bytes_in(8_000_000, 1_000_000), 1_000_000);
}

/// 一个流体瓶颈：容量 `cap_bps`、基础往返 `base_us`；旁路一直有数据要发，每 `step` 微秒能发多少发多少。
/// 返回（送达比例 ‰，稳定后排队的最大值微秒）。
fn bottleneck(cap_bps: u64, base_us: u64, video: Option<Video>, seconds: u64) -> (u64, u64) {
    bottleneck_with(cap_bps, base_us, seconds, |_| video)
}

/// 同上，画面的状态按时刻（微秒）给。
fn bottleneck_with(
    cap_bps: u64,
    base_us: u64,
    seconds: u64,
    video_at: impl Fn(u64) -> Option<Video>,
) -> (u64, u64) {
    let step = 2 * MS;
    let mut r = SideRate::new();
    let mut queue_bytes = 0u64;
    let mut delivered = 0u64;
    let mut worst_queue = 0u64;
    let end = seconds * 1_000 * MS;
    let mut t = 0;
    while t < end {
        let queue_us = queue_bytes * 8_000_000 / cap_bps;
        r.update(Time(t), base_us + queue_us, video_at(t));
        queue_bytes += r.take(usize::MAX) as u64;
        let out = (cap_bps * step / 8_000_000).min(queue_bytes);
        queue_bytes -= out;
        delivered += out;
        if t > 3_000 * MS {
            worst_queue = worst_queue.max(queue_us);
        }
        t += step;
    }
    let possible = cap_bps * seconds / 8;
    (delivered * 1000 / possible, worst_queue)
}

#[test]
fn alone_on_the_link_it_fills_it_without_a_deep_queue() {
    // 10 Mbps、往返 40 ms：没有画面时用满链路，排队稳定在目标附近（不灌满）
    let (share, queue) = bottleneck(10_000_000, 40 * MS, None, 20);
    assert!(share >= 850, "送达 {share}‰");
    assert!(queue <= 2 * TARGET_QUEUE_US, "排队 {queue} us");
    // 局域网：往返 2 ms、100 Mbps
    let (share, queue) = bottleneck(100_000_000, 2 * MS, None, 20);
    assert!(share >= 850, "送达 {share}‰");
    assert!(queue <= 2 * TARGET_QUEUE_US, "排队 {queue} us");
}

/// 画面活跃：每 33 ms 发一帧，每帧在发的时间占 `busy_ms`。
fn active(busy_ms: u64) -> impl Fn(u64) -> Option<Video> {
    move |t| {
        Some(Video {
            busy: (t / MS) % 33 < busy_ms,
        })
    }
}

#[test]
fn next_to_active_video_it_uses_the_gaps_and_keeps_the_queue_short() {
    // 每帧发 5 ms：旁路在空闲里发，排队不超过活跃目标的两倍
    let (share, queue) = bottleneck_with(10_000_000, 40 * MS, 20, active(5));
    assert!(share >= 400, "送达 {share}‰");
    assert!(queue <= 2 * ACTIVE_TARGET_QUEUE_US, "排队 {queue} us");
}

#[test]
fn next_to_still_video_it_fills_the_link_like_alone() {
    let still = Some(Video { busy: false });
    let (share, queue) = bottleneck(10_000_000, 40 * MS, still, 20);
    assert!(share >= 850, "送达 {share}‰");
    assert!(queue <= 2 * TARGET_QUEUE_US, "排队 {queue} us");
}
