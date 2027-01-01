//! 会话日志上传：真实 QUIC 上传到信令服务器，存到 logs/<日期>/，同一设备限频，老服务器不认识时报“不支持”。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::net::SocketAddr;
use std::sync::Arc;

use peerdesk_core::crypto::Policy;
use peerdesk_core::sessionlog::{Part, PartKind, Role, Upload};
use peerdesk_net::rendezvous::{upload_session_log, LogUpload, Server};
use peerdesk_net::service::SignalService;
use peerdesk_net::{Identity, Node};

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn sample(id: &str) -> Upload {
    Upload {
        id: id.into(),
        role: Role::Controller,
        parts: vec![
            Part {
                kind: PartKind::Log,
                data: b"log-bytes".to_vec(),
            },
            Part {
                kind: PartKind::Record,
                data: b"record-bytes".to_vec(),
            },
        ],
    }
}

fn quality(id: &str) -> Upload {
    Upload {
        id: id.into(),
        role: Role::Controller,
        parts: vec![Part {
            kind: PartKind::Log,
            data: b"anonymous-quality".to_vec(),
        }],
    }
}

fn start(data: Option<&std::path::Path>) -> (Server, SignalService) {
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(any(), &id, &policy).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap().into(),
        pin: Some(id.fingerprint()),
    };
    let signal =
        SignalService::start_with_codes(node, None, data.map(|d| d.join("device-codes.txt")));
    (server, signal)
}

