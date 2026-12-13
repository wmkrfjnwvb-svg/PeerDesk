//! 只处理系统已经请求的文件。先检查整批清单，再决定是否读取小文件。
use super::Copied;
use crate::fs_store::scan_report;
use peerdesk_core::clipboard::{pack_files, Clip, ClipKind, PackedFile, FILES_LIMIT, MAX_FILES};
use std::io::Read;
use std::path::{Path, PathBuf};

fn file_channel(size: u64) -> Copied {
    Copied::TooLarge {
        kind: ClipKind::Files,
        size,
    }
}

/// 对文件通道也不能完整表示的选择直接失败，避免悄悄丢掉某些文件。
pub fn requested_files(paths: &[PathBuf]) -> Option<Copied> {
    let mut selection = Vec::new();
    let mut total = 0_u64;
    let mut needs_channel = false;
    let mut names = std::collections::HashSet::new();
    for path in paths {
        let root = path.parent()?;
        let name = path.file_name()?.to_str()?;
        let scan = scan_report(root, name).ok()?;
        if !scan.skipped.is_empty() {
            return None;
        }
        // 旧的小文件包只编码普通文件，不能表示空目录或处理不同来源的同名文件。
        needs_channel |= !scan.empty_dirs.is_empty() || !names.insert(name);
        for meta in scan.files {
            total = total.saturating_add(meta.size);
            if total > FILES_LIMIT || selection.len() == MAX_FILES {
                needs_channel = true;
            }
            if !needs_channel {
                selection.push((root, meta));
            }
        }
    }
    if needs_channel {
        return Some(file_channel(total));
    }
    if selection.is_empty() {
        return None;
    }
    let files = selection
        .into_iter()
        .map(|(root, meta)| {
            let data = read_exact_file(&root.join(&meta.path), meta.size)?;
            Some(PackedFile {
                path: meta.path,
                data,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Copied::Clip(Clip {
        kind: ClipKind::Files,
        data: pack_files(&files).ok()?,
    }))
}

// 扫描后源文件仍可能被改写。以清单为界，多取一个字节检测增长，避免无界分配。
fn read_exact_file(path: &Path, size: u64) -> Option<Vec<u8>> {
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(size.checked_add(1)?)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() == usize::try_from(size).ok()?).then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_changed_or_missing_file_never_creates_a_partial_clip() {
        let path = std::env::temp_dir().join(format!("pd-requested-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(read_exact_file(&path, 3).as_deref(), Some(&b"abc"[..]));
        assert!(read_exact_file(&path, 2).is_none());
        assert!(read_exact_file(&path, 4).is_none());
        assert!(requested_files(&[path.clone(), path.join("missing")]).is_none());
        std::fs::remove_file(path).unwrap();
        assert!(requested_files(&[]).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn skipped_nested_links_reject_the_batch_even_if_other_files_are_valid() {
        let root = std::env::temp_dir().join(format!("pd-clip-nested-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let item = root.join("item");
        let alias = root.join("alias");
        std::fs::write(&item, b"ok").unwrap();
        std::os::unix::fs::symlink("item", &alias).unwrap();
        assert!(requested_files(std::slice::from_ref(&root)).is_none());
        assert!(read_exact_file(&alias, 2).is_none());
        assert!(read_exact_file(&root, 0).is_none());
        std::fs::remove_file(&alias).unwrap();
        assert!(matches!(
            requested_files(std::slice::from_ref(&root)),
            Some(Copied::Clip(_))
        ));
        std::fs::remove_file(item).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
