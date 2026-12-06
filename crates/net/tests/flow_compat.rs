//! F4 下载限速的新老版本互通（真实的 QUIC 连接，本机回环）。
//!
//! 老版本没有 `Caps::FLOW` 这一位（docs/compat.md）：
//! - 老被控端：能力里没有这一位。新代码这时走老路，下载不限速、一块 64 KB，线上的字节和以前一样；
//!   新控制端看到对方没有这一位，不放大接收窗口，文件流能用的窗口和以前一样。
//! - 老控制端：能力里没有这一位，QUIC 用默认参数。新被控端照样限速（这是被控端自己的发送节奏，
//!   不要求对方配合），块变小，老的接收方照收不误，文件完整传到。
//!
//! 下载在测试里一条消息一条消息地收（不用 `browse::download`），才看得到每块多大。
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::auth::Auth;
use peerdesk_core::browse::{Reply, Request};
use peerdesk_core::crypto::Policy;
use peerdesk_core::file::{
    ConflictMode, Deframer, FileMsg, FileReceiver, MemStore, ReceiverOptions, MAX_CHUNK,
};
use peerdesk_core::frame::Frame;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::{Caps, PeerOs, Purpose};
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::{self, EstablishedHook, LinkHook, QuietOptions};
use peerdesk_net::host::{self, HostOptions, InputSink, ScreenSource};
use peerdesk_net::stream::{read_file_msgs, write_file_msg, write_kind, StreamKind};
use peerdesk_net::{Identity, Link, Node, Tuning};
use tokio::sync::mpsc;

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-flowc-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 只传文件的会话要的能力；`flow` 为假就是没有这一位的老版本。
fn caps(flow: bool) -> Caps {
    let caps = Caps::FILE_BROWSE.with(Caps::FILE_CONFLICT);
    if flow {
        caps.with(Caps::FLOW)
    } else {
        caps
    }
}

fn config(id: &Identity, caps: Caps) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps,
        policy: Policy::recommended(),
        auth: Auth::Open,
        binding: Vec::new(),
    }
}

/// 只传文件的会话用不到屏幕和键鼠。
struct Nothing;

impl ScreenSource for Nothing {
    fn frame(&mut self) -> Option<Frame> {
        None
    }
}

impl InputSink for Nothing {
    fn inject(&mut self, _: &InputEvent) {}
}

/// 一个只传文件的会话：控制端这边的连接、协商出的能力。
struct Files {
    link: Arc<Link>,
    caps: Caps,
    _nodes: (Node, Node),
}

/// 被控端、控制端各自声明或不声明 `Caps::FLOW`，握手成只传文件的会话。
/// 控制端的 QUIC 参数和命令行、桌面界面一样：新版本只传文件时用 [`Tuning::FileTransfer`]，老版本是默认参数。
async fn files_session(host_flow: bool, ctrl_flow: bool) -> Files {
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any(), &host_id, &policy).unwrap();
    let tuning = if ctrl_flow {
        Tuning::FileTransfer
    } else {
        Tuning::Default
    };
    let ctrl_node = Node::bind_first_tuned(&[any()], &ctrl_id, &policy, tuning).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let host_opts = HostOptions::new(
        config(&host_id, caps(host_flow)),
        30,
        temp_dir(&format!("recv-{host_flow}-{ctrl_flow}")),
    );
    tokio::spawn(host::serve(
        h.unwrap().unwrap(),
        host_opts,
        Box::new(Nothing),
        Box::new(Nothing),
    ));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let agreed = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&agreed);
    tokio::spawn(controller::run_quiet(
        c.unwrap(),
        QuietOptions {
            session: config(&ctrl_id, caps(ctrl_flow)),
            purpose: Purpose::FILES,
            on_established: Some(EstablishedHook(Arc::new(move |caps, _| {
                *seen.lock().unwrap() = Some(caps);
            }))),
            on_link: Some(LinkHook(Arc::new(move |link| {
                if let Some(link) = link {
                    let _ = tx.send(link);
                }
            }))),
        },
    ));
    let link = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("握手没有完成")
        .unwrap();
    let caps = agreed.lock().unwrap().expect("握手完成");
    Files {
        link,
        caps,
        _nodes: (host_node, ctrl_node),
    }
}

/// 一次下载收到的东西：文件内容、每块数据多大。
struct Download {
    bytes: Vec<u8>,
    chunks: Vec<usize>,
}

