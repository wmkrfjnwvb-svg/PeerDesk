//! 线上格式快照：冻结当前版本发出的字节。改动导致老版本读不懂时这里失败。
//! 兼容规则见 `docs/compat.md`：只能在消息末尾追加字段、用能力位协商新功能，不能改已有字段。
#![allow(clippy::unwrap_used)]

use peerdesk_core::crypto::Suite;
use peerdesk_core::paths::{Candidate, PathKind};
use peerdesk_core::proto::{
    decode_datagram, encode_datagram, Caps, Channel, Control, Header, PowerAction, PowerOutcome,
    VERSION,
};
use peerdesk_core::signal::{Nat, PunchInfo, SignalMsg};
use peerdesk_core::Time;

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hello() -> Control {
    Control::Hello {
        version: VERSION,
        device_id: 0x0102_0304_0506_0708,
        caps: Caps::H264,
        region: "us".into(),
        suites: vec![Suite::Aes256Gcm],
        purpose: peerdesk_core::proto::Purpose::PICTURE,
    }
}

fn register() -> SignalMsg {
    SignalMsg::Register {
        locals: vec![Candidate {
            addr: "192.168.1.2:4433".parse().unwrap(),
            kind: PathKind::Lan,
        }],
    }
}

fn connect_code() -> SignalMsg {
    SignalMsg::ConnectCode {
        code: 123_456_789,
        locals: vec![],
        account: String::new(),
    }
}

fn accept() -> Control {
    Control::Accept {
        suite: Suite::Aes256Gcm,
        session_id: 7,
        caps: Caps::H264,
        name: String::new(),
        purpose: peerdesk_core::proto::Purpose::PICTURE,
    }
}

fn registered() -> SignalMsg {
    SignalMsg::Registered {
        observed: "203.0.113.5:40000".parse().unwrap(),
        code: 123_456_789,
        probe: None,
    }
}

fn peer() -> SignalMsg {
    SignalMsg::Peer {
        device: [3; 32],
        addr: "203.0.113.9:5000".parse().unwrap(),
        locals: vec![],
        you: "203.0.113.5:40000".parse().unwrap(),
        punch: PunchInfo {
            nonce: [4; 16],
            me: Nat::Easy,
            peer: Nat::Hard,
        },
        relay: None,
        note: "free".into(),
    }
}

fn header() -> Vec<u8> {
    encode_datagram(
        &Header {
            channel: Channel::Video,
            flags: 0,
            conn_id: 9,
            seq: 10,
            send_time: Time(11),
        },
        b"x",
    )
    .unwrap()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2).unwrap(), 16).unwrap())
        .collect()
}

/// 冻结的字节（2026-11，协议版本 1）。**不要改这些常量**：改了就意味着老版本读不懂新版本。
const HELLO: &str = "01010102030405060708000000010275730102";
const ACCEPT: &str = "02020000000700000001";
const REGISTER: &str = "01010004c0a801021151";
const CONNECT_CODE: &str = "07075bcd15000000";
const REGISTERED: &str = "0204cb0071059c40075bcd1500";
const PEER: &str = "04030303030303030303030303030303030303030303030303030303030303030304cb00710913880004cb0071059c4004040404040404040404040404040404010200000466726565";
const HEADER: &str = "50010300000000090000000a000000000000000b78";

/// 新版本可能在末尾追加的扩展字段。
const EXTENSION: [u8; 3] = [0xee, 0x01, 0x02];

#[test]
fn session_handshake_bytes_are_frozen() {
    assert_eq!(hex(&hello().encode().unwrap()), HELLO);
    assert_eq!(hex(&accept().encode().unwrap()), ACCEPT);
    for (bytes, msg) in [(HELLO, hello()), (ACCEPT, accept())] {
        let mut b = unhex(bytes);
        assert_eq!(Control::decode(&b).unwrap(), msg);
        // 新版本追加的扩展字段被忽略。Hello 的第一个扩展字节是用途，别的扩展只能排在它后面
        // （默认用途时线上不写这个字节，所以这里补上显式的默认值再接别的扩展）
        if matches!(msg, Control::Hello { .. }) {
            b.push(0x01);
        }
        b.extend_from_slice(&EXTENSION);
        assert_eq!(Control::decode(&b).unwrap(), msg);
    }
}

