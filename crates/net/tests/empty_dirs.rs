//! 文件夹传输：空文件夹也要在对面建出来（真实 QUIC 连接，上传和下载两个方向）。
//! 文件传输只传文件，空文件夹靠上传时的“新建文件夹”和下载时的 `EmptyDirs` 请求补上。

#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use peerdesk_core::browse::{Reply, Request};
use peerdesk_core::crypto::Policy;
use peerdesk_core::file::Outcome;
use peerdesk_core::proto::Caps;
use peerdesk_net::browse;
use peerdesk_net::files::{FileResult, Progress};
use peerdesk_net::stream::{read_kind, StreamKind};
use peerdesk_net::{Identity, Link, Node};

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn temp(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("peerdesk-emptydirs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 被控端按 `host_caps` 回答；控制端的连接记着对方的能力。
async fn connected(host_caps: Caps) -> (Link, Node, Node) {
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
            let _ = browse::serve_with(send, recv, true, &Progress::default(), host_caps).await;
        }
    });
    let link = c.unwrap();
    link.set_peer_caps(host_caps);
    (link, host, ctrl)
}

/// 一棵有文件、有空文件夹、有嵌套空文件夹的树，外加一个单独的空文件夹。
fn tree(root: &Path) {
    std::fs::create_dir_all(root.join("proj/src")).unwrap();
    std::fs::write(root.join("proj/src/main.rs"), b"fn main() {}").unwrap();
    std::fs::create_dir_all(root.join("proj/empty")).unwrap();
    std::fs::create_dir_all(root.join("proj/deep/er/est")).unwrap();
    std::fs::create_dir_all(root.join("alone")).unwrap();
}

fn assert_tree(root: &Path) {
    assert_eq!(
        std::fs::read(root.join("proj/src/main.rs")).unwrap(),
        b"fn main() {}"
    );
    assert!(root.join("proj/empty").is_dir(), "空文件夹要在");
    assert!(root.join("proj/deep/er/est").is_dir(), "嵌套的空文件夹要在");
    assert!(root.join("alone").is_dir(), "单独选一个空文件夹也要建出来");
}

fn all_done(results: &[FileResult]) -> bool {
    results.iter().all(|r| r.outcome == Some(Outcome::Done))
}

fn names() -> Vec<String> {
    vec!["proj".to_owned(), "alone".to_owned()]
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_creates_empty_dirs() {
    let (link, _h, _c) = connected(Caps::FILE_BROWSE.with(Caps::FILE_DIRS)).await;
    let (local, remote) = (temp("up-local"), temp("up-remote"));
    tree(&local);
    let to = remote.display().to_string();
    let results = browse::upload_with(&link, &local, &names(), &to, &Progress::default(), None)
        .await
        .unwrap();
    assert!(all_done(&results), "{results:?}");
    assert_tree(&remote);
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_to_an_old_host_still_creates_empty_dirs() {
    // 上传靠“新建文件夹”，老版本也认识，不需要新的能力位
    let (link, _h, _c) = connected(Caps::FILE_BROWSE).await;
    let (local, remote) = (temp("old-local"), temp("old-remote"));
    tree(&local);
    let to = remote.display().to_string();
    browse::upload_with(&link, &local, &names(), &to, &Progress::default(), None)
        .await
        .unwrap();
    assert_tree(&remote);
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_into_an_existing_folder_merges() {
    let (link, _h, _c) = connected(Caps::FILE_BROWSE.with(Caps::FILE_DIRS)).await;
    let (local, remote) = (temp("merge-local"), temp("merge-remote"));
    tree(&local);
    std::fs::create_dir_all(remote.join("proj/empty")).unwrap(); // 对面已经有同名空文件夹
    let to = remote.display().to_string();
    let only = vec!["proj".to_owned()];
    let results = browse::upload_with(&link, &local, &only, &to, &Progress::default(), None)
        .await
        .unwrap();
    assert!(all_done(&results), "已有的算成功：{results:?}");
    assert!(remote.join("proj/deep/er/est").is_dir());
}

#[tokio::test(flavor = "multi_thread")]
async fn download_creates_empty_dirs() {
    let (link, _h, _c) = connected(Caps::FILE_BROWSE.with(Caps::FILE_DIRS)).await;
    let (remote, back) = (temp("down-remote"), temp("down-back"));
    tree(&remote);
    let from = remote.display().to_string();
    let results = browse::download_with(&link, &from, &names(), &back, &Progress::default(), None)
        .await
        .unwrap();
    assert!(all_done(&results), "{results:?}");
    assert_tree(&back);
}

#[tokio::test(flavor = "multi_thread")]
async fn download_from_an_old_host_skips_empty_dirs_without_failing() {
    let (link, _h, _c) = connected(Caps::FILE_BROWSE).await;
    let (remote, back) = (temp("olddown-remote"), temp("olddown-back"));
    tree(&remote);
    let from = remote.display().to_string();
    let only = vec!["proj".to_owned()];
    let results = browse::download_with(&link, &from, &only, &back, &Progress::default(), None)
        .await
        .unwrap();
    assert!(all_done(&results), "{results:?}");
    assert!(back.join("proj/src/main.rs").is_file());
    assert!(
        !back.join("proj/empty").exists(),
        "老版本不告诉我们空文件夹"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_dirs_request_needs_the_capability() {
    let (link, _h, _c) = connected(Caps::FILE_BROWSE).await;
    let remote = temp("gate");
    tree(&remote);
    let request = Request::EmptyDirs {
        dir: remote.display().to_string(),
        names: vec!["proj".into()],
    };
    let reply = browse::request(&link, &request).await.unwrap();
    assert!(matches!(reply, Reply::Failed(_)), "{reply:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_dirs_reply_lists_the_innermost_ones() {
    let (link, _h, _c) = connected(Caps::FILE_BROWSE.with(Caps::FILE_DIRS)).await;
    let remote = temp("list");
    tree(&remote);
    let request = Request::EmptyDirs {
        dir: remote.display().to_string(),
        names: names(),
    };
    let reply = browse::request(&link, &request).await.unwrap();
    let Reply::Dirs(mut dirs) = reply else {
        panic!("{reply:?}")
    };
    dirs.sort();
    // 只列最里面的空文件夹：它们的上级建出来是顺带的
    assert_eq!(dirs, ["alone", "proj/deep/er/est", "proj/empty"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_transfers_leave_no_half_built_structure() {
    let (link, _h, _c) = connected(Caps::FILE_BROWSE.with(Caps::FILE_DIRS)).await;
    let (local, remote, back) = (temp("cx-local"), temp("cx-remote"), temp("cx-back"));
    tree(&local);
    tree(&remote);
    let cancelled = Progress::default();
    cancelled.cancel();
    // 上传：用户已取消，不建空文件夹
    let to = remote.join("dest");
    std::fs::create_dir_all(&to).unwrap();
    let target = to.display().to_string();
    let _ = browse::upload_with(&link, &local, &names(), &target, &cancelled, None).await;
    assert!(!to.join("proj/empty").exists() && !to.join("alone").exists());
    // 下载：同样
    let from = remote.display().to_string();
    let _ = browse::download_with(&link, &from, &names(), &back, &cancelled, None).await;
    assert!(!back.join("proj/empty").exists() && !back.join("alone").exists());
}
