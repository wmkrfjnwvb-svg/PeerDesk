//! 服务器上存会话日志：`logs/<YYYY-MM-DD>/<设备>-<会话编号>.<扩展名>`，并按天数和总大小清理最旧的。
//!
//! 文件名里只有设备指纹前缀和客户端给的编号（编号在 [`peerdesk_core::sessionlog`] 里检查过只含安全字符），
//! 不会逃出日志目录。清理规则：先删超过 [`MAX_AGE_DAYS`] 天的整天目录，再按从旧到新删文件直到合计不超过 [`MAX_BYTES`]。

use std::io;
use std::path::{Path, PathBuf};

use peerdesk_core::sessionlog::{PartKind, Upload};

/// 日志目录合计最多保留这么多字节：2 GB。
pub const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// 最多保留多少天。
pub const MAX_AGE_DAYS: u64 = 30;

/// 清理的上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// 合计最多多少字节。
    pub max_bytes: u64,
    /// 最多保留多少天。
    pub max_age_days: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_BYTES,
            max_age_days: MAX_AGE_DAYS,
        }
    }
}

/// 存下来的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// 存进去的文件。
    pub files: Vec<PathBuf>,
    /// 合计字节数。
    pub bytes: u64,
    /// 存下的编号：`<日期>/<设备>-<会话编号>`，回给客户端，两边日志里对得上。
    pub id: String,
}

/// 清理的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Pruned {
    /// 删掉的文件数。
    pub files: usize,
    /// 删掉的字节数。
    pub bytes: u64,
}

/// Unix 秒 → `YYYY-MM-DD`（UTC）。
#[must_use]
pub fn date_name(unix_secs: u64) -> String {
    let (y, m, d) = crate::logfile::civil_from_days(unix_secs / 86_400);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `YYYY-MM-DD` → 1970-01-01 起的天数；格式不对（不是我们建的目录）返回 `None`。
#[must_use]
pub fn days_of(name: &str) -> Option<u64> {
    let mut parts = name.split('-');
    let y: u64 = parts.next()?.parse().ok()?;
    let m: u64 = parts.next()?.parse().ok()?;
    let d: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some()
        || name.len() != 10
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
    {
        return None;
    }
    // Howard Hinnant 的 days_from_civil
    let y = if m <= 2 { y.checked_sub(1)? } else { y };
    let era = y / 400;
    let yoe = y % 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe).checked_sub(719_468)
}

/// 日志目录里现有文件的合计字节数。
#[must_use]
pub fn total_bytes(root: &Path) -> u64 {
    list(root).iter().map(|f| f.size).sum()
}

struct Entry {
    path: PathBuf,
    day: String,
    size: u64,
    modified: std::time::SystemTime,
}

/// 列出所有日志文件（只看两层：日期目录里的文件）。
fn list(root: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(days) = std::fs::read_dir(root) else {
        return out;
    };
    for day in days.flatten() {
        let day_name = day.file_name().to_string_lossy().into_owned();
        let Ok(files) = std::fs::read_dir(day.path()) else {
            continue;
        };
        for (file, meta) in files
            .flatten()
            .filter_map(|f| f.metadata().ok().map(|m| (f, m)))
        {
            if meta.is_file() {
                out.push(Entry {
                    path: file.path(),
                    day: day_name.clone(),
                    size: meta.len(),
                    modified: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
                });
            }
        }
    }
    out
}

/// 存一次上传。`device` 是设备指纹的十六进制前缀（调用方保证只含十六进制字符）。
///
/// # Errors
/// 建目录或写文件失败。
pub fn store(root: &Path, device: &str, upload: &Upload, now_secs: u64) -> io::Result<Stored> {
    let day = date_name(now_secs);
    let dir = root.join(&day);
    std::fs::create_dir_all(&dir)?;
    let stem = format!("{device}-{}", upload.id);
    let mut files = Vec::new();
    let mut bytes = 0u64;
    let (mut logs, mut records) = (0usize, 0usize);
    for part in &upload.parts {
        let seen = match part.kind {
            PartKind::Log => &mut logs,
            PartKind::Record => &mut records,
        };
        *seen += 1;
        // 第一份不加序号，同种类的后续几份是 -2、-3……
        let name = if *seen == 1 {
            format!("{stem}.{}", part.kind.extension())
        } else {
            format!("{stem}-{seen}.{}", part.kind.extension())
        };
        let path = dir.join(name);
        std::fs::write(&path, &part.data)?;
        bytes += u64::try_from(part.data.len()).unwrap_or(u64::MAX);
        files.push(path);
    }
    Ok(Stored {
        files,
        bytes,
        id: format!("{day}/{stem}"),
    })
}

