//! 一扇观看窗口一个开关。同一窗口的重连复用它，其他窗口不受影响。
//! 唯一写者是界面线程，后台只看代号：偶数可控制，奇数仅观看。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub(crate) struct ViewMode(Arc<AtomicU64>);

impl ViewMode {
    pub(crate) fn epoch(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }

    pub(crate) fn view_only(&self) -> bool {
        self.epoch() & 1 != 0
    }

    pub(crate) fn toggle(&self, release: impl FnOnce()) {
        if !self.view_only() {
            release();
        }
        self.0.fetch_add(1, Ordering::Release);
    }

    // 输入只从界面线程发。给 ReleaseAll 留一个位置，即使鼠标移动塞满了队列。
    pub(crate) fn can_send(&self, capacity: usize) -> bool {
        !self.view_only() && capacity > 1
    }
}

/// 每条连接单独记剪贴板版本。切换时让旧的按需文件请求过期；恢复控制后
/// 第一次轮询只取基线，从下次变化才开始发送，避免回放仅观看期间复制的内容。
#[derive(Debug, Default)]
pub(crate) struct ClipboardClock {
    epoch: u64,
    source: u64,
    version: u64,
    baseline: bool,
}

impl ClipboardClock {
    pub(crate) fn observe(&mut self, epoch: u64, source: u64) -> u64 {
        if self.epoch != epoch || self.source != source {
            self.baseline = self.epoch != epoch;
            self.epoch = epoch;
            self.source = source;
            self.version = self.version.wrapping_add(1);
        }
        self.version
    }

    pub(crate) fn incoming(&self, epoch: u64) -> bool {
        self.epoch == epoch && epoch & 1 == 0
    }

    pub(crate) fn outgoing(&self, epoch: u64) -> bool {
        self.incoming(epoch) && !self.baseline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_only_releases_first_and_reserves_the_last_input_slot() {
        let mode = ViewMode::default();
        let reconnect = mode.clone();
        assert!(mode.can_send(2));
        assert!(!mode.can_send(1));
        let mut releases = 0;
        mode.toggle(|| {
            assert!(!mode.view_only());
            releases += 1;
        });
        assert_eq!(releases, 1, "进入仅观看时就要释放，不能等恢复控制");
        assert!(reconnect.view_only());
        assert!(!reconnect.can_send(1024));
        reconnect.toggle(|| releases += 1);
        assert!(mode.can_send(2));
        assert_eq!(releases, 1);
    }

    #[test]
    fn view_only_resets_clipboard_even_between_two_polls() {
        let mode = ViewMode::default();
        let mut clock = ClipboardClock::default();
        let old = clock.observe(mode.epoch(), 1);
        assert!(clock.outgoing(mode.epoch()));
        mode.toggle(|| {});
        assert!(!clock.outgoing(mode.epoch()));
        assert!(!clock.incoming(mode.epoch()));
        mode.toggle(|| {});
        // 切换期间没有轮询。不能续写上一个请求或补发在仅观看时复制的内容。
        assert!(!clock.incoming(mode.epoch()));
        let resumed = clock.observe(mode.epoch(), 2);
        assert_ne!(old, resumed);
        assert!(clock.incoming(mode.epoch()));
        assert!(!clock.outgoing(mode.epoch()));
        assert_eq!(resumed, clock.observe(mode.epoch(), 2));
        assert!(!clock.outgoing(mode.epoch()));
        assert_ne!(resumed, clock.observe(mode.epoch(), 3));
        assert!(clock.outgoing(mode.epoch()));
    }

    #[test]
    fn view_only_reconnect_never_exposes_the_clipboard() {
        let mode = ViewMode::default();
        mode.toggle(|| {});
        let mut clock = ClipboardClock::default();
        clock.observe(mode.epoch(), 0);
        assert!(!clock.incoming(mode.epoch()));
        assert!(!clock.outgoing(mode.epoch()));
    }
}
