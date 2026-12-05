//! 文件传输的正确和诚实：同名文件不静默覆盖、取消、符号链接不跟随、坏名字不拖垮整个传输、
//! 失败有原因。全部在真实的 QUIC 连接和真实的文件上。
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::print_stderr
)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use peerdesk_core::crypto::Policy;
use peerdesk_core::file::{
    Choice, Conflict, Decision, Deframer, FileMeta, FileMsg, FileStat, Outcome, RefuseReason,
};
use peerdesk_core::proto::Caps;
use peerdesk_net::browse;
use peerdesk_net::files::{receive_files, send_files, ConflictAsk, FileResult, Progress};
use peerdesk_net::stream::{read_file_msgs, read_kind, write_file_msg, StreamKind};
use peerdesk_net::{Identity, Link, Node};
use tokio::sync::{mpsc, oneshot};

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

/// 临时目录：不管测试成功还是失败，离开作用域就删掉。
struct Tmp(PathBuf);

impl std::ops::Deref for Tmp {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp(name: &str) -> Tmp {
    let dir = std::env::temp_dir().join(format!("peerdesk-f1-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Tmp(dir)
}

fn put(path: &Path, bytes: &[u8], mtime: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime))
        .unwrap();
}

/// 这个系统的文件系统能不能建出名字不是 UTF-8 的文件（能为 1，不能为 0）。
/// 只有 Linux 可以；macOS 的 APFS 建文件时就报 EILSEQ（Illegal byte sequence），
/// 磁盘上不会有这样的文件，产品代码在 macOS 上永远看不到这种名字，所以这部分只在 Linux 上测。
const NON_UTF8: usize = if cfg!(target_os = "linux") { 1 } else { 0 };

/// 在 `dir` 下建一个名字不是 UTF-8 的文件；不支持的系统上什么都不做（见 `NON_UTF8`）。
#[cfg(target_os = "linux")]
fn make_non_utf8(dir: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let raw = std::ffi::OsStr::from_bytes(b"bad\xffname.txt");
    put(&dir.join(raw), b"raw", 1);
}

#[cfg(not(target_os = "linux"))]
fn make_non_utf8(_dir: &Path) {}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

struct Nodes(#[allow(dead_code)] Node, #[allow(dead_code)] Node);

/// 一对连好的端点：返回 (控制端的连接, 被控端在后台回答所有浏览流的结果通道, 被控端的进度)。
/// 被控端的进度可以拿来取消它那一端。
struct Pair {
    ctrl: Arc<Link>,
    host_results: mpsc::UnboundedReceiver<Result<Vec<FileResult>, String>>,
    host_progress: Arc<Progress>,
    _nodes: Nodes,
}

async fn connected(host_caps: Caps, ctrl_caps: Caps) -> Pair {
    let policy = Policy::recommended();
    let (hid, cid) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host = Node::bind(any(), &hid, &policy).unwrap();
    let ctrl = Node::bind(any(), &cid, &policy).unwrap();
    let addr = host.local_addr().unwrap();
    let pin = hid.fingerprint();
    let (c, h) = tokio::join!(ctrl.connect(addr, Some(&pin)), host.accept());
    let host_link = Arc::new(h.unwrap().unwrap());
    let c = c.unwrap();
    c.set_peer_caps(ctrl_caps);
    host_link.set_peer_caps(host_caps);
    let (tx, host_results) = mpsc::unbounded_channel();
    let host_progress = Arc::new(Progress::default());
    let progress = Arc::clone(&host_progress);
    tokio::spawn(async move {
        while let Ok((send, mut recv)) = host_link.accept_stream().await {
            assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Browse);
            let r = browse::serve_with(send, recv, true, &progress, host_caps).await;
            let _ = tx.send(r.map_err(|e| e.to_string()));
        }
    });
    Pair {
        ctrl: Arc::new(c),
        host_results,
        host_progress,
        _nodes: Nodes(host, ctrl),
    }
}

const NEW: Caps = Caps::FILE_CONFLICT;

/// 回答冲突的“界面”：按路径选；记下看到的冲突列表。
fn asker(
    choose: impl Fn(&Conflict) -> Choice + Send + 'static,
) -> (ConflictAsk, Arc<Mutex<Vec<Vec<Conflict>>>>) {
    let (tx, mut rx) = mpsc::channel::<(Vec<Conflict>, oneshot::Sender<Vec<Choice>>)>(4);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Some((conflicts, reply)) = rx.recv().await {
            let choices = conflicts.iter().map(&choose).collect();
            log.lock().unwrap().push(conflicts);
            let _ = reply.send(choices);
        }
    });
    (tx, seen)
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

fn by_path<'a>(results: &'a [FileResult], path: &str) -> &'a FileResult {
    results
        .iter()
        .find(|r| r.path == path)
        .unwrap_or_else(|| panic!("结果里没有 {path}：{results:?}"))
}

