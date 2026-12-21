//! 在回环地址上用真实的 QUIC 连接跑完整会话。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

#[path = "support/picture.rs"]
mod picture;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use peerdesk_core::crypto::{Policy, Suite};
use peerdesk_core::file::Outcome;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::record::{FileState, FrameClass, Recording};
use peerdesk_core::screen::Workload;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::{self, ControllerOptions, Upload};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::fs_store::{scan, PARTIAL_SUFFIX};
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::recorder::{RecordSetup, Retention};
use peerdesk_net::{bench, Identity, Link, NetError, Node};
use tokio::sync::mpsc;

/// 测试失败时看得到会话日志（编码器换了哪个、出了什么帧）：日志写到 stderr，测试框架只在失败时打出来。
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    // 测试失败时要看会话日志：只有这里往 stderr 写
    #[allow(clippy::print_stderr)]
    fn log(&self, record: &log::Record<'_>) {
        eprintln!("{} {}", record.level(), record.args());
    }
    fn flush(&self) {}
}

static LOG: StderrLog = StderrLog;

fn show_logs() {
    if log::set_logger(&LOG).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-net-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 桌面版始终协商原生 H.264，非 WebRTC 构建同时覆盖块编码和 H.264。
fn session(id: &Identity, policy: &Policy) -> SessionConfig {
    SessionConfig {
        caps: picture::caps(Caps(0)),
        ..session_h264(id, policy)
    }
}

fn session_h264(id: &Identity, policy: &Policy) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: picture::caps(Caps::H264),
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Vec<InputEvent>>>);
impl InputSink for Recorder {
    fn inject(&mut self, event: &InputEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

struct Pair {
    host_node: Node,
    ctrl_node: Node,
    host_id: Identity,
    ctrl_id: Identity,
}

fn pair(host_policy: &Policy, ctrl_policy: &Policy) -> Pair {
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    Pair {
        host_node: Node::bind(any(), &host_id, host_policy).unwrap(),
        ctrl_node: Node::bind(any(), &ctrl_id, ctrl_policy).unwrap(),
        host_id,
        ctrl_id,
    }
}

async fn links(p: &Pair) -> (Link, Link) {
    let addr = p.host_node.local_addr().unwrap();
    let pin = p.host_id.fingerprint();
    let (c, h) = tokio::join!(p.ctrl_node.connect(addr, Some(&pin)), p.host_node.accept());
    (h.unwrap().unwrap(), c.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn full_session_video_input_and_files() {
    show_logs();
    let policy = Policy::recommended();
    let session = |identity: &Identity| {
        let mut cfg = session_h264(identity, &policy);
        cfg.caps = cfg.caps.with(Caps::STAGE_TIMING);
        cfg
    };
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    assert_eq!(host_link.peer_fingerprint(), &p.ctrl_id.fingerprint());
    assert_eq!(ctrl_link.peer_fingerprint(), &p.host_id.fingerprint());
    assert_eq!(ctrl_link.remote_addr(), p.host_node.local_addr().unwrap());
    assert_eq!(p.host_node.fingerprint(), &p.host_id.fingerprint());
    assert!(ctrl_link.max_payload() > 1000);

    // 要上传的文件：一个小文件、一个多块的大文件、一个空文件
    let (src, dst) = (temp_dir("src"), temp_dir("dst"));
    std::fs::create_dir_all(src.join("up/sub")).unwrap();
    let big: Vec<u8> = (0..700_000u32)
        .map(|i| u8::try_from(i % 253).unwrap())
        .collect();
    std::fs::write(src.join("up/big.bin"), &big).unwrap();
    std::fs::write(src.join("up/sub/note.txt"), "你好").unwrap();
    std::fs::write(src.join("up/empty"), b"").unwrap();
    let files = scan(&src, "up").unwrap();

    let recorder = Recorder::default();
    let sink = CountSink::new();
    // 被控端的桌面：打字 10 帧、拖窗口 10 帧，然后静止。会话 1.5 秒：即使定时器粒度很粗
    // （Windows 上约 15 毫秒一次）也足够它做完并收敛。
    let desktop = DemoDesktop::new(640, 360, 1)
        .with_script(vec![(Workload::Typing, 10), (Workload::Dragging, 10)]);
    let mirror = desktop.mirror();
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&p.host_id), 100, dst.clone()),
        Box::new(desktop),
        Box::new(recorder.clone()),
    ));

