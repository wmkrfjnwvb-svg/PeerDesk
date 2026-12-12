use super::*;
use peerdesk_core::clipboard::Limits;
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
    fn read_files(&self, paths: &[PathBuf]) -> Option<Copied> {
        assert_eq!(paths, self.paths);
        self.read()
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
    FileTransfer::inline(vec!["a".into()], 3)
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
    assert!(!d.done_dir(None));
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
    let inline = |id| FileAction::Inline {
        id,
        names: vec!["a".into(), "b".into()],
    };
    let download = |id| FileAction::Download {
        id,
        paths: vec![("/".into(), "a".into()); 2],
    };
    for action in [inline(2), download(2), FileAction::Uploaded { id: 2 }] {
        control(&mut d, action).await.unwrap();
    }
    assert!(d.next_msg().is_none());
    for action in [inline(3), download(3)] {
        assert_eq!(
            control(&mut d, action).await,
            Err(NetError::Protocol("粘贴文件清单不一致"))
        );
    }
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
    assert!(!d.done_dir(None));
    assert_eq!(answer.try_recv().unwrap(), Err("暂存项类型无效".into()));
    assert!(!dir.exists());
}

#[tokio::test]
async fn inline_cancellation_prevents_materialization_and_returns_a_negative_receipt() {
    let mut d = host();
    d.materialize(files()).await.unwrap();
    assert!(d.next_msg().is_none());
    let (dir, answer) = request(&mut d, false);
    control(
        &mut d,
        FileAction::Inline {
            id: 3,
            names: vec!["a".into()],
        },
    )
    .await
    .unwrap();
    let task = transfer();
    task.cancel();
    d.inline = Some((false, task.clone()));
    d.materialize(files()).await.unwrap();
    assert_eq!(answer.try_recv().unwrap(), Err("已取消".into()));
    assert_eq!(task.result(), Some(Err("已取消".into())));
    assert_eq!(take(&mut d), FileAction::Receipt { id: 3, ok: false });
    assert!(!dir.exists());
}

#[tokio::test]
async fn interrupted_pulls_release_staging_and_notify_only_the_matching_peer() {
    for expired in [true, false] {
        let mut d = host();
        let (dir, answer) = request(&mut d, expired);
        let task = transfer();
        if expired {
            d.bulk = Some(Bulk {
                id: 3,
                upload: false,
                task: task.clone(),
                result: tokio::spawn(async { Ok(()) }),
            });
        } else {
            task.cancel();
            d.inline = Some((false, task.clone()));
        }
        d.tick(&mut sender()).await.unwrap();
        assert_eq!(take(&mut d), FileAction::Stop { id: 3 });
        assert!(task.cancelled() && d.bulk.is_none() && d.inline.is_none());
        assert!(answer.try_recv().unwrap().is_err());
        assert!(!dir.exists());
    }
}

#[tokio::test]
async fn sender_withdraws_unavailable_or_unrepresentable_files() {
    let big = Copied::TooLarge {
        kind: ClipKind::Files,
        size: 30_000_000,
    };
    let tiny = Copied::Clip(files());
    let limits = Limits {
        files: 0,
        ..Limits::DEFAULT
    };
    let too_many = usize::try_from(limits.of(ClipKind::Files)).unwrap() + 1;
    let over = Copied::Clip(Clip {
        kind: ClipKind::Files,
        data: vec![0; too_many],
    });
    for (name, version, copy, dest) in [
        ("a", 6, Some(tiny.clone()), ""),
        ("a", 7, None, ""),
        ("a", 7, Some(over), ""),
        ("bad\nname", 7, Some(tiny), ""),
        ("/", 7, Some(big.clone()), ""),
        ("bad\nname", 7, Some(big.clone()), ""),
        ("a", 7, Some(big), "unexpected"),
    ] {
        let mut d = host();
        let paths = vec![PathBuf::from(name)];
        d.clipboard = Arc::new(Memory {
            paths: paths.clone(),
            copied: copy,
        });
        let mut s = Sender::new(limits);
        d.changed(version, paths, &mut s).unwrap();
        assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
        d.serve(1, dest.to_owned(), &mut s).await.unwrap();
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
    d.inline = Some((true, task.clone()));
    d.serve(2, String::new(), &mut s).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 2 });
    d.serve(1, String::new(), &mut s).await.unwrap();
    control(&mut d, FileAction::Receipt { id: 2, ok: true })
        .await
        .unwrap();
    assert!(d.next_msg().is_none() && task.result().is_none());
    task.cancel();
    d.tick(&mut s).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
}

