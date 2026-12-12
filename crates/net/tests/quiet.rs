//! 终端、文件管理单独开：不拉画面（真实的 QUIC 连接，本机回环）。
//!
//! 控制端在握手里说“这次只要终端”或“只要文件”，被控端就不开屏幕采集、编码、声音、剪贴板，
//! 不发视频数据报，不收键鼠输入，只服务对应的流。老版本两个方向都照常互通。
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Frame;
use peerdesk_core::input::{InputEvent, InputSender};
use peerdesk_core::proto::{Caps, Channel, Control, Purpose};
use peerdesk_core::session::{Session, SessionConfig, State};
use peerdesk_core::trace::{TraceId, Tracer};
use peerdesk_net::browse;
use peerdesk_net::controller::{self, EstablishedHook, LinkHook, QuietOptions, QuietReport};
use peerdesk_net::files::Progress;
use peerdesk_net::host::{self, Admission, HostOptions, HostReport, InputSink, ScreenSource};
use peerdesk_net::stream::{read_control, read_kind, write_control, StreamKind};
use peerdesk_net::{Identity, Link, NetError, Node};
use tokio::sync::mpsc;

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-quiet-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 能力：终端、文件管理，加上画面会话要的到达报告。
fn caps() -> Caps {
    Caps::H264
        .with(Caps::TRANSPORT_CC)
        .with(Caps::FILE_BROWSE)
        .with(Caps::TERMINAL)
}

fn config(id: &Identity) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: caps(),
        policy: Policy::recommended(),
        auth: Auth::Open,
        binding: Vec::new(),
    }
}

/// 数被控端的屏幕来源被问了多少次的假来源：只要被问过一次，就说明采集在跑。
/// `inner` 有值时画面照它来（画面会话的测试要真的出画面），没有值就是“没有画面”。
#[derive(Clone, Default)]
struct Counting(
    Arc<AtomicU64>,
    Arc<Mutex<Option<peerdesk_net::demo::DemoDesktop>>>,
);

impl ScreenSource for Counting {
    fn frame(&mut self) -> Option<Frame> {
        self.0.fetch_add(1, Ordering::SeqCst);
        self.1
            .lock()
            .unwrap()
            .as_mut()
            .and_then(ScreenSource::frame)
    }
    fn native_size(&self) -> Option<(u16, u16)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
    fn set_target_size(&mut self, _: (u16, u16)) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn change_seq(&self) -> Option<u64> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
    fn stats_line(&mut self) -> Option<String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        None
    }
    fn on_new_frame(&mut self, _: Arc<dyn Fn() + Send + Sync>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<InputEvent>>>);