    let (tx, rx) = mpsc::channel(64);
    let events = vec![
        InputEvent::Key {
            code: 4,
            down: true,
        },
        InputEvent::MouseMove { x: 100, y: 200 },
        InputEvent::MouseButton {
            button: 0,
            down: true,
        },
        InputEvent::Text("hi".into()),
        InputEvent::Key {
            code: 4,
            down: false,
        },
    ];
    for e in &events {
        tx.send(e.clone()).await.unwrap();
    }
    drop(tx);

    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&p.ctrl_id),
            deadline_us: 200_000,
            duration: Some(Duration::from_millis(1500)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(sink.clone()),
        rx,
        Some(Upload {
            root: src.clone(),
            files,
        }),
    )
    .await
    .unwrap();
    let host_report = host_task.await.unwrap().unwrap();

    if cfg!(feature = "webrtc") {
        // 即使应用请求旧的阶段反馈，原生轨也不产生旧协议的观测。
        assert_eq!(report.stage_added_wire_bytes, 0);
        assert_eq!(host_report.peer_stage, None);
        assert_eq!(host_report.profile, "webrtc");
    } else {
        assert!(report.stage_added_wire_bytes > 0);
        assert!(host_report.peer_stage.is_some());
        assert_eq!(host_report.profile, "stable");
    }

    // 握手
    assert_eq!(report.suite, Suite::Aes256Gcm);
    assert_eq!(host_report.suite, Some(Suite::Aes256Gcm));
    assert_eq!(report.peer, p.host_id.fingerprint());
    assert_eq!(host_report.peer, p.ctrl_id.fingerprint());
    assert!(report.trace.contains("established"));
    assert!(host_report.trace.contains("accept_sent"));
    assert_eq!(report.end, "到达时长上限");
    assert_eq!(host_report.end, "对端结束会话");
    assert_eq!(
        peerdesk_net::reason::Reason::of_text(&host_report.end),
        peerdesk_net::reason::Reason::PeerClosed
    );

    // 画面：H.264 是有损的，观看端最终看到的与被控端的桌面在亮度上足够接近
    let seen = report.screen.clone().unwrap_or_else(|| {
        panic!(
            "没有画面：送达 {}；被控端发出 {} 帧、{} 字节",
            report.frames_delivered, host_report.frames_sent, host_report.video_bytes
        )
    });
    assert_eq!((seen.width(), seen.height()), (640, 360));
    let psnr = luma_psnr(&seen, &mirror.lock().unwrap());
    // 这里只验证链路：内容对上了就行。CPU 很忙时（调试构建、并行测试）反馈会迟到，
    // 码率会被压低、画质跟着降，所以门槛放宽；画质由确定性的端到端测试（crates/e2e）把关。
    assert!(psnr > 20.0, "观看端画面与被控端对不上：{psnr:.1} dB");
    // 桌面变了 20 次；编码器忙时期间的变化合并成最新的一帧（不排队），所以帧数可能少于 20。
    // 回环上码率够，变化的帧已经按最小 QP 编，画面停下后没有可补的（不再发补清晰的帧；原来会再补 12 帧，
    // 下限按那时的帧数定的）。覆盖率插桩的构建里颜色转换一帧要 8 ms（100 帧的间隔才 10 ms），
    // 并行跑测试时只编出 4 帧（2026-11 实测）。
    assert!(host_report.frames_sent >= 3, "{}", host_report.frames_sent);
    // 桌面静止后不再发帧：帧数远少于 1.5 秒 × 100 帧每秒
    // （机器很慢时个别帧会被判定超时而重发，所以留一些余量。）
    assert!(host_report.frames_sent < 60, "{}", host_report.frames_sent);
    assert!((3..60).contains(&report.frames_delivered));
    // RTP 发帧数是最近一次采样的下界，不能用它限制之后交给界面的帧数。
    if !cfg!(feature = "webrtc") {
        assert!(report.frames_delivered <= u64::from(host_report.frames_sent));
        assert!(report.frames_delivered + 2 >= u64::from(host_report.frames_sent));
        assert!(report.video_bytes <= host_report.video_bytes);
    }
    assert_eq!(sink.count(), report.frames_delivered);
    assert!(report.video_bytes > 0 && host_report.video_bytes > 0);
    assert_eq!(report.bad_frames, 0);
    assert!(host_report.final_rate_bps >= 100_000);
    assert_eq!(report.bad_datagrams, 0);
    assert_eq!(host_report.bad_datagrams, 0);

    // 输入：按顺序、不重复地注入；会话结束时还按着的鼠标左键被自动释放
    let injected = recorder.0.lock().unwrap().clone();
    let mut expected = events.clone();
    expected.push(InputEvent::MouseButton {
        button: 0,
        down: false,
    });
    assert_eq!(injected, expected);
    assert_eq!(report.input_sent, 5);
    assert_eq!(report.input_unacked, 0);
    assert_eq!(host_report.input_events, 5);

    // 文件
    assert_eq!(report.files.len(), 3);
    assert!(
        report
            .files
            .iter()
            .all(|f| f.outcome == Some(Outcome::Done)),
        "{:?}",
        report.files
    );
    assert_eq!(report.file_bytes, 700_000 + 6);
    assert_eq!(host_report.files.len(), 3);
    assert_eq!(std::fs::read(dst.join("up/big.bin")).unwrap(), big);
    assert_eq!(
        std::fs::read_to_string(dst.join("up/sub/note.txt")).unwrap(),
        "你好"
    );
    assert_eq!(std::fs::read(dst.join("up/empty")).unwrap(), b"");
    assert!(report.rtt < Duration::from_millis(100));

    p.host_node.close();
    p.ctrl_node.close();
    p.host_node.wait_idle().await;
    let _ = std::fs::remove_dir_all(src);
    let _ = std::fs::remove_dir_all(dst);
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_upload_resumes_from_partial_file() {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let (src, dst) = (temp_dir("rsrc"), temp_dir("rdst"));
    let data: Vec<u8> = (0..500_000u32)
        .map(|i| u8::try_from(i % 241).unwrap())
        .collect();
    std::fs::write(src.join("a.bin"), &data).unwrap();
    // 上次传了 30 万字节后中断，留下了 .part 文件
    std::fs::write(dst.join(format!("a.bin{PARTIAL_SUFFIX}")), &data[..300_000]).unwrap();

    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&p.host_id, &policy), 30, dst.clone()),
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&p.ctrl_id, &policy),
            deadline_us: 200_000,
            duration: Some(Duration::from_millis(50)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        Some(Upload {
            root: src.clone(),
            files: scan(&src, "a.bin").unwrap(),
        }),
    )
    .await
    .unwrap();
    host_task.await.unwrap().unwrap();
    assert_eq!(report.file_bytes, 200_000, "只发送缺的那部分");
    assert_eq!(std::fs::read(dst.join("a.bin")).unwrap(), data);
    assert!(!dst.join(format!("a.bin{PARTIAL_SUFFIX}")).exists());
    let _ = std::fs::remove_dir_all(src);
    let _ = std::fs::remove_dir_all(dst);
}