#[tokio::test]
async fn revoked_source_cannot_be_replayed_even_if_the_clipboard_is_unchanged() {
    let paths = vec![PathBuf::from("a")];
    let mut d = Demand::new(
        Some(Side::Host { files: true }),
        Arc::new(Memory {
            paths: paths.clone(),
            copied: Some(Copied::Clip(files())),
        }),
    );
    let mut s = sender();
    d.changed(7, paths.clone(), &mut s).unwrap();
    assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
    d.serve(1, String::new(), &mut s).await.unwrap();
    assert!(matches!(take(&mut d), FileAction::Inline { id: 1, .. }));
    assert!(s.pending() > 0);

    // 共享方撤销本次复制，连已排队的文件数据也不能继续发送。
    let task = transfer();
    task.cancel();
    d.inline = Some((true, task));
    d.tick(&mut s).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
    d.serve(1, String::new(), &mut s).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
    assert_eq!(s.pending(), 0);

    // 重新复制后旧请求不能撤销新一代。
    d.changed(7, paths, &mut s).unwrap();
    assert_eq!(take(&mut d), FileAction::List { id: 2, count: 1 });
    d.serve(1, String::new(), &mut s).await.unwrap();
    assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
    d.serve(2, String::new(), &mut s).await.unwrap();
    assert!(matches!(take(&mut d), FileAction::Inline { id: 2, .. }));
}

#[tokio::test]
async fn cancellation_before_bulk_publication_discards_complete_staging() {
    let mut d = host();
    let (dir, answer) = request(&mut d, false);
    std::fs::write(dir.join("complete"), b"ready").unwrap();
    let task = transfer();
    let result = tokio::spawn(async { Ok(()) });
    while !result.is_finished() {
        tokio::task::yield_now().await;
    }
    d.bulk = Some(Bulk {
        id: 3,
        upload: false,
        task: task.clone(),
        result,
    });
    task.cancel();
    d.tick(&mut sender()).await.unwrap();
    assert_eq!(answer.try_recv().unwrap(), Err("已取消".into()));
    assert_eq!(task.result(), Some(Err("已取消".into())));
    assert!(!dir.exists());
    let (pull, _retry) = Pull::for_test(3, false);
    d.request(pull).unwrap();
    assert!(matches!(take(&mut d), FileAction::Fetch { id: 3, .. }));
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
        d.tick(&mut sender()).await.unwrap();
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
    let _ = s.offer(&Clip::text("later"));
    let receive = transfer();
    receive.cancel();
    d.inline = Some((false, receive));
    d.tick(&mut s).await.unwrap();
    assert!(matches!(
        s.next_msg(),
        Some(ClipMsg::Offer {
            kind: ClipKind::Text,
            ..
        })
    ));
    assert!(d.next_msg().is_none());
    let send = transfer();
    send.cancel();
    d.inline = Some((true, send));
    d.tick(&mut s).await.unwrap();
    assert!(d.next_msg().is_none());
}

#[tokio::test]
async fn a_peer_stop_allows_reuse_only_if_the_sender_did_not_revoke() {
    for revoked in [false, true] {
        let mut d = host();
        d.changed(7, vec!["a".into()], &mut sender()).unwrap();
        assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
        let task = transfer();
        if revoked {
            task.cancel();
        }
        d.inline = Some((true, task.clone()));
        control(&mut d, FileAction::Stop { id: 1 }).await.unwrap();
        assert!(task.cancelled());
        if revoked {
            assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
            assert!(d.source.is_none());
        } else {
            assert!(d.next_msg().is_none());
            assert_eq!(d.source.as_ref().unwrap().id, 1);
        }
    }
}

#[tokio::test]
async fn cancelled_upload_is_not_published_even_if_the_worker_or_receipt_was_ready() {
    for receipt in [false, true] {
        let mut d = host();
        let mut s = sender();
        d.changed(7, vec!["a".into()], &mut s).unwrap();
        assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
        let task = transfer();
        task.cancel();
        if receipt {
            d.inline = Some((true, task.clone()));
            control(&mut d, FileAction::Receipt { id: 1, ok: true })
                .await
                .unwrap();
        } else {
            let result = tokio::spawn(async { Ok(()) });
            while !result.is_finished() {
                tokio::task::yield_now().await;
            }
            d.bulk = Some(Bulk {
                id: 1,
                upload: true,
                task: task.clone(),
                result,
            });
            d.tick(&mut s).await.unwrap();
        }
        assert_eq!(take(&mut d), FileAction::Withdraw { id: 1 });
        assert!(d.source.is_none() && d.next_msg().is_none());
        assert_eq!(task.result(), Some(Err("已取消".into())));
    }
}

#[tokio::test]
async fn matching_negative_receipt_finishes_only_the_outgoing_task() {
    let mut d = host();
    d.changed(7, vec!["a".into()], &mut sender()).unwrap();
    let receive = transfer();
    d.inline = Some((false, receive.clone()));
    let receipt = FileAction::Receipt { id: 1, ok: false };
    control(&mut d, receipt.clone()).await.unwrap();
    assert!(d.inline.is_some() && receive.result().is_none());
    let send = transfer();
    d.inline = Some((true, send.clone()));
    control(&mut d, receipt).await.unwrap();
    assert!(send.result().unwrap().is_err() && d.inline.is_none());
}

#[tokio::test]
async fn replacing_the_source_cancels_the_old_task_before_advertising_the_new_one() {
    let mut d = host();
    let mut s = sender();
    d.changed(7, vec!["first".into()], &mut s).unwrap();
    assert_eq!(take(&mut d), FileAction::List { id: 1, count: 1 });
    let task = transfer();
    d.inline = Some((true, task.clone()));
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
async fn repeated_download_cannot_replace_a_transfer_waiting_for_a_file_link() {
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
