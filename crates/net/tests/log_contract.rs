//! 实机日志的约定：一场真实的会话里两端都要写出 `docs/research/log-contract.md` 列的行，字段和文档里的例子一样。
//! 单独一个测试程序：它要占住全局的日志出口。
#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use peerdesk_core::crypto::Policy;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::{self, ControllerOptions};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::{Identity, Node};
use tokio::sync::mpsc;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Keep;

impl log::Log for Keep {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        LINES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(record.args().to_string());
    }
    fn flush(&self) {}
}

struct NoInput;
impl InputSink for NoInput {
    fn inject(&mut self, _: &InputEvent) {}
}

fn config(id: &Identity, policy: &Policy) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: Caps::H264
            .with(Caps::TRANSPORT_CC)
            .with(Caps::FEC_RS)
            .with(Caps::INPUT_STAMP)
            .with(Caps::STAGE_TIMING)
            .with(Caps::SHARP_START),
        policy: policy.clone(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

/// 行名（带角色）和它的字段，按出现的先后。
fn shape(line: &str) -> Option<(String, Vec<String>)> {
    let (name, rest) = line.split_once(" v=1 ")?;
    // 带空格的值都在引号里
    let mut bare = String::new();
    for (i, piece) in rest.split('"').enumerate() {
        bare.push_str(if i % 2 == 0 { piece } else { "x" });
    }
    let keys: Vec<String> = bare
        .split(' ')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, _)| k.to_owned())
        .collect();
    let role = bare
        .split(' ')
        .find_map(|kv| kv.strip_prefix("role="))
        .map_or_else(String::new, |role| format!(" {role}"));
    Some((format!("{name}{role}"), keys))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_writes_every_line_the_contract_promises() {
    log::set_boxed_logger(Box::new(Keep)).unwrap();
    log::set_max_level(log::LevelFilter::Info);
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let any = ([127, 0, 0, 1], 0).into();
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let (addr, pin) = (host_node.local_addr().unwrap(), host_id.fingerprint());
    let (ctrl, host) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let dir = std::env::temp_dir().join(format!("peerdesk-contract-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let host_task = tokio::spawn(host::serve(
        host.unwrap().unwrap(),
        HostOptions::new(config(&host_id, &policy), 30, dir),
        Box::new(DemoDesktop::new(1280, 720, 1)),
        Box::new(NoInput),
    ));
    let (_input, rx) = mpsc::channel(1);
    controller::run(
        ctrl.unwrap(),
        ControllerOptions {
            session: config(&ctrl_id, &policy),
            deadline_us: host::FRAME_DEADLINE_US,
            duration: Some(Duration::from_millis(2_500)),
            decoder: None,
            record: None,
            clipboard: None,
            on_established: None,
            on_link: None,
            view: None,
            on_quality: None,
            audio: None,
        },
        Box::new(CountSink::new()),
        rx,
        None,
    )
    .await
    .unwrap();
    host_task.await.unwrap().unwrap();

    let doc = include_str!("../../../docs/research/log-contract.md");
    let promised: BTreeMap<_, _> = doc.lines().filter_map(shape).collect();
    let lines = LINES.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let written: BTreeMap<_, _> = lines
        .iter()
        .filter_map(|l| shape(l).map(|s| (s, l)))
        .map(|((name, keys), line)| (name, (keys, line)))
        .collect();
    let mut stale = Vec::new();
    let checked = [
        "session host",
        "session controller",
        "low_latency host",
        "low_latency controller",
        "machine",
        "host_start",
        "view_start",
        "host_10s_encode",
        "host_10s_send",
        "host_10s_mechanisms",
        "host_10s_input",
        "view_10s",
        "view_10s_input",
        "session_end host",
        "session_end controller",
    ];
    // 文档说了哪些例子核对过：分在两段里，和这里的名单一致
    let (_, examples) = doc.split_once("**测试核对过的**").unwrap();
    let (verified, by_hand) = examples.split_once("**手写的，没有测试核对**").unwrap();
    let names = |part: &str| -> Vec<String> {
        part.lines()
            .filter_map(shape)
            .map(|(name, _)| name)
            .collect()
    };
    assert_eq!(
        names(verified),
        checked,
        "文档里“核对过的”和这里的名单不一样"
    );
    assert!(names(by_hand)
        .iter()
        .all(|n| !checked.contains(&n.as_str())));
    for name in checked {
        let Some((keys, line)) = written.get(name) else {
            panic!("没有写 {name}：{lines:#?}");
        };
        if promised.get(name) != Some(keys) {
            stale.push((*line).clone());
        }
    }
    assert!(
        stale.is_empty(),
        "文档里的例子和实际不一样，换成这些：\n{}",
        stale.join("\n")
    );
    // 两端的行按会话号对得起来
    let sid = |name: &str| {
        let line = written.get(name).unwrap().1;
        line.split(' ').find(|kv| kv.starts_with("sid=")).unwrap()
    };
    assert_eq!(sid("host_start"), sid("view_start"));
}
