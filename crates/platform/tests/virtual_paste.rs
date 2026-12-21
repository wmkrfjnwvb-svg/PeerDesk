//! 实际 QUIC、文件管理与本机文件系统。模拟桌面应用先列格式、稍后才索取文件。
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#[path = "../../net/tests/support/clipboard.rs"]
mod clipboard_fixture;

use clipboard_fixture::Files;
use peerdesk_core::auth::Auth;
use peerdesk_core::clipboard::Clip;
use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::clipsync::{
    ClipNote, ClipboardHandle, Copied, FileOffer, FileTransfer, SystemClipboard,
};
use peerdesk_net::controller::{self, ControllerOptions};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::{Identity, Node};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::{mpsc, Notify};

#[derive(Default)]
struct Board {
    version: AtomicU64,
    polls: AtomicU64,
    polling: Notify,
    reads: AtomicU64,
    unsupported: Notify,
    cancel: AtomicBool,
    fail: AtomicBool,
    paths: Mutex<Vec<PathBuf>>,
    offered: Mutex<Option<FileOffer>>,
    tasks: Mutex<Vec<FileTransfer>>,
}
impl Board {
    fn copy(&self, paths: Vec<PathBuf>) {
        self.offered.lock().unwrap().take();
        *self.paths.lock().unwrap() = paths;
        self.version.fetch_add(1, Ordering::SeqCst);
    }
    async fn offer(&self) -> FileOffer {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if let Some(o) = self.offered.lock().unwrap().take() {
                    return o;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("系统没有收到文件格式")
    }
}
impl SystemClipboard for Board {
    fn change_count(&self) -> u64 {
        let version = self.version.load(Ordering::SeqCst);
        if self.polls.fetch_add(1, Ordering::SeqCst) == 1 {
            self.polling.notify_one();
        }
        version
    }
    fn file_paths(&self) -> Vec<PathBuf> {
        self.paths.lock().unwrap().clone()
    }
    fn read(&self) -> Option<Copied> {
        None
    }
    fn validate_files(&self, paths: &[PathBuf]) -> bool {
        self.reads.fetch_add(1, Ordering::SeqCst);
        !self.fail.swap(false, Ordering::SeqCst) && paths == self.file_paths()
    }
    fn publish(&self, offer: FileOffer) -> Result<u64, String> {
        self.paths.lock().unwrap().clear();
        let mut slot = self.offered.lock().unwrap();
        *slot = Some(offer);
        Ok(self.version.fetch_add(1, Ordering::SeqCst) + 1)
    }
    fn write(&self, _: &Clip) -> Result<u64, String> {
        panic!("按需文件不能覆盖原生剪贴板")
    }
    fn note(&self, n: ClipNote) {
        if let ClipNote::Transfer(task) = n {
            if self.cancel.swap(false, Ordering::SeqCst) {
                task.cancel();
            }
            self.tasks.lock().unwrap().push(task);
        } else if n == ClipNote::FilesUnsupported {
            self.unsupported.notify_one();
        } else {
            panic!("复制文件不该提示超限：{n:?}");
        }
    }
}
struct NoInput;
impl InputSink for NoInput {
    fn inject(&mut self, _: &peerdesk_core::input::InputEvent) {}
}
fn session(id: &Identity) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::CLIPBOARD
            .with(Caps::CLIPBOARD_FILES)
            .with(Caps::CLIPBOARD_PULL)
            .with(Caps::H264)
            .with(Caps::TRANSPORT_CC)
            .with(Caps::FILE_BROWSE)
            .with(Caps::FILE_CONFLICT)
            .with(Caps::FILE_DIRS),
        policy: Policy::recommended(),
        auth: Auth::Open,
        binding: Vec::new(),
    }
}
fn remove_staging_dir(path: &Path) {
    let parent = path.parent().unwrap();
    assert_eq!(parent.parent(), Some(std::env::temp_dir().as_path()));
    assert!(parent
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("PeerDesk-paste-"));
    std::fs::remove_dir_all(parent).unwrap();
}
async fn fetch(offer: FileOffer) -> Result<Vec<PathBuf>, String> {
    tokio::time::timeout(
        Duration::from_secs(15),
        tokio::task::spawn_blocking(move || offer.fetch()),
    )
    .await
    .unwrap()
    .unwrap()
}
async fn with_connections<F: std::future::Future<Output = ()>>(
    h: Arc<dyn SystemClipboard>,
    c: Arc<Board>,
    allow_files: bool,
    count: usize,
    script: impl FnOnce(Files) -> F,
) {
    let host_id = Identity::generate().unwrap();
    let ctrl_id = Identity::generate().unwrap();
    let policy = Policy::recommended();
    let any = ([127, 0, 0, 1], 0).into();
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let (client, server) = tokio::join!(
        ctrl_node.connect(host_node.local_addr().unwrap(), Some(&pin)),
        host_node.accept()
    );
    let mut opts = HostOptions::new(session(&host_id), 30, std::env::temp_dir());
    opts.permissions.files = allow_files;
    opts.clipboard = Some(ClipboardHandle(h.clone()));
    let host_task = tokio::spawn(host::serve(
        server.unwrap().unwrap(),
        opts,
        Box::new(DemoDesktop::new(320, 180, 1)),
        Box::new(NoInput),
    ));
    let (_tx, rx) = mpsc::channel(4);
    let files = Files::new(&host_id, &ctrl_id);
    let established = Arc::new(Notify::new());
    let ready = established.clone();
    let ctrl_task = tokio::spawn(controller::run(
        client.unwrap(),
        ControllerOptions {
            session: session(&ctrl_id),
            deadline_us: 200_000,
            clipboard: Some(files.wrap(ClipboardHandle(c.clone()))),
            decoder: None,
            record: None,
            duration: None,
            on_established: Some(controller::EstablishedHook(Arc::new(move |_, _| {
                ready.notify_one();
            }))),
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    ));
    // 第一次读取保存本地基线，收到被控端取完基线后发的票据才会轮询第二次。
    tokio::time::timeout(Duration::from_secs(5), async {
        established.notified().await;
        c.polling.notified().await;
    })
    .await
    .expect("画面或剪贴板双端基线未就绪");
    assert_eq!((files.requests(), files.connections()), (0, 0));
    assert!(files.link().is_none());
    script(files.clone()).await;
    assert_eq!((files.requests(), files.connections()), (count, count));
    assert!(
        !ctrl_task.is_finished() && !host_task.is_finished(),
        "文件通道不应结束画面会话"
    );
    ctrl_task.abort();
    host_task.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn only_pasting_transfers_files_in_both_directions() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_connections(h.clone(), c.clone(), true, 1, |files| async move {
        let root = std::env::temp_dir().join(format!("pd-paste-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let a = root.join("第一项.txt");
        let b = root.join("b.bin");
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, vec![7; 2_100_000]).unwrap();
        h.copy(vec![a.clone(), b.clone()]);
        let discarded = c.offer().await;
        assert_eq!(discarded.count(), 2);
        assert!(c.tasks.lock().unwrap().is_empty());
        let first = files.link().unwrap();
        let listing = peerdesk_net::browse::request(&first, &peerdesk_core::browse::Request::List { path: root.display().to_string() }).await.unwrap();
        assert!(matches!(listing, peerdesk_core::browse::Reply::List {entries, ..} if entries.len() == 2));
        h.copy(vec![a.clone()]);
        let current = c.offer().await;
        assert!(fetch(discarded).await.is_err());
        assert_eq!(h.reads.load(Ordering::SeqCst), 0);
        // 文件管理器可以同时索取多个格式，随后再次读取。都必须命中同一份结果。
        let (one, duplicate) = tokio::join!(fetch(current.clone()), fetch(current.clone()));
        let one = one.unwrap();
        assert_eq!(duplicate.unwrap(), one);
        assert_eq!(std::fs::read(&one[0]).unwrap(), b"one");
        assert_eq!(fetch(current).await.unwrap(), one);
        assert_eq!(h.reads.load(Ordering::SeqCst), 1);
        assert_eq!(c.tasks.lock().unwrap().len(), 1);
        assert_eq!(c.tasks.lock().unwrap()[0].bytes(), (3, 3));
        remove_staging_dir(&one[0]);
        c.copy(vec![a.clone(), b.clone()]);
        let two = h.offer().await;
        assert_eq!(c.reads.load(Ordering::SeqCst), 0);
        let out = fetch(two).await.unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            std::fs::read(out[0].parent().unwrap().join("b.bin")).unwrap(),
            vec![7; 2_100_000]
        );
        remove_staging_dir(&out[0]);
        assert_eq!(c.tasks.lock().unwrap().len(), 2);
        let big = root.join("large.bin");
        std::fs::write(&big, vec![9; 20 * 1024 * 1024 + 1]).unwrap();
        for (src, dst) in [(&h, &c), (&c, &h)] {
            let before = src.reads.load(Ordering::SeqCst);
            src.copy(vec![big.clone()]);
            let next = dst.offer().await;
            assert_eq!(src.reads.load(Ordering::SeqCst), before);
            let large = fetch(next).await.unwrap();
            assert_eq!(
                std::fs::read(&large[0]).unwrap(),
                std::fs::read(&big).unwrap()
            );
            remove_staging_dir(&large[0]);
        }
        assert_eq!(c.tasks.lock().unwrap().len(), 4);
        assert!(Arc::ptr_eq(&first, &files.link().unwrap()));
        std::fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn progress_counts_each_source_folder_once() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_connections(h.clone(), c.clone(), true, 1, |_| async move {
        let root = std::env::temp_dir().join(format!("pd-group-test-{}", std::process::id()));
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let a = root.join("first.bin");
        let b = other.join("second.bin");
        std::fs::write(&a, b"abc").unwrap();
        let limit = 20 * 1024 * 1024;
        std::fs::write(&b, vec![9; limit]).unwrap();
        for (src, dst) in [(&h, &c), (&c, &h)] {
            src.copy(vec![a.clone(), b.clone()]);
            let files = fetch(dst.offer().await).await.unwrap();
            assert_eq!(files.len(), 2);
            remove_staging_dir(&files[0]);
            let total = u64::try_from(limit).unwrap() + 3;
            assert_eq!(
                c.tasks.lock().unwrap().last().unwrap().bytes(),
                (total, total)
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancelled_and_failed_pastes_never_report_success_and_do_not_break_the_next_copy() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_connections(h.clone(), c.clone(), true, 1, |_| async move {
        let path = std::env::temp_dir().join(format!("paste-cancel-{}.txt", std::process::id()));
        std::fs::write(&path, vec![1; 2_100_000]).unwrap();
        c.fail.store(true, Ordering::SeqCst);
        c.copy(vec![path.clone()]);
        assert!(fetch(h.offer().await).await.is_err());
        assert!(
            c.tasks.lock().unwrap().is_empty(),
            "源端校验失败不能开始传输"
        );
        for (source, dest) in [(&h, &c), (&c, &h)] {
            c.cancel.store(true, Ordering::SeqCst);
            source.copy(vec![path.clone()]);
            let offer = dest.offer().await;
            let before = c.tasks.lock().unwrap().len();
            assert!(fetch(offer.clone()).await.is_err());
            assert!(fetch(offer).await.is_err(), "重复读取不能重启已取消的传输");
            let tasks = c.tasks.lock().unwrap();
            assert_eq!(tasks.len(), before + 1);
            assert!(tasks[before].cancelled());
            assert!(!matches!(tasks[before].result(), Some(Ok(()))));
        }
        std::fs::write(&path, b"recovered").unwrap();
        c.copy(vec![path.clone()]);
        let out = fetch(h.offer().await).await.unwrap();
        assert_eq!(std::fs::read(&out[0]).unwrap(), b"recovered");
        remove_staging_dir(&out[0]);
        std::fs::remove_file(path).unwrap();
    })
    .await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "使用隔离的 Xvfb 选择区"]
async fn x11_application_can_list_then_paste_without_premature_fetch() {
    assert_eq!(std::env::var("PEERDESK_TEST_XVFB").as_deref(), Ok("1"));
    let mut app = arboard::Clipboard::new().unwrap();
    app.set_text("old").unwrap();
    let host = peerdesk_platform::open_clipboard(Box::new(|_| {}))
        .unwrap()
        .0;
    let ctrl = Arc::new(Board::default());
    with_connections(host.clone(), ctrl.clone(), true, 1, |_| async move {
        let dir = std::env::temp_dir().join(format!("pd-x11-paste-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let src = dir.join("含空格 #1.txt");
        std::fs::write(&src, b"right-click").unwrap();
        ctrl.copy(vec![src.clone()]);
        tokio::time::sleep(Duration::from_millis(650)).await;
        let version = host.change_count();
        assert!(app.get_text().is_err());
        assert_eq!(ctrl.reads.load(Ordering::SeqCst), 0);
        let paths = app.get().file_list().unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].file_name(), src.file_name());
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"right-click");
        assert_eq!(app.get().file_list().unwrap(), paths);
        assert_eq!(ctrl.reads.load(Ordering::SeqCst), 1);
        assert_eq!(host.change_count(), version);
        app.set().file_list(std::slice::from_ref(&src)).unwrap();
        let back = ctrl.offer().await;
        let files = fetch(back).await.unwrap();
        assert_eq!(std::fs::read(&files[0]).unwrap(), b"right-click");
        remove_staging_dir(&files[0]);
        remove_staging_dir(&paths[0]);
        std::fs::remove_file(src).unwrap();
        std::fs::remove_dir(dir).unwrap();
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn folders_keep_empty_children_in_both_directions() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_connections(h.clone(), c.clone(), true, 1, |_| async move {
        let path = std::env::temp_dir().join(format!("paste-dir-{}", std::process::id()));
        std::fs::create_dir_all(path.join("empty/nested")).unwrap();
        std::fs::write(path.join("sibling"), b"keep").unwrap();
        for (source, destination) in [(&h, &c), (&c, &h)] {
            source.copy(vec![path.clone()]);
            let output = fetch(destination.offer().await).await.unwrap();
            assert_eq!(output.len(), 1);
            assert_eq!(std::fs::read(output[0].join("sibling")).unwrap(), b"keep");
            assert!(output[0].join("empty/nested").is_dir());
            remove_staging_dir(&output[0]);
        }
        std::fs::remove_dir_all(path).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn disconnecting_the_file_channel_revokes_the_offer_without_falling_back_to_video() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_connections(h.clone(), c.clone(), true, 2, |files| async move {
        let path = std::env::current_dir().unwrap().join("Cargo.toml");
        h.copy(vec![path]);
        let pending = c.offer().await;
        files.link().unwrap().close("test disconnect");
        tokio::time::timeout(Duration::from_secs(5), async {
            while pending.current() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(fetch(pending).await.is_err());
        assert_eq!(h.reads.load(Ordering::SeqCst), 0);
        assert!(c.tasks.lock().unwrap().is_empty());
        assert_eq!((files.requests(), files.connections()), (1, 1));
        // 等待双方重新取得版本基线，下一次新复制才可以发起新连接。旧副本不得重放。
        let (hp, cp) = (
            h.polls.load(Ordering::SeqCst),
            c.polls.load(Ordering::SeqCst),
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while h.polls.load(Ordering::SeqCst) <= hp + 1
                || c.polls.load(Ordering::SeqCst) <= cp + 1
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(c.offered.lock().unwrap().is_none());
        let original = std::env::current_dir().unwrap().join("Cargo.toml");
        c.copy(vec![original.clone()]);
        let out = fetch(h.offer().await).await.unwrap();
        assert_eq!(
            std::fs::read(&out[0]).unwrap(),
            std::fs::read(original).unwrap()
        );
        assert_eq!((files.requests(), files.connections()), (2, 2));
        remove_staging_dir(&out[0]);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn the_file_connection_cannot_bypass_disabled_file_access_on_the_picture() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_connections(h.clone(), c.clone(), false, 1, |_| async move {
        let path = std::env::current_dir().unwrap().join("Cargo.toml");
        for (source, destination) in [(&c, &h), (&h, &c)] {
            source.copy(vec![path.clone()]);
            tokio::time::timeout(Duration::from_secs(5), source.unsupported.notified())
                .await
                .expect("禁止文件传输时仍然发布了文件清单");
            assert!(destination.offered.lock().unwrap().is_none());
            assert_eq!(source.reads.load(Ordering::SeqCst), 0);
        }
        assert!(c.tasks.lock().unwrap().is_empty());
    })
    .await;
}
