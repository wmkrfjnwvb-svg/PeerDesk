//! Finder 查询 URL 时只能拿到一次性随机标记。仅当该标记真的在用户目录中落地，
//! 才允许当前会话的提供器取数。这里不依赖 AppKit，便于在隔离目录回放。
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(super) struct Marker {
    pub home: PathBuf,
    pub source: PathBuf,
    body: String,
}

fn nonce() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| io::Error::other("无法生成粘贴凭据"))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

impl Marker {
    pub fn create(home: &Path, temp: &Path) -> io::Result<Self> {
        let home = home.canonicalize()?;
        if home.parent().is_none() || !home.is_dir() {
            return Err(io::Error::other("没有可用的用户文件夹"));
        }
        let source = temp.join(format!("PeerDesk-{}.txt", nonce()?));
        let body = format!("PeerDesk 文件粘贴中。请保持连接。若此文件未自动消失，请用文件管理传输。\nPeerDesk file paste in progress. If this file remains, use File Manager.\n{}\n",nonce()?);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&source)?;
        let marker = Self { home, source, body };
        file.write_all(marker.body.as_bytes())?;
        Ok(marker)
    }

    // 文件名只用于过滤事件。还要校验目录、文件类型、内容及副本身份，避免跟随链接或误删同名文件。
    fn verify(&self, path: &Path) -> Option<(u64, u64)> {
        if path.file_name() != self.source.file_name() || path == self.source {
            return None;
        }
        let dir = path.parent()?;
        let relative = dir.strip_prefix(&self.home).ok()?;
        if relative
            .iter()
            .any(|p| p.as_encoded_bytes().starts_with(b"."))
            || relative.starts_with("Library")
            || dir.canonicalize().ok()? != dir
        {
            return None;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.nlink() != 1 || meta.len() != self.body.len() as u64 {
            return None;
        }
        let mut read = vec![0; self.body.len()];
        file.read_exact(&mut read).ok()?;
        (read == self.body.as_bytes()).then_some((meta.dev(), meta.ino()))
    }

    pub fn paste(
        &self,
        path: &Path,
        current: impl Fn() -> bool,
        fetch: impl FnOnce() -> Result<Vec<PathBuf>, String>,
    ) -> io::Result<bool> {
        let Some(identity) = self.verify(path) else {
            return Ok(false);
        };
        let Some(dir) = path.parent() else {
            return Ok(false);
        };
        let ready = || current() && self.verify(path) == Some(identity);
        if !ready() {
            return Ok(false);
        }
        let sources = fetch().map_err(|_| io::Error::other("远端文件未到达"))?;
        if sources.is_empty() || !ready() {
            return Ok(false);
        }
        let scratch = dir.join(format!(".PeerDesk-{}", nonce()?));
        fs::DirBuilder::new().mode(0o700).create(&scratch)?;
        let result = (|| {
            for source in sources {
                if !ready() {
                    return Ok(false);
                }
                let staged = scratch.join("item");
                copy_tree(&source, &staged)?;
                if !ready() {
                    return Ok(false);
                }
                install(&staged, dir, &source)?;
            }
            if self.verify(path) == Some(identity) {
                fs::remove_file(path)?;
            }
            Ok(true)
        })();
        // 只清理本次创建的私有临时目录，绝不清理目标文件夹。
        let _ = fs::remove_dir_all(scratch);
        result
    }
}

impl Drop for Marker {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.source);
    }
}

fn copy_tree(source: &Path, dest: &Path) -> io::Result<()> {
    let mut pending = vec![(source.to_owned(), dest.to_owned())];
    while let Some((src, to)) = pending.pop() {
        let ty = src.symlink_metadata()?.file_type();
        if ty.is_dir() {
            fs::create_dir(&to)?;
            for entry in fs::read_dir(src)? {
                let item = entry?;
                pending.push((item.path(), to.join(item.file_name())));
            }
        } else if ty.is_file() {
            let mut input = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(src)?;
            let mut output = File::options()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(to)?;
            io::copy(&mut input, &mut output)?;
        } else {
            return Err(io::Error::other("粘贴只接受普通文件和目录"));
        }
    }
    Ok(())
}

fn install(staged: &Path, dir: &Path, source: &Path) -> io::Result<()> {
    let name = source
        .file_name()
        .ok_or_else(|| io::Error::other("文件名无效"))?;
    for count in 0..1000 {
        let mut dest = dir.join(name);
        if count != 0 {
            let mut next = source.file_stem().unwrap_or(name).to_owned();
            next.push(format!(" ({count})"));
            if let Some(ext) = source.extension() {
                next.push(".");
                next.push(ext);
            }
            dest = dir.join(next);
        }
        match exclusive(staged, &dest) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            result => return result,
        }
    }
    Err(io::Error::other("重名文件过多"))
}

