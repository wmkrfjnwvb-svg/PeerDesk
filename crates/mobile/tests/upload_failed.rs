//! 没连上的会话也要传日志：最需要日志的正是这种。单独一个文件，因为全局日志器每个进程只装一次。
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod support;

use std::sync::Arc;

use peerdesk_core::frame::Picture;
use peerdesk_mobile::{ScreenSink, Session, SinkFactory};
use peerdesk_net::rendezvous::{Lookup, PathPolicy};
use peerdesk_net::viewer::ViewTarget;

struct Nop;
impl ScreenSink for Nop {
    fn present(&mut self, _picture: &Picture) {}
}

#[test]
fn a_session_that_never_connected_still_uploads_why() {
    let root = support::temp("server");
    let phone = support::temp("phone");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (server, _signal) = support::server(&rt, &root);
    let sink: SinkFactory = Arc::new(|| Box::new(Nop));
    let session = Session::start(
        phone.clone(),
        ViewTarget::Device {
            server,
            device: Lookup::Code(123_456_789),
            policy: PathPolicy::Auto,
            account: String::new(),
        },
        "pw",
        sink,
        None,
    );
    let (ok, why) = support::until_ended(&session);
    assert!(!ok && !why.is_empty());
    // 界面拿到结束就放掉句柄，上传不受影响
    drop(session);
    let files = support::wait_stored(&root, 1);
    let log = String::from_utf8(files[0].2.clone()).unwrap();
    assert!(log.contains("role=controller") && log.contains("attached=0"));
    assert!(log.contains("手机端会话结束：成功=false"), "{log}");
    assert!(!log.contains("123456789"), "{log}");
    for dir in [root, phone] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
