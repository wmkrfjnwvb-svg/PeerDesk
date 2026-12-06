//! macOS 的重启、关机胶水：用系统自带的 `osascript` 给 loginwindow 发 Apple 事件（Apple Technical Q&A QA1134）。
//! 只调系统接口；测试构建不能真的重启，见 `power.rs` 的保险。
//!
//! 权限（未在真机上核实，等 `[mac]` CI 之外的实机验证）：QA1134 没提 Automation 授权；Mojave 以后向别的
//! 进程发 Apple 事件可能弹“想控制……”的授权框，没批准时 osascript 报 -1743，我们把它翻译成办法返回。
//! 有程序拒绝退出（未保存的文档）时，系统会取消这次重启（QA1134：“应用可以取消”）；`kAERestart` 本身不弹确认框，
//! 但会让各应用走正常的退出流程，所以这是 macOS 上“可能没有真的重启”的情况，文档里说清楚。
//! 没有图形登录会话时（QA1134 对守护进程的说明）loginwindow 可能没有响应，错误里会说明。

use peerdesk_core::proto::PowerAction;

use crate::power::{mac_error_text, mac_script};

pub(crate) fn execute(action: PowerAction) -> Result<(), String> {
    let output = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(mac_script(action))
        .output()
        .map_err(|e| format!("运行 osascript 失败：{e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(mac_error_text(&String::from_utf8_lossy(&output.stderr)))
    }
}
