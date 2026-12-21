//! 旁路流量（剪贴板等）的发送闸门：每次往 QUIC 流里写之前要额度，规则见 [`peerdesk_core::side`]。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::side::{SideRate, Video};
use peerdesk_core::time::Time;

use crate::Link;

/// 两次查额度之间最多睡多久：画面空下来时旁路能很快接着发。
const MAX_SLEEP: Duration = Duration::from_millis(20);

/// 同一条连接上画面的状态，被控端的会话循环每一轮写一次，旁路的闸门读。
#[derive(Debug, Default)]
pub struct VideoShare {
    busy: AtomicBool,
}

impl VideoShare {
    /// 写入“画面正在发”。
    pub fn set(&self, busy: bool) {
        self.busy.store(busy, Ordering::Relaxed);
    }

    /// 读出。
    #[must_use]
    pub fn get(&self) -> Video {
        Video {
            busy: self.busy.load(Ordering::Relaxed),
        }
    }
}

/// 闸门要的路径信息：时间和往返。真实实现是 [`Link`]，测试用假的。
pub trait PathClock: Send + Sync {
    /// 现在。
    fn now(&self) -> Time;
    /// 当前往返（微秒，含排队）。
    fn rtt_us(&self) -> u64;
    #[cfg(feature = "webrtc")]
    fn peer(&self) -> Option<crate::Fingerprint> {
        self.link().map(|link| *link.peer_fingerprint())
    }
    /// 真实旁路使用的连接。模拟时钟不用提供。
    #[cfg(feature = "webrtc")]
    fn link(&self) -> Option<&Link> {
        None
    }
}

impl PathClock for Link {
    #[cfg(feature = "webrtc")]
    fn link(&self) -> Option<&Link> {
        Some(self)
    }
    fn now(&self) -> Time {
        Link::now(self)
    }
    fn rtt_us(&self) -> u64 {
        u64::try_from(self.rtt().as_micros()).unwrap_or(u64::MAX)
    }
}

/// 每条旁路流一个闸门。WebRTC 会话的同向流按对端共享额度。
pub struct SideGate {
    path: Arc<dyn PathClock>,
    #[cfg(feature = "webrtc")]
    bulk: Option<(crate::Fingerprint, crate::node::LinkTap)>,
    video: Option<Arc<VideoShare>>,
    rate: SideRate,
}

impl std::fmt::Debug for SideGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SideGate")
            .field("video", &self.video)
            .field("rate", &self.rate)
            .finish_non_exhaustive()
    }
}

impl SideGate {
    /// `video`：同一条连接上、同一个方向有画面时给（被控端）；否则只靠延迟控制（控制端）。
    #[must_use]
    pub fn new(path: Arc<dyn PathClock>, video: Option<Arc<VideoShare>>) -> Self {
        Self {
            #[cfg(feature = "webrtc")]
            bulk: path.link().map(Link::bulk_path),
            path,
            video,
            rate: SideRate::new(),
        }
    }

    /// 等到有额度，返回这次可以写多少字节（1 到 `want`；`want` 为 0 时立即返回 0）。
    /// 被取消时已经取走的额度作废，只会让旁路慢一点，不会多发。
    pub async fn grant(&mut self, want: usize) -> usize {
        if want == 0 {
            return 0;
        }
        loop {
            #[cfg(feature = "webrtc")]
            if let Some((peer, tap)) = self
                .bulk
                .as_ref()
                .filter(|(peer, _)| crate::rtc::bulk::active(peer))
            {
                let size = want.min(crate::rtc::bulk::CHUNK);
                crate::rtc::bulk::acquire(peer, u32::try_from(size).unwrap_or(u32::MAX), tap).await;
                return size;
            }
            let video = self.video.as_ref().map(|v| v.get());
            self.rate.update(self.path.now(), self.path.rtt_us(), video);
            let n = self.rate.take(want);
            if n > 0 {
                return n;
            }
            let wait = Duration::from_micros(self.rate.wait_us(want)).min(MAX_SLEEP);
            tokio::time::sleep(wait.max(Duration::from_millis(1))).await;
        }
    }

    /// 当前速率（比特每秒）和排队延迟（微秒），写日志用。
    #[must_use]
    pub const fn state(&self) -> (u64, u64) {
        (self.rate.rate_bps(), self.rate.queue_us())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::side::FLOOR_BPS;
    use std::sync::Mutex;

    /// 假路径：时间跟着 tokio 的时钟走（测试里暂停时钟，睡眠立即推进），往返固定。
    struct Fake {
        start: tokio::time::Instant,
        rtt_us: Mutex<u64>,
    }

    impl PathClock for Fake {
        fn now(&self) -> Time {
            Time(u64::try_from(self.start.elapsed().as_micros()).unwrap_or(u64::MAX))
        }
        fn rtt_us(&self) -> u64 {
            *self.rtt_us.lock().unwrap()
        }
    }

    fn fake() -> Arc<Fake> {
        Arc::new(Fake {
            start: tokio::time::Instant::now(),
            rtt_us: Mutex::new(40_000),
        })
    }

    #[tokio::test(start_paused = true)]
    async fn busy_video_holds_the_side_flow_at_the_floor() {
        let video = Arc::new(VideoShare::default());
        video.set(true);
        assert_eq!(video.get(), Video { busy: true });
        let mut gate = SideGate::new(fake(), Some(Arc::clone(&video)));
        assert_eq!(gate.grant(0).await, 0);
        // 画面一直在发：1 秒只能发约下限速率的量
        let start = tokio::time::Instant::now();
        let mut sent = 0usize;
        while start.elapsed() < Duration::from_secs(1) {
            sent += gate.grant(64 * 1024).await;
        }
        let floor = usize::try_from(FLOOR_BPS / 8).unwrap();
        assert!(sent <= floor + 4_000, "{sent}");
        assert!(sent >= floor / 2, "{sent}");
        assert_eq!(gate.state().0, FLOOR_BPS);
    }

    #[tokio::test(start_paused = true)]
    async fn without_video_it_ramps_up_on_delay_alone() {
        let path = fake();
        let mut gate = SideGate::new(path, None);
        let start = tokio::time::Instant::now();
        let mut sent = 0usize;
        while start.elapsed() < Duration::from_secs(2) {
            sent += gate.grant(64 * 1024).await;
        }
        // 没有排队：窗口每个往返加一个包，2 秒（50 个往返）后速率远高于下限
        assert!(gate.state().0 > 4 * FLOOR_BPS, "{:?}", gate.state());
        assert_eq!(gate.state().1, 0);
        assert!(sent > 100_000, "{sent}");
    }

    #[test]
    fn link_is_a_path_clock() {
        // 只检查类型实现了接口（真实连接的用法由会话测试覆盖）
        fn implements<T: PathClock>() {}
        implements::<Link>();
    }

    #[test]
    fn diagnostics_include_the_video_and_rate_but_not_the_underlying_path() {
        let video = Arc::new(VideoShare::default());
        video.set(true);
        let gate = SideGate::new(fake(), Some(video));
        let before = gate.state();
        let text = format!("{gate:?}");
        assert!(text.contains("busy: true") && text.contains("rate: SideRate"));
        assert!(!text.contains("path:") && !text.contains("Fake"));
        assert_eq!(before, gate.state());
    }
}
