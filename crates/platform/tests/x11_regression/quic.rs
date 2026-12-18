//! 从空的 X11 系统剪贴板开始，验证独立文件连接上的文字、双向文件与画面连接上的右键。
//! 控制端用内存剪贴板。被控端必须使用临时 Xvfb，不能碰正在使用的桌面。
#[path = "../../../net/tests/support/clipboard.rs"]
mod clipboard_fixture;

use clipboard_fixture::Files;
use std::path::{Path, PathBuf};
use std::sync::{mpsc as sync, Arc, Mutex};
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::clipboard::Clip;
use peerdesk_core::crypto::Policy;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::clipsync::{ClipboardHandle, Copied, FileOffer, Sample, SystemClipboard};
use peerdesk_net::controller::{self, ControllerOptions};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::host::{self, HostOptions};
use peerdesk_net::{Identity, Node};
use peerdesk_platform::{open_clipboard, open_input};
use tokio::sync::{mpsc, Notify};

const BARRIER: &str = "写入尚未返回";

struct Observed {
    board: Arc<dyn SystemClipboard>,
    ready: Arc<Notify>,
    published: Option<Arc<Notify>>,
    copied: Option<Mutex<sync::Receiver<()>>>,
}

impl Observed {
    fn wait_for_local_copy(&self) {
        if let Some(copied) = &self.copied {
            copied
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }
    }
}

impl SystemClipboard for Observed {
    fn change_count(&self) -> u64 {
        let count = self.board.change_count();
        self.ready.notify_one();
        count
    }

    fn read(&self) -> Option<Copied> {
        self.board.read()
    }

    fn file_paths(&self) -> Vec<PathBuf> {
        self.board.file_paths()
    }

    fn sample(&self) -> Sample {
        self.board.sample()
    }

    fn validate_files(&self, paths: &[PathBuf]) -> bool {
        self.board.validate_files(paths)
    }

    fn publish(&self, offer: FileOffer) -> Result<u64, String> {
        let written = self.board.publish(offer)?;
        if let Some(ready) = &self.published {
            // 文件格式已登记，但同步线程仍在等 publish 的结果。
            ready.notify_one();
            self.wait_for_local_copy();
        }
        Ok(written)
    }

    fn write(&self, clip: &Clip) -> Result<u64, String> {
        let written = self.board.write(clip)?;
        // 文字已对其他应用可见，但同步线程尚未处理写入结果。
        if *clip == Clip::text(BARRIER) {
            self.wait_for_local_copy();
        }
        Ok(written)
    }
}

fn session(id: &Identity) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::CLIPBOARD
            .with(Caps::CLIPBOARD_FILES)
            .with(Caps::CLIPBOARD_PULL)
            .with(Caps::FILE_BROWSE)
            .with(Caps::FILE_DIRS)
            .with(Caps::TRANSPORT_CC),
        policy: Policy::recommended(),
        auth: Auth::Open,
        binding: Vec::new(),
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(result.is_ok(), "{what}");
}

#[derive(Default)]
enum Value {
    #[default]
    Empty,
    Content(Clip),
    Paths(Vec<PathBuf>),
    Offer(FileOffer),
}

#[derive(Default)]
struct Remote(Mutex<(u64, Value)>);

impl Remote {
    fn replace(&self, value: Value) -> u64 {
        let mut state = self.0.lock().unwrap();
        state.0 += 1;
        state.1 = value;
        state.0
    }
    fn text_arrived(&self, text: &str) -> bool {
        matches!(&self.0.lock().unwrap().1, Value::Content(c) if *c == Clip::text(text))
    }
    fn offer(&self) -> Option<FileOffer> {
        if let Value::Offer(offer) = &self.0.lock().unwrap().1 {
            Some(offer.clone())
        } else {
            None
        }
    }
}

impl SystemClipboard for Remote {
    fn change_count(&self) -> u64 {
        self.0.lock().unwrap().0
    }
    fn read(&self) -> Option<Copied> {
        if let Value::Content(c) = &self.0.lock().unwrap().1 {
            Some(Copied::Clip(c.clone()))
        } else {
            None
        }
    }
    fn file_paths(&self) -> Vec<PathBuf> {
        if let Value::Paths(paths) = &self.0.lock().unwrap().1 {
            paths.clone()
        } else {
            Vec::new()
        }
    }
    fn publish(&self, offer: FileOffer) -> Result<u64, String> {
        Ok(self.replace(Value::Offer(offer)))
    }
    fn write(&self, clip: &Clip) -> Result<u64, String> {
        Ok(self.replace(Value::Content(clip.clone())))
    }
}

fn remove_staged_file(path: &Path) {
    let parent = path.parent().unwrap();
    assert_eq!(parent.parent(), Some(std::env::temp_dir().as_path()));
    assert!(parent
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("PeerDesk-paste-"));
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(parent).unwrap();
}

