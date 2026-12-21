//! 只读会话的恶意旁路测试。RTC 版本放在库内，复用真实的私有信令和接收器。
#![allow(clippy::unwrap_used, clippy::panic)]

use super::picture;
#[cfg(feature = "webrtc")]
use crate as net;
#[cfg(not(feature = "webrtc"))]
use peerdesk_net as net;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use net::clipsync::{ClipboardHandle, MemClipboard};
use net::demo::DemoDesktop;
use net::host::{self, HostOptions, InputSink};
use net::stream::{read_control, write_control, write_kind, StreamKind};
use net::{Identity, Link, Node};
use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::{Policy, Suite};
use peerdesk_core::input::{InputEvent, InputSender};
use peerdesk_core::proto::{Caps, Channel, Control, Purpose, VERSION};
use peerdesk_core::session::SessionConfig;
use tokio::time::timeout;

struct Recorder(Arc<AtomicUsize>);

impl InputSink for Recorder {
    fn inject(&mut self, _: &InputEvent) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

async fn expect_ack(link: &Link, next: u32) {
    let (mut ack, mut video) = (false, false);
    while !ack || (!cfg!(feature = "webrtc") && !video) {
        let (header, payload) = link.recv().await.unwrap();
        if header.channel == Channel::Input {
            assert_eq!(payload, next.to_be_bytes());
            ack = true;
        }
        #[cfg(feature = "webrtc")]
        assert_ne!(
            header.channel,
            Channel::Video,
            "RTC 会话不应通过 QUIC 发送视频"
        );
        video |= header.channel == Channel::Video;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_view_only_keeps_picture_and_rejects_raw_input_and_side_streams() {
    let any = SocketAddr::from(([127, 0, 0, 1], 0));
    let policy = Policy::recommended();
    let host_id = Identity::generate().unwrap();
    let ctrl_id = Identity::generate().unwrap();
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(
        ctrl_node.connect(host_node.local_addr().unwrap(), Some(&pin)),
        host_node.accept()
    );
    let link = Arc::new(c.unwrap());
    let dst = std::env::temp_dir().join(format!("peerdesk-view-only-{}", host_id.device_id()));
    std::fs::create_dir(&dst).unwrap();
    let session = SessionConfig {
        device_id: host_id.device_id(),
        region: "test".into(),
        caps: picture::caps(Caps::ALL),
        policy,
        auth: Auth::Open,
        binding: Vec::new(),
    };
    let mut opts = HostOptions::new(session, 30, dst.clone());
    opts.view_only = true;
    opts.permissions.terminal = true;
    opts.clipboard = Some(ClipboardHandle(Arc::new(MemClipboard::default())));
    let injected = Arc::new(AtomicUsize::new(0));
    let host = tokio::spawn(host::serve(
        h.unwrap().unwrap(),
        opts,
        Box::new(DemoDesktop::new(320, 180, 1)),
        Box::new(Recorder(Arc::clone(&injected))),
    ));
    // 绕开 UI，直接请求全部业务权限，并在被限权后继续发送原始消息。
    let (mut send, mut recv) = link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    let hello = Control::Hello {
        version: VERSION,
        device_id: ctrl_id.device_id(),
        caps: picture::caps(Caps::ALL),
        region: String::new(),
        suites: vec![Suite::Aes256Gcm],
        purpose: Purpose::PICTURE,
    };
    write_control(&mut send, &hello).await.unwrap();
    let Control::Accept { caps, purpose, .. } = read_control(&mut recv).await.unwrap() else {
        panic!("画面握手被拒绝")
    };
    assert_eq!(purpose, Purpose::VIEW_ONLY);
    for forbidden in [
        Caps::POWER,
        Caps::CLIPBOARD,
        Caps::CLIPBOARD_FILES,
        Caps::CLIPBOARD_PULL,
        Caps::AUDIO,
        Caps::TERMINAL,
        Caps::FILE_BROWSE,
        Caps::FILE_OPS,
        Caps::FILE_DIRS,
        Caps::INPUT_STAMP,
    ] {
        assert!(!caps.has(forbidden));
    }
    #[cfg(feature = "webrtc")]
    let mut viewer = {
        assert!(caps.rtc_h264());
        link.set_peer_caps(caps);
        let decoder = peerdesk_media::H264Decoder::new().unwrap();
        crate::rtc::start_viewer(&link, Box::new(decoder))
            .await
            .unwrap()
    };
    let mut sender = InputSender::new();
    sender.push(InputEvent::MouseMove { x: 100, y: 200 });
    sender.push(InputEvent::Key {
        code: 4,
        down: true,
    });
    link.send(Channel::Input, &sender.packet().unwrap().unwrap())
        .unwrap();
    timeout(Duration::from_secs(5), async {
        #[cfg(feature = "webrtc")]
        {
            let ((), output) = tokio::join!(expect_ack(&link, sender.next_seq()), viewer.recv());
            let screen = output.unwrap().picture.to_screen().unwrap();
            assert!(screen.pixels().windows(2).any(|p| p.first() != p.last()));
        }
        #[cfg(not(feature = "webrtc"))]
        expect_ack(&link, sender.next_seq()).await;
        // 旁路流在读取种类后即关闭，不等待文件名、剪贴板或指令。
        for kind in [
            StreamKind::File,
            StreamKind::Browse,
            StreamKind::Terminal,
            StreamKind::Power,
            StreamKind::Clipboard,
            StreamKind::Audio,
        ] {
            let (mut tx, mut rx) = link.open_stream().await.unwrap();
            write_kind(&mut tx, kind).await.unwrap();
            assert!(
                !matches!(rx.read(&mut [0; 1]).await, Ok(Some(_))),
                "{kind:?}"
            );
        }
        // 不能把整条连接断开当作成功拒绝所有旁路。
        write_control(&mut send, &Control::Ping { nonce: 7 })
            .await
            .unwrap();
        assert_eq!(
            read_control(&mut recv).await.unwrap(),
            Control::Pong { nonce: 7 }
        );
    })
    .await
    .unwrap();
    link.close("done");
    let report = timeout(Duration::from_secs(5), host)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(report.input_events, 0);
    assert_eq!(report.input_denied, 2);
    assert_eq!(injected.load(Ordering::Relaxed), 0);
    assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 0);
    std::fs::remove_dir(dst).unwrap();
}
