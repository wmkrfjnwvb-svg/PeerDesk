//! 合成桌面与真实 QUIC。只在回环发送输入；终点是控制端交付可读像素，不含物理显示。
//! PEERDESK_CROSS_SCENE=switch|scroll|motion PEERDESK_CROSS_LINK=steady|step|loss
//! cargo test -p peerdesk-net --features crossplay --test crossplay -- --ignored --exact replay --nocapture
#![cfg(all(feature = "soft", feature = "crossplay"))]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::print_stderr,
    clippy::panic
)]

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

#[path = "crossplay/checks.rs"]
mod checks;
#[path = "../../e2e/src/content.rs"]
pub mod content;
#[path = "crossplay/link.rs"]
mod link;
#[path = "crossplay/report.rs"]
mod report;
#[path = "crossplay/scene.rs"]
mod scene;
use scene::{Scene, Step};

#[derive(Default)]
struct Desk {
    current: usize,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    injected: Vec<(u8, Instant)>,
    ready: Vec<(usize, Instant)>,
    picked: Vec<(usize, Instant)>,
    operations: Vec<u32>,
}

struct App {
    desk: Arc<Mutex<Desk>>,
    scene: Scene,
    plan: Arc<[Step]>,
}

impl InputSink for App {
    fn inject(&mut self, event: &InputEvent) {
        let injected = Instant::now();
        let Some(op) = self.scene.decode(event) else {
            return;
        };
        self.desk.lock().unwrap().injected.push((op, injected));
        let desk = self.desk.clone();
        let plan = self.plan.clone();
        tokio::spawn(async move {
            let first = plan.partition_point(|s| s.op < op);
            for (i, step) in plan
                .iter()
                .enumerate()
                .skip(first)
                .take_while(|(_, s)| s.op == op)
            {
                tokio::time::sleep_until((injected + step.response()).into()).await;
                let wake = {
                    let mut d = desk.lock().unwrap();
                    // 让不同笔的重绘自然竞争。迟到的应用任务也要留证，不能藏掉倒序。
                    d.current = i + 1;
                    d.ready.push((i + 1, Instant::now()));
                    d.wake.clone().unwrap()
                };
                wake();
            }
        });
    }
}

struct Capture {
    desk: Arc<Mutex<Desk>>,
    sources: Arc<[Arc<Screen>]>,
    sampled: Option<usize>,
}

impl ScreenSource for Capture {
    fn frame(&mut self) -> Option<Frame> {
        let mut d = self.desk.lock().unwrap();
        let id = d.current;
        if self.sampled != Some(id) {
            d.picked.push((id, Instant::now()));
            self.sampled = Some(id);
        }
        Some(Frame::Rgb(self.sources[id].clone()))
    }

    fn change_seq(&self) -> Option<u64> {
        self.sampled.map(|id| u64::try_from(id).unwrap())
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.desk.lock().unwrap().wake = Some(wake);
    }

    fn on_operation(&mut self, seq: u32) {
        self.desk.lock().unwrap().operations.push(seq);
    }
}

struct Delivery {
    at: Instant,
    frame: u32,
    ready: bool,
    picture: Picture,
}

#[derive(Default, Clone)]
struct Output(Arc<Mutex<Vec<Delivery>>>);

impl ScreenSink for Output {
    fn present(&mut self, picture: &Picture) {
        self.deliver(0, true, picture);
    }

    fn deliver(&mut self, frame: u32, ready: bool, picture: &Picture) {
        let at = Instant::now();
        self.0.lock().unwrap().push(Delivery {
            at,
            frame,
            ready,
            picture: picture.clone(),
        });
    }
}

