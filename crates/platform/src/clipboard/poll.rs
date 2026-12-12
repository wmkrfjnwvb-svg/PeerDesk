//! 可替换读取端的内容变化检测；生产端持有系统句柄，测试端只持有内存数据。

use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use peerdesk_core::clipboard::{Clip, ClipKind, FILES_LIMIT};
use peerdesk_net::clipsync::{Copied, Sample};

use super::{pack_paths, rgba_to_png};

/// 系统格式读取的最小边界；不打开剪贴板，也不包含写入动作。
pub(crate) trait ClipboardReader {
    fn text(&mut self) -> Result<String, arboard::Error>;
    fn image(&mut self) -> Result<arboard::ImageData<'static>, arboard::Error>;
    fn files(&mut self) -> Result<Vec<PathBuf>, arboard::Error>;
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
pub(crate) enum Content {
    Files(Vec<PathBuf>),
    Text(String),
    Image(arboard::ImageData<'static>),
}

impl Content {
    /// 按系统格式构造要写的内容，文件只记本次实际发布的本地路径。
    pub(crate) fn decode(clip: &Clip, dir: impl FnOnce() -> PathBuf) -> Result<Self, String> {
        match clip.kind {
            ClipKind::Text => Ok(Self::Text(
                std::str::from_utf8(&clip.data)
                    .map_err(|e| e.to_string())?
                    .to_owned(),
            )),
            ClipKind::Files => super::unpack_to(&clip.data, &dir()).map(Self::Files),
            ClipKind::Png => {
                let (width, height, rgba) = super::png_to_rgba(&clip.data)?;
                Ok(Self::Image(arboard::ImageData {
                    width: usize::try_from(width).map_err(|e| e.to_string())?,
                    height: usize::try_from(height).map_err(|e| e.to_string())?,
                    bytes: rgba.into(),
                }))
            }
        }
    }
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

/// 占用和不支持该格式必须分开处理，避免错误地降级为同一次复制附带的文字。
fn available<T>(read: Result<T, arboard::Error>) -> Result<Option<T>, Occupied> {
    if matches!(read, Err(arboard::Error::ClipboardOccupied)) {
        Err(Occupied)
    } else {
        Ok(read.ok())
    }
}

struct Occupied;

impl<B: ClipboardReader> PollClipboard<B> {
    fn content(board: &mut B) -> Result<Option<Content>, Occupied> {
        if let Some(paths) = available(board.files())?.filter(|paths| !paths.is_empty()) {
            return Ok(Some(Content::Files(paths)));
        }
        if let Some(text) = available(board.text())?.filter(|text| !text.is_empty()) {
            return Ok(Some(Content::Text(text)));
        }
        Ok(available(board.image())?.map(Content::Image))
    }

    fn hash(content: Option<&Content>) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        // 文件只比较复制的路径列表，不在100ms轮询中读取文件内容或递归目录。
        content.hash(&mut h);
        h.finish()
    }

    fn observe(&self, hash: u64, copied_again: bool) -> u64 {
        let mut state = self.hashed.lock().unwrap_or_else(PoisonError::into_inner);
        if copied_again || state.0 != hash {
            *state = (hash, state.1.wrapping_add(1));
        }
        state.1
    }

    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    pub(crate) fn change_count(&self) -> u64 {
        self.change_count_with_file_events(|| false)
    }

    pub(crate) fn change_count_with_file_events(&self, copied: impl FnOnce() -> bool) -> u64 {
        // 读取和登记使用同一把锁，避免并行轮询把旧样本登记到写入之后。
        let mut board = self.board();
        let Ok(content) = Self::content(&mut board) else {
            return self.hashed.lock().unwrap_or_else(PoisonError::into_inner).1;
        };
        // 无论当前格式是什么都要消费旧通知，只有文件同路径重复制才需要据此推进版本。
        // 剪贴板占用时保留通知，等下一轮成功读取再处理。
        let copied_again = copied() && matches!(content, Some(Content::Files(_)));
        self.observe(Self::hash(content.as_ref()), copied_again)
    }

    /// 只给成功写入的内容登记版本，不能回读
    /// 选择区，因为应用在写入返回前就可能抢先放入下一份内容。
    #[cfg(any(test, not(any(windows, target_os = "macos"))))]
    pub(crate) fn write(
        &self,
        prepare: impl FnOnce() -> Result<Content, String>,
        apply: impl FnOnce(&mut B, Content) -> Result<(), String>,
    ) -> Result<u64, String> {
        let mut board = self.board();
        let content = prepare()?;
        let hash = Self::hash(Some(&content));
        apply(&mut board, content)?;
        Ok(self.observe(hash, false))
    }

    pub(crate) fn read(&self) -> Option<Copied> {
        let content = Self::content(&mut self.board()).ok()??;
        Self::encode(content)
    }

    pub(crate) fn sample(&self, defer_files: bool) -> Sample {
        let content = Self::content(&mut self.board());
        match content {
            Err(Occupied) => Sample::Occupied,
            Ok(Some(Content::Files(paths))) if defer_files => Sample::Paths(paths),
            Ok(content) => Sample::Read(content.and_then(Self::encode)),
        }
    }

    fn encode(content: Content) -> Option<Copied> {
        match content {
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
