//! 真实匿名管道和回环连接，只替换门户脚本，不读取桌面或真实设备身份。
use super::*;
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
    assert_eq!(run_with(&args, &mut out, || dir.clone(), ""), EXIT_OK);
    let viewer = Identity::load_or_create(&dir).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap().trim(),
        to_hex(&viewer.fingerprint())
    );

    let file = dir.join("file");
    std::fs::write(&file, b"do not overwrite").unwrap();
    let mut out = Vec::new();
    assert_eq!(run_with(&args, &mut out, || file.clone(), ""), EXIT_FAILED);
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
    assert_eq!(run_with(&args, &mut out, fresh_path, script), EXIT_FAILED);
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
