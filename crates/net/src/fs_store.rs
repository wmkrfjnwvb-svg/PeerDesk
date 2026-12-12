//! 文件系统上的 [`Store`] 实现，以及发送前的目录扫描。
//!
//! 接收中的文件写在 `<名字>.part`，校验通过后改名为正式文件名。
//! 所有路径都限制在根目录之内，并且**不跟随符号链接**：接收目录之下的每一级路径（和 `.part`）
//! 每次访问前都用 `symlink_metadata` 查一遍，是符号链接就拒绝（根目录本身可以是链接，例如 macOS 的 `/tmp`）。
//! 剩下的竞争：检查和打开之间，别的进程仍有极短的时间窗口可以把某一级换成链接。标准库没有
//! `O_NOFOLLOW`/`openat`，要彻底堵上得用平台层的系统调用；对“用户自己的接收目录”这个威胁模型
//! （不是共享的、别人可写的目录），每次访问前检查已经挡住了现实中的情形（接收目录里事先放好的链接）。

use std::fmt;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use peerdesk_core::file::{
    check_path_safe, FileMeta, FileStat, Probe, RefuseReason, Store, MAX_FILES, MAX_PATH_LEN,
};
use peerdesk_core::Error;

/// 未完成文件的后缀。
pub const PARTIAL_SUFFIX: &str = ".part";

/// 以某个目录为根的存储。
#[derive(Debug, Clone)]
pub struct FsStore {
    root: PathBuf,
}

/// 磁盘满了时，存储错误原文的开头（放在最前面：中止传输时原因只送前 60 个字给对方）。
pub const DISK_FULL: &str = "磁盘空间不足";
/// 没有权限时，存储错误原文的开头。
pub const NO_PERMISSION: &str = "没有权限";

fn storage(what: &str, path: &Path, e: &std::io::Error) -> Error {
    let kind = e.kind();
    let tag = if kind == std::io::ErrorKind::StorageFull {
        format!("{DISK_FULL}：")
    } else if kind == std::io::ErrorKind::PermissionDenied {
        format!("{NO_PERMISSION}：")
    } else {
        String::new()
    };
    Error::Storage(format!("{tag}{what} {}：{e}", path.display()))
}

fn read_at(path: &Path, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
    let mut file = File::open(path).map_err(|e| storage("打开", path, &e))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| storage("定位", path, &e))?;
    let mut out = Vec::with_capacity(len);
    file.take(u64::try_from(len).unwrap_or(u64::MAX))
        .read_to_end(&mut out)
        .map_err(|e| storage("读取", path, &e))?;
    Ok(out)
}

fn io_reason(e: &std::io::Error) -> RefuseReason {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        RefuseReason::NoPermission
    } else {
        RefuseReason::Other
    }
}

fn mtime_of(meta: &Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t: SystemTime| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// 一个位置现在是什么（不跟随链接）。
enum Spot {
    Missing,
    File(FileStat),
    Dir,
    Symlink,
    Other,
    Unreadable(RefuseReason),
}

fn look(path: &Path) -> Spot {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Spot::Symlink,
        Ok(meta) if meta.is_file() => Spot::File(FileStat {
            size: meta.len(),
            mtime: mtime_of(&meta),
        }),
        Ok(meta) if meta.is_dir() => Spot::Dir,
        Ok(_) => Spot::Other,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Spot::Missing,
        Err(e) => Spot::Unreadable(io_reason(&e)),
    }
}

impl FsStore {
    /// 创建。
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn final_path(&self, rel: &str) -> Result<PathBuf, Error> {
        check_path_safe(rel)?;
        Ok(rel
            .split('/')
            .fold(self.root.clone(), |p, part| p.join(part)))
    }

    fn partial_path(&self, rel: &str) -> Result<PathBuf, Error> {
        let mut path = self.final_path(rel)?.into_os_string();
        path.push(PARTIAL_SUFFIX);
        Ok(PathBuf::from(path))
    }

    /// 根目录以下、目标所在的每一级目录：有符号链接或不是目录就返回原因。还不存在的部分没问题（稍后会创建）。
    fn blocked_parents(&self, rel: &str) -> Option<RefuseReason> {
        match fs::metadata(&self.root) {
            Ok(meta) if !meta.is_dir() => return Some(RefuseReason::InTheWay),
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Err(e) => return Some(io_reason(&e)),
        }
        let parts: Vec<&str> = rel.split('/').collect();
        let parents = parts.len().saturating_sub(1);
        let mut dir = self.root.clone();
        for part in parts.iter().take(parents) {
            dir.push(part);
            match look(&dir) {
                Spot::Missing => return None,
                Spot::Symlink => return Some(RefuseReason::Symlink),
                Spot::Dir => {}
                // 文件或别的东西挡了路
                Spot::File(_) | Spot::Other => return Some(RefuseReason::InTheWay),
                Spot::Unreadable(reason) => return Some(reason),
            }
        }
        None
    }