/// 用途（扩展字段，2026-12，P2）：Hello 末尾一个字节，默认用途（画面和键鼠）不写，所以上面冻结的字节没变；
/// Accept 回显非默认用途时，名字（哪怕是空的）在前，用途在后。老版本读到认识的部分就停。
#[test]
fn purpose_extension_is_frozen() {
    use peerdesk_core::proto::Purpose;
    for (purpose, byte) in [
        (Purpose::TERMINAL, "02"),
        (Purpose::FILES, "04"),
        (Purpose::SINGLE_FILE, "0c"),
        (Purpose::SCROLL, "21"),
        (Purpose::TERMINAL.union(Purpose::FILES), "06"),
    ] {
        let msg = Control::Hello {
            version: VERSION,
            device_id: 0x0102_0304_0506_0708,
            caps: Caps::H264,
            region: "us".into(),
            suites: vec![Suite::Aes256Gcm],
            purpose,
        };
        let bytes = format!("{HELLO}{byte}");
        assert_eq!(hex(&msg.encode().unwrap()), bytes);
        assert_eq!(Control::decode(&unhex(&bytes)).unwrap(), msg);
        let echoed = Control::Accept {
            suite: Suite::Aes256Gcm,
            session_id: 7,
            caps: Caps::H264,
            name: String::new(),
            purpose,
        };
        let bytes = format!("{ACCEPT}00{byte}");
        assert_eq!(hex(&echoed.encode().unwrap()), bytes);
        assert_eq!(Control::decode(&unhex(&bytes)).unwrap(), echoed);
    }
    for bits in 0..=u8::MAX {
        assert_eq!(Purpose::from_bits(bits) == Purpose::SCROLL, bits == 0x21);
        assert_eq!(
            Purpose::from_bits(bits) == Purpose::SINGLE_FILE,
            bits == 0x0c
        );
    }
    assert!(!Purpose::PICTURE.covers(Purpose::SCROLL));
    assert!(!Purpose::SCROLL.covers(Purpose::PICTURE));
    assert!(!Purpose::PICTURE.covers(Purpose::SINGLE_FILE));
    assert!(!Purpose::SINGLE_FILE.covers(Purpose::FILES));
    assert!(!Purpose::FILES.covers(Purpose::SINGLE_FILE));
    // 老版本发的 Hello（没有这个字节）读出来是默认用途；不认识的位忽略，一个认识的位都没有也按默认
    assert_eq!(Control::decode(&unhex(HELLO)).unwrap(), hello());
    let future = Control::decode(&unhex(&format!("{HELLO}f2"))).unwrap();
    assert!(matches!(future, Control::Hello { purpose, .. } if purpose == Purpose::TERMINAL));
    let none = Control::decode(&unhex(&format!("{HELLO}f0"))).unwrap();
    assert!(matches!(none, Control::Hello { purpose, .. } if purpose == Purpose::PICTURE));
    // 名字 + 用途之后还有更新的扩展：忽略
    let bytes = format!("{ACCEPT}025043");
    let with_purpose = Control::decode(&unhex(&format!("{bytes}02ee"))).unwrap();
    assert!(
        matches!(with_purpose, Control::Accept { purpose, .. } if purpose == Purpose::TERMINAL)
    );
    // 用途的包含关系：画面会话什么都能做，其他的要有对应的位
    assert!(Purpose::PICTURE.covers(Purpose::TERMINAL) && Purpose::PICTURE.covers(Purpose::FILES));
    assert!(
        Purpose::TERMINAL.covers(Purpose::TERMINAL) && !Purpose::TERMINAL.covers(Purpose::FILES)
    );
    assert!(!Purpose::TERMINAL.picture() && Purpose::default().picture());
}

/// 带电脑名的 Accept（扩展字段：1 字节长度 + UTF-8）。老版本读到 caps 就停，忽略后面的名字。
#[test]
fn accept_name_extension_is_frozen() {
    let named = Control::Accept {
        suite: Suite::Aes256Gcm,
        session_id: 7,
        caps: Caps::H264,
        name: "PC".into(),
        purpose: peerdesk_core::proto::Purpose::PICTURE,
    };
    let bytes = format!("{ACCEPT}025043");
    assert_eq!(hex(&named.encode().unwrap()), bytes);
    assert_eq!(Control::decode(&unhex(&bytes)).unwrap(), named);
}

