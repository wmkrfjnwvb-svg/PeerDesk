//! 剪贴板同步：真实 QUIC 会话，两端用内存里的剪贴板（测试不碰开发者电脑的剪贴板）。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::clipboard::{pack_files, Clip, ClipKind, Limits, PackedFile};
use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::clipsync::{ClipNote, ClipboardHandle, MemClipboard};
use peerdesk_net::controller::{self, ControllerOptions};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::{Identity, Node};
use tokio::sync::mpsc;

struct NoInput;
impl InputSink for NoInput {
    fn inject(&mut self, _: &peerdesk_core::input::InputEvent) {}
}

fn session(id: &Identity, caps: Caps) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: caps.with(Caps::TRANSPORT_CC),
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
            "剪贴板内容没有到达"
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
    F: FnOnce(Arc<MemClipboard>, Arc<MemClipboard>) -> Fut,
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

    let (host_clip, ctrl_clip) = (
        Arc::new(MemClipboard::default()),
        Arc::new(MemClipboard::default()),
    );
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
    let os_report = Arc::new(std::sync::Mutex::new(None));
    let probe = controller::EstablishedHook(Arc::new(|_, _| {}));
    assert_eq!(format!("{probe:?}"), "EstablishedHook");
    let seen_os = Arc::clone(&os_report);
    let (tx, rx) = mpsc::channel(4);
    let ctrl = tokio::spawn(controller::run(
        ctrl_link,
        ControllerOptions {
            decoder: None,
            record: None,
            session: session(&ctrl_id, Caps::CLIPBOARD.with(Caps::CLIPBOARD_FILES)),
            deadline_us: 200_000,
            duration: None,
            clipboard: Some(ClipboardHandle(ctrl_clip.clone())),
            on_established: Some(controller::EstablishedHook(Arc::new(
                move |caps: Caps, name: &str| {
                    *seen_os.lock().unwrap() = Some((caps.os(), name.to_owned()));
                },
            ))),
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    ));
    // 等会话建立、剪贴板流打开
    tokio::time::sleep(Duration::from_millis(300)).await;
    // 握手完成时控制端得知了被控端的系统和电脑名（新版本被控端在 Accept 里带上）
    assert_eq!(
        *os_report.lock().unwrap(),
        Some((
            peerdesk_core::proto::PeerOs::current(),
            "测试电脑 01".into()
        ))
    );
    script(host_clip, ctrl_clip).await;
    drop(tx);
    ctrl.abort();
    let _ = ctrl.await;
    let _ = tokio::time::timeout(Duration::from_secs(5), host_task).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn text_and_images_sync_both_ways() {
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl| async move {
        // 控制端 → 被控端：文本。门槛：300 ms 内可以粘贴
        let text = Clip::text("从控制端复制的文字 copied text");
        ctrl.copy(text.clone());
        let took = arrives(&host, &text).await;
        assert!(took < Duration::from_millis(300), "文本同步用了 {took:?}");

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
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn old_peer_or_disabled_permission_means_no_sync() {
    // 被控端是不支持剪贴板的老版本（能力位里没有剪贴板），或者被控端关掉了剪贴板权限：
    // 会话照常进行，剪贴板不同步。
    // 第三种：双方都声明了能力，但被控端打不开系统剪贴板：拒绝剪贴板流，会话照常。
    for (caps, allows, has) in [
        (Caps(0), true, true),
        (Caps::CLIPBOARD, false, true),
        (Caps::CLIPBOARD, true, false),
    ] {
        session_with(caps, allows, has, |host, ctrl| async move {
            ctrl.copy(Clip::text("secret"));
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(host.get(), None);
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_write_does_not_stop_syncing() {
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl| async move {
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
async fn files_up_to_20_mb_are_copied_and_larger_ones_explained() {
    session_with(
        Caps::CLIPBOARD.with(Caps::CLIPBOARD_FILES),
        true,
        true,
        |host, ctrl| async move {
            // 一个文件夹（两个文件）加一个 5 MB 的文件
            let files = packed(&[
                ("报告/a.txt", 10),
                ("报告/b.bin", 1000),
                ("视频.mp4", 5 << 20),
            ]);
            ctrl.copy(files.clone());
            let took = arrives(&host, &files).await;
            assert!(took < Duration::from_secs(2), "5 MB 文件用了 {took:?}");
            // 超过 20 MB：不发，两端都有提示
            ctrl.copy_too_large(ClipKind::Files, 25 << 20);
            let start = Instant::now();
            while !host.notes().iter().any(|n| {
                matches!(
                    n,
                    ClipNote::RemoteTooLarge {
                        kind: ClipKind::Files,
                        ..
                    }
                )
            }) {
                assert!(start.elapsed() < Duration::from_secs(5), "没有收到超限提示");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(ctrl.notes().iter().any(|n| matches!(
                n,
                ClipNote::LocalTooLarge {
                    kind: ClipKind::Files,
                    ..
                }
            )));
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_not_sent_to_an_old_peer() {
    // 被控端支持剪贴板但不支持文件（老版本）：不发文件，提示对方版本不支持；文字照常同步
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl| async move {
        ctrl.copy(packed(&[("a.txt", 3)]));
        let start = Instant::now();
        while !ctrl.notes().contains(&ClipNote::FilesUnsupported) {
            assert!(start.elapsed() < Duration::from_secs(5), "没有提示");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(host.get(), None);
        let text = Clip::text("still works");
        ctrl.copy(text.clone());
        arrives(&host, &text).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn identical_content_on_both_sides_is_not_rewritten() {
    // 另一个远程软件（例如 ToDesk）也在同步剪贴板：两边几乎同时有了同样的内容。
    // 各自收到对方发来的同一份内容时不再写一遍（原来会来回覆盖）。
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl| async move {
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
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl| async move {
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
        |host, ctrl| async move {
            for value in [Clip::text("再次复制"), packed(&[("a.txt", 37)])] {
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
    session_with(Caps::CLIPBOARD, true, true, |host, ctrl| async move {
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
