//! 中继要用户同意（`docs/design/peerdesk/pages/relay.md`）：只在直连之间选路；打不通时按“打不通时”的设置
//! 问用户、直接用或不用中继。全部用真实的 QUIC、UDP 和中继跑在回环上。
//!
//! 测试扮演信令服务器（按需要给出对方地址、打洞方式和一张真的中继票据）和被控端（接上中继、回应探测、
//! 接受连接）。“直连打不通”是让服务器给一个不回应的地址；“中继比直连快”是在直连前面放一个加延迟的转发器。
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::billing::PUBLIC_ACCOUNT;
use peerdesk_core::crypto::Policy;
use peerdesk_core::paths::PING_LEN;
use peerdesk_core::proto::{Caps, Channel};
use peerdesk_core::relay::RELAY_HEADER;
use peerdesk_core::session::SessionConfig;
use peerdesk_core::signal::{Nat, PunchInfo, PunchPlan, RelayGrant, SignalMsg};
use peerdesk_net::controller::ScreenSink;
use peerdesk_net::host::{self, Admission, HostOptions, PeerLease};
use peerdesk_net::node::Subscription;
use peerdesk_net::reason::Reason;
use peerdesk_net::rendezvous::{
    dial_with, AskRelay, Dialed, Lookup, Path, PathPolicy, RelayAnswer, RelayConsent,
    RelayQuestion, Server, Shim,
};
use peerdesk_net::service::{sign_ticket, RelayService};
use peerdesk_net::stream::{read_kind, read_signal, write_signal};
use peerdesk_net::viewer::{self, ViewEnv, ViewTarget, VisitOptions};
use peerdesk_net::{Fingerprint, Identity, Link, NetError, Node};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, watch};

fn any() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

/// 服务器对中继的说明（原样交给问题）。
const NOTE: &str = "免费通道";

/// 一个假信令服务器：对每个请求都回 `reply`。
fn fake_server(reply: SignalMsg) -> Server {
    fake_server_with(move || std::future::ready(reply.clone()))
}

