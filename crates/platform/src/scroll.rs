//! 本机单次授权。平台代码不接受远程发来的窗口句柄或输入消息。
#[cfg(any(test, windows))]
use peerdesk_net::scroll::Direction;
use peerdesk_net::scroll::{Approval, Step};

/// 由本机平台核对并保存的操作。测试和未支持系统始终拒绝。
pub type LocalApproval = Approval<Box<dyn FnOnce() -> bool>>;

/// 仅由本机操作员启动，pid 是本机指定的文档应用。
#[cfg(all(windows, not(test)))]
pub fn approve(step: Step, pid: u32) -> Option<LocalApproval> {
    crate::windows::scroll::approve(step, pid)
}

/// 不能证明当前桌面已解锁且可见时，不提供操作。
#[cfg(any(not(windows), test))]
pub fn approve(_: Step, _: u32) -> Option<LocalApproval> {
    None
}

#[cfg(any(test, windows))]
pub(crate) fn document(app: &str, top: &str, doc: &str) -> bool {
    matches!(
        (app.to_ascii_lowercase().as_str(), top, doc),
        ("notepad.exe", "Notepad", "Edit" | "RichEditD2DPT") | ("winword.exe", "OpusApp", "_WwG")
    )
}

#[cfg(any(test, windows))]
pub(crate) fn wheel(direction: Direction, (x, y): (u16, u16)) -> (u32, u32) {
    let delta: i16 = match direction {
        Direction::Up => 120,
        Direction::Down => -120,
    };
    (
        u32::from(u16::from_ne_bytes(delta.to_ne_bytes())) << 16,
        u32::from(x) | (u32::from(y) << 16),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scroll_one_targets_known_document_controls_only() {
        for (app, top, doc) in [
            ("NOTEPAD.EXE", "Notepad", "Edit"),
            ("notepad.exe", "Notepad", "RichEditD2DPT"),
            ("WINWORD.EXE", "OpusApp", "_WwG"),
        ] {
            assert!(document(app, top, doc));
            assert!(!document(app, "#32770", doc));
            assert!(!document(app, top, "Button"));
            assert!(!document("cmd.exe", top, doc));
            assert!(!document("consent.exe", top, doc));
        }
    }
    #[test]
    fn scroll_one_encodes_one_notch_without_keys() {
        assert_eq!(wheel(Direction::Down, (12, 93)), (0xff880000, 0x005d000c));
        assert_eq!(wheel(Direction::Up, (21, 6)), (0x00780000, 0x00060015));
    }
}