#[tokio::test(flavor = "multi_thread")]
async fn host_ending_first_is_reported_to_controller() {
    // 采集心跳与媒体时钟彼此独立。等对端实际呈现后再由画面来源发起结束。
    struct UntilShown {
        desktop: DemoDesktop,
        sink: CountSink,
        release: Option<std::sync::mpsc::Receiver<()>>,
    }
    impl host::ScreenSource for UntilShown {
        fn frame(&mut self) -> Option<peerdesk_core::frame::Frame> {
            if self.sink.count() >= 5 {
                return None;
            }
            self.desktop.frame()
        }
    }
    impl Drop for UntilShown {
        fn drop(&mut self) {
            // 模拟系统采集线程迟迟没有退出。只有控制端结束后才释放。
            // 超时仅防止出错时挂住测试，届时下方的 send 将失败。
            if let Some(release) = &self.release {
                let _ = release.recv_timeout(Duration::from_secs(10));
            }
        }
    }
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let sink = CountSink::new();
    let (release, blocked) = std::sync::mpsc::channel();
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&p.host_id, &policy), 30, temp_dir("h")),
        Box::new(UntilShown {
            desktop: DemoDesktop::new(320, 240, 1),
            sink: sink.clone(),
            release: cfg!(feature = "webrtc").then_some(blocked),
        }),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&p.ctrl_id, &policy),
            deadline_us: host::FRAME_DEADLINE_US,
            duration: Some(Duration::from_secs(5)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(sink.clone()),
        rx,
        None,
    )
    .await
    .unwrap();
    if cfg!(feature = "webrtc") {
        assert!(!host_task.is_finished(), "仍需回收采集线程");
        release.send(()).unwrap();
    }
    let host_report = host_task.await.unwrap().unwrap();
    assert_eq!(host_report.end, "画面来源结束");
    assert_eq!(report.end, peerdesk_net::reason::PEER_ENDED);
    assert!(report.frames_delivered >= 5);
    assert_eq!(sink.count(), report.frames_delivered);
    assert!(report.screen.is_some());
    if !cfg!(feature = "webrtc") {
        assert!(report.frames_delivered <= u64::from(host_report.frames_sent));
    }
    assert!(report.files.is_empty());
}

/// 旧的预览门槛只适用于旧播放路径。实时会话从第一幅解码画面开始交付。
#[tokio::test(flavor = "multi_thread")]
async fn first_frame_is_reported_only_when_presented() {
    struct Waiting {
        realtime: bool,
        sink: CountSink,
    }
    impl controller::ScreenSink for Waiting {
        fn begin_realtime(&mut self) {
            assert!(!self.realtime);
            self.realtime = true;
        }
        fn startup_probe(&self) -> Option<controller::StartupProbe> {
            assert!(!self.realtime);
            Some(Box::new(|_| false))
        }
        fn preview(&mut self, _: &peerdesk_core::frame::Picture) {
            assert!(!self.realtime);
        }
        fn present(&mut self, picture: &peerdesk_core::frame::Picture) {
            assert!(self.realtime);
            self.sink.present(picture);
        }
    }
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&p.host_id, &policy), 30, temp_dir("preview")),
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let sink = CountSink::new();
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            session: session(&p.ctrl_id, &policy),
            deadline_us: host::FRAME_DEADLINE_US,
            duration: Some(Duration::from_secs(1)),
            decoder: None,
            record: None,
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Waiting {
            realtime: false,
            sink: sink.clone(),
        }),
        rx,
        None,
    )
    .await
    .unwrap();
    host_task.await.unwrap().unwrap();
    assert!(report.frames_delivered > 0);
    if cfg!(feature = "webrtc") {
        assert_eq!(sink.count(), report.frames_delivered);
        assert!(report.first_frame.is_some() && report.screen.is_some());
    } else {
        assert_eq!(sink.count(), 0);
        assert_eq!(report.first_frame, None);
        assert_eq!(report.max_gap, Duration::ZERO);
        assert!(report.screen.is_none());
    }
}