/// 清理：删超期的，再删最旧的直到不超过大小上限；删空的日期目录也删掉。
#[must_use]
pub fn prune(root: &Path, now_secs: u64, limits: Limits) -> Pruned {
    let today = now_secs / 86_400;
    let mut entries = list(root);
    let mut done = Pruned::default();
    let remove = |e: &Entry, done: &mut Pruned| {
        let removed = std::fs::remove_file(&e.path).is_ok();
        done.files += usize::from(removed);
        done.bytes += if removed { e.size } else { 0 };
        removed
    };
    // 超期：按日期目录名判断（名字不是日期的不动）
    entries.retain(|e| {
        let expired =
            days_of(&e.day).is_some_and(|d| today.saturating_sub(d) > limits.max_age_days);
        !(expired && remove(e, &mut done))
    });
    // 超大小：从旧到新
    entries.sort_by(|a, b| (&a.day, a.modified).cmp(&(&b.day, b.modified)));
    let mut total: u64 = entries.iter().map(|e| e.size).sum();
    for e in &entries {
        if total <= limits.max_bytes {
            break;
        }
        if remove(e, &mut done) {
            total = total.saturating_sub(e.size);
        }
    }
    // 空的日期目录（remove_dir 只删空目录）
    if let Ok(days) = std::fs::read_dir(root) {
        for day in days.flatten() {
            let _ = std::fs::remove_dir(day.path());
        }
    }
    done
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use peerdesk_core::sessionlog::{Part, Role};

    fn temp(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-logstore-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn upload(id: &str, sizes: &[(PartKind, usize)]) -> Upload {
        Upload {
            id: id.into(),
            role: Role::Host,
            parts: sizes
                .iter()
                .map(|(kind, n)| Part {
                    kind: *kind,
                    data: vec![7; *n],
                })
                .collect(),
        }
    }

    // 2026-12-07 00:00:00 UTC
    const DAY0: u64 = 1_796_601_600;

    #[test]
    fn dates_roundtrip() {
        assert_eq!(date_name(DAY0), "2026-12-07");
        assert_eq!(date_name(0), "1970-01-01");
        assert_eq!(days_of("2026-12-07"), Some(DAY0 / 86_400));
        assert_eq!(days_of("1970-01-01"), Some(0));
        assert_eq!(days_of("2026-02-28"), Some(DAY0 / 86_400 - 282));
        for bad in [
            "",
            "2026-13-01",
            "2026-12",
            "2026-12-07-1",
            "abcd-ef-gh",
            "26-12-07",
            "2026-00-10",
            "0000-01-01",
        ] {
            assert_eq!(days_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn stores_parts_under_the_day_with_safe_names() {
        let root = temp("store");
        let up = upload(
            "20261207T103045Z-host",
            &[
                (PartKind::Log, 10),
                (PartKind::Record, 20),
                (PartKind::Record, 30),
                (PartKind::Log, 5),
            ],
        );
        let stored = store(&root, "0123456789abcdef", &up, DAY0 + 5).unwrap();
        assert_eq!(stored.bytes, 65);
        assert_eq!(
            stored.id,
            "2026-12-07/0123456789abcdef-20261207T103045Z-host"
        );
        let names: Vec<String> = stored
            .files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "0123456789abcdef-20261207T103045Z-host.log.gz",
                "0123456789abcdef-20261207T103045Z-host.pdsr.gz",
                "0123456789abcdef-20261207T103045Z-host-2.pdsr.gz",
                "0123456789abcdef-20261207T103045Z-host-2.log.gz",
            ]
        );
        assert!(stored
            .files
            .iter()
            .all(|p| p.starts_with(root.join("2026-12-07"))));
        assert_eq!(total_bytes(&root), 65);
        // 日志根目录是个文件：存不了，报错
        let file = temp("store-bad");
        std::fs::write(&file, b"x").unwrap();
        assert!(store(&file, "ab", &up, DAY0).is_err());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn prunes_old_days_then_oldest_files_by_size() {
        let root = temp("prune");
        let now = DAY0 + 40 * 86_400;
        // 40 天前、31 天前（超期）、10 天前、今天
        for (age, id) in [(40, "a"), (31, "b"), (10, "c"), (0, "d")] {
            let up = upload(id, &[(PartKind::Log, 100)]);
            let _ = store(&root, "dev", &up, now - age * 86_400).unwrap();
        }
        // 名字不是日期的目录里的文件不按天数删
        std::fs::create_dir_all(root.join("keep")).unwrap();
        std::fs::write(root.join("keep").join("note"), vec![0; 10]).unwrap();
        // 根目录下零散的文件（不是日期目录）不在清理范围
        std::fs::write(root.join("stray"), b"s").unwrap();
        let limits = Limits {
            max_bytes: 1000,
            max_age_days: 30,
        };
        let done = prune(&root, now, limits);
        assert_eq!(
            done,
            Pruned {
                files: 2,
                bytes: 200
            }
        );
        assert!(
            !root.join(date_name(now - 40 * 86_400)).exists(),
            "空目录一并删掉"
        );
        assert!(root.join(date_name(now - 10 * 86_400)).exists());
        // 大小：上限 150，现有 c、d 各 100 + keep/note 10 = 210，删最旧的 c 后剩 110
        let limits = Limits {
            max_bytes: 150,
            max_age_days: 30,
        };
        let done = prune(&root, now, limits);
        assert_eq!(done.files, 1);
        assert!(!root.join(date_name(now - 10 * 86_400)).exists());
        assert_eq!(total_bytes(&root), 110);
        // 已经在限内：什么都不删；目录不存在也不出错
        assert_eq!(prune(&root, now, Limits::default()), Pruned::default());
        assert_eq!(
            prune(&root.join("nope"), now, Limits::default()),
            Pruned::default()
        );
        assert_eq!(total_bytes(&root.join("nope")), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_orders_within_a_day_by_modified_time() {
        let root = temp("order");
        let day = root.join("2026-12-07");
        std::fs::create_dir_all(&day).unwrap();
        for (name, secs) in [("new", 300u64), ("old", 100), ("mid", 200)] {
            let path = day.join(name);
            std::fs::write(&path, vec![0; 100]).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
        }
        let limits = Limits {
            max_bytes: 200,
            max_age_days: 30,
        };
        let _ = prune(&root, DAY0, limits);
        assert!(!day.join("old").exists() && day.join("mid").exists() && day.join("new").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
