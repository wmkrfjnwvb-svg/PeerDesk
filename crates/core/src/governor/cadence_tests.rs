//! 只隔离起编时钟。每一拍有新画面，编码在下一拍前完成，没有网络、预算或 CPU 瓶颈。

use super::*;
use crate::view_fps::ViewFps;

const RATES: [u32; 5] = [30, 60, 144, 240, 360];

fn capture(g: &mut FpsGovernor, at: Time) -> bool {
    if !g.due(at) {
        return false;
    }
    g.on_start(at);
    g.on_frame(at.plus(100), 100, false, 100, 1000, None);
    true
}

fn count(mut g: FpsGovernor, source: u32, seconds: u32, integral_tick: bool) -> u32 {
    let mut accepted = 0;
    let hz = u64::from(source);
    for i in 0..u64::from(seconds * source) {
        // 世界和主机定时器按整数微秒周期唤醒，外部采集也可能按绝对时间唤醒。
        let at = if integral_tick {
            i * (1_000_000 / hz)
        } else {
            i * 1_000_000 / hz
        };
        if capture(&mut g, Time(at)) {
            // 用绝对时刻交叉相乘检验每个起点。允许提前 1/10 周期，不额外放宽取整误差。
            let cap = u64::from(g.fps());
            assert!(u64::from(accepted) * 1_000_000 <= at * cap + 100_000);
            accepted += 1;
        }
    }
    accepted
}

#[test]
fn every_fixed_rate_uses_the_available_source_ticks() {
    for source in RATES {
        for target in RATES {
            let g = FpsGovernor::with_policy(target, &ContentPolicy::FIXED_TARGET);
            // 从最后一个可用源帧的绝对时间算应到的节拍数，首帧在零时刻。
            // 既有 10% 单拍提前量会使 360 → 30 在 9.997222 秒就能开编第 301 帧。
            let source_frames = u64::from(source) * 10;
            let expected = |last| {
                let slots = (last * u64::from(target) + 100_000_u64) / 1_000_000_u64 + 1;
                source_frames.min(slots)
            };
            let exact_end = (source_frames - 1) * 1_000_000 / u64::from(source);
            let exact = count(g.clone(), source, 10, false);
            assert_eq!(
                u64::from(exact),
                expected(exact_end),
                "{source} → {target}，绝对时间"
            );
            let tick_end = (source_frames - 1) * (1_000_000 / u64::from(source));
            let ticks = count(g, source, 10, true);
            assert_eq!(
                u64::from(ticks),
                expected(tick_end),
                "{source} → {target}，整数微秒周期"
            );
        }
    }
}

#[test]
fn manual_viewer_limits_share_the_host_clock() {
    for (source, limit, per_second) in [
        (360, ViewFps::Fps144, 144),
        (144, ViewFps::Fps60, 60),
        (60, ViewFps::Fps30, 30),
    ] {
        let mut g = FpsGovernor::new(source);
        g.set_view_fps(limit);
        assert_eq!(count(g, source, 60, false), per_second * 60);
    }
}

#[test]
fn a_late_wake_never_releases_a_backlog() {
    let mut g = FpsGovernor::with_policy(60, &ContentPolicy::FIXED_TARGET);
    assert!(capture(&mut g, Time::ZERO));
    assert!(capture(&mut g, Time(31_000)));
    assert!(!g.due(Time(31_100)));
    assert!(capture(&mut g, Time(5_000_000)));
    assert!(!g.due(Time(5_014_000)));
    assert!(capture(&mut g, Time(5_016_666)));
}

#[test]
fn fixed_144_uses_alternating_360_hz_ticks_without_repeating_a_source_frame() {
    let mut g = FpsGovernor::with_policy(144, &ContentPolicy::FIXED_TARGET);
    let ticks: Vec<_> = (0..16)
        .filter(|i| capture(&mut g, Time(i * (1_000_000 / 360))))
        .collect();
    assert_eq!(ticks, [0, 3, 5, 8, 10, 13, 15]);
}

#[test]
fn default_timing_still_uses_each_actual_start_with_early_and_late_wakes() {
    for fps in RATES {
        let mut g = FpsGovernor::new(fps);
        let threshold = (1_000_000 / u64::from(fps)) * 9 / 10;
        let mut last = None;
        for i in 0..3600 {
            let at = Time(i * 1_000_000 / 360 + i * 293 % 1000);
            let due = last.is_none_or(|start| at.since(start) >= threshold);
            assert_eq!(capture(&mut g, at), due, "{fps} fps, 第 {i} 拍");
            if due {
                last = Some(at);
            }
        }
    }
}

/// 理想的周期定时器仅在下一整数毫秒唤醒。保留每拍原始相位，不假定平台一定能达到它。
#[test]
fn millisecond_timer_quantization_does_not_skip_regular_high_refresh_frames() {
    for fps in RATES {
        let mut g = FpsGovernor::with_policy(fps, &ContentPolicy::FIXED_TARGET);
        for i in 0..u64::from(fps) * 10 {
            let deadline = i * 1_000_000 / u64::from(fps);
            let wake = Time(deadline.div_ceil(1000) * 1000);
            assert!(
                capture(&mut g, wake),
                "{fps} fps 第 {i} 拍在 {wake:?} 被跳过"
            );
        }
    }
}