/// 低码率下的发送节奏。RTC 由原生 pacer 负责，旧构建显式打开实验开关。
#[tokio::test(flavor = "multi_thread")]
async fn paced_session_delivers_frames() {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let mut opts = HostOptions::new(session_h264(&p.host_id, &policy), 30, temp_dir("paced"));
    opts.pacing = !cfg!(feature = "webrtc");
    // 起步码率很低：大帧要靠发送节奏分几次发出
    opts.start_bps = 100_000;
    opts.max_bps = 150_000;
    let host_task = tokio::spawn(host::serve(
        host_link,
        opts,
        Box::new(DemoDesktop::new(1280, 720, 1).with_script(vec![(Workload::Typing, 40)])),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session_h264(&p.ctrl_id, &policy),
            deadline_us: host::FRAME_DEADLINE_US,
            duration: Some(Duration::from_secs(4)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    )
    .await
    .unwrap();
    let host_report = host_task.await.unwrap().unwrap();
    assert_eq!(report.end, "到达时长上限");
    assert!(host_report.frames_sent > 0);
    assert!(report.frames_delivered > 0, "{report:?}");
    assert!(report.screen.is_some());
}

/// 用原始 Hello 模拟旧控制端，不能让本机的协商逻辑替它补齐能力。
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_without_the_required_media_protocol_is_refused() {
    use peerdesk_core::proto::{Control, Purpose, RejectReason, VERSION};
    use peerdesk_net::stream::{read_control, write_control, write_kind, StreamKind};

    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let host_task = tokio::spawn(host::admit(
        host_link,
        HostOptions::new(session_h264(&p.host_id, &policy), 30, temp_dir("old-peer")),
        |purpose| async move {
            assert!(
                !cfg!(feature = "webrtc") || !purpose.picture(),
                "拒绝旧客户端前不能占用屏幕和输入设备"
            );
            Ok(())
        },
    ));
    let (mut send, mut recv) = ctrl_link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    let hello = Control::Hello {
        version: VERSION,
        device_id: p.ctrl_id.device_id(),
        caps: if cfg!(feature = "webrtc") {
            Caps::H264.with(Caps::TRANSPORT_CC) // 只支持旧视频传输
        } else {
            Caps::H264 // 连旧协议要求的到达报告也没有
        },
        region: "test".into(),
        suites: vec![Suite::Aes256Gcm],
        purpose: Purpose::PICTURE,
    };
    write_control(&mut send, &hello).await.unwrap();
    if cfg!(feature = "webrtc") {
        tokio::time::timeout(Duration::from_secs(5), ctrl_link.closed())
            .await
            .unwrap();
        assert_eq!(
            ctrl_link.refused_reason().as_deref(),
            Some(host::PEER_TOO_OLD)
        );
    } else {
        assert!(matches!(
            read_control(&mut recv).await.unwrap(),
            Control::Accept { .. }
        ));
        assert_eq!(
            read_control(&mut recv).await.unwrap(),
            Control::Reject {
                reason: RejectReason::Version
            }
        );
        ctrl_link.close("bye");
    }
    let host_end = host_task.await.unwrap();
    let Err(NetError::Connect(why)) = host_end else {
        panic!("被控端应当拒绝：{host_end:?}");
    };
    assert_eq!(why, host::PEER_TOO_OLD);
    assert!(
        why.contains("版本") && why.contains("升级"),
        "原因要写明版本不兼容、要升级：{why}"
    );
    assert_eq!(
        peerdesk_net::reason::Reason::of_error(&NetError::Connect(why)),
        peerdesk_net::reason::Reason::Version
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_fingerprint_is_refused() {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let addr = p.host_node.local_addr().unwrap();
    let wrong = p.ctrl_id.fingerprint(); // 不是被控端的指纹
    let (c, _h) = tokio::join!(
        p.ctrl_node.connect(addr, Some(&wrong)),
        p.host_node.accept()
    );
    match c {
        Err(NetError::PinMismatch { expected, actual }) => {
            assert_eq!(expected, peerdesk_net::identity::to_hex(&wrong));
            assert_eq!(
                actual,
                peerdesk_net::identity::to_hex(&p.host_id.fingerprint())
            );
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn disjoint_cipher_policies_cannot_connect() {
    let p = pair(
        &Policy::custom(&[Suite::Aes256Gcm]).unwrap(),
        &Policy::custom(&[Suite::ChaCha20Poly1305]).unwrap(),
    );
    let addr = p.host_node.local_addr().unwrap();
    let (c, h) = tokio::join!(p.ctrl_node.connect(addr, None), p.host_node.accept());
    assert!(matches!(c, Err(NetError::Connect(_))), "{c:?}");
    assert!(matches!(h, Some(Err(NetError::Connect(_)))), "{h:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn each_single_suite_policy_connects() {
    for suite in [Suite::Aes128Gcm, Suite::Aes256Gcm, Suite::ChaCha20Poly1305] {
        let policy = Policy::custom(&[suite]).unwrap();
        let p = pair(&policy, &policy);
        let (host_link, ctrl_link) = links(&p).await;
        ctrl_link
            .send(peerdesk_core::proto::Channel::Video, b"ping")
            .unwrap();
        let (header, payload) = host_link.recv().await.unwrap();
        assert_eq!(header.channel, peerdesk_core::proto::Channel::Video);
        assert_eq!(payload, b"ping");
        ctrl_link.close("done");
        assert!(host_link.closed().await.contains("done"));
        assert!(matches!(host_link.recv().await, Err(NetError::Closed(_))));
        assert!(matches!(
            host_link.send(header.channel, b"x"),
            Err(NetError::Closed(_))
        ));
        assert!(matches!(
            host_link.open_stream().await,
            Err(NetError::Closed(_))
        ));
        assert!(matches!(
            host_link.accept_stream().await,
            Err(NetError::Closed(_))
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn application_level_rejection_and_protocol_errors() {
    // TLS 能连上（都有 aes-256），但应用层版本不同的情况用伪造的 Hello 模拟
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&p.host_id, &policy), 30, temp_dir("rej")),
        Box::new(DemoDesktop::new(320, 240, 1).with_limit(5)),
        Box::new(Recorder::default()),
    ));
    let (mut send, mut recv) = ctrl_link.open_stream().await.unwrap();
    use peerdesk_net::stream::{read_control, write_control, write_kind, StreamKind};
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    let hello = peerdesk_core::proto::Control::Hello {
        version: 0,
        device_id: 1,
        caps: picture::caps(Caps::H264),
        region: "x".into(),
        suites: vec![Suite::Aes256Gcm],
        purpose: peerdesk_core::proto::Purpose::PICTURE,
    };
    write_control(&mut send, &hello).await.unwrap();
    let reply = read_control(&mut recv).await.unwrap();
    assert_eq!(
        reply,
        peerdesk_core::proto::Control::Reject {
            reason: peerdesk_core::proto::RejectReason::Version
        }
    );
    ctrl_link.close("bye");
    assert!(matches!(
        host_task.await.unwrap(),
        Err(NetError::Connect(_))
    ));

    // 第一条流不是控制流
    let (host_link, ctrl_link) = links(&p).await;
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&p.host_id, &policy), 30, temp_dir("rej2")),
        Box::new(DemoDesktop::new(320, 240, 1).with_limit(5)),
        Box::new(Recorder::default()),
    ));
    let (mut send, _recv) = ctrl_link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::File).await.unwrap();
    assert_eq!(
        host_task.await.unwrap(),
        Err(NetError::Protocol("第一条流必须是控制流"))
    );

    // 帧率为 0
    let (host_link, _ctrl_link) = links(&p).await;
    let result = host::serve(
        host_link,
        HostOptions::new(session(&p.host_id, &policy), 0, temp_dir("rej3")),
        Box::new(DemoDesktop::new(320, 240, 1).with_limit(0)),
        Box::new(Recorder::default()),
    )
    .await;
    assert_eq!(result, Err(NetError::Protocol("帧率不能为 0")));
}

#[tokio::test(flavor = "multi_thread")]
async fn controller_reports_rejection() {
    // 被控端只允许不加密以外的套件，控制端应用层策略与之不相交：
    // 两端 TLS 都用 recommended，但应用层握手里被控端的策略更严格。
    let tls = Policy::recommended();
    let p = pair(&tls, &tls);
    let (host_link, ctrl_link) = links(&p).await;
    let strict = Policy::custom(&[Suite::Aes128Gcm]).unwrap();
    let only_chacha = Policy::custom(&[Suite::ChaCha20Poly1305]).unwrap();
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session(&p.host_id, &strict), 30, temp_dir("cr")),
        Box::new(DemoDesktop::new(320, 240, 1).with_limit(5)),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let result = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&p.ctrl_id, &only_chacha),
            deadline_us: 1,
            duration: None,
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    )
    .await;
    match result {
        Err(NetError::Connect(why)) => assert!(why.contains("NoCommonSuite"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert!(host_task.await.unwrap().is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn connecting_to_nothing_fails_and_closed_endpoint_stops_accepting() {
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let node = Node::bind(any(), &id, &policy).unwrap();
    // 没有人监听的端口
    let dead: SocketAddr = ([127, 0, 0, 1], 9).into();
    let started = std::time::Instant::now();
    let result = node.connect(dead, None).await;
    assert!(
        matches!(result, Err(NetError::Timeout(_) | NetError::Connect(_))),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(12));
    node.close();
    assert!(node.accept().await.is_none());
    // 端口被占用
    let taken = Node::bind(any(), &id, &policy).unwrap();
    assert!(matches!(
        Node::bind(taken.local_addr().unwrap(), &id, &policy),
        Err(NetError::Io(_))
    ));
    // 身份文件损坏：证书和私钥不是合法的 DER
    let broken_dir = temp_dir("broken-id");
    std::fs::write(broken_dir.join("identity.crt"), b"not a certificate").unwrap();
    std::fs::write(broken_dir.join("identity.key"), b"not a key").unwrap();
    let broken = Identity::load_or_create(&broken_dir).unwrap();
    assert!(matches!(
        Node::bind(any(), &broken, &policy),
        Err(NetError::Tls(_))
    ));
    let _ = std::fs::remove_dir_all(broken_dir);
    // 策略里没有加密套件
    assert!(matches!(
        Node::bind(any(), &id, &Policy::none()),
        Err(NetError::Tls(_))
    ));
    assert!(format!("{taken:?}").contains("Node"));
}

#[tokio::test(flavor = "multi_thread")]
async fn transport_benchmark_runs() {
    let result = bench::compare(300, 1100).await.unwrap();
    assert_eq!(result.packets, 300);
    // 回环上不应丢包
    assert_eq!(result.udp.received, 300);
    assert!(result.quic.received >= 290, "{result:?}");
    assert!(result.udp.p50_us <= result.udp.p99_us);
    assert!(result.quic.p99_us < 200_000, "{result:?}");
}

/// 画面静止时网络上几乎没有流量：这是“静止不发”在真实连接上的验证，不只是仿真里的数字。
#[tokio::test(flavor = "multi_thread")]
async fn idle_screen_costs_almost_nothing_on_the_wire() {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    // 同一条连接上取增量，避免把迟到的首个 RTP 统计快照算作静止开销。
    let with_link = |id: &Identity| SessionConfig {
        caps: picture::caps(Caps::FILE_BROWSE),
        ..session(id, &policy)
    };
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(with_link(&p.host_id), 30, temp_dir("idle")),
        Box::new(DemoDesktop::new(640, 360, 1).with_script(vec![])),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let (links, mut current) = tokio::sync::watch::channel(None);
    let sink = CountSink::new();
    let ctrl_task = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: with_link(&p.ctrl_id),
            deadline_us: 200_000,
            duration: Some(Duration::from_millis(6500)),
            clipboard: None,
            on_established: None,
            on_link: Some(controller::LinkHook(Arc::new(move |link| {
                let _ = links.send_replace(link);
            }))),
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(sink.clone()),
        rx,
        None,
    ));
    let link = current
        .wait_for(Option::is_some)
        .await
        .unwrap()
        .clone()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(sink.count() > 0, "静止窗口开始前尚未呈现首屏");
    let start = link.now();
    let (tx, rx) = link.wire_bytes();
    tokio::time::sleep(Duration::from_secs(4)).await;
    let (sent, received) = link.wire_bytes();
    let elapsed = link.now().since(start);
    assert!(!link.is_closed(), "静止窗口内连接提前关闭");
    let report = ctrl_task.await.unwrap().unwrap();
    host_task.await.unwrap().unwrap();
    assert_eq!(report.end, "到达时长上限");
    assert!(report.screen.is_some());
    assert!(rx > 0 && tx > 0);
    if cfg!(feature = "webrtc") {
        // 首屏媒体字节需要出现在原生统计里，不能只拿到业务 QUIC 的保活计数。
        assert!(received >= report.video_bytes && report.video_bytes > 0);
    }
    let bytes = (sent - tx) + (received - rx);
    // 双向总量，保留静止 5 kbps（625 字节/秒）的原始门槛。
    assert!(
        bytes * 1_000_000 < 625 * elapsed,
        "静止 {elapsed} 微秒共 {bytes} 字节（上行 {}，下行 {}）",
        sent - tx,
        received - rx
    );
}

/// 亮度 PSNR（dB）。
fn luma_psnr(a: &peerdesk_core::screen::Screen, b: &peerdesk_core::screen::Screen) -> f64 {
    let luma = |p: u32| {
        0.299 * f64::from((p >> 16) & 0xff)
            + 0.587 * f64::from((p >> 8) & 0xff)
            + 0.114 * f64::from(p & 0xff)
    };
    let sum: f64 = a
        .pixels()
        .iter()
        .zip(b.pixels())
        .map(|(x, y)| (luma(*x) - luma(*y)).powi(2))
        .sum();
    let mse = sum / a.pixels().len() as f64;
    10.0 * (255.0 * 255.0 / mse.max(1e-9)).log10()
}

/// 记录线程异步改名。两端都必须在限时内只留下完整记录。
async fn finished_record(dir: &Path) -> Vec<u8> {
    for _ in 0..200 {
        let names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        if let [name] = names.as_slice() {
            if peerdesk_core::record::classify(name) == Some(FileState::Finished) {
                return std::fs::read(dir.join(name)).unwrap();
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("未得到唯一的完整记录：{}", dir.display());
}

/// 会报告变化计数的画面来源：被控端靠计数判断画面变没变，不再整屏比较。
struct Counted {
    inner: DemoDesktop,
    seq: u64,
}

impl host::ScreenSource for Counted {
    fn frame(&mut self) -> Option<peerdesk_core::frame::Frame> {
        self.seq += 1;
        self.inner.frame()
    }

    fn change_seq(&self) -> Option<u64> {
        // 前 12 次采集每两次才变一次，之后计数冻结。继续采集以便交付在途帧，
        // 即使底层合成画面仍在变，也不能绕过计数器把它们当作新源。
        Some(self.seq.min(12) / 2)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sources_with_a_change_counter_are_encoded_only_when_it_moves() {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let dir = temp_dir("seq");
    let records = dir.join("records");
    let host_task = tokio::spawn(host::serve(
        host_link,
        // 预算给足：第一幅画面一帧发完，帧数只取决于变化计数。
        HostOptions {
            start_bps: 50_000_000,
            max_bps: 50_000_000,
            record: Some(RecordSetup {
                dir: records.clone(),
                retention: Retention::default(),
                program_version: None,
                commit: None,
            }),
            ..HostOptions::new(session(&p.host_id, &policy), 30, dir.clone())
        },
        Box::new(Counted {
            inner: DemoDesktop::new(320, 240, 1),
            seq: 0,
        }),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&p.ctrl_id, &policy),
            deadline_us: host::FRAME_DEADLINE_US,
            duration: Some(Duration::from_millis(1500)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    )
    .await
    .unwrap();
    let host_report = host_task.await.unwrap().unwrap();
    assert_eq!(host_report.end, peerdesk_net::reason::PEER_ENDED);
    assert!(report.frames_delivered >= 2 && report.screen.is_some());
    let log = Recording::parse(&finished_record(&records).await).unwrap();
    assert_eq!(log.count(peerdesk_core::record::Kind::Gap), 0);
    // 同源补清不算新画面。首次关键帧加 6 次变化是上界。
    let content = log
        .frames()
        .filter(|(_, f)| f.sent_bytes().is_some() && f.class != FrameClass::Refine)
        .count();
    assert!((2..=7).contains(&content), "内容帧 {content}");
    if !cfg!(feature = "webrtc") {
        assert!((2..=7).contains(&host_report.frames_sent));
        assert!(report.frames_delivered <= u64::from(host_report.frames_sent));
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// 控制端窗口只有 320×180：被控端照样按原尺寸编码（业内做法：按原分辨率传，控制端显卡缩放，文字最清楚；
/// 只有网络不够、按比例缩小时才放进窗口）。开始的半分辨率阶段按窗口大小编。
#[tokio::test(flavor = "multi_thread")]
async fn host_encodes_native_size_even_in_a_small_window() {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let with_view = |id: &Identity| SessionConfig {
        caps: picture::caps(Caps::H264.with(Caps::VIEW_SIZE)),
        ..session_h264(id, &policy)
    };
    // 一直在打字：画面不停变化
    let desktop = DemoDesktop::new(640, 360, 1).with_script(vec![(Workload::Typing, 1000)]);
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(with_view(&p.host_id), 30, temp_dir("view")),
        Box::new(desktop),
        Box::new(Recorder::default()),
    ));
    let (_view_tx, view_rx) = tokio::sync::watch::channel((320u16, 180u16));
    let (_tx, rx) = mpsc::channel(1);
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: with_view(&p.ctrl_id),
            deadline_us: 200_000,
            duration: Some(Duration::from_millis(1500)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: Some(view_rx),
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    )
    .await
    .unwrap();
    let _ = host_task.await.unwrap().unwrap();
    let seen = report.screen.unwrap();
    assert_eq!((seen.width(), seen.height()), (640, 360));
}

/// 显卡画面的来源（模拟 ScreenCaptureKit）：按会话告诉的编码尺寸交 NV12 画面，记下每次要的尺寸。
struct GpuSource {
    native: (u16, u16),
    target: (u16, u16),
    targets: Arc<Mutex<Vec<(u16, u16)>>>,
    frames: u32,
}

impl host::ScreenSource for GpuSource {
    fn frame(&mut self) -> Option<peerdesk_core::frame::Frame> {
        use peerdesk_core::frame::{Frame, Nv12, TestGpuFrame};
        self.frames += 1;
        let (w, h) = (usize::from(self.target.0), usize::from(self.target.1));
        // 每帧亮度不同：画面一直在变
        let luma = u8::try_from(16 + self.frames % 200).unwrap();
        let mut data = vec![luma; w * h];
        data.extend(std::iter::repeat_n(128u8, w * h / 2));
        let nv12 = Nv12::new(self.target.0, self.target.1, data).unwrap();
        Some(Frame::Gpu(Arc::new(TestGpuFrame::new(nv12))))
    }

    fn change_seq(&self) -> Option<u64> {
        Some(u64::from(self.frames))
    }

    fn native_size(&self) -> Option<(u16, u16)> {
        Some(self.native)
    }

    fn set_target_size(&mut self, size: (u16, u16)) {
        self.target = size;
        self.targets.lock().unwrap().push(size);
    }
}

/// NV12 已有原尺寸时不应短暂降半。实时会话应立即请求原尺寸，旧路径允许先交半尺寸。
#[tokio::test(flavor = "multi_thread")]
async fn gpu_frames_are_captured_at_the_encode_size() {
    show_logs();
    check_gpu_capture((640, 360)).await;
    check_gpu_capture((320, 180)).await;
}

// 这里没有硬件编码器，软件编码器读回一次 NV12。
async fn check_gpu_capture(first: (u16, u16)) {
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let targets = Arc::new(Mutex::new(Vec::new()));
    let source = GpuSource {
        native: (640, 360),
        target: first,
        targets: Arc::clone(&targets),
        frames: 0,
    };
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session_h264(&p.host_id, &policy), 30, temp_dir("gpu")),
        Box::new(source),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let report = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session_h264(&p.ctrl_id, &policy),
            deadline_us: 200_000,
            duration: Some(Duration::from_millis(1500)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    )
    .await
    .unwrap();
    let host_report = host_task.await.unwrap().unwrap();
    let asked = targets.lock().unwrap().clone();
    let target = if cfg!(feature = "webrtc") {
        (640, 360)
    } else {
        first
    };
    assert_eq!(asked.first(), Some(&target), "首个采集目标：{asked:?}");
    assert_eq!(asked.last(), Some(&(640, 360)), "最后恢复原尺寸：{asked:?}");
    assert!(
        report.frames_delivered > 5,
        "送达 {}；被控端发出 {} 帧、{} 字节，结束：{}",
        report.frames_delivered,
        host_report.frames_sent,
        host_report.video_bytes,
        host_report.end
    );
    let seen = report.screen.unwrap();
    assert_eq!((seen.width(), seen.height()), (640, 360));
}

/// 被控端会话记录：真实的会话循环（QUIC 回环、H.264 编码线程、控制端的反馈）写出一份记录，
/// 能完整读回，条数和被控端自己报告的次数对得上；写的过程中是 `.part`，结束后改成正式文件名。
#[tokio::test(flavor = "multi_thread")]
async fn the_host_session_writes_a_recording_that_matches_its_report() {
    use peerdesk_core::record::{EndReason, Kind, Role};
    use peerdesk_core::record::{Previous, PreviousReason, ViewResult};
    use peerdesk_net::recorder::ViewRecordSetup;
    let policy = Policy::recommended();
    let p = pair(&policy, &policy);
    let (host_link, ctrl_link) = links(&p).await;
    let dir = temp_dir("record");
    let records = dir.join("records");
    let desktop = DemoDesktop::new(640, 360, 1).with_script(vec![(Workload::Typing, 1000)]);
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions {
            record: Some(RecordSetup {
                dir: records.clone(),
                retention: Retention::default(),
                program_version: Some("0.0.0-test".into()),
                commit: Some("abc1234".into()),
            }),
            ..HostOptions::new(
                session_h264(&p.host_id, &policy),
                30,
                temp_dir("record-recv"),
            )
        },
        Box::new(desktop),
        Box::new(Recorder::default()),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let visit_id = [0x5a; 16];
    let ctrl_records = dir.join("ctrl-records");
    let creport = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: Some(ViewRecordSetup {
                setup: RecordSetup {
                    dir: ctrl_records.clone(),
                    retention: Retention::default(),
                    program_version: Some("0.0.0-test".into()),
                    commit: Some("abc1234".into()),
                },
                visit_id,
                previous: Some(Previous {
                    session_id: [7; 16],
                    reason: PreviousReason::Upgraded,
                }),
            }),
            session: session_h264(&p.ctrl_id, &policy),
            deadline_us: 200_000,
            duration: Some(Duration::from_millis(2500)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    )
    .await
    .unwrap();
    let report = host_task.await.unwrap().unwrap();
    assert_eq!(report.end, peerdesk_net::reason::PEER_ENDED);
    let bytes = finished_record(&records).await;
    let rec = Recording::parse(&bytes).unwrap();
    assert_eq!(rec.meta.role, Role::Host);
    assert_eq!(rec.meta.codec.as_deref(), Some("h264"));
    assert_eq!(rec.meta.commit.as_deref(), Some("abc1234"));
    assert_eq!(rec.meta.fps, Some(30));
    assert!(rec.meta.caps.is_some() && rec.meta.os.is_some());
    let st = rec.stats;
    assert_eq!(
        (
            st.bad_blocks,
            st.bad_records,
            st.unknown_records,
            st.skipped_bytes
        ),
        (0, 0, 0, 0)
    );
    assert!(!st.truncated_tail && rec.count(Kind::Gap) == 0);
    let end = rec.end().expect("正常收尾应当有结束记录");
    assert!(
        matches!(end.reason, EndReason::Normal | EndReason::PeerQuit),
        "{:?}",
        end.reason
    );
    // 原生轨逐帧记录已交接的编码输出。实际发帧数独立采样，只能作为下界。
    let sent: Vec<_> = rec
        .frames()
        .map(|(_, f)| f)
        .filter(|f| f.sent_bytes().is_some())
        .collect();
    assert!(sent.len() > 10, "{}", sent.len());
    let sampled = usize::try_from(report.frames_sent).unwrap();
    if cfg!(feature = "webrtc") {
        assert_eq!(rec.meta.estimator.as_deref(), Some("googcc"));
        assert!(Caps(rec.meta.caps.unwrap()).rtc_h264());
        assert!(sampled > 10 && sampled <= sent.len(), "RTP 发帧 {sampled}");
        assert_eq!(
            (sent[0].size, sent[0].scale_permille),
            (Some((640, 360)), Some(1000))
        );
    } else {
        assert_eq!(sent.len(), sampled);
        assert_eq!(
            (sent[0].size, sent[0].scale_permille),
            (Some((320, 180)), Some(500))
        );
    }
    assert!(sent[1..]
        .iter()
        .all(|f| f.size == Some((640, 360)) && f.scale_permille == Some(1000)));
    assert!(sent
        .iter()
        .all(|f| f.budget_bytes.is_some() && f.timing.is_some()));
    assert_eq!(
        sent.iter()
            .filter_map(|f| f.sent_bytes())
            .map(u64::from)
            .sum::<u64>(),
        report.video_bytes
    );
    for (i, f) in sent.iter().enumerate() {
        assert_eq!(usize::try_from(f.frame_id).unwrap(), i + 1);
    }
    assert!(rec.count(Kind::Transport) >= 2);
    assert_eq!(rec.count(Kind::Transport), rec.count(Kind::Input));
    if cfg!(feature = "webrtc") {
        // RTP 的反馈、重传和带宽估算不应生成旧协议的虚假观测。
        for kind in [
            Kind::Feedback,
            Kind::Retransmit,
            Kind::Measure,
            Kind::Decision,
        ] {
            assert_eq!(rec.count(kind), 0, "{kind:?}");
        }
    } else {
        assert!(rec.count(Kind::Feedback) > 10);
        let lost: u64 = rec
            .retransmits()
            .map(|(_, r)| u64::from(r.lost_frames))
            .sum();
        assert_eq!(lost, u64::from(report.frames_repaired));
        assert_eq!(rec.count(Kind::Retransmit), rec.count(Kind::Transport));
    }
    // 真实会话的记录大小（对照设计 1.6 节的估计）
    eprintln!(
        "真实会话 {:.1} 秒：{} 字节，每秒 {:.0} 字节；反馈 {}、帧 {}、汇总各 {}",
        end.duration_us as f64 / 1e6,
        bytes.len(),
        bytes.len() as f64 / (end.duration_us as f64 / 1e6),
        rec.count(Kind::Feedback),
        rec.count(Kind::Frame),
        rec.count(Kind::Transport)
    );
    let tally = |kind: Kind| {
        end.tallies
            .iter()
            .find(|t| t.kind == kind.code())
            .map(|t| (t.written, t.dropped))
    };
    assert_eq!(
        tally(Kind::Frame),
        Some((u64::try_from(rec.count(Kind::Frame)).unwrap(), 0))
    );
    // 控制端的记录：会话号和被控端的相同，访问号和上一份在文件头里；每帧的解码和交给界面都有记录
    let ctrl_bytes = finished_record(&ctrl_records).await;
    let crec = Recording::parse(&ctrl_bytes).unwrap();
    assert_eq!(crec.meta.role, Role::Controller);
    // Accept 还带有被控端的系统位。
    assert_eq!(
        Caps(crec.meta.caps.unwrap()),
        Caps(rec.meta.caps.unwrap()).with_os(peerdesk_core::proto::PeerOs::current())
    );
    assert!(!crec.stats.truncated_tail && crec.count(Kind::Gap) == 0);
    assert!(crec.meta.session_id.is_some());
    assert_eq!(
        crec.meta.session_id, rec.meta.session_id,
        "两端的会话号相同"
    );
    assert_eq!(crec.meta.visit_id, Some(visit_id));
    assert_eq!(rec.meta.visit_id, None, "被控端不知道访问号");
    assert_eq!(
        crec.meta.previous,
        Some(Previous {
            session_id: [7; 16],
            reason: PreviousReason::Upgraded
        })
    );
    let cend = crec.end().expect("控制端正常收尾应当有结束记录");
    assert!(matches!(
        cend.reason,
        EndReason::Normal | EndReason::PeerQuit
    ));
    let shown = crec
        .view_frames()
        .filter(|(_, v)| v.result == ViewResult::Shown)
        .count();
    assert_eq!(u64::try_from(shown).unwrap(), creport.frames_delivered);
    assert!(shown > 10);
    // 控制端看到的每个帧号，被控端都发过
    let host_ids: std::collections::HashSet<u32> = sent.iter().map(|f| f.frame_id).collect();
    assert!(crec
        .view_frames()
        .all(|(_, v)| host_ids.contains(&v.frame_id)));
    assert!(crec
        .view_frames()
        .all(|(_, v)| v.decode_us > 0 || v.result != ViewResult::Shown));
    assert!(crec.count(Kind::Transport) >= 2 && crec.count(Kind::Input) >= 2);
    assert_eq!(crec.stats.bad_blocks + crec.stats.bad_records, 0);
    // 两端帧号和采集到编码的计时可以独立核对。未知的带宽不能记成零。
    assert!(sent
        .iter()
        .all(|f| f.rate_bps.is_some() && f.interval_us.is_some()));
    assert!(sent.iter().any(|f| f.qp.is_some()), "软件编码器知道 QP");
    let base = crec
        .meta
        .clock_base_us
        .expect("控制端的文件头有链路时钟基准");
    if cfg!(feature = "webrtc") {
        assert!(sent
            .iter()
            .all(|f| f.link_bps != Some(0) && f.captured_ago_us.is_some()));
        assert!(crec
            .view_frames()
            .all(|(_, v)| v.first_packet_ago_us.is_none()));
    } else {
        assert!(sent.iter().all(|f| f.link_bps.is_some()));
        let measured: Vec<_> = rec.measures().filter(|(_, m)| !m.probe).collect();
        assert!(measured.len() > 5, "{}", measured.len());
        assert!(measured.iter().all(|(_, m)| host_ids.contains(&m.id)));
        assert!(measured
            .iter()
            .all(|(at, m)| m.first_send_ago_us.is_some_and(|ago| ago <= *at)));
        // 到达时间是控制端的链路时钟：减去基准就是控制端的记录时间，落在会话里
        let cend_us = cend.duration_us;
        assert!(measured
            .iter()
            .filter_map(|(_, m)| m.first_recv_us)
            .all(|r| { r >= base && r - base <= cend_us + 1_000_000 }));
        assert!(crec
            .view_frames()
            .all(|(at, v)| v.first_packet_ago_us.is_some_and(|ago| ago <= at)));
        assert!(rec.count(Kind::Decision) > 0 || rec.count(Kind::Measure) > 0);
    }
    // 同一台机器：两份记录的墙上时间差就是两端记录时间的差（见 pdsr_report 的对齐）
    if let Some(keep) = std::env::var_os("PEERDESK_KEEP_RECORDS") {
        let keep = PathBuf::from(keep);
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::write(keep.join("loopback-host.pdsr"), &bytes).unwrap();
        std::fs::write(keep.join("loopback-controller.pdsr"), &ctrl_bytes).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}
