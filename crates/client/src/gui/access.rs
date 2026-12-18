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
    // 仅当原系统库打不开、用户仍明确保存时，新记录才写入独立的本地库。
    #[cfg(target_os = "linux")]
    extra: Option<Vault>,
}

impl<'a> SavedPasswords<'a> {
    pub fn new(dir: &Path, keys: &'a dyn KeyStore) -> Self {
        Self {
            dir: dir.to_owned(),
            keys,
            vault: None,
            #[cfg(target_os = "linux")]
            extra: None,
        }
    }

    #[cfg(target_os = "linux")]
    fn read_extra(&mut self) -> Result<(), VaultError> {
        if self.extra.is_none() && self.dir.join(crate::vault::FILE).try_exists()? {
            self.extra = Vault::existing_local(&self.dir, Scope::Saved)?;
        }
        Ok(())
    }

    pub fn get(&mut self, addr: &str) -> Result<Option<&str>, VaultError> {
        #[cfg(target_os = "linux")]
        {
            self.read_extra()?;
            if let Some(password) = self.extra.as_ref().and_then(|v| v.get(addr)) {
                return Ok(Some(password));
            }
        }
        if self.vault.is_none() {
            self.vault = Vault::open_existing(&self.dir, self.keys)?;
        }
        Ok(self.vault.as_ref().and_then(|v| v.get(addr)))
    }

    pub fn set(&mut self, addr: &str, password: Option<&str>) -> Result<(), VaultError> {
        let password = password.filter(|p| !p.is_empty());
        // 仅在写盘成功后放回缓存。失败时下次从磁盘重读，不能把未持久化的修改当作成功。
        #[cfg(target_os = "linux")]
        {
            self.read_extra()?;
            if let Some(password) = password {
                if let Some(mut extra) = self.extra.take() {
                    extra.put(addr, password)?;
                    self.extra = Some(extra);
                    return Ok(());
                }
            }
        }
        let mut vault = match self.vault.take() {
            Some(vault) => vault,
            None if password.is_some() => match Vault::open(&self.dir, self.keys) {
                Ok(vault) => vault,
                #[cfg(target_os = "linux")]
                Err(VaultError::NoKeychain(_)) => {
                    // 已有 PDV1 仍依赖原钥匙串；不能重置密钥或覆盖原件。
                    let mut extra = Vault::new_local(&self.dir, Scope::Saved)?;
                    if let Some(password) = password {
                        extra.put(addr, password)?;
                    }
                    self.extra = Some(extra);
                    return Ok(());
                }
                Err(e) => return Err(e),
            },
            None => {
                let Some(vault) = Vault::open_existing(&self.dir, self.keys)? else {
                    return Ok(());
                };
                vault
            }
        };
        match password {
            Some(password) => vault.put(addr, password)?,
            None => {
                // 原件必须先可删除，否则不能把旧密码暴露为新密码的替代值。
                vault.remove(addr)?;
                #[cfg(target_os = "linux")]
                if let Some(mut extra) = self.extra.take() {
                    extra.remove(addr)?;
                    self.extra = Some(extra);
                }
            }
        }
        self.vault = Some(vault);
        Ok(())
    }
}

