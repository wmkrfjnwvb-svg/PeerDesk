//! 手机端一次真实会话之后，诊断日志自动传到这次会话用的服务器，和被控端传的那份放在同一个日期目录里。
//! 真实的信令服务器、真实的按设备连接、真实的被控端会话；画面是合成的打字画面。
//!
//! 全局日志器每个进程只装一次，所以单独一个文件。
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Picture;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::record::{Record, Recording};
use peerdesk_core::screen::Workload;
use peerdesk_core::session::SessionConfig;
use peerdesk_core::sessionlog::Role;
use peerdesk_mobile::timing::{self, Phone};
use peerdesk_mobile::{upload, ScreenSink, Session, SinkFactory};
use peerdesk_net::demo::DemoDesktop;
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::rendezvous::{answer, register, Lookup, PathPolicy};
use peerdesk_net::sessionlog;
use peerdesk_net::viewer::ViewTarget;
use peerdesk_net::{Identity, Node};

struct Quiet;
impl InputSink for Quiet {
    fn inject(&mut self, _event: &InputEvent) {}
}

struct Counter(Arc<AtomicUsize>);
impl ScreenSink for Counter {
    fn present(&mut self, _picture: &Picture) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

const SECRET: &str = "s3cret-pw-9";

#[test]
fn a_phone_session_uploads_its_bundle_next_to_the_hosts() {
    let root = support::temp("server");
    let phone = support::temp("phone");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (server, signal) = support::server(&rt, &root);

    // 被控端：登记到同一台服务器，接一条按设备码来的连接
    let host_dir = support::temp("host");
    let id = Identity::load_or_create(&host_dir).unwrap();
    let node = rt.block_on(async {
        Arc::new(Node::bind(([127, 0, 0, 1], 0).into(), &id, &Policy::recommended()).unwrap())
    });
    let session = SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::ALL,
        policy: Policy::recommended(),
        auth: Auth::Password(SECRET.to_owned()),
        binding: Vec::new(),
    };
    let recv = host_dir.join("recv");
    rt.spawn(async move {
        let mut registration = register(&node, &server).await.unwrap();
        let mut shims = Vec::new();
        loop {
            tokio::select! {
                Some(incoming) = registration.incoming.recv() => {
                    shims.push(answer(&node, &incoming).await.unwrap());
                }
                Some(Ok(link)) = node.accept() => {
                    let desktop = DemoDesktop::new(1280, 720, 1)
                        .with_script(vec![(Workload::Typing, 100_000)]);
                    let options = HostOptions::new(session.clone(), 30, recv.clone());
                    drop(tokio::spawn(async move {
                        let _ = host::serve(link, options, Box::new(desktop), Box::new(Quiet)).await;
                    }));
                }
            }
        }
    });
    let deadline = Instant::now() + support::WAIT;
    while signal.online() == 0 {
        assert!(Instant::now() < deadline, "被控端没有登记上");
        std::thread::sleep(Duration::from_millis(10));
    }

