//! 应用内更新：真实 QUIC 上的查询和下载，以及各种出错的服务器（旧版服务器、忙、给的东西和清单不符）。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use peerdesk_core::crypto::Policy;
use peerdesk_core::update::{Hasher, Manifest, Request, MANIFEST_SUFFIX};
use peerdesk_net::rendezvous::Server;
use peerdesk_net::service::SignalService;
use peerdesk_net::updates::{check, download, DownloadError, Found};
use peerdesk_net::{Identity, Node};

const ANY: fn() -> SocketAddr = || ([127, 0, 0, 1], 0).into();

struct Tmp(PathBuf);

impl Tmp {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-updit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn client() -> Node {
    Node::bind(
        ANY(),
        &Identity::generate().unwrap(),
        &Policy::recommended(),
    )
    .unwrap()
}

/// 一个有内容的“安装包”：不是一整块重复的字节，改一个字节 sha256 就变。
fn package_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i.wrapping_mul(31) % 251).unwrap())
        .collect()
}

fn put(dir: &Path, platform: &str, commit: &str, time: u64, body: &[u8]) -> Manifest {
    std::fs::create_dir_all(dir).unwrap();
    let mut h = Hasher::new();
    h.update(body);
    let m = Manifest {
        platform: platform.into(),
        version: "0.1.0".into(),
        commit: commit.into(),
        commit_time: time,
        file: format!("peerdesk-{commit}-{platform}.pkg"),
        size: body.len() as u64,
        sha256: h.finish_hex(),
    };
    std::fs::write(dir.join(&m.file), body).unwrap();
    std::fs::write(
        dir.join(format!("{}{MANIFEST_SUFFIX}", m.file)),
        m.to_toml(),
    )
    .unwrap();
    m
}

/// 起一个信令服务；`updates` 是更新目录（`None` 表示没配置更新）。
fn server(updates: Option<&Path>) -> (Server, SignalService) {
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(ANY(), &id, &Policy::recommended()).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap().into(),
        pin: Some(id.fingerprint()),
    };
    let signal = SignalService::start(node, None);
    if let Some(dir) = updates {
        signal.serve_updates(dir.to_path_buf());
    }
    (server, signal)
}