/// 下载被控端 `dir` 里的 `name`，一条消息一条消息地收（和 `browse::download` 走同样的消息）。
async fn download(link: &Link, dir: &std::path::Path, name: &str) -> Download {
    let (mut send, mut recv) = link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Browse).await.unwrap();
    let request = Request::Get {
        dir: dir.display().to_string(),
        names: vec![name.to_owned()],
    };
    send.write_all(&request.frame().unwrap()).await.unwrap();
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await.unwrap();
    let mut body = vec![0u8; usize::try_from(u32::from_be_bytes(len)).unwrap()];
    recv.read_exact(&mut body).await.unwrap();
    assert_eq!(Reply::decode(&body).unwrap(), Reply::Ready);
    let mut receiver = FileReceiver::with_options(ReceiverOptions {
        mode: ConflictMode::Local,
        new_peer: true,
        os: PeerOs::current(),
    });
    let (mut store, mut deframer, mut chunks) = (MemStore::default(), Deframer::new(), Vec::new());
    while !receiver.is_finished() {
        let msgs = read_file_msgs(&mut recv, &mut deframer).await.unwrap();
        assert!(!msgs.is_empty(), "流在传完之前结束了");
        for msg in msgs {
            if let FileMsg::Data { data, .. } = &msg {
                chunks.push(data.len());
            }
            for reply in receiver.on_msg(msg, &mut store).unwrap() {
                write_file_msg(&mut send, &reply).await.unwrap();
            }
        }
    }
    assert_eq!(receiver.aborted(), None);
    let (_, (bytes, _)) = store.finished.into_iter().next().expect("收完一个文件");
    Download { bytes, chunks }
}

/// 被控端那边要下载的文件：3 MB，内容不重复（块错位、丢块都会被发现）。
fn remote_file(tag: &str) -> (PathBuf, Vec<u8>) {
    let dir = temp_dir(tag);
    let bytes: Vec<u8> = (0..3_000_000u32)
        .map(|i| u8::try_from(i.wrapping_mul(2_654_435_761) >> 24).unwrap())
        .collect();
    std::fs::write(dir.join("big.bin"), &bytes).unwrap();
    (dir, bytes)
}

/// 新控制端连老被控端：协商不出 `FLOW`，控制端不放大接收窗口；被控端不限速，
/// 每块都是 64 KB（最后一块除外），和以前的线上字节一样。
#[tokio::test(flavor = "multi_thread")]
async fn a_new_controller_and_an_old_host_move_files_as_before() {
    let files = files_session(false, true).await;
    assert!(!files.caps.has(Caps::FLOW));
    assert!(files.caps.has(Caps::FILE_BROWSE));
    let (dir, bytes) = remote_file("old-host");
    let got = download(&files.link, &dir, "big.bin").await;
    assert_eq!(got.bytes, bytes);
    let (last, full) = got.chunks.split_last().unwrap();
    assert!(full.iter().all(|&n| n == MAX_CHUNK), "{:?}", got.chunks);
    assert_eq!(*last, bytes.len() % MAX_CHUNK);
    assert!(
        !files.link.file_window_open(),
        "老被控端不限速，窗口不能放大"
    );
    files.link.close("test done");
    let _ = std::fs::remove_dir_all(dir);
}

/// 老控制端连新被控端：协商不出 `FLOW`，新被控端照样按延迟限速（起步时一块只有一千多字节），
/// 老的接收方照收不误，文件完整传到。回环上限速很快升上去，3 MB 不该慢到秒级。
#[tokio::test(flavor = "multi_thread")]
async fn an_old_controller_and_a_new_host_still_get_the_file() {
    let files = files_session(true, false).await;
    assert!(!files.caps.has(Caps::FLOW));
    let (dir, bytes) = remote_file("new-host");
    let started = Instant::now();
    let got = download(&files.link, &dir, "big.bin").await;
    let took = started.elapsed();
    assert_eq!(got.bytes, bytes);
    assert!(got.chunks.iter().all(|&n| n <= MAX_CHUNK));
    assert!(
        got.chunks[0] < MAX_CHUNK,
        "被控端在限速：{:?}",
        &got.chunks[..4]
    );
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(!files.link.file_window_open(), "老控制端不认这一位");
    files.link.close("test done");
    let _ = std::fs::remove_dir_all(dir);
}

/// 两边都是新版本：协商出 `FLOW`，控制端放大接收窗口，被控端限速，文件完整传到。
#[tokio::test(flavor = "multi_thread")]
async fn new_ends_agree_on_flow_and_open_the_window() {
    let files = files_session(true, true).await;
    assert!(files.caps.has(Caps::FLOW));
    assert!(files.link.file_window_open());
    let (dir, bytes) = remote_file("both-new");
    let got = download(&files.link, &dir, "big.bin").await;
    assert_eq!(got.bytes, bytes);
    assert!(got.chunks[0] < MAX_CHUNK, "{:?}", &got.chunks[..4]);
    files.link.close("test done");
    let _ = std::fs::remove_dir_all(dir);
}
