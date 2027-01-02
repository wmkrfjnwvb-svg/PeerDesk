//! 上传测试共用：进程内的真实信令服务器，和从它的数据目录里读回存下的日志。
#![allow(clippy::unwrap_used, dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_mobile::{Event, Session};
use peerdesk_net::rendezvous::Server;
use peerdesk_net::service::SignalService;
use peerdesk_net::{Identity, Node};

pub const WAIT: Duration = Duration::from_secs(30);

pub fn temp(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("peerdesk-phonebundle-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 信令服务器，数据目录是 `root`（日志存到 `root/logs/<日期>/`）。
pub fn server(rt: &tokio::runtime::Runtime, root: &Path) -> (Server, SignalService) {
    rt.block_on(async {
        let id = Identity::generate().unwrap();
        let node =
            Arc::new(Node::bind(([127, 0, 0, 1], 0).into(), &id, &Policy::recommended()).unwrap());
        let server = Server {
            addr: node.local_addr().unwrap().into(),
            pin: Some(id.fingerprint()),
        };
        let signal =
            SignalService::start_with_codes(node, None, Some(root.join("device-codes.txt")));
        (server, signal)
    })
}

/// 等到结束事件，返回成功与否和原文。
pub fn until_ended(session: &Session) -> (bool, String) {
    let deadline = Instant::now() + WAIT;
    loop {
        assert!(Instant::now() < deadline, "没有等到结束");
        if let Some(Event::Ended { ok, text, .. }) = session.next_event(Duration::from_millis(50)) {
            return (ok, text);
        }
    }
}

pub fn gunzip(data: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(data)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

/// 服务器存下的文件（路径、压缩后的大小、解开的内容），按名字排；还没写完的不算。
pub fn stored(root: &Path) -> Vec<(PathBuf, usize, Vec<u8>)> {
    let mut out = Vec::new();
    for day in std::fs::read_dir(root.join("logs"))
        .into_iter()
        .flatten()
        .flatten()
    {
        for file in std::fs::read_dir(day.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let data = std::fs::read(file.path()).unwrap();
            if let Some(body) = gunzip(&data) {
                out.push((file.path(), data.len(), body));
            }
        }
    }
    out.sort();
    out
}

/// 等服务器存下至少 `count` 个文件。
pub fn wait_stored(root: &Path, count: usize) -> Vec<(PathBuf, usize, Vec<u8>)> {
    let deadline = Instant::now() + WAIT;
    loop {
        let files = stored(root);
        if files.len() >= count {
            return files;
        }
        assert!(
            Instant::now() < deadline,
            "服务器只存下 {} 个文件",
            files.len()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