    /// 访问 `.part`（以及 `target` 为真时的正式文件）之前的检查：路径上不能有符号链接。
    fn guard(&self, rel: &str, target: bool) -> Result<(), Error> {
        let blocked =
            |reason: RefuseReason| Error::Storage(format!("{}（{rel}）", reason_text(reason)));
        if let Some(reason) = self.blocked_parents(rel) {
            return Err(blocked(reason));
        }
        let partial = self.partial_path(rel)?;
        if matches!(look(&partial), Spot::Symlink) {
            return Err(blocked(RefuseReason::Symlink));
        }
        if target && matches!(look(&self.final_path(rel)?), Spot::Symlink) {
            return Err(blocked(RefuseReason::Symlink));
        }
        Ok(())
    }
}

fn reason_text(reason: RefuseReason) -> &'static str {
    match reason {
        RefuseReason::BadName => "名字不能用",
        RefuseReason::InTheWay => "路径上有文件或文件夹挡着",
        RefuseReason::Symlink => "路径上有符号链接，不跟随",
        RefuseReason::NoPermission => "没有权限",
        RefuseReason::Other => "不能写",
    }
}

impl Store for FsStore {
    fn read(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        read_at(&self.final_path(path)?, offset, len)
    }

    fn probe(&mut self, path: &str) -> Result<Probe, Error> {
        let (target, partial) = (self.final_path(path)?, self.partial_path(path)?);
        if let Some(reason) = self.blocked_parents(path) {
            return Ok(Probe::Refuse(reason));
        }
        // `.part` 位置上有链接或别的东西：这个文件没法安全地写
        match look(&partial) {
            Spot::Symlink => return Ok(Probe::Refuse(RefuseReason::Symlink)),
            Spot::Dir | Spot::Other => return Ok(Probe::Refuse(RefuseReason::InTheWay)),
            Spot::Unreadable(reason) => return Ok(Probe::Refuse(reason)),
            Spot::Missing | Spot::File(_) => {}
        }
        Ok(match look(&target) {
            Spot::Missing => Probe::Free,
            Spot::File(stat) => Probe::Exists(stat),
            Spot::Symlink => Probe::Refuse(RefuseReason::Symlink),
            Spot::Dir | Spot::Other => Probe::Refuse(RefuseReason::InTheWay),
            Spot::Unreadable(reason) => Probe::Refuse(reason),
        })
    }

    fn partial_len(&mut self, path: &str) -> Result<u64, Error> {
        self.guard(path, false)?;
        let partial = self.partial_path(path)?;
        match fs::metadata(&partial) {
            Ok(meta) if meta.is_file() => Ok(meta.len()),
            Ok(_) => Err(Error::Storage(format!(
                "不是普通文件：{}",
                partial.display()
            ))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(storage("查看", &partial, &e)),
        }
    }

    fn read_partial(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        self.guard(path, false)?;
        read_at(&self.partial_path(path)?, offset, len)
    }

    fn write(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), Error> {
        self.guard(path, false)?;
        let partial = self.partial_path(path)?;
        let mut file = OpenOptions::new()
            .write(true)
            .open(&partial)
            .map_err(|e| storage("打开", &partial, &e))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| storage("定位", &partial, &e))?;
        file.write_all(data)
            .map_err(|e| storage("写入", &partial, &e))
    }

    fn truncate(&mut self, path: &str, len: u64) -> Result<(), Error> {
        self.guard(path, false)?;
        let partial = self.partial_path(path)?;
        if let Some(parent) = partial.parent() {
            fs::create_dir_all(parent).map_err(|e| storage("创建目录", parent, &e))?;
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&partial)
            .map_err(|e| storage("创建", &partial, &e))?;
        file.set_len(len).map_err(|e| storage("截断", &partial, &e))
    }

    fn discard_partial(&mut self, path: &str) -> Result<(), Error> {
        self.guard(path, false)?;
        let partial = self.partial_path(path)?;
        let started = std::time::Instant::now();
        let removed = fs::remove_file(&partial);
        // 删文件本身用了多久（Windows 上杀毒软件扫描刚写的文件时可能很慢），写进日志
        crate::note!(
            info,
            "文件传输取消：删除 {} 用了 {:?}",
            partial.display(),
            started.elapsed()
        );
        match removed {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(storage("删除", &partial, &e)),
        }
    }

    fn finish(&mut self, path: &str, mtime: u64, replace: bool) -> Result<(), Error> {
        self.guard(path, true)?;
        let (partial, target) = (self.partial_path(path)?, self.final_path(path)?);
        let file = OpenOptions::new()
            .write(true)
            .open(&partial)
            .map_err(|e| storage("打开", &partial, &e))?;
        file.sync_all().map_err(|e| storage("落盘", &partial, &e))?;
        // 修改时间设置失败不影响文件内容，忽略。
        let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime));
        drop(file);
        // 没得到覆盖许可时，目标位置必须是空的。检查和改名之间有一个极短的窗口，
        // 别的进程恰好在这时创建了同名文件会被覆盖；标准库没有“不覆盖的改名”，这里接受这个窗口。
        if !replace && fs::symlink_metadata(&target).is_ok() {
            return Err(Error::Storage(format!(
                "目标已经有文件，没有得到覆盖许可：{}",
                target.display()
            )));
        }
        fs::rename(&partial, &target).map_err(|e| storage("改名", &target, &e))
    }
}