fn no_parts(dir: &Path) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            no_parts(&path);
        } else {
            assert!(
                !path.to_string_lossy().ends_with(".part"),
                "留下了 {}",
                path.display()
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_each_choice_through_the_real_link() {
    for choice in [Choice::Replace, Choice::Skip, Choice::KeepBoth] {
        let mut p = connected(NEW, NEW).await;
        let (local, remote) = (temp("up-local"), temp("up-remote"));
        put(&local.join("a.txt"), b"new local content", 1_700_000_000);
        put(&local.join("b.txt"), b"bee", 1_700_000_001);
        put(&remote.join("a.txt"), b"old remote", 1_600_000_000);
        let (ask, seen) = asker(move |_| choice);
        let progress = Progress::default();
        let results = browse::upload_with(
            &p.ctrl,
            &local,
            &names(&["a.txt", "b.txt"]),
            &remote.display().to_string(),
            &progress,
            Some(&ask),
        )
        .await
        .unwrap();

        // 界面看到了双方的大小和时间
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "只问一次");
        assert_eq!(seen[0].len(), 1);
        assert_eq!(seen[0][0].path, "a.txt");
        assert_eq!(
            seen[0][0].sender,
            FileStat {
                size: 17,
                mtime: 1_700_000_000
            }
        );
        assert_eq!(
            seen[0][0].receiver,
            FileStat {
                size: 10,
                mtime: 1_600_000_000
            }
        );

        let a = by_path(&results, "a.txt");
        assert_eq!(by_path(&results, "b.txt").outcome, Some(Outcome::Done));
        assert_eq!(read(&remote.join("b.txt")), b"bee");
        match choice {
            Choice::Replace => {
                assert_eq!(a.outcome, Some(Outcome::Done));
                assert_eq!(read(&remote.join("a.txt")), b"new local content");
                assert_eq!(a.saved_as, None);
            }
            Choice::Skip => {
                assert_eq!(a.outcome, Some(Outcome::Skipped));
                assert_eq!(read(&remote.join("a.txt")), b"old remote");
                assert!(a.note.as_deref().unwrap().contains("没有传"));
            }
            Choice::KeepBoth => {
                assert_eq!(a.outcome, Some(Outcome::Done));
                assert_eq!(read(&remote.join("a.txt")), b"old remote");
                assert_eq!(read(&remote.join("a (2).txt")), b"new local content");
                assert_eq!(
                    a.saved_as.as_deref(),
                    Some("a (2).txt"),
                    "结果里是最终的名字"
                );
                assert!(a.note.as_deref().unwrap().contains("a (2).txt"));
            }
        }
        let (done, total) = progress.get();
        assert_eq!(done, total, "{choice:?}：进度到 100%");
        let host = p.host_results.recv().await.unwrap().unwrap();
        assert_eq!(host.len(), 2);
        no_parts(&remote);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn download_each_choice_through_the_real_link() {
    for choice in [Choice::Replace, Choice::Skip, Choice::KeepBoth] {
        let p = connected(NEW, NEW).await;
        let (remote, local) = (temp("down-remote"), temp("down-local"));
        put(&remote.join("d/a.txt"), b"host content!", 1_700_000_000);
        put(&remote.join("d/b.txt"), b"bee", 1_700_000_001);
        put(&local.join("d/a.txt"), b"my old", 1_650_000_000);
        let (ask, seen) = asker(move |_| choice);
        let progress = Progress::default();
        let results = browse::download_with(
            &p.ctrl,
            &remote.display().to_string(),
            &names(&["d"]),
            &local,
            &progress,
            Some(&ask),
        )
        .await
        .unwrap();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0][0].path, "d/a.txt");
        assert_eq!(seen[0][0].sender.size, 13);
        assert_eq!(
            seen[0][0].receiver,
            FileStat {
                size: 6,
                mtime: 1_650_000_000
            }
        );
        assert_eq!(read(&local.join("d/b.txt")), b"bee");
        let a = by_path(&results, "d/a.txt");
        match choice {
            Choice::Replace => {
                assert_eq!(read(&local.join("d/a.txt")), b"host content!");
                assert_eq!(a.outcome, Some(Outcome::Done));
            }
            Choice::Skip => {
                assert_eq!(read(&local.join("d/a.txt")), b"my old");
                assert_eq!(a.outcome, Some(Outcome::Skipped));
            }
            Choice::KeepBoth => {
                assert_eq!(read(&local.join("d/a.txt")), b"my old");
                assert_eq!(read(&local.join("d/a (2).txt")), b"host content!");
                assert_eq!(a.saved_as.as_deref(), Some("d/a (2).txt"));
            }
        }
        let (done, total) = progress.get();
        assert_eq!(done, total, "{choice:?}");
        no_parts(&local);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_resolver_everything_is_kept_never_overwritten() {
    // 界面没接冲突对话框（默认解析）：两个都留
    let p = connected(NEW, NEW).await;
    let (local, remote) = (temp("def-local"), temp("def-remote"));
    put(&local.join("a.txt"), b"new", 1);
    put(&remote.join("a.txt"), b"old", 1);
    let results = browse::upload(
        &p.ctrl,
        &local,
        &names(&["a.txt"]),
        &remote.display().to_string(),
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(results[0].outcome, Some(Outcome::Done));
    assert_eq!(read(&remote.join("a.txt")), b"old");
    assert_eq!(read(&remote.join("a (2).txt")), b"new");
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_both_avoids_existing_files_parts_and_other_offered_files() {
    let p = connected(NEW, NEW).await;
    let (local, remote) = (temp("kb-local"), temp("kb-remote"));
    put(&local.join("a.txt"), b"first", 1);
    put(&local.join("a (2).txt"), b"second", 1);
    put(&local.join("sub/c.txt"), b"third", 1);
    put(&remote.join("a.txt"), b"old-1", 1);
    put(&remote.join("a (2).txt"), b"old-2", 1);
    // (3) 位置上有一个没传完的 .part：不能压在上面
    put(&remote.join("a (3).txt.part"), b"unfinished", 1);
    put(&remote.join("sub/c.txt"), b"old-c", 1);
    let (ask, _) = asker(|_| Choice::KeepBoth);
    let results = browse::upload_with(
        &p.ctrl,
        &local,
        &names(&["a.txt", "a (2).txt", "sub"]),
        &remote.display().to_string(),
        &Progress::default(),
        Some(&ask),
    )
    .await
    .unwrap();
    assert!(
        results.iter().all(|r| r.outcome == Some(Outcome::Done)),
        "{results:?}"
    );
    assert_eq!(read(&remote.join("a.txt")), b"old-1");
    assert_eq!(read(&remote.join("a (2).txt")), b"old-2");
    assert_eq!(read(&remote.join("a (3).txt.part")), b"unfinished");
    assert_eq!(read(&remote.join("a (4).txt")), b"first");
    assert_eq!(read(&remote.join("a (2) (2).txt")), b"second");
    assert_eq!(read(&remote.join("sub/c.txt")), b"old-c");
    assert_eq!(
        read(&remote.join("sub/c (2).txt")),
        b"third",
        "目录不变，只改文件名"
    );
    assert_eq!(
        by_path(&results, "a.txt").saved_as.as_deref(),
        Some("a (4).txt")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn old_peers_never_overwrite_on_our_side_and_see_the_old_wire() {
    // 对端是老版本（协商出的能力里没有 FILE_CONFLICT）：被控端（新版本）收上传，自己保留两个
    let p = connected(Caps(0), Caps(0)).await;
    let (local, remote) = (temp("old-local"), temp("old-remote"));
    put(&local.join("a.txt"), b"new", 1);
    put(&remote.join("a.txt"), b"old", 1);
    let results = browse::upload(
        &p.ctrl,
        &local,
        &names(&["a.txt"]),
        &remote.display().to_string(),
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(results[0].outcome, Some(Outcome::Done));
    assert_eq!(read(&remote.join("a.txt")), b"old", "没有静默覆盖");
    assert_eq!(read(&remote.join("a (2).txt")), b"new");
    // 下载：控制端（新版本）收，对端是老版本
    let (remote2, local2) = (temp("old-remote2"), temp("old-local2"));
    put(&remote2.join("z.txt"), b"host", 1);
    put(&local2.join("z.txt"), b"mine", 1);
    let results = browse::download(
        &p.ctrl,
        &remote2.display().to_string(),
        &names(&["z.txt"]),
        &local2,
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(results[0].outcome, Some(Outcome::Done));
    assert_eq!(read(&local2.join("z.txt")), b"mine");
    assert_eq!(read(&local2.join("z (2).txt")), b"host");

    // 新发送方对一个老接收方：线上只有老消息；老规则不接受的名字发送前就挑出来，不让整个传输失败
    let (acceptor, opener) = raw_links().await;
    opener.set_peer_caps(Caps(0));
    let src = temp("old-src");
    put(&src.join("ok.txt"), b"ok", 1);
    put(&src.join("colon:name.txt"), b"x", 1);
    let files = peerdesk_net::fs_store::scan(&src, "ok.txt")
        .unwrap()
        .into_iter()
        .chain(peerdesk_net::fs_store::scan(&src, "colon:name.txt").unwrap())
        .collect();
    let fake_old_receiver = tokio::spawn(async move {
        let (mut send, mut recv) = acceptor.accept_stream().await.unwrap();
        read_kind(&mut recv).await.unwrap();
        let mut deframer = Deframer::new();
        let mut seen = Vec::new();
        let offer = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
        let FileMsg::Offer { files } = &offer[0] else {
            panic!("第一条应当是 Offer");
        };
        assert_eq!(files.len(), 1, "冒号的名字没有发给老版本：{files:?}");
        seen.extend(offer.iter().map(FileMsg::name));
        // 老接收方：按老规则收完
        let mut receiver = peerdesk_core::file::FileReceiver::new();
        let mut store = peerdesk_core::file::MemStore::default();
        for reply in receiver
            .on_msg(offer.into_iter().next().unwrap(), &mut store)
            .unwrap()
        {
            write_file_msg(&mut send, &reply).await.unwrap();
        }
        while !receiver.is_finished() {
            let msgs = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
            assert!(!msgs.is_empty());
            for msg in msgs {
                seen.push(msg.name());
                for reply in receiver.on_msg(msg, &mut store).unwrap() {
                    write_file_msg(&mut send, &reply).await.unwrap();
                }
            }
        }
        send.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        (seen, acceptor)
    });
    let (results, _) = send_files(&opener, &src, files).await.unwrap();
    let (seen, _keep) = fake_old_receiver.await.unwrap();
    assert!(
        seen.iter()
            .all(|n| ["Offer", "Start", "Data", "End"].contains(n)),
        "线上出现了老版本不认识的消息：{seen:?}"
    );
    assert_eq!(by_path(&results, "ok.txt").outcome, Some(Outcome::Done));
    let bad = by_path(&results, "colon:name.txt");
    assert_eq!(bad.outcome, Some(Outcome::NotSent));
    assert!(bad.note.as_deref().unwrap().contains("改名后再传"));
}

/// 没有握手的一对连接：(接受方, 发起方)。
async fn raw_links() -> (Link, Link) {
    let policy = Policy::recommended();
    let a = Node::bind(any(), &Identity::generate().unwrap(), &policy).unwrap();
    let b = Node::bind(any(), &Identity::generate().unwrap(), &policy).unwrap();
    let addr = a.local_addr().unwrap();
    let (out, inc) = tokio::join!(b.connect(addr, None), a.accept());
    // 端点要活得和连接一样久
    std::mem::forget((a, b));
    (inc.unwrap().unwrap(), out.unwrap())
}

fn big_file(path: &Path, mb: usize) {
    let block: Vec<u8> = (0..1024 * 1024)
        .map(|i: usize| u8::try_from(i % 251).unwrap())
        .collect();
    let mut data = Vec::with_capacity(mb * block.len());
    for _ in 0..mb {
        data.extend_from_slice(&block);
    }
    put(path, &data, 1_700_000_000);
}

/// 等进度到了 `at` 字节就取消，返回取消的时刻。
async fn cancel_when(progress: Arc<Progress>, at: u64) -> Instant {
    loop {
        if progress.get().0 >= at {
            let t = Instant::now();
            progress.cancel();
            return t;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_cancelled_by_the_sender_stops_both_sides_within_a_second() {
    let mut p = connected(NEW, NEW).await;
    let (local, remote) = (temp("cs-local"), temp("cs-remote"));
    put(&local.join("1.bin"), b"finished before the cancel", 1);
    big_file(&local.join("2.bin"), 24);
    put(&local.join("3.bin"), b"never started", 1);
    let progress = Arc::new(Progress::default());
    let watcher = tokio::spawn(cancel_when(Arc::clone(&progress), 64_000));
    let task = {
        let (link, local, remote, progress) = (
            Arc::clone(&p.ctrl),
            local.clone(),
            remote.display().to_string(),
            Arc::clone(&progress),
        );
        tokio::spawn(async move {
            browse::upload(
                &link,
                &local,
                &names(&["1.bin", "2.bin", "3.bin"]),
                &remote,
                &progress,
            )
            .await
        })
    };
    let results = task.await.unwrap().unwrap();
    let returned = Instant::now();
    let cancelled_at = watcher.await.unwrap();
    assert!(
        returned.duration_since(cancelled_at) < Duration::from_secs(1),
        "发送方 {:?} 才返回",
        returned.duration_since(cancelled_at)
    );
    let host = tokio::time::timeout(Duration::from_secs(1), p.host_results.recv())
        .await
        .expect("被控端 1 秒内应当返回")
        .unwrap()
        .unwrap();
    eprintln!(
        "发送方取消：发送方 {:?}，被控端 {:?}",
        returned.duration_since(cancelled_at),
        Instant::now().duration_since(cancelled_at)
    );
    assert!(Instant::now().duration_since(cancelled_at) < Duration::from_secs(1));

    assert_eq!(by_path(&results, "1.bin").outcome, Some(Outcome::Done));
    assert_eq!(by_path(&results, "2.bin").outcome, Some(Outcome::Cancelled));
    assert_eq!(by_path(&results, "3.bin").outcome, Some(Outcome::Cancelled));
    assert!(by_path(&results, "2.bin")
        .note
        .as_deref()
        .unwrap()
        .contains("取消"));
    assert_eq!(by_path(&host, "2.bin").outcome, Some(Outcome::Cancelled));
    assert_eq!(by_path(&host, "1.bin").outcome, Some(Outcome::Done));
    assert_eq!(read(&remote.join("1.bin")), b"finished before the cancel");
    assert!(!remote.join("2.bin").exists());
    assert!(!remote.join("3.bin").exists());
    no_parts(&remote);
}

#[tokio::test(flavor = "multi_thread")]
async fn sender_cancel_still_collects_the_result_of_a_file_that_was_already_sent() {
    cancel_with_a_slow_receiver(true, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_while_waiting_for_results_still_collects_them() {
    // 只有一个小文件：数据都发完了、正在等结果时用户取消，在路上的结果同样要收回来
    cancel_with_a_slow_receiver(true, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sender_cancel_does_not_wait_for_a_result_that_never_comes() {
    // 对方没有回结果就关了流：不能干等，如实记成没有结果（已取消），马上返回
    cancel_with_a_slow_receiver(false, true).await;
}

/// `reply_late`：接收方收到 Cancel 后再等 100 毫秒回 1.bin 的 Result；否则不回，直接关流。
/// `while_sending`：还有个大文件 2.bin 在发时取消；否则只有 1.bin，等它的数据发完、发送方在等结果时取消。
async fn cancel_with_a_slow_receiver(reply_late: bool, while_sending: bool) {
    // 2026-12 Windows CI 偶发：1.bin 早发完、接收方也写好了，发送方却把它记成“已取消”。
    // 根因：用户取消时，1.bin 的 Result 还在回来的路上（慢机器上比取消晚），发送方只等 20 毫秒。
    // 接收方的 Result 排在它的 Cancel 前面，所以取消后要把结果收回来（限时）。
    // 这里让接收方收到 Cancel 后再等 100 毫秒才回 Result，把偶发的先后顺序固定下来。
    let (acceptor, opener) = raw_links().await;
    let local = temp(match (reply_late, while_sending) {
        (true, true) => "late-result",
        (true, false) => "late-result-waiting",
        (false, _) => "no-result",
    });
    let first_data = b"sent before the cancel";
    put(&local.join("1.bin"), first_data, 1);
    let names: &[&str] = if while_sending {
        big_file(&local.join("2.bin"), 8);
        &["1.bin", "2.bin"]
    } else {
        &["1.bin"]
    };
    let files: Vec<FileMeta> = names
        .iter()
        .flat_map(|n| peerdesk_net::fs_store::scan(&local, n).unwrap())
        .collect();
    let fake_receiver = tokio::spawn(async move {
        let (mut send, mut recv) = acceptor.accept_stream().await.unwrap();
        read_kind(&mut recv).await.unwrap();
        let mut receiver =
            peerdesk_core::file::FileReceiver::with_options(peerdesk_core::file::ReceiverOptions {
                mode: peerdesk_core::file::ConflictMode::AskPeer,
                new_peer: true,
                os: peerdesk_core::proto::PeerOs::current(),
            });
        let mut store = peerdesk_core::file::MemStore::default();
        let mut deframer = Deframer::new();
        let mut held = Vec::new();
        'read: loop {
            let msgs = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
            assert!(!msgs.is_empty(), "发送方没发 Cancel 就关了流");
            for msg in msgs {
                if matches!(msg, FileMsg::Cancel) {
                    break 'read;
                }
                for reply in receiver.on_msg(msg, &mut store).unwrap() {
                    // Answer 马上回；Result 先扣着
                    if matches!(reply, FileMsg::Result { .. }) {
                        held.push(reply);
                    } else {
                        write_file_msg(&mut send, &reply).await.unwrap();
                    }
                }
            }
        }
        assert_eq!(held.len(), 1, "取消前只有 1.bin 收完：{held:?}");
        if reply_late {
            tokio::time::sleep(Duration::from_millis(100)).await;
            for reply in &held {
                write_file_msg(&mut send, reply).await.unwrap();
            }
            write_file_msg(&mut send, &FileMsg::Cancel).await.unwrap();
        }
        send.finish().unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        acceptor
    });
    let (mut send, recv) = opener.open_stream().await.unwrap();
    peerdesk_net::stream::write_kind(&mut send, StreamKind::File)
        .await
        .unwrap();
    let progress = Arc::new(Progress::default());
    let watcher = if while_sending {
        tokio::spawn(cancel_when(Arc::clone(&progress), 64_000))
    } else {
        let p = Arc::clone(&progress);
        tokio::spawn(async move {
            let all = u64::try_from(first_data.len()).unwrap();
            while p.get().0 < all {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            // 接收方扣着结果不回，发送方这时一定在等结果
            tokio::time::sleep(Duration::from_millis(100)).await;
            let t = Instant::now();
            p.cancel();
            t
        })
    };
    let opts = peerdesk_net::files::TransferOpts::new(&progress).with_caps(NEW);
    let (results, _) = peerdesk_net::files::send_on(send, recv, &local, files, &opts, Ok(()))
        .await
        .unwrap();
    let cancelled_at = watcher.await.unwrap();
    assert!(
        Instant::now().duration_since(cancelled_at) < Duration::from_secs(1),
        "收结果有时限，取消仍要 1 秒内返回"
    );
    let first = if reply_late {
        Outcome::Done
    } else {
        Outcome::Cancelled
    };
    assert_eq!(by_path(&results, "1.bin").outcome, Some(first));
    if while_sending {
        assert_eq!(by_path(&results, "2.bin").outcome, Some(Outcome::Cancelled));
    }
    let _keep = fake_receiver.await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn upload_cancelled_by_the_receiver_stops_both_sides_within_a_second() {
    let mut p = connected(NEW, NEW).await;
    let (local, remote) = (temp("cr-local"), temp("cr-remote"));
    put(&local.join("1.bin"), b"done first", 1);
    big_file(&local.join("2.bin"), 24);
    // 被控端那一端取消
    let watcher = tokio::spawn(cancel_when(Arc::clone(&p.host_progress), 64_000));
    let progress = Progress::default();
    let results = browse::upload(
        &p.ctrl,
        &local,
        &names(&["1.bin", "2.bin"]),
        &remote.display().to_string(),
        &progress,
    )
    .await
    .unwrap();
    let cancelled_at = watcher.await.unwrap();
    assert!(
        Instant::now().duration_since(cancelled_at) < Duration::from_secs(1),
        "发送方在对方取消后 {:?} 才返回",
        Instant::now().duration_since(cancelled_at)
    );
    let host = p.host_results.recv().await.unwrap().unwrap();
    eprintln!(
        "接收方取消：被控端 + 发送方都在 {:?} 内返回",
        Instant::now().duration_since(cancelled_at)
    );
    assert_eq!(by_path(&results, "2.bin").outcome, Some(Outcome::Cancelled));
    assert!(by_path(&results, "2.bin")
        .note
        .as_deref()
        .unwrap()
        .contains("对方取消"));
    assert_eq!(by_path(&host, "2.bin").outcome, Some(Outcome::Cancelled));
    assert!(by_path(&host, "2.bin")
        .note
        .as_deref()
        .unwrap()
        .contains("你取消"));
    assert_eq!(read(&remote.join("1.bin")), b"done first");
    assert!(!remote.join("2.bin").exists());
    no_parts(&remote);
}

#[tokio::test(flavor = "multi_thread")]
async fn download_cancelled_by_the_receiver_and_by_the_sender() {
    for receiver_cancels in [true, false] {
        let mut p = connected(NEW, NEW).await;
        let (remote, local) = (temp("dc-remote"), temp("dc-local"));
        put(&remote.join("1.bin"), b"small", 1);
        big_file(&remote.join("2.bin"), 24);
        let progress = Arc::new(Progress::default());
        let watched = if receiver_cancels {
            Arc::clone(&progress)
        } else {
            Arc::clone(&p.host_progress)
        };
        let watcher = tokio::spawn(cancel_when(watched, 64_000));
        let results = browse::download(
            &p.ctrl,
            &remote.display().to_string(),
            &names(&["1.bin", "2.bin"]),
            &local,
            &progress,
        )
        .await
        .unwrap();
        let cancelled_at = watcher.await.unwrap();
        let host = tokio::time::timeout(Duration::from_secs(1), p.host_results.recv())
            .await
            .expect("被控端应当 1 秒内返回")
            .unwrap()
            .unwrap();
        eprintln!(
            "下载取消（接收方取消={receiver_cancels}）：{:?}",
            Instant::now().duration_since(cancelled_at)
        );
        // 各阶段距取消的时间：Windows 上这一步曾经用了 1.4 秒，要看时间花在哪
        for (who, marks) in [
            ("控制端", progress.marks()),
            ("被控端", p.host_progress.marks()),
        ] {
            for (stage, at) in marks {
                eprintln!(
                    "  {who} {stage}：{:?}",
                    at.saturating_duration_since(cancelled_at)
                );
            }
        }
        assert!(
            Instant::now().duration_since(cancelled_at) < Duration::from_secs(1),
            "receiver_cancels={receiver_cancels}"
        );
        assert_eq!(by_path(&results, "2.bin").outcome, Some(Outcome::Cancelled));
        assert_eq!(by_path(&host, "2.bin").outcome, Some(Outcome::Cancelled));
        assert_eq!(read(&local.join("1.bin")), b"small");
        assert!(!local.join("2.bin").exists());
        no_parts(&local);
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn symlinks_in_the_receive_root_are_never_followed() {
    use std::os::unix::fs::symlink;
    let p = connected(NEW, NEW).await;
    let base = temp("sym");
    let (local, remote, outside) = (
        base.join("local"),
        base.join("remote"),
        base.join("outside"),
    );
    std::fs::create_dir_all(&remote).unwrap();
    put(&outside.join("secret.txt"), b"keep me", 1);
    put(&local.join("link/x.txt"), b"payload 1", 1);
    put(&local.join("plain.txt"), b"fine", 1);
    put(&local.join("planted.txt"), b"payload 2", 1);
    // 接收目录里的 link 是指向外面的目录；planted.txt.part 是指向外面文件的链接
    symlink(&outside, remote.join("link")).unwrap();
    symlink(outside.join("secret.txt"), remote.join("planted.txt.part")).unwrap();
    let results = browse::upload(
        &p.ctrl,
        &local,
        &names(&["link", "plain.txt", "planted.txt"]),
        &remote.display().to_string(),
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        by_path(&results, "link/x.txt").outcome,
        Some(Outcome::Refused(RefuseReason::Symlink))
    );
    assert_eq!(
        by_path(&results, "planted.txt").outcome,
        Some(Outcome::Refused(RefuseReason::Symlink))
    );
    assert!(by_path(&results, "link/x.txt")
        .note
        .as_deref()
        .unwrap()
        .contains("符号链接"));
    assert_eq!(
        by_path(&results, "plain.txt").outcome,
        Some(Outcome::Done),
        "别的文件不受影响"
    );
    assert_eq!(read(&remote.join("plain.txt")), b"fine");
    // 外面什么都没被写
    assert_eq!(read(&outside.join("secret.txt")), b"keep me");
    assert!(!outside.join("x.txt").exists());
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);

    // 下载同理：控制端的接收目录里有链接
    let (remote2, local2, outside2) = (
        base.join("remote2"),
        base.join("local2"),
        base.join("outside2"),
    );
    put(&remote2.join("d/y.txt"), b"payload 3", 1);
    std::fs::create_dir_all(&local2).unwrap();
    std::fs::create_dir_all(&outside2).unwrap();
    symlink(&outside2, local2.join("d")).unwrap();
    let results = browse::download(
        &p.ctrl,
        &remote2.display().to_string(),
        &names(&["d"]),
        &local2,
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        by_path(&results, "d/y.txt").outcome,
        Some(Outcome::Refused(RefuseReason::Symlink))
    );
    assert_eq!(
        std::fs::read_dir(&outside2).unwrap().count(),
        0,
        "没有写到根目录之外"
    );

    // 接收根目录本身是链接（例如 macOS 的 /tmp）：正常收
    let (real, via) = (base.join("real-root"), base.join("via-root"));
    std::fs::create_dir_all(&real).unwrap();
    symlink(&real, &via).unwrap();
    let results = browse::upload(
        &p.ctrl,
        &local,
        &names(&["plain.txt"]),
        &via.display().to_string(),
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(results[0].outcome, Some(Outcome::Done));
    assert_eq!(read(&real.join("plain.txt")), b"fine");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn sender_skips_names_it_cannot_send_and_reports_them() {
    let p = connected(NEW, NEW).await;
    let (local, remote) = (temp("skip-local"), temp("skip-remote"));
    put(&local.join("dir/good.txt"), b"good", 1);
    put(&local.join("dir/a:b.txt"), b"colon", 1);
    make_non_utf8(&local.join("dir"));
    std::os::unix::fs::symlink("/etc", local.join("dir/link")).unwrap();
    let results = browse::upload(
        &p.ctrl,
        &local,
        &names(&["dir"]),
        &remote.display().to_string(),
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        by_path(&results, "dir/good.txt").outcome,
        Some(Outcome::Done)
    );
    // 冒号对 Linux 接收方不是问题
    assert_eq!(
        by_path(&results, "dir/a:b.txt").outcome,
        Some(Outcome::Done)
    );
    assert_eq!(read(&remote.join("dir/a:b.txt")), b"colon");
    let skipped: Vec<&FileResult> = results
        .iter()
        .filter(|r| r.outcome == Some(Outcome::NotSent))
        .collect();
    assert_eq!(skipped.len(), 1 + NON_UTF8, "{results:?}");
    if NON_UTF8 == 1 {
        let utf8 = skipped.iter().find(|r| r.path.contains("bad")).unwrap();
        assert!(utf8.note.as_deref().unwrap().contains("UTF-8"));
        assert!(utf8.note.as_deref().unwrap().contains("改名后再传"));
    }
    let link = skipped.iter().find(|r| r.path == "dir/link").unwrap();
    assert!(link.note.as_deref().unwrap().contains("符号链接"));
    assert!(!remote.join("dir/link").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_the_receiver_cannot_hold_is_refused_alone() {
    // 发送方给出一个 300 字节的名字（Linux 和 macOS 的单段上限是 255）和一个正常的文件：
    // 只拒绝前者，传输继续
    let (acceptor, opener) = raw_links().await;
    let dst = temp("badname-dst");
    let (mut send, mut recv) = opener.open_stream().await.unwrap();
    let long = "x".repeat(300);
    let files = vec![
        FileMeta {
            path: long.clone(),
            size: 1,
            mtime: 1,
        },
        FileMeta {
            path: "fine.txt".into(),
            size: 4,
            mtime: 1,
        },
    ];
    write_file_msg(&mut send, &FileMsg::Offer { files })
        .await
        .unwrap();
    let dst2 = dst.clone();
    let receiver = tokio::spawn(async move {
        let (s, r) = acceptor.accept_stream().await.unwrap();
        let out = receive_files(s, r, &dst2, NEW).await;
        (out, acceptor)
    });
    let mut deframer = Deframer::new();
    let answer = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
    let FileMsg::Answer { decisions } = &answer[0] else {
        panic!("{answer:?}");
    };
    assert_eq!(
        decisions[0],
        Decision::Refuse {
            reason: RefuseReason::BadName
        }
    );
    assert!(matches!(decisions[1], Decision::Accept { .. }));
    // 发送方照答复把能发的发完
    let mut src = peerdesk_core::file::MemStore::default();
    src.sources.insert("fine.txt".into(), b"data".to_vec());
    let mut sender = peerdesk_core::file::FileSender::with_peer(
        vec![
            FileMeta {
                path: long,
                size: 1,
                mtime: 1,
            },
            FileMeta {
                path: "fine.txt".into(),
                size: 4,
                mtime: 1,
            },
        ],
        true,
    )
    .unwrap();
    sender.offer().unwrap();
    sender.on_msg(&answer[0], &mut src).unwrap();
    assert_eq!(
        sender.outcomes()[0],
        Some(Outcome::Refused(RefuseReason::BadName))
    );
    while let Some(msg) = sender.poll(&mut src).unwrap() {
        write_file_msg(&mut send, &msg).await.unwrap();
    }
    let results = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
    assert_eq!(results, vec![FileMsg::Result { index: 1, ok: true }]);
    let (out, _keep) = receiver.await.unwrap();
    let out = out.unwrap();
    assert_eq!(
        out[0].outcome,
        Some(Outcome::Refused(RefuseReason::BadName))
    );
    assert_eq!(out[1].outcome, Some(Outcome::Done));
    assert_eq!(read(&dst.join("fine.txt")), b"data");
}

#[tokio::test(flavor = "multi_thread")]
async fn long_chinese_abort_reasons_arrive_intact_and_are_cut_for_old_peers() {
    // 触发一个很长的中文错误原因：不安全的路径，路径里有 300 个汉字
    let path = format!("../{}", "路".repeat(250));
    let error_text = peerdesk_core::file::explain(&peerdesk_core::Error::UnsafePath(path.clone()));
    assert!(
        error_text.len() > 850 && error_text.len() < 1000,
        "{}",
        error_text.len()
    );
    for (caps, limit) in [(NEW, 1000usize), (Caps(0), 200usize)] {
        let (acceptor, opener) = raw_links().await;
        let (mut send, mut recv) = opener.open_stream().await.unwrap();
        write_file_msg(
            &mut send,
            &FileMsg::Offer {
                files: vec![FileMeta {
                    path: path.clone(),
                    size: 0,
                    mtime: 0,
                }],
            },
        )
        .await
        .unwrap();
        let dst = temp("abort-dst");
        let (s, r) = acceptor.accept_stream().await.unwrap();
        let out = receive_files(s, r, &dst, caps).await;
        assert!(out.is_err());
        let msgs = read_file_msgs(&mut recv, &mut Deframer::new())
            .await
            .unwrap();
        let FileMsg::Abort { reason } = &msgs[0] else {
            panic!("{msgs:?}");
        };
        assert!(reason.len() <= limit, "{} 字节，上限 {limit}", reason.len());
        if limit == 1000 {
            assert_eq!(*reason, error_text, "没有被截断");
        } else {
            assert!(reason.ends_with('…'), "{reason}");
            assert!(error_text.starts_with(reason.trim_end_matches('…')));
            assert!(reason.len() > 150, "老版本也尽量多给一些：{}", reason.len());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sender_that_cancels_and_stops_reading_first_still_gives_results() {
    // 发送方取消后马上返回、丢掉读端（QUIC 发 STOP_SENDING）。接收方这时可能还在回前面那批消息：
    // 写会报“对方停止接收”。不能因此整个传输出错（2026-11-29 Windows CI 偶发：下载返回
    // Closed("sending stopped by peer: error 0")），要接着读到对方的 Cancel，交出每个文件的结果。
    // 这里先停读、等停读到达，再让接收方必须回一条消息，把偶发的先后顺序固定下来。
    let (acceptor, opener) = raw_links().await;
    let dst = temp("stopped-dst");
    let metas = vec![
        FileMeta {
            path: "1.bin".into(),
            size: 4,
            mtime: 1,
        },
        FileMeta {
            path: "2.bin".into(),
            size: 300_000,
            mtime: 1,
        },
    ];
    let mut src = peerdesk_core::file::MemStore::default();
    src.sources.insert("1.bin".into(), b"done".to_vec());
    src.sources.insert("2.bin".into(), vec![7u8; 300_000]);
    let mut sender = peerdesk_core::file::FileSender::with_peer(metas, true).unwrap();
    let (mut send, mut recv) = opener.open_stream().await.unwrap();
    write_file_msg(&mut send, &sender.offer().unwrap())
        .await
        .unwrap();
    let dst2 = dst.clone();
    let receiver = tokio::spawn(async move {
        let (s, r) = acceptor.accept_stream().await.unwrap();
        let out = receive_files(s, r, &dst2, NEW).await;
        (out, acceptor)
    });
    let mut deframer = Deframer::new();
    let answer = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
    sender.on_msg(&answer[0], &mut src).unwrap();
    recv.stop(quinn::VarInt::from_u32(0)).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // 发完第一个文件：接收方收到 End 要回 Result，这一写一定碰上停读
    while let Some(msg) = sender.poll(&mut src).unwrap() {
        let last = matches!(msg, FileMsg::End { .. });
        write_file_msg(&mut send, &msg).await.unwrap();
        if last {
            break;
        }
    }
    write_file_msg(&mut send, &sender.cancel()).await.unwrap();
    send.finish().unwrap();
    let (out, _keep) = tokio::time::timeout(Duration::from_secs(5), receiver)
        .await
        .expect("接收方应当很快返回")
        .unwrap();
    let out = out.expect("对方停读不是错误，要交出结果");
    assert_eq!(by_path(&out, "1.bin").outcome, Some(Outcome::Done));
    assert_eq!(by_path(&out, "2.bin").outcome, Some(Outcome::Cancelled));
    assert!(by_path(&out, "2.bin")
        .note
        .as_deref()
        .unwrap()
        .contains("对方取消"));
    assert_eq!(read(&dst.join("1.bin")), b"done");
    no_parts(&dst);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_returns_even_when_the_peer_stops_reading() {
    // 对端答复后就不再读了：发送方的写会被流量控制卡住。用户取消时仍要 1 秒内返回
    use peerdesk_net::files::{send_on, TransferOpts};
    let (acceptor, opener) = raw_links().await;
    opener.set_peer_caps(NEW);
    let src = temp("stall-src");
    big_file(&src.join("big.bin"), 24);
    let files = peerdesk_net::fs_store::scan(&src, "big.bin").unwrap();
    let stuck = tokio::spawn(async move {
        let (mut send, mut recv) = acceptor.accept_stream().await.unwrap();
        read_kind(&mut recv).await.unwrap();
        let mut deframer = Deframer::new();
        let offer = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
        let mut receiver =
            peerdesk_core::file::FileReceiver::with_options(peerdesk_core::file::ReceiverOptions {
                mode: peerdesk_core::file::ConflictMode::AskPeer,
                new_peer: true,
                os: peerdesk_core::proto::PeerOs::Linux,
            });
        let mut store = peerdesk_core::file::MemStore::default();
        for reply in receiver
            .on_msg(offer.into_iter().next().unwrap(), &mut store)
            .unwrap()
        {
            write_file_msg(&mut send, &reply).await.unwrap();
        }
        // 之后一个字节都不读，也不关
        tokio::time::sleep(Duration::from_secs(20)).await;
        (send, recv, acceptor)
    });
    let (mut send, recv) = opener.open_stream().await.unwrap();
    let kind = peerdesk_net::stream::write_kind(&mut send, StreamKind::File).await;
    let progress = Arc::new(Progress::default());
    let opts_progress = Arc::clone(&progress);
    let task = tokio::spawn(async move {
        let opts = TransferOpts::new(&opts_progress).with_caps(NEW);
        send_on(send, recv, &src, files, &opts, kind).await
    });
    tokio::time::sleep(Duration::from_millis(800)).await;
    let before = progress.get().0;
    assert!(
        before > 0 && before < 24 * 1024 * 1024,
        "应当卡在中间：{before}"
    );
    let at = Instant::now();
    progress.cancel();
    let (results, _) = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("取消后 1 秒内必须返回")
        .unwrap()
        .unwrap();
    eprintln!("对端不读时取消：{:?}", at.elapsed());
    assert_eq!(results[0].outcome, Some(Outcome::Cancelled));
    stuck.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_while_the_conflict_dialog_is_open() {
    let mut p = connected(NEW, NEW).await;
    let (local, remote) = (temp("dlg-local"), temp("dlg-remote"));
    put(&local.join("a.txt"), b"new", 1);
    put(&remote.join("a.txt"), b"old", 1);
    // 界面收到了冲突但一直不回答
    let (tx, mut rx) = mpsc::channel::<(Vec<Conflict>, oneshot::Sender<Vec<Choice>>)>(1);
    let held = Arc::new(Mutex::new(Vec::new()));
    let keep = Arc::clone(&held);
    tokio::spawn(async move {
        while let Some(item) = rx.recv().await {
            keep.lock().unwrap().push(item);
        }
    });
    let progress = Arc::new(Progress::default());
    let task = {
        let (link, local, remote, progress) = (
            Arc::clone(&p.ctrl),
            local.clone(),
            remote.display().to_string(),
            Arc::clone(&progress),
        );
        tokio::spawn(async move {
            browse::upload_with(
                &link,
                &local,
                &names(&["a.txt"]),
                &remote,
                &progress,
                Some(&tx),
            )
            .await
        })
    };
    for _ in 0..200 {
        if !held.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(held.lock().unwrap().len(), 1, "对话框应当已经打开");
    let at = Instant::now();
    progress.cancel();
    let results = tokio::time::timeout(Duration::from_secs(1), task)
        .await
        .expect("取消后 1 秒内必须返回")
        .unwrap()
        .unwrap();
    assert_eq!(results[0].outcome, Some(Outcome::Cancelled));
    let host = tokio::time::timeout(Duration::from_secs(1), p.host_results.recv())
        .await
        .expect("被控端也应当 1 秒内返回")
        .unwrap()
        .unwrap();
    eprintln!("对话框打开时取消：{:?}", at.elapsed());
    assert_eq!(host[0].outcome, Some(Outcome::Cancelled));
    assert_eq!(read(&remote.join("a.txt")), b"old", "什么都没动");
    no_parts(&remote);

    // 界面丢掉回答的通道（没有人答复）：按取消处理，不挂住
    let p = connected(NEW, NEW).await;
    let (tx, mut rx) = mpsc::channel::<(Vec<Conflict>, oneshot::Sender<Vec<Choice>>)>(1);
    tokio::spawn(async move {
        while let Some((_, reply)) = rx.recv().await {
            drop(reply);
        }
    });
    let results = tokio::time::timeout(
        Duration::from_secs(2),
        browse::upload_with(
            &p.ctrl,
            &local,
            &names(&["a.txt"]),
            &remote.display().to_string(),
            &Progress::default(),
            Some(&tx),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(results[0].outcome, Some(Outcome::Cancelled));
    assert_eq!(read(&remote.join("a.txt")), b"old");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn downloads_report_what_the_host_skipped() {
    for host_new in [true, false] {
        let caps = if host_new { NEW } else { Caps(0) };
        let p = connected(caps, caps).await;
        let (remote, local) = (temp("hs-remote"), temp("hs-local"));
        put(&remote.join("d/good.txt"), b"good", 1);
        make_non_utf8(&remote.join("d"));
        std::os::unix::fs::symlink("/etc", remote.join("d/link")).unwrap();
        let results = browse::download(
            &p.ctrl,
            &remote.display().to_string(),
            &names(&["d"]),
            &local,
            &Progress::default(),
        )
        .await
        .unwrap();
        assert_eq!(by_path(&results, "d/good.txt").outcome, Some(Outcome::Done));
        let skipped: Vec<_> = results
            .iter()
            .filter(|r| r.outcome == Some(Outcome::NotSent))
            .collect();
        if host_new {
            assert_eq!(skipped.len(), 1 + NON_UTF8, "{results:?}");
            if NON_UTF8 == 1 {
                let utf8 = skipped.iter().find(|r| r.path.contains("bad")).unwrap();
                assert!(utf8.note.as_deref().unwrap().contains("UTF-8"));
                assert!(utf8.note.as_deref().unwrap().contains("改名后再传"));
            }
            let link = skipped.iter().find(|r| r.path == "d/link").unwrap();
            assert!(link.note.as_deref().unwrap().contains("符号链接"));
        } else {
            // 老版本的线上没有这条消息：控制端看不到（被控端日志里有）
            assert!(skipped.is_empty());
        }
    }

    // 一个能传的都没有：只收到跳过的清单，也不报错
    let p = connected(NEW, NEW).await;
    let (remote, local) = (temp("hs2-remote"), temp("hs2-local"));
    std::fs::create_dir_all(remote.join("e")).unwrap();
    std::os::unix::fs::symlink("/etc", remote.join("e/only-link")).unwrap();
    let results = browse::download(
        &p.ctrl,
        &remote.display().to_string(),
        &names(&["e"]),
        &local,
        &Progress::default(),
    )
    .await
    .unwrap();
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0].outcome, Some(Outcome::NotSent));
}
