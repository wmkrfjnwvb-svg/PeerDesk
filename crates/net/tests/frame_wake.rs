//! 画面一变就取：来源说“有新画面了”之后，被控端会话马上来取，不等下一个节拍。
//!
//! 2026-11-29 Windows 被控实测：会话按 60 Hz 节拍取画面，画面变了要等到下一拍，平均多等约 8 ms、最多 16.7 ms，
//! “注入→画面变了”里就含着这一段。改成来源交来新画面就通知会话（WebRTC 的桌面采集也是交来就编）。
//! 这里把节拍放慢到 10 Hz（100 ms 一拍），按节拍取的话从通知到来取平均要等 50 ms；通知生效时只要几毫秒。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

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

/// 会话的节拍：10 Hz。
const FPS: u32 = 10;
/// 通知几次。
const WAKES: usize = 12;

#[derive(Default)]
struct Shared {
    /// 会话登记的通知。
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// 画面的颜色（每通知一次换一种）。
    color: u32,
    /// 会话每次来取画面的时刻。
    pulls: Vec<Instant>,
}

struct Source(Arc<Mutex<Shared>>);

impl ScreenSource for Source {
    fn frame(&mut self) -> Option<Frame> {
        let mut s = self.0.lock().unwrap();
        s.pulls.push(Instant::now());
        Some(Frame::rgb(Screen::new(64, 64, s.color)))
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.0.lock().unwrap().wake = Some(wake);
    }
}

struct NoInput;

impl InputSink for NoInput {
    fn inject(&mut self, _event: &InputEvent) {}
}

struct NoScreen;

impl ScreenSink for NoScreen {
    fn present(&mut self, _picture: &Picture) {}
}

fn config(id: &Identity, policy: &Policy) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::H264.with(Caps::TRANSPORT_CC),
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::print_stderr)]
async fn the_session_takes_a_new_frame_as_soon_as_the_source_says_so() {
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let addr = host_node.local_addr().unwrap();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let (host_link, ctrl_link) = (h.unwrap().unwrap(), c.unwrap());

    let shared = Arc::new(Mutex::new(Shared::default()));
    let recv = std::env::temp_dir().join(format!("peerdesk-wake-{}", std::process::id()));
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(config(&host_id, &policy), FPS, recv),
        Box::new(Source(Arc::clone(&shared))),
        Box::new(NoInput),
    ));
    let (_tx, rx) = mpsc::channel(8);
    let ctrl_task = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: config(&ctrl_id, &policy),
            deadline_us: 200_000,
            duration: Some(Duration::from_secs(5)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(NoScreen),
        rx,
        None,
    ));

    // 等会话起来、登记了通知
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut woke = Vec::new();
    for i in 0..WAKES {
        // 错开节拍：间隔不是 100 ms 的整数倍，按节拍取的话等待时间均匀分布在 0–100 ms
        tokio::time::sleep(Duration::from_millis(137)).await;
        let wake = {
            let mut s = shared.lock().unwrap();
            s.color = u32::try_from(i + 1).unwrap() * 0x0011_1111;
            s.wake.clone()
        };
        let wake = wake.expect("会话应当登记了通知");
        woke.push(Instant::now());
        wake();
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    ctrl_task.abort();
    host_task.abort();

    // 每次通知之后，会话第一次来取的时间
    let pulls = shared.lock().unwrap().pulls.clone();
    let mut waits: Vec<u128> = woke
        .iter()
        .map(|at| {
            pulls
                .iter()
                .find(|p| *p >= at)
                .map_or(u128::MAX, |p| p.duration_since(*at).as_millis())
        })
        .collect();
    waits.sort_unstable();
    eprintln!("通知到来取（ms，排好序）：{waits:?}");
    // 按 100 ms 的节拍取，中位要等约 50 ms；通知生效时几毫秒（留余量给 CI 的慢机器）
    assert!(waits[WAKES / 2] <= 10, "中位 {} ms", waits[WAKES / 2]);
    assert!(waits[WAKES - 2] <= 30, "第二慢的 {} ms", waits[WAKES - 2]);
}
