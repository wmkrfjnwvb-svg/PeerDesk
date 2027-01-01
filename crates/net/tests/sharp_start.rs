//! 清晰起步走真实的被控端和控制端会话（软件编码、本机回环）：第一幅交给界面的就是原尺寸清晰画面；
//! 对端没有这个能力时照旧先给半分辨率。
#![allow(clippy::unwrap_used, clippy::print_stderr)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::{Frame, Picture};
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::screen::Screen;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::{self, ControllerOptions, ScreenSink};
use peerdesk_net::host::{self, HostOptions, InputSink, ScreenSource};
use peerdesk_net::{Identity, Node};
use tokio::sync::mpsc;

const SIZE: (u16, u16) = (1280, 800);

/// 静止的办公桌面：一行行的字，够细，半分辨率看得出糊。
fn desktop() -> Frame {
    let mut screen = Screen::new(SIZE.0, SIZE.1, 0x00f4_f4f4);
    for row in 0..40 {
        for col in 0..150 {
            let glyph = (row * 31 + col * 17) % 7;
            if glyph != 0 {
                screen.fill(20 + col * 8, 20 + row * 19, 1 + glyph % 3, 11, 0x0020_2020);
                screen.fill(20 + col * 8, 20 + row * 19 + glyph, 6, 1, 0x0020_2020);
            }
        }
    }
    Frame::rgb(screen)
}

struct Still(Frame);

impl ScreenSource for Still {
    fn frame(&mut self) -> Option<Frame> {
        Some(self.0.clone())
    }
}

struct NoInput;

impl InputSink for NoInput {
    fn inject(&mut self, _event: &InputEvent) {}
}

type Deliveries = Arc<Mutex<Vec<(Instant, u32, (u16, u16))>>>;

struct Window(Deliveries);

impl ScreenSink for Window {
    fn present(&mut self, _picture: &Picture) {}

    fn deliver(&mut self, frame_id: u32, _ready: bool, picture: &Picture) {
        let shown = (Instant::now(), frame_id, picture.size());
        self.0.lock().unwrap().push(shown);
    }
}

fn config(id: &Identity, policy: &Policy, caps: Caps) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps,
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

/// 一场会话里交给界面的画面：（离开始多少毫秒，帧号，尺寸）。
async fn session(controller_caps: Caps) -> Vec<(u128, u32, (u16, u16))> {
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let addr = host_node.local_addr().unwrap();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let recv = std::env::temp_dir().join(format!("peerdesk-sharp-{}", std::process::id()));
    let started = Instant::now();
    let host_task = tokio::spawn(host::serve(
        h.unwrap().unwrap(),
        HostOptions::new(config(&host_id, &policy, Caps::ALL), 30, recv),
        Box::new(Still(desktop())),
        Box::new(NoInput),
    ));
    let shown = Deliveries::default();
    let (_tx, rx) = mpsc::channel(8);
    controller::run(
        c.unwrap(),
        ControllerOptions {
            decoder: None,
            record: None,
            session: config(&ctrl_id, &policy, controller_caps),
            deadline_us: 200_000,
            duration: Some(Duration::from_secs(3)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Window(Arc::clone(&shown))),
        rx,
        None,
    )
    .await
    .unwrap();
    host_task.abort();
    let shown = shown.lock().unwrap();
    shown
        .iter()
        .map(|(at, id, size)| (at.duration_since(started).as_millis(), *id, *size))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_picture_is_native_and_an_older_peer_starts_as_before() {
    let sharp = session(Caps::ALL).await;
    eprintln!("两端都支持：{sharp:?}");
    let first = sharp.first().unwrap();
    assert_eq!((first.1, first.2), (2, SIZE), "半分辨率首帧先留着不显示");
    assert!(sharp.iter().all(|s| s.2 == SIZE));

    let old = session(Caps(Caps::ALL.0 & !Caps::SHARP_START.0)).await;
    eprintln!("控制端是旧版：{old:?}");
    assert_eq!(old.first().unwrap().2, (SIZE.0 / 2, SIZE.1 / 2));
    assert!(old.iter().any(|s| s.2 == SIZE), "之后照旧升到原尺寸");
}
