//! 远程重启、关机：真实 QUIC 会话（本机回环）加**假的执行器**。
//!
//! 绝对规则：这里没有任何真的重启、关机——执行器是记录调用次数的假货，真的执行器
//! （`peerdesk_platform::SystemPower`）只在随发布的客户端启动被控端的代码里构造。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::{Caps, Control, PowerAction, PowerOutcome};
use peerdesk_core::session::SessionConfig;
use peerdesk_net::controller::{self, ControllerOptions, LinkHook};
use peerdesk_net::demo::{CountSink, DemoDesktop};
use peerdesk_net::host::{self, HostOptions, InputSink};
use peerdesk_net::power::{
    self, PowerExecutor, PowerSetup, FAIL_SWITCHED_OFF, REFUSE_BUSY, REFUSE_DISABLED,
    REFUSE_UNSUPPORTED, REFUSE_VIEW_ONLY,
};
use peerdesk_net::stream::{read_control, read_kind, write_control, write_kind, StreamKind};
use peerdesk_net::{Identity, Link, Node};
use tokio::sync::mpsc;

/// 假的执行器：只数次数，记下做了什么，按设定成功或失败。
#[derive(Debug, Default)]
struct Fake {
    /// 执行器里 panic（测试执行线程异常结束的处理）。
    explode: AtomicBool,
    calls: AtomicUsize,
    actions: Mutex<Vec<PowerAction>>,
    fail: Mutex<Option<String>>,
}

impl PowerExecutor for Fake {
    fn execute(&self, action: PowerAction) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert!(!self.explode.load(Ordering::SeqCst), "假执行器按设定崩溃");
        self.actions.lock().unwrap().push(action);
        self.fail.lock().unwrap().clone().map_or(Ok(()), Err)
    }
}

struct NoInput;
impl InputSink for NoInput {
    fn inject(&mut self, _: &peerdesk_core::input::InputEvent) {}
}

fn session(id: &Identity, caps: Caps) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "test".into(),
        caps: caps.with(Caps::TRANSPORT_CC).with(Caps::FILE_BROWSE),
        policy: Policy::recommended(),
        auth: peerdesk_core::auth::Auth::Open,
        binding: Vec::new(),
    }
}

const DELAY: Duration = Duration::from_millis(400);

