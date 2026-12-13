//! 本机入站监听的权限。与观看端按窗口暂停输入的 ViewMode 分开。
use std::io::{self, ErrorKind};
use std::path::Path;

const MARKER: &str = "host-view-only";

/// 仅明确不存在时采用默认的允许控制。配置异常、损坏或无法读取时收紧权限。
pub(super) fn enabled(dir: &Path) -> bool {
    !matches!(std::fs::symlink_metadata(dir.join(MARKER)), Err(e) if e.kind() == ErrorKind::NotFound)
}

/// 标记本身即设置，不依赖写入内容。先完成持久化，再切换监听。
pub(super) fn save(dir: &Path, on: bool) -> io::Result<()> {
    let path = dir.join(MARKER);
    if on {
        std::fs::create_dir_all(dir)?;
        match std::fs::File::create_new(path) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(e),
        }
    } else {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restriction_persists_and_failed_removal_does_not_enable_control() -> io::Result<()> {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-host-view-only-{}", std::process::id()));
        std::fs::create_dir(&dir)?;
        assert!(!enabled(&dir));
        for _ in 0..2 {
            save(&dir, true)?;
            assert!(enabled(&dir));
        }
        for _ in 0..2 {
            save(&dir, false)?;
            assert!(!enabled(&dir));
        }
        let marker = dir.join(MARKER);
        std::fs::create_dir(&marker)?;
        assert!(save(&dir, false).is_err());
        assert!(enabled(&dir));
        std::fs::remove_dir(marker)?;
        std::fs::remove_dir(dir)
    }
}