fn ask(commit: &str, time: u64) -> Request {
    Request::Check {
        platform: "windows-x64".into(),
        version: "0.0.9".into(),
        commit: commit.into(),
        commit_time: time,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn request_answer_download_end_to_end() {
    let tmp = Tmp::new("flow");
    let updates = tmp.0.join("updates");
    // 运营者拷进来的：按日期分文件夹，旧版和新版各一份，还有别的平台
    let body = package_bytes(3 * 1024 * 1024 + 123);
    put(
        &updates.join("2026-12-01"),
        "windows-x64",
        "old1234",
        1_000,
        b"old",
    );
    let newest = put(
        &updates.join("2026-12-07"),
        "windows-x64",
        "new5678",
        2_000,
        &body,
    );
    put(
        &updates.join("2026-12-07"),
        "macos-universal",
        "mac9999",
        3_000,
        b"mac",
    );
    let (server, _signal) = server(Some(&updates));
    let node = client();

    // 比最新的旧：给出最新的清单
    assert_eq!(
        check(&node, &server, &ask("abc0000", 500)).await.unwrap(),
        Found::Newest(newest.clone())
    );
    // 已经是最新、比服务器新、同一提交：没有更新
    for (commit, time) in [("new5678", 2_000), ("zzz", 9_999), ("new5678", 100)] {
        assert_eq!(
            check(&node, &server, &ask(commit, time)).await.unwrap(),
            Found::Nothing,
            "{commit} {time}"
        );
    }

    // 下载：进度走到总大小，文件和包一字不差
    let dest = tmp.0.join("got.pkg");
    let mut last = 0;
    download(&node, &server, &newest, &dest, |n| {
        assert!(n >= last);
        last = n;
    })
    .await
    .unwrap();
    assert_eq!(last, newest.size);
    assert_eq!(std::fs::read(&dest).unwrap(), body);

    // 客户端按清单核对：清单里的 sha256 或大小对不上，就是失败，半成品被删
    let wrong_sha = Manifest {
        sha256: "00".repeat(32),
        ..newest.clone()
    };
    let r = download(&node, &server, &wrong_sha, &dest, |_| {}).await;
    assert!(matches!(r, Err(DownloadError::HashMismatch)), "{r:?}");
    assert!(!dest.exists());
    for size in [newest.size - 1, newest.size + 1] {
        let wrong_size = Manifest {
            size,
            ..newest.clone()
        };
        let r = download(&node, &server, &wrong_size, &dest, |_| {}).await;
        assert!(
            matches!(r, Err(DownloadError::SizeMismatch { .. })),
            "{r:?}"
        );
        assert!(!dest.exists());
    }

    // 服务器上没有的提交
    let gone = Manifest {
        commit: "gone000".into(),
        ..newest.clone()
    };
    let r = download(&node, &server, &gone, &dest, |_| {}).await;
    assert!(matches!(r, Err(DownloadError::Missing)), "{r:?}");

    // 存不下（目标位置是个文件夹）
    let r = download(&node, &server, &newest, &tmp.0, |_| {}).await;
    assert!(matches!(r, Err(DownloadError::Io(_))), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_an_update_directory_says_nothing_newer() {
    let (server, _signal) = server(None);
    let node = client();
    assert_eq!(
        check(&node, &server, &ask("abc", 1)).await.unwrap(),
        Found::Nothing
    );
    let m = Manifest {
        platform: "windows-x64".into(),
        version: "0.1.0".into(),
        commit: "abc".into(),
        commit_time: 5,
        file: "x.pkg".into(),
        size: 3,
        sha256: "00".repeat(32),
    };
    let tmp = Tmp::new("none");
    let r = download(&node, &server, &m, &tmp.0.join("x"), |_| {}).await;
    assert!(matches!(r, Err(DownloadError::Missing)), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_directory_is_created_and_a_new_package_shows_up_after_a_rescan() {
    let tmp = Tmp::new("create");
    let updates = tmp.0.join("fresh").join("updates");
    let (server, signal) = server(Some(&updates));
    assert!(updates.is_dir());
    let node = client();
    assert_eq!(
        check(&node, &server, &ask("abc", 1)).await.unwrap(),
        Found::Nothing
    );
    // 服务重启（再配置一次）就重新扫描
    put(&updates, "windows-x64", "late123", 50, b"late package");
    signal.serve_updates(updates.clone());
    assert!(matches!(
        check(&node, &server, &ask("abc", 1)).await.unwrap(),
        Found::Newest(m) if m.commit == "late123"
    ));
}

/// 假服务器：读完请求后照 `behaviour` 做。
#[derive(Clone)]
enum Behaviour {
    /// 像旧版服务器：不认识这种流，直接把连接丢掉。
    Drop,
    /// 回这些字节后结束流。
    Reply(Vec<u8>),
}

fn fake_server(behaviour: Behaviour) -> Server {
    let id = Identity::generate().unwrap();
    let node = Arc::new(Node::bind(ANY(), &id, &Policy::recommended()).unwrap());
    let server = Server {
        addr: node.local_addr().unwrap().into(),
        pin: Some(id.fingerprint()),
    };
    tokio::spawn(async move {
        while let Some(Ok(link)) = node.accept().await {
            let behaviour = behaviour.clone();
            tokio::spawn(async move {
                let Ok((mut send, mut recv)) = link.accept_stream().await else {
                    return;
                };
                let mut kind = [0_u8; 1];
                recv.read_exact(&mut kind).await.unwrap();
                match behaviour {
                    Behaviour::Drop => drop(link),
                    Behaviour::Reply(bytes) => {
                        let _ = recv.read_to_end(4096).await;
                        send.write_all(&bytes).await.unwrap();
                        send.finish().unwrap();
                        let _ = send.stopped().await;
                    }
                }
            });
        }
    });
    server
}

fn manifest(size: u64) -> Manifest {
    Manifest {
        platform: "windows-x64".into(),
        version: "0.1.0".into(),
        commit: "abc1234".into(),
        commit_time: 5,
        file: "x.pkg".into(),
        size,
        sha256: "00".repeat(32),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_server_is_not_an_error() {
    // 旧版服务器不认识 12 号流：读到未知的流类型就丢掉连接，客户端读不到回答
    let server = fake_server(Behaviour::Drop);
    assert_eq!(
        check(&client(), &server, &ask("abc", 1)).await.unwrap(),
        Found::Unsupported
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_listening_is_an_error_not_unsupported() {
    // 没有服务：连不上是真的错误，要和“旧版服务器”分开（界面上一个说明原因，一个静默）
    let socket = std::net::UdpSocket::bind(ANY()).unwrap();
    let addr = socket.local_addr().unwrap();
    drop(socket);
    let server = Server {
        addr: addr.into(),
        pin: None,
    };
    assert!(check(&client(), &server, &ask("abc", 1)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn garbage_from_the_server_is_an_error() {
    let server = fake_server(Behaviour::Reply(vec![9, 9, 9]));
    assert!(check(&client(), &server, &ask("abc", 1)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn download_failures_leave_no_partial_file() {
    let tmp = Tmp::new("fail");
    let dest = tmp.0.join("x.pkg");
    let node = client();
    // 服务器忙
    let busy = fake_server(Behaviour::Reply(vec![2]));
    let r = download(&node, &busy, &manifest(10), &dest, |_| {}).await;
    assert!(matches!(r, Err(DownloadError::Busy)), "{r:?}");
    // 没有这个包
    let missing = fake_server(Behaviour::Reply(vec![0]));
    let r = download(&node, &missing, &manifest(10), &dest, |_| {}).await;
    assert!(matches!(r, Err(DownloadError::Missing)), "{r:?}");
    // 说有 10 字节，只发了 4 字节就结束
    let mut short = vec![1];
    short.extend_from_slice(&10_u64.to_be_bytes());
    short.extend_from_slice(b"abcd");
    let short = fake_server(Behaviour::Reply(short));
    let r = download(&node, &short, &manifest(10), &dest, |_| {}).await;
    assert!(
        matches!(
            r,
            Err(DownloadError::SizeMismatch {
                expected: 10,
                got: 4
            })
        ),
        "{r:?}"
    );
    assert!(!dest.exists());
    // 说有 4 字节，发了 6 字节
    let mut long = vec![1];
    long.extend_from_slice(&4_u64.to_be_bytes());
    long.extend_from_slice(b"abcdef");
    let long = fake_server(Behaviour::Reply(long));
    let r = download(&node, &long, &manifest(4), &dest, |_| {}).await;
    assert!(
        matches!(r, Err(DownloadError::SizeMismatch { .. })),
        "{r:?}"
    );
    assert!(!dest.exists());
    // 服务器不回答就关了连接
    let drop_it = fake_server(Behaviour::Drop);
    let r = download(&node, &drop_it, &manifest(10), &dest, |_| {}).await;
    assert!(matches!(r, Err(DownloadError::Net(_))), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn too_many_downloads_at_once_get_busy() {
    let tmp = Tmp::new("busy");
    let updates = tmp.0.join("updates");
    // 包要比流量控制窗口大得多，服务器才会一直卡在发送上，占着名额
    let m = put(
        &updates,
        "windows-x64",
        "big0000",
        10,
        &package_bytes(16 * 1024 * 1024),
    );
    let (server, _signal) = server(Some(&updates));
    let mut hold = Vec::new();
    for _ in 0..peerdesk_net::updates::MAX_DOWNLOADS {
        let node = client();
        let link = node
            .connect(server.addr.socket().unwrap(), server.pin.as_ref())
            .await
            .unwrap();
        let (mut send, mut recv) = link.open_stream().await.unwrap();
        send.write_all(&[12]).await.unwrap();
        let request = Request::Download {
            platform: m.platform.clone(),
            commit: m.commit.clone(),
        };
        send.write_all(&request.encode().unwrap()).await.unwrap();
        send.finish().unwrap();
        // 读到状态字节就行，不继续读：服务器的发送被流量控制卡住
        let mut status = [0_u8; 1];
        recv.read_exact(&mut status).await.unwrap();
        assert_eq!(status, [1]);
        hold.push((node, link, send, recv));
    }
    let r = download(&client(), &server, &m, &tmp.0.join("late.pkg"), |_| {}).await;
    assert!(matches!(r, Err(DownloadError::Busy)), "{r:?}");
    // 有人走了，名额就空出来
    drop(hold);
    let mut result = Err(DownloadError::Busy);
    for _ in 0..50 {
        result = download(&client(), &server, &m, &tmp.0.join("late.pkg"), |_| {}).await;
        if result.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(result.is_ok(), "{result:?}");
}

/// 打包脚本写出的清单，服务器和客户端的解析必须认：脚本和程序各写各的，对不上就是线上才发现。
#[cfg(unix)]
#[test]
fn the_packaging_script_writes_a_manifest_the_server_accepts() {
    let tmp = Tmp::new("script");
    let package = tmp.0.join("peerdesk-abc1234-macos-universal.dmg");
    std::fs::write(&package, b"disk image bytes").unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/write-update-manifest.sh");
    let status = std::process::Command::new("bash")
        .arg(&script)
        .args(["macos-universal"])
        .arg(&package)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    let text = std::fs::read_to_string(tmp.0.join(format!(
        "peerdesk-abc1234-macos-universal.dmg{MANIFEST_SUFFIX}"
    )))
    .unwrap();
    let m = Manifest::parse(&text).unwrap();
    assert_eq!(m.platform, "macos-universal");
    assert_eq!(m.file, "peerdesk-abc1234-macos-universal.dmg");
    assert_eq!(m.size, 16);
    let mut h = Hasher::new();
    h.update(b"disk image bytes");
    assert_eq!(m.sha256, h.finish_hex());
    assert_eq!(m.version, peerdesk_core::VERSION);
    // 服务器扫到它，认为是合格的
    let store = peerdesk_net::updates::UpdateStore::open(tmp.0.clone());
    assert!(matches!(
        store.answer("macos-universal", "old", 1),
        peerdesk_core::update::Answer::Newest(_)
    ));
}
