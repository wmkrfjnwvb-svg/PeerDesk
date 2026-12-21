//! One production endpoint and a manually driven hostile peer. In RTC builds
//! this module lives inside net::rtc so the raw side can use the actual SDP,
//! ICE, authenticated stream binding and H.264 path.
#![allow(clippy::unwrap_used, clippy::panic)]

#[cfg(feature = "webrtc")]
use super::picture;
#[cfg(feature = "webrtc")]
use crate as net;
#[cfg(feature = "webrtc")]
#[path = "fixture.rs"]
mod fixture;
#[cfg(not(feature = "webrtc"))]
use super::{fixture::*, net};
#[cfg(feature = "webrtc")]
use fixture::*;

use net::controller::{self, LinkHook, Upload};
use net::demo::DemoDesktop;
use net::host::{self, HostOptions};
use net::stream::{read_control, read_kind, write_control, write_kind, StreamKind};
use net::Link;
use peerdesk_core::input::{InputEvent, InputReceiver};
use peerdesk_core::proto::{Caps, Channel, Control, Purpose};
use quinn::{RecvStream, SendStream};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

async fn raw_controller_handshake(link: &Link, advertised: Caps) -> (SendStream, RecvStream) {
    let (mut send, mut recv) = link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    let mut request = hello();
    if let Control::Hello { caps, .. } = &mut request {
        *caps = advertised;
    }
    write_control(&mut send, &request).await.unwrap();
    let Control::Accept { caps, purpose, .. } = read_control(&mut recv).await.unwrap() else {
        panic!("被控端未接受画面连接");
    };
    assert_eq!(purpose, Purpose::PICTURE);
    let common = caps.common(advertised);
    assert_eq!(common, advertised);
    link.set_peer_caps(common);
    (send, recv)
}

