#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::clipboard::{pack_files, PackedFile};
use peerdesk_core::crypto::Policy;
use peerdesk_net::clipsync::{self, ClipNote, SystemClipboard};
use peerdesk_net::side::SideGate;
use peerdesk_net::stream::{read_kind, write_kind, StreamKind};
use peerdesk_net::{Identity, Node};

#[derive(Debug, Clone, Default)]
struct Board {
    text: Option<String>,
    image: Option<(usize, usize, Vec<u8>)>,
    files: Vec<PathBuf>,
}

impl ClipboardReader for Board {
    fn text(&mut self) -> Result<String, arboard::Error> {
        self.text.clone().ok_or(arboard::Error::ContentNotAvailable)
    }

    fn image(&mut self) -> Result<arboard::ImageData<'static>, arboard::Error> {
        self.image
            .as_ref()
            .map(|(width, height, rgba)| arboard::ImageData {
                width: *width,
                height: *height,
                bytes: rgba.clone().into(),
            })
            .ok_or(arboard::Error::ContentNotAvailable)
    }

    fn files(&mut self) -> Result<Vec<PathBuf>, arboard::Error> {
        Ok(self.files.clone())
    }
}

fn completes_without_recursive_lock(board: Board) {
    let (tx, rx) = std::sync::mpsc::channel();
    // 旧实现会卡在第二次加锁；普通线程配合超时避免测试本身永久挂起。
    let worker = std::thread::spawn(move || {
        let clip = PollClipboard::new(board);
        let count = clip.change_count();
        tx.send(count).unwrap();
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(500)).is_ok(),
        "没有文本格式时变化检测递归加锁，未返回"
    );
    worker.join().unwrap();
}

#[test]
fn empty_clipboard_does_not_recursively_lock() {
    completes_without_recursive_lock(Board::default());
}

#[test]
fn image_only_clipboard_does_not_recursively_lock() {
    completes_without_recursive_lock(Board {
        image: Some((1, 1, vec![3, 2, 1, 255])),
        ..Board::default()
    });
}

#[test]
fn files_only_clipboard_does_not_recursively_lock() {
    completes_without_recursive_lock(Board {
        files: vec![PathBuf::from("模拟文件")],
        ..Board::default()
    });
}

#[test]
fn file_list_changes_even_when_text_and_image_do_not() {
    let clip = PollClipboard::new(Board {
        text: Some("相同附带文本".into()),
        files: vec![PathBuf::from("文件A")],
        ..Board::default()
    });
    let first = clip.change_count();
    assert_eq!(clip.change_count(), first);
    clip.board().files = vec![PathBuf::from("文件B")];
    assert_ne!(clip.change_count(), first, "文件列表变化必须触发同步");
}

#[test]
fn complete_image_changes_are_detected() {
    let clip = PollClipboard::new(Board {
        image: Some((32, 33, vec![1; 32 * 33 * 4])),
        ..Board::default()
    });
    // 使用独立线程，以便旧实现的锁错误有界失败。
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let before = clip.change_count();
        if let Some((_, _, bytes)) = clip.board().image.as_mut() {
            if let Some(last) = bytes.last_mut() {
                *last = 2;
            }
        }
        let _ = tx.send((before, clip.change_count()));
    });
    let (before, after) = rx.recv_timeout(Duration::from_millis(500)).unwrap();
    worker.join().unwrap();
    assert_ne!(before, after, "图片开头4096字节相同，尾部变化也必须同步");
}

#[derive(Debug)]
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "peerdesk-clip-poll-{}-{serial}-{tag}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let file = self.0.join(name);
        std::fs::write(&file, bytes).unwrap();
        file
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reader_prioritizes_files_over_text_and_image() {
    let dir = TempDir::new("priority");
    let file = dir.file("示例.txt", b"file payload");
    let clip = PollClipboard::new(Board {
        text: Some("附带文件名".into()),
        image: Some((1, 1, vec![0; 4])),
        files: vec![file.clone()],
    });
    assert_eq!(clip.read(), None, "普通读取不能隐式读取文件或附带文字");
    assert_eq!(clip.sample(), Sample::Paths(vec![file]));
}

/// 模拟系统端的格式选择、变化检测和文字图片读写。独立文件会话另见 virtual_paste。
#[derive(Debug)]
struct SimClipboard {
    poll: PollClipboard<Board>,
    received: Mutex<Option<Clip>>,
    occupied: std::sync::atomic::AtomicBool,
    sampled: std::sync::atomic::AtomicBool,
    unsupported: tokio::sync::Notify,
    dir: TempDir,
}