/// 发送前挑出来没发的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// 相对路径（名字不是合法 UTF-8 的用替换字符显示）。
    pub path: String,
    /// 原因。
    pub reason: SkipReason,
}

/// 没发的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// 名字不是合法的 UTF-8（协议只传 UTF-8）。
    NotUtf8,
    /// 名字里有控制字符或反斜杠。
    BadChars,
    /// 路径超过 1024 字节。
    TooLong,
    /// 符号链接（不跟随，免得把目录之外的内容发出去）。
    Symlink,
    /// 不是普通文件（设备、管道……）。
    Special,
    /// 读不了。
    Unreadable(String),
}

impl SkipReason {
    /// 线上编号（`FileMsg::Skipped` 里用）。
    #[must_use]
    pub const fn code(&self) -> u8 {
        match self {
            SkipReason::NotUtf8 => 1,
            SkipReason::BadChars => 2,
            SkipReason::TooLong => 3,
            SkipReason::Symlink => 4,
            SkipReason::Special => 5,
            SkipReason::Unreadable(_) => 6,
        }
    }

    /// 从线上编号还原；不认识的和“读不了”一样处理（具体原因没有带过来）。
    #[must_use]
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => SkipReason::NotUtf8,
            2 => SkipReason::BadChars,
            3 => SkipReason::TooLong,
            4 => SkipReason::Symlink,
            5 => SkipReason::Special,
            _ => SkipReason::Unreadable("对方没有说明原因".into()),
        }
    }
}

impl Skipped {
    /// 给用户看的话：原因加办法。
    #[must_use]
    pub fn describe(&self) -> String {
        let p = &self.path;
        match &self.reason {
            SkipReason::NotUtf8 => {
                format!("文件名不是合法的 UTF-8，没法传：{p}。在这台电脑上改名后再传。")
            }
            SkipReason::BadChars => {
                format!("文件名里有换行、控制字符或反斜杠，没法传：{p}。改名后再传。")
            }
            SkipReason::TooLong => {
                format!("路径太长（超过 {MAX_PATH_LEN} 字节），没法传：{p}。缩短名字，或者把它移到更浅的文件夹。")
            }
            SkipReason::Symlink => {
                format!("是符号链接，不会跟随：{p}。要传的话，传它指向的真实文件。")
            }
            SkipReason::Special => {
                format!("不是普通文件（设备、管道等），没法传：{p}。")
            }
            SkipReason::Unreadable(why) => {
                format!("读不了：{p}（{why}）。检查文件权限后再传。")
            }
        }
    }
}

impl fmt::Display for Skipped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

/// 扫描结果：能发的文件，和被跳过的（带原因）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    /// 能发的文件。
    pub files: Vec<FileMeta>,
    /// 空文件夹（里面没有任何能发的东西），相对路径。文件传输只传文件，它们要另外建出来。
    pub empty_dirs: Vec<String>,
    /// 跳过的。
    pub skipped: Vec<Skipped>,
}

fn join(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |p, part| p.join(part))
}

fn skip(out: &mut Scan, path: String, reason: SkipReason) {
    out.skipped.push(Skipped { path, reason });
}

/// 记下一个空文件夹。路径不合格的跳过并说明；数量和文件一样有上限。
fn note_empty_dir(out: &mut Scan, rel: &str) -> Result<(), Error> {
    if rel.len() > MAX_PATH_LEN {
        skip(out, rel.to_owned(), SkipReason::TooLong);
    } else if check_path_safe(rel).is_err() {
        skip(out, rel.to_owned(), SkipReason::BadChars);
    } else if out.files.len().saturating_add(out.empty_dirs.len()) >= MAX_FILES {
        return Err(Error::TooManyItems {
            len: out
                .files
                .len()
                .saturating_add(out.empty_dirs.len())
                .saturating_add(1),
            max: MAX_FILES,
        });
    } else {
        out.empty_dirs.push(rel.to_owned());
    }
    Ok(())
}

