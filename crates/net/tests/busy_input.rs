//! 真实 QUIC、H.264 会话。只在编码线程读回前置画面时设闸，逐笔确认采集，
//! 最后从控制端解码像素认出两次互相覆盖的重绘。人工等待只用于复现，不测延迟门槛。
#![cfg(feature = "soft")]
#![allow(clippy::unwrap_used, clippy::print_stderr, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::{Frame, GpuFrame, GpuHandle, Nv12, Picture, TestGpuFrame};
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::screen::Screen;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::{self, ControllerOptions, ScreenSink};
use peerdesk_net::host::{self, HostOptions, InputSink, ScreenSource};
use peerdesk_net::{Identity, Node};
use tokio::sync::{mpsc, oneshot, Notify};

const SIZE: (u16, u16) = (320, 192);

// 仅诊断构建显式开启。沿用 office_latency 的 point 前四列，时间与下面的 sent_us、
// sampled_us、shown_us 同源。工作线程只记内存，失败或超时时也在用例退出时打印。
#[cfg(feature = "input-trace")]
mod timeline {
    use std::sync::{Mutex, Once};
    use std::time::Instant;

    static POINTS: Mutex<Vec<(Instant, String)>> = Mutex::new(Vec::new());

    struct Logger;

    impl log::Log for Logger {
        fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
            meta.target() == "peerdesk::input_trace"
        }

        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                let at = Instant::now();
                let point = record.args().to_string();
                POINTS.lock().unwrap().push((at, point));
            }
        }

        fn flush(&self) {}
    }

    #[derive(Debug)]
    pub(super) struct Trace {
        start: Instant,
        _session: tokio::sync::MutexGuard<'static, ()>,
    }

    pub(super) async fn start() -> (Instant, Option<Trace>) {
        if std::env::var_os("PEERDESK_BUSY_TRACE").is_none_or(|v| v != "1") {
            return (Instant::now(), None);
        }
        // 日志器是进程全局的。即使同时选择两个用例，也不能把相同帧号串在一起。
        static SESSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        static INIT: Once = Once::new();
        let session = SESSION.lock().await;
        INIT.call_once(|| log::set_logger(&Logger).unwrap());
        POINTS.lock().unwrap().reserve(96);
        log::set_max_level(log::LevelFilter::Info);
        let start = Instant::now();
        let trace = Trace {
            start,
            _session: session,
        };
        (start, Some(trace))
    }

    impl Drop for Trace {
        fn drop(&mut self) {
            log::set_max_level(log::LevelFilter::Off);
            let mut points = std::mem::take(&mut *POINTS.lock().unwrap());
            points.sort_by_key(|p| p.0);
            for (at, point) in points {
                if let Some(elapsed) = at.checked_duration_since(self.start) {
                    eprintln!("point={},{point}", elapsed.as_micros());
                }
            }
        }
    }
}

fn gray(y: u8) -> Nv12 {
    let n = usize::from(SIZE.0) * usize::from(SIZE.1);
    let mut data = vec![y; n];
    data.resize(n + n / 2, 128);
    Nv12::new(SIZE.0, SIZE.1, data).unwrap()
}

#[derive(Debug)]
struct HeldFrame {
    entered: Arc<Notify>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

impl GpuFrame for HeldFrame {
    fn size(&self) -> (u16, u16) {
        SIZE
    }

    fn handle(&self) -> GpuHandle {
        GpuHandle::None
    }

