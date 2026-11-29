//! 应用受限（ALR，application-limited region）检测：发送端自己发得比估计少很多时，
//! 送达速率不代表链路能力，丢包估计不拿它当依据，探测控制器定期探一探上限。
//!
//! 照 WebRTC `modules/congestion_controller/goog_cc/alr_detector.cc`：按估计的 80% 攒预算（最多 500 ms 的量），
//! 发出去的字节从预算里扣；预算剩下 40% 以上 → 进入 ALR，欠到 −60% 以下 → 退出。
//!
//! 参数是 WebRTC 现在的默认值：`AlrDetectorConfig` 先读屏幕共享的实验 `WebRTC-ProbingScreenshareBwe`
//! （`alr_detector.cc:30-53`），这个实验已经默认打开、参数固定为 `"1.0,2875,80,40,-60,3"`
//! （`rtc_base/experiments/alr_experiment.cc:25,52-56`），所以所有流都用 80 / 40 / −60。
//! 以前照的是老默认值 65 / 80 / 50：丢包的链路上纠错和重传把发送量撑到估计的六七成，永远判不成应用受限，
//! 应用受限的定期探测就不发，码率卡在起步值（2026-11-29，ms-02560 一整场 1.1 Mbps，链路 8 Mbps）。
//! 屏幕静止时没有包发，会话循环每 25 ms 调一次 [`Alr::on_tick`] 让预算照常累积。

use crate::time::Time;

/// 门限（千分比）：预算按估计的多少累积、剩多少以上进入、剩多少以下退出。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Thresholds {
    usage: u64,
    start: i64,
    stop: i64,
}

/// WebRTC 现在的默认值（`alr_bandwidth_usage_percent` 80、`alr_start_budget_level_percent` 40、
/// `alr_stop_budget_level_percent` −60：欠下预算才退出）。
const WEBRTC: Thresholds = Thresholds {
    usage: 800,
    start: 400,
    stop: -600,
};
/// 经典算法（`ClassicV1`）一直用的老默认值 65 / 80 / 50。它已经按这组量过、调过，换掉经典算法之前不动它。
const CLASSIC: Thresholds = Thresholds {
    usage: 650,
    start: 800,
    stop: 500,
};
/// 预算最多攒多久的量（微秒）。
const WINDOW_US: u64 = 500_000;

/// 应用受限检测。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alr {
    thresholds: Thresholds,
    target_bps: u64,
    /// 剩余预算（字节，可以为负：发多了）。
    budget: i64,
    last: Option<Time>,
    /// 什么时候进入的 ALR。
    started: Option<Time>,
    /// 什么时候退出的（探测控制器用：刚退出时大降也要探测）。
    ended: Option<Time>,
}

impl Alr {
    /// 按估计 `estimate_bps` 创建，门限照 WebRTC 现在的默认值（网络控制器用）。
    #[must_use]
    pub const fn new(estimate_bps: u64) -> Self {
        Self::with(WEBRTC, estimate_bps)
    }

    /// 经典算法用的老门限（65 / 80 / 50），见 [`CLASSIC`]。
    #[must_use]
    pub const fn classic(estimate_bps: u64) -> Self {
        Self::with(CLASSIC, estimate_bps)
    }

    const fn with(thresholds: Thresholds, estimate_bps: u64) -> Self {
        Self {
            thresholds,
            target_bps: estimate_bps * thresholds.usage / 1000,
            budget: 0,
            last: None,
            started: None,
            ended: None,
        }
    }

    /// 估计变了。
    pub fn set_estimate(&mut self, estimate_bps: u64) {
        self.target_bps = estimate_bps.saturating_mul(self.thresholds.usage) / 1000;
    }

    fn max_budget(&self) -> i64 {
        i64::try_from(self.target_bps.saturating_mul(WINDOW_US) / 8_000_000)
            .unwrap_or(i64::MAX)
            .max(1)
    }