/// 一个假信令服务器：每个请求都用 `reply` 现做一个回答。
fn fake_server_with<F, R>(reply: F) -> Server
where
    F: Fn() -> R + Clone + Send + Sync + 'static,
    R: std::future::Future<Output = SignalMsg> + Send + 'static,
{
    let id = Identity::generate().unwrap();
    let node = Node::bind(any(), &id, &Policy::recommended()).unwrap();
    let server = Server {
        addr: node.local_addr().unwrap().into(),
        pin: Some(id.fingerprint()),
    };
    tokio::spawn(async move {
        while let Some(link) = node.accept().await {
            // 控制端半路取消的握手（会话已结束，不用再刷新节点）不算服务器出错
            let Ok(link) = link else { continue };
            let reply = reply.clone();
            tokio::spawn(async move {
                let Ok((mut send, mut recv)) = link.accept_stream().await else {
                    return;
                };
                if read_kind(&mut recv).await.is_err() {
                    return;
                }
                while read_signal(&mut recv).await.is_ok() {
                    if write_signal(&mut send, &reply().await).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    server
}

/// 被控端、中继和控制端。
struct Lab {
    relay: Arc<RelayService>,
    host_fp: Fingerprint,
    host_addr: SocketAddr,
    /// 被控端接受到的连接。
    accepted: mpsc::Receiver<Link>,
    /// 控制端这一侧的中继票据（服务器交给控制端的）。
    grant: RelayGrant,
    ctrl: Node,
    nonce: [u8; 16],
    host_id: Identity,
    ctrl_id: Identity,
    _host: Arc<Node>,
    _host_shim: Shim,
    _host_sub: Subscription,
}

/// 起中继和被控端：被控端接上中继（像 `rendezvous::answer` 那样），为这次的暗号回应探测，接受连接。
/// 每个测试用自己的暗号：测试并行运行，探测包可能落到别的测试的端口上。
async fn lab(nonce: [u8; 16]) -> Lab {
    let policy = Policy::recommended();
    let relay = Arc::new(RelayService::start(any(), None).await.unwrap());
    let ctrl_id = Identity::generate().unwrap();
    let ctrl = Node::bind(any(), &ctrl_id, &policy).unwrap();
    let (session, ticket) = sign_ticket(relay.key(), &ctrl_id.fingerprint(), PUBLIC_ACCOUNT, false);
    let relay_addr = relay.addr();
    let grant = |side| RelayGrant {
        addr: relay_addr,
        session,
        side,
        ticket,
    };
    let host_id = Identity::generate().unwrap();
    let host = Arc::new(Node::bind(any(), &host_id, &policy).unwrap());
    let host_addr = host.local_addr().unwrap();
    let host_sub = host.subscribe(nonce);
    let host_shim = Shim::start(grant(1), Some(host_addr)).await.unwrap();
    let (tx, accepted) = mpsc::channel(4);
    let keep = Arc::clone(&host);
    tokio::spawn(async move {
        while let Some(link) = keep.accept().await {
            if let Ok(link) = link {
                let _ = tx.send(link).await;
            }
        }
    });
    Lab {
        relay,
        host_fp: host_id.fingerprint(),
        host_addr,
        accepted,
        grant: grant(0),
        ctrl,
        nonce,
        host_id,
        ctrl_id,
        _host: host,
        _host_shim: host_shim,
        _host_sub: host_sub,
    }
}

impl Lab {
    /// 服务器告诉控制端：对方的公网地址是 `addr`，两端的 NAT 是 `nat`，中继用这张票据。
    fn server(&self, addr: SocketAddr, nat: Nat) -> Server {
        fake_server(SignalMsg::Peer {
            device: self.host_fp,
            addr,
            locals: vec![],
            // 和被控端的 IP 不同：不试局域网地址
            you: "127.0.0.2:1".parse().unwrap(),
            punch: PunchInfo {
                nonce: self.nonce,
                me: nat,
                peer: nat,
            },
            relay: Some(self.grant),
            note: NOTE.into(),
        })
    }

    /// 直连打不通：服务器给的地址上的端口什么都不回（两端都是难打洞的 NAT，不试多端口打洞）。
    /// 返回服务器和那个端口（要留着它）。
    async fn blocked(&self) -> (Server, UdpSocket) {
        let silent = UdpSocket::bind(any()).await.unwrap();
        let server = self.server(silent.local_addr().unwrap(), Nat::Hard);
        (server, silent)
    }

    /// 同 [`Self::blocked`]，但和真的服务器一样：每次请求都发一张新的中继票据，被控端跟着接上那一次会话。
    async fn blocked_renewing(&self) -> (Server, UdpSocket) {
        let silent = UdpSocket::bind(any()).await.unwrap();
        let addr = silent.local_addr().unwrap();
        let (relay, device, host_addr, nonce) = (
            Arc::clone(&self.relay),
            self.host_fp,
            self.host_addr,
            self.nonce,
        );
        let caller = self.ctrl_id.fingerprint();
        let shims = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let server = fake_server_with(move || {
            let (relay, shims) = (Arc::clone(&relay), Arc::clone(&shims));
            async move {
                let (session, ticket) = sign_ticket(relay.key(), &caller, PUBLIC_ACCOUNT, false);
                let grant = |side| RelayGrant {
                    addr: relay.addr(),
                    session,
                    side,
                    ticket,
                };
                let shim = Shim::start(grant(1), Some(host_addr)).await.unwrap();
                shims.lock().await.push(shim);
                SignalMsg::Peer {
                    device,
                    addr,
                    locals: vec![],
                    you: "127.0.0.2:1".parse().unwrap(),
                    punch: PunchInfo {
                        nonce,
                        me: Nat::Hard,
                        peer: Nat::Hard,
                    },
                    relay: Some(grant(0)),
                    note: NOTE.into(),
                }
            }
        });
        (server, silent)
    }

    async fn dial(
        &self,
        server: &Server,
        policy: PathPolicy,
        consent: &RelayConsent,
    ) -> Result<Dialed, NetError> {
        dial_with(
            &self.ctrl,
            &[*server],
            &Lookup::Device(self.host_fp),
            policy,
            "",
            consent,
        )
        .await
    }

    /// 中继为这次会话转发的包数和字节数。
    fn relayed(&self) -> (u64, u64) {
        self.relay
            .usage(&self.grant.session)
            .map_or((0, 0), |u| (u.packets, u.bytes))
    }

    /// 被控端在 `within` 内有没有接受到连接。
    async fn host_accepts(&mut self, within: Duration) -> Option<Link> {
        tokio::time::timeout(within, self.accepted.recv())
            .await
            .ok()
            .flatten()
    }
}

/// 问用户的回调：记下问题，按 `answer` 回答；`None` 表示不回答就走了（发送端丢掉）。
fn asker(answer: Option<RelayAnswer>) -> (RelayConsent, Arc<Mutex<Vec<RelayQuestion>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let ask = AskRelay(Arc::new(move |question| {
        log.lock().unwrap().push(question);
        let (tx, rx) = oneshot::channel();
        if let Some(answer) = answer {
            tx.send(answer).unwrap();
        }
        rx
    }));
    (RelayConsent::Ask(ask), asked)
}

/// 一个 UDP 转发器（模拟路上的网络）：发到它的包过 `delay` 转给 `target`，回包同样延迟后转回；
/// 长度超过 `max_len` 的包丢掉（两个方向都是）。
async fn path_via(target: SocketAddr, delay: Duration, max_len: usize) -> SocketAddr {
    let front = Arc::new(UdpSocket::bind(any()).await.unwrap());
    let back = Arc::new(UdpSocket::bind(any()).await.unwrap());
    let addr = front.local_addr().unwrap();
    let client = Arc::new(Mutex::new(None::<SocketAddr>));
    let later = move |socket: Arc<UdpSocket>, data: Vec<u8>, to: SocketAddr| {
        if data.len() > max_len {
            return;
        }
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = socket.send_to(&data, to).await;
        });
    };
    let (f, b, c) = (Arc::clone(&front), Arc::clone(&back), Arc::clone(&client));
    tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        while let Ok((n, from)) = f.recv_from(&mut buf).await {
            *c.lock().unwrap() = Some(from);
            later(Arc::clone(&b), buf[..n].to_vec(), target);
        }
    });
    tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        while let Ok((n, _)) = back.recv_from(&mut buf).await {
            let to = *client.lock().unwrap();
            if let Some(to) = to {
                later(Arc::clone(&front), buf[..n].to_vec(), to);
            }
        }
    });
    addr
}

