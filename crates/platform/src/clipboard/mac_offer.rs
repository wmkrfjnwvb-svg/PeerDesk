//! URL 始终指向本地的小型标记。粘贴板枚举、历史预读及其他应用读取 URL 都不触发 Fetch。
#![allow(unsafe_code)]
use super::{mac_files::Marker, mac_watch};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem, NSPasteboardType,
    NSPasteboardTypeFileURL, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSString};
use peerdesk_net::clipsync::FileOffer;
use std::sync::atomic::{AtomicIsize, Ordering};

pub(crate) const CONCEALED_TYPE: &str = "org.nspasteboard.ConcealedType";

fn file_url_type() -> &'static NSPasteboardType {
    // SAFETY: AppKit 提供的静态文件 URL 格式常量在进程存续期间有效。
    unsafe { NSPasteboardTypeFileURL }
}

static CHANGE: AtomicIsize = AtomicIsize::new(-1);
pub(crate) fn owns_clipboard() -> bool {
    NSPasteboard::generalPasteboard().changeCount() == CHANGE.load(Ordering::Acquire)
}

pub(crate) fn publish(offer: FileOffer) -> Result<u64, String> {
    if offer.count() == 0 {
        return Err("文件剪贴板为空".to_owned());
    }
    let home = std::env::home_dir().ok_or_else(|| "找不到用户文件夹".to_owned())?;
    let marker = Marker::create(&home, &std::env::temp_dir()).map_err(|e| e.to_string())?;
    let url = file_url_string(&marker.source).ok_or_else(|| "无法转换粘贴路径".to_owned())?;
    let item = NSPasteboardItem::new();
    if !item.setString_forType(&NSString::from_str(&url), file_url_type())
        || !item.setString_forType(&NSString::from_str(""), &NSString::from_str(CONCEALED_TYPE))
    {
        return Err("无法登记 Finder 粘贴格式".to_owned());
    }
    let published = mac_watch::start(marker, offer)?;
    let writable: &ProtocolObject<dyn NSPasteboardWriting> = ProtocolObject::from_ref(&*item);
    let object_list = NSArray::from_slice(&[writable]);
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    if !pasteboard.writeObjects(&object_list) {
        return Err("无法发布文件到系统剪贴板".to_owned());
    }
    let change = pasteboard.changeCount();
    CHANGE.store(change, Ordering::Release);
    published
        .send(())
        .map_err(|_| "Finder 监听已关闭".to_owned())?;
    Ok(u64::try_from(change).unwrap_or(0))
}

/// 生成 Finder 接受的 file URL。按文件系统原始字节转义，避免空格、`#`、`?`、`%` 和非 ASCII
/// 路径被误解析成 URL 结构；`/` 保留为路径分隔符。
fn file_url_string(path: &std::path::Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    if !bytes.starts_with(b"/") {
        return None;
    }
    let mut url = String::from("file://");
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            url.push(char::from(byte));
        } else {
            url.push('%');
            url.push(hex(byte >> 4));
            url.push(hex(byte & 0x0f));
        }
    }
    Some(url)
}

fn hex(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0' + nibble),
        _ => char::from(b'A' + nibble - 10),
    }
}

#[cfg(test)]
mod tests {
    use super::file_url_string;
    use std::path::Path;

    #[test]
    fn file_url_escapes_url_reserved_and_utf8_bytes() {
        assert_eq!(
            file_url_string(Path::new("/tmp/a b#c?d%é")),
            Some("file:///tmp/a%20b%23c%3Fd%25%C3%A9".to_owned())
        );
    }

    #[test]
    fn file_url_requires_absolute_path() {
        assert_eq!(file_url_string(Path::new("relative/file")), None);
    }
}