#[test]
fn signal_bytes_are_frozen() {
    let cases = [
        (REGISTER, register()),
        (CONNECT_CODE, connect_code()),
        (REGISTERED, registered()),
        (PEER, peer()),
    ];
    for (bytes, msg) in cases {
        assert_eq!(hex(&msg.encode()), bytes, "{msg:?}");
        let mut b = unhex(bytes);
        assert_eq!(SignalMsg::decode(&b).unwrap(), msg);
        b.extend_from_slice(&EXTENSION);
        assert_eq!(SignalMsg::decode(&b).unwrap(), msg, "追加字段后仍能读");
    }
}

/// 在线状态订阅（2026-12）：新增的消息和 `NodeList` 末尾追加的 features 字节。
/// 老服务器认不出 Watch（会关掉信令连接），所以客户端只在 features 声明支持时才发。
#[test]
fn presence_watch_bytes_are_frozen() {
    let watch = SignalMsg::Watch {
        ids: vec![[1; 32], [2; 32]],
    };
    let bytes = format!("0d0002{}{}", "01".repeat(32), "02".repeat(32));
    assert_eq!(hex(&watch.encode()), bytes);
    assert_eq!(SignalMsg::decode(&unhex(&bytes)).unwrap(), watch);

    let presence = SignalMsg::Presence {
        items: vec![([1; 32], true), ([2; 32], false)],
    };
    let bytes = format!("0e0002{}01{}00", "01".repeat(32), "02".repeat(32));
    assert_eq!(hex(&presence.encode()), bytes);
    assert_eq!(SignalMsg::decode(&unhex(&bytes)).unwrap(), presence);

    // 老服务器的节点列表（没有 features 字节）：新客户端读成“什么可选功能都没有”。
    let old = format!("0c0104cb0071091157{}00", "01".repeat(32));
    let nodes = vec![("203.0.113.9:4439".parse().unwrap(), [1; 32], false)];
    assert_eq!(
        SignalMsg::decode(&unhex(&old)).unwrap(),
        SignalMsg::NodeList {
            nodes: nodes.clone(),
            features: 0,
        }
    );
    // 新服务器的节点列表：老客户端读完节点就停，忽略末尾的 features。
    let new = SignalMsg::NodeList { nodes, features: 1 };
    assert_eq!(hex(&new.encode()), format!("{old}01"));
}

/// 远程重启、关机（2026-12）：`StreamKind::Power`（流类型 10）上的两条消息，要求 `Caps::POWER`（第 12 位）。
/// 请求：编号 9 + 操作（1 重启，2 关机）；答复：编号 10 + 种类（1 接受，2 拒绝，3 失败）
/// + 接受时 1 字节“重启后会不会自己回来”，其余是 1 字节长度加 UTF-8 原因。
#[test]
fn power_messages_are_frozen() {
    let cases = [
        (
            Control::PowerRequest {
                action: PowerAction::Restart,
            },
            "0901",
        ),
        (
            Control::PowerRequest {
                action: PowerAction::Shutdown,
            },
            "0902",
        ),
        (
            Control::PowerReply {
                outcome: PowerOutcome::Accepted { returns: true },
            },
            "0a0101",
        ),
        (
            Control::PowerReply {
                outcome: PowerOutcome::Accepted { returns: false },
            },
            "0a0100",
        ),
        (
            Control::PowerReply {
                outcome: PowerOutcome::Refused {
                    reason: "no".into(),
                },
            },
            "0a02026e6f",
        ),
        (
            Control::PowerReply {
                outcome: PowerOutcome::Failed { reason: "x".into() },
            },
            "0a030178",
        ),
    ];
    for (msg, bytes) in cases {
        assert_eq!(hex(&msg.encode().unwrap()), bytes);
        assert_eq!(Control::decode(&unhex(bytes)).unwrap(), msg);
    }
}

#[test]
fn datagram_header_is_frozen() {
    assert_eq!(hex(&header()), HEADER);
    let b = unhex(HEADER);
    let (h, payload) = decode_datagram(&b).unwrap();
    assert_eq!((h.channel, h.seq, payload), (Channel::Video, 10, &b"x"[..]));
}