    fn read_nv12(&self) -> Result<Nv12, peerdesk_core::Error> {
        // 同一幅的重试可直接读。测试超时会丢弃发送端，编码线程也随即退出等待。
        if let Some(release) = self.release.lock().unwrap().take() {
            self.entered.notify_one();
            release
                .blocking_recv()
                .map_err(|_| peerdesk_core::Error::Inconsistent("测试结束"))?;
        }
        Ok(gray(16))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Warm,
    Busy,
    Left,
    Right,
    End,
}

// 左右两个互斥的黑块用来认出输入，灰条在另一行独立变化，整屏参与亮度比较。
fn original(step: Step) -> Screen {
    let mut image = Screen::new(SIZE.0, SIZE.1, 0xff_ffff);
    let left = step == Step::Left;
    image.fill(if left { 48 } else { 208 }, 64, 64, 64, 0);
    image.fill(32, 144, if left { 112 } else { 256 }, 16, 0x40_4040);
    image
}

struct Desk {
    step: Step,
    at: Instant,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Desk {
    fn change(&mut self, step: Step) {
        self.at = Instant::now();
        self.step = step;
        (self.wake.as_ref().unwrap())();
    }
}

struct Keys(Arc<Mutex<Desk>>);

impl InputSink for Keys {
    fn inject(&mut self, event: &InputEvent) {
        if let InputEvent::Text(text) = event {
            self.0.lock().unwrap().change(match text.as_str() {
                "left" => Step::Left,
                "right" => Step::Right,
                _ => panic!("意外的输入"),
            });
        }
    }
}

struct Capture {
    desk: Arc<Mutex<Desk>>,
    frames: [Frame; 4],
    sampled: Step,
    picked: mpsc::UnboundedSender<(Step, Instant, Instant)>,
}

impl ScreenSource for Capture {
    fn frame(&mut self) -> Option<Frame> {
        let desk = self.desk.lock().unwrap();
        let frame = self.frames.get(desk.step as usize)?.clone();
        if self.sampled != desk.step {
            self.sampled = desk.step;
            if matches!(desk.step, Step::Left | Step::Right) {
                self.picked
                    .send((desk.step, desk.at, Instant::now()))
                    .unwrap();
            }
        }
        Some(frame)
    }

    fn change_seq(&self) -> Option<u64> {
        Some(self.sampled as u64)
    }

    fn native_size(&self) -> Option<(u16, u16)> {
        Some(SIZE)
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.desk.lock().unwrap().wake = Some(wake);
    }
}

struct Output(mpsc::UnboundedSender<(Instant, u32, Picture)>);

impl ScreenSink for Output {
    fn present(&mut self, picture: &Picture) {
        self.deliver(0, true, picture);
    }

