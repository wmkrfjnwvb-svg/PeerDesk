//! 实机问题的回归：同账号会话断线重连要用新票据，不能拿开始时那张（会被当成“密码错误”）。
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
use super::*;
use crate::controller::ScreenSink;
use crate::host::{self, Admission, HostOptions, PeerLease};
use crate::reason::Reason;
use crate::viewer::{drive_with, ViewEvent, ViewTarget, VisitOptions};
use crate::{Identity, NetError, Node};
use peerdesk_core::crypto::Policy;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use tokio::sync::{mpsc, watch};

struct Sink;
impl ScreenSink for Sink {
    fn present(&mut self, _: &peerdesk_core::frame::Picture) {}
}

/// `renewed` 是 `None` 表示用户填的密码；`Some(Ok)` 是账号服务器给的新票据。
struct Env {
    renewed: Option<Result<String, String>>,
    renewals: AtomicU32,
    events: Mutex<Vec<ViewEvent>>,
}

/// 用户填密码的环境：没有地方重新取凭证。
pub(in crate::viewer) fn password_env() -> Arc<dyn ViewEnv> {
    Arc::new(Arc::new(Env {
        renewed: None,
        renewals: AtomicU32::new(0),
        events: Mutex::default(),
    }))
}

impl ViewEnv for Arc<Env> {
    fn event(&self, event: ViewEvent) {
        self.events.lock().unwrap().push(event);
    }
    fn sink(&self) -> Box<dyn ScreenSink> {
        Box::new(Sink)
    }
    fn session(&self, id: &Identity, policy: &Policy, auth: Auth) -> SessionConfig {
        config(id, policy, auth)
    }
    fn clipboard(&self) -> Option<crate::clipsync::ClipboardHandle> {
        None
    }
    fn audio(&self) -> Option<crate::audio::AudioOut> {
        None
    }
    fn view(&self) -> Option<watch::Receiver<(u16, u16)>> {
        None
    }
    fn on_link(&self) -> Option<crate::controller::LinkHook> {
        None
    }
    fn record(&self) -> Option<crate::recorder::RecordSetup> {
        None
    }
    fn data_dir(&self) -> &Path {
        Path::new("")
    }
    fn renew(&self) -> Option<Renewal> {
        let result = self.renewed.clone()?;
        let env = Arc::clone(self);
        Some(Box::pin(async move {
            env.renewals.fetch_add(1, Ordering::Relaxed);
            result.map(|ticket| Renewed {
                auth: Auth::Password(ticket),
                account: None,
            })
        }))
    }
}

fn config(id: &Identity, policy: &Policy, auth: Auth) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "t".into(),
        caps: Caps(0).with(Caps::TRANSPORT_CC),
        policy: policy.clone(),
        auth,
        binding: Vec::new(),
    }
}

/// 被控端这一次认什么：密码，或者账号票据（当前、下一张）。
#[derive(Clone)]
enum Accepts {
    Password(&'static str),
    Tickets([String; 2]),
}

fn ticket(slot: u8, fill: char) -> String {
    format!("p{slot}.{}", fill.to_string().repeat(64))
}

/// 被控端按 `accepts` 依次接受连接：通过认证的会话随即按断网关掉，最后一条正常结束。
/// 返回访问的结果、每条连接认证通过没有、界面事件、换了几次票据。
async fn visit(
    secret: String,
    age: Duration,
    renewed: Option<Result<String, String>>,
    accepts: Vec<Accepts>,
) -> (
    Result<crate::viewer::Summary, NetError>,
    Vec<bool>,
    Arc<Env>,
) {
    let any = ([127, 0, 0, 1], 0).into();
    let policy = Policy::recommended();
    let (host_id, ctrl_id) = (Identity::generate().unwrap(), Identity::generate().unwrap());
    let host_node = Node::bind(any, &host_id, &policy).unwrap();
    let ctrl = Node::bind(any, &ctrl_id, &policy).unwrap();
    let target = ViewTarget::Addr {
        addr: host_node.local_addr().unwrap(),
        pin: None,
    };
    let env = Arc::new(Env {
        renewed,
        renewals: AtomicU32::new(0),
        events: Mutex::default(),
    });
    let passed = Mutex::new(Vec::new());
    let serve = async {
        let last = accepts.len();
        for (i, accept) in accepts.into_iter().enumerate() {
            let link = Arc::new(host_node.accept().await.unwrap().unwrap());
            let password = match &accept {
                Accepts::Password(p) => (*p).to_owned(),
                Accepts::Tickets(_) => "a-host-password".to_owned(),
            };
            let mut opts = HostOptions::new(
                config(&host_id, &policy, Auth::Password(password)),
                30,
                std::env::temp_dir(),
            );
            if let Accepts::Tickets(tickets) = accept {
                opts.peer_lease = PeerLease::new(tickets, 60);
            }
            let admitted = host::admit(Arc::clone(&link), opts, |_| async { Ok(()) }).await;
            let ok = matches!(admitted, Ok(Admission::Accepted(..)));
            passed.lock().unwrap().push(ok);
            if ok {
                // 等控制端也完成握手，再像断网一样断开
                tokio::time::sleep(Duration::from_millis(200)).await;
                link.close(if i + 1 == last {
                    crate::node::QUIT_REASON
                } else {
                    crate::node::FEEDBACK_LOST
                });
            }
        }
        std::future::pending::<()>().await;
    };
    let (_tx, input) = mpsc::channel(1);
    let options = VisitOptions {
        issued: Instant::now().checked_sub(age).unwrap(),
        ..VisitOptions::default()
    };
    let dynamic: Arc<dyn ViewEnv> = Arc::new(Arc::clone(&env));
    tokio::pin!(serve);
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::select! {
            () = &mut serve => unreachable!(),
            r = drive_with(
                &ctrl,
                &ctrl_id,
                &policy,
                target,
                Auth::Password(secret),
                dynamic,
                input,
                options,
            ) => r,
        }
    })
    .await
    .unwrap();
    // 控制端可能比被控端先知道被拒绝：等被控端记下最后一条；多出来的连接这时也会被记下
    let _ = tokio::time::timeout(Duration::from_millis(500), serve).await;
    let passed = passed.lock().unwrap().clone();
    (result, passed, env)
}