async fn play(
    plan: &[Step],
    scene: Scene,
    start: Instant,
    tx: &mpsc::Sender<InputEvent>,
) -> Vec<(u8, Instant)> {
    let mut sent = Vec::with_capacity(72);
    for step in plan.iter().filter(|s| s.subframe == 0) {
        let at = start + Duration::from_millis(step.offset_ms);
        tokio::time::sleep_until(at.into()).await;
        let event = scene.input(step.op);
        sent.push((step.op, Instant::now()));
        if tx.send(event).await.is_err() {
            break;
        }
    }
    sent
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "跨场景真实 QUIC，独占回环时钟；每个进程只运行一场"]
async fn replay() {
    let scene = Scene::selected();
    let profile = link::Profile::selected();
    let seed = match std::env::var("PEERDESK_CROSS_SEED") {
        Ok(value) => value.parse().unwrap(),
        Err(std::env::VarError::NotPresent) => 3,
        Err(std::env::VarError::NotUnicode(_)) => panic!("种子必须是十进制数"),
    };
    eprintln!(
        "case={scene:?},{profile:?},{seed},{}",
        cfg!(feature = "input-trace")
    );
    let plan: Arc<[Step]> = scene::timeline(scene).into();
    let sources: Arc<[Arc<Screen>]> = scene::render(scene, &plan, seed).into();
    #[cfg(feature = "input-trace")]
    report::trace::start();
    let origin = Instant::now();
    let policy = Policy::recommended();
    let any = ([127, 0, 0, 1], 0).into();
    let host_id = Identity::generate().unwrap();
    let ctrl_id = Identity::generate().unwrap();
    let host = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl = Node::bind(any, &ctrl_id, &policy).unwrap();
    let relay = link::Relay::new(
        host.local_addr().unwrap(),
        ctrl.local_addr().unwrap(),
        profile,
    )
    .await;
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(ctrl.connect(relay.addr, Some(&pin)), host.accept());
    let session = |id: &Identity| SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::H264
            .with(Caps::TRANSPORT_CC)
            .with(Caps::INPUT_STAMP)
            .with(Caps::STAGE_TIMING),
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    };
    let desk = Arc::new(Mutex::new(Desk::default()));
    let capture = Capture {
        desk: desk.clone(),
        sampled: None,
        sources: sources.clone(),
    };
    let app = App {
        desk: desk.clone(),
        scene,
        plan: plan.clone(),
    };
    let root = std::env::temp_dir().join(format!("peerdesk-cross-{}", std::process::id()));
    let opts = HostOptions::new(session(&host_id), 60, root);
    let link = h.unwrap().unwrap();
    let mut client = session(&ctrl_id);
    client.caps = client.caps.with_latency_trial(true);
    let server = tokio::spawn(async move {
        let host::Admission::Accepted(accepted, agreed) =
            host::admit_with_latency(link, opts, |_, agreed| std::future::ready(Ok(agreed)))
                .await?
        else {
            panic!("试验协商被拒")
        };
        assert_eq!(agreed, Some(true));
        accepted
            .serve_picture(Box::new(capture), Box::new(app))
            .await
    });
    let output = Output::default();
    let (tx, rx) = mpsc::channel(16);
    let viewer = tokio::spawn(controller::run(
        c.unwrap(),
        ControllerOptions {
            decoder: None,
            record: None,
            session: client,
            deadline_us: 200_000,
            duration: Some(Duration::from_secs(12)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(output.clone()),
        rx,
        None,
    ));
    let start = Instant::now() + Duration::from_secs(2);
    relay.start.set(start).unwrap();
    let sent = play(&plan, scene, start, &tx).await;
    let result = viewer.await;
    let end = Instant::now();
    server.abort();
    relay.finish().await;
    #[cfg(feature = "input-trace")]
    report::trace::finish(origin);
    eprintln!(
        "window={},{}",
        (start - origin).as_micros(),
        (end - origin).as_micros()
    );
    let d = desk.lock().unwrap();
    let frames = output.0.lock().unwrap();
    let complete = report::write(origin, &plan, &sources, &sent, &d, &frames);
    let r = result.unwrap().unwrap();
    eprintln!(
        "session={},{},{},{},{},{},{},{},{},{},{}",
        r.rtt.as_micros(),
        r.input_sent,
        r.input_unacked,
        r.frames_delivered,
        r.frames_expired,
        r.bad_frames,
        r.bad_datagrams,
        r.recovered,
        r.video_bytes,
        r.wire_bytes.0,
        r.wire_bytes.1
    );
    assert!(complete, "漏图、像素无法匹配或重绘/交付乱序，保留原始记录");
    assert_eq!(r.input_sent, 72);
    assert_eq!((r.input_unacked, r.bad_frames, r.bad_datagrams), (0, 0, 0));
    assert_eq!(r.frames_expired, 0);
    if scene == Scene::Scroll {
        assert!(d.operations.is_empty());
    } else {
        assert!(d.operations.iter().copied().eq(0..72));
    }
}
