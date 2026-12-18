#![allow(unsafe_code)]

//! Windows delayed-rendered file clipboard provider.
//!
//! Microsoft documents that WM_RENDERFORMAT is delivered while the clipboard is
//! already open by the requesting process. The owner must call SetClipboardData
//! directly without OpenClipboard. We only fetch paths in that message, after
//! the clipboard has been closed by our publishing routine.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use peerdesk_net::clipsync::FileOffer;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, SetLastError, HANDLE, HINSTANCE, HWND, LPARAM, WIN32_ERROR, WPARAM,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardOwner, IsClipboardFormatAvailable, OpenClipboard,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostQuitMessage,
    RegisterClassW, TranslateMessage, CW_USEDEFAULT, HWND_MESSAGE, MSG, WM_DESTROYCLIPBOARD,
    WM_RENDERALLFORMATS, WM_RENDERFORMAT, WNDCLASSW, WS_OVERLAPPED,
};

const CF_HDROP_VALUE: u32 = 15;
const DROPFILES_HEADER_SIZE: usize = 20;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;
static OWNER: AtomicUsize = AtomicUsize::new(0);

/// 延迟格式渲染后 Windows 才会递增剪贴板序号。识别自己的窗口，避免把结果再次公告。
pub(crate) fn owns_clipboard() -> bool {
    let owner = OWNER.load(Ordering::Acquire);
    owner != 0 && unsafe { GetClipboardOwner() }.is_ok_and(|hwnd| hwnd.0 as usize == owner)
}

static NEXT_CLASS_ID: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    static CURRENT_OFFER: RefCell<Option<FileOffer>> = const { RefCell::new(None) };
}

/// Publishes CF_HDROP as a delayed format. The worker remains alive while it
/// owns the clipboard and is released when another owner replaces the data.
pub(crate) fn publish(offer: FileOffer) -> Result<u64, String> {
    if offer.count() == 0 {
        return Err("文件剪贴板 offer 为空".to_owned());
    }
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("peerdesk-clipboard-offer".to_owned())
        .spawn(move || {
            CURRENT_OFFER.with(|cell| *cell.borrow_mut() = Some(offer));
            match publish_on_worker() {
                Ok(window) => {
                    let _ = reply_tx.send(Ok(u64::MAX));
                    message_loop();
                    // Ownership is gone before the message loop exits. Tear down
                    // the HWND first so its class can be unregistered reliably.
                    // SAFETY: this window was created by this thread.
                    if let Err(error) = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::DestroyWindow(window.hwnd)
                    } {
                        log::warn!("关闭延迟剪贴板窗口失败：{error}");
                    }
                    // SAFETY: class_name remains valid and there are no windows
                    // of the class after DestroyWindow above.
                    if let Err(error) = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                            PCWSTR(window.class_name.as_ptr()),
                            Some(window.instance),
                        )
                    } {
                        log::warn!("注销延迟剪贴板窗口类失败：{error}");
                    }
                }
                Err(error) => {
                    let _ = reply_tx.send(Err(error));
                }
            }
            CURRENT_OFFER.with(|cell| *cell.borrow_mut() = None);
        })
        .map_err(|error| format!("无法启动剪贴板线程：{error}"))?;
    reply_rx
        .recv()
        .map_err(|_| "剪贴板线程在登记前退出".to_owned())?
}

struct PublishedWindow {
    hwnd: HWND,
    class_name: Vec<u16>,
    instance: HINSTANCE,
}

fn publish_on_worker() -> Result<PublishedWindow, String> {
    let class_id = NEXT_CLASS_ID.fetch_add(1, Ordering::Relaxed);
    let class_name: Vec<u16> = format!("PeerDeskDelayedDrop{class_id}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: a null module name asks for this process's current module.
    let instance = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .map_err(|error| format!("GetModuleHandleW 失败：{error}"))?;
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: HINSTANCE(instance.0),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    // SAFETY: class_name remains alive through RegisterClassW; callback has a
    // system ABI and uses thread-local state owned by this message thread.
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 {
        // SAFETY: GetLastError reads this thread's Win32 error state.
        let error = unsafe { GetLastError() }.0;
        let detail = if error == ERROR_CLASS_ALREADY_EXISTS {
            "窗口类名称重复".to_owned()
        } else {
            format!("Win32 {error}")
        };
        return Err(format!("RegisterClassW 失败：{detail}"));
    }
    // SAFETY: class_name is NUL-terminated and registered; HWND_MESSAGE creates
    // a message-only window with no visible UI or input injection.
    let hwnd = match unsafe {
        CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_OVERLAPPED,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            Some(HWND_MESSAGE),
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(error) => {
            // SAFETY: registration succeeded above; no window was created.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                    PCWSTR(class_name.as_ptr()),
                    Some(HINSTANCE(instance.0)),
                )
            };
            return Err(format!("CreateWindowExW 失败：{error}"));
        }
    };

    if let Err(error) = register_clipboard(hwnd) {
        // SAFETY: hwnd was created above and this function runs on its owner thread.
        let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd) };
        // SAFETY: registration succeeded earlier; the failed publication has
        // destroyed its only window, so the class can now be unregistered.
        let _ = unsafe {
            windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                PCWSTR(class_name.as_ptr()),
                Some(HINSTANCE(instance.0)),
            )
        };
        return Err(error);
    }
    Ok(PublishedWindow {
        hwnd,
        class_name,
        instance: HINSTANCE(instance.0),
    })
}

