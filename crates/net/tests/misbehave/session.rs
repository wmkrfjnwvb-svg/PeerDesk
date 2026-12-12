//! 真实 QUIC 回环，一端手工握手，验证两侧不会依赖另一侧的界面限制。
use super::*;
use peerdesk_core::proto::Purpose;
use peerdesk_core::stats::{HostStats, ViewFpsStatus, ViewPictureStatus};
use peerdesk_core::view_fps::ViewFps;
use peerdesk_core::view_picture::ViewPicture;
use peerdesk_net::controller::{LinkHook, QuietOptions};
use peerdesk_net::monitors::Monitor;
use std::sync::Arc;
use tokio::sync::watch;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

fn options(caps: Caps) -> ControllerOptions {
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

fn accept(purpose: Purpose, caps: Caps) -> Control {
    Control::Accept {
        suite: Suite::Aes256Gcm,
        session_id: 1,
        caps,
        name: String::new(),
        purpose,
    }
}

async fn request(link: &Link, purpose: Purpose) -> (SendStream, RecvStream) {
    let (mut send, recv) = link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    let mut msg = hello();
    if let Control::Hello {
        purpose: requested, ..
    } = &mut msg
    {
        *requested = purpose;
    }
    write_control(&mut send, &msg).await.unwrap();
    (send, recv)
}

async fn ping(send: &mut SendStream, recv: &mut RecvStream) {
    write_control(send, &Control::Pong { nonce: 1 })
        .await
        .unwrap();
    write_control(send, &Control::Ping { nonce: 2 })
        .await
        .unwrap();
    assert_eq!(
        timeout(WAIT, read_control(recv)).await.unwrap().unwrap(),
        Control::Pong { nonce: 2 }
    );
}

async fn rejected_stream(link: &Link, kind: StreamKind) {
    let (mut tx, mut rx) = link.open_stream().await.unwrap();
    write_kind(&mut tx, kind).await.unwrap();
    assert!(!matches!(
        timeout(WAIT, rx.read(&mut [0])).await.unwrap(),
        Ok(Some(_))
    ));
}

#[tokio::test]
async fn ordinary_listener_rejects_special_purposes_before_capture() {
    for (purpose, reason) in [
        (Purpose::SCROLL, "本机没有批准这个会话用途"),
        (Purpose::SINGLE_FILE, "单文件需要支持的系统和已认证的设备"),
    ] {
        let (_nodes, host, client) = links().await;
        let opts = HostOptions::new(cfg(), 30, temp_dir("special"));
        let _streams = request(&client, purpose).await;
        let admission = timeout(
            WAIT,
            host::admit::<(), _>(host, opts, |_| async {
                panic!("未经授权不应打开资源")
            }),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(matches!(admission, host::Admission::Refused(why) if why == reason));
    }
}

#[tokio::test]
async fn serve_surfaces_refusal_and_never_reuses_an_already_opened_screen_for_selection() {
    let (_nodes, host, client) = links().await;
    let mut opts = HostOptions::new(cfg(), 30, temp_dir("locked"));
    opts.view_only = true;
    let _streams = request(&client, Purpose::FILES).await;
    let desktop = || Box::new(DemoDesktop::new(320, 240, 1));
    assert_eq!(
        timeout(WAIT, host::serve(host, opts, desktop(), Box::new(Null)))
            .await
            .unwrap(),
        Err(NetError::Connect("被控端仅允许观看画面".into()))
    );

    let (_nodes, host, _client) = links().await;
    let mut opts = HostOptions::new(cfg(), 30, temp_dir("pre-open"));
    opts.monitors = vec![
        Monitor::new("A", 0, 0, 320, 240, 1.0),
        Monitor::new("B", 320, 0, 320, 240, 1.0),
    ];
    assert_eq!(
        timeout(WAIT, host::serve(host, opts, desktop(), Box::new(Null)))
            .await
            .unwrap(),
        Err(NetError::Protocol(
            "预先打开的画面来源不能协商选屏，请使用 admit"
        ))
    );
}

#[tokio::test]
async fn quiet_host_refuses_side_streams_and_preserves_the_exit_reason() {
    for quit in [false, true] {
        let (_nodes, host, client) = links().await;
        let opts = HostOptions::new(cfg(), 30, temp_dir("tools"));
        let task = tokio::spawn(host::serve(
            host,
            opts,
            Box::new(DemoDesktop::new(320, 240, 1)),
            Box::new(Null),
        ));
        let (mut send, mut recv) = request(&client, Purpose::FILES).await;
        assert!(matches!(
            read_control(&mut recv).await.unwrap(),
            Control::Accept {
                purpose: Purpose::FILES,
                ..
            }
        ));
        client.send(Channel::Control, b"old feedback").unwrap();
        client.send(Channel::Input, &[0xff; 9]).unwrap();
        client.send(Channel::Video, b"unexpected").unwrap();
        client.send_raw(vec![0; 30]).unwrap();
        for kind in [
            StreamKind::Power,
            StreamKind::View,
            StreamKind::Audio,
            StreamKind::Terminal,
        ] {
            rejected_stream(&client, kind).await;
        }
        ping(&mut send, &mut recv).await;
        let expected = if quit {
            client.close(peerdesk_net::node::QUIT_REASON);
            peerdesk_net::node::END_PEER_QUIT
        } else {
            write_control(&mut send, &Control::Bye).await.unwrap();
            peerdesk_net::reason::PEER_ENDED
        };
        let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
        assert_eq!(report.end, expected);
        assert_eq!(
            (
                report.bad_datagrams,
                report.frames_sent,
                report.input_events
            ),
            (3, 0, 0)
        );
    }
}

fn quiet(purpose: Purpose) -> QuietOptions {
    QuietOptions {
        session: SessionConfig {
            caps: cfg().caps.with(Caps::FILE_BROWSE),
            ..cfg()
        },
        purpose,
        on_established: None,
        on_link: None,
    }
}

#[tokio::test]
async fn restricted_or_downgraded_handshake_never_exposes_a_file_link() {
    let browse = cfg().caps.with(Caps::FILE_BROWSE);
    for (request, reply, caps, why) in [
        (
            Purpose::FILES,
            Purpose::VIEW_ONLY,
            browse,
            "被控端仅允许观看画面",
        ),
        (
            Purpose::SINGLE_FILE,
            Purpose::FILES,
            browse,
            "对端未协商单文件用途",
        ),
        (
            Purpose::SINGLE_FILE,
            Purpose::SINGLE_FILE,
            cfg().caps,
            "对端未协商单文件用途",
        ),
    ] {
        let (_nodes, host, client) = links().await;
        let mut opts = quiet(request);
        opts.on_link = Some(LinkHook(Arc::new(|_| panic!("不应交出连接"))));
        let task = tokio::spawn(controller::run_quiet(client, opts));
        let _streams = raw_host_handshake(&host, &accept(reply, caps)).await;
        assert_eq!(
            timeout(WAIT, task).await.unwrap().unwrap(),
            Err(NetError::Protocol(why))
        );
    }
}

#[tokio::test]
async fn file_controller_replies_to_ping_and_distinguishes_exit_from_bye() {
    for quit in [false, true] {
        let (_nodes, host, client) = links().await;
        let opts = quiet(Purpose::FILES);
        let reply = accept(opts.purpose, opts.session.caps);
        let task = tokio::spawn(controller::run_quiet(client, opts));
        let (mut send, mut recv) = raw_host_handshake(&host, &reply).await;
        host.send_raw(vec![0; 30]).unwrap();
        ping(&mut send, &mut recv).await;
        let expected = if quit {
            host.close(peerdesk_net::node::QUIT_REASON);
            peerdesk_net::node::END_PEER_QUIT
        } else {
            write_control(&mut send, &Control::Bye).await.unwrap();
            assert_eq!(
                timeout(WAIT, read_control(&mut recv))
                    .await
                    .unwrap()
                    .unwrap(),
                Control::Bye
            );
            host.close("done");
            peerdesk_net::reason::PEER_ENDED
        };
        let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
        assert!(report.honored);
        assert_eq!(report.end, expected);
    }
}

#[tokio::test]
async fn truncated_handshake_is_a_closed_stream_not_an_access_denial() {
    let (_nodes, host, client) = links().await;
    let task = tokio::spawn(controller::run_quiet(client, quiet(Purpose::FILES)));
    let (mut send, mut recv) = timeout(WAIT, host.accept_stream()).await.unwrap().unwrap();
    assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Control);
    assert!(matches!(
        read_control(&mut recv).await.unwrap(),
        Control::Hello { .. }
    ));
    send.write_all(&[0, 8, 1]).await.unwrap();
    send.finish().unwrap();
    assert!(matches!(
        timeout(WAIT, task).await.unwrap().unwrap(),
        Err(NetError::Closed(_))
    ));
}

fn view_caps() -> Caps {
    cfg()
        .caps
        .with(Caps::VIEW_SIZE)
        .with(Caps::VIEW_LIMIT)
        .with(Caps::HOST_STATS)
        .with(Caps::VIEW_FPS)
}

#[tokio::test]
async fn view_only_controller_refuses_upload_and_discards_even_queued_input() {
    // 即使对端同时声称支持文件管理，仍以仅观看为准。
    let caps = view_caps().with(Caps::FILE_BROWSE);
    for upload in [true, false] {
        let (_nodes, host, client) = links().await;
        let mut opts = options(caps);
        opts.on_link = Some(LinkHook(Arc::new(|_| panic!("不应交出连接"))));
        let (tx, rx) = mpsc::channel(1);
        tx.send(InputEvent::Key {
            code: 4,
            down: true,
        })
        .await
        .unwrap();
        let file = upload.then(|| Upload {
            root: temp_dir("restricted"),
            files: vec![FileMeta {
                path: "secret".into(),
                size: 1,
                mtime: 0,
            }],
        });
        let task = tokio::spawn(controller::run(client, opts, Box::new(Null), rx, file));
        let (mut send, _recv) = raw_host_handshake(&host, &accept(Purpose::VIEW_ONLY, caps)).await;
        if upload {
            assert_eq!(
                timeout(WAIT, task).await.unwrap().unwrap(),
                Err(NetError::Protocol("被控端仅允许观看画面"))
            );
            continue;
        }
        // 容量为 1，拿到下一个槽位表示挂起的按键确实已被消费。
        drop(timeout(WAIT, tx.reserve()).await.unwrap().unwrap());
        write_control(&mut send, &Control::Bye).await.unwrap();
        let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
        assert_eq!((report.input_sent, report.input_unacked), (0, 0));
        assert_eq!(report.end, peerdesk_net::reason::PEER_ENDED);
    }
}

#[tokio::test]
async fn picture_host_does_not_take_unnegotiated_view_commands() {
    let (_nodes, host, client) = links().await;
    let opts = HostOptions::new(cfg(), 30, temp_dir("no-view"));
    let task = tokio::spawn(host::serve(
        host,
        opts,
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Null),
    ));
    let (mut send, mut recv) = raw_controller_handshake(&client).await;
    rejected_stream(&client, StreamKind::View).await;
    ping(&mut send, &mut recv).await;
    write_control(&mut send, &Control::Bye).await.unwrap();
    let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(report.end, peerdesk_net::reason::PEER_ENDED);
}