async fn echo(dialed: &Dialed, host_link: &Link) {
    dialed.link.send(Channel::Video, b"ping").unwrap();
    assert_eq!(host_link.recv().await.unwrap().1, b"ping");
    host_link.send(Channel::Video, &[7u8; 1000]).unwrap();
    assert_eq!(dialed.link.recv().await.unwrap().1, vec![7u8; 1000]);
}

/// 中继比直连快得多（以前快 30 ms 以上就自动换中继）：默认仍选直连，两个往返都带出来给工具条提建议。
#[tokio::test(flavor = "multi_thread")]
async fn a_faster_relay_does_not_win_over_direct() {
    let mut lab = lab([31; 16]).await;
    // 直连单程多 40 ms（往返约 80 ms），中继在回环上不到 1 ms
    let slow = path_via(lab.host_addr, Duration::from_millis(40), usize::MAX).await;
    let server = lab.server(slow, Nat::Unknown);
    let (consent, asked) = asker(Some(RelayAnswer::Use));
    let dialed = lab.dial(&server, PathPolicy::Auto, &consent).await.unwrap();
    assert_eq!(dialed.path, Path::Direct, "{}", dialed.report);
    assert_eq!(dialed.link.remote_addr(), slow);
    assert!(dialed.shim.is_none() && dialed.relay_session.is_none());
    let (direct, relay) = (
        dialed.rtts.direct_us.unwrap(),
        dialed.rtts.relay_us.unwrap(),
    );
    assert!(direct >= 70_000, "直连往返 {direct} us");
    assert!(relay + 30_000 < direct, "中继 {relay} us，直连 {direct} us");
    assert!(dialed.rtts.relay_faster(), "工具条该建议改用中继");
    assert_eq!(dialed.rtt_us, Some(direct));
    assert!(asked.lock().unwrap().is_empty(), "直连通了，不问");
    let host_link = lab.host_accepts(Duration::from_secs(5)).await.unwrap();
    echo(&dialed, &host_link).await;
}

/// 实机问题：断线重连时网络还没恢复，直连、中继都没有回应，却弹窗问用户要不要用中继（同意了也连不上，
/// 不理它 60 秒后整个会话结束）。中继没回应时不问，报一个可以重试的错；中继有回应时照常问。
#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_does_not_ask_for_an_unreachable_relay() {
    for (relay_dead, nonce) in [(true, 41), (false, 42)] {
        let mut lab = lab([nonce; 16]).await;
        let dead = UdpSocket::bind(any()).await.unwrap();
        if relay_dead {
            lab.grant.addr = dead.local_addr().unwrap();
        }
        let (server, _silent) = lab.blocked().await;
        let (consent, asked) = asker(Some(RelayAnswer::Use));
        let RelayConsent::Ask(ask) = consent else {
            panic!("{consent:?}");
        };
        let consent = RelayConsent::AskWhenReachable(ask);
        let dialed = lab.dial(&server, PathPolicy::Auto, &consent).await;
        if relay_dead {
            let e = dialed.unwrap_err();
            assert_eq!(Reason::of_error(&e), Reason::NoRoute, "{e}");
            assert!(asked.lock().unwrap().is_empty(), "中继不通，不问");
        } else {
            assert_eq!(dialed.unwrap().path, Path::Relay);
            assert_eq!(asked.lock().unwrap().len(), 1);
        }
    }
}

