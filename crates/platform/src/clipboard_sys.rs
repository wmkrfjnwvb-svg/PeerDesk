//! 真实的系统剪贴板（系统胶水）。读写用 arboard；变化检测用各系统的计数：
//! Windows 剪贴板序号、macOS `changeCount`，Linux（X11）比较内容，并用 XFIXES 识别同路径重复制。
//!
//! 测试构建不会创建它（不碰开发者电脑的剪贴板），在各平台实机上验证。
#![cfg_attr(windows, allow(unsafe_code))]

use std::sync::{Mutex, PoisonError};

use peerdesk_core::clipboard::Clip;
use peerdesk_net::clipsync::{
    ClipNote, ClipboardHandle, Copied, FileOffer, Sample, SystemClipboard,
};

use crate::clipboard::poll::{ClipboardReader, Content, PollClipboard};
use crate::clipboard::unpack_to;

/// 剪贴板事件的回调（界面提示用）。
pub type OnNote = Box<dyn Fn(ClipNote) + Send + Sync>;

/// 系统剪贴板。
pub struct SystemClip {
    inner: PollClipboard<arboard::Clipboard>,
    #[cfg(target_os = "linux")]
    copies: Option<x11_changes::Copies>,
    on_note: OnNote,
}

impl std::fmt::Debug for SystemClip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SystemClip")
    }
}

impl SystemClip {
    /// 打开系统剪贴板。
    pub fn open(on_note: OnNote) -> Result<Self, String> {
        let inner = arboard::Clipboard::new().map_err(|e| format!("打不开剪贴板：{e}"))?;
        Ok(Self {
            inner: PollClipboard::new(inner),
            #[cfg(target_os = "linux")]
            copies: x11_changes::Copies::open()
                .inspect_err(|_| {
                    peerdesk_net::note!(
                        warn,
                        "X11 无法订阅剪贴板变更，重复复制同一路径可能无法刷新"
                    );
                })
                .ok(),
            on_note,
        })
    }

    fn clipboard(&self) -> std::sync::MutexGuard<'_, arboard::Clipboard> {
        self.inner.board()
    }
}

/// 读一次剪贴板里的文字：只在用户点“粘贴”时调用，平时不读（不碰用户的剪贴板）。
/// 剪贴板里没有文字返回 `Ok(None)`。
///
/// # Errors
/// 打不开剪贴板、或者系统读不出来（原因给用户看）。
pub fn read_clipboard_text() -> Result<Option<String>, String> {
    match with_shared(|c| c.get_text()) {
        Ok(text) if text.is_empty() => Ok(None),
        Ok(text) => Ok(Some(text)),
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(arboard::Error::ClipboardNotSupported) => Err("打不开剪贴板：系统不支持".to_owned()),
        Err(e) => Err(format!("读不出剪贴板：{e}")),
    }
}

/// 把文字放进系统剪贴板（终端复制用，和 [`read_clipboard_text`] 用同一个句柄）。
///
/// # Errors
/// 打不开剪贴板、或者系统写不进去（原因给用户看）。
pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    with_shared(|c| c.set_text(text.to_owned())).map_err(|e| format!("写不进剪贴板：{e}"))
}

/// 终端复制、粘贴共用的一个系统剪贴板句柄（进程里只开一个，读写都走它）。
/// Linux（X11）上写进去的内容由持有它的句柄供给，句柄丢了内容就没了，所以不能每次现开现丢。
fn with_shared<R>(
    f: impl FnOnce(&mut arboard::Clipboard) -> Result<R, arboard::Error>,
) -> Result<R, arboard::Error> {
    static SHARED: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);
    let mut slot = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        *slot = Some(arboard::Clipboard::new()?);
    }
    match slot.as_mut() {
        Some(clip) => f(clip),
        None => Err(arboard::Error::ClipboardNotSupported),
    }
}

