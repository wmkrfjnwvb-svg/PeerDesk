//! 可替换读取端的内容变化检测；生产端持有系统句柄，测试端只持有内存数据。

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use peerdesk_core::clipboard::{Clip, ClipKind, FILES_LIMIT};
use peerdesk_net::clipsync::Copied;

use super::{pack_paths, rgba_to_png};

/// 系统格式读取的最小边界；不打开剪贴板，也不包含写入动作。
pub(crate) trait ClipboardReader {
    fn text(&mut self) -> Option<String>;
    fn image(&mut self) -> Option<arboard::ImageData<'static>>;
    fn files(&mut self) -> Vec<PathBuf>;
}

/// 同一份剪贴板的读取锁与上次变化计数。
#[derive(Debug)]
pub(crate) struct PollClipboard<B> {
    inner: Mutex<B>,
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    hashed: Mutex<(u64, u64)>,
}

impl<B> PollClipboard<B> {
    pub(crate) fn new(board: B) -> Self {
        Self {
            inner: Mutex::new(board),
            hashed: Mutex::new((0, 0)),
        }
    }

    pub(crate) fn board(&self) -> MutexGuard<'_, B> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 一次读取选中的格式；文件优先级只在这里决定，检测与打包使用同一规则。
#[derive(Debug)]
enum Content {
    Files(Vec<PathBuf>),
    Text(String),
    Image(arboard::ImageData<'static>),
}

impl Hash for Content {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Files(paths) => paths.hash(state),
            Self::Text(text) => text.hash(state),
            Self::Image(image) => {
                (image.width, image.height).hash(state);
                image.bytes.hash(state);
            }
        }
    }
}

impl<B: ClipboardReader> PollClipboard<B> {
    fn content(&self) -> Option<Content> {
        // 同一次采样只取一次锁，不在持锁时重新调用 board()。
        let mut board = self.board();
        let paths = board.files();
        if !paths.is_empty() {
            return Some(Content::Files(paths));
        }
        if let Some(text) = board.text().filter(|text| !text.is_empty()) {
            return Some(Content::Text(text));
        }
        board.image().map(Content::Image)
    }

    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    pub(crate) fn change_count(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        // 文件只比较复制的路径列表，不在100ms轮询中读取文件内容或递归目录。
        // 相同路径的文件修改后再次复制，需要后续接入系统选择区变更通知才能完整检测。
        self.content().hash(&mut h);
        let hash = h.finish();
        let mut state = self.hashed.lock().unwrap_or_else(PoisonError::into_inner);
        if state.0 != hash {
            *state = (hash, state.1.wrapping_add(1));
        }
        state.1
    }

    pub(crate) fn read(&self) -> Option<Copied> {
        match self.content()? {
            Content::Files(paths) => Some(match pack_paths(&paths, FILES_LIMIT) {
                Ok(data) => Copied::Clip(Clip {
                    kind: ClipKind::Files,
                    data,
                }),
                Err(size) => Copied::TooLarge {
                    kind: ClipKind::Files,
                    size,
                },
            }),
            Content::Text(text) => Some(Copied::Clip(Clip::text(&text))),
            Content::Image(img) => {
                let width = u32::try_from(img.width).ok()?;
                let height = u32::try_from(img.height).ok()?;
                match rgba_to_png(width, height, &img.bytes) {
                    Ok(data) => Some(Copied::Clip(Clip {
                        kind: ClipKind::Png,
                        data,
                    })),
                    Err(e) => {
                        peerdesk_net::note!(warn, "剪贴板：图片转 PNG 失败：{e}");
                        None
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "poll_tests.rs"]
mod tests;
