use super::super::Copied;
use super::*;
use peerdesk_core::clipboard::Limits;
use peerdesk_core::clipboard::{Clip, ClipKind};
use std::sync::mpsc::Receiver;

type Answer = Receiver<Result<Vec<PathBuf>, String>>;

fn files() -> Clip {
    Clip {
        kind: ClipKind::Files,
        data: vec![1, 2, 3],
    }
}

// 不打开真实剪贴板。特意保留 publish 的默认失败路径。
struct Memory {
    paths: Vec<PathBuf>,
    copied: Option<Copied>,
}
impl SystemClipboard for Memory {
    fn change_count(&self) -> u64 {
        7
    }
    fn read(&self) -> Option<Copied> {
        self.copied.clone()
    }
    fn write(&self, _: &Clip) -> Result<u64, String> {
        Err("禁止写入".into())
    }
    fn file_paths(&self) -> Vec<PathBuf> {
        self.paths.clone()
    }
    fn validate_files(&self, paths: &[PathBuf]) -> bool {
        assert_eq!(paths, self.paths);
        self.copied.is_some()
    }
}

fn host() -> Demand {
    Demand::new(
        Some(Side::Host { files: true }),
        Arc::new(Memory {
            paths: vec![],
            copied: None,
        }),
    )
}
fn sender() -> Sender {
    Sender::new(Limits::DEFAULT)
}
fn take(d: &mut Demand) -> FileAction {
    let Some(ClipMsg::Files(bytes)) = d.next_msg() else {
        panic!("缺少剪贴板控制消息")
    };
    FileAction::decode(&bytes).unwrap()
}
async fn control(d: &mut Demand, action: FileAction) -> Result<(), NetError> {
    let ClipMsg::Files(bytes) = action.message().unwrap() else {
        panic!("不是文件消息")
    };
    d.control(&bytes, &mut sender(), &mut 7).await
}
fn request(d: &mut Demand, expired: bool) -> (PathBuf, Answer) {
    let (pull, reply) = Pull::for_test(3, expired);
    d.remote = Some((3, 1));
    d.request(pull).unwrap();
    let path = d.pending.as_ref().unwrap().dir.clone();
    assert_eq!(
        take(d),
        FileAction::Fetch {
            id: 3,
            destination: path.display().to_string()
        }
    );
    (path, reply)
}
fn transfer() -> FileTransfer {
    FileTransfer::new(vec!["a".into()])
}

#[tokio::test]
async fn unavailable_or_denied_offers_never_become_fetchable() {
    let mut d = host();
    let list = FileAction::List { id: 1, count: 1 };
    control(&mut d, list.clone()).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Stop { id: 1 });
    assert!(d.remote.is_none());
    d.side = Some(Side::Host { files: false });
    control(&mut d, list.clone()).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Stop { id: 1 });
    d.side = None;
    assert_eq!(
        control(&mut d, list).await,
        Err(NetError::Protocol("没有协商文件按需粘贴"))
    );
    assert!(d.next_msg().is_none());
}

#[test]
fn staging_failure_and_oversized_lists_fail_without_publishing() {
    let mut d = host();
    assert!(!d.done_dir());
    d.changed(
        7,
        vec![PathBuf::from("a"); peerdesk_core::browse::MAX_ITEMS + 1],
        &mut sender(),
    )
    .unwrap();
    assert!(d.source.is_none());
    d.remote = Some((3, 1));
    let (pull, reply) = Pull::for_test(3, false);
    d.request_using(pull, || Err(std::io::Error::other("磁盘不可用")))
        .unwrap();
    assert_eq!(reply.try_recv().unwrap(), Err("磁盘不可用".into()));
    assert!(d.pending.is_none() && d.next_msg().is_none());
}

