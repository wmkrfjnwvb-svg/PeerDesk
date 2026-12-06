//! 被控端这一侧：“允许远程终端”的开关（默认关，存在数据目录里）和终端的装配。
//!
//! 开关接到 [`TermHost::set_enabled`]：关掉立刻断开所有终端流、结束所有会话（T1b 实现）。
//! 每次连接的权限（`Permissions::terminal`）在桌面被控端一律放行，由这个开关实时把关：
//! 连接是在开关打开之前建立的，打开之后也能马上用；关掉时正在用的立刻断开。

use std::path::Path;
use std::sync::Arc;

use peerdesk_net::term::{TermConfig, TermHost};

/// 开关打开时数据目录里有这个文件。
pub const ALLOWED_FILE: &str = "terminal-allowed";

/// “允许远程终端”现在是否打开（没设过是关）。
#[must_use]
pub fn allowed(dir: &Path) -> bool {
    dir.join(ALLOWED_FILE).exists()
}

/// 记住开关。
///
/// # Errors
/// 写不了数据目录时返回原因。
pub fn set_allowed(dir: &Path, on: bool) -> std::io::Result<()> {
    let path = dir.join(ALLOWED_FILE);
    if on {
        std::fs::create_dir_all(dir)?;
        std::fs::write(path, b"1\n")
    } else {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            Ok(()) | Err(_) => Ok(()),
        }
    }
}

/// 建好被控端的终端、按保存的开关打开或关闭，并装到网络层上（进程里一份）。审计日志放在 `logs/`。
#[must_use]
pub fn install(dir: &Path) -> Arc<TermHost> {
    let host = TermHost::new(TermConfig {
        audit_dir: Some(dir.join("logs")),
        ..TermConfig::default()
    });
    host.set_enabled(allowed(dir));
    peerdesk_net::term::install(Arc::clone(&host));
    host
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// 测试用的临时目录，测试失败也会删掉。
    struct TempDir(std::path::PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_switch_is_off_by_default_and_remembered() {
        let _one = crate::TERM_INSTALL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let dir = TempDir(
            std::env::temp_dir().join(format!("peerdesk-term-host-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir.0);
        assert!(!allowed(&dir.0), "默认关");
        set_allowed(&dir.0, false).unwrap();
        assert!(!allowed(&dir.0));
        set_allowed(&dir.0, true).unwrap();
        assert!(allowed(&dir.0));
        let host = install(&dir.0);
        assert!(host.enabled());
        assert!(peerdesk_net::term::installed().is_some());
        set_allowed(&dir.0, false).unwrap();
        assert!(!allowed(&dir.0));
        assert!(!install(&dir.0).enabled());
        // 数据目录写不了：说原因
        let file = dir.0.join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        assert!(set_allowed(&file, true).is_err());
        assert!(set_allowed(&file.join("sub"), false).is_err() || !allowed(&file));
    }
}
