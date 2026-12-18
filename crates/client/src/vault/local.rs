//! Linux 新建 PDV2 库。安装位置可能随升级变化，故在用户目录保存固定入口，
//! 入口为本地密文或指向已选私有目录的记录。记录丢失目标时必须报错，不能让
//! 设了长期密码的设备静默退回临时访问。旧版库仍从原路径读取。

use super::{atomic_write, Scope, VaultError, LOCAL_MAGIC};
use std::ffi::OsStr;
use std::fs::{self, DirBuilder};
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

const REDIRECT: &[u8; 4] = b"PDL1";
const PRIVATE: &str = ".credentials";

fn uid() -> io::Result<u32> {
    // /proc/self 的所有者有时是 root（禁止 core dump）。读取内核报告的有效 UID。
    fs::read_to_string("/proc/self/status")?
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|ids| ids.split_whitespace().nth(1)?.parse().ok())
        .ok_or_else(unsafe_path)
}

fn unsafe_path() -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, "本地密码目录或文件权限不安全")
}

fn profile_owner(root: &Path) -> io::Result<u32> {
    let user = uid()?;
    let m = root.metadata()?;
    if !m.is_dir() || m.uid() != user || m.mode() & 0o002 != 0 {
        return Err(unsafe_path());
    }
    Ok(user)
}

fn private_file(path: &Path, user: u32) -> io::Result<Vec<u8>> {
    let m = path.symlink_metadata()?;
    if !m.is_file() || m.uid() != user || m.nlink() != 1 || m.mode() & 0o077 != 0 {
        return Err(unsafe_path());
    }
    fs::read(path)
}

/// 外部位置的所有上级必须可信，不能追随符号链接或接受可被其他用户替换的目录。
fn trusted_parent(path: &Path, user: u32) -> io::Result<()> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(unsafe_path());
    }
    for ancestor in path.ancestors() {
        let m = ancestor.symlink_metadata()?;
        let sticky_root = m.uid() == 0 && m.mode() & 0o1000 != 0 && ancestor != path;
        if !m.is_dir()
            || (m.uid() != 0 && m.uid() != user)
            || (m.mode() & 0o022 != 0 && !sticky_root)
        {
            return Err(unsafe_path());
        }
    }
    Ok(())
}

fn check_private(dir: &Path, user: u32) -> io::Result<()> {
    let m = dir.symlink_metadata()?;
    if !m.is_dir() || m.uid() != user || m.mode() & 0o077 != 0 {
        return Err(unsafe_path());
    }
    Ok(())
}

fn make_private(dir: &Path, user: u32) -> io::Result<()> {
    if let Err(e) = DirBuilder::new().mode(0o700).create(dir) {
        if e.kind() != ErrorKind::AlreadyExists {
            return Err(e);
        }
    }
    check_private(dir, user)
}

fn name(scope: Scope) -> &'static str {
    match scope {
        Scope::Saved => "saved.vault",
        Scope::Host => "host.vault",
    }
}

fn namespace(root: &Path, user: u32) -> String {
    use peerdesk_net::identity::{fingerprint_of, to_hex};
    let profile = to_hex(&fingerprint_of(root.as_os_str().as_bytes()));
    format!(".peerdesk-{user}-{profile}")
}

pub(super) fn existing(
    root: &Path,
    scope: Scope,
) -> Result<Option<(PathBuf, Vec<u8>)>, VaultError> {
    let dir = root.join(PRIVATE);
    let path = dir.join(name(scope));
    if let Err(e) = dir.symlink_metadata() {
        return if e.kind() == ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(e.into())
        };
    }
    let user = profile_owner(root)?;
    check_private(&dir, user)?;
    let bytes = match private_file(&path, user) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if bytes.starts_with(LOCAL_MAGIC) {
        return Ok(Some((path, bytes)));
    }
    let raw = bytes
        .strip_prefix(REDIRECT.as_slice())
        .ok_or(VaultError::Corrupt)?;
    let parent = Path::new(OsStr::from_bytes(raw));
    trusted_parent(parent, user)?;
    let folder = parent.join(namespace(&root.canonicalize()?, user));
    check_private(&folder, user)?;
    let target = folder.join(name(scope));
    let bytes = private_file(&target, user)?;
    Ok(Some((target, bytes)))
}

pub(super) fn create(root: &Path, scope: Scope, bytes: &[u8]) -> Result<PathBuf, VaultError> {
    #[cfg(not(test))]
    let bases = [
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned)),
        Some(PathBuf::from("/etc/peerdesk")),
    ];
    // 测试绝不触碰实际安装目录或 /etc。集成测试在沙盒中显式创建候选目录。
    #[cfg(test)]
    let bases = [Some(root.join("install")), Some(root.join("etc/peerdesk"))];

    create_in(root, scope, bytes, bases.into_iter().flatten()).map_err(VaultError::from)
}

