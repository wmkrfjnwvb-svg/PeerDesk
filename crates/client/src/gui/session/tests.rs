//! 会话线程的端到端测试：同一进程里一个被控端、一个或几个控制端，走真实的 QUIC。

use super::*;
use crate::gui::state::Status;
use peerdesk_net::reason::{Failure, Reason};
use peerdesk_net::rendezvous::{Lookup, PathPolicy};
use peerdesk_net::service::{RelayService, SignalService};
use std::sync::atomic::{AtomicUsize, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-gui-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn counter() -> (Repaint, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&count);
    (
        Arc::new(move || {
            c.fetch_add(1, Ordering::Relaxed);
        }),
        count,
    )
}

const WAIT: Duration = Duration::from_secs(20);

/// 收到的全部事件，以及已经看过的位置。
#[derive(Debug)]
struct Log<E> {
    all: Vec<E>,
    next: usize,
}

impl<E> Log<E> {
    fn new() -> Self {
        Self {
            all: Vec::new(),
            next: 0,
        }
    }
}

/// 等到下一个满足条件的事件出现，返回它。之前的事件跳过（但留在记录里）。
fn wait_for<E: Clone + std::fmt::Debug>(
    poll: impl Fn() -> Vec<E>,
    log: &mut Log<E>,
    want: impl Fn(&E) -> bool,
) -> E {
    let deadline = Instant::now() + WAIT;
    loop {
        while let Some(e) = log.all.get(log.next).cloned() {
            log.next += 1;
            if want(&e) {
                return e;
            }
        }
        log.all.extend(poll());
        assert!(Instant::now() < deadline, "等待超时，已收到：{:?}", log.all);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn host(dir: &Path, password: &str, server: Option<Server>) -> (HostHandle, u16, Log<HostEvent>) {
    let (repaint, _) = counter();
    let handle = start_host(
        HostConfig {
            port: 0,
            data_dir: dir.to_path_buf(),
            server,
            fps: 60,
        },
        password,
        repaint,
    );
    let mut seen = Log::new();
    let HostEvent::Listening { port, .. } = wait_for(
        || handle.poll(),
        &mut seen,
        |e| matches!(e, HostEvent::Listening { .. }),
    ) else {
        panic!("不是 Listening")
    };
    (handle, port, seen)
}

use std::path::Path;

fn local(port: u16, pin: Option<Fingerprint>) -> Target {
    Target::Addr {
        addr: (Ipv4Addr::LOCALHOST, port).into(),
        pin,
    }
}

use peerdesk_net::Fingerprint;

fn ended(v: &ViewHandle, seen: &mut Log<ViewEvent>) -> Result<Summary, NetError> {
    match wait_for(|| v.poll(), seen, |e| matches!(e, ViewEvent::Ended(_))) {
        ViewEvent::Ended(r) => r,
        ViewEvent::Connected { .. }
        | ViewEvent::Reconnecting { .. }
        | ViewEvent::Notice(_)
        | ViewEvent::Clipboard(_)
        | ViewEvent::Quality(_)
        | ViewEvent::Peer(..)
        | ViewEvent::SwitchFailed { .. } => {
            panic!("不是 Ended")
        }
    }
}

#[test]
fn host_frame_rate_only_changes_new_sessions() {
    let dir = temp_dir("frame-rate");
    let (h, _, mut seen) = host(&dir, "secret-pw", None);
    let before = h.shared.next_session();
    for rate in HostFrameRate::ALL {
        h.set_frame_rate(rate);
        let next = h.shared.next_session();
        assert_eq!(next.frame_rate, rate);
        assert!(matches!(next.auth, Auth::Password(ref password) if password == "secret-pw"));
    }
    for (quality, _) in HostPicture::QUALITIES {
        let picture = HostPicture {
            quality,
            mode: peerdesk_core::policy::UsageMode::Design,
        };
        h.set_picture(picture);
        assert_eq!(h.shared.next_session().picture, picture);
        assert_eq!(before.picture, HostPicture::default());
    }
    h.set_password("new-password");
    assert_eq!(h.shared.next_session().frame_rate.resolve(60).0, 360);
    assert_eq!(before.frame_rate.resolve(60).0, 60);
    h.stop();
    wait_for(
        || h.poll(),
        &mut seen,
        |e| matches!(e, HostEvent::Stopped(_)),
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn view_a_host_send_input_and_get_kicked() {
    let (host_dir, ctrl_dir) = (temp_dir("h1"), temp_dir("c1"));
    let (h, port, _) = host(&host_dir, "secret-pw", None);
    let host_fp = Identity::load_or_create(&host_dir).unwrap().fingerprint();
    h.set_password("right-pw");

    let (repaint, repaints) = counter();
    let v = start_view(
        local(port, Some(host_fp)),
        "right-pw",
        ctrl_dir.clone(),
        repaint,
    );
    assert!(!v.selecting_route);
    let mut seen = Log::new();
    let connected = wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    assert!(
        matches!(connected, ViewEvent::Connected { route: Route::Direct, ref peer, .. } if *peer == to_hex(&host_fp))
    );
    // 远程声音默认关，可以打开、关闭（测试构建里是合成声音和录音器，不碰声卡）；握手后得知对方系统
    assert!(!v.sound());
    v.set_sound(true);
    assert!(v.sound());
    let os = wait_for(|| v.poll(), &mut seen, |e| matches!(e, ViewEvent::Peer(..)));
    assert_eq!(
        os,
        ViewEvent::Peer(PeerOs::current(), crate::local::device_name())
    );
    std::thread::sleep(Duration::from_millis(300));
    v.set_sound(false);

    let mut host_seen = Log::new();
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    assert!(host_seen
        .all
        .iter()
        .any(|e| matches!(e, HostEvent::Peer { .. })));

    // 画面到了
    let deadline = Instant::now() + WAIT;
    let image = loop {
        if let Some(image) = v.frames().take_for(1) {
            break image;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    };
    // 第一幅画面可能是半分辨率（带宽未知时先出画面，见 peerdesk_core::scale），回环上很快升回原尺寸
    assert!(
        image.size() == (1280, 720) || image.size() == (640, 360),
        "{:?}",
        image.size()
    );
    let full = loop {
        if v.frames().size() == [1280, 720] {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        let _ = v.frames().take();
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(full, "回环上要升回原尺寸：{:?}", v.frames().size());
    // 控制端窗口变小：被控端照样按原尺寸编码（控制端显卡缩放；同一个值重复设不会再发）
    v.set_view((640, 360));
    v.set_view((640, 360));
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        let _ = v.frames().take();
        assert_eq!(v.frames().size(), [1280, 720], "原尺寸不随窗口变");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(v.frames().frames() >= 1);
    assert!(repaints.load(Ordering::Relaxed) >= 1);

    // 文件管理：连上后拿得到连接，能列被控端的目录（真的被控端在回答）
    let link = v.files_link().expect("对方支持文件管理");
    let runner = crate::gui::transfers::Runner::new().unwrap();
    let rx = runner.request(
        &link,
        peerdesk_core::browse::Request::List {
            path: host_dir.display().to_string(),
        },
    );
    let reply = rx.recv_timeout(WAIT).unwrap().unwrap();
    assert!(
        matches!(reply, peerdesk_core::browse::Reply::List { ref entries, .. } if !entries.is_empty()),
        "{reply:?}"
    );

    // 输入到了被控端
    assert!(v.send(InputEvent::Key {
        code: 4,
        down: true
    }));
    assert!(v.send(InputEvent::Key {
        code: 4,
        down: false
    }));
    let deadline = Instant::now() + WAIT;
    while h.tap().count() < 2 {
        assert!(Instant::now() < deadline, "输入没有到达");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        h.tap().last(),
        Some(InputEvent::Key {
            code: 4,
            down: false
        })
    );

    // 仅观看：已按下的键和鼠标先放开，此后包括工具条直发的按键都进不了队列。
    assert!(v.send(InputEvent::Key {
        code: 4,
        down: true
    }));
    assert!(v.send(InputEvent::MouseButton {
        button: 0,
        down: true
    }));
    v.toggle_view_only();
    assert!(v.view_only());
    for event in [
        InputEvent::Key {
            code: 4,
            down: true,
        },
        InputEvent::MouseMove { x: 2, y: 3 },
        InputEvent::MouseRelative { dx: 1, dy: 2 },
        InputEvent::MouseButton {
            button: 0,
            down: true,
        },
        InputEvent::Wheel { dx: 0, dy: 120 },
        InputEvent::Text("本机".into()),
    ] {
        assert!(!v.send(event));
    }
    let deadline = Instant::now() + WAIT;
    while h.tap().last() != Some(InputEvent::ReleaseAll) {
        assert!(Instant::now() < deadline, "没有放开远端输入");
        std::thread::sleep(Duration::from_millis(10));
    }
    v.toggle_view_only();
    assert!(!v.view_only());
    assert!(v.send(InputEvent::ReleaseAll));

    // 被控端断开控制端，然后继续等下一个
    h.kick();
    let summary = ended(&v, &mut seen).unwrap();
    assert!(v.files_link().is_none(), "会话结束后交回连接");
    assert!(!summary.cancelled);
    assert!(
        summary.rtt.is_some() && summary.video_bytes > 0,
        "{summary:?}"
    );
    let host_end = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::SessionEnded(_)),
    );
    assert!(
        matches!(host_end, HostEvent::SessionEnded(Ok(_))),
        "{host_end:?}"
    );
    // 会话结束后发输入：丢弃
    let deadline = Instant::now() + WAIT;
    while v.send(InputEvent::ReleaseAll) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }

    // 控制端主动断开
    let (repaint, _) = counter();
    let v = start_view(local(port, None), "right-pw", ctrl_dir.clone(), repaint);
    let mut seen = Log::new();
    wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    v.stop();
    assert!(ended(&v, &mut seen).unwrap().cancelled);
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::SessionEnded(_)),
    );

    // 停止被控端
    h.stop();
    let stopped = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::Stopped(_)),
    );
    assert_eq!(stopped, HostEvent::Stopped(None));
    for dir in [host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn wrong_password_wrong_pin_and_nobody_there() {
    let (host_dir, ctrl_dir) = (temp_dir("h2"), temp_dir("c2"));
    let (h, port, _) = host(&host_dir, "secret-pw", None);
    let mut host_seen = Log::new();

    // 密码不对
    let (repaint, _) = counter();
    let v = start_view(local(port, None), "guess-pw", ctrl_dir.clone(), repaint);
    let mut seen = Log::new();
    let err = ended(&v, &mut seen).unwrap_err();
    assert!(err.to_string().contains("密码错误"), "{err}");
    let failed = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::SessionEnded(_)),
    );
    assert!(
        matches!(failed, HostEvent::SessionEnded(Err(_))),
        "{failed:?}"
    );

    // 不带密码
    let (repaint, _) = counter();
    let v = start_view(local(port, None), "", ctrl_dir.clone(), repaint);
    assert!(ended(&v, &mut Log::new()).is_err());

    // 指纹不对：握手后立即断开
    let (repaint, _) = counter();
    let v = start_view(
        local(port, Some([7; 32])),
        "secret-pw",
        ctrl_dir.clone(),
        repaint,
    );
    assert!(matches!(
        ended(&v, &mut Log::new()),
        Err(NetError::PinMismatch { .. })
    ));
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| {
            matches!(
                e,
                HostEvent::HandshakeFailed(_) | HostEvent::SessionEnded(_)
            )
        },
    );

    // 同一个端口不能再开一个被控端
    let (repaint, _) = counter();
    let second = start_host(
        HostConfig {
            port,
            data_dir: host_dir.clone(),
            server: None,
            fps: 30,
        },
        "secret-pw",
        repaint,
    );
    let stopped = wait_for(
        || second.poll(),
        &mut Log::new(),
        |e| matches!(e, HostEvent::Stopped(_)),
    );
    assert!(
        matches!(stopped, HostEvent::Stopped(Some(NetError::Io(_)))),
        "{stopped:?}"
    );
    drop(h);

    // 数据目录不可用
    let file = ctrl_dir.join("file");
    std::fs::write(&file, b"x").unwrap();
    let (repaint, _) = counter();
    let v = start_view(local(9, None), "", file.clone(), repaint);
    assert!(ended(&v, &mut Log::new()).is_err());

    // 地址上没有人：可以随时放弃
    let (repaint, _) = counter();
    let v = start_view(
        Target::Addr {
            addr: "[::1]:9".parse().unwrap(),
            pin: None,
        },
        "",
        ctrl_dir.clone(),
        repaint,
    );
    std::thread::sleep(Duration::from_millis(100));
    drop(v);
    for dir in [host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 测试用的信令服务器（带中继），跑在自己的运行时上。
struct TestServer {
    node: Arc<Node>,
    _signal: SignalService,
    _relay: Arc<RelayService>,
    rt: tokio::runtime::Runtime,
    pin: Fingerprint,
}

impl TestServer {
    fn start(dir: &Path) -> Self {
        Self::start_with(dir, peerdesk_core::relay::FreePolicy::UNLIMITED)
    }

    /// 免费通道额度为 `free` 的服务器。
    fn start_with(dir: &Path, free: peerdesk_core::relay::FreePolicy) -> Self {
        let identity = Identity::load_or_create(dir).unwrap();
        let rt = runtime().unwrap();
        let (node, signal, relay) = rt.block_on(async {
            let options = peerdesk_net::service::RelayOptions {
                free,
                ..peerdesk_net::service::RelayOptions::local()
            };
            let relay = Arc::new(
                RelayService::start_with(([127, 0, 0, 1], 0).into(), None, options)
                    .await
                    .unwrap(),
            );
            let node = Arc::new(
                Node::bind(
                    ([127, 0, 0, 1], 0).into(),
                    &identity,
                    &Policy::recommended(),
                )
                .unwrap(),
            );
            let signal = SignalService::start(Arc::clone(&node), Some(Arc::clone(&relay)));
            (node, signal, relay)
        });
        Self {
            node,
            _signal: signal,
            _relay: relay,
            rt,
            pin: identity.fingerprint(),
        }
    }

    fn server(&self, pin: Option<Fingerprint>) -> Server {
        Server {
            addr: self.node.local_addr().unwrap(),
            pin,
        }
    }

    /// 信令停了（服务器连不上），中继照常转发：已经走中继的会话不受影响，新的拨号都失败。
    fn stop_signaling(&self) {
        self.node.close();
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.node.close();
        let node = &self.node;
        let _ = self.rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(2), node.wait_idle()).await
        });
    }
}