    fn deliver(&mut self, frame_id: u32, _ready: bool, picture: &Picture) {
        self.0
            .send((Instant::now(), frame_id, picture.clone()))
            .unwrap();
    }
}

fn identify(screen: &Screen) -> Step {
    let (w, h) = (usize::from(screen.width()), usize::from(screen.height()));
    let dark = |x| screen.pixels().get(h / 2 * w + x).unwrap() & 255 < 128;
    match (dark(w / 4), dark(3 * w / 4)) {
        (false, false) => Step::Warm,
        (true, true) => Step::Busy,
        (true, false) => Step::Left,
        (false, true) => Step::Right,
    }
}

fn luma_psnr(reference: &Screen, decoded: &Screen) -> f64 {
    let output = decoded
        .upscale(reference.width(), reference.height())
        .unwrap();
    let y = |p: u32| {
        0.299 * f64::from(p >> 16 & 255)
            + 0.587 * f64::from(p >> 8 & 255)
            + 0.114 * f64::from(p & 255)
    };
    let error = reference
        .pixels()
        .iter()
        .zip(output.pixels())
        .map(|(&a, &b)| (y(a) - y(b)).powi(2))
        .sum::<f64>();
    let n = f64::from(reference.width()) * f64::from(reference.height());
    (10.0 * (255.0 * 255.0 * n / error).log10()).min(99.0)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_inputs_sampled_while_encoding_reach_decoded_pixels_in_order() {
    tokio::time::timeout(Duration::from_secs(10), run(false))
        .await
        .unwrap();
}

// 首次无跟踪失帧日志中，帧 68 从初次取图到发现后继间隔 144.564 ms，
// 编码忙阻塞 155.838 ms。这里只复现主机侧的相对时序，网络和物理显示另测。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "按历史积压节拍验证，单独运行"]
async fn replay_encoder_stall() {
    tokio::time::timeout(Duration::from_secs(10), run(true))
        .await
        .unwrap();
}

async fn run(historical: bool) {
    let policy = Policy::recommended();
    let addr = ([127, 0, 0, 1], 0).into();
    let host_id = Identity::generate().unwrap();
    let ctrl_id = Identity::generate().unwrap();
    let host = Node::bind(addr, &host_id, &policy).unwrap();
    let ctrl = Node::bind(addr, &ctrl_id, &policy).unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(
        ctrl.connect(host.local_addr().unwrap(), Some(&pin)),
        host.accept()
    );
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
    #[cfg(feature = "input-trace")]
    let (start, _trace) = timeline::start().await;
    #[cfg(not(feature = "input-trace"))]
    let start = Instant::now();
    let desk = Arc::new(Mutex::new(Desk {
        step: Step::Warm,
        at: start,
        wake: None,
    }));
    let entered = Arc::new(Notify::new());
    let (release, gate) = oneshot::channel();
    let (picked, mut samples) = mpsc::unbounded_channel();
    let capture = Capture {
        desk: desk.clone(),
        frames: [
            Frame::Gpu(Arc::new(TestGpuFrame::new(gray(235)))),
            Frame::Gpu(Arc::new(HeldFrame {
                entered: entered.clone(),
                release: Mutex::new(Some(gate)),
            })),
            Frame::rgb(original(Step::Left)),
            Frame::rgb(original(Step::Right)),
        ],
        sampled: Step::Warm,
        picked,
    };
    let keys = Keys(desk.clone());
    let root = std::env::temp_dir().join(format!("peerdesk-busy-input-{}", std::process::id()));
    let opts = HostOptions::new(session(&host_id), 60, root);
    let server = tokio::spawn(async move {
        let host::Admission::Accepted(accepted, trial) =
            host::admit_with_latency(h.unwrap().unwrap(), opts, |_, trial| {
                std::future::ready(Ok(trial))
            })
            .await?
        else {
            panic!("会话被拒绝")
        };
        assert_eq!(trial, Some(true));
        accepted
            .serve_picture(Box::new(capture), Box::new(keys))
            .await
    });
    let mut client = session(&ctrl_id);
    client.caps = client.caps.with_latency_trial(true);
    let (tx, rx) = mpsc::channel(2);
    let (output, mut shown) = mpsc::unbounded_channel();
    let viewer = tokio::spawn(controller::run(
        c.unwrap(),
        ControllerOptions {
            session: client,
            decoder: None,
            record: None,
            deadline_us: 200_000,
            duration: None,
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Output(output)),
        rx,
        None,
    ));

    // 先看到白底，再让会话处理无关的黑屏变化，避开首个关键帧的启动过程。
    let us = |at: Instant| at.duration_since(start).as_micros();
    let (warm, frame, picture) = shown.recv().await.unwrap();
    assert_eq!(identify(&picture.to_screen().unwrap()), Step::Warm);
    desk.lock().unwrap().change(Step::Busy);
    entered.notified().await;
    eprintln!(
        "warm_us={} frame={frame} busy_us={}",
        us(warm),
        us(Instant::now())
    );
    let mut release_after = None;
    for (text, expected) in [("left", Step::Left), ("right", Step::Right)] {
        let sent = Instant::now();
        tx.send(InputEvent::Text(text.into())).await.unwrap();
        let (step, injected, sampled) = samples.recv().await.unwrap();
        assert_eq!(step, expected);
        assert!(sent <= injected && injected <= sampled);
        eprintln!(
            "input={step:?} sent_us={} injected_us={} sampled_us={}",
            us(sent),
            us(injected),
            us(sampled)
        );
        if historical && step == Step::Left {
            release_after = Some(sampled + Duration::from_micros(155_838));
            tokio::time::sleep_until((sampled + Duration::from_micros(144_564)).into()).await;
        }
    }
    if let Some(due) = release_after {
        tokio::time::sleep_until(due.into()).await;
    }
    let released = Instant::now();
    release.send(()).unwrap();
    eprintln!("released_us={}", us(released));

    let mut observed = vec![Step::Warm];
    let mut quality = Vec::new();
    while let Some((at, frame, picture)) = shown.recv().await {
        let screen = picture.to_screen().unwrap();
        let step = identify(&screen);
        if observed.last() == Some(&step) {
            continue;
        }
        observed.push(step);
        eprintln!("decoded={step:?} frame={frame} shown_us={}", us(at));
        if matches!(step, Step::Left | Step::Right) {
            quality.push((step, screen));
        }
        if step == Step::Right {
            desk.lock().unwrap().change(Step::End);
        }
    }
    let host_report = server.await.unwrap().unwrap();
    let report = viewer.await.unwrap().unwrap();
    for (step, screen) in quality {
        let db = luma_psnr(&original(step), &screen);
        eprintln!("decoded={step:?} psnr_y_db={db:.6}");
        assert!(db >= 43.0, "{step:?} 亮度 PSNR {db:.6} dB");
    }
    assert_eq!(observed, [Step::Warm, Step::Busy, Step::Left, Step::Right]);
    assert_eq!(host_report.input_events, 2);
    assert_eq!(report.input_sent, 2);
    assert_eq!(report.bad_frames, 0);
    assert_eq!(report.frames_expired, 0);
}