/// 桌面界面的最小替身：账号服务器随时能给一张新票据，数一数换了几次。
struct Account {
    ticket: String,
    renewals: AtomicU32,
}

struct NoScreen;
impl ScreenSink for NoScreen {
    fn present(&mut self, _: &peerdesk_core::frame::Picture) {}
}

fn session(id: &Identity, auth: Auth) -> SessionConfig {
    SessionConfig {
        device_id: id.device_id(),
        region: "t".into(),
        caps: Caps(0).with(Caps::TRANSPORT_CC),
        policy: Policy::recommended(),
        auth,
        binding: Vec::new(),
    }
}

struct Desk(Arc<Account>);
impl ViewEnv for Desk {
    fn event(&self, _: viewer::ViewEvent) {}
    fn sink(&self) -> Box<dyn ScreenSink> {
        Box::new(NoScreen)
    }
    fn session(&self, id: &Identity, _: &Policy, auth: Auth) -> SessionConfig {
        session(id, auth)
    }
    fn clipboard(&self) -> Option<peerdesk_net::clipsync::ClipboardHandle> {
        None
    }
    fn audio(&self) -> Option<peerdesk_net::audio::AudioOut> {
        None
    }
    fn view(&self) -> Option<watch::Receiver<(u16, u16)>> {
        None
    }
    fn on_link(&self) -> Option<peerdesk_net::controller::LinkHook> {
        None
    }
    fn record(&self) -> Option<peerdesk_net::recorder::RecordSetup> {
        None
    }
    fn data_dir(&self) -> &std::path::Path {
        std::path::Path::new("")
    }
    fn renew(&self) -> Option<viewer::Renewal> {
        let account = Arc::clone(&self.0);
        Some(Box::pin(async move {
            account.renewals.fetch_add(1, Ordering::Relaxed);
            Ok(viewer::Renewed {
                auth: Auth::Password(account.ticket.clone()),
                account: None,
            })
        }))
    }
}

/// 实机问题（2027-01-02 05:06）：断线后直连打不通，用户同意用中继，两条中继连接都拿着过期票据被当成
/// “密码错误”，会话就此没有下文。中继上重连也要换新票据、在同一次访问里接上，而且不再问一遍。
#[tokio::test(flavor = "multi_thread")]
async fn a_relayed_reconnect_gets_a_fresh_ticket_without_asking_again() {
    let ticket = |slot: u8, fill: &str| format!("p{slot}.{}", fill.repeat(64));
    let mut lab = lab([43; 16]).await;
    let (server, _silent) = lab.blocked_renewing().await;
    let (consent, asked) = asker(Some(RelayAnswer::Use));
    let account = Arc::new(Account {
        ticket: ticket(1, "c"),
        renewals: AtomicU32::new(0),
    });
    let old = [ticket(0, "a"), ticket(1, "b")];
    let new = [ticket(1, "c"), ticket(0, "d")];
    let passed = Mutex::new(Vec::new());
    let host = async {
        for (i, lease) in [old, new.clone(), new].into_iter().enumerate() {
            let link = Arc::new(lab.accepted.recv().await.unwrap());
            let mut opts = HostOptions::new(
                session(&lab.host_id, Auth::Password("a-host-password".into())),
                30,
                std::env::temp_dir(),
            );
            opts.peer_lease = PeerLease::new(lease, 60);
            let admitted = host::admit(Arc::clone(&link), opts, |_| async { Ok(()) }).await;
            let ok = matches!(admitted, Ok(Admission::Accepted(..)));
            passed.lock().unwrap().push(ok);
            if ok {
                tokio::time::sleep(Duration::from_millis(300)).await;
                link.close(if i == 2 {
                    peerdesk_net::node::QUIT_REASON
                } else {
                    "connection lost: media feedback timeout"
                });
            }
        }
        std::future::pending::<()>().await;
    };
    let (_tx, input) = mpsc::channel(1);
    let options = VisitOptions {
        consent,
        ..VisitOptions::default()
    };
    let target = ViewTarget::Device {
        server,
        device: Lookup::Device(lab.host_fp),
        policy: PathPolicy::Auto,
        account: String::new(),
    };
    let policy = Policy::recommended();
    let result = tokio::time::timeout(Duration::from_secs(40), async {
        tokio::select! {
            () = host => unreachable!(),
            r = viewer::drive_with(
                &lab.ctrl,
                &lab.ctrl_id,
                &policy,
                target,
                Auth::Password(ticket(0, "a")),
                Arc::new(Desk(Arc::clone(&account))),
                input,
                options,
            ) => r,
        }
    })
    .await
    .unwrap();
    assert_eq!(*passed.lock().unwrap(), [true, false, true], "{result:?}");
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(account.renewals.load(Ordering::Relaxed), 1);
    assert_eq!(asked.lock().unwrap().len(), 1, "同意过一次就不再问");
}

