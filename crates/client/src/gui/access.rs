//! 桌面访问凭据。临时密码只在内存中，本机长期密码与已保存的连接密码分开加密。
use super::{i18n::Strings, password};
use crate::vault::{KeyStore, Vault, VaultError};
use peerdesk_core::auth::Auth;
use std::path::{Path, PathBuf};

const FOLDER: &str = "host-access";
const ENTRY: &str = "access";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mode {
    Temporary,
    Security,
    Both,
}

pub(super) struct Access {
    pub mode: Mode,
    temporary: String,
    security: String,
}

fn valid(secret: &str) -> bool {
    (10..=128).contains(&secret.chars().count())
        && !secret.trim().is_empty()
        && !secret.chars().any(char::is_control)
}

/// 密码只在用户操作时读取。只缓存成功打开的文件，解锁后下次操作即可重试。
pub(super) struct SavedPasswords<'a> {
    dir: PathBuf,
    keys: &'a dyn KeyStore,
    vault: Option<Vault>,
}

impl<'a> SavedPasswords<'a> {
    pub fn new(dir: &Path, keys: &'a dyn KeyStore) -> Self {
        Self {
            dir: dir.to_owned(),
            keys,
            vault: None,
        }
    }

    pub fn get(&mut self, addr: &str) -> Result<Option<&str>, VaultError> {
        if self.vault.is_none() {
            self.vault = Vault::open_existing(&self.dir, self.keys)?;
        }
        Ok(self.vault.as_ref().and_then(|v| v.get(addr)))
    }

    pub fn set(&mut self, addr: &str, password: Option<&str>) -> Result<(), VaultError> {
        let password = password.filter(|p| !p.is_empty());
        // 仅在写盘成功后放回缓存。失败时下次从磁盘重读，不能把未持久化的修改当作成功。
        let mut vault = match self.vault.take() {
            Some(vault) => vault,
            None if password.is_some() => Vault::open(&self.dir, self.keys)?,
            None => {
                let Some(vault) = Vault::open_existing(&self.dir, self.keys)? else {
                    return Ok(());
                };
                vault
            }
        };
        match password {
            Some(password) => vault.put(addr, password)?,
            None => vault.remove(addr)?,
        }
        self.vault = Some(vault);
        Ok(())
    }
}

pub(super) fn vault_error(error: &VaultError, s: &Strings) -> String {
    if cfg!(target_os = "linux") && matches!(error, VaultError::NoKeychain(_)) {
        return s.secret_service_help.to_owned();
    }
    error.to_string()
}

impl Access {
    pub fn load(dir: &Path, keys: &dyn KeyStore, s: &Strings) -> Result<Self, String> {
        let folder = dir.join(FOLDER);
        let mut access = Self {
            mode: Mode::Temporary,
            temporary: password::generate()?,
            security: String::new(),
        };
        // 默认模式不会唤起系统钥匙串。已配置的凭据打不开时不得悄悄切到临时访问。
        let Some(vault) = Vault::open_existing(&folder, keys).map_err(|e| vault_error(&e, s))?
        else {
            return Ok(access);
        };
        let record = vault.get(ENTRY).ok_or("无法读取本机访问设置")?;
        if record == "temporary" {
            return Ok(access);
        }
        let (mode, secret) = record.split_once('\n').ok_or("本机访问设置格式无效")?;
        access.mode = match mode {
            "security" if valid(secret) => Mode::Security,
            "both" if valid(secret) => Mode::Both,
            _ => return Err("本机访问设置无效".into()),
        };
        access.security = secret.to_owned();
        Ok(access)
    }

    pub fn save(
        &mut self,
        dir: &Path,
        keys: &dyn KeyStore,
        mode: Mode,
        input: &str,
        s: &Strings,
    ) -> Result<(), String> {
        if mode == self.mode && input.is_empty() {
            return Ok(());
        }
        let secret = if mode == Mode::Temporary {
            String::new()
        } else if input.is_empty() {
            self.security.clone()
        } else {
            input.to_owned()
        };
        if mode != Mode::Temporary && !valid(&secret) {
            return Err("安全密码无效".into());
        }
        let record = match mode {
            Mode::Temporary => "temporary".to_owned(),
            Mode::Security => format!("security\n{secret}"),
            Mode::Both => format!("both\n{secret}"),
        };
        // 一条加密记录原子替换。先落盘，再修改当前会话接受的密码。
        let folder = dir.join(FOLDER);
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let temporary = password::generate()?;
        let mut vault = Vault::open(&folder, keys).map_err(|e| vault_error(&e, s))?;
        vault.put(ENTRY, &record).map_err(|e| e.to_string())?;
        self.mode = mode;
        self.security = secret;
        self.temporary = temporary;
        Ok(())
    }

    pub fn temporary(&self) -> Option<&str> {
        (self.mode != Mode::Security).then_some(&self.temporary)
    }

    pub fn renew(&mut self) -> Result<(), String> {
        self.temporary = password::generate()?;
        Ok(())
    }