    let started = SystemTime::now();
    let frames = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&frames);
    let sink: SinkFactory =
        Arc::new(move || -> Box<dyn ScreenSink> { Box::new(Counter(Arc::clone(&count))) });
    timing::describe(Phone {
        app: "0.1.0".into(),
        api: "34".into(),
        model: "Google Pixel 8".into(),
        network: "cellular".into(),
    });
    let view = Session::start(
        phone.clone(),
        ViewTarget::Device {
            server,
            device: Lookup::Device(id.fingerprint()),
            policy: PathPolicy::Auto,
            account: String::new(),
        },
        SECRET,
        sink,
        None,
    );
    view.set_view(1080, 608);
    // 跑满几秒，量一份有代表性的大小
    let until = Instant::now() + Duration::from_secs(11);
    let mut x = 0u16;
    while Instant::now() < until || frames.load(Ordering::Relaxed) < 10 {
        assert!(Instant::now() < deadline + support::WAIT, "没有画面");
        let _ = view.next_event(Duration::from_millis(50));
        // 界面的一次触摸：系统 3 毫秒前收到，识别成移动后发出去
        x = x.wrapping_add(7);
        view.timer().touched(Duration::from_millis(3));
        let _ = view.send(InputEvent::MouseMove { x, y: 9 });
        view.timer().touch_done();
        if x.is_multiple_of(70) {
            view.timer().typed();
            let _ = view.send(InputEvent::Key {
                code: 4,
                down: x.is_multiple_of(140),
            });
            view.timer().touch_done();
        }
    }
    timing::event("network", "wifi");
    view.stop();
    let stopped = Instant::now();
    let (ok, text) = support::until_ended(&view);
    assert!(ok, "{text}");
    assert!(
        stopped.elapsed() < Duration::from_secs(3),
        "上传不能拖住会话结束：{:?}",
        stopped.elapsed()
    );

    let files = support::wait_stored(&root, 2);
    let day = files[0].0.parent().unwrap().to_owned();
    let device: String = Identity::load_or_create(&phone).unwrap().fingerprint()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let (log_path, log_size, log) = &files[0];
    let (record_path, record_size, record) = &files[1];
    let name = log_path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with(&device) && name.ends_with("-controller.log.gz"),
        "{name}"
    );
    assert!(record_path
        .to_string_lossy()
        .ends_with("-controller.pdsr.gz"));
    let log = String::from_utf8(log.clone()).unwrap();
    println!("{log}");
    println!("手机上传：日志 {log_size} 字节，记录 {record_size} 字节，会话 11 秒");
    assert!(log.starts_with(&format!(
        "[session_diag v=1] {} role=controller",
        upload::build_info()
    )));
    assert!(log.contains("attached=1 skipped=0 unreadable=0 pending=0"));
    assert!(log.contains("手机端会话开始：") && log.contains("手机端会话结束：成功=true"));
    assert!(!log.contains(SECRET));
    // 手机这一段的账：满 10 秒写一次，结束时把剩下的也写出来
    let lines = |name: &str| -> Vec<&str> {
        log.lines()
            .filter_map(|l| {
                l.split_once(&format!("stats: {name} v=1 "))
                    .map(|(_, rest)| rest)
            })
            .collect()
    };
    let session = lines("phone_session");
    assert!(
        session.len() == 1 && session[0].ends_with("api=34 model=Google_Pixel_8 net=cellular"),
        "{session:?}"
    );
    // 谈成的能力只写在两端都有的那一行里；手机自己汇总的，会话循环不再写一遍
    let caps: Vec<_> = log
        .lines()
        .filter(|l| l.contains("session v=1 role=controller "))
        .collect();
    assert!(
        caps.len() == 1 && caps[0].contains("stage_timing") && !caps[0].contains("sharp_start"),
        "{caps:?}"
    );
    assert!(!log.contains("view_10s") && log.contains("view_start v=1 "));
    let sum = |name: &str, key: &str| -> u64 {
        lines(name)
            .iter()
            .filter_map(|l| l.split(' ').find_map(|p| p.strip_prefix(key)))
            .map(|v| v.parse::<u64>().unwrap())
            .sum()
    };
    assert_eq!(lines("phone_frames").len(), 2);
    let shown = u64::try_from(frames.load(Ordering::Relaxed)).unwrap();
    assert_eq!(sum("phone_frames", "shown="), shown);
    // 断线、换网络、上次上传的结局、时间线、结束合计：远程排查时每个问题都要有一行能答
    let one = |name: &str| -> String {
        let found = lines(name);
        assert_eq!(found.len(), 1, "{name}：{found:?}");
        format!(" {} ", found[0])
    };
    assert!(one("phone_last_upload").contains(" result=none "));
    assert!(one("phone_event").contains(" kind=network state=wifi "));
    assert!(!log.contains("dial_timing"), "和 ev=dial 是同一件事：{log}");
    let dial = log.lines().find(|l| l.contains("conn v=1 ev=dial ok=1 "));
    assert!(dial.unwrap().contains(" path=Direct "), "{log}");
    let start = one("phone_start");
    for key in [
        "launched",
        "resolved",
        "connected",
        "handshake",
        "first_packet",
        "first_frame",
    ] {
        assert!(!start.contains(&format!(" {key}_ms=NA")), "{key}：{start}");
    }
    assert!(
        start.contains(" cause=tap path=direct family=v4 "),
        "{start}"
    );
    assert!(start.contains(" view_size=1080x608 ") && !start.contains(" scale_pct=NA "));
    assert_eq!(lines("phone_net").len(), 2);
    let react = lines("phone_react");
    assert!(
        !react.is_empty() && react.iter().all(|l| !l.contains("rtt_us=NA")),
        "{react:?}"
    );
    assert!(sum("phone_react", "count=") > 0, "{react:?}");
    let end = one("phone_end");
    assert!(
        end.contains(&format!(" shown={shown} ")) && end.contains(" reconnects=0 "),
        "{end}"
    );
    let inputs = lines("phone_input");
    for kind in ["move", "key"] {
        assert!(inputs.iter().any(|l| l.contains(&format!("kind={kind} "))));
    }
    let phone_bytes: usize = log
        .lines()
        .filter(|l| l.contains("stats: phone_"))
        .map(str::len)
        .sum();
    println!("手机行 {phone_bytes} 字节，全部日志 {} 字节", log.len());
    let (touches, sent) = (sum("phone_touch", "touches="), sum("phone_touch", "sent="));
    assert!(
        touches > 50 && sent > touches,
        "触摸 {touches}，发出 {sent}"
    );
    assert_eq!(sum("phone_input", "sent="), sent);
    let record = Recording::parse(record).unwrap();
    assert_eq!(record.meta.role.name(), "controller");
    assert!(record
        .entries
        .iter()
        .any(|e| matches!(e.record, Record::ViewFrame(_))));

    // 被控端传自己的那份：同一台服务器、同一个日期目录，互不覆盖
    let logs = host_dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::copy(
        phone.join("logs").join("peerdesk.log"),
        logs.join("peerdesk.log"),
    )
    .unwrap();
    let window = sessionlog::Window {
        start: started,
        end: SystemTime::now(),
    };
    let outcome = sessionlog::run(&host_dir, &server, "PeerDesk host", Role::Host, &window);
    assert!(
        matches!(outcome, sessionlog::Outcome::Uploaded(..)),
        "{outcome:?}"
    );
    let all = support::wait_stored(&root, 3);
    let roles: Vec<bool> = all
        .iter()
        .filter(|(p, ..)| p.parent() == Some(&day) && p.to_string_lossy().ends_with(".log.gz"))
        .map(|(p, ..)| p.to_string_lossy().contains("-host."))
        .collect();
    assert_eq!(roles.len(), 2);
    assert!(roles.contains(&true) && roles.contains(&false));

    // 关掉之后再连一次：什么都不传
    assert!(upload::set_enabled(&phone, false));
    let sink: SinkFactory = Arc::new(|| Box::new(Counter(Arc::default())));
    let off = Session::start(
        phone.clone(),
        ViewTarget::Device {
            server,
            device: Lookup::Device([7; 32]),
            policy: PathPolicy::Auto,
            account: String::new(),
        },
        SECRET,
        sink,
        None,
    );
    let (ok, _) = support::until_ended(&off);
    assert!(!ok);
    std::thread::sleep(Duration::from_millis(500));
    // 上一次传上去了，这一次的日志里写着
    let log = std::fs::read_to_string(phone.join("logs").join("peerdesk.log")).unwrap();
    assert!(log.contains("phone_last_upload v=1 id=20"), "{log}");
    assert!(log.contains(" result=sent bytes="));
    let last = std::fs::read_to_string(phone.join("log-upload-last")).unwrap();
    assert!(last.contains(" result=skipped ") && last.ends_with("why=off"));
    assert_eq!(support::stored(&root).len(), 3);
    for dir in [root, phone, host_dir] {
        let _ = std::fs::remove_dir_all(dir);
    }
}
