//! 真实匿名管道和回环连接，只替换门户脚本，不读取桌面或真实设备身份。
use super::*;
use peerdesk_core::crypto::Suite;
use peerdesk_core::proto::{Channel, Control, VERSION};
use peerdesk_net::stream::{read_control, write_control, write_kind, StreamKind};
use std::path::PathBuf;

const LOCAL: &str = "127.0.0.1:0";
const DEADLINE: Duration = Duration::from_secs(10);

fn fresh_path() -> PathBuf {
    let id = Identity::generate().unwrap();
    std::env::temp_dir().join(format!("peerdesk-window-{}", to_hex(&id.fingerprint())))
}

#[test]
fn viewer_id_reuses_identity_and_reports_storage_failure() {
    let dir = fresh_path();
    let args = ["--viewer-id".to_string()];
    let mut out = Vec::new();
    assert_eq!(run_with(&args, &mut out, &dir, ""), EXIT_OK);
    let viewer = Identity::load_or_create(&dir).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap().trim(),
        to_hex(&viewer.fingerprint())
    );

    let file = dir.join("file");
    std::fs::write(&file, b"do not overwrite").unwrap();
    let mut out = Vec::new();
    assert_eq!(run_with(&args, &mut out, &file, ""), EXIT_FAILED);
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("无法读取观看设备身份"));
    assert_eq!(std::fs::read(file).unwrap(), b"do not overwrite");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn incomplete_first_frame_never_opens_listener() {
    let args = [LOCAL.to_string(), to_hex(&[1; 32])];
    let mut out = Vec::new();
    let script = "import sys; sys.stdin.readline(); sys.stdout.buffer.write(b'partial')";
    assert_eq!(
        run_with(&args, &mut out, &fresh_path(), script),
        EXIT_FAILED
    );
    let log = String::from_utf8(out).unwrap();
    assert!(log.contains("没有取得单窗口画面"));
    assert!(!log.contains("监听"));
}

// 先校验子进程契约，再发一帧。等待握手的单字节状态，直到父进程结束采集。
const ONE_FRAME: &str = r#"
import os, signal, sys
signal.alarm(15)
assert sys.flags.isolated
assert os.environ['GDK_BACKEND'] == 'wayland'
assert 'PEERDESK_PASSWORD' not in os.environ
viewer = sys.stdin.buffer.readline()
assert len(bytes.fromhex(viewer.decode('ascii'))) == 32
width, height = map(int, sys.argv[1:])
assert (width, height) == (1280, 720)
sys.stdout.buffer.write(bytes((17,34,51,255)) * (width * height))
sys.stdout.buffer.flush()
assert sys.stdin.buffer.read(1) == b'+'
sys.stdin.buffer.read()
"#;

#[tokio::test]
async fn receiver_drop_ends_worker_and_capture_drop_reaps_child() {
    let (tx, rx) = watch::channel(None);
    drop(rx);
    let (done, stopped) = oneshot::channel();
    let (mut capture, _status) = start(tx, done, [7; 32], ONE_FRAME).unwrap();
    tokio::time::timeout(DEADLINE, stopped)
        .await
        .unwrap()
        .unwrap();
    assert!(capture.0.try_wait().unwrap().is_none());
    let pid = capture.0.id();
    drop(capture);
    assert!(!PathBuf::from(format!("/proc/{pid}")).exists());
}

// 捕获命令行实际公布的地址和临时指纹，只有 flush 后观看端才能得到它们。
struct Console {
    log: Vec<u8>,
    listening: Option<oneshot::Sender<(SocketAddr, Fingerprint)>>,
}

impl Write for Console {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.log.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let text = std::str::from_utf8(&self.log).unwrap();
        if let Some((_, announcement)) = text.split_once("单窗口只读监听 ") {
            let (addr, _) = announcement.split_once('，').unwrap();
            let (_, pin) = announcement.split_once("临时指纹 ").unwrap();
            if let Some(sender) = self.listening.take() {
                sender
                    .send((addr.parse().unwrap(), parse_hex(pin.trim()).unwrap()))
                    .unwrap();
            }
        }
        Ok(())
    }
}

