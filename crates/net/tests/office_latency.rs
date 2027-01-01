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

#[path = "office_latency/path.rs"]
mod path;

#[derive(Default)]
struct Desk {
    notify: Option<bool>,
    trace: path::Trace,
    value: u8,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

struct Keys(Arc<Mutex<Desk>>);

impl InputSink for Keys {
    fn inject(&mut self, event: &InputEvent) {
        if let InputEvent::Text(text) = event {
            let notify = self.0.lock().unwrap().notify;
            if let Some(notify) = notify {
                return path::draw(self.0.clone(), text.parse().unwrap(), notify);
            }
            let mut desk = self.0.lock().unwrap();
            desk.value = text.parse().unwrap();
            (desk.wake.as_ref().unwrap())();
        }
    }
}

struct Capture {
    desk: Arc<Mutex<Desk>>,
    sampled: Option<u8>,
    operations: Arc<Mutex<Vec<u32>>>,
    frame: Frame,
}

impl ScreenSource for Capture {
    fn frame(&mut self) -> Option<Frame> {
        let (value, detail) = {
            let mut desk = self.desk.lock().unwrap();
            let value = desk.value;
            if desk.notify.is_some() && self.sampled != Some(value) {
                desk.trace.picked.push((value, Instant::now()));
            }
            (value, desk.notify.is_some())
        };
        if self.sampled != Some(value) {
            #[cfg(feature = "input-trace")]
            if detail && value != 0 {
                path::record(Instant::now(), format!("read_start,{value},0"));
            }
            self.frame = Frame::rgb(screen(value, detail));
            #[cfg(feature = "input-trace")]
            if detail {
                path::record(Instant::now(), format!("read,{value},0"));
            }
            self.sampled = Some(value);
        }
        Some(self.frame.clone())
    }

    fn on_operation(&mut self, seq: u32) {
        self.operations.lock().unwrap().push(seq);
    }

    fn change_seq(&self) -> Option<u64> {
        self.sampled.map(u64::from)
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.desk.lock().unwrap().wake = Some(wake);
    }
}

fn screen(value: u8, detail: bool) -> Screen {
    let mut image = Screen::new(640, 360, 0xffffff);
    for bit in 0..8 {
        if value & (1 << bit) != 0 {
            image.fill(bit * 64, 64, 64, 64, 0);
        }
    }
    if detail {
        path::detail(&mut image, value);
    }
    image
}

#[derive(Clone, Default)]
struct Output(Arc<Mutex<Vec<(u8, Instant)>>>, Option<Arc<Mutex<Desk>>>);

impl ScreenSink for Output {
    fn present(&mut self, picture: &Picture) {
        self.deliver(0, true, picture);
    }