    /// 发出了 `bytes` 字节。
    pub fn on_sent(&mut self, now: Time, bytes: u64) {
        let Some(last) = self.last.replace(now) else {
            return;
        };
        let max = self.max_budget();
        let earned = i64::try_from(self.target_bps.saturating_mul(now.since(last)) / 8_000_000)
            .unwrap_or(i64::MAX);
        let used = i64::try_from(bytes).unwrap_or(i64::MAX);
        self.budget = self
            .budget
            .saturating_sub(used)
            .max(-max)
            .saturating_add(earned)
            .min(max);
        let ratio = self.budget.saturating_mul(1000) / max;
        if ratio > self.thresholds.start && self.started.is_none() {
            self.started = Some(now);
        } else if ratio < self.thresholds.stop && self.started.is_some() {
            self.started = None;
            self.ended = Some(now);
        }
    }

    /// 定时调用（没有包发时预算照常累积）。
    pub fn on_tick(&mut self, now: Time) {
        self.on_sent(now, 0);
    }

    /// 现在是否应用受限。
    #[must_use]
    pub const fn in_alr(&self) -> bool {
        self.started.is_some()
    }

    /// 什么时候进入的 ALR。
    #[must_use]
    pub const fn started(&self) -> Option<Time> {
        self.started
    }

    /// 最近一次退出 ALR 的时刻。
    #[must_use]
    pub const fn ended(&self) -> Option<Time> {
        self.ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_sender_enters_and_busy_sender_leaves() {
        let mut a = Alr::new(4_000_000);
        assert!(!a.in_alr());
        // 每 10 ms 发 1 KB（0.8 Mbps，远低于估计的 80%）
        let mut t = Time(0);
        for _ in 0..100 {
            t = t.plus(10_000);
            a.on_sent(t, 1000);
        }
        assert!(a.in_alr());
        assert!(a.started().is_some() && a.ended().is_none());
        // 发满（每 10 ms 6 KB ≈ 4.8 Mbps，比 80% 的 3.2 Mbps 多 1.6 Mbps）：满预算 200 KB 欠到 −60% 要约 1.6 秒，退出
        for _ in 0..200 {
            t = t.plus(10_000);
            a.on_sent(t, 6000);
        }
        assert!(!a.in_alr());
        assert!(a.ended().is_some());
        // 静止：只有定时调用，也会进入
        for _ in 0..40 {
            t = t.plus(25_000);
            a.on_tick(t);
        }
        assert!(a.in_alr());
        // 估计变小：同样的发送量不再算受限
        a.set_estimate(100_000);
        for _ in 0..100 {
            t = t.plus(10_000);
            a.on_sent(t, 1000);
        }
        assert!(!a.in_alr());
    }

    #[test]
    fn the_classic_thresholds_stay_as_they_were() {
        // 发估计的七成：老门限（65%）下不算受限，WebRTC 现在的门限（80%）下算
        let (mut old, mut new) = (Alr::classic(1_000_000), Alr::new(1_000_000));
        let mut t = Time(0);
        for _ in 0..200 {
            t = t.plus(10_000);
            old.on_sent(t, 875);
            new.on_sent(t, 875);
        }
        assert!(!old.in_alr());
        assert!(new.in_alr());
    }

    #[test]
    fn a_lossy_sender_at_seventy_percent_is_application_limited() {
        // 丢包的链路上纠错、重传把发送量撑到估计的七成：仍然算应用受限（老默认值 65% 下判不出来，探测不发）
        let mut a = Alr::new(1_000_000);
        let mut t = Time(0);
        for _ in 0..200 {
            t = t.plus(10_000);
            a.on_sent(t, 875); // 0.7 Mbps
        }
        assert!(a.in_alr());
        // 按估计发满（1 Mbps）：预算慢慢欠下去，欠到 −60% 退出
        for _ in 0..400 {
            t = t.plus(10_000);
            a.on_sent(t, 1250);
        }
        assert!(!a.in_alr());
    }
}
