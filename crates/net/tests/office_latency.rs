//! 可复跑的真实会话延迟对照。合成采集器和桌面一样，在取图时锁定这一幅的变化序号。
//! 按真实解码像素认出每次操作，计时不含物理显示。测试只在回环上传输合成输入。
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

#[derive(Default)]
struct Desk {
    value: u8,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Keys(Arc<Mutex<Desk>>);

impl InputSink for Keys {
    fn inject(&mut self, event: &InputEvent) {
        if let InputEvent::Text(text) = event {
            let mut desk = self.0.lock().unwrap();
            desk.value = text.parse().unwrap();
            (desk.wake.as_ref().unwrap())();
        }
    }
}

struct Capture {
    desk: Arc<Mutex<Desk>>,
    sampled: Option<u8>,
    frame: Frame,
}

impl ScreenSource for Capture {
    fn frame(&mut self) -> Option<Frame> {
        let value = self.desk.lock().unwrap().value;
        if self.sampled != Some(value) {
            let mut image = Screen::new(640, 360, 0xffffff);
            for bit in 0..8 {
                if value & (1 << bit) != 0 {
                    image.fill(bit * 64, 64, 64, 64, 0);
                }
            }
            self.frame = Frame::rgb(image);
            self.sampled = Some(value);
        }
        Some(self.frame.clone())
    }

    fn change_seq(&self) -> Option<u64> {
        self.sampled.map(u64::from)
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.desk.lock().unwrap().wake = Some(wake);
    }
}

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<(u8, Instant)>>>);

impl ScreenSink for Output {
    fn present(&mut self, picture: &Picture) {
        // 原生表面在一次测试取样中最多读回一次。
        let readback = if let Picture::Gpu(image) = picture {
            image.read_nv12().ok()
        } else {
            None
        };
        let (w, h) = picture.size();
        let mut value = 0;
        for bit in 0..8 {
            let x = (bit * 64 + 32) * usize::from(w) / 640;
            let at = 96 * usize::from(h) / 360 * usize::from(w) + x;
            let dark = match picture {
                Picture::Gpu(_) => readback.as_ref().unwrap().planes().0[at] < 128,
                Picture::Nv12(frame) => frame.planes().0[at] < 128,
                Picture::Rgb(frame) => frame.pixels()[at] & 0xff < 128,
                Picture::Described(_) | Picture::Presented { .. } => {
                    panic!("测试需要可读的解码像素")
                }
            };
            if dark {
                value |= 1 << bit;
            }
        }
        let mut seen = self.0.lock().unwrap();
        if seen.last().map(|p| p.0) != Some(value) {
            seen.push((value, Instant::now()));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "真实时钟对照，单独运行并保留输出"]
async fn input_to_decoded_pixels() {
    run_office(None).await;
}

// 只记录低频统计，避免逐帧写日志扰动真实时钟。单独运行此测试，避免串入其他会话。
struct Stats;

impl log::Log for Stats {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        meta.target() == "peerdesk::stats"
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let text = record.args().to_string();
            if text.starts_with("画面变化待编 ") || text.starts_with("发送 帧 ") {
                eprintln!("stats_us={} {text}", peerdesk_net::framelog::unix_us());
            }
        }
    }

    fn flush(&self) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "合成 40 Hz 画面，单独运行，对照回环派发与可读像素"]
async fn animation_to_decoded_pixels() {
    log::set_logger(&Stats).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    for fps in [20, 30, 60] {
        eprintln!("animation_fps_limit={fps}");
        run_office(Some(fps)).await;
    }
}

async fn run_office(animation: Option<u32>) {
    let policy = Policy::recommended();
    let any = ([127, 0, 0, 1], 0).into();
    let host_id = Identity::generate().unwrap();
    let ctrl_id = Identity::generate().unwrap();
    let host = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl = Node::bind(any, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(
        ctrl.connect(host.local_addr().unwrap(), Some(&pin)),
        host.accept()
    );
    let session = |id: &Identity| SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::H264.with(Caps::TRANSPORT_CC).with(Caps::INPUT_STAMP),
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    };
    let desk = Arc::new(Mutex::new(Desk::default()));
    let capture = Capture {
        desk: desk.clone(),
        sampled: None,
        frame: Frame::rgb(Screen::new(640, 360, 0xffffff)),
    };
    let root = std::env::temp_dir().join(format!("peerdesk-office-{}", std::process::id()));
    let server = tokio::spawn(host::serve(
        h.unwrap().unwrap(),
        HostOptions::new(session(&host_id), animation.unwrap_or(30), root),
        Box::new(capture),
        Box::new(Keys(desk.clone())),
    ));
    let output = Output::default();
    let (tx, rx) = mpsc::channel(16);
    let viewer = tokio::spawn(controller::run(
        c.unwrap(),
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&ctrl_id),
            deadline_us: 200_000,
            duration: Some(Duration::from_secs(if animation.is_some() {
                7
            } else {
                12
            })),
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
    let mut sent = Vec::new();
    if animation.is_some() {
        let start = tokio::time::Instant::now() + Duration::from_millis(1500);
        for id in 1..=160u8 {
            tokio::time::sleep_until(start + Duration::from_millis(u64::from(id) * 25)).await;
            let wake = {
                let mut state = desk.lock().unwrap();
                sent.push(Instant::now());
                state.value = id;
                state.wake.clone().unwrap()
            };
            wake();
        }
    } else {
        let start = tokio::time::Instant::now() + Duration::from_secs(2);
        // 互质步长覆盖不同时钟相位。第二组紧随输入，用来检查被节拍挡住的末帧。
        for i in 0..48 {
            for &delta in if i < 24 { &[0][..] } else { &[0, 24][..] } {
                tokio::time::sleep_until(start + Duration::from_millis(i * 173 + delta)).await;
                sent.push(Instant::now());
                tx.send(InputEvent::Text(sent.len().to_string()))
                    .await
                    .unwrap();
            }
        }
    }
    let report = viewer.await.unwrap().unwrap();
    server.abort();
    assert_eq!(report.input_unacked, 0);
    let seen = output.0.lock().unwrap();
    if animation.is_some() {
        // 连续变化会合并。每次变化对应首个能涵盖它的可读画面，另记实际画面序号。
        assert!(seen.windows(2).all(|p| p[0].0 < p[1].0));
        assert_eq!(seen.last().unwrap().0, 160);
        for (i, at) in sent.iter().enumerate() {
            let id = u8::try_from(i + 1).unwrap();
            let (shown, time) = seen.iter().find(|(v, _)| *v >= id).unwrap();
            let wait = time.checked_duration_since(*at).unwrap().as_micros();
            let offset = at.duration_since(sent[0]).as_micros();
            eprintln!("motion={id} offset_us={offset} shown={shown} wait_us={wait}");
        }
        return;
    }
    for (i, at) in sent.iter().enumerate() {
        let id = u8::try_from(i + 1).unwrap();
        let elapsed = seen
            .iter()
            .find(|(v, _)| *v == id)
            .map(|(_, t)| t.duration_since(*at).as_micros());
        eprintln!("id={id} us={elapsed:?}");
    }
    assert_eq!(seen.last().unwrap().0, 72);
}
