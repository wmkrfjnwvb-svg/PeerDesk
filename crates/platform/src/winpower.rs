//! Windows 的重启、关机胶水：打开 `SE_SHUTDOWN_NAME` 权限，调 `InitiateShutdownW`。
//! 只调系统接口；测试构建不能真的重启，见 `power.rs` 的保险。
//!
//! 依据（Microsoft Learn，`InitiateShutdownW`，winreg.h）：
//! - 关本机的线程必须有 `SE_SHUTDOWN_NAME` 权限；默认登录用户可以打开它，系统服务（SYSTEM）本来就有，
//!   所以以服务或普通用户运行都行，先用 `AdjustTokenPrivileges` 打开；
//! - 宽限期 0 表示马上关；宽限期大于 0 必须带 `SHUTDOWN_FORCE_SELF`；
//! - 不带 `SHUTDOWN_FORCE_SELF`，发起会话是“交互式关机”，程序弹“保存吗”就会卡住，“不保证关得掉”；
//!   不带 `SHUTDOWN_FORCE_OTHERS`，别的用户还登录着就返回 `ERROR_SHUTDOWN_USERS_LOGGED_ON`；
//! - 返回成功只表示权限和参数通过、系统接受了请求。
//!
//! 为什么**强制**（`FORCE_SELF｜FORCE_OTHERS`）：被控端常常没有人在，一个程序的“未保存”提示会让重启卡在
//! “某某程序正在阻止关机”的界面——这时 PeerDesk 已经被关掉，机器既没重启也连不上，是最糟的结果。
//! 代价是没保存的工作会丢，所以控制端的确认框明说“对方没保存的工作会丢失”，被控端也会收到提示。
//! 不加 `SHUTDOWN_HYBRID`：Windows 8 起不带它就是完整关机（不是快速启动的混合关机），关机后再开是干净的冷启动。

#![allow(unsafe_code)]

use peerdesk_core::proto::PowerAction;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LUID};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Shutdown::{
    InitiateShutdownW, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER, SHUTDOWN_FORCE_OTHERS,
    SHUTDOWN_FORCE_SELF, SHUTDOWN_POWEROFF, SHUTDOWN_RESTART,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::power::windows_error_text;

/// 打开本进程令牌里的 `SE_SHUTDOWN_NAME` 权限。
fn enable_shutdown_privilege() -> Result<(), String> {
    let mut token = HANDLE::default();
    // SAFETY: GetCurrentProcess 返回伪句柄，不用关闭；token 是栈上的输出参数。
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        )
    }
    .map_err(|e| format!("打开进程令牌失败：{e}"))?;
    let result = (|| {
        let mut luid = LUID::default();
        // SAFETY: 名字是以 0 结尾的静态宽字符串，luid 是栈上的输出参数。
        unsafe { LookupPrivilegeValueW(None, w!("SeShutdownPrivilege"), &mut luid) }
            .map_err(|e| format!("找不到关机权限：{e}"))?;
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        // SAFETY: token 是上面打开的有效令牌，privileges 在栈上、调用期间有效。
        unsafe { AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None) }
            .map_err(|e| format!("打开关机权限失败：{e}"))?;
        // AdjustTokenPrivileges 在权限没有真的给上时也返回成功，要看 GetLastError（ERROR_NOT_ALL_ASSIGNED = 1300）
        // SAFETY: 无参数的读取线程最后错误码。
        let last = unsafe { GetLastError() };
        if last.0 == 1300 {
            return Err(windows_error_text(5));
        }
        Ok(())
    })();
    // SAFETY: token 是上面 OpenProcessToken 得到的句柄，只在这里关闭一次。
    let _ = unsafe { CloseHandle(token) };
    result
}

pub(crate) fn execute(action: PowerAction) -> Result<(), String> {
    enable_shutdown_privilege()?;
    let mode = match action {
        PowerAction::Restart => SHUTDOWN_RESTART,
        PowerAction::Shutdown => SHUTDOWN_POWEROFF,
    };
    // SAFETY: 机器名和消息传空（本机、不弹消息），其余是值参数。
    let code = unsafe {
        InitiateShutdownW(
            None,
            None,
            0,
            mode | SHUTDOWN_FORCE_SELF | SHUTDOWN_FORCE_OTHERS,
            SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_FLAG_PLANNED,
        )
    };
    if code == 0 {
        Ok(())
    } else {
        Err(windows_error_text(code))
    }
}
