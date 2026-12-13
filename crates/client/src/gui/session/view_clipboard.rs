//! 仅控制端包装系统剪贴板。协议和被控端不变，拦截两个方向的读写及按需文件。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use peerdesk_core::clipboard::Clip;
use peerdesk_net::clipsync::{
    ClipNote, ClipboardHandle, Copied, FileOffer, Sample, SystemClipboard,
};

use super::view_mode::{ClipboardClock, ViewMode};

pub(super) fn guarded(board: ClipboardHandle, mode: ViewMode) -> ClipboardHandle {
    ClipboardHandle(Arc::new(ViewClipboard {
        inner: board.0,
        mode,
        clock: Mutex::default(),
    }))
}

struct ViewClipboard {
    inner: Arc<dyn SystemClipboard>,
    mode: ViewMode,
    clock: Mutex<ClipboardClock>,
}

impl ViewClipboard {
    fn clock(&self) -> MutexGuard<'_, ClipboardClock> {
        self.clock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // 读取文件等慢操作中途也可能切换。不能把旧数据交给发送器。
    fn outgoing<T>(&self, read: impl FnOnce() -> T) -> Option<T> {
        let epoch = self.mode.epoch();
        if !self.clock().outgoing(epoch) {
            return None;
        }
        let data = read();
        (self.mode.epoch() == epoch).then_some(data)
    }

    fn incoming(&self) -> Result<(), String> {
        if self.clock().incoming(self.mode.epoch()) {
            Ok(())
        } else {
            Err("仅观看，剪贴板同步已暂停".into())
        }
    }
}

impl SystemClipboard for ViewClipboard {
    fn change_count(&self) -> u64 {
        let epoch = self.mode.epoch();
        // Linux 判断版本也会读内容，仅观看期间不碰系统剪贴板。
        let count = if epoch & 1 == 0 {
            self.inner.change_count()
        } else {
            0
        };
        self.clock().observe(epoch, count)
    }

    fn read(&self) -> Option<Copied> {
        self.outgoing(|| self.inner.read()).flatten()
    }

    fn file_paths(&self) -> Vec<PathBuf> {
        self.outgoing(|| self.inner.file_paths())
            .unwrap_or_default()
    }

    fn sample(&self, defer_files: bool) -> Sample {
        self.outgoing(|| self.inner.sample(defer_files))
            .unwrap_or(Sample::Read(None))
    }

    fn read_files(&self, paths: &[PathBuf]) -> Option<Copied> {
        self.outgoing(|| self.inner.read_files(paths)).flatten()
    }

    fn publish(&self, offer: FileOffer) -> Result<(), String> {
        self.incoming()?;
        self.inner.publish(offer)
    }

    fn materialize(&self, clip: &Clip, dir: &Path) -> Result<Vec<PathBuf>, String> {
        self.incoming()?;
        self.inner.materialize(clip, dir)
    }

    fn write(&self, clip: &Clip) -> Result<u64, String> {
        let epoch = self.mode.epoch();
        self.incoming()?;
        let written = self.inner.write(clip)?;
        // 用写入时的模式映射版本。若期间切到仅观看，下一次轮询仍要重建基线。
        Ok(self.clock().observe(epoch, written))
    }

    fn note(&self, note: ClipNote) {
        if self.mode.view_only() {
            if let ClipNote::Transfer(task) = note {
                task.cancel();
            }
        } else {
            self.inner.note(note);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_net::clipsync::MemClipboard;

    #[test]
    fn view_only_discards_an_in_flight_read_even_after_a_quick_resume() {
        let board = ViewClipboard {
            inner: Arc::new(MemClipboard::default()),
            mode: ViewMode::default(),
            clock: Mutex::default(),
        };
        let result = board.outgoing(|| {
            board.mode.toggle(|| {});
            board.note(ClipNote::FilesUnsupported);
            board.mode.toggle(|| {});
            "stale"
        });
        assert_eq!(result, None);
    }

    #[test]
    fn view_only_freezes_clipboard_access_and_rejects_staging_until_resumed() {
        let local = Arc::new(MemClipboard::default());
        let mode = ViewMode::default();
        let guarded = guarded(ClipboardHandle(local.clone()), mode.clone());
        let clip = guarded.0;
        let materialize = || clip.materialize(&Clip::text("local"), Path::new(""));
        let control_error = materialize().unwrap_err();
        clip.note(ClipNote::FilesUnsupported);
        assert_eq!(local.notes(), vec![ClipNote::FilesUnsupported]);
        mode.toggle(|| {});
        let paused = clip.change_count();
        local.copy(Clip::text("private"));
        assert_eq!(clip.change_count(), paused);
        assert!(materialize().unwrap_err().contains("仅观看"));
        mode.toggle(|| {});
        assert!(materialize().unwrap_err().contains("仅观看"));
        assert_ne!(clip.change_count(), paused);
        assert_eq!(materialize().unwrap_err(), control_error);
        assert!(clip.read().is_none());
    }

    #[test]
    fn view_only_blocks_both_directions_and_does_not_replay() {
        let local = Arc::new(MemClipboard::default());
        let mode = ViewMode::default();
        let board = guarded(ClipboardHandle(local.clone()), mode.clone());
        let clip = &board.0;
        clip.change_count();
        local.copy(Clip::text("hello"));
        let first = clip.change_count();
        assert_eq!(
            clip.sample(false),
            Sample::Read(Some(Copied::Clip(Clip::text("hello"))))
        );
        assert!(clip.write(&Clip::text("before")).is_ok());
        mode.toggle(|| {});
        local.copy(Clip::text("private"));
        clip.note(ClipNote::FilesUnsupported);
        assert!(local.notes().is_empty());
        assert_eq!(clip.read(), None);
        assert_eq!(clip.sample(true), Sample::Read(None));
        assert!(clip.file_paths().is_empty());
        assert_eq!(clip.read_files(&[]), None);
        assert!(clip.write(&Clip::text("remote")).is_err());
        assert_eq!(local.get(), Some(Clip::text("private")));
        mode.toggle(|| {});
        assert!(clip.write(&Clip::text("stale retry")).is_err());
        assert_ne!(first, clip.change_count());
        assert_eq!(clip.sample(false), Sample::Read(None));
        local.copy(Clip::text("after"));
        clip.change_count();
        assert_eq!(clip.read(), Some(Copied::Clip(Clip::text("after"))));
        let written = clip.write(&Clip::text("remote"));
        assert_eq!(written, Ok(clip.change_count()));
        assert_eq!(local.get(), Some(Clip::text("remote")));
        local.copy(Clip::text("new"));
        assert_ne!(written, Ok(clip.change_count()));
        assert_eq!(clip.read(), Some(Copied::Clip(Clip::text("new"))));
    }
}
