//! 每个控制会话持有一份状态，解码线程和 GL 回调只更新本会话。
//! 环境变量仅作为未指定时的默认值。启用请求、硬解成功都不能代替真实的 GL 校验结果。

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

/// Windows D3D11 直显的当前状态。其他平台的显示管线不受该开关影响。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DirectState {
    /// 本次会话未请求直显。
    Off,
    /// 已请求，尚未完成第一帧的 GL 导入和校验。
    Trying,
    /// 两个 GL 平面与同帧 NV12 逐字节一致，已交给显示管线。
    Active,
    /// 当前会话已经回到读回或备用解码器。原因见 `DirectStatus::reason`。
    Fallback,
    /// 本平台没有 Windows D3D11 直显路径。
    Unsupported,
}

#[derive(Debug)]
struct Shared {
    state: AtomicU8,
    reason: OnceLock<String>,
}

/// 每次新连接单独创建，传一份克隆给解码器，另一份用于会话日志。
#[derive(Debug, Clone)]
pub struct DirectStatus(Arc<Shared>);

impl Default for DirectStatus {
    fn default() -> Self {
        Self::for_platform(cfg!(windows))
    }
}

impl DirectStatus {
    fn for_platform(windows: bool) -> Self {
        let state = if windows {
            DirectState::Off
        } else {
            DirectState::Unsupported
        };
        Self(Arc::new(Shared {
            state: AtomicU8::new(state as u8),
            reason: OnceLock::new(),
        }))
    }

    /// 已生效表示本次 GL 导入完成，并不表示画面已经扫描到屏幕。
    #[must_use]
    pub fn state(&self) -> DirectState {
        match self.0.state.load(Ordering::Acquire) {
            n if n == DirectState::Off as u8 => DirectState::Off,
            n if n == DirectState::Trying as u8 => DirectState::Trying,
            n if n == DirectState::Active as u8 => DirectState::Active,
            n if n == DirectState::Fallback as u8 => DirectState::Fallback,
            _ => DirectState::Unsupported,
        }
    }

    /// 本次会话第一条回退原因。后续迟到的画面和错误不能覆盖它。
    #[must_use]
    pub fn reason(&self) -> Option<&str> {
        self.0.reason.get().map(String::as_str)
    }

    #[cfg(windows)]
    pub(crate) fn request(&self, direct: Option<bool>) {
        // 读回一帧约 12 ms，直显约 1 ms（12-25 实机）。逐字节校验和自动回退都在，默认打开；
        // `PEERDESK_D3D11_DIRECT=0` 关掉。
        self.configure(direct, || {
            !std::env::var("PEERDESK_D3D11_DIRECT").is_ok_and(|v| v.trim() == "0")
        });
    }

    #[cfg(any(windows, test))]
    fn configure(&self, direct: Option<bool>, default: impl FnOnce() -> bool) {
        if direct.unwrap_or_else(default) {
            let _ = self.0.state.compare_exchange(
                DirectState::Off as u8,
                DirectState::Trying as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }

    /// 返回可独占使用的槽位。等于当前长度时可以新增一张。
    /// 快照未归还只影响这一帧，真实设备或导入错误仍会永久关闭直显。
    #[cfg(any(all(windows, feature = "soft"), test))]
    pub(crate) fn snapshot_slot<T>(&self, slots: &[Arc<T>], limit: usize) -> Option<usize> {
        if !matches!(self.state(), DirectState::Trying | DirectState::Active) {
            return None;
        }
        slots
            .iter()
            .position(|s| Arc::strong_count(s) == 1 && Arc::weak_count(s) == 0)
            .or_else(|| (slots.len() < limit).then_some(slots.len()))
    }

    #[cfg(any(all(windows, feature = "soft"), test))]
    pub(crate) fn activate(&self) {
        // 旧快照可能在解码器回退后才完成导入，绝不能再次标记成已启用。
        let _ = self.0.state.compare_exchange(
            DirectState::Trying as u8,
            DirectState::Active as u8,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }

    #[cfg(any(windows, test))]
    pub(crate) fn fallback(&self, why: &str) {
        if matches!(self.state(), DirectState::Trying | DirectState::Active)
            && self.0.reason.set(why.to_owned()).is_ok()
        {
            self.0
                .state
                .store(DirectState::Fallback as u8, Ordering::Release);
            log::warn!("D3D11 直显停用，改用常规显示：{why}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_pressure_never_disables_direct_or_overwrites_the_renderer() {
        let status = DirectStatus::for_platform(true);
        status.configure(Some(true), || false);
        let slots = [Arc::new(0), Arc::new(1), Arc::new(2)];
        let renderer = slots.clone();
        assert_eq!(status.snapshot_slot(&slots[..2], 3), Some(2));
        assert_eq!(status.snapshot_slot(&slots, 3), None);
        assert_eq!(status.state(), DirectState::Trying);
        status.activate();
        for _ in 0..10 {
            assert_eq!(status.snapshot_slot(&slots, 3), None);
        }
        assert_eq!(status.state(), DirectState::Active);
        assert_eq!(status.reason(), None);
        let [_first, released, _last] = renderer;
        drop(released);
        assert_eq!(status.snapshot_slot(&slots, 3), Some(1));
        status.fallback("设备丢失");
        assert_eq!(status.snapshot_slot(&slots, 3), None);
        assert_eq!(status.reason(), Some("设备丢失"));
    }

    #[test]
    fn explicit_options_override_defaults_without_crossing_sessions() {
        let direct = DirectStatus::for_platform(true);
        let staging = DirectStatus::for_platform(true);
        let automatic = DirectStatus::for_platform(true);
        direct.configure(Some(true), || false);
        staging.configure(Some(false), || true);
        automatic.configure(None, || true);
        assert_eq!(direct.state(), DirectState::Trying);
        assert_eq!(automatic.state(), DirectState::Trying);
        assert_eq!(staging.state(), DirectState::Off);

        let gl = direct.clone();
        gl.activate();
        assert_eq!(direct.state(), DirectState::Active);
        gl.fallback("WGL 锁超时");
        gl.activate();
        direct.fallback("备用解码器");
        assert_eq!(direct.state(), DirectState::Fallback);
        assert_eq!(direct.reason(), Some("WGL 锁超时"));
        assert_eq!(automatic.state(), DirectState::Trying);
        assert_eq!(staging.state(), DirectState::Off);
        assert_eq!(staging.reason(), None);
    }

    #[test]
    fn unavailable_and_failed_initialization_are_not_active() {
        let unsupported = DirectStatus::for_platform(false);
        unsupported.configure(Some(true), || true);
        unsupported.activate();
        assert_eq!(unsupported.state(), DirectState::Unsupported);

        let status = DirectStatus::for_platform(true);
        status.configure(None, || false);
        status.fallback("不应影响关闭的直显");
        assert_eq!(status.state(), DirectState::Off);
        status.configure(Some(true), || false);
        status.fallback("硬件解码已关闭");
        status.activate();
        assert_eq!(status.state(), DirectState::Fallback);
        assert_eq!(status.reason(), Some("硬件解码已关闭"));
    }
}
