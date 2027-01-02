//! 一扇观看窗口一个开关。同一窗口的重连复用它，其他窗口不受影响。
//! 唯一写者是界面线程，后台只看代号：偶数可控制，奇数仅观看。

use peerdesk_media::{DirectState, DirectStatus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Clone, Debug, Default)]
pub(crate) struct ViewMode {
    epoch: Arc<AtomicU64>,
    trial: Option<bool>,
    report: Arc<Mutex<TrialReport>>,
}

#[derive(Debug, Default)]
struct TrialReport {
    direct: DirectStatus,
    established: Option<(u32, bool)>,
    logged: Option<DirectState>,
}

impl ViewMode {
    pub(crate) fn with_low_latency(enabled: bool) -> Self {
        Self {
            trial: Some(enabled),
            ..Self::default()
        }
    }

    pub(crate) fn trial(&self) -> Option<bool> {
        self.trial
    }

    /// 交给解码器的直显选择。平时不表态，由产品默认值（直显开，`PEERDESK_D3D11_DIRECT=0` 关）决定；
    /// 低延迟路径整体关掉时才明确不要。
    ///
    /// 2027-01-01 实机：界面没勾“低延迟测试”就明确不要，盖过了默认值，六场 Windows 控制全部 `d3d11=Off`。
    pub(crate) fn direct(&self) -> Option<bool> {
        self.trial.filter(|enabled| !enabled)
    }

    pub(crate) fn new_direct_status(&self) -> DirectStatus {
        let mut report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
        report.direct = DirectStatus::default();
        report.logged = None;
        report.direct.clone()
    }

    pub(crate) fn established(&self, id: u32, accepted: bool) {
        let mut report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
        report.established = Some((id, accepted));
        report.logged = None;
    }

    pub(crate) fn trial_status(&self) -> Option<(bool, bool, DirectState)> {
        let enabled = self.trial?;
        let report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, accepted) = report.established?;
        Some((enabled, accepted, report.direct.state()))
    }

    /// 统计周期检查，不在绘制或解码回调里写日志。
    pub(crate) fn report_direct(&self, decoder: &str) {
        let mut report = self.report.lock().unwrap_or_else(PoisonError::into_inner);
        let state = report.direct.state();
        if report.logged == Some(state) {
            return;
        }
        report.logged = Some(state);
        let direct = report.direct.clone();
        let established = report.established;
        drop(report);
        // 没勾“低延迟测试”也要写：直显开没开、为什么停，每一场都要看得到
        log::info!(
            "view_display v=1 d3d11={state:?} decoder={decoder:?} reason={:?}",
            direct.reason().unwrap_or("-")
        );
        let (Some(enabled), Some((id, accepted))) = (self.trial, established) else {
            return;
        };
        log::info!("latency_ab v=1 role=display id={id:08x} group={} host_ack={} d3d11={state:?} decoder={decoder:?} reason={:?}",
            if enabled {"B"}else{"A"},u8::from(accepted),direct.reason().unwrap_or("-"));
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    pub(crate) fn view_only(&self) -> bool {
        self.epoch() & 1 != 0
    }

    pub(crate) fn toggle(&self, release: impl FnOnce()) {
        if !self.view_only() {
            release();
        }
        self.epoch.fetch_add(1, Ordering::Release);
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
    fn latency_choice_is_per_window_and_survives_only_its_own_reconnects() {
        let on = ViewMode::with_low_latency(true);
        let off = ViewMode::with_low_latency(false);
        assert_eq!(ViewMode::default().trial(), None);
        let reconnect = on.clone();
        on.established(1, true);
        assert_eq!(reconnect.trial(), Some(true));
        assert!(off.trial_status().is_none());
        off.established(2, false);
        assert_eq!(off.trial(), Some(false));
        // 开着时也不强求，`PEERDESK_D3D11_DIRECT=0` 才关得掉
        assert_eq!(on.direct(), None);
        assert_eq!(off.direct(), Some(false));
        assert_eq!(ViewMode::default().direct(), None);
        assert!(!off.trial_status().unwrap().1);
        assert!(on.trial_status().unwrap().1);
        on.toggle(|| {});
        assert_eq!(reconnect.trial(), Some(true));
    }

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