#[tokio::test]
async fn stale_or_inconsistent_manifests_never_start_file_transfer() {
    let mut d = host();
    let (dir, answer) = request(&mut d, false);
    let download = |id| FileAction::Download {
        id,
        paths: vec![("/".into(), "a".into()); 2],
    };
    for action in [download(2), FileAction::Uploaded { id: 2 }] {
        control(&mut d, action).await.unwrap();
    }
    assert!(d.next_msg().is_none());
    assert_eq!(
        control(&mut d, download(3)).await,
        Err(NetError::Protocol("粘贴文件清单不一致"))
    );
    assert_eq!(
        control(
            &mut d,
            FileAction::Download {
                id: 3,
                paths: vec![("folder".into(), "a".into())]
            }
        )
        .await,
        Err(NetError::Protocol("只有控制端可以连接文件管理"))
    );
    control(&mut d, FileAction::Uploaded { id: 3 })
        .await
        .unwrap();
    assert_eq!(take(&mut d), FileAction::Receipt { id: 3, ok: false });
    assert_eq!(answer.try_recv().unwrap(), Err("文件未全部送达".into()));
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn a_symlink_is_not_a_staged_file() {
    let mut d = host();
    let (dir, answer) = request(&mut d, false);
    std::os::unix::fs::symlink("absent", dir.join("alias")).unwrap();
    assert!(!d.done_dir());
    assert_eq!(answer.try_recv().unwrap(), Err("暂存项类型无效".into()));
    assert!(!dir.exists());
}

#[tokio::test]
async fn an_inline_packet_is_rejected_and_never_staged() {
    let mut d = host();
    let (path, rx) = request(&mut d, false);
    assert!(d
        .control(&[3, 0, 0, 0, 3, 0, 1, 0, 1, b'a'], &mut sender(), &mut 7)
        .await
        .is_err());
    assert!(std::fs::read_dir(&path).unwrap().next().is_none());
    drop(d);
    assert!(rx.try_recv().unwrap().is_err());
    assert!(!path.exists());
}

#[tokio::test]
async fn interrupted_pulls_release_staging_and_notify_only_the_matching_peer() {
    for expired in [true, false] {
        let mut d = host();
        let (dir, answer) = request(&mut d, expired);
        let task = transfer();
        if !expired {
            task.cancel();
        }
        d.bulk = Some(Bulk {
            id: 3,
            upload: false,
            task: task.clone(),
            result: tokio::spawn(std::future::pending()),
        });
        d.tick().await.unwrap();
        assert_eq!(take(&mut d), FileAction::Stop { id: 3 });
        assert!(task.cancelled() && d.bulk.is_none() && d.receipt.is_none());
        assert!(answer.try_recv().unwrap().is_err());
        assert!(!dir.exists());
    }
}

#[tokio::test]
async fn sender_withdraws_unavailable_or_unrepresentable_files() {
    for (name, version, copy, dest) in [
        ("a", 6, Some(Copied::Clip(files())), ""),
        ("a", 7, None, ""),
        ("/", 7, Some(Copied::Clip(files())), ""),
        ("bad\nname", 7, Some(Copied::Clip(files())), ""),
        ("a", 7, Some(Copied::Clip(files())), "unexpected"),
    ] {
        let mut d = host();
        let paths = vec![PathBuf::from(name)];
        d.clipboard = Arc::new(Memory {
            paths: paths.clone(),
            copied: copy,
        });
        let mut s = sender();
        d.changed(version, paths, &mut s).unwrap();
        assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
        d.serve(1, dest.to_owned()).await.unwrap();
        assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
        assert!(s.next_msg().is_none());
    }
}

#[tokio::test]
async fn stale_and_repeated_fetches_do_not_replace_active_transfers() {
    let mut d = host();
    let mut s = sender();
    d.changed(7, vec!["a".into()], &mut s).unwrap();
    assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
    let task = transfer();
    d.receipt = Some((1, task.clone()));
    d.serve(2, String::new()).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 2 });
    d.serve(1, String::new()).await.unwrap();
    control(&mut d, FileAction::Receipt { id: 2, ok: true })
        .await
        .unwrap();
    assert!(d.next_msg().is_none() && task.result().is_none());
    task.cancel();
    d.tick().await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
}

