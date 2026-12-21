//! 剪贴板同步：真实 QUIC 会话，两端用内存里的剪贴板（测试不碰开发者电脑的剪贴板）。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

#[path = "support/clipboard.rs"]
mod clipboard_fixture;
#[path = "support/picture.rs"]
mod picture;

use clipboard_fixture::Files;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::clipboard::{pack_files, Clip, ClipKind, Limits, PackedFile};
use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::clipsync::{ClipNote, ClipboardHandle, Copied, MemClipboard, SystemClipboard};
use peerdesk_net::controller::{self, ControllerOptions};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::{Identity, Node};
use tokio::sync::{mpsc, Notify};

struct NoInput;
impl InputSink for NoInput {
    fn inject(&mut self, _: &peerdesk_core::input::InputEvent) {}
}

/// 只观察同步任务的真实版本读取。测试自己查询内存剪贴板不会触发就绪。
#[derive(Default)]
struct Observed {
    inner: Arc<MemClipboard>,
    baseline: Notify,
}

impl SystemClipboard for Observed {
    fn change_count(&self) -> u64 {
        let version = self.inner.change_count();
        self.baseline.notify_one();
        version
    }

    fn read(&self) -> Option<Copied> {
        self.inner.read()
    }

    fn write(&self, clip: &Clip) -> Result<u64, String> {
        self.inner.write(clip)
    }

    fn note(&self, note: ClipNote) {
        self.inner.note(note);
    }
}