/// 剪贴板里复制的文件和文件夹（路径）；没有文件时为空。粘贴到远程画面时，主程序据此决定要不要走文件通道。
///
/// # Errors
/// 打不开剪贴板（原因给用户看）。
pub fn read_clipboard_files() -> Result<Vec<std::path::PathBuf>, String> {
    let mut clip = arboard::Clipboard::new().map_err(|e| format!("打不开剪贴板：{e}"))?;
    Ok(clip.get().file_list().unwrap_or_default())
}

/// 密码管理器把内容标成敏感时不同步。
#[cfg(windows)]
fn concealed() -> bool {
    use windows::core::w;
    use windows::Win32::System::DataExchange::{
        IsClipboardFormatAvailable, RegisterClipboardFormatW,
    };
    // SAFETY: 两个函数都只读剪贴板状态，参数是静态的宽字符串。
    unsafe {
        let format = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
        format != 0 && IsClipboardFormatAvailable(format).is_ok()
    }
}

#[cfg(target_os = "macos")]
fn concealed() -> bool {
    use objc2_app_kit::NSPasteboard;
    let board = NSPasteboard::generalPasteboard();
    board.types().is_some_and(|types| {
        types
            .iter()
            .any(|t| t.to_string() == "org.nspasteboard.ConcealedType")
    })
}

#[cfg(not(any(windows, target_os = "macos")))]
const fn concealed() -> bool {
    false
}

// 一个进程可以同时控制几台设备。另一条会话的轮询也不能读取虚拟文件。
fn is_virtual_file_list() -> bool {
    #[cfg(windows)]
    {
        crate::clipboard::windows_offer::owns_clipboard()
    }
    #[cfg(target_os = "linux")]
    {
        crate::clipboard::x11_offer::owner() != 0
    }
    #[cfg(target_os = "macos")]
    {
        crate::clipboard::mac_offer::owns_clipboard()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        false
    }
}

impl SystemClipboard for SystemClip {
    fn change_count(&self) -> u64 {
        #[cfg(windows)]
        {
            if crate::clipboard::windows_offer::owns_clipboard() {
                return u64::MAX;
            }
            // SAFETY: 只读一个计数，没有参数。
            u64::from(unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() })
        }
        #[cfg(target_os = "macos")]
        {
            let count = objc2_app_kit::NSPasteboard::generalPasteboard().changeCount();
            u64::try_from(count).unwrap_or(0)
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            // 自己持有虚拟选择区时不能查询内容，否则轮询本身就会被误认成粘贴。
            #[cfg(target_os = "linux")]
            {
                let owner = crate::clipboard::x11_offer::owner();
                if owner != 0 {
                    return u64::MAX - u64::from(owner);
                }
                if let Some(copies) = &self.copies {
                    return self.inner.change_count_with_file_events(|| copies.take());
                }
            }
            self.inner.change_count()
        }
    }

    fn read(&self) -> Option<Copied> {
        if is_virtual_file_list() {
            return None;
        }
        if concealed() {
            peerdesk_net::note!(info, "剪贴板：内容被标为敏感（密码管理器），不同步");
            return None;
        }
        self.inner.read()
    }

    fn file_paths(&self) -> Vec<std::path::PathBuf> {
        if is_virtual_file_list() || concealed() {
            return Vec::new();
        }
        self.clipboard().files().unwrap_or_default()
    }

    fn sample(&self, defer_files: bool) -> Sample {
        if is_virtual_file_list() || concealed() {
            return Sample::Read(None);
        }
        self.inner.sample(defer_files)
    }

    fn publish(&self, offer: FileOffer) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        use crate::clipboard::mac_offer as provider;
        #[cfg(windows)]
        use crate::clipboard::windows_offer as provider;
        #[cfg(target_os = "linux")]
        use crate::clipboard::x11_offer as provider;
        #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
        {
            provider::publish(offer)
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            let _ = offer;
            Err("系统不支持文件提供器".into())
        }
    }

    fn materialize(
        &self,
        clip: &Clip,
        dir: &std::path::Path,
    ) -> Result<Vec<std::path::PathBuf>, String> {
        unpack_to(&clip.data, dir)
    }

    fn write(&self, clip: &Clip) -> Result<u64, String> {
        let prepare = || {
            Content::decode(clip, || {
                std::env::temp_dir().join("PeerDesk-clipboard").join(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis())
                        .to_string(),
                )
            })
        };
        let apply = |board: &mut arboard::Clipboard, value| {
            match value {
                Content::Text(text) => board.set_text(text),
                Content::Image(image) => board.set_image(image),
                Content::Files(paths) => {
                    #[cfg(target_os = "linux")]
                    if let Some(copies) = &self.copies {
                        return copies.write_files(board, &paths).map_err(|e| e.to_string());
                    }
                    board.set().file_list(&paths)
                }
            }
            .map_err(|e| e.to_string())
        };
        #[cfg(any(windows, target_os = "macos"))]
        {
            // 有系统变化序号的平台沿用系统计数，保留图片格式转换后的防回声行为。
            apply(&mut self.clipboard(), prepare()?)?;
            Ok(self.change_count())
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        self.inner.write(prepare, apply)
    }

    fn note(&self, note: ClipNote) {
        (self.on_note)(note);
    }
}