#[test]
fn connect_through_a_signaling_server() {
    let (server_dir, host_dir, ctrl_dir) = (temp_dir("s3"), temp_dir("h3"), temp_dir("c3"));
    let server = TestServer::start(&server_dir);

    // 服务器指纹不对：登记失败，但仍然可以直连
    let (h, _, mut host_seen) = host(&host_dir, "secret-pw", Some(server.server(Some([9; 32]))));
    let failed = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::RegisterFailed(_)),
    );
    assert!(
        matches!(
            failed,
            HostEvent::RegisterFailed(NetError::PinMismatch { .. })
        ),
        "{failed:?}"
    );
    drop(h);

    let (h, _, mut host_seen) = host(
        &host_dir,
        "secret-pw",
        Some(server.server(Some(server.pin))),
    );
    let registered = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::Registered { .. }),
    );
    let HostEvent::Registered { code, .. } = registered else {
        panic!("{registered:?}")
    };
    let device = Lookup::Code(code);

    let (repaint, _) = counter();
    let v = start_view(
        Target::Device {
            server: server.server(None),
            device,
            policy: PathPolicy::RelayOnly,
            account: String::new(),
        },
        "secret-pw",
        ctrl_dir.clone(),
        repaint,
    );
    let mut seen = Log::new();
    let connected = wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    assert!(
        matches!(
            connected,
            ViewEvent::Connected {
                route: Route::Relay,
                ..
            }
        ),
        "{connected:?}"
    );
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    drop(v);
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::SessionEnded(_)),
    );
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn host_retries_an_initial_server_registration_after_the_server_returns() {
    let host_dir = temp_dir("retry-initial-registration");
    let policy = Policy::recommended();
    let server_identity = Identity::generate().unwrap();
    let reserved = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let server_addr = reserved.local_addr().unwrap();
    drop(reserved);
    let server = Server {
        addr: server_addr,
        pin: Some(server_identity.fingerprint()),
    };

    let (h, _, mut events) = host(&host_dir, "secret-pw", Some(server));
    wait_for(
        || h.poll(),
        &mut events,
        |event| matches!(event, HostEvent::RegisterFailed(_)),
    );

    // 首次失败之后再启动服务器；同一台仍在运行的客户端应再次登记成功。
    let server_rt = runtime().unwrap();
    let (server_node, signal) = server_rt.block_on(async {
        let node = Arc::new(Node::bind(server_addr, &server_identity, &policy).unwrap());
        let signal = SignalService::start(Arc::clone(&node), None);
        (node, signal)
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while signal.online() == 0 {
        assert!(Instant::now() < deadline, "首次失败后没有重新登记");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(signal.online(), 1);
    assert!(matches!(
        wait_for(
            || h.poll(),
            &mut events,
            |event| matches!(event, HostEvent::Registered { .. }),
        ),
        HostEvent::Registered { .. }
    ));

    drop(signal);
    server_node.close();
    let _ = server_rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), server_node.wait_idle()).await
    });
    drop(h);
    let _ = std::fs::remove_dir_all(host_dir);
}

#[test]
fn registration_retry_does_not_mask_a_server_identity_or_protocol_error() {
    assert!(registration_error_is_transient(&NetError::Unreachable(
        "握手超时".into()
    )));
    assert!(!registration_error_is_transient(&NetError::PinMismatch {
        expected: "expected".into(),
        actual: "actual".into(),
    }));
    assert!(!registration_error_is_transient(&NetError::Protocol(
        "服务器没有确认登记"
    )));
}

/// 开启被控时屏幕就打不开（没有权限等）：不提供远程，说明原因。
#[test]
fn host_that_cannot_open_the_screen_says_why() {
    let dir = temp_dir("unavailable");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(crate::local::TEST_LOCK_FILE), b"").unwrap();
    let (repaint, _) = counter();
    let h = start_host(
        HostConfig {
            port: 0,
            data_dir: dir.clone(),
            server: None,
            fps: 30,
        },
        "pw",
        repaint,
    );
    let mut seen = Log::new();
    let e = wait_for(
        || h.poll(),
        &mut seen,
        |e| matches!(e, HostEvent::Unavailable(_)),
    );
    assert!(
        matches!(&e, HostEvent::Unavailable(why) if why.contains("锁定")),
        "{e:?}"
    );
}