    pub fn self_password(&self) -> &str {
        self.temporary().unwrap_or(&self.security)
    }

    pub fn auth(&self) -> Auth {
        match self.mode {
            Mode::Both => Auth::Either {
                temporary: self.temporary.clone(),
                security: self.security.clone(),
            },
            Mode::Temporary | Mode::Security => Auth::Password(self.self_password().into()),
        }
    }
}

pub(super) struct Editor {
    pub mode: Mode,
    pub secret: String,
    pub confirm: String,
    pub error: Option<String>,
}

impl Editor {
    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            secret: String::new(),
            confirm: String::new(),
            error: None,
        }
    }

    pub fn validate(&self, has_secret: bool, s: &Strings) -> Result<(), &'static str> {
        if self.mode == Mode::Temporary
            || (has_secret && self.secret.is_empty() && self.confirm.is_empty())
        {
            return Ok(());
        }
        if !valid(&self.secret) {
            return Err(s.security_length);
        }
        if self.secret != self.confirm {
            return Err(s.security_mismatch);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::ZH;
    use std::cell::Cell;

    #[derive(Default)]
    struct Store {
        key: Cell<Option<[u8; 32]>>,
        locked: Cell<bool>,
        reads: Cell<usize>,
    }
    impl KeyStore for Store {
        fn load(&self) -> Result<Option<[u8; 32]>, String> {
            self.reads.set(self.reads.get() + 1);
            if self.locked.get() {
                Err("locked".into())
            } else {
                Ok(self.key.get())
            }
        }
        fn store(&self, key: &[u8; 32]) -> Result<(), String> {
            self.key.set(Some(*key));
            Ok(())
        }
    }
    fn isolated(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pd-keyring-{label}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn a_restart_replaces_only_temporary_access_and_ignores_old_cleartext() {
        let dir = std::env::temp_dir().join(format!("pd-access-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::default();
        std::fs::write(dir.join("session-password"), "abcde234").unwrap();
        let mut local = Access::load(&dir, &store, &ZH).unwrap();
        let first = local.temporary().unwrap().to_owned();
        assert_ne!(first, "abcde234");
        assert_ne!(
            Access::load(&dir, &store, &ZH).unwrap().temporary(),
            Some(first.as_str())
        );
        assert!(store.key.get().is_none());
        let long = "private-sample";
        local.save(&dir, &store, Mode::Both, long, &ZH).unwrap();
        let bytes = std::fs::read(dir.join(FOLDER).join(crate::vault::FILE)).unwrap();
        assert!(!bytes
            .windows(long.len())
            .any(|chunk| chunk == long.as_bytes()));
        let mut next = Access::load(&dir, &store, &ZH).unwrap();
        assert!(
            matches!(next.auth(), Auth::Either{ temporary, security } if security == long && temporary != first)
        );
        let previous = next.temporary().unwrap().to_string();
        next.renew().unwrap();
        assert_ne!(next.temporary(), Some(previous.as_str()));
        next.save(&dir, &store, Mode::Security, "", &ZH).unwrap();
        let mut permanent = Access::load(&dir, &store, &ZH).unwrap();
        assert_eq!(permanent.temporary(), None);
        assert_eq!(permanent.auth(), Auth::Password(long.into()));
        assert_eq!(permanent.self_password(), long);
        assert!(Access::load(&dir, &Store::default(), &ZH).is_err());
        permanent
            .save(&dir, &store, Mode::Temporary, "", &ZH)
            .unwrap();
        assert_eq!(
            Access::load(&dir, &store, &ZH).unwrap().mode,
            Mode::Temporary
        );
        std::fs::write(dir.join(FOLDER).join(crate::vault::FILE), b"broken").unwrap();
        assert!(Access::load(&dir, &store, &ZH).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_security_password_cannot_replace_working_access() {
        let mut editor = Editor::new(Mode::Both);
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_length));
        editor.secret = "           ".into();
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_length));
        editor.secret = "12345678".into();
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_length));
        editor.secret = "this is long enough".into();
        assert_eq!(editor.validate(false, &ZH), Err(ZH.security_mismatch));
        editor.confirm.clone_from(&editor.secret);
        assert!(editor.validate(false, &ZH).is_ok());
        assert!(Editor::new(Mode::Security).validate(true, &ZH).is_ok());
        assert!(Editor::new(Mode::Temporary).validate(false, &ZH).is_ok());
    }

    #[test]
    fn keeping_temporary_access_or_rejecting_a_secret_preserves_the_working_password() {
        let dir = std::env::temp_dir().join(format!("pd-access-validation-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let store = Store::default();
        let mut access = Access::load(&dir, &store, &ZH).unwrap();
        let temporary = access.self_password().to_owned();
        assert!(password::is_valid(&temporary));
        assert!(!password::is_valid("abcdefg0"));
        assert!(!password::is_valid("abcdefg"));
        access.save(&dir, &store, Mode::Temporary, "", &ZH).unwrap();
        assert!(access.save(&dir, &store, Mode::Both, "", &ZH).is_err());
        assert!(access
            .save(&dir, &store, Mode::Security, "too-short", &ZH)
            .is_err());
        assert_eq!(access.mode, Mode::Temporary);
        assert_eq!(access.self_password(), temporary);
        assert!(store.key.get().is_none());
        assert!(!dir.join(FOLDER).exists());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn unreadable_access_mode_cannot_silently_enable_temporary_access() {
        let dir = std::env::temp_dir().join(format!("pd-access-mode-{}", std::process::id()));
        let folder = dir.join(FOLDER);
        std::fs::create_dir_all(&folder).unwrap();
        let store = Store::default();
        let mut vault = Vault::open(&folder, &store).unwrap();
        for record in [
            "unknown\nvalid-length",
            "security\nshort",
            "both\n           ",
        ] {
            vault.put(ENTRY, record).unwrap();
            assert_eq!(
                Access::load(&dir, &store, &ZH).err().as_deref(),
                Some("本机访问设置无效")
            );
        }
        vault.put(ENTRY, "security\nvalid-length").unwrap();
        let access = Access::load(&dir, &store, &ZH).unwrap();
        assert_eq!(access.mode, Mode::Security);
        assert!(access.temporary().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_password_file_needs_no_keychain_for_lookup_or_opt_out() {
        let dir = isolated("empty");
        let store = Store::default();
        let mut saved = SavedPasswords::new(&dir, &store);
        assert_eq!(saved.get("a").unwrap(), None);
        saved.set("a", None).unwrap();
        saved.set("a", Some("")).unwrap();
        assert_eq!(store.reads.get(), 0);
        assert!(store.key.get().is_none());
        assert!(!dir.join(crate::vault::FILE).exists());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn a_failed_open_retries_on_the_next_operation_and_only_caches_success() {
        let dir = isolated("retry");
        let store = Store::default();
        store.locked.set(true);
        let mut saved = SavedPasswords::new(&dir, &store);
        assert!(matches!(
            saved.set("a", Some("test-one")),
            Err(VaultError::NoKeychain(_))
        ));
        assert!(!dir.join(crate::vault::FILE).exists());
        store.locked.set(false);
        saved.set("a", Some("test-two")).unwrap();
        assert_eq!(saved.get("a").unwrap(), Some("test-two"));
        assert_eq!(store.reads.get(), 2);
        let file = dir.join(crate::vault::FILE);
        let bytes = std::fs::read(&file).unwrap();
        let mut reopened = SavedPasswords::new(&dir, &store);
        store.locked.set(true);
        assert!(matches!(reopened.get("a"), Err(VaultError::NoKeychain(_))));
        assert!(matches!(
            reopened.set("a", None),
            Err(VaultError::NoKeychain(_))
        ));
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        store.locked.set(false);
        assert_eq!(reopened.get("a").unwrap(), Some("test-two"));
        reopened.set("a", None).unwrap();
        assert_eq!(Vault::open(&dir, &store).unwrap().get("a"), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn explain_desktop_keychain_recovery_in_both_languages() {
        let unavailable = VaultError::NoKeychain("private diagnostic".into());
        for s in [&ZH, &crate::gui::i18n::EN] {
            let msg = vault_error(&unavailable, s);
            assert!(msg.contains("Secret Service") && msg.contains("gnome-keyring"));
            assert!(!msg.contains("private diagnostic"));
            assert_eq!(
                vault_error(&VaultError::Corrupt, s),
                VaultError::Corrupt.to_string()
            );
        }
    }

    #[test]
    fn failed_writes_do_not_replace_a_saved_password_or_skip_a_later_deletion() {
        let dir = isolated("write");
        let store = Store::default();
        let mut saved = SavedPasswords::new(&dir, &store);
        saved.set("a", Some("old")).unwrap();
        let tmp = dir.join(crate::vault::FILE).with_extension("vault.tmp");
        std::fs::create_dir(&tmp).unwrap();
        assert!(saved.set("a", Some("new")).is_err());
        assert_eq!(saved.get("a").unwrap(), Some("old"));
        assert!(saved.set("a", None).is_err());
        std::fs::remove_dir(&tmp).unwrap();
        saved.set("a", None).unwrap();
        assert!(Vault::open(&dir, &store).unwrap().get("a").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn locked_keychain_never_downgrades_host_access() {
        let dir = isolated("host");
        let store = Store::default();
        store.locked.set(true);
        let mut local = Access::load(&dir, &store, &ZH).unwrap();
        let temporary = local.self_password().to_owned();
        let secret = "private-sample";
        assert!(local
            .save(&dir, &store, Mode::Security, secret, &ZH)
            .is_err());
        assert_eq!(local.self_password(), temporary);
        store.locked.set(false);
        local
            .save(&dir, &store, Mode::Security, secret, &ZH)
            .unwrap();
        store.locked.set(true);
        assert!(Access::load(&dir, &store, &ZH).is_err());
        store.locked.set(false);
        assert_eq!(
            Access::load(&dir, &store, &ZH).unwrap().mode,
            Mode::Security
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