fn register_clipboard(hwnd: HWND) -> Result<(), String> {
    // SAFETY: hwnd is a valid owner window on this thread.
    unsafe { OpenClipboard(Some(hwnd)) }.map_err(|error| format!("OpenClipboard 失败：{error}"))?;
    // SAFETY: OpenClipboard succeeded immediately above on this thread.
    let registration = unsafe {
        // 系统剪贴板历史和云同步不应为了收录本机暂存路径触发 WM_RENDERFORMAT。
        // 控制格式直接写入。仅 CF_HDROP 延迟渲染，读取标记本身不会下载。
        EmptyClipboard().and_then(|()| {
            use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
            let private =
                RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
            if private == 0 {
                return Err(windows::core::Error::from_thread());
            }
            put_data(private, 1u32.to_le_bytes().to_vec())?;
            set_delayed_data(CF_HDROP_VALUE)
        })
    };
    // Always release clipboard lock even if EmptyClipboard or delayed registration fails.
    // SAFETY: this closes the clipboard opened above.
    let close_result = unsafe { CloseClipboard() };
    registration.map_err(|error| format!("注册延迟 CF_HDROP 失败：{error}"))?;
    close_result.map_err(|error| format!("CloseClipboard 失败：{error}"))?;

    // A successful SetClipboardData(NULL) is indistinguishable from failure by
    // its return handle alone. Verify owner and registered format after closing.
    // SAFETY: query current owner after the clipboard was closed.
    let owner =
        unsafe { GetClipboardOwner() }.map_err(|error| format!("查询剪贴板所有者失败：{error}"))?;
    // SAFETY: this query is valid after the clipboard is closed.
    let format_available = unsafe { IsClipboardFormatAvailable(CF_HDROP_VALUE) }.is_ok();
    // Clipboard sequence numbers do not necessarily advance until delayed data
    // is rendered, so they are not a reliable registration-success condition.
    if owner != hwnd || !format_available {
        return Err("剪贴板登记未生效或所有权已丢失".to_owned());
    }
    OWNER.store(hwnd.0 as usize, Ordering::Release);
    Ok(())
}

unsafe fn set_delayed_data(format: u32) -> windows::core::Result<()> {
    // The windows crate models NULL as a failed HANDLE. For delayed rendering,
    // NULL is the documented successful registration value, so call the same
    // user32 entry point and inspect last-error after clearing stale state.
    unsafe extern "system" {
        fn SetClipboardData(format: u32, memory: HANDLE) -> HANDLE;
    }
    // SAFETY: SetLastError updates this worker thread's last-error value.
    unsafe { SetLastError(WIN32_ERROR(0)) };
    // SAFETY: clipboard is open on this thread; NULL requests delayed rendering.
    let result = unsafe { SetClipboardData(format, HANDLE(std::ptr::null_mut())) };
    if !result.is_invalid() {
        return Ok(());
    }
    // SAFETY: read the error from SetClipboardData on this same thread.
    let error = unsafe { GetLastError() };
    if error.0 == 0 {
        Ok(())
    } else {
        Err(windows::core::Error::from_thread())
    }
}

fn message_loop() {
    let mut message = MSG::default();
    loop {
        // SAFETY: message points to initialized writable storage; this thread
        // owns the message-only window and handles its window procedure.
        let status = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        // SAFETY: message was populated by GetMessageW.
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    match message {
        WM_RENDERFORMAT if wparam.0 == CF_HDROP_VALUE as usize => {
            // 跨线程取数期间不持有 RefCell 借用，且在取数前后核对原生所有者。
            let current = || owns_clipboard() && OWNER.load(Ordering::Acquire) == hwnd.0 as usize;
            let paths = CURRENT_OFFER
                .with(|cell| cell.borrow().clone())
                .filter(|_| current())
                .and_then(|offer| offer.fetch().ok())
                .filter(|_| current());
            if let Some(paths) = paths {
                if let Ok(bytes) = hdrop_bytes(&paths) {
                    // SAFETY: this handler is called in response to WM_RENDERFORMAT.
                    // Per Microsoft documentation, do not open the clipboard here.
                    let _ = unsafe { put_data(CF_HDROP_VALUE, bytes) };
                }
            }
            windows::Win32::Foundation::LRESULT(0)
        }
        WM_DESTROYCLIPBOARD => {
            let _ = OWNER.compare_exchange(hwnd.0 as usize, 0, Ordering::AcqRel, Ordering::Acquire);
            CURRENT_OFFER.with(|cell| *cell.borrow_mut() = None);
            // Ownership was replaced; this provider has nothing left to serve.
            // SAFETY: this posts WM_QUIT to the current message loop thread.
            unsafe { PostQuitMessage(0) };
            windows::Win32::Foundation::LRESULT(0)
        }
        WM_RENDERALLFORMATS => {
            // Process exit/ownership teardown must never start network fetches.
            windows::Win32::Foundation::LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

unsafe fn put_data(format: u32, bytes: Vec<u8>) -> windows::core::Result<()> {
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }?;
    let target = unsafe { GlobalLock(memory) };
    if target.is_null() {
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(memory)) };
        return Err(windows::core::Error::from_thread());
    }
    // SAFETY: GlobalLock returned a valid pointer to at least bytes.len bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), target.cast::<u8>(), bytes.len()) };
    // SAFETY: memory is locked above. GlobalUnlock returning FALSE with a zero
    // last-error is the normal case when the lock count reaches zero.
    // SAFETY: SetLastError updates this worker thread's last-error value.
    unsafe { SetLastError(WIN32_ERROR(0)) };
    let unlock_result = unsafe { GlobalUnlock(memory) };
    // SAFETY: inspect the error from GlobalUnlock on this same thread.
    if unlock_result.is_err() && unsafe { GetLastError() }.0 != 0 {
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(memory)) };
        return Err(windows::core::Error::from_thread());
    }
    unsafe extern "system" {
        fn SetClipboardData(format: u32, memory: HANDLE) -> HANDLE;
    }
    // SAFETY: WM_RENDERFORMAT grants the owner permission to set the data
    // directly; the clipboard takes ownership only when this call succeeds.
    let result = unsafe { SetClipboardData(format, HANDLE(memory.0)) };
    if result.is_invalid() {
        let _ = unsafe { windows::Win32::Foundation::GlobalFree(Some(memory)) };
        Err(windows::core::Error::from_thread())
    } else {
        Ok(())
    }
}