fn scan_into(root: &Path, rel: &str, out: &mut Scan, top: bool) -> Result<(), Error> {
    let path = join(root, rel);
    // 不跟随符号链接：避免把根目录之外的内容发出去。
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        // 最外层的名字是调用方给的：不存在就是调用方的错；里面的东西读不了只跳过它
        Err(e) if top => return Err(storage("查看", &path, &e)),
        Err(e) => {
            skip(out, rel.to_owned(), SkipReason::Unreadable(e.to_string()));
            return Ok(());
        }
    };
    if meta.file_type().is_symlink() {
        skip(out, rel.to_owned(), SkipReason::Symlink);
    } else if meta.is_file() {
        if rel.len() > MAX_PATH_LEN {
            skip(out, rel.to_owned(), SkipReason::TooLong);
        } else if check_path_safe(rel).is_err() {
            skip(out, rel.to_owned(), SkipReason::BadChars);
        } else {
            if out.files.len() >= MAX_FILES {
                return Err(Error::TooManyItems {
                    len: out.files.len().saturating_add(1),
                    max: MAX_FILES,
                });
            }
            out.files.push(FileMeta {
                path: rel.to_owned(),
                size: meta.len(),
                mtime: mtime_of(&meta),
            });
        }
    } else if meta.is_dir() {
        let entries = match fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(e) if top => return Err(storage("列出", &path, &e)),
            Err(e) => {
                skip(out, rel.to_owned(), SkipReason::Unreadable(e.to_string()));
                return Ok(());
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => match entry.file_name().into_string() {
                    Ok(name) => names.push(name),
                    Err(raw) => {
                        let shown = format!("{rel}/{}", raw.to_string_lossy());
                        skip(out, shown, SkipReason::NotUtf8);
                    }
                },
                Err(e) => skip(out, rel.to_owned(), SkipReason::Unreadable(e.to_string())),
            }
        }
        names.sort();
        let before = (out.files.len(), out.empty_dirs.len());
        for name in names {
            scan_into(root, &format!("{rel}/{name}"), out, false)?;
        }
        // 里面什么都没发出来（真空，或只有被跳过的东西）：这个文件夹本身要在对面建出来
        if (out.files.len(), out.empty_dirs.len()) == before {
            note_empty_dir(out, rel)?;
        }
    } else {
        skip(out, rel.to_owned(), SkipReason::Special);
    }
    Ok(())
}

/// 列出 `root` 下名为 `name` 的文件，或名为 `name` 的目录里的所有文件（递归，按名字排序）。
/// 名字不是 UTF-8、不能发的、符号链接、读不了的，不会让整个扫描失败：记在 `skipped` 里，让界面告诉用户。
///
/// # Errors
/// `name` 本身写法不对（空、`..`、绝对路径），或者不存在，或者文件数超过上限。
pub fn scan_report(root: &Path, name: &str) -> Result<Scan, Error> {
    if name
        .split('/')
        .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(Error::UnsafePath(name.to_owned()));
    }
    let mut out = Scan::default();
    scan_into(root, name, &mut out, true)?;
    Ok(out)
}