struct PictureChoice(watch::Receiver<ViewPicture>);

impl ScreenSink for PictureChoice {
    fn present(&mut self, _: &peerdesk_core::frame::Picture) {}
    fn view_picture(&mut self) -> Option<watch::Receiver<ViewPicture>> {
        Some(self.0.clone())
    }
}

async fn record(recv: &mut RecvStream) -> [u8; 4] {
    let mut bytes = [0; 4];
    timeout(WAIT, recv.read_exact(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    bytes
}

#[tokio::test]
async fn resolution_and_picture_share_one_stream_only_after_picture_advertisement() {
    use peerdesk_core::policy::{Quality, UsageMode};
    let (_nodes, host, client) = links().await;
    let caps = view_caps();
    let mut opts = options(caps);
    let (size, dimensions) = watch::channel((0, 0xf002));
    opts.view = Some(dimensions);
    let (choice, selected) = watch::channel(ViewPicture {
        quality: Quality::Hd,
        mode: UsageMode::Design,
    });
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(
        client,
        opts,
        Box::new(PictureChoice(selected)),
        rx,
        None,
    ));
    let (mut send, _recv) = raw_host_handshake(&host, &accept(Purpose::PICTURE, caps)).await;
    let (_back, mut view) = timeout(WAIT, host.accept_stream()).await.unwrap().unwrap();
    assert_eq!(read_kind(&mut view).await.unwrap(), StreamKind::View);
    assert_eq!(record(&mut view).await, [0, 0, 0xf0, 2]);
    let mut stats = HostStats {
        fps_cap: 60,
        view_fps: Some(ViewFpsStatus {
            host_cap: 60,
            request: ViewFps::Adaptive,
        }),
        ..HostStats::default()
    };
    host.send(Channel::Control, b"invalid stats").unwrap();
    host.send(Channel::Control, &stats.encode().unwrap())
        .unwrap();
    // 老版只公告帧率。之后的尺寸记录不能被画质编号抢占。
    size.send((1280, 720)).unwrap();
    assert_eq!(record(&mut view).await, [5, 0, 2, 208]);
    stats.view_picture = Some(ViewPictureStatus {
        host: ViewPicture::default(),
        request: ViewPicture::default(),
        effective: ViewPicture::default(),
        max_bps: 4_000_000,
    });
    host.send(Channel::Control, &stats.encode().unwrap())
        .unwrap();
    assert_eq!(record(&mut view).await, [0, 0, 0xf2, 0x12]);
    choice.send(ViewPicture::default()).unwrap();
    assert_eq!(record(&mut view).await, [0, 0, 0xf2, 0]);
    write_control(&mut send, &Control::Bye).await.unwrap();
    let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(report.bad_datagrams, 1);
}

#[tokio::test]
async fn decoder_setup_failure_revokes_the_published_file_link() {
    let (_nodes, host, client) = links().await;
    let caps = cfg().caps.with(Caps::FILE_BROWSE);
    let mut opts = options(caps);
    let (published, mut events) = mpsc::unbounded_channel();
    opts.on_link = Some(LinkHook(Arc::new(move |link| {
        published.send(link.is_some()).unwrap()
    })));
    let decoder = controller::DecoderFactory(Arc::new(|| Err(NetError::Protocol("解码器不可用"))));
    assert_eq!(format!("{decoder:?}"), "DecoderFactory");
    opts.decoder = Some(decoder);
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(client, opts, Box::new(Null), rx, None));
    let _streams = raw_host_handshake(&host, &accept(Purpose::PICTURE, caps)).await;
    assert_eq!(
        timeout(WAIT, task).await.unwrap().unwrap(),
        Err(NetError::Protocol("解码器不可用"))
    );
    assert_eq!(events.try_recv(), Ok(true));
    assert_eq!(events.try_recv(), Ok(false));
    assert!(events.try_recv().is_err());
}

