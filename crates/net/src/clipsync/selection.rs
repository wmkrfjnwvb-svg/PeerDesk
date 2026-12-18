//! 只在粘贴时检查清单。文件内容由文件引擎分块读取，不在剪贴板层预读或打包。
use std::path::PathBuf;

pub fn validate_files(paths: &[PathBuf]) -> bool {
    !paths.is_empty()
        && paths.iter().all(|path| {
            let Some((root, name)) = path.parent().zip(path.file_name().and_then(|p| p.to_str()))
            else {
                return false;
            };
            crate::fs_store::scan_report(root, name).is_ok_and(|scan| scan.skipped.is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_changed_or_missing_file_never_creates_a_partial_clip() {
        let path = std::env::temp_dir().join(format!("pd-requested-{}", std::process::id()));
        std::fs::write(&path, b"abc").unwrap();
        assert!(validate_files(std::slice::from_ref(&path)));
        assert!(!validate_files(&[path.clone(), path.join("missing")]));
        std::fs::remove_file(path).unwrap();
        assert!(!validate_files(&[]));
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
        assert!(!validate_files(std::slice::from_ref(&root)));
        assert!(!validate_files(std::slice::from_ref(&alias)));
        std::fs::remove_file(&alias).unwrap();
        assert!(validate_files(std::slice::from_ref(&root)));
        std::fs::remove_file(item).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
