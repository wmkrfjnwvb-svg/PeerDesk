//! FSEvents 只在一份有效的文件复制期间运行。先按随机文件名过滤，其他路径既不保存也不上报。
//! 专用线程拥有 stream 和 RunLoop，结束时先停止回调，再释放上下文。
#![allow(unsafe_code)]
use super::mac_files::Marker;
use peerdesk_net::clipsync::FileOffer;
use std::collections::BTreeSet;
use std::ffi::{c_char, c_void, CStr, CString, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::mpsc::{self, SyncSender};

type Ref = *const c_void;
type Stream = *mut c_void;
type Callback = unsafe extern "C" fn(Ref, *mut c_void, usize, *mut c_void, *const u32, *const u64);

#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: Ref,
    release: Ref,
    description: Ref,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: Ref;
    fn CFStringCreateWithFileSystemRepresentation(allocator: Ref, path: *const c_char) -> Ref;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, callbacks: Ref) -> Ref;
    fn CFRelease(value: Ref);
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopRunInMode(mode: Ref, seconds: f64, once: u8) -> i32;
}
#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        allocator: Ref,
        callback: Callback,
        context: *mut Context,
        paths: Ref,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> Stream;
    fn FSEventStreamScheduleWithRunLoop(stream: Stream, run_loop: Ref, mode: Ref);
    fn FSEventStreamStart(stream: Stream) -> u8;
    fn FSEventStreamStop(stream: Stream);
    fn FSEventStreamInvalidate(stream: Stream);
    fn FSEventStreamRelease(stream: Stream);
}

struct Events {
    name: OsString,
    matches: BTreeSet<PathBuf>,
}

unsafe extern "C" fn collect(
    _: Ref,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    _: *const u64,
) {
    if paths.is_null() || flags.is_null() || info.is_null() {
        return;
    }
    // SAFETY: 未设置 UseCFTypes。FSEvents 为回调提供 count 个以 NUL 结尾的路径与对应标志。
    // 上下文由本线程的同步 RunLoop 独占，回调不进入嵌套事件循环。
    unsafe {
        let events = &mut *info.cast::<Events>();
        for index in 0..count {
            const CREATED_RENAMED_OR_MODIFIED: u32 = 0x100 | 0x800 | 0x1000;
            if *flags.add(index) & CREATED_RENAMED_OR_MODIFIED == 0 {
                continue;
            }
            let entry = *paths.cast::<*const c_char>().add(index);
            if entry.is_null() {
                continue;
            }
            let path = Path::new(OsStr::from_bytes(CStr::from_ptr(entry).to_bytes()));
            if path.file_name() == Some(events.name.as_os_str()) && events.matches.len() < 64 {
                events.matches.insert(path.to_owned());
            }
        }
    }
}

struct Watch {
    stream: Stream,
    paths: Ref,
    home: Ref,
    events: Box<Events>,
}
impl Watch {
    fn open(marker: &Marker) -> Option<Self> {
        let mut events = Box::new(Events {
            name: marker.source.file_name()?.to_owned(),
            matches: BTreeSet::new(),
        });
        let home_path = CString::new(marker.home.as_os_str().as_bytes()).ok()?;
        let mut context = Context {
            version: 0,
            info: ptr::from_mut(events.as_mut()).cast(),
            retain: ptr::null(),
            release: ptr::null(),
            description: ptr::null(),
        };
        // SAFETY: CF 数组不获取元素所有权，字符串和数组都保留至流结束。FSEvents 复制
        // Context，info 指向堆上地址稳定的 Events，在 Drop 停止 stream 后才释放。
        unsafe {
            let home = CFStringCreateWithFileSystemRepresentation(ptr::null(), home_path.as_ptr());
            if home.is_null() {
                return None;
            }
            let paths = CFArrayCreate(ptr::null(), &home, 1, ptr::null());
            if paths.is_null() {
                CFRelease(home);
                return None;
            }
            const NO_DEFER_FILE_EVENTS: u32 = 0x02 | 0x10;
            let stream = FSEventStreamCreate(
                ptr::null(),
                collect,
                &mut context,
                paths,
                u64::MAX,
                0.1,
                NO_DEFER_FILE_EVENTS,
            );
            if stream.is_null() {
                CFRelease(paths);
                CFRelease(home);
                return None;
            }
            FSEventStreamScheduleWithRunLoop(stream, CFRunLoopGetCurrent(), kCFRunLoopDefaultMode);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                CFRelease(paths);
                CFRelease(home);
                return None;
            }
            Some(Self {
                stream,
                paths,
                home,
                events,
            })
        }
    }

    fn next(&mut self) -> BTreeSet<PathBuf> {
        // SAFETY: 在创建、调度 stream 的同一线程驱动。调用期间不借用 Events 内部数据。
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.25, 1);
        }
        std::mem::take(&mut self.events.matches)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: 仅对成功启动的流执行一次，释放顺序与创建相反。
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            CFRelease(self.paths);
            CFRelease(self.home);
        }
    }
}

/// 先启动监听再发布 URL。发布失败时丢弃返回的发送端，观察者随即退出。
pub(super) fn start(marker: Marker, offer: FileOffer) -> Result<SyncSender<()>, String> {
    let (ready, waiting) = mpsc::sync_channel(1);
    let (published, begin) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("peerdesk-finder".into())
        .spawn(move || {
            let Some(mut watch) = Watch::open(&marker) else {
                return;
            };
            if ready.send(()).is_err() || begin.recv().is_err() {
                return;
            }
            while offer.current() {
                for path in watch.next() {
                    if marker
                        .paste(&path, || offer.current(), || offer.fetch())
                        .is_err()
                    {
                        peerdesk_net::note!(
                            warn,
                            "Finder 文件粘贴未完成，请检查写入权限、磁盘空间或通过文件管理重试"
                        );
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    waiting
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|_| "无法监听 Finder 粘贴目标，请使用文件管理".to_owned())?;
    Ok(published)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, Instant};

    // 使用真实 FSEvents 和独立的临时目录，不读取测试机的剪贴板或用户目录。
    #[test]
    fn file_url_preview_does_not_transfer_until_a_marker_copy_lands() -> std::io::Result<()> {
        let parent = std::env::temp_dir().canonicalize()?;
        let sandbox = parent.join(format!("peerdesk-fsevents-{}", std::process::id()));
        fs::create_dir(&sandbox)?;
        let marker = Marker::create(&sandbox, &parent)?;
        let mut watch = Watch::open(&marker).expect("无法启动临时目录观察");
        let _ = fs::read(&marker.source)?;
        fs::write(sandbox.join("not-the-marker"), b"unrelated")?;
        assert!(watch.next().is_empty());
        let target = sandbox.join(marker.source.file_name().unwrap());
        fs::copy(&marker.source, &target)?;
        let start = Instant::now();
        loop {
            if watch.next().contains(&target) {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "未收到标记文件到达事件"
            );
        }
        drop(watch);
        fs::remove_dir_all(sandbox)
    }
}