#[test]
fn locked_screen_refuses_one_connection_and_keeps_hosting() {
    let (host_dir, ctrl_dir) = (temp_dir("h7"), temp_dir("c7"));
    let (h, port, mut host_seen) = host(&host_dir, "pw", None);
    // 屏幕暂时采集不到（例如锁屏）：拒绝这一次，原因告诉控制端
    let lock = host_dir.join(crate::local::TEST_LOCK_FILE);
    std::fs::write(&lock, b"").unwrap();
    let (repaint, _) = counter();
    let v = start_view(local(port, None), "pw", ctrl_dir.clone(), repaint);
    let err = ended(&v, &mut Log::new()).unwrap_err();
    assert!(err.to_string().contains("屏幕已锁定"), "{err}");
    assert_eq!(Reason::of_error(&err), Reason::HostPermission);
    let refused = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::Refused(_)),
    );
    assert!(matches!(refused, HostEvent::Refused(ref why) if why.contains("屏幕已锁定")));
    // 解锁后，同一个被控端接受下一次连接（原来会停止被控，设备离线）
    std::fs::remove_file(&lock).unwrap();
    let (repaint, _) = counter();
    let v = start_view(local(port, None), "pw", ctrl_dir.clone(), repaint);
    wait_for(
        || v.poll(),
        &mut Log::new(),
        |e| matches!(e, ViewEvent::Peer(..)),
    );
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    // 握手成功不代表恢复了画面。等同一监听端真正传回一帧。
    let deadline = Instant::now() + WAIT;
    while v.frames().take_for(1).is_none() {
        assert!(Instant::now() < deadline, "解锁后没有收到画面");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(v);
    drop(h);
    for d in [host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// 点“终端”“文件”的连接不要画面：屏幕锁着（要画面的连接这时会被拒绝）也能连上、用文件管理的连接；
/// 被控端不碰屏幕和键鼠；本机用户“断开”也能干净地断掉这样的连接。
#[test]
fn a_session_without_a_picture_works_while_the_screen_is_locked_and_can_be_kicked() {
    let (host_dir, ctrl_dir) = (temp_dir("h-quiet"), temp_dir("c-quiet"));
    let (h, port, mut host_seen) = host(&host_dir, "pw", None);
    // 屏幕锁着：本机现在采集不到
    std::fs::write(host_dir.join(crate::local::TEST_LOCK_FILE), b"").unwrap();
    let (repaint, _) = counter();
    let v = start_view_for(
        Purpose::FILES,
        local(port, None),
        "pw",
        ctrl_dir.clone(),
        RelayPolicy::Ask,
        repaint,
    );
    let mut seen = Log::new();
    wait_for(|| v.poll(), &mut seen, |e| matches!(e, ViewEvent::Peer(..)));
    // 被控端：有人在用了；没有拒绝，也没有画面
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    assert!(
        !host_seen
            .all
            .iter()
            .any(|e| matches!(e, HostEvent::Refused(_))),
        "{:?}",
        host_seen.all
    );
    // 同一个控制端另开画面被拒，文件连接仍在，不能向界面报告已经空闲。
    let (repaint, _) = counter();
    let picture = start_view(local(port, None), "pw", ctrl_dir.clone(), repaint);
    let err = ended(&picture, &mut Log::new()).unwrap_err();
    assert_eq!(Reason::of_error(&err), Reason::HostPermission);
    drop(picture);
    // 文件管理的连接交出来了，浏览能用
    let deadline = Instant::now() + WAIT;
    let link = loop {
        if let Some(link) = v.files_link() {
            break link;
        }
        assert!(Instant::now() < deadline, "没有交出连接");
        std::thread::sleep(Duration::from_millis(10));
    };
    let reply = runtime()
        .unwrap()
        .block_on(peerdesk_net::browse::request(
            &link,
            &peerdesk_core::browse::Request::Places,
        ))
        .unwrap();
    assert!(matches!(reply, peerdesk_core::browse::Reply::Places(_)));
    assert_eq!(v.frames().frames(), 0, "没有画面");
    // 本机用户断开这个控制端
    h.kick();
    let end = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::SessionEnded(_)),
    );
    assert!(
        matches!(end, HostEvent::SessionEnded(Ok(ref why)) if why == host::STOPPED_BY_HOST),
        "{end:?}"
    );
    assert!(!host_seen
        .all
        .iter()
        .any(|e| matches!(e, HostEvent::Refused(_))));
    drop(v);
    drop(h);
    for d in [host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// 文件管理的连接交出来以后，浏览能用。
fn browse_works(v: &ViewHandle) {
    let deadline = Instant::now() + WAIT;
    let link = loop {
        if let Some(link) = v.files_link() {
            break link;
        }
        assert!(Instant::now() < deadline, "没有交出连接");
        std::thread::sleep(Duration::from_millis(10));
    };
    let reply = runtime()
        .unwrap()
        .block_on(peerdesk_net::browse::request(
            &link,
            &peerdesk_core::browse::Request::Places,
        ))
        .unwrap();
    assert!(matches!(reply, peerdesk_core::browse::Reply::Places(_)));
}

/// 终端、文件各走各的连接：同一个控制端开着远程画面时再连一条文件的，被控端两条同时服务
/// （以前第二条会被当成“换了通道”，把画面那条断掉）；关掉文件那条，画面照常，不算会话结束。
#[test]
fn picture_and_files_run_side_by_side_on_their_own_connections() {
    let (host_dir, ctrl_dir) = (temp_dir("h-both"), temp_dir("c-both"));
    let (h, port, mut host_seen) = host(&host_dir, "pw", None);
    let (repaint, _) = counter();
    let picture = start_view(local(port, None), "pw", ctrl_dir.clone(), repaint);
    let mut picture_seen = Log::new();
    wait_for(
        || picture.poll(),
        &mut picture_seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    let (repaint, _) = counter();
    let files = start_view_for(
        Purpose::FILES,
        local(port, None),
        "pw",
        ctrl_dir.clone(),
        RelayPolicy::Never,
        repaint,
    );
    assert_eq!(files.relay_setting(), RelayPolicy::Never);
    let mut files_seen = Log::new();
    wait_for(
        || files.poll(),
        &mut files_seen,
        |e| matches!(e, ViewEvent::Peer(..)),
    );
    browse_works(&files);
    assert_eq!(files.frames().frames(), 0, "文件的连接没有画面");
    // 关掉文件那条：被控端不报告会话结束，画面那条没断
    drop(files);
    std::thread::sleep(Duration::from_millis(500));
    host_seen.all.extend(h.poll());
    picture_seen.all.extend(picture.poll());
    assert!(
        !host_seen
            .all
            .iter()
            .any(|e| matches!(e, HostEvent::SessionEnded(_))),
        "{:?}",
        host_seen.all
    );
    assert!(
        !picture_seen
            .all
            .iter()
            .any(|e| matches!(e, ViewEvent::Ended(_) | ViewEvent::Reconnecting { .. })),
        "{:?}",
        picture_seen.all
    );
    assert!(picture.frames().frames() > 0, "画面一直在来");
    // 画面那条也关了：这才是会话结束
    drop(picture);
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::SessionEnded(_)),
    );
    drop(h);
    for d in [host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// 远程重启、关机走真实会话：控制端请求，被控端先答“接受”并通知界面，到点执行；
/// 测试构建里的执行器永远拒绝（不会真的动电脑），失败的原因要回到控制端。
#[test]
fn a_power_request_is_accepted_announced_to_the_ui_and_the_failure_comes_back() {
    use peerdesk_core::proto::{PowerAction, PowerOutcome};
    let (host_dir, ctrl_dir) = (temp_dir("h-power"), temp_dir("c-power"));
    let (h, port, mut host_seen) = host(&host_dir, "pw", None);
    let (repaint, _) = counter();
    // 重启、关机只在远程画面的连接上提供（界面也是用这条连接发的）
    let files = start_view(local(port, None), "pw", ctrl_dir.clone(), repaint);
    let mut files_seen = Log::new();
    wait_for(
        || files.poll(),
        &mut files_seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    let deadline = Instant::now() + WAIT;
    let link = loop {
        if let Some(link) = files.files_link() {
            break link;
        }
        assert!(Instant::now() < deadline, "没有交出连接");
        std::thread::sleep(Duration::from_millis(10));
    };
    let rt = runtime().unwrap();
    // 进程里的电源开关是各测试共用的，别的测试会短暂把它关掉：被拒绝（开关关着）时再试
    let mut replies = Vec::new();
    for _ in 0..20 {
        replies.clear();
        rt.block_on(peerdesk_net::power::request(
            &link,
            PowerAction::Restart,
            |o| {
                replies.push(o);
            },
        ))
        .unwrap();
        if matches!(replies.first(), Some(PowerOutcome::Accepted { .. })) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        matches!(replies.first(), Some(PowerOutcome::Accepted { .. })),
        "{replies:?}"
    );
    assert!(
        matches!(replies.get(1), Some(PowerOutcome::Failed { reason }) if reason.contains("测试构建不执行")),
        "{replies:?}"
    );
    let HostEvent::PowerRequested { action, .. } = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::PowerRequested { .. }),
    ) else {
        panic!("不是 PowerRequested")
    };
    assert_eq!(action, PowerAction::Restart);
    drop(files);
    drop(h);
    for d in [host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// 被控端在 `server` 上登记，控制端按设备码只走中继连过去，等到连上。
fn relay_session(
    server: &TestServer,
    host_dir: &Path,
    ctrl_dir: &Path,
) -> (HostHandle, Log<HostEvent>, ViewHandle, Log<ViewEvent>) {
    relay_session_with(server, host_dir, ctrl_dir, PathPolicy::RelayOnly)
}

fn relay_session_with(
    server: &TestServer,
    host_dir: &Path,
    ctrl_dir: &Path,
    policy: PathPolicy,
) -> (HostHandle, Log<HostEvent>, ViewHandle, Log<ViewEvent>) {
    let (h, _, mut host_seen) = host(host_dir, "secret-pw", Some(server.server(Some(server.pin))));
    let HostEvent::Registered { code, .. } = wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::Registered { .. }),
    ) else {
        panic!("不是 Registered")
    };
    let (repaint, _) = counter();
    let v = start_view(
        Target::Device {
            server: server.server(None),
            device: Lookup::Code(code),
            policy,
            account: String::new(),
        },
        "secret-pw",
        ctrl_dir.to_path_buf(),
        repaint,
    );
    let mut seen = Log::new();
    wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    (h, host_seen, v, seen)
}

/// 先走中继出画面，会话中在后台打通直连就切过去（中继是成本，直连更快），画面接着来。
#[test]
fn relay_session_upgrades_to_direct() {
    let (server_dir, host_dir, ctrl_dir) = (temp_dir("s6"), temp_dir("h6"), temp_dir("c6"));
    let server = TestServer::start(&server_dir);
    let (h, _, v, mut seen) =
        relay_session_with(&server, &host_dir, &ctrl_dir, PathPolicy::RelayFirst);
    assert!(
        seen.all.iter().any(|e| matches!(
            e,
            ViewEvent::Connected {
                route: Route::Relay,
                ..
            }
        )),
        "先走中继：{:?}",
        seen.all
    );
    wait_for(
        || v.poll(),
        &mut seen,
        |e| {
            matches!(
                e,
                ViewEvent::Connected {
                    route: Route::Direct,
                    ..
                }
            )
        },
    );
    // 换过去之后画面还在来，且已切到新连接的帧。
    assert!(v.frames().take_for(1).is_none());
    let _ = v.frames().take_for(2);
    let deadline = Instant::now() + WAIT;
    while v.frames().take_for(2).is_none() {
        if Instant::now() >= deadline {
            let mut hs = Log::new();
            hs.all.extend(h.poll());
            seen.all.extend(v.poll());
            panic!("切到直连后没有画面\nview {:?}\nhost {:?}", seen.all, hs.all);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !seen
            .all
            .iter()
            .any(|e| matches!(e, ViewEvent::Reconnecting { .. })),
        "升级不算断线重连"
    );
    drop(v);
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 等到下一帧画面（之前的丢掉），没有就带上两边的事件报错。
fn next_frame(v: &ViewHandle, h: &HostHandle, seen: &mut Log<ViewEvent>, when: &str) {
    let _ = v.frames().take();
    let deadline = Instant::now() + WAIT;
    while v.frames().take().is_none() {
        if Instant::now() >= deadline {
            let mut hs = Log::new();
            hs.all.extend(h.poll());
            seen.all.extend(v.poll());
            panic!("{when}没有画面\nview {:?}\nhost {:?}", seen.all, hs.all);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn connected_on(route: Route) -> impl Fn(&ViewEvent) -> bool {
    move |e| matches!(e, ViewEvent::Connected { route: r, .. } if *r == route)
}

/// 用户在工具条上换路径（`docs/design/peerdesk/pages/relay.md` 的“用户切换路径”）：改用中继、改回直连
/// 都在后台建好新连接再换，画面接着来，不算断线重连；改用中继之后这次访问不再自动升级回直连。
#[test]
fn switching_paths_both_ways_keeps_the_session() {
    let (server_dir, host_dir, ctrl_dir) = (temp_dir("s-sw"), temp_dir("h-sw"), temp_dir("c-sw"));
    let server = TestServer::start(&server_dir);
    // 先走中继、1 秒后自动升级成直连：用来证明改用中继之后不再自动升级
    let (h, _, v, mut seen) =
        relay_session_with(&server, &host_dir, &ctrl_dir, PathPolicy::RelayFirst);
    wait_for(|| v.poll(), &mut seen, connected_on(Route::Direct));
    assert_eq!(v.counts().route, Some(Route::Direct));
    // 没在问用户（打不通才问），回答无效
    assert_eq!(v.relay_question(), None);
    assert!(!v.answer_relay(RelayAnswer::Use));
    assert!(!v.relay_expired());
    // 要求换到正在用的路径：不用换，既没有新连接也不报失败
    let mark = seen.all.len();
    v.switch_path(Route::Direct);
    std::thread::sleep(Duration::from_millis(300));
    seen.all.extend(v.poll());
    assert!(
        !seen.all.iter().skip(mark).any(|e| matches!(
            e,
            ViewEvent::Connected { .. } | ViewEvent::SwitchFailed { .. }
        )),
        "{:?}",
        seen.all
    );
    seen.next = seen.all.len();

    // 改用中继：换成功是一个新的 Connected（走中继），画面接着来
    v.switch_path(Route::Relay);
    wait_for(|| v.poll(), &mut seen, connected_on(Route::Relay));
    next_frame(&v, &h, &mut seen, "改用中继后");
    let counts = v.counts();
    assert_eq!(counts.route, Some(Route::Relay));
    assert!(
        counts.rtts.direct_us.is_some(),
        "只拨了中继，直连的往返沿用之前的（工具条据此建议改回直连）：{counts:?}"
    );
    // 自动升级在 1 秒后就会试：等 3 秒，还在中继上
    std::thread::sleep(Duration::from_secs(3));
    let mark = seen.all.len();
    seen.all.extend(v.poll());
    assert!(
        !seen.all.iter().skip(mark).any(connected_on(Route::Direct)),
        "用户选了中继，不再自动升级：{:?}",
        seen.all
    );
    assert_eq!(v.counts().route, Some(Route::Relay));
    // 会话还活着：每秒的链路质量照常来（测试画面的脚本几秒就放完、之后静止，静止时不发帧，所以这里不等新画面）
    seen.next = seen.all.len();
    wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Quality(_)),
    );

    // 改回直连
    v.switch_path(Route::Direct);
    wait_for(|| v.poll(), &mut seen, connected_on(Route::Direct));
    next_frame(&v, &h, &mut seen, "改回直连后");
    seen.all.extend(v.poll());
    assert!(
        !seen.all.iter().any(|e| matches!(
            e,
            ViewEvent::Reconnecting { .. } | ViewEvent::Ended(_) | ViewEvent::SwitchFailed { .. }
        )),
        "换路径不算断线重连：{:?}",
        seen.all
    );
    drop(v);
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 改回直连没成功（这里是服务器连不上）：告诉界面原因，会话留在中继上，画面照常。
#[test]
fn a_failed_switch_back_to_direct_keeps_the_relay_session() {
    let (server_dir, host_dir, ctrl_dir) = (temp_dir("s-sf"), temp_dir("h-sf"), temp_dir("c-sf"));
    let server = TestServer::start(&server_dir);
    let (h, _, v, mut seen) = relay_session(&server, &host_dir, &ctrl_dir);
    next_frame(&v, &h, &mut seen, "走中继时");
    server.stop_signaling();
    v.switch_path(Route::Direct);
    let failed = wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::SwitchFailed { .. }),
    );
    let ViewEvent::SwitchFailed { to, why, reason } = failed else {
        panic!("{failed:?}")
    };
    assert_eq!(to, Route::Direct);
    assert!(!why.is_empty());
    assert_ne!(reason, Reason::Cancelled, "{why}");
    // 会话还在中继上，画面照常；界面状态不变（还是连着）
    next_frame(&v, &h, &mut seen, "改回直连失败后");
    assert_eq!(v.counts().route, Some(Route::Relay));
    seen.all.extend(v.poll());
    assert!(
        !seen
            .all
            .iter()
            .any(|e| matches!(e, ViewEvent::Ended(_) | ViewEvent::Reconnecting { .. })),
        "{:?}",
        seen.all
    );
    let phase = crate::gui::state::ViewPhase::Connecting;
    let phase = seen
        .all
        .iter()
        .fold(phase, |p, e| p.apply(e, &crate::gui::i18n::ZH));
    assert!(
        matches!(
            phase,
            crate::gui::state::ViewPhase::Connected {
                route: Route::Relay,
                ..
            }
        ),
        "{phase:?}"
    );
    drop(v);
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 直接连地址的会话不经过服务器，没有别的路径可换：说明原因，会话照常。
#[test]
fn a_direct_address_session_has_no_other_path() {
    let (host_dir, ctrl_dir) = (temp_dir("h-addr-sw"), temp_dir("c-addr-sw"));
    let (h, port, _) = host(&host_dir, "pw", None);
    let (repaint, _) = counter();
    let v = start_view(local(port, None), "pw", ctrl_dir.clone(), repaint);
    let mut seen = Log::new();
    wait_for(|| v.poll(), &mut seen, connected_on(Route::Direct));
    v.switch_path(Route::Relay);
    let failed = wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::SwitchFailed { .. }),
    );
    assert!(
        matches!(
            failed,
            ViewEvent::SwitchFailed {
                to: Route::Relay,
                reason: Reason::Other,
                ..
            }
        ),
        "{failed:?}"
    );
    next_frame(&v, &h, &mut seen, "换路径失败后");
    drop(v);
    drop(h);
    for dir in [host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 一次只服务一个控制端：另一个控制端（另一个身份）连上来先排队，第一个断开后接着服务它。
#[test]
fn a_second_controller_waits_until_the_first_leaves() {
    let (host_dir, first_dir, second_dir) = (temp_dir("h8"), temp_dir("c8a"), temp_dir("c8b"));
    let (h, port, mut host_seen) = host(&host_dir, "secret-pw", None);
    let view = |dir: &PathBuf| {
        let (repaint, _) = counter();
        start_view(local(port, None), "secret-pw", dir.clone(), repaint)
    };
    let peers = |log: &Log<HostEvent>| -> Vec<String> {
        let peer = |e: &HostEvent| {
            if let HostEvent::Peer { fingerprint, .. } = e {
                Some(fingerprint.clone())
            } else {
                None
            }
        };
        log.all.iter().filter_map(peer).collect()
    };
    let first = view(&first_dir);
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    // 第二个连上来：连接建立了（被控端收下），但被控端还在服务第一个
    let second = view(&second_dir);
    let mut second_seen = Log::new();
    wait_for(
        || second.poll(),
        &mut second_seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    std::thread::sleep(Duration::from_millis(300));
    host_seen.all.extend(h.poll());
    let first_fp = to_hex(&Identity::load_or_create(&first_dir).unwrap().fingerprint());
    assert_eq!(peers(&host_seen), vec![first_fp.clone()], "第二个在排队");
    // 第一个断开：接着服务排队的第二个
    first.stop();
    assert!(ended(&first, &mut Log::new()).unwrap().cancelled);
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::Peer { .. }),
    );
    let second_fp = to_hex(&Identity::load_or_create(&second_dir).unwrap().fingerprint());
    assert_eq!(peers(&host_seen), vec![first_fp, second_fp]);
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    second.stop();
    assert!(ended(&second, &mut second_seen).unwrap().cancelled);
    drop(h);
    for dir in [host_dir, first_dir, second_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 用户关窗口结束会话：汇总从整次访问的计数取，画面字节、中继字节大于 0，往返有值
/// （12-05 的日志写“画面 0 KB，RTT None”：关窗口时会话被直接丢掉，换了一份空汇总）。
/// 会话期间工具条也从同一份计数读当前路径和本次中继流量。
#[test]
fn closing_the_window_keeps_the_counts() {
    let (server_dir, host_dir, ctrl_dir) = (temp_dir("s7"), temp_dir("h7"), temp_dir("c7"));
    let server = TestServer::start(&server_dir);
    let (h, _, v, mut seen) = relay_session(&server, &host_dir, &ctrl_dir);
    // 每秒一次的链路质量带着这次会话到现在的画面字节
    wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Quality(q) if q.video_bytes > 0),
    );
    let during = v.counts();
    assert_eq!(during.route, Some(Route::Relay));
    assert!(
        during.video_bytes > 0 && during.relay_bytes > 0,
        "{during:?}"
    );
    assert!(
        during.rtt.is_some() && during.rtts.relay_us.is_some(),
        "{during:?}"
    );
    v.stop();
    let summary = ended(&v, &mut seen).unwrap();
    assert!(summary.cancelled);
    assert!(summary.video_bytes >= during.video_bytes, "{summary:?}");
    assert!(summary.relay_bytes >= during.relay_bytes, "{summary:?}");
    assert!(summary.rtt.is_some(), "{summary:?}");
    drop(v);
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn free_relay_quota_ends_the_session_with_a_notice() {
    let (server_dir, host_dir, ctrl_dir) = (temp_dir("s4"), temp_dir("h4"), temp_dir("c4"));
    // 每台设备每 10 分钟只给 30 KB：握手后传一会儿就超
    let server = TestServer::start_with(
        &server_dir,
        peerdesk_core::relay::FreePolicy {
            window_us: 600_000_000,
            device_bytes: 30_000,
            ip_bytes: 0,
        },
    );
    let (h, _, v, mut seen) = relay_session(&server, &host_dir, &ctrl_dir);
    let notice = wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Notice(_)),
    );
    let ViewEvent::Notice(text) = notice else {
        panic!("{notice:?}")
    };
    assert!(text.contains("免费服务器拥挤"), "{text}");
    let summary = ended(&v, &mut seen).unwrap();
    assert_eq!(summary.end, text);
    drop(v);
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn server_crash_shows_reconnecting_then_gives_up() {
    let (server_dir, host_dir, ctrl_dir) = (temp_dir("s5"), temp_dir("h5"), temp_dir("c5"));
    let server = TestServer::start(&server_dir);
    let (h, _, v, mut seen) = relay_session(&server, &host_dir, &ctrl_dir);
    // 中继所在的服务器崩了：控制端显示重连中，换通道（这里没有别的节点）重试，用完次数报错
    drop(server);
    let crashed = Instant::now();
    let mut first = None;
    let mut attempts = Vec::new();
    let result = loop {
        match wait_for(
            || v.poll(),
            &mut seen,
            |e| matches!(e, ViewEvent::Reconnecting { .. } | ViewEvent::Ended(_)),
        ) {
            ViewEvent::Reconnecting { attempt, .. } => {
                first.get_or_insert_with(|| crashed.elapsed());
                attempts.push(attempt);
            }
            ViewEvent::Ended(r) => break r,
            other @ (ViewEvent::Connected { .. }
            | ViewEvent::Notice(_)
            | ViewEvent::Clipboard(_)
            | ViewEvent::Quality(_)
            | ViewEvent::Peer(..)
            | ViewEvent::SwitchFailed { .. }) => panic!("{other:?}"),
        }
    };
    assert_eq!(
        attempts,
        (1..=RECONNECT_TRIES).collect::<Vec<_>>(),
        "{result:?}"
    );
    assert!(result.is_err(), "{result:?}");
    // 门槛：崩溃后 5 秒内显示“网络重连中”（不等 10 秒空闲超时）
    let first = first.unwrap();
    assert!(first < Duration::from_secs(5), "{first:?}");
    drop(v);
    drop(h);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 用户点“退出”：给每个正在进行的会话发带原因的关闭，对端 1 秒内知道“对方退出了”，不用等超时。
/// 两个方向各测一次（被控端退出、控制端退出）。同一进程里有别的测试在跑，所以只让这一方的身份退出。
fn quit_test(host_quits: bool) {
    use crate::gui::i18n::{EN, ZH};
    let tag = if host_quits { "q-host" } else { "q-ctrl" };
    let (host_dir, ctrl_dir) = (temp_dir(&format!("{tag}-h")), temp_dir(&format!("{tag}-c")));
    let (h, port, _) = host(&host_dir, "secret-pw", None);
    let host_fp = Identity::load_or_create(&host_dir).unwrap().fingerprint();
    let ctrl_fp = Identity::load_or_create(&ctrl_dir).unwrap().fingerprint();
    let (repaint, _) = counter();
    let v = start_view(local(port, Some(host_fp)), "secret-pw", ctrl_dir, repaint);
    let (mut seen, mut host_seen) = (Log::new(), Log::new());
    wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    std::thread::sleep(Duration::from_millis(300));

    let quitter = if host_quits { host_fp } else { ctrl_fp };
    let started = Instant::now();
    let told = say_goodbye(|fp| *fp == quitter);
    assert!(told >= 1, "没有通知到任何会话");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "退出前的通知不能拖：{:?}",
        started.elapsed()
    );

    // 另一端 1 秒内收到原因
    let end = if host_quits {
        let ended = wait_ended_within(
            || v.poll(),
            &mut seen,
            |e| matches!(e, ViewEvent::Ended(_)),
            started,
        );
        let ViewEvent::Ended(Ok(summary)) = ended else {
            panic!("控制端该正常结束：{ended:?}")
        };
        summary.end
    } else {
        let ended = wait_ended_within(
            || h.poll(),
            &mut host_seen,
            |e| matches!(e, HostEvent::SessionEnded(_)),
            started,
        );
        let HostEvent::SessionEnded(Ok(end)) = ended else {
            panic!("被控端该正常结束：{ended:?}")
        };
        end
    };
    assert_eq!(end, peerdesk_net::node::END_PEER_QUIT);
    // 界面上显示人话，不是 closed by peer
    let shown = Status::ended(Failure::of_text(&end), &ZH);
    assert_eq!(shown.text, "对方退出了 PeerDesk。");
    assert_eq!(
        Status::ended(Failure::of_text(&end), &EN).text,
        "The other side quit PeerDesk."
    );
    // 握手阶段或别处报成连接错误时也一样
    let closed = NetError::Closed(format!(
        "closed by peer: {}",
        peerdesk_net::node::QUIT_REASON
    ));
    assert_eq!(Reason::of_error(&closed), Reason::PeerQuit);
    assert!(!Status::failed(Failure::of_error(&closed), &ZH)
        .text
        .contains("closed by peer"));
}

/// 在 `started` 之后 1 秒内等到想要的事件。
fn wait_ended_within<E: Clone + std::fmt::Debug>(
    poll: impl Fn() -> Vec<E>,
    log: &mut Log<E>,
    want: impl Fn(&E) -> bool,
    started: Instant,
) -> E {
    loop {
        while let Some(e) = log.all.get(log.next).cloned() {
            log.next += 1;
            if want(&e) {
                assert!(
                    started.elapsed() < Duration::from_secs(1),
                    "超过 1 秒才收到：{:?}",
                    started.elapsed()
                );
                return e;
            }
        }
        log.all.extend(poll());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "1 秒内没有收到，已收到：{:?}",
            log.all
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn host_quitting_tells_the_controller_at_once() {
    quit_test(true);
}

#[test]
fn controller_quitting_tells_the_host_at_once() {
    quit_test(false);
}

#[test]
fn reconnect_helpers() {
    assert!(network_lost("timed out"));
    assert!(network_lost("connection lost"));
    assert!(!network_lost("对端结束会话：timed out"));
    assert!(!network_lost("用户结束"));
    assert!(free_limit_text(0).contains("约 1 分钟"));
    assert!(free_limit_text(61).contains("约 2 分钟"));
    let server = |port: u16| Server {
        addr: (Ipv4Addr::LOCALHOST, port).into(),
        pin: None,
    };
    let order = server_order(server(1), vec![server(2), server(1), server(3), server(2)]);
    let ports: Vec<u16> = order.iter().map(|s| s.addr.port()).collect();
    assert_eq!(ports, [1, 2, 3]);
}

#[test]
fn pixels_are_converted() {
    let mut screen = Screen::new(2, 1, 0x0011_2233);
    screen.fill(1, 0, 1, 1, 0x00AA_BBCC);
    let image = to_color_image(&screen);
    assert_eq!(image.size, [2, 1]);
    assert_eq!(
        image.pixels,
        vec![
            Color32::from_rgb(0x11, 0x22, 0x33),
            Color32::from_rgb(0xAA, 0xBB, 0xCC)
        ]
    );
    // 通过服务器连接时用双栈端口；直接连地址时跟着地址族
    assert!(viewer::bind_for(&Target::Device {
        server: Server {
            addr: "1.2.3.4:1".parse().unwrap(),
            pin: None
        },
        device: Lookup::Device([0; 32]),
        policy: PathPolicy::Auto,
        account: String::new(),
    })
    .is_ipv6());
    let v4 = Target::Addr {
        addr: "1.2.3.4:1".parse().unwrap(),
        pin: None,
    };
    let v6 = Target::Addr {
        addr: "[::1]:1".parse().unwrap(),
        pin: None,
    };
    assert!(viewer::bind_for(&v4).is_ipv4() && viewer::bind_for(&v6).is_ipv6());
}

/// 界面的在线状态订阅线程：订阅关注的设备，被控端上线、下线时收到事件；
/// 被控端关着“允许别人连接”（没有登记）时订阅照样可用。
#[test]
fn watch_thread_reports_a_host_going_online_and_offline() {
    use peerdesk_net::watch::WatchEvent;
    let (server_dir, host_dir, watch_dir) = (temp_dir("ws"), temp_dir("wh"), temp_dir("ww"));
    let server = TestServer::start(&server_dir);
    let target = Identity::load_or_create(&host_dir).unwrap().fingerprint();

    let (repaint, wakes) = counter();
    let w = start_watch(watch_dir.clone(), server.server(Some(server.pin)), repaint);
    w.set(&[target]);
    w.set(&[target]);
    let mut seen = Log::new();
    wait_for(|| w.poll(), &mut seen, |e| *e == WatchEvent::Live);
    wait_for(
        || w.poll(),
        &mut seen,
        |e| matches!(e, WatchEvent::Presence(items) if items == &[(target, false)]),
    );
    assert!(wakes.load(Ordering::Relaxed) > 0, "事件要请求重绘");

    let (h, _, mut host_seen) = host(&host_dir, "pw", Some(server.server(Some(server.pin))));
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::Registered { .. }),
    );
    wait_for(
        || w.poll(),
        &mut seen,
        |e| matches!(e, WatchEvent::Presence(items) if items == &[(target, true)]),
    );
    h.stop();
    wait_for(
        || w.poll(),
        &mut seen,
        |e| matches!(e, WatchEvent::Presence(items) if items == &[(target, false)]),
    );
    drop(w);
}

/// 订阅线程起不来时说明原因，不是悄悄什么都不做。
#[test]
fn watch_thread_says_why_it_could_not_start() {
    use peerdesk_net::watch::WatchEvent;
    // 数据目录是个文件：身份读不了
    let dir = temp_dir("wbad");
    let file = dir.join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    let (repaint, _) = counter();
    let w = start_watch(
        file,
        Server {
            addr: "127.0.0.1:9".parse().unwrap(),
            pin: None,
        },
        repaint,
    );
    let mut seen = Log::new();
    let lost = wait_for(|| w.poll(), &mut seen, |e| matches!(e, WatchEvent::Lost(_)));
    assert!(
        matches!(&lost, WatchEvent::Lost(why) if !why.is_empty()),
        "{lost:?}"
    );
}

#[test]
fn rotating_a_temporary_password_preserves_the_session_and_revokes_the_old_password() {
    let host_dir = temp_dir("rotate-live-host");
    let ctrl_dir = temp_dir("rotate-live-controller");
    let (h, port, mut host_seen) = host(&host_dir, "abcde234", None);
    let open = |password| start_view(local(port, None), password, ctrl_dir.clone(), counter().0);
    let v = open("abcde234");
    let mut seen = Log::new();
    wait_for(
        || v.poll(),
        &mut seen,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    // 控制端 Connected 仅表示 QUIC 连接已建立。等被控端完成认证，才有可操作的会话。
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    h.set_auth(Auth::Either {
        temporary: "abcdefgh".into(),
        security: "another-secret".into(),
    });
    assert!(v.send(InputEvent::Key {
        code: 4,
        down: false
    }));
    let deadline = Instant::now() + WAIT;
    while h.tap().count() == 0 {
        assert!(Instant::now() < deadline, "刷新密码后当前会话不再可用");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.kick();
    ended(&v, &mut seen).unwrap();
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| matches!(e, HostEvent::SessionEnded(_)),
    );
    let old = open("abcde234");
    let failure = ended(&old, &mut Log::new()).unwrap_err();
    assert_eq!(
        peerdesk_net::reason::Reason::of_error(&failure),
        peerdesk_net::reason::Reason::WrongPassword
    );
    drop(old);
    let new = open("another-secret");
    let mut current = Log::new();
    wait_for(
        || new.poll(),
        &mut current,
        |e| matches!(e, ViewEvent::Connected { .. }),
    );
    // 旧密码被拒绝后，新密码必须真正通过验证，不能只连上端口就算成功。
    wait_for(
        || h.poll(),
        &mut host_seen,
        |e| *e == HostEvent::Established,
    );
    h.kick();
    ended(&new, &mut current).unwrap();
    drop(h);
    let _ = std::fs::remove_dir_all(host_dir);
    let _ = std::fs::remove_dir_all(ctrl_dir);
}

#[test]
fn monitors_reconnect_selects_the_second_screen_and_rejects_a_missing_target() {
    let dir = temp_dir("monitor-host");
    let viewer_dir = temp_dir("monitor-controller");
    std::fs::write(dir.join(monitors::TEST_FILE), "").unwrap();
    let (host, port, _) = host(&dir, "secret-pw", None);
    let connect = |monitor| {
        start_view_in_mode(
            Purpose::PICTURE,
            local(port, None),
            "secret-pw",
            viewer_dir.clone(),
            RelayPolicy::Auto,
            counter().0,
            ViewMode::default(),
            monitor,
        )
    };
    let first = connect(None);
    let wait = |v: &ViewHandle| {
        let deadline = Instant::now() + WAIT;
        while v.frames().frames() == 0 {
            assert!(Instant::now() < deadline, "{:?}", v.poll());
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&first);
    let (selected, available) = first.monitors();
    assert_eq!(selected, available.first().copied());
    assert_eq!(available.len(), 2);
    let second = available.last().copied();
    first.stop();
    let next = connect(second);
    wait(&next);
    assert_eq!(next.monitors().0, second);
    assert!(matches!(next.frames().size(), [640, 480] | [320, 240]));
    // 新屏尚未点击，旧窗口可能还拥有键盘焦点。无定位点击和键盘都不能透传。
    let before = host.tap().count();
    assert!(next.send(InputEvent::Key {
        code: 4,
        down: true
    }));
    assert!(next.send(InputEvent::MouseButton {
        button: 0,
        down: true
    }));
    let point = InputEvent::MouseMove { x: 10, y: 30 };
    assert!(next.send(point.clone()));
    let deadline = Instant::now() + WAIT;
    while host.tap().last() != Some(point.clone()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.tap().count(), before + 1);
    assert!(next.send(InputEvent::MouseButton {
        button: 0,
        down: true
    }));
    assert!(next.send(InputEvent::MouseButton {
        button: 0,
        down: false
    }));
    let key = InputEvent::Key {
        code: 5,
        down: true,
    };
    assert!(next.send(key.clone()));
    while host.tap().last() != Some(key.clone()) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::remove_file(dir.join(monitors::TEST_FILE)).unwrap();
    let _ = ended(&next, &mut Log::new());
    let missing = connect(second);
    assert!(ended(&missing, &mut Log::new()).is_err());
    assert_eq!(missing.frames().frames(), 0);
    host.stop();
}

#[test]
fn reconnect_discards_old_frame_without_consuming_new_first_frame() {
    let slot = FrameSlot::default();
    slot.begin_connection("");
    slot.put(Picture::Rgb(Arc::new(Screen::new(2, 1, 0))));
    slot.begin_connection("");
    assert!(slot.take_for(2).is_none());
    assert_eq!(slot.size(), [0, 0]);
    slot.put(Picture::Rgb(Arc::new(Screen::new(3, 2, 0))));
    // 重绘和收事件之间换过连接，老窗口不能拿走新连接的首帧。
    assert!(slot.take_for(1).is_none());
    assert_eq!(slot.take_and_fps(1).1, 0);
    slot.submitted(1);
    let (frame, received, selected) = slot.take_and_fps(2);
    assert!(selected
        .unwrap()
        .summary(2, Instant::now())
        .contains("选用第 1 幅"));
    assert!(slot.take_and_fps(2).2.is_none());
    assert_eq!(received, 1);
    assert_eq!(frame.unwrap().size(), (3, 2));
    assert!(slot.take_for(2).is_none());
    assert_eq!(slot.frames(), 2);
    slot.submitted(2);
    slot.put(Picture::Rgb(Arc::new(Screen::new(3, 2, 0))));
    let (frame, _, selection) = slot.take_and_fps(2);
    assert!(frame.is_some());
    assert!(selection.is_none());
}

/// 真实回环：连续请求只关心最后的选择。换路径创建新会话时须重发，随后可以取消。
#[test]
fn viewer_fps_reapplies_after_switch_and_clears_on_adaptive() {
    let (server_dir, host_dir, ctrl_dir) =
        (temp_dir("s-fps"), temp_dir("h-fps"), temp_dir("c-fps"));
    let server = TestServer::start(&server_dir);
    let (h, _, v, mut seen) = relay_session(&server, &host_dir, &ctrl_dir);
    let reported = |seen: &mut Log<ViewEvent>, request: ViewFps| {
        wait_for(
            || v.poll(),
            seen,
            |e| {
                matches!(e, ViewEvent::Quality(q) if q.host.as_ref().is_some_and(|stats| {
                    stats.view_fps.is_some_and(|status| status.host_cap == 60 && status.request == request)
                        && u32::from(stats.fps_cap) <= request.cap().unwrap_or(60).min(60)
                }))
            },
        );
    };
    reported(&mut seen, ViewFps::Adaptive);
    assert!(v.frames().supports_view_fps());
    assert!(v.frames().supports_view_limit());
    assert_eq!(v.view_fps(), ViewFps::Adaptive);
    for request in [ViewFps::Fps30, ViewFps::Fps60, ViewFps::Fps30] {
        v.set_view_fps(request);
    }
    reported(&mut seen, ViewFps::Fps30);
    v.switch_path(Route::Direct);
    wait_for(|| v.poll(), &mut seen, connected_on(Route::Direct));
    reported(&mut seen, ViewFps::Fps30);
    assert_eq!(v.view_fps(), ViewFps::Fps30);
    v.set_view_fps(ViewFps::Adaptive);
    assert_eq!(v.view_fps(), ViewFps::Adaptive);
    reported(&mut seen, ViewFps::Adaptive);
    drop(v);
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// 真实回环：先收到支持公告，再连续换档。改走直连后重发，并能恢复本机自动策略。
#[test]
fn viewer_picture_survives_a_route_switch_and_can_be_cancelled() {
    use peerdesk_core::policy::{Quality, UsageMode};
    let (server_dir, host_dir, ctrl_dir) = (
        temp_dir("s-picture"),
        temp_dir("h-picture"),
        temp_dir("c-picture"),
    );
    let server = TestServer::start(&server_dir);
    let (h, _, v, mut seen) = relay_session(&server, &host_dir, &ctrl_dir);
    let reported = |seen: &mut Log<ViewEvent>, request: ViewPicture, cap: u32, rate: u16| {
        wait_for(
            || v.poll(),
            seen,
            |e| {
                matches!(e, ViewEvent::Quality(q) if q.host.as_ref().is_some_and(|stats| {
                    stats.view_picture.is_some_and(|status| {
                        status.request == request && status.effective == request && status.max_bps == cap
                    }) && stats.view_fps.is_some_and(|status| status.host_cap == rate)
                        && stats.fps_cap <= rate
                }))
            },
        );
    };
    reported(&mut seen, ViewPicture::default(), 30_000_000, 60);
    let lower = ViewPicture {
        quality: Quality::Smooth,
        mode: UsageMode::Design,
    };
    v.set_view_picture(ViewPicture {
        quality: Quality::Hd,
        ..lower
    });
    v.set_view_picture(lower);
    reported(&mut seen, lower, 4_000_000, 30);
    v.switch_path(Route::Direct);
    wait_for(|| v.poll(), &mut seen, connected_on(Route::Direct));
    reported(&mut seen, lower, 4_000_000, 30);
    assert_eq!(v.view_picture(), lower);
    v.set_view_picture(ViewPicture::default());
    assert_eq!(v.view_picture(), ViewPicture::default());
    reported(&mut seen, ViewPicture::default(), 30_000_000, 60);
    drop(v);
    drop(h);
    drop(server);
    for dir in [server_dir, host_dir, ctrl_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[test]
fn host_view_only_is_not_a_controller_pause_and_cannot_be_resumed() {
    let dir = temp_dir("host-view-only");
    crate::gui::host_view_only::save(&dir, true).unwrap();
    let (h, port, mut events) = host(&dir, "secret-pw", None);
    let v = start_view(
        local(port, None),
        "secret-pw",
        temp_dir("restricted-viewer"),
        counter().0,
    );
    let mut seen = Log::new();
    wait_for(|| v.poll(), &mut seen, |e| matches!(e, ViewEvent::Peer(..)));
    let deadline = Instant::now() + WAIT;
    while v.frames().frames() == 0 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(v.host_view_only() && v.view_only());
    assert!(!v.mode.view_only(), "本地暂停开关保持独立");
    v.toggle_view_only();
    assert!(v.view_only());
    assert!(!v.send(InputEvent::Key {
        code: 4,
        down: true
    }));
    assert!(v.files_link().is_none());
    assert_eq!(h.tap().count(), 0);
    h.stop_for_permission_change();
    wait_for(
        || h.poll(),
        &mut events,
        |e| matches!(e, HostEvent::Stopped(None)),
    );
    v.stop();
}

/// 两个端点只绑定回环。保留双方 Node 到用例结束，避免连接跟着端点提前关闭。
async fn loopback_links(
    identity: &Identity,
    viewer_id: &Identity,
    policy: &Policy,
) -> (Node, Node, peerdesk_net::Link, peerdesk_net::Link) {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let host = Node::bind(addr, identity, policy).unwrap();
    let viewer = Node::bind(addr, viewer_id, policy).unwrap();
    let pin = identity.fingerprint();
    let (ctrl, server) = tokio::time::timeout(WAIT, async {
        tokio::join!(
            viewer.connect(host.local_addr().unwrap(), Some(&pin)),
            host.accept()
        )
    })
    .await
    .unwrap();
    (host, viewer, server.unwrap().unwrap(), ctrl.unwrap())
}

#[tokio::test]
async fn losing_a_monitor_releases_input_and_the_old_binding_cannot_reopen() {
    let dir = temp_dir("binding-loss");
    let marker = dir.join(monitors::TEST_FILE);
    std::fs::write(&marker, b"").unwrap();
    let (_host, _viewer, link, _ctrl) = loopback_links(
        &Identity::generate().unwrap(),
        &Identity::generate().unwrap(),
        &Policy::recommended(),
    )
    .await;
    let display = monitors::inventory(&dir).pop().unwrap();
    let binding = Arc::new(monitors::Binding::new(display, &dir, Arc::new(link)));
    let tap = Arc::new(Tap::default());
    let (_source, mut input) = binding.open(30, Arc::clone(&tap), false).unwrap();
    input.inject(&InputEvent::MouseRelative { dx: 7, dy: -5 });
    assert_eq!(tap.count(), 0, "相对移动不可越过选定屏幕");
    let key = InputEvent::Key {
        code: 4,
        down: true,
    };
    input.inject(&key);
    assert_eq!(tap.last(), Some(key.clone()));
    std::fs::remove_file(&marker).unwrap();
    input.inject(&InputEvent::Text("blocked".into()));
    assert_eq!(tap.last(), Some(InputEvent::ReleaseAll));
    std::fs::write(&marker, b"").unwrap();
    input.inject(&key);
    assert_eq!(tap.count(), 2, "失效后的旧输入不可随显示器重现而恢复");
    assert!(!binding.check());
    assert!(binding.open(30, Arc::clone(&tap), false).is_err());
    input.inject(&InputEvent::Key {
        code: 4,
        down: false,
    });
    assert_eq!(tap.count(), 3, "抬键始终允许");
    std::fs::remove_dir_all(dir).unwrap();
}

fn serving_fixture<'a>(
    id: &'a Identity,
    policy: &'a Policy,
    dir: &Path,
) -> (Serving<'a>, Receiver<HostEvent>) {
    let (tx, rx) = mpsc::channel();
    let serving = Serving {
        identity: id,
        policy,
        data_dir: dir.to_path_buf(),
        fps: 30,
        shared: Arc::new(HostShared {
            view_only: true,
            changing_permissions: AtomicBool::new(false),
            next: Mutex::new(NextSession {
                auth: Auth::Password("test".into()),
                frame_rate: HostFrameRate::default(),
                picture: HostPicture::default(),
            }),
            kicked: AtomicBool::new(false),
            tap: Arc::default(),
        }),
        ev: Emitter {
            tx,
            repaint: counter().0,
        },
        limiter: Arc::default(),
        table: Arc::default(),
        running: tokio::task::JoinSet::new(),
        visit_start: None,
        ids: Default::default(),
    };
    (serving, rx)
}

#[tokio::test]
async fn aborted_host_connection_releases_its_slot_and_only_reports_its_own_failure() {
    let dir = temp_dir("aborted-connection");
    crate::sessionlog::set_enabled(&dir, false).unwrap();
    let policy = Policy::recommended();
    let id = Identity::generate().unwrap();
    let (_host, _viewer, link, _ctrl) =
        loopback_links(&id, &Identity::generate().unwrap(), &policy).await;
    let (mut serving, rx) = serving_fixture(&id, &policy, &dir);
    assert!(serving.start(link).is_none());
    assert!(matches!(rx.try_recv(), Ok(HostEvent::Peer { .. })));
    assert!(!serving.idle());
    // 没有在本次访问里登记的任务结束，不能让正在等待握手的连接失去槽位。
    serving
        .running
        .spawn(async { (0, Served::Refused("过时的任务".into())) });
    let stale = serving.running.join_next_with_id().await.unwrap();
    serving.finished(stale);
    assert!(!serving.idle());
    assert!(rx.try_recv().is_err());
    serving.running.abort_all();
    let done = serving.running.join_next_with_id().await.unwrap();
    serving.finished(done);
    assert!(serving.idle());
    assert!(serving.table.lock().unwrap().links.is_empty());
    assert!(matches!(
        rx.try_recv(),
        Ok(HostEvent::SessionEnded(Err(NetError::Protocol(
            "服务连接的任务意外结束"
        ))))
    ));
    assert!(rx.try_recv().is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn multi_monitor_capture_failure_returns_to_listening_without_showing_a_frame() {
    let dir = temp_dir("selected-locked-host");
    let ctrl = temp_dir("selected-locked-controller");
    for path in [&dir, &ctrl] {
        crate::sessionlog::set_enabled(path, false).unwrap();
    }
    std::fs::write(dir.join(monitors::TEST_FILE), b"").unwrap();
    let (h, port, mut seen) = host(&dir, "secret-pw", None);
    let fixed = HostFrameRate::ALL
        .into_iter()
        .find(|r| r.resolve(60).0 == 30)
        .unwrap();
    h.set_frame_rate(fixed);
    std::fs::write(dir.join(crate::local::TEST_LOCK_FILE), b"").unwrap();
    let v = start_view(local(port, None), "secret-pw", ctrl.clone(), counter().0);
    let refused = wait_for(
        || h.poll(),
        &mut seen,
        |e| matches!(e, HostEvent::Refused(_)),
    );
    assert!(matches!(refused, HostEvent::Refused(why) if why.contains("屏幕已锁定")));
    assert!(!seen.all.contains(&HostEvent::Established));
    assert_eq!(v.frames().frames(), 0);
    assert_eq!(h.tap().count(), 0);
    v.stop();
    h.stop();
    wait_for(
        || h.poll(),
        &mut seen,
        |e| matches!(e, HostEvent::Stopped(_)),
    );
    let _ = ended(&v, &mut Log::new());
    for path in [dir, ctrl] {
        let _ = std::fs::remove_dir_all(path);
    }
}

fn controller_options(
    session: SessionConfig,
    clipboard: Option<ClipboardHandle>,
) -> controller::ControllerOptions {
    controller::ControllerOptions {
        session,
        deadline_us: 200_000,
        clipboard,
        decoder: None,
        record: None,
        duration: None,
        on_established: None,
        on_link: None,
        view: None,
        on_quality: None,
        audio: None,
    }
}

/// 用回环协议取得真正的按需文件和进度对象，不打开系统剪贴板。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_view_rejects_late_file_offers_writes_and_progress() {
    use peerdesk_core::clipboard::Clip;
    use peerdesk_core::proto::Caps;
    use peerdesk_net::clipsync::{Copied, FileOffer, SystemClipboard};
    use peerdesk_net::demo::{CountSink, DemoDesktop};
    use tokio::sync::Notify;

    #[derive(Default)]
    struct Board {
        version: AtomicU64,
        baseline: Notify,
        paths: Mutex<Vec<PathBuf>>,
        offer: Mutex<Option<FileOffer>>,
        published: Notify,
        notes: Mutex<Vec<ClipNote>>,
        writes: AtomicUsize,
    }

    impl SystemClipboard for Board {
        fn change_count(&self) -> u64 {
            let version = self.version.load(Ordering::Acquire);
            self.baseline.notify_one();
            version
        }

        fn file_paths(&self) -> Vec<PathBuf> {
            self.paths.lock().unwrap().clone()
        }

        fn read(&self) -> Option<Copied> {
            None
        }

        fn write(&self, _: &Clip) -> Result<u64, String> {
            Err("虚拟文件不应直接写入剪贴板".into())
        }

        fn publish(&self, offer: FileOffer) -> Result<(), String> {
            *self.offer.lock().unwrap() = Some(offer);
            self.version.fetch_add(1, Ordering::Release);
            self.published.notify_one();
            Ok(())
        }

        fn materialize(&self, clip: &Clip, dir: &Path) -> Result<Vec<PathBuf>, String> {
            self.writes.fetch_add(1, Ordering::Relaxed);
            peerdesk_platform::clipboard::unpack_to(&clip.data, dir)
        }

        fn note(&self, note: ClipNote) {
            self.notes.lock().unwrap().push(note);
        }
    }

    let dir = temp_dir("guarded-paste");
    let file = dir.join("progress.bin");
    let bytes = vec![41; 2 * 1024 * 1024];
    std::fs::write(&file, &bytes).unwrap();
    let source = Arc::new(Board::default());
    let local = Arc::new(Board::default());
    let mode = ViewMode::default();
    let guarded = view_clipboard::guarded(ClipboardHandle(local.clone()), mode.clone());
    let policy = Policy::recommended();
    let server_id = Identity::generate().unwrap();
    let client_id = Identity::generate().unwrap();
    let (_host, _viewer, server, client) = loopback_links(&server_id, &client_id, &policy).await;
    let config = |id: &Identity| {
        let mut cfg = session(id, &policy, Auth::Password("test-paste".into()));
        cfg.caps = Caps::TRANSPORT_CC
            .with(Caps::CLIPBOARD)
            .with(Caps::CLIPBOARD_FILES)
            .with(Caps::CLIPBOARD_PULL);
        cfg
    };
    let mut opts = HostOptions::new(config(&server_id), 30, dir.clone());
    opts.clipboard = Some(ClipboardHandle(source.clone()));
    let host_task = tokio::spawn(host::serve(
        server,
        opts,
        Box::new(DemoDesktop::new(320, 180, 1)),
        host_input(Arc::default(), 0, true).unwrap(),
    ));
    let (_tx, rx) = tokio::sync::mpsc::channel(4);
    let viewer_task = tokio::spawn(controller::run(
        client,
        controller_options(config(&client_id), Some(guarded.clone())),
        Box::new(CountSink::new()),
        rx,
        None,
    ));
    // 等两端都已记录启动时的版本，不用延时猜测握手进度。
    let (offer, paths) = tokio::time::timeout(WAIT, async {
        source.baseline.notified().await;
        local.baseline.notified().await;
        source.paths.lock().unwrap().push(file);
        source.version.fetch_add(1, Ordering::Release);
        local.published.notified().await;
        let offer = local.offer.lock().unwrap().take().unwrap();
        assert_eq!(offer.count(), 1);
        assert_eq!(local.writes.load(Ordering::Relaxed), 0);
        let pending = offer.clone();
        let paths = tokio::task::spawn_blocking(move || pending.fetch())
            .await
            .unwrap()
            .unwrap();
        (offer, paths)
    })
    .await
    .unwrap();
    viewer_task.abort();
    host_task.abort();
    let _ = tokio::join!(viewer_task, host_task);
    let [pasted] = paths.as_slice() else {
        panic!("应只收到一个文件")
    };
    assert_eq!(std::fs::read(pasted).unwrap(), bytes);
    assert_eq!(local.writes.load(Ordering::Relaxed), 1);
    let note = local.notes.lock().unwrap().pop().unwrap();
    assert_eq!(
        ViewEvent::from(viewer::ViewEvent::Clipboard(note.clone())),
        ViewEvent::Clipboard(note.clone())
    );
    let ClipNote::Transfer(task) = note else {
        panic!("应报告文件进度")
    };
    assert_eq!(task.result(), Some(Ok(())));
    assert!(!task.cancelled());

    // 模拟已经排队的回调在暂停后才到达。既不可再落盘，也不可弹窗或登记文件。
    mode.toggle(|| {});
    let clip = &guarded.0;
    let paused = clip.change_count();
    local.version.fetch_add(1, Ordering::Release);
    assert_eq!(clip.change_count(), paused);
    assert!(clip.publish(offer.clone()).is_err());
    assert!(clip.materialize(&Clip::text("late"), &dir).is_err());
    // 已经交付的文件不可追溯撤销，迟到的另一项未完成任务必须立即取消。
    clip.note(ClipNote::Transfer(task.clone()));
    assert_eq!(task.result(), Some(Ok(())));
    assert!(!task.cancelled());
    let pending = peerdesk_net::clipsync::FileTransfer::inline(vec!["late".into()], 8);
    clip.note(ClipNote::Transfer(pending.clone()));
    assert!(pending.cancelled());
    assert!(local.notes.lock().unwrap().is_empty());
    assert_eq!(local.writes.load(Ordering::Relaxed), 1);
    mode.toggle(|| {});
    assert!(clip.publish(offer).is_err());
    assert!(local.offer.lock().unwrap().is_none());
    assert_ne!(clip.change_count(), paused);
    std::fs::remove_file(pasted).unwrap();
    std::fs::remove_dir(pasted.parent().unwrap()).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn multi_monitor_reconnect_refuses_to_take_input_before_the_old_session_releases() {
    let dir = temp_dir("pending-release");
    std::fs::write(dir.join(monitors::TEST_FILE), b"").unwrap();
    let policy = Policy::recommended();
    let server_id = Identity::generate().unwrap();
    let client_id = Identity::generate().unwrap();
    let (_old_host, _old_viewer, old, old_peer) =
        loopback_links(&server_id, &client_id, &policy).await;
    let (_host, _viewer, new, new_peer) = loopback_links(&server_id, &client_id, &policy).await;
    let (mut serving, events) = serving_fixture(&server_id, &policy, &dir);
    // 保持发送端存活且不发送释放信号，模拟旧采集已经断网但键鼠尚未放开。
    let (_release, pending) = watch::channel(false);
    {
        let mut table = serving.table.lock().unwrap();
        let Arrive::First(id) = table.slots.arrive(*old.peer_fingerprint()) else {
            panic!("旧连接应先独占画面")
        };
        assert!(table.slots.claim(id, Slot::Picture).is_empty());
        table.links.push((id, Arc::new(old), pending));
    }
    let (_input, rx) = tokio::sync::mpsc::channel(4);
    let config = session(&client_id, &policy, Auth::Password("test".into()));
    let started = tokio::time::Instant::now();
    assert!(serving.start(new).is_none());
    let (joined, outcome, _) = tokio::time::timeout(WAIT, async {
        tokio::join!(
            serving.running.join_next_with_id(),
            controller::run(
                new_peer,
                controller_options(config, None),
                Box::new(peerdesk_net::demo::CountSink::new()),
                rx,
                None,
            ),
            old_peer.closed(),
        )
    })
    .await
    .unwrap();
    assert!(started.elapsed() >= RELEASE_WAIT);
    assert!(outcome.is_err());
    let result = joined.unwrap();
    assert!(matches!(&result, Ok((_, (_, Served::Refused(why)))) if why.contains("还未释放键鼠")));
    serving.finished(result);
    assert!(!serving.idle());
    assert!(events.try_recv().is_err(), "仍在收尾时不应报告空闲或已连接");
    assert_eq!(serving.shared.tap.count(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_picture_handoff_requires_explicit_release_from_every_old_connection() {
    let (released, first) = watch::channel(false);
    released.send(true).unwrap();
    drop(released);
    let (pending, second) = watch::channel(false);
    // 任务异常结束而未通知，或仍有更早的画面在收尾，都不能视为释放。
    let now = tokio::time::Instant::now();
    assert!(!wait_for_release(vec![first.clone(), second.clone()], now).await);
    drop(pending);
    assert!(!wait_for_release(vec![second], now).await);
    assert!(wait_for_release(vec![first], now).await);
    assert!(wait_for_release(Vec::new(), now).await);
}

#[test]
fn unverified_connection_cannot_inherit_a_previous_screen_request() {
    let v = ViewHandle::offline_viewer();
    v.frames().begin_connection("");
    v.set_view_fps(ViewFps::Fps144);
    v.set_view_picture(ViewPicture::from_code(0xf212).unwrap());
    v.set_view((1280, 720));
    v.frames().begin_connection("");
    assert_eq!(v.view_fps(), ViewFps::Adaptive);
    assert_eq!(v.view_picture(), ViewPicture::default());
    assert_eq!(*v.frames().display.size.borrow(), (0, 0));
}

#[test]
fn stale_popup_cannot_change_settings_after_a_peer_switch() {
    let view = ViewHandle::offline_viewer();
    let slot = view.frames();
    let a = "ab".repeat(32);
    slot.begin_connection(&a);
    assert!(view.edit_display(1, |v| {
        v.set_view_fps(ViewFps::Fps144);
        v.set_view_picture(ViewPicture::from_code(0xf214).unwrap());
        v.set_view((1280, 720));
    }));
    slot.begin_connection(&a);
    assert_eq!(view.view_fps(), ViewFps::Fps144);
    assert_eq!(view.view_picture().code(), 0xf214);
    assert_eq!(*slot.display.size.borrow(), (1280, 720));
    slot.begin_connection(&"cd".repeat(32));
    assert!(!view.edit_display(2, |v| v.set_view_fps(ViewFps::Fps240)));
    assert_eq!(view.view_fps(), ViewFps::Adaptive);
    assert_eq!(view.view_picture(), ViewPicture::default());
    assert_eq!(*slot.display.size.borrow(), (0, 0));
}
