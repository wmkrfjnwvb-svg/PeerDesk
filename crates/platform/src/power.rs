//! 系统的重启、关机：远程电源的真实执行器（`peerdesk_net::power::PowerExecutor`）。
//!
//! **绝对规则：测试不能重启、关机跑测试的电脑。** 所以：
//! - 真的执行器 [`SystemPower`] 只由随发布的客户端启动被控端的代码构造；测试一律用假的执行器；
//! - 再加一道保险：在 cargo 里跑（开发构建、`cargo test`、`cargo run`，环境里有 `CARGO_MANIFEST_DIR`）
//!   或者设了 `PEERDESK_NO_POWER` 时，[`SystemPower`] 直接拒绝并说明原因，不碰系统接口。
//!
//! 各系统怎么做、依据（官方文档）：
//!
//! | 系统 | 做法 | 依据 |
//! |---|---|---|
//! | Windows | 先用 `AdjustTokenPrivileges` 打开 `SE_SHUTDOWN_NAME`，再调 `InitiateShutdownW`（宽限 0，`FORCE_SELF｜FORCE_OTHERS`） | Microsoft Learn：`InitiateShutdownW`（winreg.h） |
//! | macOS | 给 loginwindow 发 Apple 事件 `kAERestart`（`aevtrest`）、`kAEShutDown`（`aevtshut`），用系统自带的 `osascript` | Apple Technical Q&A QA1134 |
//! | Linux | systemd-logind 的 D-Bus 方法 `org.freedesktop.login1.Manager.Reboot(false)` / `PowerOff(false)` | systemd 文档 `org.freedesktop.login1(5)` |
//!
//! 这个文件里是不碰系统的逻辑（保险、命令、错误原因的翻译），照常计入覆盖率；调用系统接口的胶水在
//! `winpower.rs`、`macpower.rs`、`linuxpower.rs`。

use peerdesk_core::proto::PowerAction;
use peerdesk_net::power::PowerExecutor;

/// 设了这个环境变量就不执行真实的重启、关机（给演示和自动化环境用）。
pub const DISABLE_ENV: &str = "PEERDESK_NO_POWER";

/// 真实的系统电源执行器。
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemPower;

/// 现在能不能真的执行。不能时返回原因。
///
/// # Errors
/// 在 cargo 里运行，或设了 [`DISABLE_ENV`]。
pub fn guard(has_env: impl Fn(&str) -> bool) -> Result<(), String> {
    if has_env("CARGO_MANIFEST_DIR") {
        return Err(
            "这是开发构建（在 cargo 里运行），为了不误关开发者的电脑，不执行真实的重启、关机"
                .into(),
        );
    }
    if has_env(DISABLE_ENV) {
        return Err(format!(
            "本机设了环境变量 {DISABLE_ENV}，不执行真实的重启、关机"
        ));
    }
    Ok(())
}

impl PowerExecutor for SystemPower {
    fn execute(&self, action: PowerAction) -> Result<(), String> {
        guard(|name| std::env::var_os(name).is_some())?;
        run(action)
    }
}

#[cfg(windows)]
fn run(action: PowerAction) -> Result<(), String> {
    crate::winpower::execute(action)
}

#[cfg(target_os = "macos")]
fn run(action: PowerAction) -> Result<(), String> {
    crate::macpower::execute(action)
}

#[cfg(target_os = "linux")]
fn run(action: PowerAction) -> Result<(), String> {
    crate::linuxpower::execute(action)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn run(_: PowerAction) -> Result<(), String> {
    Err("这个系统不支持远程重启、关机".into())
}

/// macOS：发给 loginwindow 的 AppleScript。`kAERestart` 的四字符代码是 `rest`、`kAEShutDown` 是 `shut`
/// （都在 AppleEvents.h，事件类 `aevt`）；不带确认框的版本——要弹框的是 `rrst`、`rsdn`，在没人看着的机器上会一直等人点。
#[must_use]
pub fn mac_script(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Restart => r#"tell application "loginwindow" to «event aevtrest»"#,
        PowerAction::Shutdown => r#"tell application "loginwindow" to «event aevtshut»"#,
    }
}

/// macOS：`osascript` 失败的输出翻译成原因和办法。`-1743` 是 `errAEEventNotPermitted`
/// （自动化权限没给），`-600` 是 loginwindow 没有响应（没有人登录图形界面时，QA1134 说这条路不通）。
#[must_use]
pub fn mac_error_text(stderr: &str) -> String {
    let text = stderr.trim();
    let hint = if text.contains("-1743") || text.contains("Not authorized") {
        "没有权限：在那台电脑的“系统设置 → 隐私与安全性 → 自动化”里允许 PeerDesk，然后再试"
    } else if text.contains("-600") || text.contains("isn't running") {
        "系统的登录窗口没有响应（可能还没有人登录图形界面）：Apple 的做法需要有登录的桌面会话"
    } else {
        "系统拒绝了这个操作"
    };
    if text.is_empty() {
        hint.to_owned()
    } else {
        format!("{hint}。系统的原话：{text}")
    }
}

