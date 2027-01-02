//! 上传逻辑的测试在 `peerdesk_net::sessionlog`；这里是桌面端测试共用的工具，和服务器设置那一步的测试。
#![allow(clippy::unwrap_used)]
use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) fn temp(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-sesslog-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn gunzip(data: &[u8]) -> String {
    use std::io::Read;
    let mut out = String::new();
    flate2::read::GzDecoder::new(data)
        .read_to_string(&mut out)
        .unwrap();
    out
}

pub(crate) fn start_server(
    data: &Path,
) -> (
    Server,
    peerdesk_net::service::SignalService,
    tokio::runtime::Runtime,
) {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (server, signal) = rt.block_on(async {
        let id = peerdesk_net::Identity::generate().unwrap();
        let node = Arc::new(
            peerdesk_net::Node::bind(
                ([127, 0, 0, 1], 0).into(),
                &id,
                &peerdesk_core::crypto::Policy::recommended(),
            )
            .unwrap(),
        );
        let server = Server {
            addr: node.local_addr().unwrap().into(),
            pin: Some(id.fingerprint()),
        };
        let signal = peerdesk_net::service::SignalService::start_with_codes(
            node,
            None,
            Some(data.join("device-codes.txt")),
        );
        (server, signal)
    });
    (server, signal, rt)
}

fn write_log(data: &Path) {
    let logs = data.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let line = peerdesk_net::logfile::format_line(
        u64::try_from(now.as_millis()).unwrap(),
        log::Level::Info,
        "peerdesk_net::viewer",
        &format_args!("已连上 203.0.113.9:51234"),
    );
    std::fs::write(logs.join(peerdesk_net::logfile::FILE), format!("{line}\n")).unwrap();
}

fn stored(root: &Path) -> Option<String> {
    let day = std::fs::read_dir(root.join("logs"))
        .ok()?
        .flatten()
        .next()?;
    let file = std::fs::read_dir(day.path()).ok()?.flatten().next()?;
    let data = std::fs::read(file.path()).ok()?;
    (!data.is_empty()).then(|| gunzip(&data))
}

/// 真服务器：设置里还是这台就传，带桌面端的版本说明；等待期间换了服务器就不传。
#[test]
fn only_the_server_still_in_the_settings_receives_the_log() {
    for same in [true, false] {
        let dir = temp(if same { "current" } else { "moved" });
        let (client, root) = (dir.join("client"), dir.join("server"));
        let (server, _signal, _rt) = start_server(&root);
        write_log(&client);
        ServerSettings {
            addr: Some(if same {
                server.addr.to_string()
            } else {
                "127.0.0.1:9".into()
            }),
            pin: peerdesk_net::identity::to_hex(&server.pin.unwrap()),
        }
        .save(&client)
        .unwrap();
        upload_in_background(&client, Some(server), Role::Controller, SystemTime::now());
        let deadline = Instant::now() + Duration::from_secs(if same { 10 } else { 2 });
        let mut got = None;
        while got.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
            got = stored(&root);
        }
        assert_eq!(got.is_some(), same);
        if let Some(text) = got {
            assert!(text.contains(&crate::crashreport::build_info()));
            assert!(text.contains("role=controller") && !text.contains("203.0.113.9"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