fn client() -> Node {
    Node::bind(
        any(),
        &Identity::generate().unwrap(),
        &Policy::recommended(),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn session_logs_are_stored_and_rate_limited() {
    let dir = std::env::temp_dir().join(format!("peerdesk-sesslog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (server, _signal) = start(Some(&dir));
    let node = client();
    // 很久以前的日志：这次存完顺手清掉
    let old = dir.join("logs").join("2000-01-01");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("a-b.log.gz"), b"old").unwrap();

    let LogUpload::Stored(id) = upload_session_log(&node, &server, &sample("s1-host"))
        .await
        .unwrap()
    else {
        panic!("应该存下");
    };
    assert!(id.contains("-s1-host"), "{id}");
    let (day, stem) = id.split_once('/').unwrap();
    let day_dir = dir.join("logs").join(day);
    assert_eq!(
        std::fs::read(day_dir.join(format!("{stem}.log.gz"))).unwrap(),
        b"log-bytes"
    );
    assert_eq!(
        std::fs::read(day_dir.join(format!("{stem}.pdsr.gz"))).unwrap(),
        b"record-bytes"
    );

    // 同一设备马上再传：服务器说太频繁，不存
    let again = upload_session_log(&node, &server, &sample("s2-host"))
        .await
        .unwrap();
    assert!(
        matches!(again, LogUpload::Refused(why) if why.contains("太频繁")),
        "{again:?}"
    );
    assert_eq!(std::fs::read_dir(&day_dir).unwrap().count(), 2);
    assert!(!old.join("a-b.log.gz").exists(), "超期的应该被清掉");

    // 另一台设备不受影响
    let other = client();
    assert!(matches!(
        upload_session_log(&other, &server, &sample("s3"))
            .await
            .unwrap(),
        LogUpload::Stored(_)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn quality_logs_are_anonymous_and_have_an_independent_quota() {
    let dir = std::env::temp_dir().join(format!("peerdesk-quality-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (server, _signal) = start(Some(&dir));
    let node = client();
    let first = upload_session_log(&node, &server, &quality("blur-device-sensitive"))
        .await
        .unwrap();
    assert!(matches!(first, LogUpload::Stored(_)));
    assert!(matches!(
        upload_session_log(&node, &server, &sample("ordinary"))
            .await
            .unwrap(),
        LogUpload::Stored(_)
    ));
    assert!(matches!(
        upload_session_log(&node, &server, &quality("lag-second"))
            .await
            .unwrap(),
        LogUpload::Refused(_)
    ));
    let files: Vec<_> = std::fs::read_dir(dir.join("logs"))
        .unwrap()
        .flat_map(|d| std::fs::read_dir(d.unwrap().path()).unwrap().flatten())
        .collect();
    assert!(files
        .iter()
        .any(|f| f.file_name().to_string_lossy().starts_with("quality-blur-")));
    assert!(!files
        .iter()
        .any(|f| f.file_name().to_string_lossy().contains("device-sensitive")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn server_without_data_dir_refuses_and_says_why() {
    let (server, _signal) = start(None);
    let got = upload_session_log(&client(), &server, &sample("x"))
        .await
        .unwrap();
    assert!(
        matches!(got, LogUpload::Refused(why) if why.contains("没有开日志存放")),
        "{got:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn old_server_that_closes_the_connection_means_unsupported() {
    // 老服务器：读到不认识的流类型就出错、关连接
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(any(), &id, &policy).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap().into(),
        pin: Some(id.fingerprint()),
    };
    let accept = Arc::clone(&node);
    let _old = tokio::spawn(async move {
        while let Some(Ok(link)) = accept.accept().await {
            tokio::spawn(async move {
                let Ok((_send, mut recv)) = link.accept_stream().await else {
                    return;
                };
                let _ = peerdesk_net::stream::read_kind(&mut recv).await;
                link.close("unknown stream");
            });
        }
    });
    let got = upload_session_log(&client(), &server, &sample("x"))
        .await
        .unwrap();
    assert_eq!(got, LogUpload::Unsupported);
}

#[tokio::test(flavor = "multi_thread")]
async fn oversized_uploads_never_leave_the_client() {
    let (server, _signal) = start(None);
    let mut big = sample("big");
    big.parts[0].data = vec![0; peerdesk_core::sessionlog::MAX_UPLOAD + 1];
    assert!(upload_session_log(&client(), &server, &big).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn server_drops_a_body_that_lies_about_its_size() {
    let dir = std::env::temp_dir().join(format!("peerdesk-sesslog-big-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (server, _signal) = start(Some(&dir));
    let node = client();
    let link = node
        .connect(server.addr.socket().unwrap(), server.pin.as_ref())
        .await
        .unwrap();
    let (mut send, mut recv) = link.open_stream().await.unwrap();
    peerdesk_net::stream::write_kind(&mut send, peerdesk_net::stream::StreamKind::SessionLog)
        .await
        .unwrap();
    assert_eq!(
        peerdesk_net::stream::read_status(&mut recv).await.unwrap(),
        peerdesk_core::sessionlog::STATUS_OK
    );
    // 超过上限的数据：服务器读不完，断开，什么都不存
    let junk = vec![0u8; peerdesk_core::sessionlog::MAX_MESSAGE + 4096];
    let _ = send.write_all(&junk).await;
    let _ = send.finish();
    assert!(peerdesk_net::stream::read_log_ack(&mut recv).await.is_err());
    assert!(
        !dir.join("logs").exists() || std::fs::read_dir(dir.join("logs")).unwrap().count() == 0
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_does_not_confirm_the_save_is_an_error() {
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(any(), &id, &policy).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap().into(),
        pin: Some(id.fingerprint()),
    };
    let accept = Arc::clone(&node);
    let _bad = tokio::spawn(async move {
        while let Some(Ok(link)) = accept.accept().await {
            tokio::spawn(async move {
                let Ok((mut send, mut recv)) = link.accept_stream().await else {
                    return;
                };
                let _ = peerdesk_net::stream::read_kind(&mut recv).await;
                let _ = peerdesk_net::stream::write_status(
                    &mut send,
                    peerdesk_core::sessionlog::STATUS_OK,
                )
                .await;
                let _ = recv.read_to_end(1 << 20).await;
                // 回一个“没存”的确认
                let _ = send.write_all(&[0]).await;
                let _ = send.finish();
                let _ = send.stopped().await;
            });
        }
    });
    assert!(upload_session_log(&client(), &server, &sample("x"))
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn older_server_receives_the_same_summary_only_after_unsupported_kind() {
    use peerdesk_net::stream::{self, StreamKind};
    let id = Identity::generate().unwrap();
    let node = Node::bind(any(), &id, &Policy::recommended()).unwrap();
    let server = Server {
        addr: node.local_addr().unwrap().into(),
        pin: Some(id.fingerprint()),
    };
    let old = tokio::spawn(async move {
        {
            let link = node.accept().await.unwrap().unwrap();
            let (_send, mut recv) = link.accept_stream().await.unwrap();
            assert_eq!(
                stream::read_kind(&mut recv).await.unwrap(),
                StreamKind::QualityLog
            );
            link.close("unknown stream");
        }
        let link = node.accept().await.unwrap().unwrap();
        let (mut send, mut recv) = link.accept_stream().await.unwrap();
        assert_eq!(
            stream::read_kind(&mut recv).await.unwrap(),
            StreamKind::SessionLog
        );
        stream::write_status(&mut send, peerdesk_core::sessionlog::STATUS_OK)
            .await
            .unwrap();
        let received = stream::read_session_log(&mut recv).await.unwrap();
        stream::write_log_ack(&mut send, "saved").await.unwrap();
        send.finish().unwrap();
        let _ = send.stopped().await;
        received
    });
    let report = quality("lag-compat");
    let limit = std::time::Duration::from_secs(8);
    let sent = tokio::time::timeout(limit, upload_session_log(&client(), &server, &report))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sent, LogUpload::Stored("saved".into()));
    assert_eq!(
        tokio::time::timeout(limit, old).await.unwrap().unwrap(),
        report
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn quality_stream_rejects_session_archives_and_oversized_payloads() {
    let dir = std::env::temp_dir().join(format!("peerdesk-quality-limit-{}", std::process::id()));
    let (server, _signal) = start(Some(&dir));
    let mut too_big = quality("lag-test");
    too_big.parts[0].data = vec![0; 4097];
    for bad in [sample("blur-test"), too_big] {
        assert!(upload_session_log(&client(), &server, &bad).await.is_err());
    }
    assert!(!dir.join("logs").exists());
    let _ = std::fs::remove_dir_all(&dir);
}
