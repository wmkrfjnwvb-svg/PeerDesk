//! 文件管理的删除、重命名、移动：真实 QUIC 连接上跑一遍；没协商（老版本）和不允许时礼貌地拒绝。

#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use peerdesk_core::browse::{Reply, Request};
use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::Caps;
use peerdesk_net::browse;
use peerdesk_net::files::Progress;
use peerdesk_net::stream::{read_kind, StreamKind};
use peerdesk_net::{Identity, Link, Node};

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-fileops-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 一对连好的端点；被控端按 `host_caps` 回答（`allowed` 是文件管理的权限开关），控制端的连接记着对方的能力。
async fn connected(allowed: bool, host_caps: Caps) -> (Link, Node, Node) {
    let policy = Policy::recommended();
    let (hid, cid) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host = Node::bind(any(), &hid, &policy).unwrap();
    let ctrl = Node::bind(any(), &cid, &policy).unwrap();
    let addr = host.local_addr().unwrap();
    let pin = hid.fingerprint();
    let (c, h) = tokio::join!(ctrl.connect(addr, Some(&pin)), host.accept());
    let host_link = Arc::new(h.unwrap().unwrap());
    tokio::spawn(async move {
        while let Ok((send, mut recv)) = host_link.accept_stream().await {
            assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Browse);
            let _ = browse::serve_with(send, recv, allowed, &Progress::default(), host_caps).await;
        }
    });
    let link = c.unwrap();
    link.set_peer_caps(host_caps);
    (link, host, ctrl)
}

#[tokio::test(flavor = "multi_thread")]
async fn delete_rename_move_over_the_wire() {
    let (link, _h, _c) = connected(true, Caps::FILE_BROWSE.with(Caps::FILE_OPS)).await;
    assert!(browse::file_ops_supported(&link));
    let root = temp("wire");
    std::fs::create_dir_all(root.join("夹")).unwrap();
    std::fs::write(root.join("a.txt"), b"A").unwrap();
    std::fs::write(root.join("b.txt"), b"B").unwrap();
    let dir = root.display().to_string();

    let rename = Request::Rename {
        dir: dir.clone(),
        from: "a.txt".into(),
        to: "c.txt".into(),
    };
    assert_eq!(browse::request(&link, &rename).await.unwrap(), Reply::Done);
    assert!(root.join("c.txt").exists() && !root.join("a.txt").exists());

    let mv = Request::Move {
        from_dir: dir.clone(),
        names: vec!["c.txt".into()],
        to_dir: root.join("夹").display().to_string(),
    };
    assert_eq!(browse::request(&link, &mv).await.unwrap(), Reply::Done);
    assert!(root.join("夹/c.txt").exists());

    // 重命名撞名：失败并说明，原文件不动
    let clash = Request::Rename {
        dir: dir.clone(),
        from: "b.txt".into(),
        to: "夹".into(),
    };
    let Reply::Failed(why) = browse::request(&link, &clash).await.unwrap() else {
        panic!("撞名应当失败");
    };
    assert!(why.contains("同名"), "{why}");
    assert_eq!(std::fs::read(root.join("b.txt")).unwrap(), b"B");

    // 永久删除（回收站的行为在单元测试里测）
    let del = Request::Delete {
        dir,
        names: vec!["b.txt".into(), "夹".into()],
        permanent: true,
    };
    assert_eq!(browse::request(&link, &del).await.unwrap(), Reply::Done);
    assert!(!root.join("b.txt").exists() && !root.join("夹").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn host_without_the_capability_refuses_gracefully() {
    // 协商出的能力里没有 FILE_OPS：被控端回一句原因，不执行，连接和后续请求照常
    let (link, _h, _c) = connected(true, Caps::FILE_BROWSE).await;
    assert!(!browse::file_ops_supported(&link));
    let root = temp("old");
    std::fs::write(root.join("a"), b"A").unwrap();
    let dir = root.display().to_string();
    for request in [
        Request::Delete {
            dir: dir.clone(),
            names: vec!["a".into()],
            permanent: true,
        },
        Request::Rename {
            dir: dir.clone(),
            from: "a".into(),
            to: "b".into(),
        },
        Request::Move {
            from_dir: dir.clone(),
            names: vec!["a".into()],
            to_dir: dir.clone(),
        },
    ] {
        let Reply::Failed(why) = browse::request(&link, &request).await.unwrap() else {
            panic!("应当拒绝：{request:?}");
        };
        assert!(why.contains("升级"), "{why}");
    }
    assert_eq!(std::fs::read(root.join("a")).unwrap(), b"A");
    // 老功能照常
    assert!(matches!(
        browse::request(&link, &Request::List { path: dir })
            .await
            .unwrap(),
        Reply::List { .. }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn not_allowed_means_no_edits() {
    let (link, _h, _c) = connected(false, Caps::FILE_BROWSE.with(Caps::FILE_OPS)).await;
    let root = temp("denied");
    std::fs::write(root.join("a"), b"A").unwrap();
    let request = Request::Delete {
        dir: root.display().to_string(),
        names: vec!["a".into()],
        permanent: true,
    };
    let Reply::Failed(why) = browse::request(&link, &request).await.unwrap() else {
        panic!("应当拒绝");
    };
    assert!(why.contains("没有允许"), "{why}");
    assert!(root.join("a").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn old_host_drops_the_stream_on_unknown_requests() {
    // 老被控端的解码不认识 7、8、9：这里用“发一个未知类型”模拟它的反应——流被关掉，控制端得到错误而不是卡住
    let (link, _h, _c) = connected(true, Caps::FILE_BROWSE).await;
    let (mut send, mut recv) = link.open_stream().await.unwrap();
    peerdesk_net::stream::write_kind(&mut send, StreamKind::Browse)
        .await
        .unwrap();
    let mut framed = 1u32.to_be_bytes().to_vec();
    framed.push(99);
    send.write_all(&framed).await.unwrap();
    let mut buf = [0u8; 8];
    let read = tokio::time::timeout(std::time::Duration::from_secs(5), recv.read(&mut buf))
        .await
        .unwrap();
    assert!(matches!(read, Ok(None) | Err(_)));
}