impl InputSink for Recorder {
    fn inject(&mut self, event: &InputEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

struct Rig {
    host_id: Identity,
    ctrl_id: Identity,
    host_link: Link,
    ctrl_link: Link,
    _nodes: (Node, Node),
}

async fn rig() -> Rig {
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any(), &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any(), &ctrl_id, &policy).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    Rig {
        host_id,
        ctrl_id,
        host_link: h.unwrap().unwrap(),
        ctrl_link: c.unwrap(),
        _nodes: (host_node, ctrl_node),
    }
}

/// 一个跑着的不要画面的会话：控制端的连接（给终端、文件管理用）和两端的结果。
struct Quiet {
    link: Arc<Link>,
    ctrl: tokio::task::JoinHandle<Result<QuietReport, NetError>>,
    host: tokio::task::JoinHandle<Result<HostReport, NetError>>,
    source: Counting,
    input: Recorder,
    established: Arc<Mutex<Option<Caps>>>,
}

impl Quiet {
    /// 控制端关连接，两端结束，取回两端的报告。
    async fn finish(self) -> (QuietReport, HostReport) {
        self.link.close("test done");
        let ctrl = tokio::time::timeout(Duration::from_secs(10), self.ctrl)
            .await
            .expect("控制端没有结束")
            .unwrap()
            .unwrap();
        let host = tokio::time::timeout(Duration::from_secs(10), self.host)
            .await
            .expect("被控端没有结束")
            .unwrap()
            .unwrap();
        (ctrl, host)
    }
}

async fn start(purpose: Purpose, mut opts: impl FnMut(&mut HostOptions)) -> Quiet {
    let rig = rig().await;
    let dst = temp_dir(&format!("recv-{}", purpose.0));
    let mut host_opts = HostOptions::new(config(&rig.host_id), 30, dst);
    host_opts.permissions.terminal = true;
    if purpose == Purpose::SINGLE_FILE {
        host_opts.trusted.push(rig.ctrl_id.fingerprint());
    }
    opts(&mut host_opts);
    let source = Counting::default();
    let input = Recorder::default();
    let host = tokio::spawn(host::serve(
        rig.host_link,
        host_opts,
        Box::new(source.clone()),
        Box::new(input.clone()),
    ));
    let (tx, mut rx) = mpsc::unbounded_channel();
    let established = Arc::new(Mutex::new(None));
    let seen = Arc::clone(&established);
    let ctrl = tokio::spawn(controller::run_quiet(
        rig.ctrl_link,
        QuietOptions {
            session: config(&rig.ctrl_id),
            purpose,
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
    Quiet {
        link,
        ctrl,
        host,
        source,
        input,
        established,
    }
}

#[cfg(unix)]
mod terminal {
    use super::*;
    use peerdesk_net::term::{self, TermConfig, TermEvent, TermHost};
    use peerdesk_term::proto::{CellSize, Theme};
    use peerdesk_term::shell::{shell_spec, HostOs};

    fn install_host() {
        let env: Vec<(String, String)> = std::env::vars().collect();
        let mut shell = shell_spec("/bin/sh", &env, HostOs::current());
        shell.args.clear();
        shell.env.push(("PS1".into(), "$ ".into()));
        let host = TermHost::new(TermConfig {
            shell: Some(shell),
            ..TermConfig::default()
        });
        host.set_enabled(true);
        term::install(host);
    }

    async fn open(link: &Link) -> Result<term::TermSession, NetError> {
        term::open(
            link,
            100,
            30,
            CellSize {
                width: 9,
                height: 18,
            },
            Theme::default(),
        )
        .await
    }

    async fn until(session: &mut term::TermSession, needle: &str) {
        let mut text = Vec::new();
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !String::from_utf8_lossy(&text).contains(needle) {
            let left = end.saturating_duration_since(std::time::Instant::now());
            match tokio::time::timeout(left, session.events.recv()).await {
                Ok(Some(TermEvent::Output { at, bytes })) => {
                    text.extend(&bytes);
                    session.input.ack(at + u64::try_from(bytes.len()).unwrap());
                }
                Ok(Some(TermEvent::Snapshot { at, bytes, .. })) => {
                    text.extend(&bytes);
                    session.input.ack(at);
                }
                Ok(Some(_)) => {}
                other => panic!(
                    "等不到 {needle:?}（{other:?}），收到 {:?}",
                    String::from_utf8_lossy(&text)
                ),
            }
        }
    }

    /// 只要终端：被控端的屏幕来源一次都没被问过，没有视频数据报，输入被丢弃，终端照常用。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_terminal_only_session_has_no_picture_and_no_input_but_the_terminal_works() {
        install_host();
        let q = start(Purpose::TERMINAL, |_| {}).await;
        // 终端能用：回显、算术展开（输入和输出的字面不同，不会把回显当成输出）
        let mut session = open(&q.link).await.unwrap();
        session.input.input(b"echo quiet-$((6*7))\r");
        until(&mut session, "quiet-42").await;
        // 控制端偷偷发键鼠输入：被控端丢弃，不注入
        let mut sender = InputSender::new();
        sender.push(InputEvent::MouseMove { x: 10, y: 10 });
        sender.push(InputEvent::Key {
            code: 4,
            down: true,
        });
        let packet = sender.packet().unwrap().unwrap();
        q.link.send(Channel::Input, &packet).unwrap();
        // 留够时间：屏幕来源如果要被问，早就被问了（画面会话里第一个节拍就问）
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(q.source.0.load(Ordering::SeqCst), 0, "被控端不该碰屏幕来源");
        let caps = q.established.lock().unwrap().expect("握手完成");
        assert!(caps.has(Caps::TERMINAL));
        let (source, input) = (q.source.clone(), q.input.clone());
        let (ctrl, host) = q.finish().await;
        assert_eq!(source.0.load(Ordering::SeqCst), 0);
        assert!(ctrl.honored, "被控端认下了用途");
        assert_eq!(ctrl.video_dropped, 0, "一个视频数据报都不该发");
        assert_eq!((host.frames_sent, host.video_bytes), (0, 0));
        assert_eq!(host.input_events, 0);
        assert!(host.input_denied >= 2, "输入被数了但没有注入：{host:?}");
        assert!(input.0.lock().unwrap().is_empty(), "输入不能注入");
        assert_eq!(host.profile, "无画面");
    }

    /// 只要终端的会话不服务文件：最小权限，只给这次要的。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_terminal_only_session_refuses_files_and_browsing() {
        install_host();
        let q = start(Purpose::TERMINAL, |_| {}).await;
        let reply = browse::request(&q.link, &peerdesk_core::browse::Request::Places).await;
        assert!(
            reply.is_err() || matches!(reply, Ok(peerdesk_core::browse::Reply::Failed(_))),
            "{reply:?}"
        );
        let (_, host) = q.finish().await;
        assert_eq!(host.frames_sent, 0);
    }

    /// 只要文件的会话不开终端。
    #[tokio::test(flavor = "multi_thread")]
    async fn a_files_only_session_refuses_the_terminal() {
        install_host();
        let q = start(Purpose::FILES, |_| {}).await;
        // 终端流被拒（流被对端重置或回 Refused），不会起 shell
        let opened = open(&q.link).await;
        if let Ok(mut s) = opened {
            let got = tokio::time::timeout(Duration::from_secs(5), s.events.recv()).await;
            assert!(
                !matches!(got, Ok(Some(TermEvent::Opened { .. }))),
                "只要文件的会话不能开终端：{got:?}"
            );
        }
        let (_, host) = q.finish().await;
        assert_eq!(host.frames_sent, 0);
    }
}

/// 只要文件：浏览、上传、下载都能用，屏幕来源一次都没被问过。
#[tokio::test(flavor = "multi_thread")]
async fn a_files_only_session_browses_and_transfers_without_a_picture() {
    let q = start(Purpose::FILES, |_| {}).await;
    // 浏览：位置、列目录
    let places = browse::request(&q.link, &peerdesk_core::browse::Request::Places)
        .await
        .unwrap();
    assert!(matches!(places, peerdesk_core::browse::Reply::Places(ref p) if !p.is_empty()));
    let remote = temp_dir("remote-files");
    std::fs::write(remote.join("from-host.txt"), "被控端的文件").unwrap();
    let listing = browse::request(
        &q.link,
        &peerdesk_core::browse::Request::List {
            path: remote.display().to_string(),
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(&listing, peerdesk_core::browse::Reply::List { entries, .. }
            if entries.iter().any(|e| e.name == "from-host.txt")),
        "{listing:?}"
    );
    // 上传：到被控端的目录；内容多于一块
    let local = temp_dir("local-files");
    let big: Vec<u8> = (0..300_000u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    std::fs::write(local.join("up.bin"), &big).unwrap();
    let up = browse::upload(
        &q.link,
        &local,
        &["up.bin".to_owned()],
        &remote.display().to_string(),
        &Progress::default(),
    )
    .await
    .unwrap();
    assert!(!up.is_empty());
    assert_eq!(std::fs::read(remote.join("up.bin")).unwrap(), big);
    // 下载：把被控端的文件拿回来
    let back = temp_dir("download");
    let down = browse::download(
        &q.link,
        &remote.display().to_string(),
        &["from-host.txt".to_owned()],
        &back,
        &Progress::default(),
    )
    .await
    .unwrap();
    assert!(!down.is_empty());
    assert_eq!(
        std::fs::read_to_string(back.join("from-host.txt")).unwrap(),
        "被控端的文件"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    let source = q.source.clone();
    let (ctrl, host) = q.finish().await;
    assert_eq!(source.0.load(Ordering::SeqCst), 0, "被控端不该碰屏幕来源");
    assert!(ctrl.honored);
    assert_eq!(ctrl.video_dropped, 0);
    assert_eq!((host.frames_sent, host.video_bytes), (0, 0));
}

/// 文件权限关着：只要文件的会话里也照常拒绝（权限检查没有因为不要画面而放松）。
#[tokio::test(flavor = "multi_thread")]
async fn file_permission_still_applies_in_a_files_only_session() {
    let q = start(Purpose::FILES, |o| o.permissions.files = false).await;
    let reply = browse::request(&q.link, &peerdesk_core::browse::Request::Places)
        .await
        .unwrap();
    assert!(
        matches!(reply, peerdesk_core::browse::Reply::Failed(_)),
        "{reply:?}"
    );
    let (_, host) = q.finish().await;
    assert_eq!(host.frames_sent, 0);
}

/// 老控制端（没有用途字段）连新被控端：和今天一样出画面、收输入。
#[tokio::test(flavor = "multi_thread")]
async fn an_old_style_controller_still_gets_the_picture() {
    let rig = rig().await;
    let dst = temp_dir("recv-old");
    let source = Counting::default();
    *source.1.lock().unwrap() = Some(peerdesk_net::demo::DemoDesktop::new(320, 180, 1));
    let input = Recorder::default();
    let host = tokio::spawn(host::serve(
        rig.host_link,
        HostOptions::new(config(&rig.host_id), 30, dst),
        Box::new(source.clone()),
        Box::new(input.clone()),
    ));
    // controller::run 不设用途 = 老版本的 Hello（线上字节没有用途字段）
    let (tx, rx) = mpsc::channel(8);
    let ctrl = tokio::spawn(controller::run(
        rig.ctrl_link,
        controller::ControllerOptions {
            session: config(&rig.ctrl_id),
            deadline_us: 150_000,
            duration: Some(Duration::from_millis(1500)),
            clipboard: None,
            on_established: None,
            audio: None,
            on_quality: None,
            on_link: None,
            view: None,
            record: None,
            decoder: None,
        },
        Box::new(NullSink),
        rx,
        None,
    ));
    tx.send(InputEvent::MouseMove { x: 1, y: 2 }).await.unwrap();
    let _ = ctrl.await.unwrap().unwrap();
    let report = host.await.unwrap().unwrap();
    assert!(source.0.load(Ordering::SeqCst) > 0, "画面会话要采集");
    assert_eq!(report.input_denied, 0);
    assert!(!input.0.lock().unwrap().is_empty(), "画面会话照常注入输入");
}

struct NullSink;
impl controller::ScreenSink for NullSink {
    fn present(&mut self, _: &peerdesk_core::frame::Picture) {}
}

/// 屏幕打不开时：要画面的会话被拒绝并带着原因；不要画面的会话不受影响（本来就不碰屏幕）。
#[tokio::test(flavor = "multi_thread")]
async fn admission_refuses_picture_when_the_screen_cannot_open_but_not_quiet_sessions() {
    // 要画面：open 返回 Err，被控端关连接并带原因，控制端看到“对方拒绝了连接”
    let rig = rig().await;
    let dst = temp_dir("recv-refuse");
    let host = tokio::spawn(host::admit(
        rig.host_link,
        HostOptions::new(config(&rig.host_id), 30, dst),
        |purpose| {
            std::future::ready(if purpose.picture() {
                Err::<(), String>("锁屏中：屏幕打不开".into())
            } else {
                Ok(())
            })
        },
    ));
    let (_tx, rx) = mpsc::channel(1);
    let result = controller::run(
        rig.ctrl_link,
        controller::ControllerOptions {
            session: config(&rig.ctrl_id),
            deadline_us: 150_000,
            duration: Some(Duration::from_millis(300)),
            clipboard: None,
            on_established: None,
            audio: None,
            on_quality: None,
            on_link: None,
            view: None,
            record: None,
            decoder: None,
        },
        Box::new(NullSink),
        rx,
        None,
    )
    .await;
    let err = result.expect_err("要画面的会话该被拒绝").to_string();
    assert!(err.contains("锁屏中：屏幕打不开"), "{err}");
    assert!(matches!(
        host.await.unwrap().unwrap(),
        Admission::Refused(why) if why.contains("锁屏中")
    ));

    // 不要画面：同样的 open 函数，这次不被问到屏幕，会话照常建立
    let q = start(Purpose::FILES, |_| {}).await;
    assert!(q.established.lock().unwrap().is_some());
    let _ = q.finish().await;
}

/// 新控制端（只要文件）连老被控端：老被控端不认用途字段，照常发画面。
/// 控制端不开窗口、不解码、把画面丢掉，并且知道对方没认（`honored` 为假）。
#[tokio::test(flavor = "multi_thread")]
async fn a_new_controller_against_an_old_host_drops_the_video() {
    let rig = rig().await;
    let host_link = rig.host_link;
    let cfg = config(&rig.host_id);
    // 老被控端：读 Hello 时把用途字段当没有（老版本解码时忽略末尾的扩展字节），Accept 里没有用途；
    // 握手之后照常发画面
    let old_host = tokio::spawn(async move {
        let (mut send, mut recv) = host_link.accept_stream().await.unwrap();
        assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Control);
        let hello = read_control(&mut recv).await.unwrap();
        let Control::Hello {
            version,
            device_id,
            caps,
            region,
            suites,
            purpose,
        } = hello
        else {
            panic!("第一条不是 Hello")
        };
        assert_eq!(purpose, Purpose::FILES, "新控制端把用途发出来了");
        let as_old = Control::Hello {
            version,
            device_id,
            caps,
            region,
            suites,
            purpose: Purpose::PICTURE,
        };
        let mut tracer = Tracer::new(16);
        let mut session = Session::host(
            SessionConfig {
                binding: host_link.channel_binding().unwrap(),
                ..cfg
            },
            TraceId(1),
        );
        for reply in session
            .on_control(host_link.now(), &as_old, &mut tracer)
            .unwrap()
        {
            assert!(
                !matches!(&reply, Control::Accept { purpose, .. } if *purpose != Purpose::PICTURE),
                "老被控端不回显用途"
            );
            write_control(&mut send, &reply).await.unwrap();
        }
        assert!(matches!(session.state(), State::Established { .. }));
        // 画面照常来（内容不重要，控制端不该解码）
        for _ in 0..30 {
            let _ = host_link.send(Channel::Video, &[7u8; 200]);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // 等控制端结束
        while read_control(&mut recv).await.is_ok() {}
        host_link
    });
    let link_slot = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&link_slot);
    let ctrl = tokio::spawn(controller::run_quiet(
        rig.ctrl_link,
        QuietOptions {
            session: config(&rig.ctrl_id),
            purpose: Purpose::FILES,
            on_established: None,
            on_link: Some(LinkHook(Arc::new(move |link| {
                if let Some(link) = link {
                    *slot.lock().unwrap() = Some(link);
                }
            }))),
        },
    ));
    tokio::time::sleep(Duration::from_millis(600)).await;
    let link = link_slot.lock().unwrap().clone().expect("握手完成");
    link.close("test done");
    let report = tokio::time::timeout(Duration::from_secs(10), ctrl)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!report.honored, "老被控端没认用途");
    assert!(report.video_dropped > 0, "画面来了，被丢掉：{report:?}");
    let _ = old_host.await;
}

/// 被控端自己握手、自己决定怎么服务（桌面界面就是这样做的）；本机用户断开时带着 Bye 干净地结束。
#[tokio::test(flavor = "multi_thread")]
async fn the_host_can_hang_up_on_a_quiet_session_cleanly() {
    let rig = rig().await;
    let dst = temp_dir("recv-hangup");
    // 控制端握手完成后才“断开”，否则 Accept 还没送到就关连接，控制端看到的是握手失败而不是对方结束
    let (up_tx, up_rx) = tokio::sync::oneshot::channel::<()>();
    let up_tx = Mutex::new(Some(up_tx));
    let host = tokio::spawn(async move {
        let admitted = host::admit(
            rig.host_link,
            HostOptions::new(config(&rig.host_id), 30, dst),
            |_| std::future::ready(Ok::<(), String>(())),
        )
        .await
        .unwrap();
        let Admission::Accepted(accepted, ()) = admitted else {
            panic!("被拒绝了")
        };
        assert_eq!(accepted.purpose(), Purpose::FILES);
        assert!(format!("{accepted:?}").contains("Accepted"));
        accepted
            .serve_quiet_until(async {
                let _ = up_rx.await;
            })
            .await
            .unwrap()
    });
    let ctrl = controller::run_quiet(
        rig.ctrl_link,
        QuietOptions {
            session: config(&rig.ctrl_id),
            purpose: Purpose::FILES,
            on_established: Some(EstablishedHook(Arc::new(move |_, _| {
                if let Some(tx) = up_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }))),
            on_link: None,
        },
    )
    .await
    .unwrap();
    // 控制端看到的是对方结束了会话，不是网络错误。Bye 和连接关闭几乎同时到，先看到哪个都是干净的结束
    assert!(
        ctrl.end == peerdesk_net::reason::PEER_ENDED || ctrl.end.starts_with("closed by peer: bye"),
        "不是干净结束：{}",
        ctrl.end
    );
    assert!(ctrl.honored);
    let host = host.await.unwrap();
    assert_eq!(host.end, host::STOPPED_BY_HOST);
}

/// 被控端界面和日志里怎么称呼这次会话。
#[test]
fn purposes_have_names_for_the_host_ui() {
    use host::purpose_text;
    assert_eq!(purpose_text(Purpose::PICTURE), "远程控制");
    assert_eq!(purpose_text(Purpose::TERMINAL), "终端");
    assert_eq!(purpose_text(Purpose::FILES), "文件");
    assert_eq!(
        purpose_text(Purpose::TERMINAL.union(Purpose::FILES)),
        "终端和文件"
    );
    assert_eq!(
        purpose_text(Purpose::PICTURE.union(Purpose::TERMINAL)),
        "远程控制"
    );
}

/// 线上字节：默认用途的 Hello 和老版本逐字节相同（见 crates/core/tests/compat.rs）；这里只验证会话层把用途送到对端。
#[tokio::test(flavor = "multi_thread")]
async fn the_host_reports_what_the_peer_asked_for() {
    for purpose in [Purpose::TERMINAL, Purpose::FILES] {
        let q = start(purpose, |_| {}).await;
        let (ctrl, host) = q.finish().await;
        assert!(ctrl.honored, "{purpose:?}");
        assert_eq!(host.frames_sent, 0);
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn single_file_uses_password_and_files_permission_for_both_directions() {
    use peerdesk_net::single::{Direction, Transfer};
    let dir = std::env::current_dir()
        .unwrap()
        .canonicalize()
        .unwrap()
        .join(format!(".test-strict-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    std::fs::write(path("source"), b"data").unwrap();
    for (direction, allowed, password, limit, success) in [
        (Direction::Upload, false, "authorized", 4, false),
        (Direction::Download, false, "authorized", 4, false),
        (Direction::Download, true, "incorrect", 4, false),
        (Direction::Upload, true, "authorized", 3, false),
        (Direction::Download, true, "authorized", 3, false),
        (Direction::Upload, true, "authorized", 4, true),
        (Direction::Download, true, "authorized", 4, true),
    ] {
        let rig = rig().await;
        let mut host_cfg = config(&rig.host_id);
        host_cfg.auth = Auth::Password("authorized".into());
        let mut opts = HostOptions::new(host_cfg, 30, dir.clone());
        opts.permissions.files = allowed;
        let host = tokio::spawn(host::serve(
            rig.host_link,
            opts,
            Box::new(Counting::default()),
            Box::new(Recorder::default()),
        ));
        let mut ctrl = config(&rig.ctrl_id);
        ctrl.auth = Auth::Password(password.into());
        let job = Transfer::new(direction, path("source"), path("target"), limit).unwrap();
        let answer = job
            .run(rig.ctrl_link, rig.host_id.fingerprint(), ctrl)
            .await;
        assert_eq!(answer.is_ok(), success, "{answer:?}");
        if success {
            assert_eq!(answer.unwrap(), 4);
            assert_eq!(std::fs::read(path("target")).unwrap(), b"data");
            std::fs::remove_file(path("target")).unwrap();
        } else {
            assert!(!dir.join("target").exists());
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), host)
            .await
            .unwrap()
            .unwrap();
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn single_file_and_regular_browse_are_not_interchangeable() {
    use peerdesk_net::stream::write_kind;
    let strict = start(Purpose::SINGLE_FILE, |_| {}).await;
    assert!(
        browse::request(&strict.link, &peerdesk_core::browse::Request::Places)
            .await
            .is_err()
    );
    let (_, report) = strict.finish().await;
    assert_eq!(report.frames_sent, 0);
    let regular = start(Purpose::FILES, |_| {}).await;
    let (mut send, mut recv) = regular.link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Browse).await.unwrap();
    send.write_all(&[0xf1, 2, 0, 0, 0, 1, 0, 2, b'/', b'x'])
        .await
        .unwrap();
    send.finish().unwrap();
    assert!(recv.read_exact(&mut [0]).await.is_err());
    regular.finish().await;
}

fn hello_with(purpose: Purpose) -> Control {
    Control::Hello {
        version: peerdesk_core::proto::VERSION,
        device_id: 7,
        caps: Caps::ALL,
        region: String::new(),
        suites: vec![peerdesk_core::crypto::Suite::Aes256Gcm],
        purpose,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_view_only_rejects_tools_before_open_even_for_trusted_devices() {
    use peerdesk_net::stream::write_kind;
    for purpose in [
        Purpose::FILES,
        Purpose::TERMINAL,
        Purpose::SINGLE_FILE,
        Purpose::FILES.union(Purpose::PICTURE),
        Purpose::VIEW_ONLY,
        Purpose::SCROLL,
    ] {
        let rig = rig().await;
        let mut opts = HostOptions::new(config(&rig.host_id), 30, temp_dir("no-tools"));
        opts.view_only = true;
        opts.trusted.push(rig.ctrl_id.fingerprint());
        let host = tokio::spawn(host::admit(rig.host_link, opts, |_| async {
            Err::<(), _>(String::from("不应走到这里"))
        }));
        let (mut send, _recv) = rig.ctrl_link.open_stream().await.unwrap();
        write_kind(&mut send, StreamKind::Control).await.unwrap();
        write_control(&mut send, &hello_with(purpose))
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(5), host)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(matches!(result, Admission::Refused(why) if why.contains("仅允许观看")));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_view_only_keeps_picture_and_rejects_raw_input_and_side_streams() {
    use peerdesk_net::clipsync::{ClipboardHandle, MemClipboard};
    use peerdesk_net::stream::write_kind;
    let rig = rig().await;
    let dst = temp_dir("read-only");
    let mut opts = HostOptions::new(config(&rig.host_id), 30, dst.clone());
    opts.view_only = true;
    opts.session.caps = Caps::ALL;
    opts.permissions.terminal = true;
    opts.clipboard = Some(ClipboardHandle(Arc::new(MemClipboard::default())));
    let input = Recorder::default();
    let host = tokio::spawn(host::serve(
        rig.host_link,
        opts,
        Box::new(peerdesk_net::demo::DemoDesktop::new(320, 180, 1)),
        Box::new(input.clone()),
    ));
    // 模拟旧端或自行打开旁路的控制端，绕开控制端 UI，直接走 QUIC。
    let link = rig.ctrl_link;
    let (mut send, mut recv) = link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Control).await.unwrap();
    write_control(&mut send, &hello_with(Purpose::PICTURE))
        .await
        .unwrap();
    let Control::Accept { caps, purpose, .. } = read_control(&mut recv).await.unwrap() else {
        panic!("画面握手被拒绝")
    };
    assert_eq!(purpose, Purpose::VIEW_ONLY);
    for forbidden in [
        Caps::POWER,
        Caps::CLIPBOARD,
        Caps::CLIPBOARD_FILES,
        Caps::CLIPBOARD_PULL,
        Caps::AUDIO,
        Caps::TERMINAL,
        Caps::FILE_BROWSE,
        Caps::FILE_OPS,
        Caps::FILE_DIRS,
        Caps::INPUT_STAMP,
    ] {
        assert!(!caps.has(forbidden));
    }
    let mut sender = InputSender::new();
    sender.push(InputEvent::MouseMove { x: 100, y: 200 });
    sender.push(InputEvent::Key {
        code: 4,
        down: true,
    });
    link.send(Channel::Input, &sender.packet().unwrap().unwrap())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut ack, mut video) = (false, false);
        while !(ack && video) {
            let (header, _) = link.recv().await.unwrap();
            ack |= header.channel == Channel::Input;
            video |= header.channel == Channel::Video;
        }
        // 旁路流在读取种类后即关闭，不等待文件名、剪贴板或指令。
        for kind in [
            StreamKind::File,
            StreamKind::Browse,
            StreamKind::Terminal,
            StreamKind::Power,
            StreamKind::Clipboard,
            StreamKind::Audio,
        ] {
            let (mut tx, mut rx) = link.open_stream().await.unwrap();
            write_kind(&mut tx, kind).await.unwrap();
            assert!(
                !matches!(rx.read(&mut [0; 1]).await, Ok(Some(_))),
                "{kind:?}"
            );
        }
    })
    .await
    .unwrap();
    link.close("done");
    let report = tokio::time::timeout(Duration::from_secs(5), host)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(report.input_events, 0);
    assert_eq!(report.input_denied, 2);
    assert!(input.0.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(dst).unwrap().count(), 0);
}

#[tokio::test]
async fn scroll_one_needs_matching_approvals_and_input_permission() {
    use peerdesk_core::changes::Rect;
    use peerdesk_net::scroll::{self, Approval, Direction, Step};
    let step = Step::new((1280, 720), Rect::new(0, 1, 32, 8), Direction::Down).unwrap();
    let other = Step::new(step.size(), Rect::new(0, 1, 32, 8), Direction::Up).unwrap();
    for (allowed, requested, digest, stable, ok) in [
        (false, step, None, true, false),
        (true, other, None, true, false),
        (true, step, Some([7; 32]), true, false),
        (true, step, None, false, false),
        (true, step, Some([9; 32]), true, true),
    ] {
        let rig = rig().await;
        let mut cfg = config(&rig.host_id);
        cfg.auth = Auth::Password("authorized".into());
        let mut opts = HostOptions::new(cfg, 30, PathBuf::new());
        opts.permissions.input = allowed;
        let mut ctrl = config(&rig.ctrl_id);
        ctrl.auth = Auth::Password("authorized".into());
        let calls = std::cell::Cell::new(0);
        let grant = Approval::new(step, [9; 32], || {
            if stable {
                calls.set(calls.get() + 1);
            }
            stable
        });
        let (host, client) = tokio::join!(
            scroll::serve(rig.host_link, opts, rig.ctrl_id.fingerprint(), grant),
            scroll::request(
                rig.ctrl_link,
                ctrl,
                rig.host_id.fingerprint(),
                requested,
                digest
            )
        );
        assert_eq!(client.is_ok(), ok, "{client:?}");
        assert_eq!(host.is_ok(), ok, "{host:?}");
        assert_eq!(calls.get(), i32::from(ok));
    }
}

#[path = "quiet/scroll_approval.rs"]
mod scroll_approval;