#[tokio::test]
async fn bulk_failures_propagate_to_the_correct_end_without_success() {
    for (upload, result) in [
        (true, Err("读取失败")),
        (false, Err("写入失败")),
        (false, Ok(())),
    ] {
        let mut d = host();
        let pending = (!upload).then(|| request(&mut d, false));
        let task = transfer();
        let result = tokio::spawn(async move { result.map_err(str::to_owned) });
        while !result.is_finished() {
            tokio::task::yield_now().await;
        }
        d.bulk = Some(Bulk {
            id: 3,
            upload,
            task: task.clone(),
            result,
        });
        d.tick().await.unwrap();
        let failure = task.result().unwrap().unwrap_err();
        if let Some((dir, answer)) = pending {
            assert_eq!(answer.try_recv().unwrap(), Err(failure));
            assert!(!dir.exists());
        } else {
            assert_eq!(failure, "读取失败");
            assert_eq!(take(&mut d), FileAction::Withdraw { id: 3 });
        }
        assert!(d.next_msg().is_none() && d.bulk.is_none());
    }
}

#[tokio::test]
async fn delayed_cancellation_cannot_discard_a_new_text_or_request() {
    let mut d = host();
    let mut s = sender();
    let _ = s.offer(&Clip::text("newer"));
    let old = transfer();
    old.cancel();
    d.receipt = Some((1, old));
    d.tick().await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
    assert!(s.pending() > 0);
}

#[tokio::test]
async fn matching_negative_receipt_finishes_only_the_outgoing_task() {
    let mut d = host();
    d.changed(7, vec!["a".into()], &mut sender()).unwrap();
    let task = transfer();
    d.receipt = Some((1, task.clone()));
    control(&mut d, FileAction::Receipt { id: 2, ok: false })
        .await
        .unwrap();
    assert!(d.receipt.is_some() && task.result().is_none());
    control(&mut d, FileAction::Receipt { id: 1, ok: false })
        .await
        .unwrap();
    assert!(task.result().unwrap().is_err() && d.receipt.is_none());
}

#[tokio::test]
async fn replacing_the_source_cancels_the_old_task_before_advertising_the_new_one() {
    let mut d = host();
    let mut s = sender();
    d.changed(7, vec!["first".into()], &mut s).unwrap();
    assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
    let task = transfer();
    d.receipt = Some((1, task.clone()));
    let _ = s.offer(&files());
    assert!(s.pending() > 0);
    d.changed(8, vec!["next".into(), "other".into()], &mut s)
        .unwrap();
    assert!(task.cancelled());
    assert_eq!(s.pending(), 0);
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
    assert_eq!(take(&mut d), FileAction::List { id: 2, count: 2 });
    control(&mut d, FileAction::Stop { id: 1 }).await.unwrap();
    assert_eq!(d.source.as_ref().unwrap().version, 8);
}

#[tokio::test]
async fn repeated_download_cannot_replace_a_running_transfer() {
    let (peer, _remote, _control_node, _host_node) = crate::files::tests::loopback().await;
    let clip = Arc::new(crate::clipsync::MemClipboard::default());
    let mut d = Demand::new(Some(Side::Controller(Arc::new(peer))), clip.clone());
    let download = || Direction::Receive(vec![("docs".into(), "item".into())], PathBuf::new());
    d.start_bulk(8, download()).unwrap();
    let first = d.bulk.as_ref().unwrap().task.clone();
    d.start_bulk(8, download()).unwrap();
    assert_eq!(clip.notes(), [ClipNote::Transfer(first.clone())]);
    let bulk = d.bulk.take().unwrap();
    assert_eq!(bulk.task, first);
    first.cancel();
    assert_eq!(bulk.result.await.unwrap(), Err("已取消".to_owned()));
}