#[allow(unsafe_code)]
fn exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: 两个以 NUL 结尾的路径在同步调用结束前有效。内核原子地拒绝覆盖已有目标。
    #[cfg(target_os = "macos")]
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::os::unix::fs::symlink;
    #[test]
    fn failed_or_revoked_paste_never_publishes_a_partial_file_or_consumes_the_marker(
    ) -> io::Result<()> {
        let root = std::env::temp_dir().canonicalize()?.join(nonce()?);
        let desktop = root.join("home/Desktop");
        fs::create_dir_all(&desktop)?;
        let source = root.join("design.txt");
        fs::write(&source, b"document")?;
        assert!(Marker::create(&source, &root).is_err());
        let marker = Marker::create(&root.join("home"), &root)?;
        let dest = desktop.join(marker.source.file_name().unwrap());
        fs::copy(&marker.source, &dest)?;
        assert!(marker
            .paste(&dest, || true, || Err("offline".into()))
            .is_err());
        assert!(!marker.paste(&dest, || true, || Ok(vec![]))?);
        for stop_after in [2, 3] {
            let passed = Cell::new(0);
            let permitted = || {
                passed.set(passed.get() + 1);
                passed.get() <= stop_after
            };
            assert!(!marker.paste(&dest, permitted, || Ok(vec![source.clone()]))?);
            assert_eq!(fs::read_dir(&desktop)?.count(), 1);
            assert!(marker.verify(&dest).is_some());
        }
        let linked = root.join("alias");
        symlink(&source, &linked)?;
        assert!(marker.paste(&dest, || true, || Ok(vec![linked])).is_err());
        assert_eq!(fs::read_dir(&desktop)?.count(), 1);
        assert!(marker.paste(&dest, || true, || Ok(vec![source]))?);
        assert!(!dest.exists());
        assert_eq!(fs::read(desktop.join("design.txt"))?, b"document");
        drop(marker);
        fs::remove_dir_all(root)
    }

    #[test]
    fn finder_preview_then_paste_repeat_and_revoke() -> io::Result<()> {
        let root = std::env::temp_dir().canonicalize()?.join(nonce()?);
        fs::create_dir(&root)?;
        let home = root.join("home");
        let target = home.join("Desktop");
        fs::create_dir_all(&target)?;
        let marker = Marker::create(&home, &root)?;
        let file = root.join("a.txt");
        let folder = root.join("folder");
        fs::create_dir_all(folder.join("empty"))?;
        fs::write(&file, b"new")?;
        let dest = target.join(marker.source.file_name().unwrap());
        let reads = Cell::new(0);
        let fetch = || {
            reads.set(reads.get() + 1);
            Ok(vec![file.clone(), folder.clone()])
        };
        assert!(!marker.paste(&marker.source, || true, fetch)?);
        fs::write(&dest, "unrelated")?;
        assert!(!marker.paste(&dest, || true, fetch)?);
        fs::remove_file(&dest)?;
        symlink(&marker.source, &dest)?;
        assert!(!marker.paste(&dest, || true, fetch)?);
        fs::remove_file(&dest)?;
        for dir in [
            root.join("Other"),
            home.join(".Trash"),
            home.join("Library"),
        ] {
            fs::create_dir(&dir)?;
            let p = dir.join(dest.file_name().unwrap());
            fs::copy(&marker.source, &p)?;
            assert!(!marker.paste(&p, || true, fetch)?);
        }
        fs::copy(&marker.source, &dest)?;
        assert!(!marker.paste(&dest, || false, fetch)?);
        assert_eq!(reads.get(), 0);
        fs::write(target.join("a.txt"), b"old")?;
        assert!(marker.paste(&dest, || true, fetch)?);
        assert_eq!(reads.get(), 1);
        assert!(!dest.exists());
        assert!(!marker.paste(&dest, || true, fetch)?);
        assert_eq!(fs::read(target.join("a.txt"))?, b"old");
        assert_eq!(fs::read(target.join("a (1).txt"))?, b"new");
        assert!(target.join("folder/empty").is_dir());
        fs::copy(&marker.source, &dest)?;
        assert!(!marker.paste(
            &dest,
            || true,
            || {
                fs::write(&dest, "replaced").unwrap();
                fetch()
            }
        )?);
        assert_eq!(fs::read(dest)?, b"replaced");
        assert!(!target.join("a (2).txt").exists());
        drop(marker);
        fs::remove_dir_all(root)
    }
}
