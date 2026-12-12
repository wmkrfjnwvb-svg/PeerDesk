//! 实际 QUIC、文件管理与本机文件系统。模拟桌面应用先列格式、稍后才索取文件。
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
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
use peerdesk_net::{Identity, Link, Node};
use peerdesk_platform::clipboard::unpack_to;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Default)]
struct Board {
    version: AtomicU64,
    reads: AtomicU64,
    cancel: AtomicBool,
    cancel_after_write: AtomicBool,
    cancelled_dir: Mutex<Option<PathBuf>>,
    fail: AtomicBool,
    paths: Mutex<Vec<PathBuf>>,
    offered: Mutex<Option<FileOffer>>,
    link: Mutex<Option<Arc<Link>>>,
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
        self.version.load(Ordering::SeqCst)
    }
    fn file_paths(&self) -> Vec<PathBuf> {
        self.paths.lock().unwrap().clone()
    }
    fn read(&self) -> Option<Copied> {
        None
    }
    fn read_files(&self, paths: &[PathBuf]) -> Option<Copied> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        peerdesk_net::clipsync::requested_files(paths)
    }
    fn publish(&self, offer: FileOffer) -> Result<(), String> {
        self.paths.lock().unwrap().clear();
        *self.offered.lock().unwrap() = Some(offer);
        self.version.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn write(&self, _: &Clip) -> Result<u64, String> {
        panic!("按需文件不能覆盖原生剪贴板")
    }
    fn materialize(&self, clip: &Clip, dir: &Path) -> Result<Vec<PathBuf>, String> {
        if self.fail.swap(false, Ordering::SeqCst) {
            return Err("磁盘空间不足".into());
        }
        let files = unpack_to(&clip.data, dir)?;
        // 确定性模拟界面在磁盘写完、系统提供器拿到路径之前取消。
        if self.cancel_after_write.swap(false, Ordering::SeqCst) {
            *self.cancelled_dir.lock().unwrap() = Some(dir.to_owned());
            self.tasks.lock().unwrap().last().unwrap().cancel();
        }
        Ok(files)
    }
    fn note(&self, n: ClipNote) {
        if let ClipNote::Transfer(task) = n {
            if self.cancel.swap(false, Ordering::SeqCst) {
                task.cancel();
            }
            if task.needs_link() {
                task.attach(self.link.lock().unwrap().clone().unwrap());
            }
            self.tasks.lock().unwrap().push(task);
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
            .with(Caps::TRANSPORT_CC)
            .with(Caps::FILE_BROWSE)
            .with(Caps::FILE_CONFLICT)
            .with(Caps::FILE_DIRS),
        policy: Policy::recommended(),
        auth: Auth::Open,
        binding: Vec::new(),
    }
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
async fn with_session(
    h: Arc<dyn SystemClipboard>,
    c: Arc<Board>,
    script: impl std::future::Future<Output = ()>,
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
    opts.clipboard = Some(ClipboardHandle(h.clone()));
    let host_task = tokio::spawn(host::serve(
        server.unwrap().unwrap(),
        opts,
        Box::new(DemoDesktop::new(320, 180, 1)),
        Box::new(NoInput),
    ));
    let (_tx, rx) = mpsc::channel(4);
    let board = c.clone();
    let ctrl_task = tokio::spawn(controller::run(
        client.unwrap(),
        ControllerOptions {
            session: session(&ctrl_id),
            deadline_us: 200_000,
            clipboard: Some(ClipboardHandle(c.clone())),
            decoder: None,
            record: None,
            duration: None,
            on_established: None,
            on_link: Some(controller::LinkHook(Arc::new(move |link| {
                *board.link.lock().unwrap() = link
            }))),
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    ));
    tokio::time::sleep(Duration::from_millis(350)).await;
    script.await;
    ctrl_task.abort();
    host_task.abort();
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn only_pasting_transfers_files_in_both_directions() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_session(h.clone(), c.clone(), async {
        let root = std::env::temp_dir().join(format!("pd-paste-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let a = root.join("第一项.txt");
        let b = root.join("b.bin");
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, vec![7; 2_100_000]).unwrap();
        h.copy(vec![a.clone(), b.clone()]);
        let discarded = c.offer().await;
        assert_eq!(discarded.count(), 2);
        h.copy(vec![a.clone()]);
        let current = c.offer().await;
        assert!(fetch(discarded).await.is_err());
        assert_eq!(h.reads.load(Ordering::SeqCst), 0);
        let one = fetch(current.clone()).await.unwrap();
        assert_eq!(std::fs::read(&one[0]).unwrap(), b"one");
        assert_eq!(fetch(current).await.unwrap(), one);
        assert_eq!(h.reads.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(one[0].parent().unwrap()).unwrap();
        c.copy(vec![a.clone(), b.clone()]);
        let two = h.offer().await;
        assert_eq!(c.reads.load(Ordering::SeqCst), 0);
        let out = fetch(two).await.unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            std::fs::read(out[0].parent().unwrap().join("b.bin")).unwrap(),
            vec![7; 2_100_000]
        );
        std::fs::remove_dir_all(out[0].parent().unwrap()).unwrap();
        assert_eq!(c.tasks.lock().unwrap().len(), 1);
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
            std::fs::remove_dir_all(large[0].parent().unwrap()).unwrap();
        }
        assert_eq!(c.tasks.lock().unwrap().len(), 3);
        std::fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn progress_counts_each_source_folder_once() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_session(h.clone(), c.clone(), async {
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
            std::fs::remove_dir_all(files[0].parent().unwrap()).unwrap();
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
async fn cancelling_during_save_allows_a_new_paste_of_the_same_complete_selection() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_session(h.clone(), c.clone(), async {
        let root = std::env::temp_dir().join(format!("pd-repaste-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let a = root.join("a.txt");
        let b = root.join("b.bin");
        std::fs::write(&a, b"first").unwrap();
        std::fs::write(&b, vec![7; 2_100_000]).unwrap();
        h.copy(vec![a, b]);
        let offer = c.offer().await;
        assert_eq!(offer.count(), 2);
        assert_eq!(h.reads.load(Ordering::SeqCst), 0);
        assert!(c.tasks.lock().unwrap().is_empty());

        c.cancel_after_write.store(true, Ordering::SeqCst);
        assert!(fetch(offer.clone()).await.is_err());
        let discarded = c.cancelled_dir.lock().unwrap().take().unwrap();
        assert!(!discarded.exists());
        let first = c.tasks.lock().unwrap()[0].clone();
        assert!(first.cancelled() && matches!(first.result(), Some(Err(_))));
        assert_eq!(h.reads.load(Ordering::SeqCst), 1);

        // 不再复制。第二次系统读取才可重传，成功后同一批的后续格式读取走缓存。
        let files = fetch(offer.clone()).await.unwrap();
        assert_eq!(files.len(), 2);
        let dir = files[0].parent().unwrap();
        assert_ne!(dir, discarded.as_path());
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"first");
        assert_eq!(
            std::fs::read(dir.join("b.bin")).unwrap(),
            vec![7; 2_100_000]
        );
        assert_eq!(fetch(offer).await.unwrap(), files);
        assert_eq!(h.reads.load(Ordering::SeqCst), 2);
        let tasks = c.tasks.lock().unwrap();
        assert_eq!(tasks.len(), 2);
        assert_ne!(tasks[0], tasks[1]);
        assert_eq!(tasks[1].result(), Some(Ok(())));
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cancelled_and_failed_pastes_never_report_success_and_do_not_break_the_next_copy() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_session(h.clone(), c.clone(), async {
        let path = std::env::temp_dir().join(format!("paste-cancel-{}.txt", std::process::id()));
        std::fs::write(&path, vec![1; 2_100_000]).unwrap();
        h.fail.store(true, Ordering::SeqCst);
        c.copy(vec![path.clone()]);
        assert!(fetch(h.offer().await).await.is_err());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(matches!(c.tasks.lock().unwrap()[0].result(), Some(Err(_))));
        for (source, dest) in [(&h, &c), (&c, &h)] {
            c.cancel.store(true, Ordering::SeqCst);
            source.copy(vec![path.clone()]);
            assert!(fetch(dest.offer().await).await.is_err());
        }
        std::fs::write(&path, b"recovered").unwrap();
        c.copy(vec![path.clone()]);
        let out = fetch(h.offer().await).await.unwrap();
        assert_eq!(std::fs::read(&out[0]).unwrap(), b"recovered");
        std::fs::remove_dir_all(out[0].parent().unwrap()).unwrap();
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
    with_session(host.clone(), ctrl.clone(), async {
        let src = std::env::temp_dir().join("含空格 #1.txt");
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
        std::fs::remove_dir_all(files[0].parent().unwrap()).unwrap();
        std::fs::remove_dir_all(paths[0].parent().unwrap()).unwrap();
        std::fs::remove_file(src).unwrap();
    })
    .await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn folders_keep_empty_children_in_both_directions() {
    let (h, c) = (Arc::new(Board::default()), Arc::new(Board::default()));
    with_session(h.clone(), c.clone(), async {
        let path = std::env::temp_dir().join(format!("paste-dir-{}", std::process::id()));
        std::fs::create_dir_all(path.join("empty/nested")).unwrap();
        std::fs::write(path.join("sibling"), b"keep").unwrap();
        for (source, destination) in [(&h, &c), (&c, &h)] {
            source.copy(vec![path.clone()]);
            let output = fetch(destination.offer().await).await.unwrap();
            assert_eq!(output.len(), 1);
            assert_eq!(std::fs::read(output[0].join("sibling")).unwrap(), b"keep");
            assert!(output[0].join("empty/nested").is_dir());
            std::fs::remove_dir_all(output[0].parent().unwrap()).unwrap();
        }
        std::fs::remove_dir_all(path).unwrap();
    })
    .await;
}

/// 一个 X11 窗口多次声明相同的 URI 列表。只有应用重新复制才产生下一代。
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "current_thread")]
#[ignore = "只在隔离的 Xvfb 中执行，不能访问用户剪贴板"]
async fn x11_recopying_the_same_path_refreshes_the_offer_without_eager_transfer() {
    assert_eq!(std::env::var("PEERDESK_TEST_XVFB").as_deref(), Ok("1"));
    let mut app = arboard::Clipboard::new().unwrap();
    app.set_text("baseline").unwrap();
    let host = peerdesk_platform::SystemClip::open(Box::new(|_| {})).unwrap();
    let ctrl = Arc::new(Board::default());
    with_session(Arc::new(host), ctrl.clone(), async {
        let root = std::env::temp_dir().join(format!("pd-x11-refresh-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let paths = [root.join("same.bin")];
        std::fs::write(&paths[0], vec![1; 2_100_000]).unwrap();
        app.set().file_list(&paths).unwrap();
        let first = ctrl.offer().await;
        assert_eq!(app.get().file_list().unwrap(), paths);
        std::fs::write(&paths[0], vec![2; 2_100_000]).unwrap();
        tokio::time::sleep(Duration::from_millis(350)).await;
        assert!(ctrl.offered.lock().unwrap().is_none());
        assert!(ctrl.tasks.lock().unwrap().is_empty());

        app.set().file_list(&paths).unwrap();
        let second = ctrl.offer().await;
        assert!(fetch(first).await.is_err());
        assert!(ctrl.tasks.lock().unwrap().is_empty());
        ctrl.cancel.store(true, Ordering::SeqCst);
        assert!(fetch(second).await.is_err());

        // 取消后再次复制，没有改名、改内容或换应用，仍需要一份可用的新清单。
        app.set().file_list(&paths).unwrap();
        let third = ctrl.offer().await;
        let output = fetch(third).await.unwrap();
        assert_eq!(std::fs::read(&output[0]).unwrap(), vec![2; 2_100_000]);
        assert_eq!(ctrl.tasks.lock().unwrap().len(), 2);
        std::fs::remove_dir_all(output[0].parent().unwrap()).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    })
    .await;
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "只在隔离的 Xvfb 中执行，不能访问用户剪贴板"]
fn x11_file_notifications_do_not_echo_legacy_writes_or_republish_identical_text() {
    use peerdesk_core::clipboard::{pack_files, ClipKind, PackedFile};
    assert_eq!(std::env::var("PEERDESK_TEST_XVFB").as_deref(), Ok("1"));
    let board = peerdesk_platform::SystemClip::open(Box::new(|_| {})).unwrap();
    let mut app = arboard::Clipboard::new().unwrap();
    let text = board.write(&Clip::text("same")).unwrap();
    app.set_text("same").unwrap();
    assert_eq!(board.change_count(), text);

    let clip = Clip {
        kind: ClipKind::Files,
        data: pack_files(&[PackedFile {
            path: "fixture.txt".into(),
            data: b"fixture".to_vec(),
        }])
        .unwrap(),
    };
    let written = board.write(&clip).unwrap();
    let paths = app.get().file_list().unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(std::fs::read(&paths[0]).unwrap(), b"fixture");
    assert_eq!(board.change_count(), written);
    app.set().file_list(&paths).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while board.change_count() == written {
        assert!(std::time::Instant::now() < deadline, "同路径复制未推进版本");
        std::thread::sleep(Duration::from_millis(10));
    }
    let version = board.change_count();
    assert_eq!(board.change_count(), version);
    std::fs::remove_file(&paths[0]).unwrap();
    std::fs::remove_dir(paths[0].parent().unwrap()).unwrap();
}