impl SimClipboard {
    fn new(tag: &str) -> Self {
        Self {
            poll: PollClipboard::new(Board::default()),
            received: Mutex::new(None),
            occupied: std::sync::atomic::AtomicBool::new(false),
            sampled: std::sync::atomic::AtomicBool::new(false),
            unsupported: tokio::sync::Notify::new(),
            dir: TempDir::new(tag),
        }
    }

    fn copy_text(&self, text: &str) {
        *self.poll.board() = Board {
            text: Some(text.into()),
            ..Board::default()
        };
    }

    fn copy_file(&self, file: PathBuf) {
        *self.poll.board() = Board {
            files: vec![file],
            ..Board::default()
        };
    }
}

impl SystemClipboard for SimClipboard {
    fn change_count(&self) -> u64 {
        let count = self.poll.change_count();
        self.sampled
            .store(true, std::sync::atomic::Ordering::Relaxed);
        count
    }

    fn read(&self) -> Option<Copied> {
        self.poll.read()
    }

    fn sample(&self) -> Sample {
        if self
            .occupied
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            return Sample::Occupied;
        }
        self.poll.sample()
    }

    fn note(&self, note: ClipNote) {
        if note == ClipNote::FilesUnsupported {
            self.unsupported.notify_one();
        }
    }

    fn write(&self, content: &Clip) -> Result<u64, String> {
        let prepare = || Content::decode(content);
        let version = self.poll.write(prepare, |board, value| {
            *board = Board::default();
            match value {
                Content::Text(text) => board.text = Some(text),
                Content::Image(image) => {
                    board.image = Some((image.width, image.height, image.bytes.into_owned()))
                }
                Content::Files(_) => panic!("不应写入整包文件"),
            }
            Ok(())
        })?;
        *self.received.lock().unwrap() = Some(content.clone());
        Ok(version)
    }
}

#[test]
fn even_a_well_formed_file_package_cannot_be_written_as_clipboard_content() {
    let board = SimClipboard::new("reject-files");
    board.copy_text("保留本地文字");
    let before = board.change_count();
    let package = Clip {
        kind: ClipKind::Files,
        data: pack_files(&[PackedFile {
            path: "folder/report.txt".into(),
            data: b"file payload".to_vec(),
        }])
        .unwrap(),
    };
    assert!(board.write(&package).is_err());
    assert_eq!(board.change_count(), before);
    assert_eq!(board.read(), Some(Copied::Clip(Clip::text("保留本地文字"))));
    assert!(board.received.lock().unwrap().is_none());
}

#[test]
fn write_version_identifies_only_the_applied_content() {
    let board = SimClipboard::new("version");
    board.copy_text("原文");
    let before = board.change_count();
    let write = board.write(&Clip::text("远端")).unwrap();
    assert_ne!(before, write);
    assert_eq!(write, board.change_count());
    board.copy_text("原文");
    assert_ne!(board.change_count(), write);

    let version = board.change_count();
    let failed = board.poll.write(
        || Ok(Content::Text("未写入".into())),
        |_, _| Err("占用".into()),
    );
    assert!(failed.is_err());
    assert_eq!(board.change_count(), version, "失败不能提前推进序号");
    for kind in [ClipKind::Text, ClipKind::Png, ClipKind::Files] {
        assert!(board
            .write(&Clip {
                kind,
                data: vec![0xff]
            })
            .is_err());
        assert_eq!(board.change_count(), version, "格式无效时不能推进序号");
    }

    let image = Clip {
        kind: ClipKind::Png,
        data: rgba_to_png(1, 1, &[10, 30, 90, 255]).unwrap(),
    };
    assert_eq!(
        board.write(&image).unwrap(),
        board.change_count(),
        "图片不能反弹"
    );
}

#[test]
fn write_version_does_not_read_an_interleaved_copy() {
    let board = SimClipboard::new("interleaved");
    board.copy_text("原文");
    let before = board.change_count();
    let written = board
        .poll
        .write(
            || Ok(Content::Files(vec!["回传.txt".into()])),
            |current, _| {
                // 模拟文件已由应用读取，且在系统写入动作返回前再次复制了原文。
                current.text = Some("原文".into());
                Ok(())
            },
        )
        .unwrap();
    assert_ne!(before, written);
    assert_ne!(written, board.change_count());
    assert_eq!(board.read(), Some(Copied::Clip(Clip::text("原文"))));
}