    fn deliver(&mut self, frame_id: u32, _ready: bool, picture: &Picture) {
        let at = Instant::now();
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
            seen.push((value, at));
            if let Some(desk) = &self.1 {
                desk.lock()
                    .unwrap()
                    .trace
                    .shown
                    .push((value, at, picture.clone(), frame_id));
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "真实时钟对照，单独运行并保留输出"]
async fn input_to_decoded_pixels() {
    run_office(None, None).await;
}

// 只记录低频统计，避免逐帧写日志扰动真实时钟。单独运行此测试，避免串入其他会话。
struct Stats;

impl log::Log for Stats {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        meta.target() == "peerdesk::stats"
    }

    fn log(&self, record: &log::Record<'_>) {
        #[cfg(feature = "input-trace")]
        if record.target() == "peerdesk::input_trace" {
            path::record(Instant::now(), record.args().to_string());
            return;
        }
        if self.enabled(record.metadata()) {
            let text = record.args().to_string();
            if text.contains("input_polls=")
                || text.contains("op_outputs=")
                || text.contains("op_late_pre_decode_present=")
            {
                eprintln!("{text}");
            } else if text.starts_with("画面变化待编 ") || text.starts_with("发送 帧 ") {
                eprintln!("stats_us={} {text}", peerdesk_net::framelog::unix_us());
            }
        }
    }

    fn flush(&self) {}
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "合成 40 Hz 画面，单独运行，对照回环派发与可读像素"]
async fn animation_to_decoded_pixels() {
    let _ = log::set_logger(&Stats);
    log::set_max_level(log::LevelFilter::Info);
    for fps in [20, 30, 60] {
        eprintln!("animation_fps_limit={fps}");
        run_office(Some(fps), None).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "双向各延迟 20 ms，带采集通知，单独运行"]
async fn callback_rtt40() {
    run_office(None, Some(true)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "双向各延迟 20 ms，只有变化序号，单独运行"]
async fn pull_rtt40() {
    run_office(None, Some(false)).await;
}

// 在同一条回调链路验证显式协商，避免环境变量开启造成 A/B 两边都使用前台调度。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "双向各延迟 20 ms，新连接请求 A 组，要对照得另设 PEERDESK_LOW_LATENCY=0"]
async fn callback_a_rtt40() {
    run_session(None, Some(true), Some(false), false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "双向各延迟 20 ms，新连接明确开启低延迟测试"]
async fn callback_b_rtt40() {
    run_session(None, Some(true), Some(true), false).await;
}

async fn run_office(animation: Option<u32>, notify: Option<bool>) {
    run_session(animation, notify, None, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "独立延时线程，每向至少 20 ms，请求 A 组，要对照得另设 PEERDESK_LOW_LATENCY=0"]
async fn timer_a_rtt40() {
    run_session(None, Some(true), Some(false), true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "独立延时线程，每向至少 20 ms，明确开启低延迟测试"]
async fn timer_b_rtt40() {
    run_session(None, Some(true), Some(true), true).await;
}

async fn run_session(
    animation: Option<u32>,
    notify: Option<bool>,
    trial: Option<bool>,
    dedicated_timer: bool,
) {
    let policy = Policy::recommended();
    let any = ([127, 0, 0, 1], 0).into();
    let host_id = Identity::generate().unwrap();
    let ctrl_id = Identity::generate().unwrap();
    let host = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl = Node::bind(any, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let addr = host.local_addr().unwrap();
    #[cfg(feature = "input-trace")]
    let guard = notify.map(|_| path::Watch::start());
    let target = if notify.is_some() {
        let _ = log::set_logger(&Stats);
        log::set_max_level(log::LevelFilter::Info);
        path::relay(addr, ctrl.local_addr().unwrap(), dedicated_timer).await
    } else {
        addr
    };
    let (c, h) = tokio::join!(ctrl.connect(target, Some(&pin)), host.accept());
    let session = |id: &Identity| SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: {
            let caps = Caps::H264.with(Caps::TRANSPORT_CC).with(Caps::INPUT_STAMP);
            // 协商组同时回报实际解码队列与服务时间，旧连接仍覆盖缺报路径。
            if trial.is_some() {
                caps.with(Caps::STAGE_TIMING)
            } else {
                caps
            }
        },
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    };
    let desk = Arc::new(Mutex::new(Desk {
        notify,
        ..Desk::default()
    }));
    let operations = Arc::new(Mutex::new(Vec::with_capacity(72)));
    let capture = Capture {
        operations: Arc::clone(&operations),
        desk: desk.clone(),
        sampled: None,
        frame: Frame::rgb(Screen::new(640, 360, 0xffffff)),
    };
    let root = std::env::temp_dir().join(format!("peerdesk-office-{}", std::process::id()));
    let link = h.unwrap().unwrap();
    let opts = HostOptions::new(
        session(&host_id),
        animation.unwrap_or(if notify.is_some() { 60 } else { 30 }),
        root,
    );
    let sink = Box::new(Keys(desk.clone()));
    let mut client = session(&ctrl_id);
    let server = if let Some(enabled) = trial {
        client.caps = client.caps.with_latency_trial(enabled);
        tokio::spawn(async move {
            let host::Admission::Accepted(accepted, agreed) =
                host::admit_with_latency(link, opts, |_, agreed| std::future::ready(Ok(agreed)))
                    .await?
            else {
                panic!("trial refused");
            };
            assert_eq!(agreed, Some(enabled));
            accepted.serve_picture(Box::new(capture), sink).await
        })
    } else {
        tokio::spawn(host::serve(link, opts, Box::new(capture), sink))
    };
    let output = Output(Default::default(), notify.map(|_| desk.clone()));
    let (tx, rx) = mpsc::channel(16);
    let viewer = tokio::spawn(controller::run(
        c.unwrap(),
        ControllerOptions {
            decoder: None,
            record: None,
            session: client,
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
            for &delta in if i < 24 {
                &[0][..]
            } else if notify.is_some() {
                &[0, 43][..]
            } else {
                &[0, 24][..]
            } {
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
    if notify.is_some() {
        eprintln!(
            "rtt_us={} delivered={} expired={} bad={} bytes={}",
            report.rtt.as_micros(),
            report.frames_delivered,
            report.frames_expired,
            report.bad_frames,
            report.video_bytes
        );
        #[cfg(feature = "input-trace")]
        if let Some(watch) = guard {
            watch.finish(sent[0]);
        }
        desk.lock().unwrap().trace.report(&sent);
        if trial.is_some() {
            let ids = operations.lock().unwrap();
            assert_eq!(ids.len(), sent.len());
            assert!(ids.windows(2).all(|w| w[0].wrapping_add(1) == w[1]));
        }
        assert_eq!(report.bad_frames, 0);
        assert_eq!(report.frames_expired, 0);
        return;
    }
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
