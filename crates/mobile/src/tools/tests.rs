#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
use peerdesk_net::host::{self, Admission, HostOptions};
use peerdesk_net::stream::{read_kind, StreamKind};
use peerdesk_net::term_client::{Deframer, TermMsg};

const WAIT: Duration = Duration::from_secs(12);
fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

struct Sandbox(PathBuf);
impl Sandbox {
    fn create(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("pd-mobile-tools-{name}-{}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn make(&self, name: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir(&p).unwrap();
        p
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn pair(
    sandbox: &Sandbox,
    password: &str,
    allow: bool,
    terminal: bool,
) -> (ToolSession, tokio::task::JoinHandle<Option<Purpose>>) {
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let node = Node::bind(any(), &id, &policy).unwrap();
    let address = node.local_addr().unwrap();
    let pin = id.fingerprint();
    // 桌面主机目前只公告 FILE_BROWSE，终端开关在主机收到终端流时核验。
    let session = SessionConfig {
        device_id: id.device_id(),
        region: String::new(),
        caps: Caps::FILE_BROWSE
            .with(Caps::FILE_CONFLICT)
            .with(Caps::TRANSPORT_CC),
        policy,
        auth: Auth::Password("test-password".to_owned()),
        binding: Vec::new(),
    };
    let mut options = HostOptions::new(session, 30, sandbox.make("incoming"));
    options.permissions.files = allow;
    options.permissions.terminal = false;
    let task = tokio::spawn(async move {
        let incoming = node.accept().await.unwrap().unwrap();
        let admitted = host::admit(incoming, options, |_| {
            std::future::ready(Ok::<(), String>(()))
        })
        .await;
        if let Ok(Admission::Accepted(accepted, ())) = admitted {
            let purpose = accepted.purpose();
            assert!(!purpose.picture());
            let _ = accepted.serve_quiet().await;
            Some(purpose)
        } else {
            None
        }
    });
    let mobile = ToolSession::start_with(
        sandbox.make("identity"),
        move || {
            Ok(ViewTarget::Addr {
                addr: address,
                pin: Some(pin),
            })
        },
        password.into(),
        terminal,
    );
    (mobile, task)
}

async fn next(tool: &ToolSession, kind: &str) -> String {
    tokio::time::timeout(WAIT, async {
        let prefix = format!("{{\"type\":\"{kind}\"");
        loop {
            if let Some(event) = tool.poll() {
                if event.starts_with(&prefix) {
                    return event;
                }
                assert!(
                    event.starts_with("{\"type\":\"progress\""),
                    "expected {kind}, got {event}"
                );
            } else {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_quiet_files_round_trip_and_no_overwrite() {
    let sandbox = Sandbox::create("files");
    let remote = sandbox.make("remote");
    let upload = sandbox.make("upload");
    let download = sandbox.make("download");
    let file = "相片 test.txt";
    let local = upload.join(file);
    let data = vec![56; 345_667];
    std::fs::write(&local, &data).unwrap();
    let (tool, host) = pair(&sandbox, "test-password", true, false).await;
    let folder = remote.to_str().unwrap();
    next(&tool, "ready").await;
    next(&tool, "places").await;
    assert!(tool.send("upload", local.to_str().unwrap(), folder, file));
    assert!(next(&tool, "uploaded").await.contains(file));
    assert_eq!(std::fs::read(remote.join(file)).unwrap(), data);
    assert!(tool.send("list", folder, "", ""));
    let listed = next(&tool, "list").await;
    assert!(listed.contains(file));
    assert!(listed.contains("\"size\":345667"));
    assert!(tool.send("download", folder, file, download.to_str().unwrap()));
    assert!(next(&tool, "downloaded").await.contains(file));
    assert_eq!(std::fs::read(download.join(file)).unwrap(), data);
    assert!(tool.send("download", folder, file, download.to_str().unwrap()));
    assert!(next(&tool, "error").await.contains("空暂存目录"));
    std::fs::write(&local, b"changed").unwrap();
    assert!(tool.send("upload", local.to_str().unwrap(), folder, file));
    next(&tool, "uploaded").await;
    assert_eq!(std::fs::read(remote.join(file)).unwrap(), data);
    assert_eq!(std::fs::read_dir(&remote).unwrap().count(), 2);
    assert!(tool.send("mkdir", folder, "图稿", ""));
    assert!(next(&tool, "created").await.contains("图稿"));
    assert!(remote.join("图稿").is_dir());
    assert!(tool.send("mkdir", folder, file, ""));
    next(&tool, "error").await;
    assert_eq!(std::fs::read(remote.join(file)).unwrap(), data);
    drop(tool);
    assert_eq!(
        tokio::time::timeout(WAIT, host).await.unwrap().unwrap(),
        Some(Purpose::FILES)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authentication_and_tool_permissions_are_separate() {
    let wrong = Sandbox::create("authentication");
    let (bad, host) = pair(&wrong, "incorrect", true, false).await;
    let error = next(&bad, "ended").await;
    assert!(!error.contains("incorrect"));
    assert_eq!(
        tokio::time::timeout(WAIT, host).await.unwrap().unwrap(),
        None
    );
    let blocked = Sandbox::create("permission");
    let (tool, host) = pair(&blocked, "test-password", false, false).await;
    next(&tool, "ready").await;
    next(&tool, "error").await;
    assert!(tool.send("mkdir", blocked.0.to_str().unwrap(), "should-not-exist", ""));
    next(&tool, "error").await;
    assert!(!blocked.0.join("should-not-exist").exists());
    drop(tool);
    assert_eq!(
        tokio::time::timeout(WAIT, host).await.unwrap().unwrap(),
        Some(Purpose::FILES)
    );
    let blocked = Sandbox::create("terminal");
    let (tool, host) = pair(&blocked, "test-password", true, true).await;
    next(&tool, "ready").await;
    next(&tool, "ended").await;
    drop(tool);
    assert_eq!(
        tokio::time::timeout(WAIT, host).await.unwrap().unwrap(),
        Some(Purpose::TERMINAL)
    );
}

#[test]
fn tool_connections_keep_their_route_and_picture_upgrades_as_before() {
    for purpose in [Purpose::FILES, Purpose::TERMINAL] {
        let tools = Env {
            renewal: None,
            directory: PathBuf::new(),
            link: mpsc::unbounded_channel().0,
            purpose,
        };
        assert!(!tools.allow_direct_upgrade());
        assert_eq!(tools.purpose(), purpose);
    }
    let picture = crate::MobileEnv {
        permission: crate::Permission::default(),
        events: std::sync::mpsc::channel().0,
        sink: Arc::new(|| Box::new(NoScreen)),
        decoder: None,
        view: watch::channel((0, 0)).1,
        data_dir: PathBuf::new(),
        timer: crate::timing::PhoneTimer::new(),
        renewal: None,
    };
    assert!(picture.allow_direct_upgrade());
    assert!(picture.purpose().picture());
}

#[test]
fn tool_parameters_cannot_cross_modes_or_escape_the_picker() {
    let escape = std::env::temp_dir().join("..").join("outside");
    let escape = escape.to_str().unwrap();
    assert!(Command::parse(false, "download", "/remote", "file", escape).is_none());
    assert!(Command::parse(false, "upload", escape, "/remote", "outside").is_none());
    for bad in ["", ".", "..", "x/y", "x\\y", "\n"] {
        assert!(Command::parse(false, "download", "/remote", bad, "/out").is_none());
        assert!(Command::parse(false, "mkdir", "/remote", bad, "").is_none());
    }
    assert!(Command::parse(false, "upload", "/tmp/a", "/remote", "b").is_none());
    assert!(Command::parse(false, "list", "", "", "").is_none());
    assert!(Command::parse(false, "input", "x", "", "").is_none());
    assert!(Command::parse(true, "download", "/remote", "x", "/out").is_none());
    assert!(Command::parse(true, "resize", "0", "20", "").is_none());
    assert!(Command::parse(true, "resize", "256", "128", "").is_some());
    assert!(Command::parse(true, "input", "\u{3}", "", "").is_some());
    let events = Events::default();
    events.send("ready", String::new());
    for n in 0..100 {
        events.send("screen", format!(",\"n\":{n}"));
    }
    assert_eq!(events.pop().unwrap(), r#"{"type":"ready"}"#);
    assert_eq!(events.pop().unwrap(), r#"{"type":"screen","n":99}"#);
    assert!(events.pop().is_none());
}

// 模拟已经认证的远端终端流。测试不打开本机 Shell，也不执行用户命令。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_stream_has_input_resize_ack_and_explicit_close() {
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let server = Node::bind(any(), &id, &policy).unwrap();
    let client = Node::bind(any(), &Identity::generate().unwrap(), &policy).unwrap();
    let pin = id.fingerprint();
    let (c, h) = tokio::join!(
        client.connect(server.local_addr().unwrap(), Some(&pin)),
        server.accept()
    );
    let (link, peer) = (c.unwrap(), h.unwrap().unwrap());
    let (commands, rx) = mpsc::channel(8);
    let (stop, cancel) = watch::channel(false);
    let mut worker = Worker {
        renewal: None,
        events: Events::default(),
        commands: rx,
        stop: cancel,
    };
    let tool = ToolSession {
        commands,
        events: worker.events.clone(),
        stop,
        terminal: true,
        renewal: None,
    };
    let task = tokio::spawn(async move { terminal::run(&link, &mut worker).await });
    tokio::time::timeout(WAIT, async {
        let (mut send, mut recv) = peer.accept_stream().await.unwrap();
        assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Terminal);
        let mut messages = Deframer::new();
        let mut buf = [0; 1024];
        let mut seen = Vec::new();
        while seen.is_empty() {
            let n = recv.read(&mut buf).await.unwrap().unwrap();
            seen.extend(messages.push(buf.get(..n).unwrap()).unwrap());
        }
        assert!(matches!(
            seen.first(),
            Some(TermMsg::Open {
                cols: 80,
                rows: 24,
                ..
            })
        ));
        for msg in [
            TermMsg::Opened {
                id: 1,
                shell: "fake".into(),
                start: 0,
            },
            TermMsg::Output {
                at: 0,
                bytes: b"ready".to_vec(),
            },
        ] {
            send.write_all(&msg.frame().unwrap()).await.unwrap();
        }
        loop {
            if next(&tool, "screen").await.contains("ready") {
                break;
            }
        }
        assert!(tool.send("input", "hi\r", "", ""));
        assert!(tool.send("resize", "50", "16", ""));
        while seen.len() < 4 {
            let n = recv.read(&mut buf).await.unwrap().unwrap();
            seen.extend(messages.push(buf.get(..n).unwrap()).unwrap());
        }
        assert!(seen
            .iter()
            .any(|msg| matches!(msg,TermMsg::Input{bytes} if bytes==b"hi\r")));
        assert!(seen.iter().any(|msg| matches!(
            msg,
            TermMsg::Resize {
                cols: 50,
                rows: 16,
                ..
            }
        )));
        assert!(seen.contains(&TermMsg::Ack { at: 5 }));
        drop(tool);
        while !seen.contains(&TermMsg::Close) {
            let n = recv.read(&mut buf).await.unwrap().unwrap();
            seen.extend(messages.push(buf.get(..n).unwrap()).unwrap());
        }
        send.write_all(&TermMsg::Exit { code: 0 }.frame().unwrap())
            .await
            .unwrap();
        task.await.unwrap().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn no_connection_for_an_invalid_code_or_empty_password() {
    let sandbox = Sandbox::create("validation");
    for (code, password, hint) in [("123", "sensitive", "设备码"), ("123456789", "", "密码")] {
        let tool = ToolSession::start(
            sandbox.0.clone(),
            String::new(),
            code.into(),
            password.into(),
            format!("r1.{}@{}", "A".repeat(43), "ba".repeat(32)),
            String::new(),
            true,
        );
        let ended = next(&tool, "ended").await;
        assert!(ended.contains(hint));
        assert!(!ended.contains("sensitive"));
        assert!(!tool.send("input", "untrusted", "", ""));
    }
    assert!(sandbox.0.read_dir().unwrap().next().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_transfer_leaves_the_authenticated_browser_available() {
    let sandbox = Sandbox::create("cancel");
    let remote = sandbox.make("remote");
    let destination = sandbox.make("destination");
    let path = remote.to_str().unwrap();
    let file = "cancel.bin";
    std::fs::File::create(remote.join(file))
        .unwrap()
        .set_len(16 << 20)
        .unwrap();
    let (tool, host) = pair(&sandbox, "test-password", true, false).await;
    next(&tool, "ready").await;
    next(&tool, "places").await;
    assert!(tool.send("download", path, file, destination.to_str().unwrap()));
    assert!(tool.send("cancel", "", "", ""));
    assert!(next(&tool, "error").await.contains("已取消"));
    assert!(destination.read_dir().unwrap().next().is_none());
    assert!(tool.send("list", path, "", ""));
    assert!(next(&tool, "list").await.contains(file));
    drop(tool);
    assert_eq!(
        tokio::time::timeout(WAIT, host).await.unwrap().unwrap(),
        Some(Purpose::FILES)
    );
}

/// 实机问题（2027-01-02）：同账号画面会话开了几分钟再切到文件、终端，手里的授权已经过期，只会得到“密码错误”。
/// 被拒绝后向界面要一张新的，在同一次连接里用它接上；要不到时说清楚是授权问题。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_opened_with_an_expired_grant_asks_for_a_new_one() {
    let ticket = |slot: u8, fill: &str| format!("p{slot}.{}", fill.repeat(64));
    for terminal in [false, true] {
        for renewed in [true, false] {
            let sandbox = Sandbox::create(&format!("grant-{terminal}-{renewed}"));
            let policy = Policy::recommended();
            let id = Identity::generate().unwrap();
            let node = Node::bind(any(), &id, &policy).unwrap();
            let (addr, pin) = (node.local_addr().unwrap(), Some(id.fingerprint()));
            let incoming = sandbox.make("incoming");
            let lease = [ticket(1, "c"), ticket(0, "d")];
            let host = tokio::spawn(async move {
                let mut passed = Vec::new();
                loop {
                    let link = node.accept().await.unwrap().unwrap();
                    let session = SessionConfig {
                        device_id: id.device_id(),
                        region: String::new(),
                        caps: Caps::FILE_BROWSE.with(Caps::TRANSPORT_CC),
                        policy: policy.clone(),
                        auth: Auth::Password("test-password".to_owned()),
                        binding: Vec::new(),
                    };
                    let mut options = HostOptions::new(session, 30, incoming.clone());
                    options.peer_lease = host::PeerLease::new(lease.clone(), 60);
                    options.permissions.files = true;
                    let admitted =
                        host::admit(link, options, |_| std::future::ready(Ok::<(), String>(())))
                            .await;
                    if let Ok(Admission::Accepted(accepted, ())) = admitted {
                        passed.push(true);
                        let _ = accepted.serve_quiet().await;
                        return passed;
                    }
                    passed.push(false);
                }
            });
            let tool = ToolSession::start_with(
                sandbox.make("identity"),
                move || Ok(ViewTarget::Addr { addr, pin }),
                ticket(0, "a"),
                terminal,
            );
            next(&tool, "credential_needed").await;
            tool.credential(renewed.then(|| ticket(1, "c")));
            if renewed {
                next(&tool, "ready").await;
                drop(tool);
                let passed = tokio::time::timeout(WAIT, host).await.unwrap().unwrap();
                assert_eq!(passed, [false, true]);
            } else {
                let ended = next(&tool, "ended").await;
                assert!(ended.contains("同账号连接授权失败"), "{ended}");
                assert!(!ended.contains("密码错误"), "{ended}");
                host.abort();
            }
        }
    }
}