struct Selected(Monitor);

impl ScreenSink for Selected {
    fn present(&mut self, _: &peerdesk_core::frame::Picture) {}
    fn select_monitor(&mut self, list: &[Monitor]) -> Result<u8, NetError> {
        peerdesk_net::monitors::choose(list, Some(self.0))
    }
}

#[tokio::test]
async fn an_explicit_monitor_is_selected_before_opening_the_picture() {
    let (_nodes, host, client) = links().await;
    let caps = view_caps().with(Caps::MONITORS).with(Caps::CLIPBOARD);
    let left = Monitor::new("left", -320, 0, 320, 240, 1.0);
    let mut opts = HostOptions::new(cfg(), 30, temp_dir("select"));
    opts.session.caps = caps;
    opts.monitors = vec![Monitor::new("main", 0, 0, 640, 360, 1.0), left];
    let clipboard = || {
        peerdesk_net::clipsync::ClipboardHandle(Arc::new(
            peerdesk_net::clipsync::MemClipboard::default(),
        ))
    };
    opts.clipboard = Some(clipboard());
    let mut viewer = options(caps);
    viewer.clipboard = Some(clipboard());
    viewer.duration = Some(Duration::from_millis(1600));
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(
        client,
        viewer,
        Box::new(Selected(left)),
        rx,
        None,
    ));
    let admitted = timeout(
        WAIT,
        host::admit(host, opts, |purpose| async move { Ok(purpose) }),
    )
    .await
    .unwrap()
    .unwrap();
    let host::Admission::Accepted(session, Purpose::PICTURE) = admitted else {
        panic!("选屏握手失败");
    };
    assert_eq!(session.monitor(), 1);
    let source = DemoDesktop::new(320, 240, 1);
    let sent = timeout(
        WAIT,
        session.serve_picture(Box::new(source), Box::new(Null)),
    )
    .await
    .unwrap()
    .unwrap();
    let received = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert!(sent.frames_sent > 0 && received.first_frame.is_some());
    assert_eq!(received.bad_datagrams, 0);
}

