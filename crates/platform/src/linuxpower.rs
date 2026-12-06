//! Linux 的重启、关机胶水：systemd-logind 的 D-Bus 方法（只调系统接口，由 CI 以外的实机验证；
//! 测试构建不能真的重启，见 `power.rs` 的保险）。
//!
//! 依据：systemd 文档 `org.freedesktop.login1(5)`：`Reboot(in b interactive)`、`PowerOff(in b interactive)`，
//! 布尔参数表示 polkit 需要认证时能不能向用户询问。我们传 `false`：被控端常常没人在，弹认证框没有意义，
//! 不放行就如实返回错误。

use peerdesk_core::proto::PowerAction;

use crate::power::linux_error_text;

pub(crate) fn execute(action: PowerAction) -> Result<(), String> {
    let method = match action {
        PowerAction::Restart => "Reboot",
        PowerAction::Shutdown => "PowerOff",
    };
    let conn = zbus::blocking::Connection::system()
        .map_err(|e| linux_error_text("NoServer", &format!("连不上系统总线：{e}")))?;
    match conn.call_method(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1",
        Some("org.freedesktop.login1.Manager"),
        method,
        &(false,),
    ) {
        Ok(_) => Ok(()),
        Err(zbus::Error::MethodError(name, message, _)) => Err(linux_error_text(
            name.as_str(),
            message.as_deref().unwrap_or_default(),
        )),
        Err(e) => Err(linux_error_text("Error", &e.to_string())),
    }
}
