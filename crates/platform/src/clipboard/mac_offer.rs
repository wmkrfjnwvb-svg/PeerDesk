//! 把远端文件限在当前 Mac，文件 URL 由本地读取方按需索取。
#![allow(unsafe_code)]

use super::mac_files::MacFiles;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem, NSPasteboardItemDataProvider,
    NSPasteboardType, NSPasteboardTypeFileURL, NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString};
use peerdesk_net::clipsync::FileOffer;

pub(crate) const CONCEALED_TYPE: &str = "org.nspasteboard.ConcealedType";

fn file_url_type() -> &'static NSPasteboardType {
    // SAFETY: AppKit 提供的静态文件 URL 格式常量在进程存续期间有效。
    unsafe { NSPasteboardTypeFileURL }
}

static CHANGE: AtomicIsize = AtomicIsize::new(-1);
pub(crate) fn owns_clipboard() -> bool {
    NSPasteboard::generalPasteboard().changeCount() == CHANGE.load(Ordering::Acquire)
}

struct OfferState {
    offer: FileOffer,
    files: MacFiles,
}

struct ProviderIvars {
    state: Arc<OfferState>,
    index: usize,
}

define_class!(
    // SAFETY: NSObject 没有额外子类化要求；实例变量在对象释放时随对象一并释放。
    #[unsafe(super(NSObject))]
    #[name = "PeerDeskFileOfferProvider"]
    #[ivars = ProviderIvars]
    struct FileProvider;

    unsafe impl NSObjectProtocol for FileProvider {}

    unsafe impl NSPasteboardItemDataProvider for FileProvider {
        #[unsafe(method(pasteboard:item:provideDataForType:))]
        fn provide_data(
            &self,
            pasteboard: Option<&NSPasteboard>,
            item: &NSPasteboardItem,
            data_type: &NSPasteboardType,
        ) {
            if data_type != file_url_type() {
                return;
            }
            let ivars = self.ivars();
            if !ivars.state.offer.current() {
                return;
            }
            let current = || {
                pasteboard.map_or_else(
                    || NSPasteboard::generalPasteboard().changeCount(),
                    NSPasteboard::changeCount,
                )
            };
            let Some(path) = ivars
                .state
                .files
                .path(ivars.index, current, || ivars.state.offer.fetch())
            else {
                return;
            };
            if !ivars.state.offer.current() {
                return;
            }
            let Some(url) = file_url_string(path) else {
                return;
            };
            let value = NSString::from_str(&url);
            let _ = item.setString_forType(&value, data_type);
        }
    }
);

impl FileProvider {
    fn new(state: Arc<OfferState>, index: usize) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ProviderIvars { state, index });
        // SAFETY: 调用 NSObject 的 init 初始化新建的 Objective-C 对象。
        unsafe { msg_send![super(this), init] }
    }
}

/// 发布惰性文件项；路径只在系统实际读取 public.file-url 时通过 offer.fetch() 获取。
pub(crate) fn publish(offer: FileOffer) -> Result<(), String> {
    let count = offer.count();
    if count == 0 {
        return Err("文件剪贴板为空".to_owned());
    }
    let state = Arc::new(OfferState {
        offer,
        files: MacFiles::default(),
    });
    let type_list = NSArray::from_slice(&[file_url_type()]);
    let mut items: Vec<Retained<NSPasteboardItem>> = Vec::new();
    items
        .try_reserve_exact(count)
        .map_err(|error| format!("无法为文件剪贴板分配项目：{error}"))?;
    // 本机的剪贴板历史和其他 PeerDesk 会话仅查格式就能跳过这些临时远端项。
    let hidden = NSString::from_str(CONCEALED_TYPE);
    let empty = NSString::from_str("");
    for index in 0..count {
        let item = NSPasteboardItem::new();
        let provider = FileProvider::new(Arc::clone(&state), index);
        let provider = ProtocolObject::from_ref(&*provider);
        if !item.setDataProvider_forTypes(provider, &type_list) {
            return Err("无法注册 Finder 文件剪贴板数据提供器".to_owned());
        }
        if !item.setString_forType(&empty, &hidden) {
            return Err("无法标记文件剪贴板为私密内容".to_owned());
        }
        items.push(item);
    }

    let writable: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    let object_list = NSArray::from_slice(&writable);
    let pasteboard = NSPasteboard::generalPasteboard();
    // 否则通用剪贴板可能为另一台设备预取 public.file-url，触发跨端传输。
    pasteboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    if !pasteboard.writeObjects(&object_list) {
        return Err("无法发布文件到系统剪贴板".to_owned());
    }
    let change = pasteboard.changeCount();
    state.files.published(change)?;
    CHANGE.store(change, Ordering::Release);
    Ok(())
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