fn session(id: &Identity, caps: Caps) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: picture::caps(caps).with(Caps::FILE_BROWSE),
        policy: Policy::recommended(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

/// 等 `clip` 里出现 `want`，返回用了多久。
async fn arrives(clip: &MemClipboard, want: &Clip) -> Duration {
    let start = Instant::now();
    while clip.get().as_ref() != Some(want) {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "剪贴板内容没有到达，类型 {:?}，大小 {} 字节",
            want.kind,
            want.data.len()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    start.elapsed()
}

/// 跑一次会话：`script` 在会话期间操作两端的剪贴板。
async fn session_with<F, Fut>(
    host_caps: Caps,
    host_allows: bool,
    host_has_clipboard: bool,
    script: F,
) where
    F: FnOnce(Arc<MemClipboard>, Arc<MemClipboard>, Files) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let policy = Policy::recommended();
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let (host_link, ctrl_link) = (h.unwrap().unwrap(), c.unwrap());

    let files = Files::new(&host_id, &ctrl_id);
    let host_clip = Arc::new(Observed::default());
    let ctrl_clip = Arc::new(Observed::default());
    let mut opts = HostOptions::new(session(&host_id, host_caps), 30, std::env::temp_dir());
    opts.clipboard = host_has_clipboard.then(|| ClipboardHandle(host_clip.clone()));
    opts.permissions.clipboard = host_allows;
    opts.name = "测试电脑 01".into();
    let host_task = tokio::spawn(host::serve(
        host_link,
        opts,
        Box::new(DemoDesktop::new(320, 180, 1)),
        Box::new(NoInput),
    ));
    let (seen_os, mut os_report) = mpsc::channel(1);
    let probe = controller::EstablishedHook(Arc::new(move |caps: Caps, name: &str| {
        seen_os.try_send((caps.os(), name.to_owned())).unwrap();
    }));
    assert_eq!(format!("{probe:?}"), "EstablishedHook");
    let (tx, rx) = mpsc::channel(4);
    let ctrl = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(
                &ctrl_id,
                Caps::CLIPBOARD
                    .with(Caps::CLIPBOARD_FILES)
                    .with(Caps::CLIPBOARD_PULL),
            ),
            deadline_us: 200_000,
            duration: None,
            clipboard: Some(files.wrap(ClipboardHandle(ctrl_clip.clone()))),
            on_established: Some(probe),
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    ));
    // 画面就绪后才启动剪贴板。未授权、未协商或无设备时不能等不存在的基线。
    let peer = tokio::time::timeout(Duration::from_secs(5), os_report.recv())
        .await
        .unwrap();
    assert_eq!(
        peer,
        Some((
            peerdesk_core::proto::PeerOs::current(),
            "测试电脑 01".into()
        ))
    );
    if host_caps.has(Caps::CLIPBOARD) && host_allows && host_has_clipboard {
        tokio::time::timeout(Duration::from_secs(5), async {
            ctrl_clip.baseline.notified().await;
            host_clip.baseline.notified().await;
        })
        .await
        .unwrap();
    }
    // 没有复制就不能预先建立文件连接。
    assert_eq!((files.requests(), files.connections()), (0, 0));
    assert!(files.link().is_none());
    script(host_clip.inner.clone(), ctrl_clip.inner.clone(), files).await;
    drop(tx);
    ctrl.abort();
    let _ = ctrl.await;
    let _ = tokio::time::timeout(Duration::from_secs(5), host_task).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn text_and_images_sync_both_ways() {
    session_with(
        Caps::CLIPBOARD,
        true,
        true,
        |host, ctrl, files| async move {
            // 控制端 → 被控端：文本。门槛：300 ms 内可以粘贴
            let text = Clip::text("从控制端复制的文字 copied text");
            ctrl.copy(text.clone());
            let took = arrives(&host, &text).await;
            assert!(took < Duration::from_millis(300), "文本同步用了 {took:?}");

            // 文本同步、文件浏览和后续图片都得走这同一条已认证的文件连接。
            let first = files.link().unwrap();
            let listed =
                peerdesk_net::browse::request(&first, &peerdesk_core::browse::Request::Places)
                    .await
                    .unwrap();
            assert!(matches!(listed, peerdesk_core::browse::Reply::Places(_)));
            // 被控端 → 控制端：一张 2 MB 的“截图”（多块）
            let png = Clip {
                kind: ClipKind::Png,
                data: (0..2_000_000u32)
                    .map(|i| u8::try_from(i % 249).unwrap())
                    .collect(),
            };
            host.copy(png.clone());
            let took = arrives(&ctrl, &png).await;
            assert!(took < Duration::from_secs(1), "2 MB 图片同步用了 {took:?}");

            // 写进控制端的内容不会被发回去（防回声）：被控端的剪贴板保持不变
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(host.get(), Some(png));

            // 太大的内容不同步，两端都得到提示
            let huge = Clip {
                kind: ClipKind::Text,
                data: vec![b'a'; usize::try_from(Limits::DEFAULT.text).unwrap() + 1],
            };
            ctrl.copy(huge);
            let start = Instant::now();
            while !host
                .notes()
                .iter()
                .any(|n| matches!(n, ClipNote::RemoteTooLarge { .. }))
            {
                assert!(start.elapsed() < Duration::from_secs(5), "没有收到超限提示");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(ctrl
                .notes()
                .iter()
                .any(|n| matches!(n, ClipNote::LocalTooLarge { .. })));
            assert!(host
                .notes()
                .iter()
                .any(|n| matches!(n, ClipNote::Received { .. })));
            assert_eq!((files.requests(), files.connections()), (1, 1));
            assert!(Arc::ptr_eq(&first, &files.link().unwrap()));
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unavailable_or_unauthorized_clipboard_cannot_open_a_channel() {
    // 未协商、权限关闭或系统不可用时，画面仍然可用，剪贴板不能触发文件连接。
    for (caps, allows, has) in [
        (Caps(0), true, true),
        (Caps::CLIPBOARD, false, true),
        (Caps::CLIPBOARD, true, false),
    ] {
        session_with(caps, allows, has, |host, ctrl, files| async move {
            ctrl.copy(Clip::text("secret"));
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(host.get(), None);
            assert_eq!((files.requests(), files.connections()), (0, 0));
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_write_does_not_stop_syncing() {
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl, _| async move {
        // 被控端的剪贴板被别的程序占着：第一份内容重试后仍写不进去
        host.fail_next_writes(5);
        ctrl.copy(Clip::text("first"));
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(host.get(), None);
        // 之后的复制照常同步（原来写失败会结束整个剪贴板同步）
        let second = Clip::text("second");
        ctrl.copy(second.clone());
        let took = arrives(&host, &second).await;
        assert!(took < Duration::from_millis(600), "{took:?}");
    })
    .await;
}

fn packed(files: &[(&str, usize)]) -> Clip {
    let files: Vec<PackedFile> = files
        .iter()
        .map(|(p, n)| PackedFile {
            path: (*p).into(),
            data: vec![7; *n],
        })
        .collect();
    Clip {
        kind: ClipKind::Files,
        data: pack_files(&files).unwrap(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn packed_files_cannot_bypass_demand_or_files_permission() {
    // 即使系统适配器直接返回了一个内容完整的小文件包，也不能代替有效的路径清单及粘贴请求。
    for caps in [
        Caps::CLIPBOARD,
        Caps::CLIPBOARD
            .with(Caps::CLIPBOARD_FILES)
            .with(Caps::CLIPBOARD_PULL),
    ] {
        session_with(caps, true, true, |host, ctrl, files| async move {
            let before = Clip::text("normal");
            ctrl.copy(before.clone());
            arrives(&host, &before).await;
            ctrl.copy(packed(&[("报告/a.txt", 10), ("报告/b.bin", 1000)]));
            tokio::time::sleep(Duration::from_millis(350)).await;
            assert_eq!(host.get(), Some(before));
            assert!(!host.notes().iter().any(|n| matches!(
                n,
                ClipNote::Received {
                    kind: ClipKind::Files,
                    ..
                } | ClipNote::Transfer(_)
            )));
            let after = Clip::text("still works");
            ctrl.copy(after.clone());
            arrives(&host, &after).await;
            assert_eq!((files.requests(), files.connections()), (1, 1));
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn host_can_wake_the_channel_on_first_copy() {
    session_with(
        Caps::CLIPBOARD,
        true,
        true,
        |host, ctrl, files| async move {
            let first = Clip::text("host first");
            host.copy(first.clone());
            arrives(&ctrl, &first).await;
            let response = Clip::text("reply");
            ctrl.copy(response.clone());
            arrives(&host, &response).await;
            assert_eq!((files.requests(), files.connections()), (1, 1));
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn identical_content_on_both_sides_is_not_rewritten() {
    // 另一个远程软件（例如 ToDesk）也在同步剪贴板：两边几乎同时有了同样的内容。
    // 各自收到对方发来的同一份内容时不再写一遍（原来会来回覆盖）。
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl, _| async move {
        let same = Clip::text("同一段文字");
        host.copy(same.clone());
        ctrl.copy(same.clone());
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(host.get(), Some(same.clone()));
        assert_eq!(ctrl.get(), Some(same));
        let rewrites = |c: &MemClipboard| {
            c.notes()
                .iter()
                .filter(|n| matches!(n, ClipNote::Received { .. }))
                .count()
        };
        assert_eq!((rewrites(&host), rewrites(&ctrl)), (0, 0));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_copy_survives_writes_that_take_longer_than_a_poll() {
    // 15 MB 的图片：写一块要等对方读走（流量控制），比 100 ms 的轮询间隔长。
    // 原来写到一半被轮询打断后整块重写，流里的数据错位，剪贴板同步断掉（CI 上复现）。
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl, _| async move {
        let big = Clip {
            kind: ClipKind::Png,
            data: (0..15u32 << 20)
                .map(|i| u8::try_from(i % 251).unwrap())
                .collect(),
        };
        ctrl.copy(big.clone());
        arrives(&host, &big).await;
        // 之后同步照常
        let after = Clip::text("after");
        ctrl.copy(after.clone());
        arrives(&host, &after).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn alternating_owners_can_copy_the_first_value_again() {
    session_with(
        Caps::CLIPBOARD.with(Caps::CLIPBOARD_FILES),
        true,
        true,
        |host, ctrl, _| async move {
            for value in [
                Clip::text("再次复制"),
                Clip {
                    kind: ClipKind::Png,
                    data: vec![2; 4096],
                },
            ] {
                let other = Clip::text("中间内容");
                host.copy(value.clone());
                arrives(&ctrl, &value).await;
                ctrl.copy(other.clone());
                arrives(&host, &other).await;
                host.copy(value.clone());
                arrives(&ctrl, &value).await;
            }
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_remote_write_does_not_mark_a_later_local_copy_as_echo() {
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl, _| async move {
        let value = Clip::text("可重试");
        host.fail_next_writes(5);
        ctrl.copy(value.clone());
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert!(host.get().is_none());
        // 控制端本地又复制了不参与传输的大对象，被控端随后手动复制同一文本。
        ctrl.copy_too_large(ClipKind::Png, 64 << 20);
        tokio::time::sleep(Duration::from_millis(350)).await;
        host.copy(value);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(
            ctrl.notes()
                .iter()
                .filter(|n| matches!(
                    n,
                    ClipNote::Received {
                        kind: ClipKind::Text,
                        ..
                    }
                ))
                .count(),
            1
        );
    })
    .await;
}
