//! 被控会话期间把系统定时器精度调细（只有 Windows 需要）。
//!
//! Windows 默认的定时器精度是 15.6 ms：条件变量等待、tokio 的定时器到点都按这个粒度醒。受影响的不只是采集
//! （两帧之间等 16.7 ms 会变成 31 ms），还有发送：我们的节奏器每 2 ms 放一批包（`peerdesk_net::host` 的 `pace_tick`），
//! QUIC 的节奏器令牌用完后等约 1.6 ms 再发（`quinn-proto` 的 `connection/pacing.rs`）。精度是 15.6 ms 时，
//! QUIC 的节奏器每 15.6 ms 才放出一桶（一桶 = 最近最大送达速率 × 8 ms），大帧的发送速率被压到约 11 Mbps，
//! 而且送达速率越低桶越小，是正反馈（2026-12-05，`docs/research` 的发送闸门排查）。
//!
//! 所以这个精度要在**整个被控会话**期间保持，不能跟着采集读取器走：读取器会重开（换桌面、显示器睡了又醒、
//! 桌面复制丢了访问权），以前精度由读取器持有，重开的间隙里就回到 15.6 ms。现在由 [`crate::ScreenCapture`]
//! 持有：它是会话的画面来源，会话开始时建、会话结束时丢，读取器在它里面重开多少次都不影响。
//!
//! 做法照 Chrome：开始屏幕采集时打开高精度定时器（`content/browser/media/capture/desktop_capture_device.cc`
//! 的 `ScopedHighResolutionTimer`），结束时配对放开。Rust 的 `thread::sleep` 用的是高精度等待定时器，不受影响。
//! Windows 10 2004 起只影响本进程；Windows 11 上窗口看不见的进程默认不保证，所以采集时还关掉了“忽略定时器精度”的节能
//! （`windows.rs` 的 `no_power_throttling`）。

/// 持有期间系统定时器精度是 1 ms；丢弃时放开（和成功的那次打开配对）。别的系统上什么都不做。
#[derive(Debug)]
pub struct FineTimer {
    /// 打开成功时是配对的放开函数。
    release: Option<fn()>,
}

impl FineTimer {
    /// 把精度调到 1 ms。调不了只写一条警告（帧率可能被限在 30 帧左右，大帧发得慢），会话照常。
    #[must_use]
    pub fn hold() -> Self {
        #[cfg(windows)]
        {
            Self::with(crate::sys::fine_timer_begin, crate::sys::fine_timer_end)
        }
        #[cfg(not(windows))]
        {
            Self::none()
        }
    }

    /// 什么都不持有（不需要调精度的系统、测试）。
    #[must_use]
    pub const fn none() -> Self {
        Self { release: None }
    }

    /// `begin` 成功（返回真）才在丢弃时调 `end`。
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    pub(crate) fn with(begin: fn() -> bool, end: fn()) -> Self {
        if begin() {
            Self { release: Some(end) }
        } else {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                log::warn!("没能把系统定时器精度调到 1 ms：帧率可能被限在 30 帧左右，大帧会发得慢");
            });
            Self::none()
        }
    }

    /// 现在是不是持有着。
    #[must_use]
    pub const fn held(&self) -> bool {
        self.release.is_some()
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        if let Some(end) = self.release.take() {
            end();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn release_is_paired_with_a_successful_begin() {
        static BEGUN: AtomicU32 = AtomicU32::new(0);
        static ENDED: AtomicU32 = AtomicU32::new(0);
        fn begin() -> bool {
            BEGUN.fetch_add(1, Ordering::Relaxed);
            true
        }
        fn end() {
            ENDED.fetch_add(1, Ordering::Relaxed);
        }
        let timer = FineTimer::with(begin, end);
        assert!(timer.held());
        assert_eq!(
            (BEGUN.load(Ordering::Relaxed), ENDED.load(Ordering::Relaxed)),
            (1, 0)
        );
        drop(timer);
        assert_eq!(
            (BEGUN.load(Ordering::Relaxed), ENDED.load(Ordering::Relaxed)),
            (1, 1)
        );
    }

    #[test]
    fn a_failed_begin_is_never_released() {
        static ENDED: AtomicU32 = AtomicU32::new(0);
        fn begin() -> bool {
            false
        }
        fn end() {
            ENDED.fetch_add(1, Ordering::Relaxed);
        }
        // 两次都失败：只警告一次，都不放开
        for _ in 0..2 {
            let timer = FineTimer::with(begin, end);
            assert!(!timer.held());
        }
        assert_eq!(ENDED.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn nothing_is_held_where_it_is_not_needed() {
        assert!(!FineTimer::none().held());
        // 测试构建不动系统设置以外的东西；非 Windows 上 hold 什么都不做
        #[cfg(not(windows))]
        assert!(!FineTimer::hold().held());
    }
}
