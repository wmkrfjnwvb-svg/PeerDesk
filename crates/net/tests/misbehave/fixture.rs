//! Shared QUIC handshake fixtures. A raw peer also records the actual intersection
//! before the picture tests open the independent, session-bound RTC stream.
use super::net;
use net::controller::{ControllerOptions, ScreenSink};
use net::host::{self, InputSink};
use net::stream::{read_control, read_kind, write_control, StreamKind};
use net::{Identity, Link, Node};
use peerdesk_core::crypto::{Policy, Suite};
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::{Caps, Control, Purpose, VERSION};
use peerdesk_core::session::SessionConfig;
use quinn::{RecvStream, SendStream};
use std::net::SocketAddr;
use std::path::PathBuf;

use super::picture;

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

pub(super) fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-mis-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn cfg() -> SessionConfig {
    SessionConfig {
        device_id: 7,
        region: "t".into(),
        caps: picture::caps(Caps::H264),
        policy: Policy::recommended(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

pub(super) struct Null;
impl InputSink for Null {
    fn inject(&mut self, _: &InputEvent) {}
}
impl ScreenSink for Null {
    fn present(&mut self, _: &peerdesk_core::frame::Picture) {}
}

/// 持有两个端点，保证测试期间它们不被关闭。
pub(super) struct Nodes(#[allow(dead_code)] Node, #[allow(dead_code)] Node);

/// 返回 (接受方的连接, 发起方的连接)。
pub(super) async fn links() -> (Nodes, Link, Link) {
    let policy = Policy::recommended();
    let a = Node::bind(any(), &Identity::generate().unwrap(), &policy).unwrap();
    let b = Node::bind(any(), &Identity::generate().unwrap(), &policy).unwrap();
    let addr = a.local_addr().unwrap();
    let (out, inc) = tokio::join!(b.connect(addr, None), a.accept());
    (Nodes(a, b), inc.unwrap().unwrap(), out.unwrap())
}

pub(super) fn hello() -> Control {
    Control::Hello {
        version: VERSION,
        device_id: 9,
        caps: picture::caps(Caps::H264),
        region: "t".into(),
        suites: vec![Suite::Aes256Gcm],
        purpose: Purpose::PICTURE,
    }
}

/// 手工完成被控端一侧的握手，用 `answer` 作为应答。
pub(super) async fn raw_host_handshake(link: &Link, answer: &Control) -> (SendStream, RecvStream) {
    let (mut send, mut recv) = link.accept_stream().await.unwrap();
    assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Control);
    let Control::Hello { caps, .. } = read_control(&mut recv).await.unwrap() else {
        panic!("应先收到 Hello");
    };
    if let Control::Accept { caps: accepted, .. } = answer {
        link.set_peer_caps(caps.common(*accepted));
    }
    write_control(&mut send, answer).await.unwrap();
    (send, recv)
}

pub(super) fn options(caps: Caps) -> ControllerOptions {
    ControllerOptions {
        session: SessionConfig { caps, ..cfg() },
        deadline_us: host::FRAME_DEADLINE_US,
        duration: None,
        clipboard: None,
        on_established: None,
        audio: None,
        on_quality: None,
        on_link: None,
        view: None,
        record: None,
        decoder: None,
    }
}

pub(super) fn accept(purpose: Purpose, caps: Caps) -> Control {
    Control::Accept {
        suite: Suite::Aes256Gcm,
        session_id: 1,
        caps,
        name: String::new(),
        purpose,
    }
}
