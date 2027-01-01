//! 手机端核心在桌面上的闭环：真实的 QUIC 连接、真实的被控端会话，控制端是 [`peerdesk_mobile::Session`]。
//!
//! 被控端的画面是合成的办公画面（打字）：这里测的是连接、会话、输入这条链路通不通，不是画质；画质由 crates/e2e 量。
//! 桌面上没有手机的系统解码器，控制端用默认的 OpenH264（dev-dependencies 打开了 `soft`）。
#![allow(clippy::unwrap_used, clippy::panic)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::Picture;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::screen::Workload;
use peerdesk_core::session::SessionConfig;
use peerdesk_mobile::gesture::{Action, Gestures, Phase, Touch, View};
use peerdesk_mobile::{device_target, Event, ScreenSink, Session, SinkFactory};
use peerdesk_net::demo::DemoDesktop;
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::reason::Reason;
use peerdesk_net::rendezvous::{Lookup, PathPolicy, OFFICIAL_SERVER};
use peerdesk_net::viewer::ViewTarget;
use peerdesk_net::{Identity, Node};

const WAIT: Duration = Duration::from_secs(20);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("peerdesk-mobile-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Default, Clone)]
struct Recorder(Arc<Mutex<Vec<InputEvent>>>);

impl InputSink for Recorder {
    fn inject(&mut self, event: &InputEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

/// 数收到几幅画面。
struct Counter(Arc<AtomicUsize>);

impl ScreenSink for Counter {
    fn present(&mut self, _picture: &Picture) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// 起一个只接一条连接的被控端，密码 `pw`。返回地址、指纹、收到的输入。
fn host(rt: &tokio::runtime::Runtime, pw: &str) -> (SocketAddr, [u8; 32], Recorder) {
    start_host(rt, pw, false)
}

fn start_host(
    rt: &tokio::runtime::Runtime,
    pw: &str,
    restricted: bool,
) -> (SocketAddr, [u8; 32], Recorder) {
    let id = Identity::generate().unwrap();
    let policy = Policy::recommended();
    let node = rt
        .block_on(async { Node::bind(([127, 0, 0, 1], 0).into(), &id, &policy) })
        .unwrap();
    let addr = node.local_addr().unwrap();
    let recorder = Recorder::default();
    let inputs = recorder.clone();
    let session = SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::H264
            .with(Caps::FEC_RS)
            .with(Caps::VIEW_SIZE)
            .with(Caps::TRANSPORT_CC),
        policy,
        auth: Auth::Password(pw.to_owned()),
        binding: Vec::new(),
    };
    let recv = temp_dir("recv");
    rt.spawn(async move {
        while let Some(Ok(link)) = node.accept().await {
            let desktop =
                DemoDesktop::new(640, 360, 1).with_script(vec![(Workload::Typing, 100_000)]);
            let mut options = HostOptions::new(session.clone(), 30, recv.clone());
            options.view_only = restricted;
            let _ = host::serve(link, options, Box::new(desktop), Box::new(inputs.clone())).await;
        }
    });
    (addr, id.fingerprint(), recorder)
}

fn counting() -> (SinkFactory, Arc<AtomicUsize>) {
    let frames = Arc::new(AtomicUsize::new(0));
    let f = Arc::clone(&frames);
    let make: SinkFactory =
        Arc::new(move || -> Box<dyn ScreenSink> { Box::new(Counter(Arc::clone(&f))) });
    (make, frames)
}

/// 等到 `done` 为真，期间收下所有事件。
fn wait(session: &Session, seen: &mut Vec<Event>, done: impl Fn(&[Event]) -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done(seen) {
        assert!(Instant::now() < deadline, "等待超时，已收到：{seen:?}");
        if let Some(e) = session.next_event(Duration::from_millis(50)) {
            seen.push(e);
        }
    }
}

#[test]
fn a_phone_session_sees_frames_and_its_taps_reach_the_host() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (addr, pin, inputs) = host(&rt, "pw");
    let (sink, frames) = counting();
    let session = Session::start(
        temp_dir("phone"),
        ViewTarget::Addr {
            addr,
            pin: Some(pin),
        },
        "pw",
        sink,
        None,
    );
    session.set_view(390, 844);
    let mut seen = Vec::new();
    wait(&session, &mut seen, |s| {
        s.iter().any(|e| matches!(e, Event::Connected { .. }))
            && s.iter().any(|e| matches!(e, Event::Peer { .. }))
    });
    // 连续出画面
    let deadline = Instant::now() + WAIT;
    while frames.load(Ordering::Relaxed) < 10 {
        assert!(
            Instant::now() < deadline,
            "画面不够：{}",
            frames.load(Ordering::Relaxed)
        );
        let _ = session
            .next_event(Duration::from_millis(50))
            .map(|e| seen.push(e));
    }
    // 在画面正中点按：80/300/499ms 左键，正好 500ms 抬起的右键。
    let view = View {
        left: 0.0,
        top: 0.0,
        width: 390.0,
        height: 220.0,
    };
    let mut g = Gestures::new(view, 8.0, 40.0);
    let mut actions = Vec::new();
    for (down_ms, up_ms) in [(0, 80), (1_000, 1_300), (2_000, 2_499)] {
        actions.extend(g.touch(&Touch {
            id: 1,
            phase: Phase::Down,
            x: 195.0,
            y: 110.0,
            t_ms: down_ms,
        }));
        actions.extend(g.touch(&Touch {
            id: 1,
            phase: Phase::Up,
            x: 195.0,
            y: 110.0,
            t_ms: up_ms,
        }));
    }
    actions.extend(g.touch(&Touch {
        id: 1,
        phase: Phase::Down,
        x: 195.0,
        y: 110.0,
        t_ms: 3_000,
    }));
    // 在 500ms 边界先收到抬起，不调用 tick；仍必须是右键。
    actions.extend(g.touch(&Touch {
        id: 1,
        phase: Phase::Up,
        x: 195.0,
        y: 110.0,
        t_ms: 3_500,
    }));
    assert!(g.tick(3_501).is_empty(), "抬起后不再触发长按");
    for a in actions {
        if let Action::Input(e) = a {
            assert!(session.send(e));
        }
    }
    let expected: Vec<_> = [0u8, 0, 0, 1]
        .into_iter()
        .flat_map(|button| {
            [
                InputEvent::MouseMove { x: 32768, y: 32768 },
                InputEvent::MouseButton { button, down: true },
                InputEvent::MouseButton {
                    button,
                    down: false,
                },
            ]
        })
        .collect();
    let deadline = Instant::now() + WAIT;
    loop {
        let got = inputs.0.lock().unwrap().clone();
        if got.len() >= expected.len() {
            assert_eq!(
                got, expected,
                "被控端按序收到每次移动、按下、抬起和对应按钮"
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "被控端没收到完整点击序列：{got:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // 取消在手势时钟中生效：不发送任何额外输入，也不等待真实 500ms。
    let before_cancel = inputs.0.lock().unwrap().clone();
    assert!(g
        .touch(&Touch {
            id: 1,
            phase: Phase::Down,
            x: 195.0,
            y: 110.0,
            t_ms: 4_000,
        })
        .is_empty());
    assert!(g
        .touch(&Touch {
            id: 1,
            phase: Phase::Cancel,
            x: 195.0,
            y: 110.0,
            t_ms: 4_500,
        })
        .is_empty());
    assert_eq!(inputs.0.lock().unwrap().clone(), before_cancel);
    // 每秒一次的链路质量
    wait(&session, &mut seen, |s| {
        s.iter().any(|e| matches!(e, Event::Quality(_)))
    });
    // 断开：最后一个事件是正常结束
    session.stop();
    wait(&session, &mut seen, |s| {
        s.iter().any(|e| matches!(e, Event::Ended { .. }))
    });
    assert_eq!(
        seen.last(),
        Some(&Event::Ended {
            ok: true,
            text: "已断开".to_owned(),
            reason: Reason::Cancelled,
        })
    );
    assert!(seen.iter().all(|e| !e.to_json().is_empty()));
}

#[test]
fn a_wrong_password_ends_with_the_reason() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (addr, pin, inputs) = host(&rt, "right");
    let (sink, frames) = counting();
    let session = Session::start(
        temp_dir("wrong"),
        ViewTarget::Addr {
            addr,
            pin: Some(pin),
        },
        "wrong",
        sink,
        None,
    );
    let mut seen = Vec::new();
    wait(&session, &mut seen, |s| {
        s.iter().any(|e| matches!(e, Event::Ended { .. }))
    });
    let Some(Event::Ended { ok, text, reason }) = seen.last() else {
        panic!("最后不是结束：{seen:?}");
    };
    assert!(!ok && text.contains("密码"), "{text}");
    // 界面按原因代号说人话（手机端事件里的 reason 字段）
    assert_eq!(*reason, Reason::WrongPassword);
    assert!(seen
        .last()
        .unwrap()
        .to_json()
        .ends_with(r#","reason":"wrong_password"}"#));
    assert_eq!(frames.load(Ordering::Relaxed), 0);
    assert!(inputs.0.lock().unwrap().is_empty());
    // 结束之后：发输入失败，不再有事件
    assert!(!session.send(InputEvent::ReleaseAll));
    assert!(session.next_event(Duration::from_millis(100)).is_none());
}

#[test]
fn view_changes_go_back_to_the_ui_and_inputs_go_out() {
    let s = Session::failed("测试".to_owned());
    assert_eq!(
        peerdesk_mobile::apply(&s, vec![Action::Input(InputEvent::ReleaseAll)]),
        None
    );
    assert_eq!(
        peerdesk_mobile::apply(
            &s,
            vec![
                Action::Zoom {
                    factor: 1.5,
                    cx: 10.0,
                    cy: 20.5
                },
                Action::Input(InputEvent::ReleaseAll),
                Action::Pan { dx: -3.0, dy: 4.0 },
                Action::Haptic,
                Action::Tap {
                    x: 7.5,
                    y: 8.0,
                    button: 1,
                },
            ]
        )
        .as_deref(),
        Some(
            r#"[{"type":"zoom","factor":1.5,"cx":10,"cy":20.5},{"type":"pan","dx":-3,"dy":4},{"type":"haptic"},{"type":"tap","x":7.5,"y":8,"button":1}]"#
        )
    );
}

#[test]
fn a_session_that_failed_before_starting_says_why() {
    let s = Session::failed("设备码应为 9 位数字".to_owned());
    assert_eq!(
        s.next_event(Duration::from_millis(10)),
        Some(Event::Ended {
            ok: false,
            text: "设备码应为 9 位数字".to_owned(),
            reason: Reason::Other,
        })
    );
    assert!(s.next_event(Duration::from_millis(10)).is_none());
    assert!(!s.send(InputEvent::ReleaseAll));
    s.set_view(1, 1);
    s.stop();
}

#[test]
fn a_target_that_cannot_be_resolved_ends_with_the_reason() {
    let (sink, _) = counting();
    let s = Session::start_with(
        temp_dir("resolve"),
        || device_target("127.0.0.1", "12345"),
        "",
        sink,
        None,
    );
    let mut seen = Vec::new();
    wait(&s, &mut seen, |e| {
        e.iter().any(|e| matches!(e, Event::Ended { .. }))
    });
    assert_eq!(
        seen,
        vec![Event::Ended {
            ok: false,
            text: "设备码应为 9 位数字".to_owned(),
            reason: Reason::Other,
        }]
    );
    // 服务器名查不到：说成连不上服务器
    let (sink, _) = counting();
    let s = Session::start_with(
        temp_dir("resolve-dns"),
        || device_target("no-such-host.invalid", "123456789"),
        "",
        sink,
        None,
    );
    let mut seen = Vec::new();
    wait(&s, &mut seen, |e| {
        e.iter().any(|e| matches!(e, Event::Ended { .. }))
    });
    assert!(
        matches!(
            seen.last(),
            Some(Event::Ended {
                ok: false,
                reason: Reason::ServerUnreachable,
                ..
            })
        ),
        "{seen:?}"
    );
}

#[test]
fn handles_survive_tagged_pointers() {
    use peerdesk_mobile::{addr_from_handle, handle_from_addr};
    // Android 11 起堆指针最高字节带标记：当无符号数大于 i64::MAX，也要原样往返
    for addr in [0x7f12_3456_7890_usize, 0xb400_0078_1234_5670, usize::MAX] {
        let h = handle_from_addr(addr);
        assert_ne!(h, 0);
        assert_eq!(addr_from_handle(h), Some(addr), "{addr:#x}");
    }
    assert!(
        handle_from_addr(0xb400_0078_1234_5670) < 0,
        "带标记的地址是负的 long，Kotlin 只拿 0 当失败"
    );
    assert_eq!(handle_from_addr(0), 0);
    assert_eq!(addr_from_handle(0), None);
}

#[test]
fn device_targets_are_parsed_with_reasons() {
    let ViewTarget::Device { server, .. } = device_target("127.0.0.1", "123 456 789").unwrap()
    else {
        panic!("不是按设备码");
    };
    assert_eq!(server.addr, "127.0.0.1:4433".parse().unwrap());
    let ViewTarget::Device { server, .. } =
        device_target(" 127.0.0.1:9000 ", "123-456-789").unwrap()
    else {
        panic!("不是按设备码");
    };
    assert_eq!(server.addr.port(), 9000);
    for v6 in ["::1", "[::1]"] {
        let ViewTarget::Device { server, .. } = device_target(v6, "123456789").unwrap() else {
            panic!("不是按设备码");
        };
        assert_eq!(server.addr, "[::1]:4433".parse().unwrap(), "{v6}");
    }
    assert!(device_target("127.0.0.1", "12345")
        .unwrap_err()
        .contains("9 位"));
    // 没填服务器：用官方服务器（新安装只填设备码和密码就能连）
    assert_eq!(
        device_target("  ", "123 456 789"),
        Ok(ViewTarget::Device {
            server: OFFICIAL_SERVER,
            device: Lookup::Code(123_456_789),
            policy: PathPolicy::Auto,
            account: String::new(),
        })
    );
    for host in [
        "signal.peerdesk.cn",
        "SIGNAL.PEERDESK.CN:443",
        "signal。peerdesk。cn：４４３",
        "signal.peerdesk.cn.",
    ] {
        assert_eq!(
            device_target(host, "123456789"),
            device_target("", "123456789")
        );
    }
    for host in [
        "api.peerdesk.cn",
        "API.PEERDESK.CN:4433",
        "api。peerdesk。cn：４４３３",
        "signal.peerdesk.cn:4433",
    ] {
        assert!(device_target(host, "123456789").is_err());
    }
    // 填了自己的服务器：用自己的
    let ViewTarget::Device { server, .. } =
        device_target("198.51.100.7:5000", "123456789").unwrap()
    else {
        panic!("不是按设备码");
    };
    assert_ne!(server, OFFICIAL_SERVER);
    assert!(device_target("no-such-host.invalid", "123456789")
        .unwrap_err()
        .contains("找不到服务器"));
}

#[test]
fn pasted_custom_servers_keep_the_address_and_port() {
    for (input, expected) in [
        ("8.152.205.33:4433", "8.152.205.33:4433"),
        ("\u{feff}8.152.205.33:4433\u{200b}", "8.152.205.33:4433"),
        ("8。152．205.33 ： ４４３３", "8.152.205.33:4433"),
        ("8.152.\u{200e}205.33\u{200f}", "8.152.205.33:4433"),
        ("8.152.205.33\u{2060} : 9000", "8.152.205.33:9000"),
        ("[2001:db8::1] ： 9000", "[2001:db8::1]:9000"),
        ("2001:db8::1234", "[2001:db8::1234]:4433"),
    ] {
        let ViewTarget::Device { server, .. } = device_target(input, "123456789").unwrap() else {
            panic!("不是按设备码");
        };
        assert_eq!(server.addr, expected.parse().unwrap(), "{input:?}");
    }
    for (input, port) in [("localhost", 4433), ("localhost:9000", 9000)] {
        let ViewTarget::Device { server, .. } = device_target(input, "123456789").unwrap() else {
            panic!("不是按设备码");
        };
        assert!(server.addr.socket().unwrap().ip().is_loopback());
        assert_eq!(server.addr.port(), port);
    }
}

#[test]
fn malformed_custom_servers_fail_locally_instead_of_using_dns_or_the_default() {
    for input in [
        "\u{200b}",
        ":4433",
        "8.152.205.33:",
        "localhost:65536",
        "localhost:abc",
        "8.152.205.33:4433:4433",
        "8.152.205.999:4433",
        "[::1",
        "8.152.20 5.33:4433",
    ] {
        let err = device_target(input, "123456789").unwrap_err();
        assert!(err.contains("请填写 IP 或域名"), "{input:?}: {err}");
        assert_eq!(Reason::of_text(&err), Reason::ServerUnreachable);
    }
}

#[test]
fn events_become_one_line_of_json() {
    let cases = [
        (
            Event::Connected {
                fingerprint: "test".into(),
                route: "Direct".into(),
                detail: "局域网 \"快\"\n".into(),
            },
            r#"{"type":"connected","route":"Direct","detail":"局域网 \"快\"\u000a","fingerprint":"test"}"#,
        ),
        (
            Event::SwitchFailed {
                to: peerdesk_net::rendezvous::Path::Relay,
                why: "等待超时\n".into(),
                reason: Reason::NoRoute,
            },
            r#"{"type":"switch_failed","to":"Relay","why":"等待超时\u000a","reason":"no_route"}"#,
        ),
        (
            Event::Peer {
                os: "MacOs".into(),
                name: "a\\b".into(),
            },
            r#"{"type":"peer","os":"MacOs","name":"a\\b"}"#,
        ),
        // 原来的字段不变（老版本的界面照常能读），新加原因代号
        (
            Event::Reconnecting {
                attempt: 2,
                why: "timed out".into(),
                reason: Reason::NetworkLost,
            },
            r#"{"type":"reconnecting","attempt":2,"why":"timed out","reason":"network_lost"}"#,
        ),
        (
            Event::Notice {
                text: "额度".into(),
                reason: Reason::RelayQuota,
            },
            r#"{"type":"notice","text":"额度","reason":"relay_quota"}"#,
        ),
        (
            Event::Ended {
                ok: false,
                text: "拒绝".into(),
                reason: Reason::Declined,
            },
            r#"{"type":"ended","ok":false,"text":"拒绝","reason":"declined"}"#,
        ),
    ];
    for (e, want) in cases {
        assert_eq!(e.to_json(), want);
    }
    let q = Event::Quality(peerdesk_net::controller::LinkQuality {
        rtt_ms: 12,
        router_ms: Some(3),
        decoder: "MediaCodec".into(),
        fec: "RS",
        ..Default::default()
    });
    let j = q.to_json();
    assert!(
        j.starts_with(r#"{"type":"quality","rtt_ms":12,"#)
            && j.contains(r#""router_ms":3,"#)
            && j.contains(r#""decoder":"MediaCodec","fec":"RS"}"#),
        "{j}"
    );
    let none = Event::Quality(peerdesk_net::controller::LinkQuality::default()).to_json();
    assert!(none.contains(r#""router_ms":null,"#), "{none}");
}

#[test]
fn mac_event_matches_the_phone_shortcut_fixture() {
    let event =
        peerdesk_net::viewer::ViewEvent::Peer(peerdesk_core::proto::PeerOs::Mac, "mini".into());
    let json = Event::from_view(event).unwrap().to_json();
    let fixture = include_str!("../../../android/app/src/test/resources/mac-peer.json");
    assert_eq!(json, fixture.trim());
}

#[test]
fn view_events_become_ui_events() {
    use peerdesk_net::viewer::ViewEvent;
    // 免费额度的通知：带上原因代号
    let notice = Event::from_view(ViewEvent::Notice(peerdesk_net::viewer::free_limit_text(60)));
    assert!(matches!(
        notice,
        Some(Event::Notice {
            reason: Reason::RelayQuota,
            ..
        })
    ));
    // 剪贴板事件手机端不用：不发给界面（不再把调试输出当通知）
    assert_eq!(
        Event::from_view(ViewEvent::Clipboard(
            peerdesk_net::clipsync::ClipNote::FilesUnsupported
        )),
        None
    );
    assert_eq!(
        Event::from_view(ViewEvent::SwitchFailed {
            to: peerdesk_net::rendezvous::Path::Direct,
            why: "打不通".into(),
            reason: Reason::NoRoute,
        }),
        Some(Event::SwitchFailed {
            to: peerdesk_net::rendezvous::Path::Direct,
            why: "打不通".into(),
            reason: Reason::NoRoute,
        })
    );
    assert_eq!(
        Event::from_view(ViewEvent::Reconnecting {
            attempt: 1,
            why: "timed out".into(),
            reason: Reason::NetworkLost,
        }),
        Some(Event::Reconnecting {
            attempt: 1,
            why: "timed out".into(),
            reason: Reason::NetworkLost,
        })
    );
}

#[test]
fn mobile_view_only_keeps_video_and_cannot_overrule_host() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (addr, pin, inputs) = start_host(&rt, "pw", true);
    let (sink, frames) = counting();
    let session = Session::start(
        temp_dir("host-locked"),
        ViewTarget::Addr {
            addr,
            pin: Some(pin),
        },
        "pw",
        sink,
        None,
    );
    let mut seen = Vec::new();
    wait(&session, &mut seen, |events| {
        assert!(
            !events.iter().any(|e| matches!(e, Event::Ended { .. })),
            "{events:?}"
        );
        // 状态回报和首帧解码走不同路径，两者都必须实际到达。
        frames.load(Ordering::Relaxed) > 0 && events.iter().any(|e| matches!(e, Event::Quality(_)))
    });
    let index = |select: fn(&Event) -> bool| seen.iter().position(select).unwrap();
    let start = index(|e| matches!(e, Event::Connected { .. }));
    let restriction = index(|e| matches!(e, Event::ViewOnly { restricted: true }));
    let peer = index(|e| matches!(e, Event::Peer { .. }));
    assert!(start < restriction && restriction < peer);
    assert_eq!(
        seen.get(restriction).unwrap().to_json(),
        r#"{"type":"view_only","restricted":true}"#
    );
    assert!(frames.load(Ordering::Relaxed) > 0);
    assert!(!session.set_view_only(false));
    assert!(!session.send(InputEvent::Text("blocked".into())));
    let local = peerdesk_mobile::apply(
        &session,
        vec![
            Action::Input(InputEvent::MouseButton {
                button: 0,
                down: true,
            }),
            Action::Haptic,
            Action::Tap {
                x: 1.,
                y: 1.,
                button: 0,
            },
            Action::Pan { dx: 3., dy: 1. },
            Action::Zoom {
                factor: 2.,
                cx: 4.,
                cy: 2.,
            },
        ],
    );
    assert_eq!(
        local.as_deref(),
        Some(r#"[{"type":"pan","dx":3,"dy":1},{"type":"zoom","factor":2,"cx":4,"cy":2}]"#)
    );
    session.stop();
    wait(&session, &mut seen, |s| {
        s.iter().any(|e| matches!(e, Event::Ended { .. }))
    });
    assert!(inputs.0.lock().unwrap().is_empty());
}

#[test]
fn mobile_local_view_only_releases_held_input_before_resume() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (addr, pin, inputs) = host(&rt, "pw");
    let session = Session::start(
        temp_dir("local-watch"),
        ViewTarget::Addr {
            addr,
            pin: Some(pin),
        },
        "pw",
        counting().0,
        None,
    );
    let mut seen = Vec::new();
    wait(&session, &mut seen, |s| {
        s.iter().any(|e| matches!(e, Event::Peer { .. }))
    });
    assert!(seen.contains(&Event::ViewOnly { restricted: false }));
    let held = InputEvent::MouseButton {
        button: 0,
        down: true,
    };
    let marker = InputEvent::Text("after".into());
    assert!(session.send(held.clone()));
    assert!(session.set_view_only(true));
    assert!(session.set_view_only(true));
    assert!(!session.send(InputEvent::Text("blocked".into())));
    assert!(!session.send(InputEvent::Key {
        code: 4,
        down: true
    }));
    assert!(!session.send(InputEvent::MouseMove { x: 123, y: 456 }));
    assert!(session.set_view_only(false));
    assert!(session.send(marker.clone()));
    wait(&session, &mut seen, |_| {
        inputs.0.lock().unwrap().contains(&marker)
    });
    assert_eq!(
        *inputs.0.lock().unwrap(),
        vec![held, InputEvent::ReleaseAll, marker]
    );
    session.stop();
    assert!(!session.set_view_only(true));
}

#[test]
fn relay_credential_is_scoped_to_the_official_signal_service() {
    let token = format!("r1.{}", "A".repeat(43));
    let credential = format!("{token}@{}", "ba".repeat(32));
    let malformed = format!("{token}@broken");
    for missing in ["", "jwt.access.token", "r1.truncated", &token, &malformed] {
        assert!(
            peerdesk_mobile::device_target_with_relay("", "123456789", missing.into()).is_err()
        );
    }
    for (endpoint, expected) in [
        ("", token.as_str()),
        ("signal.peerdesk.cn", token.as_str()),
        ("127.0.0.1:443", ""),
        ("[::1]:443", ""),
    ] {
        let target =
            peerdesk_mobile::device_target_with_relay(endpoint, "123456789", credential.clone())
                .unwrap();
        assert!(!peerdesk_mobile::describe_target(&target).contains(&token));
        let ViewTarget::Device {
            server,
            account,
            policy,
            ..
        } = target
        else {
            panic!()
        };
        assert_eq!(account, expected);
        assert_eq!(server.pin, (!expected.is_empty()).then_some([0xba; 32]));
        assert_eq!(policy, PathPolicy::Auto);
    }
}

#[test]
fn self_hosted_sign_in_never_uses_the_official_account() {
    let token = format!("s1.{}", "a".repeat(64));
    assert!(peerdesk_mobile::device_target_with_relay("", "123456789", token.clone()).is_err());
    let target =
        peerdesk_mobile::device_target_with_relay("127.0.0.1", "123456789", token.clone()).unwrap();
    let ViewTarget::Device { account, .. } = target else {
        panic!()
    };
    assert_eq!(account, token);
}

#[test]
fn cloud_secret_requires_a_pinned_target_and_a_scoped_account() {
    let token = format!("r1.{}@{}", "A".repeat(43), "ba".repeat(32));
    let pin = "ab".repeat(32);
    let target = peerdesk_mobile::session_target("", "123456789", token.clone(), &pin).unwrap();
    let ViewTarget::Device { device, .. } = target else {
        panic!()
    };
    assert_eq!(device, Lookup::Device([0xab; 32]));
    assert!(peerdesk_mobile::session_target("", "123456789", token, "bad").is_err());
    assert!(
        peerdesk_mobile::session_target("127.0.0.1", "123456789", String::new(), &pin).is_err()
    );
}
