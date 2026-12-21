//! 对端行为异常时的健壮性：畸形数据报、乱序的控制消息、中途消失、文件传输中止。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::time::Duration;

use peerdesk_core::file::{Deframer, FileMeta, FileMsg};
use peerdesk_core::proto::{Caps, Channel, Control};
use peerdesk_core::session::SessionConfig;
use peerdesk_net as net;
use peerdesk_net::controller::{self, ControllerOptions, Upload};
use peerdesk_net::demo::DemoDesktop;
use peerdesk_net::files::{receive_files, send_files};
use peerdesk_net::host::{self, HostOptions};
use peerdesk_net::reason::Reason;
use peerdesk_net::stream::{
    read_control, read_file_msgs, read_kind, write_control, write_file_msg, write_kind, StreamKind,
};
use peerdesk_net::{Link, NetError};
use quinn::{RecvStream, SendStream};
use tokio::sync::mpsc;

#[path = "misbehave/fixture.rs"]
mod fixture;
#[path = "support/picture.rs"]
mod picture;
use fixture::*;

// With WebRTC the same picture cases are registered inside rtc.rs so they can
// bind the real private media endpoint without making it part of the public API.
#[cfg(not(feature = "webrtc"))]
#[path = "misbehave/established.rs"]
mod established;

#[tokio::test(flavor = "multi_thread")]
async fn controller_handles_bad_handshake_answers_and_timeout() {
    // 应答既不是 Accept 也不是 Reject
    let (_n1, raw, ctrl_link) = links().await;
    let (_tx, rx) = mpsc::channel(1);
    let task = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: cfg(),
            deadline_us: 1,
            duration: None,
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Null),
        rx,
        None,
    ));
    let _streams = raw_host_handshake(&raw, &Control::Bye).await;
    assert_eq!(
        task.await.unwrap(),
        Err(NetError::Protocol("握手应答不是 Accept 或 Reject"))
    );

    // 被控端说我们的版本太旧（或它支持的最低版本比我们新）：用户看到要升级的说明
    for (reason, expect, kind) in [
        (
            peerdesk_core::proto::RejectReason::Version,
            "版本太旧",
            Reason::Version,
        ),
        (
            peerdesk_core::proto::RejectReason::Busy,
            "正在被其他设备控制",
            Reason::Busy,
        ),
        (
            peerdesk_core::proto::RejectReason::NoCommonSuite,
            "NoCommonSuite",
            Reason::Version,
        ),
    ] {
        let (_n, raw, ctrl_link) = links().await;
        let (_tx, rx) = mpsc::channel(1);
        let task = tokio::spawn(controller::run(
            ctrl_link,
            ControllerOptions {
                decoder: None,
                record: None,
                session: cfg(),
                deadline_us: 1,
                duration: None,
                clipboard: None,
                on_established: None,
                on_link: None,
                view: None,
                on_quality: None,
                audio: None,
            },
            Box::new(Null),
            rx,
            None,
        ));
        let _streams = raw_host_handshake(&raw, &Control::Reject { reason }).await;
        match task.await.unwrap() {
            Err(e @ NetError::Connect(_)) => {
                assert!(e.to_string().contains(expect), "{e}");
                assert_eq!(Reason::of_error(&e), kind, "{e}");
            }
            other => panic!("{other:?}"),
        }
    }

    // 对端一直不应答：超时
    let (_n3, raw, ctrl_link) = links().await;
    let (_tx, rx) = mpsc::channel(1);
    let started = std::time::Instant::now();
    let result = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: cfg(),
            deadline_us: 1,
            duration: None,
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Null),
        rx,
        None,
    )
    .await;
    assert_eq!(result, Err(NetError::Timeout("等待握手应答")));
    assert!(started.elapsed() < Duration::from_secs(8));
    drop(raw);
}

