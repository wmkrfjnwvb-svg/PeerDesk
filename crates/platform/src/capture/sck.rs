//! ScreenCaptureKit 使用的时间换算。Linux 上也测试刷新率边界和两种 Mach 时基。
use std::time::Duration;

/// 每次打开会话时选定，采集线程重开读取器时继续使用自己的副本。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Settings {
    pub low_latency: bool,
    exact: bool,
}

impl Settings {
    /// 默认用新采集。设了 `PEERDESK_SCK_BASELINE`，或者低延迟路径整体关掉（见 `peerdesk_net::latency`）才退回。
    fn choose(low_latency: bool, baseline: bool, exact: bool) -> Self {
        Self {
            low_latency: low_latency && !baseline,
            exact,
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn from_env() -> Self {
        Self::choose(
            peerdesk_net::latency::enabled(),
            std::env::var_os("PEERDESK_SCK_BASELINE").is_some(),
            std::env::var_os("PEERDESK_SCK_EXACT_INTERVAL").is_some(),
        )
    }

    pub(crate) fn interval(self, fps: i32, hz: f64) -> (i64, i32) {
        interval(fps, hz, self.exact, !self.low_latency)
    }
}

/// 参照 OBS #11896，每隔 n 次刷新取一帧时只让出 0.1 个刷新周期。
/// 例如 120 Hz 采 60 fps 允许间隔为 1.9 个刷新周期，仍挡住第 1 次刷新。
/// 刷新率未知、不接近整数倍、低帧率或强制精确间隔时保持原值。
pub(crate) fn interval(fps: i32, hz: f64, exact: bool, baseline: bool) -> (i64, i32) {
    if !exact && (30..=240).contains(&fps) {
        let max_multiple = if baseline { 1 } else { 4 };
        for n in 1..=max_multiple {
            let refresh = fps * n;
            let limit = f64::from(refresh);
            if refresh <= 240 && (limit * 0.99..=limit).contains(&hz) {
                return (i64::from(n * 10 - 1), refresh * 10);
            }
        }
    }
    (1, fps)
}

/// 系统时间戳是 Mach ticks，不能直接当作纳秒，不能跨时钟相减。
pub(crate) fn age(display: u64, now: u64, numer: u32, denom: u32) -> Option<Duration> {
    if display == 0 || numer == 0 {
        return None;
    }
    let ns = (u128::from(now.checked_sub(display)?) * u128::from(numer))
        .checked_div(u128::from(denom))?;
    Some(Duration::from_nanos(u64::try_from(ns).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_capture_is_used_unless_either_switch_is_off() {
        assert!(Settings::choose(true, false, false).low_latency);
        assert!(!Settings::choose(true, true, false).low_latency);
        assert!(!Settings::choose(false, false, false).low_latency);
    }

    #[test]
    fn each_open_retains_its_session_settings() {
        let opener = |low_latency| {
            let settings = Settings::choose(low_latency, false, false);
            move |hz| (settings.low_latency, settings.interval(60, hz))
        };
        let fast = opener(true);
        let normal = opener(false);
        for _ in 0..3 {
            assert_eq!(normal(120.0), (false, (1, 60)));
            assert_eq!(fast(120.0), (true, (19, 1200)));
            // 关闭新优化仍然保留基准版的同频保护。
            assert_eq!(normal(60.0), (false, (9, 600)));
            assert_eq!(fast(0.0), (true, (1, 60)));
        }
    }

    #[test]
    fn margin_only_for_matched_refresh_or_close_multiples() {
        for hz in [59.94, 60.0] {
            assert_eq!(interval(60, hz, false, false), (9, 600));
            assert_eq!(interval(60, hz, false, true), (9, 600));
            assert_eq!(interval(60, hz, true, false), (1, 60));
        }
        for hz in [0.0, 50.0, 75.0, 118.79, 120.01, 144.0, f64::NAN] {
            assert_eq!(interval(60, hz, false, false), (1, 60));
        }
        for hz in [119.88, 120.0] {
            assert_eq!(interval(60, hz, false, false), (19, 1200));
            assert_eq!(interval(60, hz, false, true), (1, 60));
            assert_eq!(interval(60, hz, true, false), (1, 60));
            assert_eq!(interval(30, hz, false, false), (39, 1200));
        }
        assert_eq!(interval(120, 120.0, false, false), (9, 1200));
        assert_eq!(interval(15, 60.0, false, false), (1, 15));
        assert_eq!(interval(120, 360.0, false, false), (1, 120));
    }

    #[test]
    fn bounded_jitter_preserves_the_first_eligible_refresh() {
        // 仅模拟按上次已交付时刻节流，单位为每个刷新周期的 1/1000。
        // 每批目标帧间交替 5% 的偏差，检查逐帧位置，不能靠多采来弥补漏采。
        for (fps, n, old_count) in [(30, 2, 451), (60, 2, 451), (60, 3, 501), (30, 4, 526)] {
            let hz = fps * n;
            let tick = |i: i32, jitter: i32| i64::from(i * 1000 + (i / n % 2) * jitter);
            let accept = |baseline, jitter| {
                let (num, denom) = interval(fps, f64::from(hz), false, baseline);
                let mut previous = None;
                (0..600 * n)
                    .filter(|&i| {
                        let now = tick(i, jitter);
                        let ready = previous.is_none_or(|last| {
                            (now - last) * i64::from(denom) >= num * 1000 * i64::from(hz)
                        });
                        if ready {
                            previous = Some(now);
                        }
                        ready
                    })
                    .collect::<Vec<_>>()
            };
            let p95 = |frames: &[i32]| {
                let mut gaps = frames
                    .iter()
                    .zip(frames.iter().skip(1))
                    .map(|(&a, &b)| tick(b, 50) - tick(a, 50))
                    .collect::<Vec<_>>();
                gaps.sort_unstable();
                gaps.get((gaps.len() * 95 - 1) / 100).copied()
            };
            let target = (0..600).map(|i| i * n).collect::<Vec<_>>();
            assert_eq!(accept(true, 0), target);
            assert_eq!(accept(false, 0), target);
            let old = accept(true, 50);
            let new = accept(false, 50);
            assert_eq!(old.len(), old_count);
            assert_eq!(new, target);
            assert_eq!(p95(&old), Some(i64::from(n + 1) * 1000));
            assert_eq!(p95(&new), Some(i64::from(n) * 1000 + 50));
        }
    }

    #[test]
    fn display_ticks_reject_missing_future_or_invalid_clock() {
        assert_eq!(age(5, 1005, 1, 1), Some(Duration::from_micros(1)));
        assert_eq!(age(5, 29, 125, 3), Some(Duration::from_micros(1)));
        assert_eq!(age(0, 10, 1, 1), None);
        assert_eq!(age(11, 10, 1, 1), None);
        assert_eq!(age(5, 10, 1, 0), None);
        assert_eq!(age(1, u64::MAX, u32::MAX, 1), None);
    }
}