/// 同 [`scan_report`]，但只返回能发的文件，跳过的不报告。给不需要提示用户的场合（测试、命令行已经打印过的）用；
/// 界面和网络层用 [`scan_report`]。
pub fn scan(root: &Path, name: &str) -> Result<Vec<FileMeta>, Error> {
    scan_report(root, name).map(|s| s.files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_reports_empty_dirs_once_at_the_innermost_level() {
        let root = temp_dir("emptydirs");
        fs::create_dir_all(root.join("p/full")).unwrap();
        fs::write(root.join("p/full/f.txt"), b"x").unwrap();
        fs::create_dir_all(root.join("p/e1")).unwrap();
        fs::create_dir_all(root.join("p/e2/e3")).unwrap();
        // 里面只有一个符号链接（被跳过）：文件夹本身还是要建出来
        fs::create_dir_all(root.join("p/linkonly")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/tmp", root.join("p/linkonly/l")).unwrap();
        let scan = scan_report(&root, "p").unwrap();
        assert_eq!(scan.files.len(), 1);
        let mut dirs = scan.empty_dirs.clone();
        dirs.sort();
        assert_eq!(dirs, ["p/e1", "p/e2/e3", "p/linkonly"]);
        // 选中的就是一个空文件夹
        let lone = scan_report(&root, "p/e1").unwrap();
        assert!(lone.files.is_empty());
        assert_eq!(lone.empty_dirs, ["p/e1"]);
        // 有文件的文件夹不算
        assert!(scan_report(&root, "p/full").unwrap().empty_dirs.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("peerdesk-fs-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn storage_errors_lead_with_the_kind() {
        use std::io::{Error as IoError, ErrorKind};
        let path = Path::new("/x/a.part");
        let full = storage("写入", path, &IoError::from(ErrorKind::StorageFull)).to_string();
        let denied = storage("打开", path, &IoError::from(ErrorKind::PermissionDenied)).to_string();
        let other = storage("读取", path, &IoError::other("坏了")).to_string();
        // 原因在最前面：只送前 60 个字给对方时也认得出来
        assert!(
            full.contains(&format!("{DISK_FULL}：写入 /x/a.part")),
            "{full}"
        );
        assert!(
            denied.contains(&format!("{NO_PERMISSION}：打开")),
            "{denied}"
        );
        assert!(
            !other.contains(DISK_FULL) && !other.contains(NO_PERMISSION),
            "{other}"
        );
    }

    #[test]
    fn partial_then_finish() {
        let root = temp_dir("store");
        let mut store = FsStore::new(&root);
        assert_eq!(store.partial_len("sub/a.bin").unwrap(), 0);
        store.truncate("sub/a.bin", 0).unwrap();
        store.write("sub/a.bin", 0, b"hello ").unwrap();
        store.write("sub/a.bin", 6, b"world").unwrap();
        assert_eq!(store.partial_len("sub/a.bin").unwrap(), 11);
        assert_eq!(store.read_partial("sub/a.bin", 6, 100).unwrap(), b"world");
        assert!(store.read_partial("sub/a.bin", 99, 5).unwrap().is_empty());
        store.truncate("sub/a.bin", 5).unwrap();
        assert_eq!(store.partial_len("sub/a.bin").unwrap(), 5);
        store.finish("sub/a.bin", 1_600_000_000, false).unwrap();
        assert_eq!(fs::read(root.join("sub/a.bin")).unwrap(), b"hello");
        assert!(!root.join("sub/a.bin.part").exists());
        let mtime = fs::metadata(root.join("sub/a.bin"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            mtime.duration_since(UNIX_EPOCH).unwrap().as_secs(),
            1_600_000_000
        );
        assert_eq!(store.read("sub/a.bin", 1, 3).unwrap(), b"ell");
        // 再传一次同名文件：覆盖
        store.truncate("sub/a.bin", 0).unwrap();
        store.write("sub/a.bin", 0, b"new").unwrap();
        store.finish("sub/a.bin", 0, true).unwrap();
        assert_eq!(fs::read(root.join("sub/a.bin")).unwrap(), b"new");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn errors_are_reported() {
        let root = temp_dir("errors");
        let mut store = FsStore::new(&root);
        assert!(matches!(
            store.read("missing", 0, 1),
            Err(Error::Storage(_))
        ));
        assert!(matches!(
            store.read_partial("missing", 0, 1),
            Err(Error::Storage(_))
        ));
        assert!(matches!(
            store.write("missing", 0, b"x"),
            Err(Error::Storage(_))
        ));
        assert!(matches!(
            store.finish("missing", 0, false),
            Err(Error::Storage(_))
        ));
        for bad in ["../escape", "/abs", "a\\b"] {
            assert!(matches!(store.read(bad, 0, 1), Err(Error::UnsafePath(_))));
            assert!(matches!(store.partial_len(bad), Err(Error::UnsafePath(_))));
            assert!(matches!(
                store.read_partial(bad, 0, 1),
                Err(Error::UnsafePath(_))
            ));
            assert!(matches!(
                store.write(bad, 0, b""),
                Err(Error::UnsafePath(_))
            ));
            assert!(matches!(store.truncate(bad, 0), Err(Error::UnsafePath(_))));
            assert!(matches!(
                store.finish(bad, 0, true),
                Err(Error::UnsafePath(_))
            ));
        }
        // .part 位置上是个目录
        fs::create_dir_all(root.join("d.part")).unwrap();
        assert!(matches!(store.partial_len("d"), Err(Error::Storage(_))));
        assert!(matches!(store.truncate("d", 0), Err(Error::Storage(_))));
        assert!(
            matches!(store.discard_partial("d"), Err(Error::Storage(why)) if why.contains("删除"))
        );
        assert!(root.join("d.part").is_dir());
        // 父目录位置上是个文件
        fs::write(root.join("file"), b"x").unwrap();
        assert!(matches!(
            store.truncate("file/child", 0),
            Err(Error::Storage(_))
        ));
        // 这里各系统的表现不同：Unix 报“不是目录”，Windows 报“找不到”。
        // 两种都可以接受，关键是不能把它当成一个有内容的未完成文件。
        assert!(!matches!(store.partial_len("file/child"), Ok(n) if n > 0));
        // 目标位置是个非空目录：改名失败
        fs::create_dir_all(root.join("taken/inner")).unwrap();
        store.truncate("taken", 0).unwrap();
        assert!(matches!(
            store.finish("taken", 0, true),
            Err(Error::Storage(_))
        ));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_lists_files_recursively_in_order() {
        let root = temp_dir("scan");
        fs::create_dir_all(root.join("proj/src")).unwrap();
        fs::write(root.join("proj/b.txt"), b"bb").unwrap();
        fs::write(root.join("proj/a.txt"), b"a").unwrap();
        fs::write(root.join("proj/src/main.rs"), b"fn main() {}").unwrap();
        fs::write(root.join("single.bin"), b"12345").unwrap();

        let files = scan(&root, "proj").unwrap();
        let listed: Vec<(&str, u64)> = files.iter().map(|f| (f.path.as_str(), f.size)).collect();
        assert_eq!(
            listed,
            vec![
                ("proj/a.txt", 1),
                ("proj/b.txt", 2),
                ("proj/src/main.rs", 12)
            ]
        );
        assert!(files.iter().all(|f| f.mtime > 1_600_000_000));
        assert_eq!(scan(&root, "single.bin").unwrap().len(), 1);
        assert!(matches!(scan(&root, "missing"), Err(Error::Storage(_))));
        assert!(matches!(scan(&root, "../x"), Err(Error::UnsafePath(_))));

        // 带冒号的名字在 Linux 和 macOS 上是合法的名字，照常列出（接收方的系统放不下时由接收方拒绝）。
        // （Windows 上建不出这样的文件，所以只在 Unix 上测。）
        #[cfg(unix)]
        {
            fs::write(root.join("proj/a:b.txt"), b"x").unwrap();
            // 名字里有换行：不能发，跳过并说明，其余照常
            fs::write(root.join("proj/bad\nname"), b"").unwrap();
            // 名字不是 UTF-8：跳过并说明，不让整个扫描失败。
            // 只有 Linux 的文件系统允许这样的名字；macOS（APFS）建文件时就报 EILSEQ（Illegal byte sequence），
            // 磁盘上根本不会有这样的文件，产品代码在 macOS 上永远看不到，所以只在 Linux 上测。
            #[cfg(target_os = "linux")]
            let raw = {
                use std::os::unix::ffi::OsStrExt;
                std::ffi::OsStr::from_bytes(b"bad\xffname")
            };
            #[cfg(target_os = "linux")]
            fs::write(root.join("proj").join(raw), b"").unwrap();
            // 能建出来的非 UTF-8 名字数（Linux 为 1，其他系统为 0）
            let non_utf8 = usize::from(cfg!(target_os = "linux"));
            // 符号链接不跟随，也要报告，不是悄悄丢掉
            std::os::unix::fs::symlink("/etc", root.join("proj/link")).unwrap();
            let scanned = scan_report(&root, "proj").unwrap();
            assert_eq!(scanned.files.len(), 4, "{:?}", scanned.files);
            assert!(scanned.files.iter().any(|f| f.path == "proj/a:b.txt"));
            let mut why: Vec<_> = scanned
                .skipped
                .iter()
                .map(|s| (s.path.clone(), s.reason.clone()))
                .collect();
            why.sort_by_key(|(p, _)| p.clone());
            assert_eq!(why.len(), 2 + non_utf8, "{why:?}");
            #[cfg(target_os = "linux")]
            assert!(why.iter().any(|(p, r)| p.starts_with("proj/bad")
                && p.contains('\u{fffd}')
                && *r == SkipReason::NotUtf8));
            assert!(why
                .iter()
                .any(|(p, r)| p == "proj/bad\nname" && *r == SkipReason::BadChars));
            assert!(why
                .iter()
                .any(|(p, r)| p == "proj/link" && *r == SkipReason::Symlink));
            for s in &scanned.skipped {
                // 每一条都有原因和办法
                assert!(s.describe().contains(&s.path), "{s}");
                assert!(!s.to_string().is_empty());
            }
            // scan 只返回能发的
            assert_eq!(scan(&root, "proj").unwrap().len(), 4);
            // 单个文件本身就不能发
            let single = scan_report(&root, "proj/link").unwrap();
            assert!(single.files.is_empty());
            assert_eq!(single.skipped[0].reason, SkipReason::Symlink);
            fs::remove_file(root.join("proj/link")).unwrap();
            fs::remove_file(root.join("proj/a:b.txt")).unwrap();
            fs::remove_file(root.join("proj/bad\nname")).unwrap();
            #[cfg(target_os = "linux")]
            fs::remove_file(root.join("proj").join(raw)).unwrap();
        }
        // 各种原因的说明
        for reason in [
            SkipReason::TooLong,
            SkipReason::Special,
            SkipReason::Unreadable("没有权限".into()),
        ] {
            let s = Skipped {
                path: "x/y".into(),
                reason,
            };
            assert!(s.describe().contains("x/y"));
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scan_refuses_too_many_files() {
        let root = temp_dir("many");
        fs::create_dir_all(root.join("d")).unwrap();
        for i in 0..=MAX_FILES {
            fs::write(root.join(format!("d/{i:05}")), b"").unwrap();
        }
        assert!(matches!(scan(&root, "d"), Err(Error::TooManyItems { .. })));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn probe_tells_free_exists_and_blocked_apart() {
        let root = temp_dir("probe");
        let mut store = FsStore::new(&root);
        assert_eq!(store.probe("new.txt").unwrap(), Probe::Free);
        assert_eq!(
            store.probe("d/e/new.txt").unwrap(),
            Probe::Free,
            "目录还不存在也算空着"
        );
        fs::write(root.join("a.txt"), b"abc").unwrap();
        let Probe::Exists(stat) = store.probe("a.txt").unwrap() else {
            panic!("应当已存在");
        };
        assert_eq!(stat.size, 3);
        assert!(stat.mtime > 1_600_000_000);
        // 目标位置是文件夹、父级是文件：挡路
        fs::create_dir_all(root.join("dir")).unwrap();
        assert_eq!(
            store.probe("dir").unwrap(),
            Probe::Refuse(RefuseReason::InTheWay)
        );
        assert_eq!(
            store.probe("a.txt/child").unwrap(),
            Probe::Refuse(RefuseReason::InTheWay)
        );
        // .part 位置上是文件夹
        fs::create_dir_all(root.join("x.part")).unwrap();
        assert_eq!(
            store.probe("x").unwrap(),
            Probe::Refuse(RefuseReason::InTheWay)
        );
        // 根目录不是目录
        let mut bad_root = FsStore::new(root.join("a.txt"));
        assert_eq!(
            bad_root.probe("z").unwrap(),
            Probe::Refuse(RefuseReason::InTheWay)
        );
        // 根目录还不存在：空着
        let mut missing = FsStore::new(root.join("not-yet"));
        assert_eq!(missing.probe("z").unwrap(), Probe::Free);
        for bad in ["../x", "/x"] {
            assert!(matches!(store.probe(bad), Err(Error::UnsafePath(_))));
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn finish_never_overwrites_without_permission() {
        let root = temp_dir("noclobber");
        let mut store = FsStore::new(&root);
        fs::write(root.join("a.txt"), b"old").unwrap();
        store.truncate("a.txt", 0).unwrap();
        store.write("a.txt", 0, b"new").unwrap();
        assert!(matches!(
            store.finish("a.txt", 0, false),
            Err(Error::Storage(_))
        ));
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"old");
        assert!(root.join("a.txt.part").exists(), "不覆盖时 .part 还在");
        store.finish("a.txt", 0, true).unwrap();
        assert_eq!(fs::read(root.join("a.txt")).unwrap(), b"new");
        // 取消：删掉 .part，没有也不报错
        store.truncate("b.txt", 0).unwrap();
        store.discard_partial("b.txt").unwrap();
        assert!(!root.join("b.txt.part").exists());
        store.discard_partial("b.txt").unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_under_the_root_are_never_followed() {
        use std::os::unix::fs::symlink;
        let base = temp_dir("symlink");
        let (root, outside) = (base.join("root"), base.join("outside"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"keep").unwrap();
        let mut store = FsStore::new(&root);

        // 目录是指向根目录之外的链接
        symlink(&outside, root.join("link")).unwrap();
        assert_eq!(
            store.probe("link/new.txt").unwrap(),
            Probe::Refuse(RefuseReason::Symlink)
        );
        assert_eq!(
            store.probe("link/secret.txt").unwrap(),
            Probe::Refuse(RefuseReason::Symlink)
        );
        for result in [
            store.truncate("link/new.txt", 0),
            store.write("link/new.txt", 0, b"x"),
            store.finish("link/new.txt", 0, true),
            store.discard_partial("link/secret.txt"),
        ] {
            assert!(matches!(result, Err(Error::Storage(_))), "{result:?}");
        }
        assert!(store.partial_len("link/new.txt").is_err());
        assert!(store.read_partial("link/new.txt", 0, 1).is_err());
        // 更深一级
        fs::create_dir_all(root.join("ok")).unwrap();
        symlink(&outside, root.join("ok/deeper")).unwrap();
        assert_eq!(
            store.probe("ok/deeper/f").unwrap(),
            Probe::Refuse(RefuseReason::Symlink)
        );
        // 目标本身是指向外面文件的链接
        symlink(outside.join("secret.txt"), root.join("t.txt")).unwrap();
        assert_eq!(
            store.probe("t.txt").unwrap(),
            Probe::Refuse(RefuseReason::Symlink)
        );
        // 即使允许覆盖，提交也不能替换链接；临时内容保留供重试。
        store.truncate("t.txt", 0).unwrap();
        store.write("t.txt", 0, b"retry").unwrap();
        assert!(matches!(
            store.finish("t.txt", 0, true),
            Err(Error::Storage(_))
        ));
        assert!(root.join("t.txt").is_symlink());
        assert_eq!(store.read_partial("t.txt", 0, 5).unwrap(), b"retry");
        // 事先放好的 .part 链接
        symlink(outside.join("secret.txt"), root.join("p.txt.part")).unwrap();
        assert_eq!(
            store.probe("p.txt").unwrap(),
            Probe::Refuse(RefuseReason::Symlink)
        );
        assert!(store.write("p.txt", 0, b"overwritten").is_err());
        assert!(store.truncate("p.txt", 0).is_err());
        assert!(store.finish("p.txt", 0, true).is_err());
        assert_eq!(fs::read(outside.join("secret.txt")).unwrap(), b"keep");
        assert!(!outside.join("new.txt").exists());
        assert!(!outside.join("new.txt.part").exists());

        // 根目录本身是链接（例如 macOS 的 /tmp）：可以用
        let via = base.join("via");
        symlink(&root, &via).unwrap();
        let mut through = FsStore::new(&via);
        assert_eq!(through.probe("fresh.txt").unwrap(), Probe::Free);
        through.truncate("sub/fresh.txt", 0).unwrap();
        through.write("sub/fresh.txt", 0, b"ok").unwrap();
        through.finish("sub/fresh.txt", 0, false).unwrap();
        assert_eq!(fs::read(root.join("sub/fresh.txt")).unwrap(), b"ok");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn skipped_reasons_preserve_codes_but_not_local_io_details() {
        for (code, reason) in [
            (1, SkipReason::NotUtf8),
            (2, SkipReason::BadChars),
            (3, SkipReason::TooLong),
            (4, SkipReason::Symlink),
            (5, SkipReason::Special),
        ] {
            assert_eq!(reason.code(), code);
            assert_eq!(SkipReason::from_code(code), reason);
        }
        let local = SkipReason::Unreadable("本地私有路径".into());
        assert_eq!(local.code(), 6);
        for code in [0, local.code(), u8::MAX] {
            assert_eq!(
                SkipReason::from_code(code),
                SkipReason::Unreadable("对方没有说明原因".into())
            );
        }
        assert_eq!(reason_text(RefuseReason::BadName), "名字不能用");
        let denied = io_reason(&std::io::ErrorKind::PermissionDenied.into());
        assert_eq!(denied, RefuseReason::NoPermission);
        assert_eq!(reason_text(denied), NO_PERMISSION);
        assert_eq!(
            reason_text(io_reason(&std::io::Error::other("磁盘故障"))),
            "不能写"
        );
    }

    #[test]
    fn mixed_manifest_counts_empty_dirs_and_preserves_the_last_good_entry() {
        let mut out = Scan {
            files: vec![FileMeta {
                path: "f".into(),
                size: 1,
                mtime: 0,
            }],
            empty_dirs: (0..MAX_FILES - 2).map(|i| format!("d/{i}")).collect(),
            ..Scan::default()
        };
        note_empty_dir(&mut out, "last").unwrap();
        assert!(matches!(note_empty_dir(&mut out, "extra"),
            Err(Error::TooManyItems { len, max }) if len == MAX_FILES + 1 && max == MAX_FILES));
        assert_eq!(out.empty_dirs.len(), MAX_FILES - 1);
        assert_eq!(out.empty_dirs.last().map(String::as_str), Some("last"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scan_records_invalid_entries_without_losing_their_siblings() {
        use std::os::unix::net::UnixDatagram;
        let root = temp_dir("scanbad");
        let dir = root.join("d");
        fs::create_dir_all(dir.join("bad\u{7}")).unwrap();
        fs::write(dir.join("ok"), b"ok").unwrap();
        let socket = UnixDatagram::bind(dir.join("sock")).unwrap();
        let mut store = FsStore::new(&root);
        assert_eq!(
            store.probe("d/sock").unwrap(),
            Probe::Refuse(RefuseReason::InTheWay)
        );
        let deep = "a".repeat(200);
        let parent = format!("d/{}", vec![deep; 5].join("/"));
        let long_dir = format!("{parent}/{}", "夹".repeat(10));
        let long_file = format!("{parent}/{}", "文".repeat(10));
        fs::create_dir_all(root.join(&long_dir)).unwrap();
        fs::write(root.join(&long_file), b"x").unwrap();
        let mut scan = scan_report(&root, "d").unwrap();
        assert_eq!(scan.files.len(), 1);
        assert_eq!(scan.files.first().unwrap().path, "d/ok");
        for (path, reason) in [
            (long_dir, SkipReason::TooLong),
            (long_file, SkipReason::TooLong),
            ("d/bad\u{7}".into(), SkipReason::BadChars),
            ("d/sock".into(), SkipReason::Special),
        ] {
            assert!(scan.skipped.contains(&Skipped { path, reason }));
        }
        // 列出后、读取前文件消失：只跳过该项，顶层显式选择同一路径则应报错。
        scan_into(&root, "d/gone", &mut scan, false).unwrap();
        assert!(
            matches!(scan.skipped.last(), Some(Skipped { path, reason: SkipReason::Unreadable(why) })
            if path == "d/gone" && !why.is_empty())
        );
        assert!(matches!(
            scan_report(&root, "d/gone"),
            Err(Error::Storage(_))
        ));
        drop(socket);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unreadable_metadata_is_not_a_free_slot_or_zero_length_resume() {
        let root = temp_dir("namelimit");
        let long = "x".repeat(256);
        let mut store = FsStore::new(&root);
        let refused = Probe::Refuse(RefuseReason::Other);
        assert_eq!(store.probe(&format!("{long}/file")).unwrap(), refused);
        let mut bad_root = FsStore::new(root.join(&long));
        assert_eq!(bad_root.probe("file").unwrap(), refused);
        // 正式名恰好放得下，但加上 .part 后单段超过文件系统限制。
        let name = "a".repeat(255);
        fs::write(root.join(&name), b"keep").unwrap();
        assert_eq!(store.probe(&name).unwrap(), refused);
        assert!(
            matches!(store.partial_len(&name), Err(Error::Storage(why)) if why.contains("查看"))
        );
        assert_eq!(fs::read(root.join(name)).unwrap(), b"keep");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_child_is_skipped_but_unreadable_root_fails() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("denied");
        let locked = root.join("d/locked");
        fs::create_dir_all(&locked).unwrap();
        fs::write(root.join("d/keep"), b"ok").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let top = scan_report(&root, "d/locked");
        let nested = scan_report(&root, "d");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(root).unwrap();
        // 特权账号仍能列目录，只有系统确实拒绝时才有拒绝原因。
        if let Err(err) = top {
            assert!(matches!(err, Error::Storage(why) if why.starts_with(NO_PERMISSION)));
            let report = nested.unwrap();
            assert_eq!(report.files.first().unwrap().path, "d/keep");
            assert!(
                matches!(report.skipped.as_slice(), [Skipped { path, reason: SkipReason::Unreadable(_) }]
                if path == "d/locked")
            );
        }
    }
}