#[test]
fn feature_bits_are_stable_and_negotiated_away_for_old_peers() {
    // 能力位的位置一旦发布就不能变
    assert_eq!(Caps::H264.0, 1);
    assert_eq!(Caps::CLIPBOARD.0, 1 << 16);
    assert_eq!(Caps::AUDIO.0, 1 << 17);
    assert_eq!(Caps::CLIPBOARD_FILES.0, 1 << 18);
    assert_eq!(Caps::POWER.0, 1 << 12);
    assert_eq!(Caps::MONITORS.0, 1 << 6);
    let legacy = Caps(Caps::ALL.0 & !Caps::MONITORS.0);
    assert!(!legacy.common(Caps::ALL).has(Caps::MONITORS));
    assert!(!Caps::ALL.common(legacy).has(Caps::MONITORS));
    assert!(Caps::ALL.common(Caps::ALL).has(Caps::MONITORS));
    // 被控端的系统放在第 24–26 位，老版本收到也只看能力位
    use peerdesk_core::proto::PeerOs;
    for os in [PeerOs::Windows, PeerOs::Mac, PeerOs::Linux, PeerOs::Unknown] {
        let c = Caps::H264.with(Caps::CLIPBOARD).with_os(os);
        assert_eq!(c.os(), os);
        assert!(c.has(Caps::H264) && c.has(Caps::CLIPBOARD));
    }
    assert_eq!(Caps::H264.with_os(PeerOs::Mac).0, 1 | (2 << 24));
    assert_eq!(Caps::H264.os(), PeerOs::Unknown);
    // 老版本只发 H264：交集里没有新功能
    let old = Caps::H264;
    assert_eq!(Caps::ALL.common(old), Caps::H264);
    assert!(!Caps::ALL.common(old).has(Caps::CLIPBOARD));
    // 老被控端没有远程电源这一位：协商出来就没有，控制端不显示重启、关机，也不会开电源流
    assert!(!Caps::ALL.common(old).has(Caps::POWER));
    assert!(Caps::ALL.common(Caps::ALL).has(Caps::POWER));
}

/// 文件管理的请求和答复（2026-12，P5 加了删除、重命名、移动）。
/// 旧的 1–6 号请求和答复的字节一个都不能变（老被控端、老控制端靠它们互通）；
/// 7–9 号是新增的：老被控端读到不认识的类型会关掉这条流，所以控制端只在协商出 `Caps::FILE_OPS` 后才发。
#[test]
fn file_browse_bytes_are_frozen() {
    use peerdesk_core::browse::{Framer, Reply, Request};
    let t = || "/t".to_owned();
    let requests = [
        (Request::Places, "0000000101"),
        (Request::List { path: t() }, "000000050200022f74"),
        (
            Request::MakeDir {
                dir: t(),
                name: "n".into(),
            },
            "000000080300022f7400016e",
        ),
        (
            Request::MakeFile {
                dir: t(),
                name: "n".into(),
            },
            "000000080400022f7400016e",
        ),
        (Request::Put { dir: t() }, "000000050500022f74"),
        (
            Request::Get {
                dir: t(),
                names: vec!["a".into()],
            },
            "0000000c0600022f7400000001000161",
        ),
        // 新增（需要 FILE_OPS）
        (
            Request::Delete {
                dir: t(),
                names: vec!["a".into()],
                permanent: false,
            },
            "0000000d0700022f740000000001000161",
        ),
        (
            Request::Delete {
                dir: t(),
                names: vec!["a".into()],
                permanent: true,
            },
            "0000000d0700022f740100000001000161",
        ),
        (
            Request::Rename {
                dir: t(),
                from: "a".into(),
                to: "b".into(),
            },
            "0000000b0800022f74000161000162",
        ),
        (
            Request::Move {
                from_dir: "/a".into(),
                names: vec!["x".into()],
                to_dir: "/b".into(),
            },
            "000000100900022f6100022f6200000001000178",
        ),
        // 新增（需要 FILE_DIRS）
        (
            Request::EmptyDirs {
                dir: t(),
                names: vec!["a".into()],
            },
            "0000000c0a00022f7400000001000161",
        ),
    ];
    for (request, expected) in &requests {
        let framed = request.frame().unwrap();
        assert_eq!(hex(&framed), *expected, "{request:?}");
        let body = Framer::new().push(&framed).unwrap().unwrap();
        assert_eq!(&Request::decode(&body).unwrap(), request);
    }
    // 答复没有新增：删除、重命名、移动成功回 Done，失败回 Failed（带原因）
    for (reply, expected) in [
        (Reply::Done, "0000000103"),
        (Reply::Ready, "0000000104"),
        (Reply::Failed("x".into()), "0000000405000178"),
        // 新增：空文件夹列表（只在对方发了 EmptyDirs 时才会出现）
        (
            Reply::Dirs(vec!["a/b".into()]),
            "0000000a06000000010003612f62",
        ),
    ] {
        let framed = reply.frame().unwrap();
        assert_eq!(hex(&framed), expected, "{reply:?}");
    }
    // 老被控端（只认 1–6）读到 7–9 就是“不认识的类型”：它的解码在这里等价于未知类型报错
    for kind in [7u8, 8, 9] {
        assert!(Request::decode(&[kind]).is_err(), "残缺的 {kind} 号请求");
    }
    assert!(Request::decode(&[10]).is_err(), "残缺的 10 号请求");
    assert!(Request::decode(&[11]).is_err());
}

