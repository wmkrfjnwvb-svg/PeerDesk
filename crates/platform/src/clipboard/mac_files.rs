//! macOS 的每批文件只响应登记完成后、且属于本次剪贴板的索取。
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Default)]
pub(super) struct MacFiles {
    change: OnceLock<isize>,
    fetched: OnceLock<Result<Vec<PathBuf>, String>>,
}

impl MacFiles {
    pub(super) fn published(&self, change: isize) -> Result<(), String> {
        self.change
            .set(change)
            .map_err(|_| "不能重复登记同一份文件剪贴板".to_owned())
    }

    pub(super) fn path(
        &self,
        index: usize,
        current: impl Fn() -> isize,
        fetch: impl FnOnce() -> Result<Vec<PathBuf>, String>,
    ) -> Option<&Path> {
        // 登记期间同步索取时不能反查系统或向等待登记结果的同一条流取数。
        let published = *self.change.get()?;
        if published != current() {
            return None;
        }
        let path = self.fetched.get_or_init(fetch).as_ref().ok()?.get(index)?;
        // 传输可能耗时很长。下载期间换过剪贴板，就不能再交出上一批路径。
        (published == current()).then_some(path.as_path())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn registration_and_replacement_never_fetch_but_immediate_paste_does() {
        let files = MacFiles::default();
        let versions = Cell::new(0);
        let current = || {
            versions.set(versions.get() + 1);
            7
        };
        let reads = Cell::new(0);
        let fetch = || {
            reads.set(reads.get() + 1);
            Ok(vec![PathBuf::from("/one"), PathBuf::from("/two")])
        };
        // writeObjects 内回调不能等待还没完成的登记，也不能把失败缓存给稍后的粘贴。
        assert_eq!(files.path(0, current, fetch), None);
        assert_eq!(versions.get(), 0);
        assert_eq!(reads.get(), 0);
        assert!(files.published(7).is_ok());
        assert_eq!(files.path(1, current, fetch), Some(Path::new("/two")));
        assert_eq!(files.path(0, current, fetch), Some(Path::new("/one")));
        assert_eq!(files.path(2, current, fetch), None);
        assert!(files.published(8).is_err());
        assert_eq!(files.path(0, || 8, fetch), None);
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn a_late_request_for_an_old_item_does_not_start_the_transfer() {
        let files = MacFiles::default();
        assert!(files.published(7).is_ok());
        let reads = Cell::new(0);
        let fetch = || {
            reads.set(reads.get() + 1);
            Ok(vec!["/same-file".into()])
        };
        assert_eq!(files.path(0, || 8, fetch), None);
        assert_eq!(reads.get(), 0);
        // 用户随后复制了相同文件，新一代仍能独立粘贴。
        let next = MacFiles::default();
        assert!(next.published(8).is_ok());
        assert_eq!(next.path(0, || 8, fetch), Some(Path::new("/same-file")));
        assert_eq!(reads.get(), 1);
    }

    #[test]
    fn replacing_the_clipboard_during_a_download_never_publishes_the_old_url() {
        let files = MacFiles::default();
        let change = Cell::new(7);
        assert!(files.published(7).is_ok());
        let value = files.path(
            0,
            || change.get(),
            || {
                change.set(8);
                Ok(vec!["/old".into()])
            },
        );
        assert_eq!(value, None);
    }

    #[test]
    fn concurrent_item_requests_share_one_download() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Barrier;

        let files = MacFiles::default();
        assert!(files.published(1).is_ok());
        let start = Barrier::new(2);
        let reads = AtomicUsize::new(0);
        let paste = |index| {
            start.wait();
            let path = files.path(
                index,
                || 1,
                || {
                    reads.fetch_add(1, Ordering::Relaxed);
                    Ok(vec!["/a".into(), "/b".into()])
                },
            );
            assert_eq!(path, Some(Path::new(if index == 0 { "/a" } else { "/b" })));
        };
        std::thread::scope(|scope| {
            scope.spawn(|| paste(0));
            paste(1);
        });
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn cancelling_one_file_does_not_restart_the_batch_for_the_next_item() {
        let files = MacFiles::default();
        assert!(files.published(3).is_ok());
        assert_eq!(files.path(0, || 3, || Err("取消".to_owned())), None);
        let retry = || Ok(vec!["/a".into(), "/b".into()]);
        assert_eq!(files.path(1, || 3, retry), None);
        let next = MacFiles::default();
        assert!(next.published(4).is_ok());
        assert_eq!(next.path(1, || 4, retry), Some(Path::new("/b")));
    }
}