#[tokio::test]
async fn scroll_downgrade_or_unconfirmed_action_is_not_a_success() {
    use peerdesk_core::changes::Rect;
    use peerdesk_net::scroll::{self, Direction, Step};
    let step = Step::new((1280, 720), Rect::new(10, 20, 32, 32), Direction::Down).unwrap();
    for purpose in [Purpose::PICTURE, Purpose::SCROLL] {
        let (_nodes, host, client) = links().await;
        let mut session = cfg();
        session.auth = peerdesk_core::auth::Auth::Password("authorized".into());
        let pin = *client.peer_fingerprint();
        let task = tokio::spawn(scroll::request(client, session, pin, step, Some([7; 32])));
        // 模拟只回显普通画面的旧端，或回显专用用途但最后明确拒绝的对端。
        let _streams = raw_host_handshake(&host, &accept(purpose, cfg().caps)).await;
        if purpose == Purpose::SCROLL {
            let (mut tx, mut rx) = timeout(WAIT, host.accept_stream()).await.unwrap().unwrap();
            assert_eq!(read_kind(&mut rx).await.unwrap(), StreamKind::View);
            tx.write_all(&[7; 32]).await.unwrap();
            let command = rx.read_to_end(46).await.unwrap();
            assert_eq!(command.len(), 46);
            assert!(command.ends_with(&[7; 32]));
            tx.write_all(&[0]).await.unwrap();
            tx.finish().unwrap();
        }
        assert!(matches!(
            timeout(WAIT, task).await.unwrap().unwrap(),
            Err(NetError::Protocol(_))
        ));
    }
}