pub(super) fn picture_hello(viewer: &Identity) -> Control {
    Control::Hello {
        version: VERSION,
        device_id: viewer.device_id(),
        caps: Caps::TRANSPORT_CC.with(Caps::FILE_BROWSE),
        region: String::new(),
        suites: vec![Suite::Aes256Gcm],
        purpose: Purpose::PICTURE,
    }
}

#[tokio::test]
async fn cli_announces_pinned_session_and_reports_frames_after_viewer_leaves() {
    let viewer = Identity::generate().unwrap();
    let args = [LOCAL.to_owned(), to_hex(&viewer.fingerprint())];
    let (published, ready) = oneshot::channel();
    let host = std::thread::spawn(move || {
        let mut console = Console {
            log: Vec::new(),
            listening: Some(published),
        };
        let code = run_with(&args, &mut console, &fresh_path(), ONE_FRAME);
        (code, String::from_utf8(console.log).unwrap())
    });
    tokio::time::timeout(DEADLINE, async {
        let (addr, pin) = ready.await.unwrap();
        let client = Node::bind(LOCAL.parse().unwrap(), &viewer, &Policy::recommended()).unwrap();
        let link = client.connect(addr, Some(&pin)).await.unwrap();
        let (mut send, mut recv) = link.open_stream().await.unwrap();
        write_kind(&mut send, StreamKind::Control).await.unwrap();
        write_control(&mut send, &picture_hello(&viewer))
            .await
            .unwrap();
        assert!(matches!(
            read_control(&mut recv).await.unwrap(),
            Control::Accept {
                purpose: Purpose::VIEW_ONLY,
                ..
            }
        ));
        while link.recv().await.unwrap().0.channel != Channel::Video {}
        write_control(&mut send, &Control::Bye).await.unwrap();
        let _ = link.closed().await;
    })
    .await
    .unwrap();
    let (code, log) = host.join().unwrap();
    assert_eq!(code, EXIT_OK, "{log}");
    assert!(log.contains(&to_hex(&viewer.fingerprint())));
    let frames = log
        .split_once("共享结束，已发送 ")
        .unwrap()
        .1
        .split_once(" 帧")
        .unwrap()
        .0;
    assert!(frames.parse::<u32>().unwrap() > 0);
}

#[tokio::test]
async fn missing_read_only_restriction_refuses_even_a_pinned_picture_client() {
    let local = LOCAL.parse().unwrap();
    let policy = Policy::recommended();
    let host = Identity::generate().unwrap();
    let viewer = Identity::generate().unwrap();
    let server = Node::bind(local, &host, &policy).unwrap();
    let client = Node::bind(local, &viewer, &policy).unwrap();
    let mut opts = options(&host, &policy);
    // 模拟接线错误：即使上层漏设强制仅观看，窗口回调也必须拒绝。
    opts.view_only = false;
    let (_tx, rx) = watch::channel(None);
    let mut status = Vec::new();
    let session = watch_once(&server, viewer.fingerprint(), opts, Window(rx), &mut status);
    let request = async {
        let link = client
            .connect(server.local_addr().unwrap(), Some(&host.fingerprint()))
            .await
            .unwrap();
        let (mut send, mut recv) = link.open_stream().await.unwrap();
        write_kind(&mut send, StreamKind::Control).await.unwrap();
        write_control(&mut send, &picture_hello(&viewer))
            .await
            .unwrap();
        assert!(read_control(&mut recv).await.is_err());
    };
    let (result, ()) = tokio::time::timeout(DEADLINE, async { tokio::join!(session, request) })
        .await
        .unwrap();
    assert!(matches!(result, Err(NetError::Connect(reason)) if reason.contains("只允许观看窗口")));
    assert!(status.is_empty());
}