#[tokio::test]
async fn a_reconnect_uses_a_fresh_account_ticket() {
    // 两分钟后被控端只认新的两张
    let new = [ticket(1, 'c'), ticket(0, 'd')];
    let (_, passed, env) = visit(
        ticket(0, 'a'),
        Duration::from_secs(130),
        Some(Ok(ticket(1, 'c'))),
        vec![Accepts::Tickets(new)],
    )
    .await;
    // 已经旧了的票据在拨号时就换好，第一次就通过
    assert_eq!(passed, [true]);
    assert_eq!(env.renewals.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_rejected_ticket_is_renewed_within_the_same_visit() {
    let old = [ticket(0, 'a'), ticket(1, 'b')];
    let new = [ticket(1, 'c'), ticket(0, 'd')];
    let (result, passed, env) = visit(
        ticket(0, 'a'),
        Duration::ZERO,
        Some(Ok(ticket(1, 'c'))),
        vec![
            Accepts::Tickets(old),
            Accepts::Tickets(new.clone()),
            Accepts::Tickets(new),
        ],
    )
    .await;
    assert_eq!(passed, [true, false, true], "{result:?}");
    let events = env.events.lock().unwrap();
    let peers = events
        .iter()
        .filter(|e| matches!(e, ViewEvent::Peer(..)))
        .count();
    assert_eq!(peers, 2, "重连后会话恢复：{events:?}");
}

#[tokio::test]
async fn an_unobtainable_grant_says_so_instead_of_wrong_password() {
    let old = [ticket(0, 'a'), ticket(1, 'b')];
    let new = [ticket(1, 'c'), ticket(0, 'd')];
    let (result, passed, _) = visit(
        ticket(0, 'a'),
        Duration::ZERO,
        Some(Err("连不上账号服务器".into())),
        vec![
            Accepts::Tickets(old),
            Accepts::Tickets(new.clone()),
            Accepts::Tickets(new),
        ],
    )
    .await;
    assert_eq!(passed, [true, false, false]);
    let e = result.unwrap_err();
    assert_eq!(Reason::of_error(&e), Reason::AccountGrant, "{e}");
    assert!(e.to_string().contains("连不上账号服务器"), "{e}");
}

#[tokio::test]
async fn a_password_changed_mid_visit_is_reported_once() {
    let (result, passed, _) = visit(
        "first-password".into(),
        Duration::ZERO,
        None,
        vec![
            Accepts::Password("first-password"),
            Accepts::Password("second-password"),
            Accepts::Password("second-password"),
        ],
    )
    .await;
    // 只试一次：再试会让被控端因错误次数太多锁定
    assert_eq!(passed, [true, false]);
    let e = result.unwrap_err();
    assert_eq!(Reason::of_error(&e), Reason::PasswordChanged, "{e}");
}

#[tokio::test]
async fn a_mistyped_password_is_still_a_wrong_password() {
    let (result, passed, _) = visit(
        "typo-password".into(),
        Duration::ZERO,
        None,
        vec![
            Accepts::Password("first-password"),
            Accepts::Password("first-password"),
        ],
    )
    .await;
    assert_eq!(passed, [false]);
    assert_eq!(
        Reason::of_error(&result.unwrap_err()),
        Reason::WrongPassword
    );
}