#[path = "media_faults.rs"]
mod media_faults;

// 只停接收半流，保留发送半流。STOP_SENDING 与最后的 Ping 可以不同步，
// 因此持续到会话报告错误为止，不依赖固定睡眠假定消息已到。
async fn refuse_pongs<T>(
    mut send: SendStream,
    mut recv: RecvStream,
    mut task: tokio::task::JoinHandle<Result<T, NetError>>,
) -> T {
    ping(&mut send, &mut recv).await;
    recv.stop(0u32.into()).unwrap();
    timeout(WAIT, async {
        let mut timer = tokio::time::interval(Duration::from_millis(20));
        loop {
            tokio::select! {
                result = &mut task => return result.unwrap().unwrap(),
                _ = timer.tick() => {
                    if write_control(&mut send, &Control::Ping { nonce: 9 }).await.is_err() {
                        return task.await.unwrap().unwrap();
                    }
                }
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn file_session_ends_when_either_side_can_no_longer_reply_to_control() {
    let (_nodes, server, client) = links().await;
    let opts = HostOptions::new(cfg(), 30, temp_dir("stopped-host"));
    let host = tokio::spawn(host::serve(
        server,
        opts,
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Null),
    ));
    let (tx, mut rx) = request(&client, Purpose::FILES).await;
    assert!(matches!(
        read_control(&mut rx).await.unwrap(),
        Control::Accept {
            purpose: Purpose::FILES,
            ..
        }
    ));
    let report = refuse_pongs(tx, rx, host).await;
    assert!(report.end.starts_with("连接已关闭"), "{}", report.end);
    assert_eq!(report.frames_sent, 0);

    let (_nodes, server, client) = links().await;
    let opts = quiet(Purpose::FILES);
    let reply = accept(opts.purpose, opts.session.caps);
    let task = tokio::spawn(controller::run_quiet(client, opts));
    let (tx, rx) = raw_host_handshake(&server, &reply).await;
    let report = refuse_pongs(tx, rx, task).await;
    assert!(report.end.starts_with("连接已关闭"), "{}", report.end);
    assert!(report.honored);
}
