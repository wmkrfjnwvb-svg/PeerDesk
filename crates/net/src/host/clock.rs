//! 保留固定巡检节拍。来源主动交来的变化若早到，只为它补一次到点复查。
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::{sleep_until, Instant, Interval, MissedTickBehavior};

pub(super) struct CaptureClock {
    ticker: Interval,
    retry: Option<Instant>,
}

impl CaptureClock {
    pub(super) fn new(fps: u32) -> Self {
        let mut ticker = tokio::time::interval(Duration::from_micros(1_000_000 / u64::from(fps)));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Self {
            ticker,
            retry: None,
        }
    }

    /// 任一机会到来时取最新图，不积压旧图。外层 select 先处理了输入或反馈时仍保留原时点。
    /// 返回这次是否带有尚未处理完的通知。普通采样与已到点的复查不能自行续期。
    pub(super) async fn next(&mut self, wake: &Notify) -> bool {
        let regular = async {
            tokio::select! {
                _ = self.ticker.tick() => false,
                () = wake.notified() => true,
            }
        };
        let Some(deadline) = self.retry else {
            return regular.await;
        };
        let notified = tokio::select! {
            _ = regular => true,
            () = sleep_until(deadline) => false,
        };
        self.retry = None;
        notified
    }

    /// 只有通知和它等候期间的巡检可以预约。已开编、只等网络或者复查过后均不再预约。
    pub(super) fn defer(&mut self, after: Option<Duration>) {
        self.retry = after.map(|delay| Instant::now() + delay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn early_notification_survives_a_tick_and_rechecks_just_once() {
        let mut clock = CaptureClock::new(10);
        let wake = Notify::new();
        let start = Instant::now();
        assert!(!clock.next(&wake).await);
        tokio::time::advance(Duration::from_millis(60)).await;
        wake.notify_one();
        assert!(clock.next(&wake).await);
        assert_eq!(start.elapsed(), Duration::from_millis(60));
        clock.defer(Some(Duration::from_millis(60)));
        assert!(clock.next(&wake).await);
        assert_eq!(start.elapsed(), Duration::from_millis(100));
        clock.defer(Some(Duration::from_millis(20)));
        assert!(!clock.next(&wake).await);
        assert_eq!(start.elapsed(), Duration::from_millis(120));
        assert!(!clock.next(&wake).await);
        assert_eq!(start.elapsed(), Duration::from_millis(200));
    }

    #[tokio::test(start_paused = true)]
    async fn control_input_does_not_rearm_a_relative_delay() {
        let mut clock = CaptureClock::new(10);
        let wake = Notify::new();
        let start = Instant::now();
        assert!(!clock.next(&wake).await);
        wake.notify_one();
        assert!(clock.next(&wake).await);
        clock.defer(Some(Duration::from_millis(80)));
        for _ in 0..3 {
            let timeout = tokio::time::timeout(Duration::from_millis(20), clock.next(&wake));
            assert!(timeout.await.is_err());
        }
        assert!(!clock.next(&wake).await);
        assert_eq!(start.elapsed(), Duration::from_millis(80));
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_frame_or_a_transport_block_cancels_the_old_deadline() {
        for notified in [false, true] {
            let mut clock = CaptureClock::new(10);
            let wake = Notify::new();
            let start = Instant::now();
            assert!(!clock.next(&wake).await);
            wake.notify_one();
            assert!(clock.next(&wake).await);
            clock.defer(Some(Duration::from_millis(120)));
            if notified {
                wake.notify_one();
            }
            assert!(clock.next(&wake).await);
            clock.defer(None);
            assert!(!clock.next(&wake).await);
            let next = if notified { 100 } else { 200 };
            assert_eq!(start.elapsed(), Duration::from_millis(next));
        }
    }
}