/// Linux：D-Bus 错误翻译成原因和办法。`name` 是 D-Bus 错误名，`message` 是原话。
/// polkit 不放行时 logind 返回 `AccessDenied` 或 `InteractiveAuthorizationRequired`（我们传 `interactive=false`，
/// 不会弹认证框，因为被控端常常没人在）；有程序占着抑制锁时是 `OperationInhibited`（原话里有占用者）。
#[must_use]
pub fn linux_error_text(name: &str, message: &str) -> String {
    let hint = if name.ends_with("AccessDenied")
        || name.ends_with("InteractiveAuthorizationRequired")
    {
        "系统的权限策略（polkit）不允许这个账户重启或关机，常见于机器上还有别的登录会话。\
         办法：在那台电脑上给 PeerDesk 所在的账户加 polkit 规则，或者让 PeerDesk 以管理员（root）服务运行"
    } else if name.ends_with("OperationInhibited") || message.contains("inhibit") {
        "有程序要求系统先别重启或关机（抑制锁）；关掉它，或者在那台电脑上处理后再试"
    } else if name.ends_with("ServiceUnknown") || name.ends_with("NoServer") {
        "连不上系统的 logind 服务（这台电脑可能不是 systemd 系统，或者在容器里）"
    } else {
        "系统拒绝了这个操作"
    };
    if message.is_empty() {
        format!("{hint}（{name}）")
    } else {
        format!("{hint}。系统的原话：{message}（{name}）")
    }
}

/// Windows：`InitiateShutdownW`（或打开关机权限）的错误码翻译成原因和办法。
/// 码值见 winerror.h：5 `ERROR_ACCESS_DENIED`、21 `ERROR_NOT_READY`、1115 `ERROR_SHUTDOWN_IN_PROGRESS`、
/// 1189 `ERROR_SHUTDOWN_USERS_LOGGED_ON`、1190 `ERROR_SHUTDOWN_IS_SCHEDULED`。
#[must_use]
pub fn windows_error_text(code: u32) -> String {
    let hint = match code {
        5 => "没有关机权限（SE_SHUTDOWN_NAME）：PeerDesk 所在的账户不能重启这台电脑，试试用无人值守服务（系统账户）运行",
        21 => "系统还没准备好（开了快速用户切换但没有人登录）",
        1115 => "这台电脑已经在关机或重启了",
        1189 => "还有别的用户登录着，系统不让直接重启",
        1190 => "已经有一个定时的关机在等着，请先取消它",
        _ => "系统拒绝了这个操作",
    };
    format!("{hint}（Windows 错误码 {code}）")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_refuses_inside_cargo_and_when_disabled() {
        assert!(guard(|_| false).is_ok());
        let cargo = guard(|n| n == "CARGO_MANIFEST_DIR").unwrap_err();
        assert!(cargo.contains("开发构建"));
        let off = guard(|n| n == DISABLE_ENV).unwrap_err();
        assert!(off.contains(DISABLE_ENV));
    }

    /// 这个测试本身就是在 cargo 里跑的：真执行器必须拒绝，机器不会动。
    #[test]
    fn the_real_executor_never_acts_under_cargo() {
        assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some() || cfg!(not(test)));
        for action in [PowerAction::Restart, PowerAction::Shutdown] {
            let why = SystemPower.execute(action).unwrap_err();
            assert!(why.contains("开发构建"), "{why}");
        }
    }

    #[test]
    fn mac_scripts_use_the_documented_event_codes() {
        assert!(mac_script(PowerAction::Restart).ends_with("aevtrest»"));
        assert!(mac_script(PowerAction::Shutdown).ends_with("aevtshut»"));
        assert!(mac_script(PowerAction::Restart).contains("loginwindow"));
    }

    #[test]
    fn error_texts_name_the_cause_and_keep_the_original() {
        assert!(mac_error_text("execution error: Not authorized (-1743)").contains("自动化"));
        assert!(mac_error_text("... (-600)").contains("登录"));
        assert!(mac_error_text("boom").contains("boom"));
        assert_eq!(mac_error_text(""), "系统拒绝了这个操作");
        let denied = linux_error_text("org.freedesktop.DBus.Error.AccessDenied", "Access denied");
        assert!(denied.contains("polkit") && denied.contains("Access denied"));
        assert!(linux_error_text(
            "org.freedesktop.DBus.Error.InteractiveAuthorizationRequired",
            ""
        )
        .contains("polkit"));
        assert!(
            linux_error_text("org.freedesktop.login1.OperationInhibited", "x").contains("抑制锁")
        );
        assert!(
            linux_error_text("org.freedesktop.DBus.Error.ServiceUnknown", "x").contains("logind")
        );
        assert!(
            linux_error_text("other", "").contains("(other)")
                || linux_error_text("other", "").contains("（other）")
        );
        for code in [5, 21, 1115, 1189, 1190, 99] {
            assert!(windows_error_text(code).contains(&code.to_string()));
        }
        assert!(windows_error_text(5).contains("SE_SHUTDOWN_NAME"));
    }
}