async fn receives(clip: &SimClipboard, want: &Clip, limit: Duration) {
    let started = Instant::now();
    loop {
        if clip.received.lock().unwrap().as_ref() == Some(want) {
            assert_eq!(
                clip.read(),
                Some(Copied::Clip(want.clone())),
                "系统端必须可以实际读回"
            );
            return;
        }
        assert!(started.elapsed() < limit, "剪贴板内容未在门槛内到达");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn text_and_images_sync_both_ways_without_allowing_file_push_over_quic() {
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let (host_link, ctrl_link) = (Arc::new(h.unwrap().unwrap()), Arc::new(c.unwrap()));
    let (mut ctrl_send, ctrl_recv) = ctrl_link.open_stream().await.unwrap();
    write_kind(&mut ctrl_send, StreamKind::Clipboard)
        .await
        .unwrap();
    let (host_send, mut host_recv) = host_link.accept_stream().await.unwrap();
    assert_eq!(
        read_kind(&mut host_recv).await.unwrap(),
        StreamKind::Clipboard
    );
    let host = Arc::new(SimClipboard::new("linux"));
    let ctrl = Arc::new(SimClipboard::new("desktop"));
    assert_eq!(host.read(), None, "Linux 端以空剪贴板启动");
    assert_eq!(ctrl.read(), None, "控制端以空剪贴板启动");
    let linux_empty_count = host.poll.change_count();
    let host_task = tokio::spawn(clipsync::run(
        host_send,
        host_recv,
        host.clone(),
        peerdesk_core::clipboard::Limits::DEFAULT,
        false,
        SideGate::new(host_link.clone(), None),
    ));
    let ctrl_task = tokio::spawn(clipsync::run(
        ctrl_send,
        ctrl_recv,
        ctrl.clone(),
        peerdesk_core::clipboard::Limits::DEFAULT,
        false,
        SideGate::new(ctrl_link.clone(), None),
    ));
    let setup = Instant::now();
    while !host.sampled.load(std::sync::atomic::Ordering::Relaxed)
        || !ctrl.sampled.load(std::sync::atomic::Ordering::Relaxed)
    {
        assert!(
            setup.elapsed() < Duration::from_secs(5),
            "模拟端未完成初始采样"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        !host_task.is_finished() && !ctrl_task.is_finished(),
        "初始空剪贴板采样后双向同步任务仍应活跃"
    );
    assert_eq!(
        host.change_count(),
        linux_empty_count,
        "空剪贴板采样不应合成剪贴板变化"
    );

    ctrl.copy_text("桌面到Linux的文字");
    receives(
        &host,
        &Clip::text("桌面到Linux的文字"),
        Duration::from_millis(300),
    )
    .await;
    host.copy_text("Linux到桌面的文字");
    receives(
        &ctrl,
        &Clip::text("Linux到桌面的文字"),
        Duration::from_millis(300),
    )
    .await;

    // Windows 的序号先变，其他程序仍然占着剪贴板。首次读取失败后没有第二次复制。
    for (source, target, pixels) in [
        (&ctrl, &host, [18, 103, 232, 255]),
        (&host, &ctrl, [85, 77, 12, 127]),
    ] {
        let rgba = pixels.repeat(120 * 80);
        let png = Clip {
            kind: ClipKind::Png,
            data: rgba_to_png(120, 80, &rgba).unwrap(),
        };
        source
            .occupied
            .store(true, std::sync::atomic::Ordering::Relaxed);
        *source.poll.board() = Board {
            image: Some((120, 80, rgba.clone())),
            ..Board::default()
        };
        receives(target, &png, Duration::from_millis(500)).await;
        assert_eq!(target.poll.board().image.as_ref().unwrap().2, rgba);
    }

    // 本条流只允许文字和图片。两端必须识别文件格式，不能为了降级而打包文件或同步附带文字。
    for (source, target, name) in [
        (&ctrl, &host, "来源A.txt"),
        (&host, &ctrl, "来源B.txt"),
        (&host, &ctrl, "来源C.txt"),
    ] {
        let previous = target.change_count();
        source.copy_file(source.dir.file(name, b"file payload"));
        tokio::time::timeout(Duration::from_secs(2), source.unsupported.notified())
            .await
            .unwrap();
        assert_eq!(source.read(), None);
        assert_eq!(target.change_count(), previous);
    }
    host.copy_text("文件被拒绝后仍可继续复制");
    receives(
        &ctrl,
        &Clip::text("文件被拒绝后仍可继续复制"),
        Duration::from_millis(300),
    )
    .await;

    host_task.abort();
    ctrl_task.abort();
    let _ = host_task.await;
    let _ = ctrl_task.await;
    host_link.close("test finished");
    ctrl_link.close("test finished");
}

#[test]
fn empty_and_text_formats_match_the_reader_priority() {
    let clip = PollClipboard::new(Board::default());
    let empty = clip.change_count();
    assert_eq!(clip.read(), None);
    clip.board().text = Some(String::new());
    assert_eq!(clip.change_count(), empty, "空文字与没有内容等价");
    assert_eq!(clip.read(), None);
    *clip.board() = Board {
        text: Some("可读文字".into()),
        image: Some((1, 1, vec![4, 3, 2, 255])),
        ..Board::default()
    };
    assert_ne!(clip.change_count(), empty);
    assert_eq!(clip.read(), Some(Copied::Clip(Clip::text("可读文字"))));
}

#[test]
fn image_reader_encodes_pixels_and_rejects_invalid_formats() {
    let rgba = vec![5, 4, 3, 255];
    let clip = PollClipboard::new(Board {
        image: Some((1, 1, rgba.clone())),
        ..Board::default()
    });
    let Some(Copied::Clip(image)) = clip.read() else {
        panic!("应读出PNG图片")
    };
    assert_eq!(image.kind, ClipKind::Png);
    assert_eq!(
        super::super::png_to_rgba(&image.data).unwrap(),
        (1, 1, rgba)
    );
    clip.board().image = Some((1, 1, vec![0; 3]));
    assert_eq!(clip.read(), None, "像素数与尺寸不一致时不发送");
}

#[cfg(target_pointer_width = "64")]
#[test]
fn image_reader_rejects_dimensions_outside_the_wire_format() {
    let too_large = usize::try_from(u64::from(u32::MAX) + 1).unwrap();
    let clip = PollClipboard::new(Board {
        image: Some((too_large, 1, Vec::new())),
        ..Board::default()
    });
    assert_eq!(clip.read(), None);
    clip.board().image = Some((1, too_large, Vec::new()));
    assert_eq!(clip.read(), None);
}

#[test]
fn large_missing_and_nested_files_are_only_sampled_as_paths() {
    let dir = TempDir::new("metadata");
    let path = dir.file("大文件.bin", b"");
    let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(20 * 1024 * 1024 + 1).unwrap();
    let folder = dir.0.join("folder");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("nested.txt"), b"nested").unwrap();
    let paths = vec![path, folder, dir.0.join("missing.txt")];
    let clip = PollClipboard::new(Board {
        files: paths.clone(),
        ..Board::default()
    });
    let version = clip.change_count();
    assert_eq!(clip.read(), None);
    assert_eq!(clip.sample(), Sample::Paths(paths.clone()));
    file.set_len(0).unwrap();
    std::fs::remove_file(dir.0.join("folder/nested.txt")).unwrap();
    assert_eq!(clip.change_count(), version);
    assert_eq!(clip.read(), None);
    assert_eq!(clip.sample(), Sample::Paths(paths));
}

#[test]
fn changing_attached_text_does_not_replace_the_selected_file_format() {
    let clip = PollClipboard::new(Board {
        text: Some("附带文字A".into()),
        files: vec![PathBuf::from("选择的文件")],
        ..Board::default()
    });
    let file_count = clip.change_count();
    clip.board().text = Some("附带文字B".into());
    assert_eq!(clip.change_count(), file_count);
    clip.board().files.clear();
    assert_ne!(
        clip.change_count(),
        file_count,
        "撤销文件格式后使用文字格式"
    );
}

#[test]
fn poisoned_reader_and_counter_locks_can_recover() {
    let clip = Arc::new(PollClipboard::new(Board::default()));
    let board = Arc::clone(&clip);
    assert!(std::thread::spawn(move || {
        let _guard = board.board();
        panic!("模拟读取端线程意外退出");
    })
    .join()
    .is_err());
    let hashed = Arc::clone(&clip);
    assert!(std::thread::spawn(move || {
        let _guard = hashed.hashed.lock().unwrap();
        panic!("模拟检测线程意外退出");
    })
    .join()
    .is_err());
    assert_eq!(clip.change_count(), clip.change_count());
    assert_eq!(clip.read(), None);
}

#[test]
fn busy_is_not_empty_and_file_selection_never_opens_the_file() {
    struct Busy;
    impl ClipboardReader for Busy {
        fn files(&mut self) -> Result<Vec<PathBuf>, arboard::Error> {
            Err(arboard::Error::ClipboardOccupied)
        }
        fn text(&mut self) -> Result<String, arboard::Error> {
            panic!("a busy file check must not fall through to text")
        }
        fn image(&mut self) -> Result<arboard::ImageData<'static>, arboard::Error> {
            panic!("busy")
        }
    }
    let busy = PollClipboard::new(Busy);
    assert_eq!(busy.sample(), Sample::Occupied);
    assert_eq!(busy.change_count(), 0);
    let empty = PollClipboard::new(Board::default());
    assert_eq!(empty.sample(), Sample::Read(None));
    let paths = vec![PathBuf::from("not-on-disk")];
    empty.board().files = paths.clone();
    assert_eq!(empty.sample(), Sample::Paths(paths));
}
