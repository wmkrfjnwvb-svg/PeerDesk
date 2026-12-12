//! 同一条 QUIC 会话内，从空的 X11 系统剪贴板开始，验证文字、两个方向的文件和右键。
//! 控制端用内存剪贴板。被控端必须使用临时 Xvfb，不能碰正在使用的桌面。
use std::sync::{mpsc as sync, Arc, Mutex};
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::clipboard::{pack_files, Clip, ClipKind, PackedFile};
use peerdesk_core::crypto::Policy;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::clipsync::{ClipboardHandle, Copied, MemClipboard, SystemClipboard};
use peerdesk_net::controller::{self, ControllerOptions};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::host::{self, HostOptions};
use peerdesk_net::{Identity, Node};
use peerdesk_platform::{open_clipboard, open_input};
use tokio::sync::{mpsc, Notify};

struct Observed {
    board: Arc<dyn SystemClipboard>,
    ready: Arc<Notify>,
    copied: Option<Mutex<sync::Receiver<()>>>,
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

    fn write(&self, clip: &Clip) -> Result<u64, String> {
        let written = self.board.write(clip)?;
        // 文件已对其他应用可见，但同步线程尚未处理写入结果。
        if let Some(copied) = &self.copied {
            copied
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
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

fn packed(path: &str, data: Vec<u8>) -> Clip {
    Clip {
        kind: ClipKind::Files,
        data: pack_files(&[PackedFile {
            path: path.into(),
            data,
        }])
        .unwrap(),
    }
}

async fn exchange(
    mut app: arboard::Clipboard,
    remote: &MemClipboard,
    tx: &mpsc::Sender<InputEvent>,
    copied: Option<sync::Sender<()>>,
) {
    let window = super::button_window();
    app.set_text("复制文字").unwrap();
    until("Linux 文字未到达", || {
        remote.get() == Some(Clip::text("复制文字"))
    })
    .await;

    let file = std::env::current_dir().unwrap().join("Cargo.toml");
    let want = packed("Cargo.toml", std::fs::read(&file).unwrap());
    app.set().file_list(&[file]).unwrap();
    until("Linux 文件未到达", || {
        remote.get().as_ref() == Some(&want)
    })
    .await;

    let data = vec![7; 37_515];
    remote.copy(packed("回传.txt", data.clone()));
    tx.send(InputEvent::MouseMove { x: 32768, y: 32768 })
        .await
        .unwrap();
    for down in [true, false] {
        tx.send(InputEvent::MouseButton { button: 1, down })
            .await
            .unwrap();
    }
    assert_eq!(super::buttons(&window, 2), [(3, true), (3, false)]);
    until("X11 应用没有读到回传文件", || {
        let Ok(paths) = app.get().file_list() else {
            return false;
        };
        let [path] = paths.as_slice() else {
            return false;
        };
        path.ends_with("回传.txt") && std::fs::read(path).is_ok_and(|actual| actual == data)
    })
    .await;
    app.set_text("复制文字").unwrap();
    if let Some(copied) = copied {
        copied.send(()).unwrap();
    }
    until("交替复制后文字未到达", || {
        remote.get() == Some(Clip::text("复制文字"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需要隔离的 Xvfb，写入测试剪贴板并注入右键"]
async fn empty_x11_clipboard_and_secondary_click_share_a_live_session() {
    run_session(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "需要隔离的 Xvfb，写入测试剪贴板并注入右键"]
async fn local_copy_before_remote_write_returns_is_not_lost() {
    run_session(true).await;
}

async fn run_session(force_interleaving: bool) {
    super::isolated();
    let (copied, received) = sync::channel();
    let mut app = arboard::Clipboard::new().unwrap();
    app.clear().unwrap();
    let local = open_clipboard(Box::new(|_| {})).unwrap();
    let remote = Arc::new(MemClipboard::default());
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
        copied: force_interleaving.then(|| Mutex::new(received)),
    })));
    let host_task = tokio::spawn(host::serve(
        server.unwrap().unwrap(),
        opts,
        Box::new(DemoDesktop::new(320, 180, 1)),
        open_input().unwrap(),
    ));
    let (tx, rx) = mpsc::channel(4);
    let ctrl_task = tokio::spawn(controller::run(
        client.unwrap(),
        ControllerOptions {
            session: session(&ctrl_id),
            deadline_us: 200_000,
            clipboard: Some(ClipboardHandle(remote.clone())),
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
    exchange(app, &remote, &tx, force_interleaving.then_some(copied)).await;
    ctrl_task.abort();
    host_task.abort();
    let _ = tokio::join!(ctrl_task, host_task);
}
