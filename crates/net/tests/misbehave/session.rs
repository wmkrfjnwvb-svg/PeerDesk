//! 真实 QUIC 回环，一端手工握手，验证两侧不会依赖另一侧的界面限制。
use super::*;
use peerdesk_core::proto::Purpose;
use peerdesk_net::controller::{LinkHook, QuietOptions};
use std::sync::Arc;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(5);

async fn request(link: &Link, purpose: Purpose) -> (SendStream, RecvStream) {
    let (mut send, recv) = link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    let mut msg = hello();
    if let Control::Hello {
        purpose: requested,
        caps,
        ..
    } = &mut msg
    {
        *requested = purpose;
        // File-only use must still work with no RTC capability.
        *caps = Caps::H264.with(Caps::TRANSPORT_CC);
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
async fn serve_surfaces_a_view_only_refusal() {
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
            caps: Caps::FILE_BROWSE,
            ..cfg()
        },
        purpose,
        on_established: None,
        on_link: None,
    }
}

#[tokio::test]
async fn restricted_or_downgraded_handshake_never_exposes_a_file_link() {
    let browse = Caps::FILE_BROWSE;
    for request in [Purpose::FILES, Purpose::TERMINAL] {
        let reply = Purpose::VIEW_ONLY;
        let caps = browse.with(Caps::TERMINAL);
        let why = "被控端仅允许观看画面";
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

#[tokio::test]
async fn decoder_setup_failure_never_publishes_the_file_link() {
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
    // Opening media precedes LinkHook. An unusable decoder must not let a
    // concurrent file operation see even a transient authorization.
    assert_eq!(
        events.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    );
}

/// 旧端可能同时声称允许文件浏览与仅观看。只读限制应当优先于能力位。
#[tokio::test]
async fn view_only_answer_blocks_an_already_queued_upload() {
    let (_nodes, host, client) = links().await;
    let caps = cfg().caps.with(Caps::FILE_BROWSE);
    let mut opts = options(caps);
    opts.on_link = Some(LinkHook(Arc::new(|_| panic!("不能分发文件连接"))));
    let upload = Upload {
        root: temp_dir("locked-upload"),
        files: vec![],
    };
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(
        client,
        opts,
        Box::new(Null),
        rx,
        Some(upload),
    ));
    let _streams = raw_host_handshake(&host, &accept(Purpose::VIEW_ONLY, caps)).await;
    assert_eq!(
        timeout(WAIT, task).await.unwrap().unwrap(),
        Err(NetError::Protocol("被控端仅允许观看画面"))
    );
}

#[cfg(feature = "webrtc")]
#[tokio::test]
async fn legacy_picture_peer_is_rejected_before_any_business_access() {
    let legacy = Caps::H264.with(Caps::TRANSPORT_CC).with(Caps::FILE_BROWSE);
    let (_nodes, host, client) = links().await;
    let opts = HostOptions::new(cfg(), 30, temp_dir("legacy"));
    let (mut send, _recv) = client.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    let mut request = hello();
    if let Control::Hello { caps, .. } = &mut request {
        *caps = legacy;
    }
    write_control(&mut send, &request).await.unwrap();
    let admitted = timeout(
        WAIT,
        host::admit::<(), _>(host, opts, |_| async {
            panic!("未协商 RTC 就分配了桌面")
        }),
    )
    .await
    .unwrap();
    assert!(matches!(admitted, Err(NetError::Connect(reason)) if reason == host::PEER_TOO_OLD));

    let (_nodes, host, client) = links().await;
    let mut opts = options(cfg().caps.with(Caps::FILE_BROWSE));
    opts.on_link = Some(LinkHook(Arc::new(|_| panic!("不能交出文件连接"))));
    opts.decoder = Some(controller::DecoderFactory(Arc::new(|| {
        panic!("不能回退解码器")
    })));
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(client, opts, Box::new(Null), rx, None));
    let _streams = raw_host_handshake(&host, &accept(Purpose::PICTURE, legacy)).await;
    assert_eq!(
        timeout(WAIT, task).await.unwrap().unwrap(),
        Err(NetError::Connect(host::PEER_TOO_OLD.into()))
    );
}