fn create_in(
    root: &Path,
    scope: Scope,
    bytes: &[u8],
    bases: impl Iterator<Item = PathBuf>,
) -> io::Result<PathBuf> {
    let user = profile_owner(root)?;
    let root = root.canonicalize()?;
    let dir = root.join(PRIVATE);
    make_private(&dir, user)?;
    let path = dir.join(name(scope));
    let leaf = namespace(&root, user);
    for base in bases {
        if base.ends_with("etc/peerdesk") && !base.exists() {
            if let Some(etc) = base.parent() {
                if trusted_parent(etc, user).is_ok() {
                    // 仅尝试以当前权限新建。不会修改既有 /etc 或应用目录权限。
                    let _ = DirBuilder::new().mode(0o755).create(&base);
                }
            }
        }
        let folder = base.join(&leaf);
        if trusted_parent(&base, user).is_err()
            || !base.metadata().is_ok_and(|m| m.mode() & 0o222 != 0)
            || make_private(&folder, user).is_err()
        {
            continue;
        }
        let target = folder.join(name(scope));
        // 实际写入才能发现只读挂载、ACL 或磁盘配额。首次发布绝不替换已有文件。
        if atomic_write(&target, bytes, false).is_err() {
            continue;
        }
        let mut locator = REDIRECT.to_vec();
        locator.extend_from_slice(base.as_os_str().as_bytes());
        if let Err(e) = atomic_write(&path, &locator, false) {
            let _ = fs::remove_file(target);
            return Err(e);
        }
        return Ok(target);
    }
    atomic_write(&path, bytes, false)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    fn sandbox(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pd-private-{label}-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        dir
    }

    #[test]
    fn first_writable_private_destination_wins_and_stays_selected() {
        for (label, install_mode, etc_mode, selected) in [
            ("installed", 0o755, 0o755, "install"),
            ("managed", 0o777, 0o755, "etc/peerdesk"),
            ("user", 0o777, 0o777, PRIVATE),
        ] {
            let root = sandbox(label);
            let install = root.join("install");
            let etc = root.join("etc/peerdesk");
            for (dir, mode) in [(&install, install_mode), (&etc, etc_mode)] {
                DirBuilder::new()
                    .mode(0o700)
                    .recursive(true)
                    .create(dir)
                    .unwrap();
                fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
            }
            let file = create(&root, Scope::Saved, b"PDV2test").unwrap();
            assert!(file.starts_with(root.join(selected)));
            assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
            assert_eq!(
                file.parent().unwrap().metadata().unwrap().mode() & 0o777,
                0o700
            );
            assert_eq!(install.metadata().unwrap().mode() & 0o777, install_mode);
            assert_eq!(etc.metadata().unwrap().mode() & 0o777, etc_mode);
            fs::set_permissions(&install, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(
                existing(&root, Scope::Saved).unwrap(),
                Some((file.clone(), b"PDV2test".to_vec()))
            );
            assert!(create(&root, Scope::Saved, b"PDV2another").is_err());
            assert_eq!(fs::read(&file).unwrap(), b"PDV2test");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn isolated_profiles_and_uids_cannot_share_an_installed_vault() {
        let root = sandbox("profiles");
        let other = sandbox("other");
        let user = uid().unwrap();
        assert_ne!(
            namespace(&root, user),
            namespace(&root, user.wrapping_add(1))
        );
        let one = create_in(&root, Scope::Saved, b"PDV2one", [root.clone()].into_iter()).unwrap();
        let two = create_in(&other, Scope::Saved, b"PDV2two", [root.clone()].into_iter()).unwrap();
        assert_ne!(one.parent(), two.parent());
        assert_eq!(
            existing(&root, Scope::Saved).unwrap(),
            Some((one, b"PDV2one".to_vec()))
        );
        assert_eq!(
            existing(&other, Scope::Saved).unwrap(),
            Some((two, b"PDV2two".to_vec()))
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(other).unwrap();
    }

    #[test]
    fn unwritable_and_symlink_destinations_are_skipped_without_chmod() {
        let root = sandbox("symlinks");
        let unrelated = sandbox("preserve");
        let install = root.join("install");
        symlink(&unrelated, &install).unwrap();
        let read_only = root.join("read-only");
        DirBuilder::new().mode(0o500).create(&read_only).unwrap();
        let bases = [install, read_only.clone()];
        let file = create_in(&root, Scope::Saved, b"PDV2local", bases.into_iter()).unwrap();
        assert_eq!(file, root.join(PRIVATE).join(name(Scope::Saved)));
        assert_eq!(fs::read_dir(&unrelated).unwrap().count(), 0);
        let target = unrelated.join("keep");
        fs::rename(&file, &target).unwrap();
        symlink(&target, &file).unwrap();
        assert!(existing(&root, Scope::Saved).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"PDV2local");
        assert_eq!(read_only.metadata().unwrap().mode() & 0o777, 0o500);
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(unrelated).unwrap();
    }
}