struct Provider;
impl SystemClipboard for Provider {
    fn change_count(&self) -> u64 {
        8
    }
    fn read(&self) -> Option<Copied> {
        None
    }
    fn write(&self, _: &Clip) -> Result<u64, String> {
        Err("禁止写入".into())
    }
    fn publish(&self, _: FileOffer) -> Result<u64, String> {
        Ok(self.change_count())
    }
}

async fn trace_file_requests() {
    let mut source = host();
    source
        .changed(
            7,
            vec!["private-name".into(), "folder".into()],
            &mut sender(),
        )
        .unwrap();
    let mut d = Demand::new(Some(Side::Host { files: true }), Arc::new(Provider));
    control(&mut d, take(&mut source)).await.unwrap();
    let offer = d.published.clone().unwrap();
    assert_eq!(offer.count(), 2);
    assert!(d.pulls.try_recv().is_err());
    let reader = std::thread::spawn(move || offer.fetch());
    let pull = tokio::time::timeout(std::time::Duration::from_secs(5), d.pulls.recv())
        .await
        .unwrap()
        .unwrap();
    d.request(pull).unwrap();
    let FileAction::Fetch { destination, .. } = take(&mut d) else {
        panic!("没有发出文件请求");
    };
    let activity = crate::clipsync::destination_activity(Path::new(&destination)).unwrap();
    let now = std::time::Instant::now();
    activity.progress(now);
    activity.progress(now);
    control(&mut d, FileAction::Withdraw { id: 1 })
        .await
        .unwrap();
    assert!(reader.join().unwrap().is_err());
    assert!(!Path::new(&destination).exists());

    // 传完后等待回执期间断开，发送端也要留下取消记录。
    let task = FileTransfer::with_offer(Some(1), vec!["private-name".into()]);
    task.clone().note_progress_window(true);
    task.note_progress_window(false);
    source.receipt = Some((1, task));
    drop(source);

    // 后一次复制空目录，没有正文也能成功暂存。
    let (dir, answer) = request(&mut d, false);
    let empty = dir.join("private-name");
    std::fs::create_dir(&empty).unwrap();
    control(&mut d, FileAction::Uploaded { id: 3 })
        .await
        .unwrap();
    assert_eq!(
        answer.try_recv().unwrap().unwrap(),
        std::slice::from_ref(&empty)
    );
    std::fs::remove_dir(empty).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

// 全局日志器只能初始化一次，在单独的测试进程里走客户端实际使用的日志路径。
#[tokio::test]
async fn clipboard_trace_separates_enumeration_first_data_and_cancellation() {
    const CHILD: &str = "PEERDESK_TEST_CLIP_TRACE_DIR";
    if let Some(dir) = std::env::var_os(CHILD) {
        crate::logfile::init(Path::new(&dir), false);
        trace_file_requests().await;
        return;
    }
    let dir = std::env::temp_dir().join(format!("pd-clip-trace-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg(std::thread::current().name().unwrap())
        .env(CHILD, &dir)
        .status()
        .unwrap();
    assert!(status.success());
    let file = dir.join(crate::logfile::FILE);
    let log = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(dir).unwrap();
    assert!(!log.contains("private-name") && !log.contains("PeerDesk-paste-"));
    let events: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once("clip_file ").map(|(_, fields)| fields))
        .collect();
    assert_eq!(
        events,
        [
            "id=1 stage=announce",
            "id=1 stage=published",
            "id=1 stage=provider_read",
            "id=1 stage=fetch",
            "id=1 stage=first_data",
            "id=1 stage=cancelled",
            "id=1 stage=progress_draw",
            "id=1 stage=progress_drop",
            "id=1 stage=cancelled",
            "id=3 stage=fetch",
            "id=3 stage=staged",
        ]
    );
}
