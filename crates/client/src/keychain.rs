//! 操作系统凭据库只用于登录续签，远控密码不进入钥匙串。
const SERVICE: &str = "PeerDesk";
const ACCOUNT_REFRESH: &str = "official-device-refresh";
fn entry(account: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, account).map_err(|e| e.to_string())
}

// 与远控密码的密钥隔离。只持久化轮换后的刷新凭证，钥匙串不可用时不回退到文件。
pub(crate) fn account_refresh() -> Result<Option<String>, ()> {
    match entry(ACCOUNT_REFRESH).map_err(|_| ())?.get_password() {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(()),
    }
}

// keyring 3.6 的 macOS 后端在更新和删除前都会调用 find_generic_password，
// 取回旧凭证，启动续签时可能再次弹出授权。SecItem 接口可直接按原服务和账号操作。
#[cfg(target_os = "macos")]
pub(crate) fn set_account_refresh(secret: Option<&str>) -> Result<(), ()> {
    use security_framework::passwords::{delete_generic_password, set_generic_password};
    match secret {
        Some(value) => {
            set_generic_password(SERVICE, ACCOUNT_REFRESH, value.as_bytes()).map_err(|_| ())
        }
        None => match delete_generic_password(SERVICE, ACCOUNT_REFRESH)
            .map_err(keyring::macos::decode_error)
        {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(()),
        },
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_account_refresh(secret: Option<&str>) -> Result<(), ()> {
    let entry = entry(ACCOUNT_REFRESH).map_err(|_| ())?;
    match secret {
        Some(value) => entry.set_password(value).map_err(|_| ()),
        None => match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(()),
        },
    }
}
