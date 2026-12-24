//! ScreenCaptureKit 使用的时间换算。Linux 上也测试刷新率边界和两种 Mach 时基。
use std::time::Duration;

/// 与屏幕同频时留出刷新抖动余量，避免一帧略早到达就被节流掉。
/// 参照 OBS #11896。刷新率未知、屏幕比采集上限快或用户限制低帧率时保留原值。
pub(crate) fn interval(fps: i32, hz: f64, legacy: bool) -> (i64, i32) {
    let limit = f64::from(fps);
    if !legacy && (30..=240).contains(&fps) && (limit * 0.99..=limit).contains(&hz) {
        (9, fps * 10)
    } else {
        (1, fps)
    }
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
    fn margin_only_for_matched_refresh() {
        for hz in [59.94, 60.0] {
            assert_eq!(interval(60, hz, false), (9, 600));
            assert_eq!(interval(60, hz, true), (1, 60));
        }
        for hz in [0.0, 50.0, 75.0, 120.0, f64::NAN] {
            assert_eq!(interval(60, hz, false), (1, 60));
        }
        assert_eq!(interval(120, 120.0, false), (9, 1200));
        assert_eq!(interval(15, 15.0, false), (1, 15));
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