struct Rig {
    link: Arc<Link>,
    fake: Arc<Fake>,
    switch: Arc<AtomicBool>,
    notices: Arc<Mutex<Vec<(PowerAction, String)>>>,
    _tx: mpsc::Sender<peerdesk_core::input::InputEvent>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// 起一个会话。`with_power`：被控端有没有执行器；`input`：这次连接有没有输入权限；`switch`：开关初值。
async fn rig(with_power: bool, input: bool, switch: bool, returns: bool) -> Rig {
    rig_with(with_power, input, switch, returns, Caps::POWER).await
}

/// 同 [`rig`]，另外指定控制端声明的能力（测试“控制端没声明”的情况）。
async fn rig_with(
    with_power: bool,
    input: bool,
    switch: bool,
    returns: bool,
    ctrl_caps: Caps,
) -> Rig {
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let policy = Policy::recommended();
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let (host_link, ctrl_link) = (h.unwrap().unwrap(), c.unwrap());

    let fake = Arc::new(Fake::default());
    let enabled = Arc::new(AtomicBool::new(switch));
    let notices = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&notices);
    let mut opts = HostOptions::new(session(&host_id, Caps::H264), 30, std::env::temp_dir());
    opts.permissions.input = input;
    if with_power {
        let executor: Arc<dyn PowerExecutor> = fake.clone();
        opts.power = Some(
            PowerSetup::new(executor, Arc::clone(&enabled), returns)
                .with_delay(DELAY)
                .with_hold(DELAY)
                .with_notice(Arc::new(move |action, who| {
                    seen.lock().unwrap().push((action, who.to_owned()));
                })),
        );
    }
    let host_task = tokio::spawn(async move {
        let _ = host::serve(
            host_link,
            opts,
            Box::new(DemoDesktop::new(320, 180, 1)),
            Box::new(NoInput),
        )
        .await;
    });
    let slot: Arc<Mutex<Option<Arc<Link>>>> = Arc::new(Mutex::new(None));
    let put = Arc::clone(&slot);
    let (tx, rx) = mpsc::channel(4);
    let ctrl_task = tokio::spawn(async move {
        let _ = controller::run(
            ctrl_link,
            ControllerOptions {
                decoder: None,
                record: None,
                session: session(&ctrl_id, ctrl_caps),
                deadline_us: 200_000,
                duration: None,
                clipboard: None,
                on_established: None,
                on_link: Some(LinkHook(Arc::new(move |l| {
                    if let Some(l) = l {
                        *put.lock().unwrap() = Some(l);
                    }
                }))),
                view: None,
                on_quality: None,
                audio: None,
            },
            Box::new(CountSink::new()),
            rx,
            None,
        )
        .await;
    });
    let start = Instant::now();
    let link = loop {
        if let Some(l) = slot.lock().unwrap().clone() {
            break l;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "会话没有建立");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    Rig {
        link,
        fake,
        switch: enabled,
        notices,
        _tx: tx,
        tasks: vec![host_task, ctrl_task],
    }
}

/// 发请求，收集这次收到的所有答复（带每条到达的时间）。
async fn ask(rig: &Rig, action: PowerAction) -> Vec<(Instant, PowerOutcome)> {
    let got = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&got);
    power::request(&rig.link, action, move |o| {
        sink.lock().unwrap().push((Instant::now(), o));
    })
    .await
    .unwrap();
    let out = got.lock().unwrap().clone();
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn accepted_replies_first_then_runs_the_executor_exactly_once() {
    let rig = rig(true, true, true, true).await;
    let t0 = Instant::now();
    // request 在 Accepted 之后还会等一条可能的 Failed，所以放到后台，边等边看执行器
    let link = Arc::clone(&rig.link);
    let got = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&got);
    let asking = tokio::spawn(async move {
        power::request(&link, PowerAction::Restart, move |o| {
            sink.lock().unwrap().push((Instant::now(), o));
        })
        .await
        .unwrap();
    });
    // 答复很快到，此时执行器一次都没有被调用
    let start = Instant::now();
    while got.lock().unwrap().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(3), "没有收到答复");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (at, first) = got.lock().unwrap()[0].clone();
    assert_eq!(first, PowerOutcome::Accepted { returns: true });
    assert!(at.duration_since(t0) < DELAY, "答复应当先于执行到达");
    assert_eq!(
        rig.fake.calls.load(Ordering::SeqCst),
        0,
        "答复到达时还不该执行"
    );
    // 被控端的人收到通知（接受之后、执行之前）
    let start = Instant::now();
    while rig.notices.lock().unwrap().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(1), "没有通知");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(rig.notices.lock().unwrap()[0].0, PowerAction::Restart);
    // 等过延迟：恰好一次，而且是重启；再多等一阵不会有第二次
    tokio::time::sleep(DELAY + Duration::from_millis(400)).await;
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 1);
    assert_eq!(*rig.fake.actions.lock().unwrap(), [PowerAction::Restart]);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 1);
    asking.await.unwrap();
    assert_eq!(got.lock().unwrap().len(), 1, "成功时只有一条答复");
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_never_promises_the_host_comes_back() {
    let rig = rig(true, true, true, true).await;
    let replies = ask(&rig, PowerAction::Shutdown).await;
    assert_eq!(replies[0].1, PowerOutcome::Accepted { returns: false });
    assert_eq!(*rig.fake.actions.lock().unwrap(), [PowerAction::Shutdown]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_the_unattended_service_says_it_will_not_return() {
    let rig = rig(true, true, true, false).await;
    let replies = ask(&rig, PowerAction::Restart).await;
    assert_eq!(replies[0].1, PowerOutcome::Accepted { returns: false });
}

#[tokio::test(flavor = "multi_thread")]
async fn switch_off_refuses_with_a_reason_and_never_executes() {
    let rig = rig(true, true, false, true).await;
    let replies = ask(&rig, PowerAction::Restart).await;
    assert_eq!(
        replies.iter().map(|r| r.1.clone()).collect::<Vec<_>>(),
        [PowerOutcome::Refused {
            reason: REFUSE_DISABLED.into()
        }]
    );
    tokio::time::sleep(DELAY * 2).await;
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 0);
    assert!(rig.notices.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn view_only_sessions_are_refused_even_with_the_switch_on() {
    let rig = rig(true, false, true, true).await;
    let replies = ask(&rig, PowerAction::Shutdown).await;
    assert_eq!(
        replies[0].1,
        PowerOutcome::Refused {
            reason: REFUSE_VIEW_ONLY.into()
        }
    );
    tokio::time::sleep(DELAY * 2).await;
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn executor_failure_reaches_the_controller_with_the_reason_and_can_be_retried() {
    let rig = rig(true, true, true, true).await;
    *rig.fake.fail.lock().unwrap() = Some("Access denied（测试）".into());
    let replies = ask(&rig, PowerAction::Restart).await;
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[0].1, PowerOutcome::Accepted { returns: true });
    assert_eq!(
        replies[1].1,
        PowerOutcome::Failed {
            reason: "Access denied（测试）".into()
        }
    );
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 1);
    // 失败之后不再算“正在进行”，可以再试；这次成功
    *rig.fake.fail.lock().unwrap() = None;
    let replies = ask(&rig, PowerAction::Restart).await;
    assert_eq!(replies[0].1, PowerOutcome::Accepted { returns: true });
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_the_switch_off_during_the_wait_cancels_the_action() {
    let rig = rig(true, true, true, true).await;
    let link = Arc::clone(&rig.link);
    let got = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&got);
    let asking = tokio::spawn(async move {
        power::request(&link, PowerAction::Restart, move |o| {
            sink.lock().unwrap().push(o);
        })
        .await
        .unwrap();
    });
    while got.lock().unwrap().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    rig.switch.store(false, Ordering::SeqCst);
    asking.await.unwrap();
    assert_eq!(
        got.lock().unwrap()[1],
        PowerOutcome::Failed {
            reason: FAIL_SWITCHED_OFF.into()
        }
    );
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_request_while_one_is_pending_is_refused() {
    let rig = rig(true, true, true, true).await;
    let link = Arc::clone(&rig.link);
    let first = tokio::spawn(async move {
        power::request(&link, PowerAction::Restart, |_| {})
            .await
            .unwrap();
    });
    tokio::time::sleep(DELAY / 4).await;
    let second = ask(&rig, PowerAction::Shutdown).await;
    assert_eq!(
        second[0].1,
        PowerOutcome::Refused {
            reason: REFUSE_BUSY.into()
        }
    );
    first.await.unwrap();
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_an_executor_does_not_advertise_power() {
    let rig = rig(false, true, true, true).await;
    assert!(!rig.link.peer_caps().has(Caps::POWER));
    let err = power::request(&rig.link, PowerAction::Restart, |_| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("不支持"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_with_an_executor_advertises_power_even_when_the_switch_is_off() {
    let rig = rig(true, true, false, true).await;
    assert!(rig.link.peer_caps().has(Caps::POWER));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_controller_that_never_negotiated_power_is_refused_on_a_raw_stream() {
    // 控制端没声明能力位，协商出来就没有；绕过 `request` 的检查直接开流也不行
    let rig = rig_with(true, true, true, true, Caps::H264).await;
    assert!(!rig.link.peer_caps().has(Caps::POWER));
    let (mut send, mut recv) = rig.link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Power).await.unwrap();
    write_control(
        &mut send,
        &Control::PowerRequest {
            action: PowerAction::Restart,
        },
    )
    .await
    .unwrap();
    let Control::PowerReply { outcome } = read_control(&mut recv).await.unwrap() else {
        panic!("应当是电源答复");
    };
    assert_eq!(
        outcome,
        PowerOutcome::Refused {
            reason: REFUSE_UNSUPPORTED.into()
        }
    );
    tokio::time::sleep(DELAY * 2).await;
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_first_message_on_the_power_stream_ends_the_stream_without_acting() {
    let rig = rig(true, true, true, true).await;
    let (mut send, mut recv) = rig.link.open_stream().await.unwrap();
    write_kind(&mut send, StreamKind::Power).await.unwrap();
    write_control(&mut send, &Control::Ping { nonce: 1 })
        .await
        .unwrap();
    assert!(read_control(&mut recv).await.is_err());
    tokio::time::sleep(DELAY * 2).await;
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashing_executor_is_reported_as_a_failure_and_the_busy_flag_is_released() {
    let rig = rig(true, true, true, true).await;
    rig.fake.explode.store(true, Ordering::SeqCst);
    let replies = ask(&rig, PowerAction::Restart).await;
    assert!(
        matches!(&replies[1].1, PowerOutcome::Failed { reason } if reason.contains("异常结束")),
        "{replies:?}"
    );
    rig.fake.explode.store(false, Ordering::SeqCst);
    let replies = ask(&rig, PowerAction::Restart).await;
    assert_eq!(replies[0].1, PowerOutcome::Accepted { returns: true });
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_successful_hand_off_new_requests_are_accepted_again_once_the_hold_ends() {
    let rig = rig(true, true, true, true).await;
    let _ = ask(&rig, PowerAction::Restart).await;
    // 刚交给系统：还在“进行中”
    let again = ask(&rig, PowerAction::Restart).await;
    assert_eq!(
        again[0].1,
        PowerOutcome::Refused {
            reason: REFUSE_BUSY.into()
        }
    );
    // 机器没有真的关（假的执行器什么也没做）：过了等待时间可以再来
    tokio::time::sleep(DELAY * 3).await;
    let later = ask(&rig, PowerAction::Restart).await;
    assert_eq!(later[0].1, PowerOutcome::Accepted { returns: true });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_answers_with_the_wrong_message_is_a_protocol_error() {
    // 一个假的被控端：认下电源流，却回一条不相干的消息
    let any: SocketAddr = ([127, 0, 0, 1], 0).into();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let policy = Policy::recommended();
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl_node = Node::bind(any, &ctrl_id, &policy).unwrap();
    let addr = host_node.local_addr().unwrap();
    let pin = host_id.fingerprint();
    let (c, h) = tokio::join!(ctrl_node.connect(addr, Some(&pin)), host_node.accept());
    let (host_link, ctrl_link) = (h.unwrap().unwrap(), c.unwrap());
    ctrl_link.set_peer_caps(Caps::POWER);
    tokio::spawn(async move {
        let (mut send, mut recv) = host_link.accept_stream().await.unwrap();
        let _ = read_kind(&mut recv).await.unwrap();
        let _ = read_control(&mut recv).await.unwrap();
        write_control(&mut send, &Control::Pong { nonce: 1 })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
    });
    let err = power::request(&ctrl_link, PowerAction::Restart, |_| {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("答复不对"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_controller_that_hangs_up_before_the_reply_does_not_leave_the_host_stuck_busy() {
    let rig = rig(true, true, true, true).await;
    // 控制端发了请求，却不愿意收答复（对这条流发 STOP_SENDING）：被控端写不出“已接受”
    let (mut send, mut recv) = rig.link.open_stream().await.unwrap();
    recv.stop(0u32.into()).unwrap();
    write_kind(&mut send, StreamKind::Power).await.unwrap();
    write_control(
        &mut send,
        &Control::PowerRequest {
            action: PowerAction::Restart,
        },
    )
    .await
    .unwrap();
    // 没有答复，就不能留下“正在进行”，更不能执行
    tokio::time::sleep(DELAY * 2).await;
    assert_eq!(rig.fake.calls.load(Ordering::SeqCst), 0);
    let replies = ask(&rig, PowerAction::Restart).await;
    assert_eq!(replies[0].1, PowerOutcome::Accepted { returns: true });
}
