//! 被控端这一侧的远程电源：“允许对方远程重启、关机”开关（默认**开**，存在数据目录里）、
//! “重启后 PeerDesk 会不会自己回来”的判断、以及把它们和执行器装配成 [`PowerSetup`]。
//!
//! 为什么默认开：能完全控制这台电脑的人，本来就能从开始菜单重启它；这个开关只是让不想要的人能关掉。
//! 只能看的连接不管开关怎样都不行（在 `peerdesk_net::power`）。
//!
//! 执行器是注入的（见 [`setup`]）：真的执行器 [`peerdesk_platform::SystemPower`] 只在 [`shipped`] 里构造，
//! 它只由被控端启动代码（`session.rs`）调用；测试用假的。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use peerdesk_net::power::{Notice, PowerExecutor, PowerSetup};

use crate::unattended::Status;

/// 开关关着时数据目录里有这个文件（默认开，所以记的是“关”）。
pub const DENIED_FILE: &str = "power-denied";

/// 进程里唯一的开关：界面和被控端会话共用，改了马上生效。
static SWITCH: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// 数据目录里记的开关值（没设过是开）。
#[must_use]
pub fn allowed(dir: &Path) -> bool {
    !dir.join(DENIED_FILE).exists()
}

/// 进程里的开关；第一次调用时按 `dir` 里记的值初始化。
#[must_use]
pub fn switch(dir: &Path) -> Arc<AtomicBool> {
    Arc::clone(SWITCH.get_or_init(|| Arc::new(AtomicBool::new(allowed(dir)))))
}

/// 记住开关并马上生效。
///
/// # Errors
/// 写不了数据目录时返回原因（开关不变）。
pub fn set_allowed(dir: &Path, on: bool) -> std::io::Result<()> {
    let path = dir.join(DENIED_FILE);
    if on {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            Ok(()) | Err(_) => {}
        }
    } else {
        std::fs::create_dir_all(dir)?;
        std::fs::write(path, b"1\n")?;
    }
    switch(dir).store(on, Ordering::Relaxed);
    Ok(())
}

/// 重启后 PeerDesk 会不会自己上线：装了无人值守服务（开机就启动，不用登录）才会。
/// `service` 是服务状态文件的内容（没有文件说明没装）。
///
/// 现在只有 Windows 有无人值守服务；macOS、Linux 的开机自启是“用户登录后”启动
/// （见 `autostart.rs`），重启后要有人登录才会上线（S3 做了系统级服务后这里再改）。
#[must_use]
pub const fn returns_after_restart(service: Option<&Status>) -> bool {
    service.is_some()
}

/// 本机现在重启后会不会自己回来。
#[must_use]
pub fn comes_back() -> bool {
    returns_after_restart(crate::unattended::read_status(&crate::unattended::base_dir()).as_ref())
}

/// 装配：执行器、开关、重启后会不会回来、被控端的通知。
#[must_use]
pub fn setup(
    executor: Arc<dyn PowerExecutor>,
    enabled: Arc<AtomicBool>,
    returns: bool,
    notice: Notice,
) -> PowerSetup {
    PowerSetup::new(executor, enabled, returns).with_notice(notice)
}

/// 随发布的客户端用的真执行器。**只有被控端启动代码调用这个函数。**
/// 测试构建（`cfg(test)`）里换成永远拒绝的执行器；集成测试等没有 `cfg(test)` 的场合，
/// 真执行器自己在 cargo 环境里拒绝（见 `peerdesk_platform::power::guard`）。
#[must_use]
pub fn shipped() -> Arc<dyn PowerExecutor> {
    if cfg!(test) {
        Arc::new(Refusing)
    } else {
        Arc::new(peerdesk_platform::SystemPower)
    }
}

/// 永远拒绝的执行器（测试构建里顶替真的）。
#[derive(Debug)]
struct Refusing;

impl PowerExecutor for Refusing {
    fn execute(&self, _: peerdesk_core::proto::PowerAction) -> Result<(), String> {
        Err("测试构建不执行重启、关机".into())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use peerdesk_core::proto::PowerAction;

    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_switch_is_on_by_default_and_remembered() {
        let dir = TempDir(
            std::env::temp_dir().join(format!("peerdesk-power-host-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir.0);
        assert!(allowed(&dir.0), "默认开");
        set_allowed(&dir.0, true).unwrap();
        assert!(allowed(&dir.0));
        let on = switch(&dir.0);
        assert!(on.load(Ordering::Relaxed));
        set_allowed(&dir.0, false).unwrap();
        assert!(!allowed(&dir.0));
        assert!(!on.load(Ordering::Relaxed), "进程里的开关马上跟着变");
        set_allowed(&dir.0, true).unwrap();
        assert!(allowed(&dir.0) && on.load(Ordering::Relaxed));
        // 数据目录写不了：说原因，开关不变
        let file = dir.0.join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        assert!(set_allowed(&file, false).is_err());
        assert!(on.load(Ordering::Relaxed));
    }

    #[test]
    fn restart_comes_back_only_with_the_unattended_service() {
        assert!(!returns_after_restart(None));
        let status = Status {
            running: true,
            code: Some(1),
            detail: String::new(),
        };
        assert!(returns_after_restart(Some(&status)));
        // 本机（CI、开发机）没装服务
        let _ = comes_back();
    }

    #[test]
    fn test_builds_never_get_the_real_executor() {
        let executor = shipped();
        for action in [PowerAction::Restart, PowerAction::Shutdown] {
            assert!(executor.execute(action).unwrap_err().contains("测试构建"));
        }
        let notice: Notice = Arc::new(|_, _| {});
        let made = setup(executor, Arc::new(AtomicBool::new(true)), true, notice);
        assert!(format!("{made:?}").contains("returns: true"));
    }
}