fn hdrop_bytes(paths: &[std::path::PathBuf]) -> Result<Vec<u8>, String> {
    use std::os::windows::ffi::OsStrExt;
    if paths.is_empty() {
        return Err("CF_HDROP 没有路径".to_owned());
    }
    let mut encoded_paths = Vec::with_capacity(paths.len());
    for path in paths {
        let encoded: Vec<u16> = path.as_os_str().encode_wide().collect();
        if encoded.is_empty() || encoded.contains(&0) {
            return Err("CF_HDROP 路径为空或包含 NUL".to_owned());
        }
        encoded_paths.push(encoded);
    }
    dropfiles_bytes(&encoded_paths)
}

fn dropfiles_bytes(paths: &[Vec<u16>]) -> Result<Vec<u8>, String> {
    if paths.is_empty() {
        return Err("CF_HDROP 没有路径".to_owned());
    }
    let mut words = Vec::<u16>::new();
    for path in paths {
        if path.is_empty() || path.contains(&0) {
            return Err("CF_HDROP 路径为空或包含 NUL".to_owned());
        }
        words.extend_from_slice(path);
        words.push(0);
    }
    words.push(0);
    let tail_size = words
        .len()
        .checked_mul(size_of::<u16>())
        .ok_or_else(|| "CF_HDROP 长度溢出".to_owned())?;
    let total = DROPFILES_HEADER_SIZE
        .checked_add(tail_size)
        .ok_or_else(|| "CF_HDROP 长度溢出".to_owned())?;
    let offset =
        u32::try_from(DROPFILES_HEADER_SIZE).map_err(|_| "CF_HDROP 偏移过大".to_owned())?;
    let mut bytes = Vec::with_capacity(total);
    bytes.extend_from_slice(&offset.to_le_bytes());
    bytes.extend_from_slice(&[0; 12]); // POINT, then fNC=false
    bytes.extend_from_slice(&1_i32.to_le_bytes()); // fWide=true
    for word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[test]
    fn encodes_dropfiles_header_and_multiple_wide_paths() {
        let result = super::dropfiles_bytes(&[vec![65, 92, 120], vec![66, 92, 121]]);
        assert!(result.is_ok());
        let bytes = result.unwrap_or_default();
        let offset = bytes
            .get(..4)
            .and_then(|slice| <[u8; 4]>::try_from(slice).ok())
            .unwrap_or([0; 4]);
        assert_eq!(u32::from_le_bytes(offset), 20);
        assert_eq!(bytes.get(4..16), Some(&[0; 12][..]));
        let flags = bytes
            .get(16..20)
            .and_then(|slice| <[u8; 4]>::try_from(slice).ok())
            .unwrap_or([0; 4]);
        assert_eq!(i32::from_le_bytes(flags), 1);
        let units: Vec<u16> = bytes
            .get(20..)
            .unwrap_or_default()
            .chunks_exact(2)
            .map(|pair| {
                let bytes = <[u8; 2]>::try_from(pair).unwrap_or([0; 2]);
                u16::from_le_bytes(bytes)
            })
            .collect();
        assert_eq!(units, [65, 92, 120, 0, 66, 92, 121, 0, 0]);
    }

    #[test]
    fn rejects_empty_or_nul_paths() {
        assert!(super::dropfiles_bytes(&[]).is_err());
        assert!(super::dropfiles_bytes(&[Vec::new()]).is_err());
        assert!(super::dropfiles_bytes(&[vec![65, 0, 66]]).is_err());
    }
}