pub(super) fn vault_error(error: &VaultError, s: &Strings) -> String {
    #[cfg(target_os = "linux")]
    if matches!(error, VaultError::Identity) {
        return format!("{} (identity.key 0600 / identity.crt)", s.err_identity);
    }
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
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
            .create(&dir)
            .unwrap();
        #[cfg(not(unix))]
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
        let mut saved = SavedPasswords::new(&dir, &store);
        saved.set("a", Some("test-two")).unwrap();
        assert_eq!(saved.get("a").unwrap(), Some("test-two"));
        assert_eq!(
            store.reads.get(),
            if cfg!(target_os = "linux") { 2 } else { 1 }
        );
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
    fn first_save_survives_load_store_and_readback_failures_for_both_scopes() {
        #[derive(Debug)]
        enum Failure {
            Load,
            Store,
            ReadBack,
            Forgotten,
        }
        struct Broken(Failure, Cell<bool>);
        impl KeyStore for Broken {
            fn load(&self) -> Result<Option<[u8; 32]>, crate::vault::KeyError> {
                if matches!(self.0, Failure::Load)
                    || matches!(self.0, Failure::ReadBack) && self.1.get()
                {
                    return Err(crate::vault::KeyError::Other("refused".into()));
                }
                Ok(None)
            }
            fn store(&self, _: &[u8; 32]) -> Result<(), String> {
                assert!(!matches!(self.0, Failure::Load));
                self.1.set(true);
                if matches!(self.0, Failure::Store) {
                    return Err("refused".into());
                }
                Ok(())
            }
        }

        for failure in [
            Failure::Load,
            Failure::Store,
            Failure::ReadBack,
            Failure::Forgotten,
        ] {
            let dir = isolated(&format!("new-{failure:?}"));
            let store = Broken(failure, Cell::default());
            let id = peerdesk_net::Identity::load_or_create(&dir).unwrap();
            let mut local = Access::load(&dir, &store, &ZH).unwrap();
            local
                .save(&dir, &store, Mode::Security, "local-secret", &ZH)
                .unwrap();
            store.1.set(false);
            SavedPasswords::new(&dir, &store)
                .set("peer", Some("remote-secret"))
                .unwrap();
            let recovered = Store::default();
            assert_eq!(
                Access::load(&dir, &recovered, &ZH).unwrap().self_password(),
                "local-secret"
            );
            assert_eq!(
                SavedPasswords::new(&dir, &recovered).get("peer").unwrap(),
                Some("remote-secret")
            );
            assert_eq!(recovered.reads.get(), 0);
            assert_eq!(
                id.fingerprint(),
                peerdesk_net::Identity::load_or_create(&dir)
                    .unwrap()
                    .fingerprint()
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn local_encryption_failure_is_actionable_and_does_not_change_host_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = isolated("private-mode");
        let store = Store::default();
        store.locked.set(true);
        peerdesk_net::Identity::load_or_create(&dir).unwrap();
        let key = dir.join("identity.key");
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut local = Access::load(&dir, &store, &ZH).unwrap();
        let before = local.self_password().to_owned();
        let msg = local
            .save(&dir, &store, Mode::Security, "local-secret", &ZH)
            .unwrap_err();
        assert!(msg.contains("identity.key") && !msg.contains("local-secret"));
        assert_eq!(local.self_password(), before);
        assert!(!dir.join(".credentials").exists());
        std::fs::set_permissions(key, std::fs::Permissions::from_mode(0o600)).unwrap();
        local
            .save(&dir, &store, Mode::Security, "local-secret", &ZH)
            .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn original_device_key_vault_still_uses_its_original_path() {
        let root = isolated("legacy-local");
        let store = Store::default();
        store.missing.set(true);
        SavedPasswords::new(&root, &store)
            .set("peer", Some("saved"))
            .unwrap();
        let old_path = root.join(crate::vault::FILE);
        std::fs::rename(root.join(".credentials/saved.vault"), &old_path).unwrap();
        std::fs::create_dir(root.join("install")).unwrap();
        store.missing.set(false);
        let mut reopened = SavedPasswords::new(&root, &store);
        assert_eq!(reopened.get("peer").unwrap(), Some("saved"));
        reopened.set("peer", Some("again")).unwrap();
        assert!(std::fs::read(&old_path).unwrap().starts_with(b"PDV2"));
        assert!(!root.join(".credentials/saved.vault").exists());
        assert_eq!(
            SavedPasswords::new(&root, &store).get("peer").unwrap(),
            Some("again")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_external_host_file_never_reactivates_temporary_access() {
        let root = isolated("fail-closed");
        let dir = root.join("install");
        std::fs::create_dir(&dir).unwrap();
        let store = Store::default();
        store.locked.set(true);
        Access::load(&root, &store, &ZH)
            .unwrap()
            .save(&root, &store, Mode::Security, "local-secret", &ZH)
            .unwrap();
        assert!(std::fs::read(root.join(".credentials/host.vault"))
            .unwrap()
            .starts_with(b"PDL1"));
        assert_eq!(
            Access::load(&root, &store, &ZH).unwrap().self_password(),
            "local-secret"
        );
        std::fs::rename(&dir, root.join("offline")).unwrap();
        assert!(Access::load(&root, &store, &ZH).is_err());
        std::fs::remove_dir_all(root).unwrap();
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
        let outgoing = root.join(".credentials/saved.vault");
        let incoming = root.join(".credentials/host.vault");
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
    fn lost_keyring_entry_keeps_original_and_local_cache_cannot_overwrite_changed_ciphertext() {
        let root = isolated("lost-key");
        let store = Store::default();
        SavedPasswords::new(&root, &store)
            .set("old", Some("secret"))
            .unwrap();
        let file = root.join(crate::vault::FILE);
        let original = std::fs::read(&file).unwrap();
        let key = store.key.take();
        let mut saved = SavedPasswords::new(&root, &store);
        saved.set("new", Some("first")).unwrap();
        assert!(store.key.get().is_none());
        assert_eq!(std::fs::read(&file).unwrap(), original);
        let mut other = SavedPasswords::new(&root, &store);
        other.set("new", Some("second")).unwrap();
        assert!(saved.set("new", Some("stale")).is_err());
        assert_eq!(saved.get("new").unwrap(), Some("second"));
        store.key.set(key);
        assert_eq!(saved.get("old").unwrap(), Some("secret"));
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
        let mut added = SavedPasswords::new(&root, &store);
        added.set("second", Some("new")).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let mut reopened = SavedPasswords::new(&root, &store);
        assert_eq!(reopened.get("second").unwrap(), Some("new"));
        assert!(matches!(
            reopened.get("host"),
            Err(VaultError::NoKeychain(_))
        ));
        reopened.set("host", Some("explicit-update")).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert!(reopened.set("host", None).is_err());
        store.missing.set(false);
        let mut recovered = SavedPasswords::new(&root, &store);
        assert_eq!(recovered.get("second").unwrap(), Some("new"));
        assert_eq!(recovered.get("host").unwrap(), Some("explicit-update"));
        assert_eq!(
            Vault::open(&root, &store).unwrap().get("host"),
            Some("original")
        );
        recovered.set("host", None).unwrap();
        let mut again = SavedPasswords::new(&root, &store);
        assert_eq!(again.get("host").unwrap(), None);
        assert_eq!(again.get("second").unwrap(), Some("new"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn absent_dbus_session_saves_with_the_real_linux_backend() {
        // 两个隔离子进程分别覆盖没有会话总线和 Debian/Xfce 有总线、无 Secret Service。
        // 子进程也走 GUI 实际的数据目录解析和身份初始化，不碰当前用户的凭据。
        const CHILD: &str = "PEERDESK_TEST_MISSING_DBUS_CHILD";
        const NO_BUS: &str = "unix:path=/nonexistent/peerdesk/test-no-session";
        if let Some(sandbox) = std::env::var_os(CHILD) {
            let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
            let root = crate::remote::default_data_dir();
            assert_eq!(root, PathBuf::from(sandbox));
            assert!(bus == NO_BUS || bus.starts_with(&format!("unix:path={}/", root.display())));
            peerdesk_net::Identity::load_or_create(&root).unwrap();
            let mut saved = SavedPasswords::new(&root, &crate::keychain::SAVED);
            saved.set("demo", Some("synthetic")).unwrap();
            assert!(std::fs::read(root.join(".credentials/saved.vault"))
                .unwrap()
                .starts_with(b"PDV2"));
            let mut reopened = SavedPasswords::new(&root, &crate::keychain::SAVED);
            assert_eq!(reopened.get("demo").unwrap(), Some("synthetic"));
            return;
        }
        let exe = std::env::current_exe().unwrap();
        for running in [false, true] {
            let root = isolated(if running { "no-service" } else { "no-bus" });
            let mut command = if running {
                let conf = root.join("bus.conf");
                let xml = format!(
                    r#"<busconfig>
                  <type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>
                  <policy context="default">
                    <allow user="*"/><allow send_destination="*"/><allow receive_sender="*"/>
                  </policy></busconfig>"#,
                    root.display()
                );
                std::fs::write(&conf, xml).unwrap();
                let mut run = std::process::Command::new("dbus-run-session");
                run.arg(format!("--config-file={}", conf.display()))
                    .arg("--")
                    .arg(&exe);
                run
            } else {
                let mut run = std::process::Command::new(&exe);
                run.env("DBUS_SESSION_BUS_ADDRESS", NO_BUS);
                run
            };
            let outcome = command
                .args([
                    "--exact",
                    "gui::access::tests::absent_dbus_session_saves_with_the_real_linux_backend",
                    "--nocapture",
                ])
                .env(CHILD, &root)
                .env("PEERDESK_DATA_DIR", &root)
                .output();
            std::fs::remove_dir_all(root).unwrap();
            if running && matches!(&outcome, Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                // 发行版最小化镜像里可能没有 dbus-run-session。
                continue;
            }
            let outcome = outcome.unwrap();
            assert!(
                outcome.status.success()
                    && String::from_utf8_lossy(&outcome.stdout).contains("1 passed"),
                "{}",
                String::from_utf8_lossy(&outcome.stderr)
            );
        }
    }

    #[test]
    fn locked_keychain_never_downgrades_host_access() {
        let dir = isolated("host");
        let store = Store::default();
        let mut local = Access::load(&dir, &store, &ZH).unwrap();
        let secret = "private-sample";
        local
            .save(&dir, &store, Mode::Security, secret, &ZH)
            .unwrap();
        store.locked.set(true);
        assert!(local.save(&dir, &store, Mode::Temporary, "", &ZH).is_err());
        assert_eq!(local.self_password(), secret);
        assert!(Access::load(&dir, &store, &ZH).is_err());
        store.locked.set(false);
        assert_eq!(
            Access::load(&dir, &store, &ZH).unwrap().mode,
            Mode::Security
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
