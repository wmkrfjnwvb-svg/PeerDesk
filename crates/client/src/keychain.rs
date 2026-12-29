//! 系统钥匙串里存保存密码用的加密密钥（见 `vault.rs`）：Windows 凭据管理器、macOS 钥匙串、Linux Secret Service。
//!
//! 只调用系统接口，在覆盖率排除名单里（`scripts/coverage.sh`）。测试构建不碰开发者电脑的钥匙串：
//! 逻辑测试用内存里的 `KeyStore`。

use crate::vault::{KeyError, KeyStore};

const SERVICE: &str = "PeerDesk";
/// 连接别人的凭据和本机被控密码使用独立密钥。
pub const SAVED: SystemKeyStore = SystemKeyStore("saved-passwords-key");
pub const HOST: SystemKeyStore = SystemKeyStore("host-access-key");

/// 系统钥匙串。
#[derive(Debug)]
pub struct SystemKeyStore(&'static str);

fn entry(account: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, account).map_err(|e| e.to_string())
}

// 识别明确的服务缺失，便于诊断旧库故障。是否能创建本地库由 Vault 判断。
#[cfg(target_os = "linux")]
fn missing_service(error: &keyring::Error) -> bool {
    use secret_service::Error as SecretError;
    let keyring::Error::PlatformFailure(source) = error else {
        return false;
    };
    let Some(error) = source.downcast_ref::<SecretError>() else {
        return false;
    };
    matches!(
        error,
        SecretError::Unavailable | SecretError::ZbusFdo(zbus::fdo::Error::ServiceUnknown(_))
    ) || matches!(error, SecretError::Zbus(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown")
        || matches!(error, SecretError::Zbus(zbus::Error::FDO(inner))
            if matches!(inner.as_ref(), zbus::fdo::Error::ServiceUnknown(_)))
}

impl KeyStore for SystemKeyStore {
    fn load(&self) -> Result<Option<[u8; 32]>, KeyError> {
        match entry(self.0).map_err(KeyError::Other)?.get_password() {
            Ok(text) => {
                let invalid = || KeyError::Other("钥匙串里的密钥格式不对".to_owned());
                if text.len() != 64 || !text.is_ascii() {
                    return Err(invalid());
                }
                let mut key = [0; 32];
                for (byte, digits) in key.iter_mut().zip(text.as_bytes().chunks_exact(2)) {
                    let digits = std::str::from_utf8(digits).map_err(|_| invalid())?;
                    *byte = u8::from_str_radix(digits, 16).map_err(|_| invalid())?;
                }
                Ok(Some(key))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            #[cfg(target_os = "linux")]
            Err(e) if missing_service(&e) => Err(KeyError::MissingService),
            Err(e) => Err(KeyError::Other(e.to_string())),
        }
    }

    fn store(&self, key: &[u8; 32]) -> Result<(), String> {
        let text: String = key.iter().map(|b| format!("{b:02x}")).collect();
        entry(self.0)?
            .set_password(&text)
            .map_err(|e| e.to_string())
    }
}

// 与远控密码的密钥隔离。只持久化轮换后的刷新凭证，钥匙串不可用时不回退到文件。
pub(crate) fn account_refresh() -> Result<Option<String>, ()> {
    match entry("official-device-refresh")
        .map_err(|_| ())?
        .get_password()
    {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(()),
    }
}

pub(crate) fn set_account_refresh(secret: Option<&str>) -> Result<(), ()> {
    let entry = entry("official-device-refresh").map_err(|_| ())?;
    match secret {
        Some(value) => entry.set_password(value).map_err(|_| ()),
        None => match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(()),
        },
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use secret_service::Error as SecretError;

    #[test]
    fn no_provider_on_a_running_bus_differs_from_a_locked_keyring(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Debian/Xfce 在已有会话总线但没有 org.freedesktop.secrets 时，返回 MethodError。
        // 用同一条提示文字验证判定只依赖 D-Bus 规定的错误名。
        let message = zbus::Message::method("/", "OpenSession")?.build(&())?;
        for (name, absent) in [
            ("org.freedesktop.DBus.Error.ServiceUnknown", true),
            ("org.freedesktop.DBus.Error.AccessDenied", false),
            ("org.freedesktop.Secret.Error.IsLocked", false),
        ] {
            let error = zbus::Error::MethodError(
                name.try_into()?,
                Some("ServiceUnknown".into()),
                message.clone(),
            );
            let error = keyring::Error::PlatformFailure(Box::new(SecretError::Zbus(error)));
            assert_eq!(missing_service(&error), absent);
        }
        Ok(())
    }

    #[test]
    fn only_evidence_of_an_absent_provider_reports_missing_service() {
        let error = |e| keyring::Error::PlatformFailure(Box::new(e));
        assert!(missing_service(&error(SecretError::Unavailable)));
        assert!(missing_service(&error(SecretError::ZbusFdo(
            zbus::fdo::Error::ServiceUnknown("absent".into())
        ))));
        for failure in [
            SecretError::Locked,
            SecretError::Prompt,
            SecretError::NoResult,
            SecretError::ZbusFdo(zbus::fdo::Error::AccessDenied("denied".into())),
        ] {
            assert!(!missing_service(&error(failure)));
        }
        assert!(!missing_service(&keyring::Error::NoStorageAccess(
            Box::new(SecretError::Locked)
        )));
        assert!(!missing_service(&keyring::Error::NoEntry));
    }
}