/// 打不通时问用户：同意就走中继。问题里带着设备、直连失败的原因、中继往返和服务器的说明。
#[tokio::test(flavor = "multi_thread")]
async fn blocked_then_asked_and_agreed_uses_the_relay() {
    let mut lab = lab([32; 16]).await;
    let (server, _silent) = lab.blocked().await;
    let (consent, asked) = asker(Some(RelayAnswer::Use));
    let dialed = lab.dial(&server, PathPolicy::Auto, &consent).await.unwrap();
    assert_eq!(dialed.path, Path::Relay);
    assert_eq!(dialed.relay_session, Some(lab.grant.session));
    assert_eq!(dialed.rtts.direct_us, None);
    assert!(dialed.rtts.relay_us.is_some() && !dialed.rtts.relay_faster());
    assert_eq!(dialed.rtt_us, dialed.rtts.relay_us);
    let questions = asked.lock().unwrap().clone();
    assert_eq!(questions.len(), 1, "只问一次");
    let q = &questions[0];
    assert_eq!(q.device, lab.host_fp);
    assert!(q.direct_error.contains("对称型"), "{}", q.direct_error);
    assert_eq!(q.plan, PunchPlan::Skip);
    assert_eq!(q.relay_rtt_us, dialed.rtts.relay_us);
    assert_eq!(q.relay_note, NOTE);
    assert!(
        dialed.direct_error.as_deref() == Some(q.direct_error.as_str()),
        "{:?}",
        dialed.direct_error
    );
    let host_link = lab.host_accepts(Duration::from_secs(5)).await.unwrap();
    echo(&dialed, &host_link).await;
}

/// 打不通时问用户：拒绝、或者没回答就走了（关了窗口），都结束这次连接，失败分类是“没同意用中继”，
/// 没有建立中继连接（中继只转发过探测包）。
#[tokio::test(flavor = "multi_thread")]
async fn declining_the_relay_ends_the_attempt_without_a_relay_connection() {
    for (answer, nonce) in [(Some(RelayAnswer::Decline), 33), (None, 34)] {
        let mut lab = lab([nonce; 16]).await;
        let (server, _silent) = lab.blocked().await;
        let (consent, asked) = asker(answer);
        let e = lab
            .dial(&server, PathPolicy::Auto, &consent)
            .await
            .unwrap_err();
        assert!(matches!(e, NetError::RelayDeclined(_)), "{e:?}");
        assert_eq!(Reason::of_error(&e), Reason::RelayDeclined);
        let text = e.to_string();
        assert!(
            text.contains("用户没有同意") && text.contains("对称型"),
            "原因写清楚：{text}"
        );
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(lab.host_accepts(Duration::from_millis(500)).await.is_none());
        // 中继只转发过探测包（ping、pong 每个都是固定长度），没有 QUIC 握手（握手包至少 1200 字节）
        let (packets, bytes) = lab.relayed();
        assert!(packets > 0, "探测时量了中继往返");
        let probe = u64::try_from(RELAY_HEADER + PING_LEN).unwrap();
        assert!(bytes <= packets * probe, "{packets} 个包 {bytes} 字节");
    }
}

