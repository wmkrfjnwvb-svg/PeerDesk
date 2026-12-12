//! Linux 上逐层持有目录句柄。匿名文件写完后只做一次不覆盖的硬链接，任何失败都由关闭句柄清理。
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;

use rustix::fs::{linkat, open, openat, AtFlags, Mode, OFlags, CWD};

fn parent(path: &str) -> io::Result<(OwnedFd, &str)> {
    // 输入经过上层绝对路径校验，仍然不允许上跳。
    let (dirs, leaf) = path.rsplit_once('/').ok_or(io::ErrorKind::InvalidInput)?;
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut dir = open("/", flags, Mode::empty())?;
    for name in dirs.split('/').filter(|s| !s.is_empty()) {
        if name == ".." {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        dir = openat(&dir, name, flags, Mode::empty())?;
    }
    Ok((dir, leaf))
}

fn descriptor(fd: &impl AsRawFd) -> String {
    format!("/proc/self/fd/{}", fd.as_raw_fd())
}

pub(super) fn read(path: &str, limit: u32) -> io::Result<Vec<u8>> {
    let (dir, leaf) = parent(path)?;
    let handle = File::from(openat(
        &dir,
        leaf,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let meta = handle.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > u64::from(limit) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // O_PATH 先检查类型，再从固定句柄打开，不因路径被替换而读到设备或管道。
    let mut bytes = Vec::new();
    File::open(descriptor(&handle))?
        .take(u64::from(limit) + 1)
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).ok() != Some(meta.len()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

pub(super) fn publish(path: &str, bytes: &[u8]) -> io::Result<()> {
    let (dir, leaf) = parent(path)?;
    let mut file = File::from(openat(
        &dir,
        ".",
        OFlags::TMPFILE | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    file.write_all(bytes)?;
    file.sync_all()?;
    linkat(CWD, descriptor(&file), &dir, leaf, AtFlags::SYMLINK_FOLLOW)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn single_file_never_follows_links_or_replaces_a_file() {
        let root = std::env::current_dir()
            .unwrap()
            .canonicalize()
            .unwrap()
            .join(format!(".single-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = |name: &str| root.join(name).to_str().unwrap().to_owned();
        let source = path("source");
        fs::write(&source, b"abcd").unwrap();
        assert_eq!(read(&source, 4).unwrap(), b"abcd");
        assert!(read(&source, 3).is_err());
        assert!(read(root.to_str().unwrap(), 4).is_err());
        symlink(&source, path("sym")).unwrap();
        symlink(&root, path("parent")).unwrap();
        fs::hard_link(&source, path("hard")).unwrap();
        for name in ["sym", "parent/source", "hard"] {
            assert!(read(&path(name), 8).is_err());
            assert!(publish(&path(name), b"bad").is_err());
        }
        assert!(publish(&path("parent/leaf"), b"bad").is_err());
        assert!(publish(&source, b"bad").is_err());
        assert_eq!(fs::read(source).unwrap(), b"abcd");
        let target = path("target");
        let a = std::thread::scope(|s| {
            let other = s.spawn(|| publish(&target, b"two"));
            let first = publish(&target, b"one");
            let second = other.join().unwrap();
            assert_ne!(first.is_ok(), second.is_ok(), "{first:?}, {second:?}");
            first.is_ok()
        });
        assert_eq!(fs::read(&target).unwrap(), if a { b"one" } else { b"two" });
        assert_eq!(
            fs::metadata(target).unwrap().permissions().mode() & 0o177,
            0
        );
        assert_eq!(fs::read_dir(&root).unwrap().count(), 5);
        fs::remove_dir_all(root).unwrap();
    }
}
