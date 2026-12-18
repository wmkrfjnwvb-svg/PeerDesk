//! 剪贴板回环夹具。只在首次请求时建立独立的、使用同一对设备身份的文件会话。
//! 普通浏览、剪贴板元数据和实际文件传输共用该连接。画面连接不会交给夹具。
#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::clipboard::Clip;
use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::{Caps, Purpose};
use peerdesk_core::session::SessionConfig;
use peerdesk_net::clipsync::{
    ClipNote, ClipboardChannel, ClipboardHandle, Copied, FileOffer, Sample, SystemClipboard,
};
use peerdesk_net::controller::{self, LinkHook, QuietOptions};
use peerdesk_net::demo::DemoDesktop;
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::{Identity, Link, Node};
use tokio::sync::mpsc;

#[derive(Default)]
struct State {
    requests: usize,
    connections: usize,
    link: Option<Arc<Link>>,
}

#[derive(Clone)]
pub(super) struct Files {
    state: Arc<Mutex<State>>,
    requests: mpsc::UnboundedSender<ClipboardChannel>,
}

impl Files {
    pub(super) fn new(host: &Identity, controller: &Identity) -> Self {
        let (requests, mut rx) = mpsc::unbounded_channel::<ClipboardChannel>();
        let state = Arc::new(Mutex::new(State::default()));
        let connected = state.clone();
        let (host, controller) = (host.clone(), controller.clone());
        let _worker = tokio::spawn(async move {
            let mut session: Option<Session> = None;
            while let Some(request) = rx.recv().await {
                if !request.waiting() {
                    continue;
                }
                if session
                    .as_ref()
                    .is_none_or(|s| s.controller.is_finished() || s.link.is_closed())
                {
                    let new = Session::open(&host, &controller).await;
                    let mut snapshot = connected.lock().unwrap();
                    snapshot.connections += 1;
                    snapshot.link = Some(new.link.clone());
                    session = Some(new);
                }
                if let Some(s) = &session {
                    let _ = request.attach(s.link.clone());
                }
            }
        });
        Self { state, requests }
    }

    pub(super) fn wrap(&self, inner: ClipboardHandle) -> ClipboardHandle {
        ClipboardHandle(Arc::new(Bridge {
            inner: inner.0,
            files: self.clone(),
        }))
    }

    pub(super) fn requests(&self) -> usize {
        self.state.lock().unwrap().requests
    }

    pub(super) fn connections(&self) -> usize {
        self.state.lock().unwrap().connections
    }

    pub(super) fn link(&self) -> Option<Arc<Link>> {
        self.state.lock().unwrap().link.clone()
    }
}

struct Bridge {
    inner: Arc<dyn SystemClipboard>,
    files: Files,
}

impl SystemClipboard for Bridge {
    fn change_count(&self) -> u64 {
        self.inner.change_count()
    }
    fn read(&self) -> Option<Copied> {
        self.inner.read()
    }
    fn file_paths(&self) -> Vec<PathBuf> {
        self.inner.file_paths()
    }
    fn sample(&self) -> Sample {
        self.inner.sample()
    }
    fn validate_files(&self, paths: &[PathBuf]) -> bool {
        self.inner.validate_files(paths)
    }
    fn publish(&self, offer: FileOffer) -> Result<u64, String> {
        self.inner.publish(offer)
    }
    fn write(&self, clip: &Clip) -> Result<u64, String> {
        self.inner.write(clip)
    }
    fn note(&self, note: ClipNote) {
        if let ClipNote::Channel(request) = note {
            self.files.state.lock().unwrap().requests += 1;
            self.files.requests.send(request).unwrap();
        } else {
            self.inner.note(note);
        }
    }
}

struct NoInput;
impl InputSink for NoInput {
    fn inject(&mut self, _: &peerdesk_core::input::InputEvent) {}
}

struct Session {
    _nodes: (Node, Node),
    link: Arc<Link>,
    host: tokio::task::JoinHandle<Result<host::HostReport, peerdesk_net::NetError>>,
    controller: tokio::task::JoinHandle<Result<controller::QuietReport, peerdesk_net::NetError>>,
}

impl Session {
    async fn open(host: &Identity, ctrl: &Identity) -> Self {
        let config = |id: &Identity| SessionConfig {
            device_id: id.device_id(),
            region: "test".into(),
            caps: Caps::CLIPBOARD
                .with(Caps::CLIPBOARD_FILES)
                .with(Caps::CLIPBOARD_PULL)
                .with(Caps::FILE_BROWSE)
                .with(Caps::FILE_DIRS)
                .with(Caps::FILE_CONFLICT)
                .with(Caps::TRANSPORT_CC),
            policy: Policy::recommended(),
            auth: Auth::Open,
            binding: Vec::new(),
        };
        let any = ([127, 0, 0, 1], 0).into();
        let policy = Policy::recommended();
        let server = Node::bind(any, host, &policy).unwrap();
        let client = Node::bind(any, ctrl, &policy).unwrap();
        let pin = host.fingerprint();
        let (c, h) = tokio::join!(
            client.connect(server.local_addr().unwrap(), Some(&pin)),
            server.accept()
        );
        let host = tokio::spawn(host::serve(
            h.unwrap().unwrap(),
            HostOptions::new(config(host), 30, std::env::temp_dir()),
            Box::new(DemoDesktop::new(320, 180, 1)),
            Box::new(NoInput),
        ));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let controller = tokio::spawn(controller::run_quiet(
            c.unwrap(),
            QuietOptions {
                session: config(ctrl),
                purpose: Purpose::FILES,
                on_established: None,
                on_link: Some(LinkHook(Arc::new(move |link| {
                    if let Some(link) = link {
                        let _ = tx.send(link);
                    }
                }))),
            },
        ));
        let link = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        Self {
            _nodes: (server, client),
            link,
            host,
            controller,
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.link.close("clipboard fixture done");
        self.host.abort();
        self.controller.abort();
    }
}
