//! 画面、终端、文件三条连接之间的限速（F4，`docs/research/F4-flow-control.md`）：排队延迟的估计。
//!
//! 文件、终端的发送端按“瓶颈里现在排了多久”控速（类似 LEDBAT，RFC 6817）。QUIC 没有单向时间戳，
//! 这里用往返：
//! - **基准**：每分钟一个最小值，留最近 [`BASE_MINUTES`] 个，取其中最小（RFC 6817 §2.4.2、§2.5 的
//!   BASE_HISTORY = 10）。不用“最近 10 秒”：文件把队列顶住超过 10 秒时，最小值会把自己的排队算进去，
//!   基准往上漂、排队越来越长。路径变长时要 [`BASE_MINUTES`] 分钟才跟上（RFC 6817 §2.5 说明了这个代价）。
//! - **当前**：最近一个过滤窗口里的最小值（RFC 6817 的 CURRENT_FILTER），滤掉对方推迟确认、
//!   本机调度带来的单个偏大的样本。窗口是一个基准往返，夹在 [`FILTER_MIN_US`] 和 [`FILTER_MAX_US`] 之间。
//! - **排队** = 当前 − 基准。
//!
//! 样本是谁的往返由调用方决定：同一对端、同一条路径的几条连接可以把样本喂给同一个估计
//! （画面、终端连接大部分时间空闲，它们的往返最干净）；路径不同不能合（RFC 8699 §5.1）。

use std::collections::VecDeque;

use crate::Time;

/// 基准留几个一分钟的最小值（RFC 6817 的 BASE_HISTORY）。
pub const BASE_MINUTES: u64 = 10;

/// 一分钟（微秒）。
const MINUTE_US: u64 = 60_000_000;

/// 过滤窗口的下限（微秒）：往返很短时也至少看这么久，确认延迟（对方攒两个包再确认）在里面能被滤掉。
pub const FILTER_MIN_US: u64 = 20_000;

/// 过滤窗口的上限（微秒）：往返很长时不等那么久，排队上升要及时看到。
pub const FILTER_MAX_US: u64 = 100_000;

/// 排队延迟的估计。
#[derive(Debug, Clone, Default)]
pub struct QueueEstimate {
    /// （第几分钟，这一分钟里最小的往返微秒），按时间先后，最多 [`BASE_MINUTES`] 个。
    minutes: VecDeque<(u64, u64)>,
    /// 过滤窗口里的样本（时刻，往返微秒），按时间先后。
    recent: VecDeque<(Time, u64)>,
}

impl QueueEstimate {
    /// 新的估计（还没有样本）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 在 `now` 量到一个往返 `rtt_us`。
    pub fn add(&mut self, now: Time, rtt_us: u64) {
        let minute = now.micros() / MINUTE_US;
        match self.minutes.back_mut() {
            Some((m, min)) if *m == minute => *min = (*min).min(rtt_us),
            Some(_) | None => {
                self.minutes.push_back((minute, rtt_us));
                // 只留最近 BASE_MINUTES 分钟（中间没有样本的分钟也算过去了）
                let oldest = minute.saturating_sub(BASE_MINUTES - 1);
                while self.minutes.front().is_some_and(|(m, _)| *m < oldest) {
                    self.minutes.pop_front();
                }
            }
        }
        self.recent.push_back((now, rtt_us));
        let window = self.window_us();
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now.since(*at) > window)
        {
            self.recent.pop_front();
        }
    }

    /// 基准往返（微秒）：最近 [`BASE_MINUTES`] 分钟里最小的往返；没有样本时为 `None`。
    #[must_use]
    pub fn base_us(&self) -> Option<u64> {
        self.minutes.iter().map(|(_, min)| *min).min()
    }

    /// 过滤窗口（微秒）：一个基准往返，夹在 [`FILTER_MIN_US`] 和 [`FILTER_MAX_US`] 之间。
    #[must_use]
    pub fn window_us(&self) -> u64 {
        self.base_us()
            .unwrap_or(FILTER_MAX_US)
            .clamp(FILTER_MIN_US, FILTER_MAX_US)
    }

    /// 当前往返（微秒）：过滤窗口里的最小值；没有样本时为 `None`。
    #[must_use]
    pub fn current_us(&self) -> Option<u64> {
        self.recent.iter().map(|(_, rtt)| *rtt).min()
    }

    /// 排队延迟（微秒）= 当前 − 基准；没有样本时为 `None`。
    #[must_use]
    pub fn queue_us(&self) -> Option<u64> {
        Some(self.current_us()?.saturating_sub(self.base_us()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1000;

    #[test]
    fn nothing_is_known_before_the_first_sample() {
        let q = QueueEstimate::new();
        assert_eq!(
            (q.base_us(), q.current_us(), q.queue_us()),
            (None, None, None)
        );
        assert_eq!(q.window_us(), FILTER_MAX_US);
    }

    #[test]
    fn queue_is_the_filtered_current_minus_the_base() {
        let mut q = QueueEstimate::new();
        q.add(Time::from_millis(0), 50 * MS);
        assert_eq!(q.queue_us(), Some(0));
        assert_eq!(q.window_us(), 50 * MS);
        // 排队涨上去：窗口（50 ms）过了以后当前值是新的最小
        for t in (10..=70).step_by(10) {
            q.add(Time::from_millis(t), 80 * MS);
        }
        assert_eq!(q.current_us(), Some(80 * MS));
        assert_eq!(q.queue_us(), Some(30 * MS));
        // 单个偏大的样本（对方推迟确认）被窗口里更小的盖住
        q.add(Time::from_millis(75), 105 * MS);
        assert_eq!(q.queue_us(), Some(30 * MS));
    }

    #[test]
    fn the_filter_window_is_one_base_rtt_within_limits() {
        let mut short = QueueEstimate::new();
        short.add(Time::ZERO, 2 * MS);
        assert_eq!(short.window_us(), FILTER_MIN_US);
        let mut long = QueueEstimate::new();
        long.add(Time::ZERO, 600 * MS);
        assert_eq!(long.window_us(), FILTER_MAX_US);
    }

    #[test]
    fn the_base_keeps_ten_minute_minima_and_forgets_older_ones() {
        let mut q = QueueEstimate::new();
        q.add(Time::from_millis(1_000), 40 * MS);
        // 之后 9 分钟一直排着队（往返 90 ms）：基准还是 40，不会漂上去
        for minute in 1..10u64 {
            q.add(Time(minute * MINUTE_US), 90 * MS);
        }
        assert_eq!(q.base_us(), Some(40 * MS));
        // 第 11 分钟：最早那一分钟出了历史，基准换成剩下的最小
        q.add(Time(10 * MINUTE_US), 90 * MS);
        assert_eq!(q.base_us(), Some(90 * MS));
        // 同一分钟里只留最小
        q.add(Time(10 * MINUTE_US + 1), 70 * MS);
        q.add(Time(10 * MINUTE_US + 2), 95 * MS);
        assert_eq!(q.base_us(), Some(70 * MS));
        // 中间空了很久：旧的分钟全部过期
        q.add(Time(100 * MINUTE_US), 30 * MS);
        assert_eq!(q.base_us(), Some(30 * MS));
        assert_eq!(q.minutes.len(), 1);
    }
}