#[test]
fn file_ops_capability_is_negotiated_away_for_old_peers() {
    // 位置一旦发布就不能变
    assert_eq!(Caps::FILE_OPS.0, 1 << 11);
    // 老控制端（没有这一位）：协商后的交集里没有，新被控端不会等它发删除请求，新控制端也不显示这些操作
    let old = Caps::H264.with(Caps::FILE_BROWSE);
    assert!(!Caps::ALL.common(old).has(Caps::FILE_OPS));
    // 两端都有才开
    assert!(Caps::ALL.common(Caps::FILE_OPS).has(Caps::FILE_OPS));
}

#[test]
fn explicit_limits_require_view_and_h264_on_both_ends() {
    let old = Caps::H264.with(Caps::VIEW_SIZE);
    let new = old.with(Caps::VIEW_LIMIT);
    assert_eq!(Caps::VIEW_LIMIT.0, 1 << 5);
    for caps in [
        old.common(new),
        Caps::H264.with(Caps::VIEW_LIMIT),
        Caps::VIEW_SIZE.with(Caps::VIEW_LIMIT),
    ] {
        assert!(!caps.supports_view_limit());
        assert_eq!(caps.view_request((0, 0xf001)), (0, 0));
        assert_eq!(caps.view_request((1280, 720)), (1280, 720));
    }
    assert_eq!(new.view_request((0, 0xf001)), (0, 0xf001));
    assert_eq!(new.view_request((0, 0xffff)), (0, 0));
}

#[test]
fn viewer_fps_requires_all_capabilities_on_both_ends() {
    assert_eq!(Caps::VIEW_FPS.0, 1 << 4);
    for required in [
        Caps::H264,
        Caps::VIEW_SIZE,
        Caps::HOST_STATS,
        Caps::VIEW_FPS,
    ] {
        let legacy = Caps(Caps::ALL.0 & !required.0);
        assert!(!Caps::ALL.common(legacy).supports_view_fps());
        assert!(!legacy.common(Caps::ALL).supports_view_fps());
    }
    assert!(Caps::ALL.common(Caps::ALL).supports_view_fps());
}

#[test]
fn only_the_exact_host_view_only_marker_is_restricted() {
    use peerdesk_core::proto::Purpose;
    let view = Purpose::from_bits(0x11);
    assert!(view.picture());
    for need in [Purpose::TERMINAL, Purpose::FILES, Purpose::SINGLE_FILE] {
        assert!(!view.covers(need));
    }
    assert!(view.covers(view));
    assert_eq!(view.0, 0x11);
    for bits in 0..=u8::MAX {
        assert_eq!(Purpose::from_bits(bits) == view, bits == 0x11);
    }
    assert_eq!(
        Purpose::from_bits(view.0 & 7),
        Purpose::PICTURE,
        "老端只认画面"
    );
    assert_eq!(
        Purpose::from_bits(0x13),
        Purpose::PICTURE.union(Purpose::TERMINAL)
    );
    let msg = Control::decode(&unhex(&format!("{ACCEPT}0011"))).unwrap();
    assert!(matches!(msg, Control::Accept { purpose, .. } if purpose == view));
    assert_eq!(hex(&msg.encode().unwrap()), format!("{ACCEPT}0011"));
}