async fn exchange(
    mut app: arboard::Clipboard,
    remote: &Remote,
    tx: &mpsc::Sender<InputEvent>,
    copied: Option<sync::Sender<()>>,
    published: Option<Arc<Notify>>,
) {
    let window = super::button_window();
    app.set_text("复制文字").unwrap();
    until("Linux 文字未到达", || remote.text_arrived("复制文字")).await;

    let file = std::env::current_dir().unwrap().join("Cargo.toml");
    let want = std::fs::read(&file).unwrap();
    app.set().file_list(&[file]).unwrap();
    until("Linux 文件清单未到达", || remote.offer().is_some()).await;
    let offer = remote.offer().unwrap();
    let pasted = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || offer.fetch()),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    let [path] = pasted.as_slice() else {
        panic!("文件个数不正确")
    };
    assert_eq!(std::fs::read(path).unwrap(), want);
    remove_staged_file(path);

    let data = vec![7; 37_515];
    let source = std::env::temp_dir().join(format!("x11-return-{}", std::process::id()));
    std::fs::create_dir(&source).unwrap();
    let file = source.join("回传.txt");
    std::fs::write(&file, &data).unwrap();
    remote.replace(Value::Paths(vec![file]));
    tx.send(InputEvent::MouseMove { x: 32768, y: 32768 })
        .await
        .unwrap();
    for down in [true, false] {
        tx.send(InputEvent::MouseButton { button: 1, down })
            .await
            .unwrap();
    }
    assert_eq!(super::buttons(&window, 2), [(3, true), (3, false)]);
    if let Some(ready) = published {
        tokio::time::timeout(Duration::from_secs(5), ready.notified())
            .await
            .unwrap();
        app.set_text("本地复制覆盖远端清单").unwrap();
        copied.unwrap().send(()).unwrap();
        until("文件登记期间的本地复制丢失", || {
            remote.text_arrived("本地复制覆盖远端清单")
        })
        .await;
        std::fs::remove_dir_all(source).unwrap();
        return;
    }
    let mut staged = None;
    until("X11 应用没有读到回传文件", || {
        let Ok(paths) = app.get().file_list() else {
            return false;
        };
        let [path] = paths.as_slice() else {
            return false;
        };
        if path.ends_with("回传.txt") && std::fs::read(path).is_ok_and(|actual| actual == data) {
            staged = Some(path.to_owned());
            true
        } else {
            false
        }
    })
    .await;
    remove_staged_file(&staged.unwrap());
    std::fs::remove_dir_all(source).unwrap();
    if copied.is_some() {
        remote.replace(Value::Content(Clip::text(BARRIER)));
        until("接收文字时未进入交错测试", || {
            app.get_text().is_ok_and(|v| v == BARRIER)
        })
        .await;
    }
    app.set_text("复制文字").unwrap();
    if let Some(copied) = copied {
        copied.send(()).unwrap();
    }
    until("交替复制后文字未到达", || {
        remote.text_arrived("复制文字")
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需要隔离的 Xvfb，写入测试剪贴板并注入右键"]
async fn empty_x11_clipboard_and_secondary_click_share_a_live_session() {
    run_session(Interleave::None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需要隔离的 Xvfb，写入测试剪贴板并注入右键"]
async fn local_copy_before_remote_write_returns_is_not_lost() {
    run_session(Interleave::Text).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需要隔离的 Xvfb，写入测试剪贴板并注入右键"]
async fn local_copy_before_remote_publish_returns_is_not_lost() {
    run_session(Interleave::Files).await;
}

enum Interleave {
    None,
    Text,
    Files,
}

async fn run_session(interleave: Interleave) {
    let force_interleaving = !matches!(interleave, Interleave::None);
    let published = matches!(interleave, Interleave::Files).then(|| Arc::new(Notify::new()));
    super::isolated();
    let (copied, received) = sync::channel();
    let mut app = arboard::Clipboard::new().unwrap();
    app.clear().unwrap();
    let local = open_clipboard(Box::new(|_| {})).unwrap();
    let remote = Arc::new(Remote::default());
    let ready = Arc::new(Notify::new());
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
    opts.permissions.clipboard = true;
    opts.clipboard = Some(ClipboardHandle(Arc::new(Observed {
        board: local.0,
        ready: ready.clone(),
        published: published.clone(),
        copied: force_interleaving.then(|| Mutex::new(received)),
    })));
    let host_task = tokio::spawn(host::serve(
        server.unwrap().unwrap(),
        opts,
        Box::new(DemoDesktop::new(320, 180, 1)),
        open_input().unwrap(),
    ));
    let files = Files::new(&host_id, &ctrl_id);
    let (tx, rx) = mpsc::channel(4);
    let ctrl_task = tokio::spawn(controller::run(
        client.unwrap(),
        ControllerOptions {
            session: session(&ctrl_id),
            deadline_us: 200_000,
            clipboard: Some(files.wrap(ClipboardHandle(remote.clone()))),
            decoder: None,
            record: None,
            duration: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    ));
    assert!(
        tokio::time::timeout(Duration::from_secs(5), ready.notified())
            .await
            .is_ok(),
        "空剪贴板首次轮询未完成"
    );
    assert_eq!((files.requests(), files.connections()), (0, 0));
    assert!(files.link().is_none());
    exchange(
        app,
        &remote,
        &tx,
        force_interleaving.then_some(copied),
        published,
    )
    .await;
    assert_eq!((files.requests(), files.connections()), (1, 1));
    ctrl_task.abort();
    host_task.abort();
    let _ = tokio::join!(ctrl_task, host_task);
}
