//! 桌面访问凭据。临时密码只在内存中，本机长期密码与已保存的连接密码分开加密。
use super::{i18n::Strings, password};
use crate::vault::{KeyStore, Scope, Vault, VaultError, HOST_FOLDER as FOLDER};
use peerdesk_core::auth::Auth;
use std::path::{Path, PathBuf};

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
        let mut access = Self {
            mode: Mode::Temporary,
            temporary: password::generate()?,
            security: String::new(),
        };
        // 默认模式不会唤起系统钥匙串。已配置的凭据打不开时不得悄悄切到临时访问。
        let Some(vault) =
            Vault::existing_for(dir, keys, Scope::Host).map_err(|e| vault_error(&e, s))?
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
        let mut vault = Vault::open_for(dir, keys, Scope::Host).map_err(|e| vault_error(&e, s))?;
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
        #[cfg(target_os = "linux")]
        missing: Cell<bool>,
    }
    impl KeyStore for Store {
        fn load(&self) -> Result<Option<[u8; 32]>, crate::vault::KeyError> {
            self.reads.set(self.reads.get() + 1);
            #[cfg(target_os = "linux")]
            if self.missing.get() {
                return Err(crate::vault::KeyError::MissingService);
            }
            if self.locked.get() {
                Err(crate::vault::KeyError::Other("locked".into()))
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
        // 用非目录阻止临时文件写入，测试不依赖随机临时文件名。
        let backup = dir.with_extension("backup");
        for value in [Some("new"), None] {
            std::fs::rename(&dir, &backup).unwrap();
            std::fs::write(&dir, b"not a directory").unwrap();
            assert!(saved.set("a", value).is_err());
            std::fs::remove_file(&dir).unwrap();
            std::fs::rename(&backup, &dir).unwrap();
            assert_eq!(saved.get("a").unwrap(), Some("old"));
        }
        saved.set("a", None).unwrap();
        assert!(Vault::open(&dir, &store).unwrap().get("a").is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_service_uses_separate_local_keys_and_reopens_after_service_recovery() {
        use std::os::unix::fs::PermissionsExt;
        let root = isolated("local");
        let store = Store::default();
        store.missing.set(true);
        let mut access = Access::load(&root, &store, &ZH).unwrap();
        let mut saved = SavedPasswords::new(&root, &store);
        assert_eq!(saved.get("remote").unwrap(), None);
        assert!(!root.join("identity.key").exists());
        assert_eq!(store.reads.get(), 0);
        let temporary = access.self_password().to_owned();
        saved.set("remote", Some("secret-connection")).unwrap();
        access
            .save(&root, &store, Mode::Security, "secret-incoming", &ZH)
            .unwrap();
        assert!(store.key.get().is_none());
        let outgoing = root.join(crate::vault::FILE);
        let incoming = root.join(FOLDER).join(crate::vault::FILE);
        for file in [&incoming, &outgoing] {
            assert_eq!(
                std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
            let bytes = std::fs::read(file).unwrap();
            assert!(bytes.starts_with(b"PDV2"));
            let text = String::from_utf8_lossy(&bytes);
            for plain in ["secret-connection", "secret-incoming", &temporary, "remote"] {
                assert!(!text.contains(plain));
            }
        }
        let read_count = store.reads.get();
        store.missing.set(false);
        let next = Access::load(&root, &store, &ZH).unwrap();
        assert_eq!(next.mode, Mode::Security);
        assert_eq!(next.self_password(), "secret-incoming");
        assert!(next.temporary().is_none());
        let mut again = SavedPasswords::new(&root, &store);
        assert_eq!(again.get("remote").unwrap(), Some("secret-connection"));
        again.set("remote", Some("replacement")).unwrap();
        assert_eq!(store.reads.get(), read_count);
        assert_eq!(
            SavedPasswords::new(&root, &store).get("remote").unwrap(),
            Some("replacement")
        );
        let original = std::fs::read(&outgoing).unwrap();
        std::fs::copy(&incoming, &outgoing).unwrap();
        assert_eq!(Vault::open(&root, &store).unwrap_err(), VaultError::Corrupt);
        std::fs::write(&outgoing, &original).unwrap();
        let key_file = root.join("identity.key");
        std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(Vault::open(&root, &store).unwrap_err(), VaultError::Corrupt);
        std::fs::remove_file(&key_file).unwrap();
        assert!(Access::load(&root, &store, &ZH).is_err());
        assert_eq!(Vault::open(&root, &store).unwrap_err(), VaultError::Corrupt);
        assert!(!key_file.exists());
        assert_eq!(std::fs::read(&outgoing).unwrap(), original);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_service_does_not_rekey_an_existing_keyring_vault() {
        let root = isolated("keep-keyring");
        let store = Store::default();
        let mut saved = SavedPasswords::new(&root, &store);
        saved.set("host", Some("original")).unwrap();
        let file = root.join(crate::vault::FILE);
        let bytes = std::fs::read(&file).unwrap();
        assert!(bytes.starts_with(b"PDV1"));
        store.missing.set(true);
        assert!(matches!(
            SavedPasswords::new(&root, &store).set("host", Some("new")),
            Err(VaultError::NoKeychain(_))
        ));
        assert_eq!(std::fs::read(file).unwrap(), bytes);
        assert!(!root.join("identity.key").exists());
        store.missing.set(false);
        assert_eq!(
            SavedPasswords::new(&root, &store).get("host").unwrap(),
            Some("original")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn absent_dbus_session_saves_with_the_real_linux_backend() {
        // 仅在断开用户 D-Bus 的子进程中调用系统钥匙串。不能改并行测试进程的环境。
        const CHILD: &str = "PEERDESK_TEST_MISSING_DBUS_CHILD";
        const NO_BUS: &str = "unix:path=/nonexistent/peerdesk/test-no-session";
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), NO_BUS);
            let root = isolated("no-bus");
            let mut saved = SavedPasswords::new(&root, &crate::keychain::SAVED);
            saved.set("demo", Some("synthetic")).unwrap();
            let mut reopened = SavedPasswords::new(&root, &crate::keychain::SAVED);
            assert_eq!(reopened.get("demo").unwrap(), Some("synthetic"));
            std::fs::remove_dir_all(root).unwrap();
            return;
        }
        let outcome = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "gui::access::tests::absent_dbus_session_saves_with_the_real_linux_backend",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("DBUS_SESSION_BUS_ADDRESS", NO_BUS)
            .output()
            .unwrap();
        assert!(
            outcome.status.success()
                && String::from_utf8_lossy(&outcome.stdout).contains("1 passed"),
            "{}",
            String::from_utf8_lossy(&outcome.stderr)
        );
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