#[tokio::test(flavor = "multi_thread")]
async fn host_times_out_when_controller_never_opens_control_stream() {
    let (_nodes, host_link, _raw) = links().await;
    let result = host::serve(
        host_link,
        HostOptions::new(cfg(), 30, temp_dir("h2")),
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Null),
    )
    .await;
    assert_eq!(result, Err(NetError::Timeout("等待控制流")));
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_of_a_missing_file_fails_the_session_cleanly() {
    let (_nodes, host_link, ctrl_link) = links().await;
    let recv_root = temp_dir("h3");
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(cfg(), 30, recv_root.clone()),
        Box::new(DemoDesktop::new(320, 240, 1)),
        Box::new(Null),
    ));
    let (_tx, rx) = mpsc::channel(1);
    let ghost = FileMeta {
        path: "ghost.bin".into(),
        size: 10,
        mtime: 0,
    };
    let result = controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: cfg(),
            deadline_us: host::FRAME_DEADLINE_US,
            duration: Some(Duration::from_millis(100)),
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Null),
        rx,
        Some(Upload {
            root: temp_dir("empty-src"),
            files: vec![ghost],
        }),
    )
    .await;
    assert!(
        matches!(
            result,
            Err(NetError::Core(peerdesk_core::Error::Storage(_)))
        ),
        "{result:?}"
    );
    let report = host_task.await.unwrap().unwrap();
    assert!(
        report.files.iter().all(|f| f.outcome.is_none()),
        "{:?}",
        report.files
    );
    assert!(!recv_root.join("ghost.bin").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn file_stream_edge_cases() {
    let meta = |path: &str| FileMeta {
        path: path.into(),
        size: 3,
        mtime: 0,
    };

    // 接收方在答复前关闭了流
    let (_n1, acceptor, opener) = links().await;
    let src = temp_dir("fsrc");
    std::fs::write(src.join("a"), b"abc").unwrap();
    let silent = tokio::spawn(async move {
        let (mut send, mut recv) = acceptor.accept_stream().await.unwrap();
        read_kind(&mut recv).await.unwrap();
        send.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        acceptor
    });
    let result = send_files(&opener, &src, vec![meta("a")]).await;
    assert_eq!(
        result,
        Err(NetError::Closed("对端在答复前关闭了文件流".into()))
    );
    drop(silent.await.unwrap());

    // 接收方答复后、给出结果前关闭了流：文件没有结果
    let (_n2, acceptor, opener) = links().await;
    let quitter = tokio::spawn(async move {
        let (mut send, mut recv) = acceptor.accept_stream().await.unwrap();
        read_kind(&mut recv).await.unwrap();
        let mut deframer = Deframer::new();
        let offer = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
        assert!(matches!(offer[0], FileMsg::Offer { .. }));
        let answer = FileMsg::Answer {
            decisions: vec![peerdesk_core::file::Decision::Accept {
                offset: 0,
                prefix_hash: [0; 32],
            }],
        };
        write_file_msg(&mut send, &answer).await.unwrap();
        send.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        acceptor
    });
    let (results, bytes) = send_files(&opener, &src, vec![meta("a")]).await.unwrap();
    assert_eq!(results[0].outcome, None);
    assert_eq!(bytes, 3);
    drop(quitter.await.unwrap());

    // 发送方只发了 Offer 就结束：接收方正常返回，文件没有结果
    let (_n3, acceptor, opener) = links().await;
    let dst = temp_dir("fdst");
    let (mut send, _recv) = opener.open_stream().await.unwrap();
    write_file_msg(
        &mut send,
        &FileMsg::Offer {
            files: vec![meta("a")],
        },
    )
    .await
    .unwrap();
    send.finish().unwrap();
    let (s, r) = acceptor.accept_stream().await.unwrap();
    let results = receive_files(s, r, &dst, Caps(0)).await.unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].outcome, None);

    // 发送方给出不安全的路径：接收方中止并报错，目录之外不会被写入
    let (_n4, acceptor, opener) = links().await;
    let (mut send, mut recv) = opener.open_stream().await.unwrap();
    write_file_msg(
        &mut send,
        &FileMsg::Offer {
            files: vec![meta("../escape")],
        },
    )
    .await
    .unwrap();
    let (s, r) = acceptor.accept_stream().await.unwrap();
    let result = receive_files(s, r, &dst, Caps(0)).await;
    assert!(
        matches!(
            result,
            Err(NetError::Core(peerdesk_core::Error::UnsafePath(_)))
        ),
        "{result:?}"
    );
    let abort = read_file_msgs(&mut recv, &mut Deframer::new())
        .await
        .unwrap();
    assert!(matches!(abort[0], FileMsg::Abort { .. }));
    assert!(!dst.parent().unwrap().join("escape").exists());
    let _ = std::fs::remove_dir_all(src);
    let _ = std::fs::remove_dir_all(dst);
}

/// 控制端打开控制流后没发 Hello 就说再见：被控端报告“握手阶段结束”，不卡住。
#[tokio::test(flavor = "multi_thread")]
async fn controller_leaving_during_handshake_is_reported() {
    let (_nodes, host_link, raw) = links().await;
    let host_task = tokio::spawn(host::serve(
        host_link,
        HostOptions::new(cfg(), 30, temp_dir("bye")),
        Box::new(DemoDesktop::new(64, 64, 1)),
        Box::new(Null),
    ));
    let (mut send, _recv) = raw.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    write_control(&mut send, &Control::Bye).await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), host_task)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&result, Err(NetError::Connect(why)) if why.contains("握手")),
        "{result:?}"
    );
}

/// 被控端在握手时回了不该出现的消息：控制端断开并报告协议错误，不卡住。
#[tokio::test(flavor = "multi_thread")]
async fn host_answering_hello_with_nonsense_is_a_protocol_error() {
    let (_nodes, raw, ctrl_link) = links().await;
    let (_tx, rx) = mpsc::channel(1);
    let ctrl_task = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: cfg(),
            deadline_us: 30_000,
            duration: None,
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(Null),
        rx,
        None,
    ));
    let (_send, _recv) = raw_host_handshake(&raw, &Control::Pong { nonce: 1 }).await;
    let result = tokio::time::timeout(Duration::from_secs(10), ctrl_task)
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_err(), "{result:?}");
}

#[path = "misbehave/session.rs"]
mod session;