#[cfg(feature = "webrtc")]
async fn bind_host(link: &Arc<Link>) -> crate::rtc::Host {
    assert!(link.peer_caps().rtc_h264());
    let options = HostOptions::new(cfg(), 30, std::env::temp_dir());
    crate::rtc::start_host(link, &options).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn host_survives_a_hostile_controller() {
    let (_nodes, host_link, raw) = links().await;
    let mut session = cfg();
    if cfg!(feature = "webrtc") {
        session.caps = session.caps.with(Caps::HOST_STATS);
    }
    let advertised = session.caps;
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(session, 50, temp_dir("h1")),
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Null),
    ));
    let raw = Arc::new(raw);
    let (mut send, mut recv) = raw_controller_handshake(&raw, advertised).await;
    #[cfg(feature = "webrtc")]
    let mut viewer =
        crate::rtc::start_viewer(&raw, Box::new(peerdesk_media::H264Decoder::new().unwrap()))
            .await
            .unwrap();

    // 五个畸形或不该出现的数据报
    raw.send(Channel::Video, b"controller must not send video")
        .unwrap();
    raw.send(Channel::Cursor, b"x").unwrap();
    raw.send(Channel::Input, &[0xff; 9]).unwrap();
    raw.send_raw(vec![0u8; 30]).unwrap(); // 魔数不对
    raw.send(Channel::Control, b"not a feedback message")
        .unwrap();
    // 超过当前路径允许的数据报长度：本地丢掉这一片（相当于丢包），不当作错误、不断开会话
    // （窄带宽上路径 MTU 会被 QUIC 调小，原来当错误处理时会话直接断开）
    assert_eq!(raw.send_raw(vec![0u8; 60_000]), Ok(()));

    // 第二条控制流：被拒绝但不影响会话
    let (mut dup, mut dup_recv) = raw.open_stream().await.unwrap();
    write_kind(&mut dup, StreamKind::Control).await.unwrap();
    // 未知类型的流
    let (mut unknown, mut unknown_recv) = raw.open_stream().await.unwrap();
    unknown.write_all(&[77]).await.unwrap();
    for stream in [&mut dup_recv, &mut unknown_recv] {
        assert!(!matches!(
            timeout(WAIT, stream.read(&mut [0])).await.unwrap(),
            Ok(Some(_))
        ));
    }

    // 控制流上：Ping 得到 Pong；其他消息被忽略
    write_control(&mut send, &Control::Pong { nonce: 5 })
        .await
        .unwrap();
    write_control(&mut send, &hello()).await.unwrap();
    write_control(&mut send, &Control::Ping { nonce: 42 })
        .await
        .unwrap();
    assert_eq!(
        timeout(WAIT, read_control(&mut recv))
            .await
            .unwrap()
            .unwrap(),
        Control::Pong { nonce: 42 }
    );

    // 会话还活着：画面照常到达
    #[cfg(not(feature = "webrtc"))]
    {
        let (header, _) = timeout(WAIT, raw.recv()).await.unwrap().unwrap();
        assert_eq!(header.channel, Channel::Video);
    }
    #[cfg(feature = "webrtc")]
    {
        let frame = timeout(WAIT, viewer.recv()).await.unwrap().unwrap();
        let screen = frame.picture.to_screen().unwrap();
        let mut pixels = screen.pixels().iter();
        let first = pixels.next().unwrap();
        assert!(pixels.any(|p| p != first), "真实桌面不能是空白帧");
        // Native frames_sent is sampled once a second. Wait for actual
        // reports on the business connection and reject QUIC video there.
        timeout(WAIT, async {
            let mut snapshots = 0;
            let mut fresh_picture = false;
            while snapshots < 2 || !fresh_picture {
                tokio::select! {
                    message = raw.recv() => {
                        let (header, body) = message.unwrap();
                        assert_eq!(header.channel, Channel::Control);
                        let stats = peerdesk_core::stats::HostStats::decode(&body).unwrap();
                        assert_eq!(stats.profile, "webrtc");
                        snapshots += 1;
                    }
                    picture = viewer.recv() => {
                        fresh_picture |= picture.unwrap().frame_id > frame.frame_id;
                    }
                }
            }
        })
        .await
        .unwrap();
    }

    // 旧协议没有上述两轮统计，给被控端时间消费独立送达的数据报。
    #[cfg(not(feature = "webrtc"))]
    tokio::time::sleep(Duration::from_millis(600)).await;
    // 声称长度超限的控制消息：被控端结束会话，而不是去分配内存
    send.write_all(&5000u16.to_be_bytes()).await.unwrap();
    let report = timeout(WAIT, host_task).await.unwrap().unwrap().unwrap();
    assert_eq!(report.end, "对端结束会话");
    assert_eq!(report.bad_datagrams, 5);
    assert_eq!(report.input_events, 0);
    assert!(report.frames_sent > 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn controller_survives_a_hostile_host() {
    let (_nodes, raw, ctrl_link) = links().await;
    let (tx, rx) = mpsc::channel(8);
    let ctrl_task = tokio::spawn(controller::run(
        ctrl_link,
        controller::ControllerOptions {
            deadline_us: 30_000,
            ..options(cfg().caps)
        },
        Box::new(Null),
        rx,
        None,
    ));
    let raw = Arc::new(raw);
    let answer = accept(Purpose::PICTURE, cfg().caps);
    let (mut send, _recv) = raw_host_handshake(&raw, &answer).await;
    #[cfg(feature = "webrtc")]
    let _media = bind_host(&raw).await;

    // 分片头非法（总数为 0）
    raw.send(Channel::Video, &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0])
        .unwrap();
    // 视频头被截断
    raw.send(Channel::Video, &[1, 2, 3]).unwrap();
    // 输入确认长度不对
    raw.send(Channel::Input, &[1, 2, 3]).unwrap();
    // 不该出现的通道
    raw.send(Channel::File, b"x").unwrap();
    // 魔数不对
    raw.send_raw(vec![9u8; 40]).unwrap();
    // 帧上带输入序号的戳被截断
    raw.send(Channel::Control, &[peerdesk_core::reaction::TAG, 1, 0])
        .unwrap();
    // 只发一帧的前半：超过截止时间后作废
    raw.send(Channel::Video, &[0, 0, 0, 5, 0, 0, 0, 2, 0, 0, 0, 4, 1, 1])
        .unwrap();
    // 一帧完整送达，但内容不是合法的码流：解码失败，不影响会话
    let mut junk_frame = vec![0, 0, 0, 3, 0, 0, 0, 1, 0, 0, 0, 3];
    junk_frame.extend_from_slice(b"this is not a tile stream");
    raw.send(Channel::Video, &junk_frame).unwrap();
    // 控制流上不相关的消息被忽略
    write_control(&mut send, &Control::Ping { nonce: 1 })
        .await
        .unwrap();
    write_control(&mut send, &answer).await.unwrap();

    // 控制端的输入仍然能发出来
    tx.send(InputEvent::Key {
        code: 4,
        down: true,
    })
    .await
    .unwrap();
    timeout(WAIT, async {
        loop {
            let (header, payload) = raw.recv().await.unwrap();
            if header.channel == Channel::Input {
                assert_eq!(
                    InputReceiver::new().on_packet(&payload).unwrap(),
                    vec![InputEvent::Key {
                        code: 4,
                        down: true
                    }]
                );
                break;
            }
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    write_control(&mut send, &Control::Bye).await.unwrap();
    let report = timeout(WAIT, ctrl_task).await.unwrap().unwrap().unwrap();
    assert_eq!(report.end, "对端结束会话");
    assert_eq!(report.frames_delivered, 0);
    assert!(report.screen.is_none());
    if cfg!(feature = "webrtc") {
        // All four QUIC video messages are forbidden, even the complete
        // one. They cannot open the old reassembly/decoder path.
        assert_eq!(report.bad_datagrams, 8);
        assert_eq!((report.bad_frames, report.frames_expired), (0, 0));
        assert!(!report.trace.contains("frame_expired"));
    } else {
        assert_eq!(report.bad_datagrams, 6);
        assert_eq!(report.bad_frames, 1);
        // 半帧（帧 5）和缺失的参考帧 4 均超时。
        assert_eq!(report.frames_expired, 2);
        assert!(report.trace.contains("frame_expired"));
    }
    assert_eq!(report.input_sent, 1);
    assert_eq!(report.input_unacked, 1, "对端从不确认");
}

#[tokio::test(flavor = "multi_thread")]
async fn vanishing_host_revokes_the_published_file_link() {
    let (_nodes, raw, ctrl_link) = links().await;
    let raw = Arc::new(raw);
    let caps = cfg().caps.with(Caps::FILE_BROWSE);
    let mut opts = options(caps);
    let (published, mut events) = mpsc::unbounded_channel();
    opts.on_link = Some(LinkHook(Arc::new(move |link| {
        published.send(link.is_some()).unwrap()
    })));
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(ctrl_link, opts, Box::new(Null), rx, None));
    let _streams = raw_host_handshake(&raw, &accept(Purpose::PICTURE, caps)).await;
    #[cfg(feature = "webrtc")]
    let _media = bind_host(&raw).await;
    assert_eq!(timeout(WAIT, events.recv()).await.unwrap(), Some(true));
    raw.close("gone");
    let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert!(
        report.end.contains("gone") || report.end == "对端结束会话",
        "{}",
        report.end
    );
    assert_eq!(events.try_recv(), Ok(false));
    assert_eq!(
        events.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_is_abandoned_when_host_disappears_mid_transfer() {
    let (_nodes, raw, ctrl_link) = links().await;
    let src = temp_dir("big-src");
    std::fs::write(src.join("big.bin"), vec![3u8; 8 * 1024 * 1024]).unwrap();
    let files = net::fs_store::scan(&src, "big.bin").unwrap();
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(
        ctrl_link,
        options(cfg().caps),
        Box::new(Null),
        rx,
        Some(Upload {
            root: src.clone(),
            files,
        }),
    ));
    let raw = Arc::new(raw);
    let answer = accept(Purpose::PICTURE, cfg().caps);
    let (mut ctrl_send, _ctrl_recv) = raw_host_handshake(&raw, &answer).await;
    #[cfg(feature = "webrtc")]
    let _media = bind_host(&raw).await;
    // 接下文件流但一直不答复，然后让会话结束
    let (_file_send, mut file_recv) = timeout(WAIT, raw.accept_stream()).await.unwrap().unwrap();
    assert_eq!(read_kind(&mut file_recv).await.unwrap(), StreamKind::File);
    write_control(&mut ctrl_send, &Control::Bye).await.unwrap();
    let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(report.end, "对端结束会话");
    assert!(report.files.is_empty());
    let _ = std::fs::remove_dir_all(src);
}

#[tokio::test]
async fn view_only_answer_drains_queued_input_without_publishing_a_link() {
    let (_nodes, host, client) = links().await;
    let caps = cfg().caps.with(Caps::FILE_BROWSE);
    let mut opts = options(caps);
    opts.on_link = Some(LinkHook(Arc::new(|_| panic!("不能分发文件连接"))));
    let (tx, rx) = mpsc::channel(1);
    tx.send(InputEvent::ReleaseAll).await.unwrap();
    let task = tokio::spawn(controller::run(client, opts, Box::new(Null), rx, None));
    let host = Arc::new(host);
    let (mut send, _recv) = raw_host_handshake(&host, &accept(Purpose::VIEW_ONLY, caps)).await;
    #[cfg(feature = "webrtc")]
    let _media = bind_host(&host).await;
    // 队列仅容纳一项。等待原事件已处理，避免先断开造成假阳性。
    let _slot = timeout(WAIT, tx.reserve()).await.unwrap().unwrap();
    // Control-plane denial must hold on the wire as well as in the counter.
    assert!(timeout(Duration::from_millis(100), async {
        loop {
            let (header, _) = host.recv().await.unwrap();
            if header.channel == Channel::Input {
                return;
            }
        }
    })
    .await
    .is_err());
    write_control(&mut send, &Control::Bye).await.unwrap();
    let report = timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(report.end, "对端结束会话");
    assert_eq!((report.input_sent, report.input_unacked), (0, 0));
}