/// 打开系统剪贴板，放进会话选项；打不开时记日志并返回 `None`（会话照常，只是不同步剪贴板）。
#[must_use]
pub fn open_clipboard(on_note: OnNote) -> Option<ClipboardHandle> {
    match SystemClip::open(on_note) {
        Ok(clip) => Some(ClipboardHandle(std::sync::Arc::new(clip))),
        Err(e) => {
            peerdesk_net::note!(warn, "剪贴板不可用，不同步：{e}");
            None
        }
    }
}

impl ClipboardReader for arboard::Clipboard {
    fn text(&mut self) -> Result<String, arboard::Error> {
        self.get_text()
    }

    fn image(&mut self) -> Result<arboard::ImageData<'static>, arboard::Error> {
        self.get_image()
    }

    fn files(&mut self) -> Result<Vec<std::path::PathBuf>, arboard::Error> {
        self.get().file_list()
    }
}

/// 每个系统剪贴板独立订阅，只收 CLIPBOARD 的所有者声明，不请求任何内容。
/// 不支持 XFIXES 的显示服务器继续使用内容比较。
#[cfg(target_os = "linux")]
mod x11_changes {
    use std::sync::atomic::{AtomicBool, Ordering};
    use x11rb::connection::Connection;
    use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
    use x11rb::protocol::xproto::ConnectionExt as _;
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    pub(super) struct Copies {
        conn: RustConnection,
        own_write: AtomicBool,
    }

    impl Copies {
        pub(super) fn open() -> Result<Self, Box<dyn std::error::Error>> {
            let (conn, screen) = x11rb::connect(None)?;
            let root = conn.setup().roots.get(screen).ok_or("X11 屏幕不可用")?.root;
            conn.xfixes_query_version(1, 0)?.reply()?;
            let clipboard = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
            conn.xfixes_select_selection_input(
                root,
                clipboard,
                SelectionEventMask::SET_SELECTION_OWNER,
            )?
            .check()?;
            Ok(Self {
                conn,
                own_write: AtomicBool::new(false),
            })
        }

        // 同一窗口、同一毫秒也可以连续复制多次，不能拿窗口号或时间戳判断是否同一次。
        pub(super) fn take(&self) -> bool {
            let mut changed = false;
            while let Ok(Some(event)) = self.conn.poll_for_event() {
                if matches!(event, Event::XfixesSelectionNotify(_))
                    && !self.own_write.swap(false, Ordering::Relaxed)
                {
                    changed = true;
                }
            }
            changed
        }

        // 兼容旧端时，直接写入文件清单也会触发一次所有权声明。
        // 和 take 都在系统剪贴板锁内执行，只抵消自己成功写入产生的那一次。
        pub(super) fn write_files(
            &self,
            board: &mut arboard::Clipboard,
            paths: &[std::path::PathBuf],
        ) -> Result<(), arboard::Error> {
            self.take();
            board.set().file_list(paths)?;
            self.own_write.store(true, Ordering::Relaxed);
            Ok(())
        }
    }
}