/// 设置成“不用中继”（只走直连）和没人能回答的连接（命令行、MCP 设成“每次询问”）：都不碰中继。
/// 前者报直连失败的原因；后者报“没同意用中继”，并说明怎么打开。
#[tokio::test(flavor = "multi_thread")]
async fn refusing_the_relay_does_not_touch_it() {
    let lab = lab([35; 16]).await;
    let (server, _silent) = lab.blocked().await;
    let e = lab
        .dial(&server, PathPolicy::DirectOnly, &RelayConsent::Allow)
        .await
        .unwrap_err();
    assert_eq!(Reason::of_error(&e), Reason::NoRoute, "{e}");
    let hint = "命令行可以加参数允许中继，或在设置里改成自动用中继";
    let e = lab
        .dial(&server, PathPolicy::Auto, &RelayConsent::Deny(hint.into()))
        .await
        .unwrap_err();
    assert_eq!(Reason::of_error(&e), Reason::RelayDeclined, "{e}");
    let text = e.to_string();
    assert!(text.contains(hint) && text.contains("对称型"), "{text}");
    assert_eq!(lab.relayed(), (0, 0), "控制端没有接上中继");
}

/// 用户要求只走中继时不用问；允许（设置成自动用中继）时打不通直接用中继。
#[tokio::test(flavor = "multi_thread")]
async fn relay_only_and_allow_do_not_ask() {
    let (consent, asked) = asker(Some(RelayAnswer::Decline));
    for (policy, consent, nonce) in [
        (PathPolicy::RelayOnly, consent, 36),
        (PathPolicy::Auto, RelayConsent::Allow, 37),
    ] {
        let mut lab = lab([nonce; 16]).await;
        let (server, _silent) = lab.blocked().await;
        let dialed = lab.dial(&server, policy, &consent).await.unwrap();
        assert_eq!(dialed.path, Path::Relay, "{policy:?}");
        let host_link = lab.host_accepts(Duration::from_secs(5)).await.unwrap();
        echo(&dialed, &host_link).await;
        if policy == PathPolicy::RelayOnly {
            assert_eq!(dialed.direct_error.as_deref(), Some("要求只走中继"));
        }
    }
    assert!(asked.lock().unwrap().is_empty());
}

/// 直连地址上应答的是别的设备（指纹不符）：报指纹不符，不退到中继去掩盖它（允许中继时也一样），
/// 也没有经中继建立连接。
#[tokio::test(flavor = "multi_thread")]
async fn a_direct_path_to_another_device_is_refused_not_relayed() {
    let mut lab = lab([38; 16]).await;
    let imposter = Node::bind(
        any(),
        &Identity::generate().unwrap(),
        &Policy::recommended(),
    )
    .unwrap();
    // 冒充者也回应这次的探测，探测会选中它
    let _imposter_sub = imposter.subscribe(lab.nonce);
    let server = lab.server(imposter.local_addr().unwrap(), Nat::Unknown);
    let e = lab
        .dial(&server, PathPolicy::Auto, &RelayConsent::Allow)
        .await
        .unwrap_err();
    assert!(matches!(e, NetError::PinMismatch { .. }), "{e:?}");
    assert!(lab.host_accepts(Duration::from_millis(500)).await.is_none());
    let (packets, bytes) = lab.relayed();
    let probe = u64::try_from(RELAY_HEADER + PING_LEN).unwrap();
    assert!(bytes <= packets * probe, "{packets} 个包 {bytes} 字节");
}

/// 探测通了、握手不通（路上只放行小包，例如某些防火墙、MTU 有问题的线路：探测包几十字节能过，
/// QUIC 握手包至少 1200 字节被丢）：直连失败，问用户，同意后走中继。
#[tokio::test(flavor = "multi_thread")]
async fn probes_pass_but_the_handshake_does_not_then_ask() {
    let mut lab = lab([39; 16]).await;
    let narrow = path_via(lab.host_addr, Duration::ZERO, 200).await;
    let server = lab.server(narrow, Nat::Unknown);
    let (consent, asked) = asker(Some(RelayAnswer::Use));
    let dialed = lab.dial(&server, PathPolicy::Auto, &consent).await.unwrap();
    assert_eq!(dialed.path, Path::Relay, "{}", dialed.report);
    assert!(
        dialed.report.contains(&narrow.to_string()),
        "探测通了：{}",
        dialed.report
    );
    let questions = asked.lock().unwrap().clone();
    assert_eq!(questions.len(), 1);
    assert_eq!(
        dialed.direct_error.as_deref(),
        Some(questions[0].direct_error.as_str())
    );
    let host_link = lab.host_accepts(Duration::from_secs(5)).await.unwrap();
    echo(&dialed, &host_link).await;
}
