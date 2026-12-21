//! 通过信令服务器找到对方并建立连接：先试直连（打洞），不通再走中继。
//!
//! 默认只用直连：中继是我们的带宽成本，打不通时要用户同意（或设置成自动）才用，见
//! `docs/design/peerdesk/pages/relay.md` 和 [`RelayConsent`]。中继更快只给建议，不自动换。
//!
//! 标准的 QUIC 库不能给一条已有的连接换对端地址，所以直连和中继是两条独立的连接尝试，
//! 这里选能用的那条。会话建立之后从中继切换到直连在应用层做（另建连接后把会话搬过去）。

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::{Duration, Instant};

use peerdesk_core::paths::{Candidate, Limits, PathKind, NAT_PENALTY_US};
use peerdesk_core::relay::{parse_notice, unwrap, wrap, SessionId, RELAY_HEADER};
pub use peerdesk_core::signal::RelayTarget as Lookup;
use peerdesk_core::signal::{
    format_code, observe_packet, Nat, PunchInfo, PunchPlan, RelayGrant, SignalMsg,
};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::stream::{read_signal, write_kind, write_signal, StreamKind};
use crate::{Fingerprint, Link, NetError, Node};

/// 被控端向控制端的候选地址发 ping 的时长（控制端探测加多端口打洞都在这之内）。
const PINGING_TIME: Duration = Duration::from_millis(5000);
/// 是否优先 IPv6 直连（见 [`peerdesk_core::paths::NAT_PENALTY_US`]）。默认是（海外优先）。
static PREFER_IPV6: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// 设置是否优先 IPv6 直连。客户端按界面语言设置：英文（海外）优先 IPv6；中文只比延迟
/// （国内 IPv6 跨运营商时延迟和丢包常常比 IPv4 差）。
pub fn set_prefer_ipv6(on: bool) {
    PREFER_IPV6.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// 当前是否优先 IPv6 直连。
#[must_use]
pub fn prefer_ipv6() -> bool {
    PREFER_IPV6.load(std::sync::atomic::Ordering::Relaxed)
}

/// 一端难打洞时，先让快路径试这么久再开始多端口打洞（和 `Limits::HARD` 的等待一致）。
const HARD_HEAD_START: Duration = Duration::from_micros(Limits::HARD.direct_wait_us);
/// 普通打洞时，等这么久控制端还没连上来，被控端就开始多端口打洞（和 `Limits::NORMAL` 的等待一致）。
const PLAIN_FALLBACK: Duration = Duration::from_micros(Limits::NORMAL.direct_wait_us);
/// 多端口打洞（生日攻击）最多用这么久。
const BIRTHDAY_TIMEOUT: Duration = Duration::from_millis(3500);
/// NAT 探测包发几份。
const OBSERVE_COPIES: usize = 3;
/// 直连握手最多等这么久，超时就改走中继。
const DIRECT_TIMEOUT: Duration = Duration::from_millis(2500);
/// 中继通道的保活间隔：让中继和沿途的 NAT 记住本端的地址。
const SHIM_KEEPALIVE: Duration = Duration::from_secs(5);

/// 信令服务器的位置和身份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Server {
    /// 地址。
    pub addr: SocketAddr,
    /// 服务器的证书指纹；给了就必须一致。
    pub pin: Option<Fingerprint>,
}

/// 官方服务器：桌面端、手机端没有填自己的服务器时用它（登记拿设备码、按设备码找设备），
/// 崩溃报告、无人值守代理没有配置时也用它。地址只写在这里一处。
///
/// 只有地址：连接时不额外发送任何用户信息（登记只带本机的候选地址，和自建服务器一样）。
/// 不核对证书指纹：测试版服务器的证书还会更换；会话本身仍按设备指纹核对对方身份。
pub const OFFICIAL_SERVER: Server = Server {
    addr: SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(47, 95, 203, 214), 4433)),
    pin: None,
};

/// 连服务器失败：说成“连不上服务器”（[`NetError::Unreachable`]），界面据此提示检查网络和服务器地址。
/// 指纹不符不改：那是服务器身份的问题，不能说成网络问题。
fn unreachable(e: NetError) -> NetError {
    match e {
        e @ (NetError::PinMismatch { .. }
        | NetError::Unreachable(_)
        | NetError::RelayDeclined(_)) => e,
        e @ (NetError::Core(_)
        | NetError::Io(_)
        | NetError::Tls(_)
        | NetError::Connect(_)
        | NetError::Closed(_)
        | NetError::Protocol(_)
        | NetError::Timeout(_)) => NetError::Unreachable(e.to_string()),
    }
}

/// 连接走的是哪条路。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    /// 两端直连，不经过服务器。
    Direct,
    /// 经中继转发。
    Relay,
}

/// 媒体必须服从已经建立的 QUIC 路径。中继缺少独立媒体票据时拒绝开启画面。
#[cfg(any(feature = "webrtc", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaRoute {
    Direct,
    Relay(RelayGrant),
    RelayUnavailable,
}

/// 只在会话认证和画面授权完成后交给媒体层，不按回环地址猜测路由。
#[cfg(any(feature = "webrtc", test))]
pub(crate) fn media_route(link: &Link) -> MediaRoute {
    match link.relay {
        None => MediaRoute::Direct,
        Some(grant) => grant
            .media_grant()
            .map_or(MediaRoute::RelayUnavailable, MediaRoute::Relay),
    }
}

/// 允许走哪些路。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPolicy {
    /// 只在直连之间选；都打不通时，按 [`RelayConsent`] 决定用不用中继。
    Auto,
    /// 只允许直连。
    DirectOnly,
    /// 只走中继（用于测试，或者不想暴露自己地址的场合）。
    RelayOnly,
    /// 先走中继（马上出画面），会话中在后台试直连，通了就切过去。
    RelayFirst,
}

impl PathPolicy {
    /// 这一次拨号只走中继（[`Self::RelayOnly`]，以及 [`Self::RelayFirst`] 的第一次）。
    #[must_use]
    pub const fn relay_only(self) -> bool {
        matches!(self, PathPolicy::RelayOnly | PathPolicy::RelayFirst)
    }

    /// 走了中继之后要不要在会话中试着升级成直连（用户没要求只走中继时都要：中继是成本，直连更快）。
    #[must_use]
    pub const fn upgrades(self) -> bool {
        matches!(self, PathPolicy::Auto | PathPolicy::RelayFirst)
    }
}

/// 打不通时最多等用户回答多久；不答按拒绝处理。
pub const RELAY_ASK_WAIT: Duration = Duration::from_secs(60);

/// 打不通时用不用中继（只对 [`PathPolicy::Auto`] 有意义：用户要求只走中继时不用问）。
/// 设置成“不用中继”时调用方直接用 [`PathPolicy::DirectOnly`]，不碰中继。
#[derive(Debug, Clone)]
pub enum RelayConsent {
    /// 直接用中继：设置成“自动用中继”时；现有测试、压力测试（[`dial_via`]）也是这样，行为不变。
    Allow,
    /// 问用户：调用回调，最多等 [`RELAY_ASK_WAIT`]。拒绝、不答都结束这次连接（[`NetError::RelayDeclined`]）。
    Ask(AskRelay),
    /// 没人能回答（命令行、MCP 这类连接，而设置是“每次询问”）：等于拒绝，不碰中继。
    /// 服务器提供了中继时报 [`NetError::RelayDeclined`]，原因里带上这句说明（怎么打开中继）。
    Deny(String),
}

/// 打不通时问用户的问题（弹框里显示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayQuestion {
    /// 要连的设备的指纹（界面据此找设备名）。
    pub device: Fingerprint,
    /// 直连失败的原因（原文）。
    pub direct_error: String,
    /// 按两端 NAT 类型选的打洞方式（界面可据此说“两端都是难打洞的网络”）。
    pub plan: PunchPlan,
    /// 连接时测得的中继往返（微秒）；中继没回应时为 `None`。
    pub relay_rtt_us: Option<u64>,
    /// 服务器对中继的说明（会员通道、免费通道）。
    pub relay_note: String,
}

/// 用户的回答。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayAnswer {
    /// 使用中继连接。
    Use,
    /// 不用（取消、Esc）。
    Decline,
}

/// 问用户的回调：给出问题，返回等回答的通道。界面弹框，用户点了按钮就把回答发回来；
/// 发送端没发就丢掉（例如窗口关了）等于拒绝。回调本身不能阻塞。
#[derive(Clone)]
pub struct AskRelay(pub Arc<dyn Fn(RelayQuestion) -> oneshot::Receiver<RelayAnswer> + Send + Sync>);

impl std::fmt::Debug for AskRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AskRelay")
    }
}

/// 等用户回答，最多 `wait`：`None` 表示没答；发送端丢掉等于拒绝。
async fn hear(answer: oneshot::Receiver<RelayAnswer>, wait: Duration) -> Option<RelayAnswer> {
    match tokio::time::timeout(wait, answer).await {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(_)) => Some(RelayAnswer::Decline),
        Err(_) => None,
    }
}

/// 问用户要不要用中继；同意时 `Ok`，拒绝、不答时是 [`NetError::RelayDeclined`]（原因写清楚）。
pub(crate) async fn ask_user(
    ask: &AskRelay,
    question: RelayQuestion,
    wait: Duration,
) -> Result<(), NetError> {
    let direct = question.direct_error.clone();
    crate::note!(info, "直连不通（{direct}），问用户要不要用中继");
    match hear((ask.0)(question), wait).await {
        Some(RelayAnswer::Use) => {
            crate::note!(info, "用户同意用中继");
            Ok(())
        }
        Some(RelayAnswer::Decline) => {
            crate::note!(info, "用户没有同意用中继");
            Err(NetError::RelayDeclined(format!(
                "用户没有同意；直连不通：{direct}"
            )))
        }
        None => {
            crate::note!(info, "{} 秒没有回答，按不用中继处理", wait.as_secs());
            Err(NetError::RelayDeclined(format!(
                "{} 秒没有回答，按不用处理；直连不通：{direct}",
                wait.as_secs()
            )))
        }
    }
}

/// 连接时测得的往返（微秒）：直连的和中继的，测不到为 `None`。工具条据此判断中继是否快
/// [`peerdesk_core::paths::RELAY_HINT_US`] 以上，给“改用中继”的建议（见 [`Rtts::relay_faster`]）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rtts {
    /// 直连（选中的那条；多端口打洞时是握手测得的）。没有直连时为 `None`。
    pub direct_us: Option<u64>,
    /// 中继（探测时测得的）。中继没回应、没有中继时为 `None`。
    pub relay_us: Option<u64>,
}

impl Rtts {
    /// 两条都测到了，且中继比直连快 [`peerdesk_core::paths::RELAY_HINT_US`] 以上。
    #[must_use]
    pub fn relay_faster(&self) -> bool {
        self.direct_us
            .zip(self.relay_us)
            .is_some_and(|(direct, relay)| peerdesk_core::paths::relay_faster(direct, relay))
    }
}

/// 本机地址：`loopback` 为真给回环地址，否则给“所有地址”。
fn local_ip(v6: bool, loopback: bool) -> std::net::IpAddr {
    use std::net::{Ipv4Addr, Ipv6Addr};
    match (v6, loopback) {
        (false, false) => Ipv4Addr::UNSPECIFIED.into(),
        (false, true) => Ipv4Addr::LOCALHOST.into(),
        (true, false) => Ipv6Addr::UNSPECIFIED.into(),
        (true, true) => Ipv6Addr::LOCALHOST.into(),
    }
}

/// 本机上的一个小转发器：把 QUIC 端点的包加上中继包头发给中继，把中继来的包去掉包头交给端点。
/// 这样 QUIC 库完全不用知道中继的存在。句柄被丢弃时转发器停止。
#[derive(Debug)]
pub struct Shim {
    local: SocketAddr,
    task: JoinHandle<()>,
    notice: Arc<std::sync::Mutex<Option<(u8, u32)>>>,
}

impl Shim {
    /// 本机 QUIC 到转发器和转发器到中继分别使用独立套接字。
    /// 生产拨号两端均提供 endpoint。没有端点时只学习首个回环来源。
    pub async fn start(grant: RelayGrant, endpoint: Option<SocketAddr>) -> Result<Self, NetError> {
        Self::start_bound(grant, endpoint, None).await
    }

    async fn start_bound(
        grant: RelayGrant,
        endpoint: Option<SocketAddr>,
        bind: Option<(&Node, Fingerprint)>,
    ) -> Result<Self, NetError> {
        let io = |e: std::io::Error| NetError::Io(format!("启动中继转发失败：{e}"));
        let grant = RelayGrant {
            addr: crate::sidechannel::canonical(grant.addr),
            ..grant
        };
        if grant.side > 1
            || grant.addr.port() == 0
            || grant.addr.ip().is_unspecified()
            || grant.addr.ip().is_multicast()
            || matches!(grant.addr.ip(), std::net::IpAddr::V4(v4) if v4.is_broadcast())
        {
            return Err(NetError::Protocol("中继端点或方向无效"));
        }
        let v6 = grant.addr.is_ipv6();
        let relay = UdpSocket::bind((local_ip(v6, false), 0))
            .await
            .map_err(io)?;
        // 真实来源必须可确定。显式单网卡绑定也不能依赖系统为通配 socket 选出的 IP。
        let endpoint = endpoint.map(|mut addr| {
            if addr.ip().is_unspecified() {
                addr.set_ip(local_ip(addr.is_ipv6() && v6, true));
            }
            crate::sidechannel::canonical(addr)
        });
        let ip = endpoint.map_or_else(|| local_ip(v6, true), |to| to.ip());
        let internal = UdpSocket::bind((ip, 0)).await.map_err(io)?;
        let local = internal.local_addr().map_err(io)?;
        let lease = match (bind, endpoint) {
            (Some((node, peer)), Some(_)) => Some(node.register_relay(local, peer, grant)?),
            (Some(_), None) => return Err(NetError::Protocol("中继登记缺少本地端点")),
            (None, _) => None,
        };
        let notice = Arc::new(std::sync::Mutex::new(None));
        let task = tokio::spawn(run_shim(
            relay,
            internal,
            grant,
            endpoint,
            Arc::clone(&notice),
            lease,
        ));
        Ok(Self {
            local,
            task,
            notice,
        })
    }

    /// 中继发来的通知（类别、建议多少秒后重试），例如免费额度用完；没有时为 `None`。
    #[must_use]
    pub fn notice(&self) -> Option<(u8, u32)> {
        *self
            .notice
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// 本机 QUIC 端点应当把这个地址当作“对端”。
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local
    }
}

impl Drop for Shim {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run_shim(
    relay: UdpSocket,
    internal: UdpSocket,
    grant: RelayGrant,
    mut endpoint: Option<SocketAddr>,
    notice: Arc<std::sync::Mutex<Option<(u8, u32)>>>,
    _lease: Option<crate::node::RelayLease>,
) {
    // 登记和保活的包里带着票据：中继凭它开通道（只认集群签发的票据）。
    let hello = wrap(&grant.session, grant.side, &grant.ticket);
    let mut keepalive = tokio::time::interval(SHIM_KEEPALIVE);
    let mut outer = vec![0u8; 2048];
    let mut inner = vec![0u8; 2048];
    loop {
        tokio::select! {
            // 允许备用中继暂时不可达，直连仍可独立探测。只取精确匹配的源地址。
            _ = keepalive.tick() => { let _ = relay.send_to(&hello, grant.addr).await; }
            received = relay.recv_from(&mut outer) => {
                let Ok((len, from)) = received else { continue };
                if from != grant.addr { continue; }
                let packet = outer.get(..len).unwrap_or_default();
                let Some((session, side, payload)) = unwrap(packet) else { continue };
                if session != grant.session || side != (grant.side ^ 1) || payload.is_empty() {
                    continue;
                }
                if let Some(n) = parse_notice(payload) {
                    crate::note!(warn, "中继通知：类别 {}，建议 {} 秒后重试", n.0, n.1);
                    *notice.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(n);
                    continue;
                }
                if let Some(to) = endpoint {
                    let _ = internal.send_to(payload, to).await;
                }
            }
            received = internal.recv_from(&mut inner) => {
                let Ok((len, from)) = received else { continue };
                if len == 0 || len + RELAY_HEADER > inner.len()
                    || !endpoint.map_or_else(|| from.ip().is_loopback(), |to| to == from)
                {
                    continue;
                }
                endpoint.get_or_insert(from);
                let packet = inner.get(..len).unwrap_or_default();
                let _ = relay.send_to(&wrap(&grant.session, grant.side, packet), grant.addr).await;
            }
        }
    }
}

/// 被控端收到的一次连接请求。仅中继分支不携带可用于直连的地址或暗号。
#[derive(Debug)]
pub enum Incoming {
    Peer {
        peer: Fingerprint,
        addr: SocketAddr,
        locals: Vec<Candidate>,
        punch: PunchInfo,
        relay: Option<RelayGrant>,
    },
    RelayOnly {
        peer: Fingerprint,
        relay: RelayGrant,
    },
}

/// 被控端在服务器上的登记。保持它存活，设备才算在线。
#[derive(Debug)]
pub struct Registration {
    /// 服务器看到的本机公网地址。
    pub observed: SocketAddr,
    /// 服务器分配的 9 位设备码。
    pub code: u32,
    /// 连接请求从这里来。服务器断开时通道关闭。
    pub incoming: mpsc::Receiver<Incoming>,
    _link: Arc<Link>,
    task: JoinHandle<()>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 被控端：向服务器登记在线。
/// 把崩溃报告传给服务器，等它确认保存。
pub async fn upload_crash(
    node: &Node,
    server: &Server,
    report: &peerdesk_core::crash::Report,
) -> Result<(), NetError> {
    let link = node.connect(server.addr, server.pin.as_ref()).await?;
    let (mut send, mut recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Crash).await?;
    let result = crate::stream::write_crash(&mut send, &mut recv, report).await;
    link.close("done");
    result
}

/// 会话日志上传的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogUpload {
    /// 服务器存下了，附上存下的编号。
    Stored(String),
    /// 服务器不认识这种上传（老版本），需要更新服务器。
    Unsupported,
    /// 服务器认识但这次不收，附上原因。
    Refused(&'static str),
}

/// 把会话日志传给服务器：先等服务器说收不收（状态字节），再发数据，最后等它回存下的编号。
/// 老服务器不认识流类型，会直接关连接——这在读状态字节时表现为“连接已关闭”，返回 [`LogUpload::Unsupported`]。
///
/// # Errors
/// 连不上服务器、数据传到一半断了、服务器的回答不合规矩。
pub async fn upload_session_log(
    node: &Node,
    server: &Server,
    upload: &peerdesk_core::sessionlog::Upload,
) -> Result<LogUpload, NetError> {
    let quality = upload.id.starts_with("blur-") || upload.id.starts_with("lag-");
    let body = upload.encode().map_err(NetError::Core)?;
    let result = log_attempt(
        node,
        server,
        &body,
        if quality {
            StreamKind::QualityLog
        } else {
            StreamKind::SessionLog
        },
    )
    .await?;
    if quality && result == LogUpload::Unsupported {
        log_attempt(node, server, &body, StreamKind::SessionLog).await
    } else {
        Ok(result)
    }
}

async fn log_attempt(
    node: &Node,
    server: &Server,
    body: &[u8],
    kind: StreamKind,
) -> Result<LogUpload, NetError> {
    use peerdesk_core::sessionlog::{status_text, STATUS_OK};
    let link = node.connect(server.addr, server.pin.as_ref()).await?;
    let result = async {
        let (mut send, mut recv) = link.open_stream().await?;
        write_kind(&mut send, kind).await?;
        match crate::stream::read_status(&mut recv).await {
            Ok(STATUS_OK) => {}
            Ok(status) => return Ok(LogUpload::Refused(status_text(status))),
            // 读状态字节只会因为连接关了而失败：老服务器不认识这种流
            Err(_) => return Ok(LogUpload::Unsupported),
        }
        send.write_all(body)
            .await
            .map_err(|e| NetError::Closed(e.to_string()))?;
        send.finish().map_err(|e| NetError::Closed(e.to_string()))?;
        crate::stream::read_log_ack(&mut recv)
            .await
            .map(LogUpload::Stored)
    }
    .await;
    link.close("done");
    result
}

pub async fn register(node: &Node, server: &Server) -> Result<Registration, NetError> {
    register_with(node, server, Vec::new()).await
}

/// 同 [`register`]，另外报告 `extra` 候选地址（例如路由器为本机映射出来的端口）。
pub async fn register_with(
    node: &Node,
    server: &Server,
    extra: Vec<Candidate>,
) -> Result<Registration, NetError> {
    let link = Arc::new(
        node.connect(server.addr, server.pin.as_ref())
            .await
            .map_err(unreachable)?,
    );
    let (mut send, mut recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Signal).await?;
    let mut locals = extra;
    locals.extend(crate::candidates::local_candidates(
        node.local_addr()?,
        &crate::candidates::lan_addresses(),
    ));
    let reported = locals.clone();
    write_signal(&mut send, &SignalMsg::Register { locals }).await?;
    let SignalMsg::Registered {
        observed,
        code,
        probe,
    } = read_signal(&mut recv).await?
    else {
        return Err(NetError::Protocol("服务器没有确认登记"));
    };
    let probe = probe_address(server, probe);
    if let Some(probe) = probe {
        observe(node, probe);
    }
    crate::note!(
        info,
        "登记到服务器 {}：服务器看到的本机地址 {observed}，设备码 {}；报告的候选：{}（{}）；{}",
        server.addr,
        format_code(code),
        list_candidates(&reported),
        v6_note("本机", &reported),
        probe.map_or_else(
            || "服务器没有探测地址，判不了本机 NAT".to_owned(),
            |p| format!("向探测地址 {p} 发了 {OBSERVE_COPIES} 个探测包（服务器据此判本机 NAT）"),
        ),
    );
    let (tx, incoming) = mpsc::channel(8);
    #[cfg(any(feature = "webrtc", test))]
    let stun_peers = node.stun_peers.clone();
    let task = tokio::spawn(async move {
        // send 留在这里：流的发送端被丢弃会让服务器认为我们下线了。
        let _keep = send;
        let mut warned_legacy = false;
        loop {
            let msg = match read_signal(&mut recv).await {
                Ok(msg) => msg,
                Err(e @ NetError::Core(peerdesk_core::Error::LegacyRelayGrant)) => {
                    // read_signal 已读完整条消息。拒绝这次请求，其他请求仍可使用
                    // 当前登记，避免反复重新登记。仅在客户端记录一次，不输出授权内容。
                    if !warned_legacy {
                        crate::note!(warn, "被控端：已拒绝连接请求，{e}");
                        warned_legacy = true;
                    }
                    continue;
                }
                Err(_) => break,
            };
            let incoming = if let SignalMsg::Incoming {
                peer,
                addr,
                locals,
                punch,
                relay,
            } = msg
            {
                #[cfg(any(feature = "webrtc", test))]
                stun_peers.remember(peer, probe);
                Incoming::Peer {
                    peer,
                    addr,
                    locals,
                    punch,
                    relay,
                }
            } else if let SignalMsg::RelayIncoming { peer, relay } = msg {
                #[cfg(any(feature = "webrtc", test))]
                stun_peers.remember(peer, None);
                Incoming::RelayOnly { peer, relay }
            } else {
                continue;
            };
            if tx.send(incoming).await.is_err() {
                break;
            }
        }
    });
    Ok(Registration {
        observed,
        code,
        incoming,
        _link: link,
        task,
    })
}

/// 只允许本机已选的信令节点提供其 UDP 探测端口，绝不从对端候选或媒体描述取地址。
fn probe_address(server: &Server, probe: Option<SocketAddr>) -> Option<SocketAddr> {
    probe.map(crate::sidechannel::canonical).filter(|addr| {
        addr.ip() == server.addr.ip().to_canonical()
            && addr.port() != 0
            && !addr.ip().is_unspecified()
            && !addr.ip().is_multicast()
            && !matches!(addr.ip(), std::net::IpAddr::V4(v4) if v4.is_broadcast())
    })
}

/// 从连接用的端口向服务器的探测地址发几个 NAT 探测包（丢一两个没关系）。
fn observe(node: &Node, probe: SocketAddr) {
    let packet = observe_packet(node.fingerprint());
    for _ in 0..OBSERVE_COPIES {
        node.send_raw(probe, &packet);
    }
}

/// 候选地址写进日志：种类和地址，逗号分开。
fn list_candidates(list: &[Candidate]) -> String {
    if list.is_empty() {
        return "无".to_owned();
    }
    list.iter()
        .map(|c| format!("{} {}", c.kind.label(), c.addr))
        .collect::<Vec<_>>()
        .join("，")
}

/// 候选里有没有全局 IPv6 地址（IPv6 直连不经过 NAT，是蜂窝网络上最可能通的直连）。
fn has_v6(list: &[Candidate]) -> bool {
    list.iter().any(|c| c.kind == PathKind::Ipv6)
}

/// “本机有 / 没有 IPv6 地址”，写日志用。
fn v6_note(who: &str, list: &[Candidate]) -> String {
    let n = list.iter().filter(|c| c.kind == PathKind::Ipv6).count();
    if n == 0 {
        format!("{who}没有 IPv6 地址")
    } else {
        format!("{who}有 {n} 个 IPv6 地址")
    }
}

/// 打洞方式是怎么来的，写日志用（规则见 [`PunchInfo::plan`]）。
fn plan_reason(me: Nat, peer: Nat) -> &'static str {
    match (me, peer) {
        (Nat::Hard, Nat::Hard) => "两端都换目的地就换端口，不打洞，只试快路径",
        (Nat::Hard, Nat::Easy | Nat::Unknown) => "本端难打洞：本端开很多端口",
        (Nat::Easy | Nat::Unknown, Nat::Hard) => "对方难打洞：本端撒包",
        (Nat::Easy | Nat::Unknown, Nat::Easy | Nat::Unknown) => "两端都不难：普通打洞",
    }
}

/// 被控端日志与媒体层使用同一条连接的中继登记。普通回环连接仍然是本机直连。
#[must_use]
pub fn inbound_link_route(link: &Link) -> PathKind {
    if link.relay.is_some() {
        PathKind::Relay
    } else {
        direct_route(link.remote_addr())
    }
}

fn direct_route(addr: SocketAddr) -> PathKind {
    let ip = addr.ip().to_canonical();
    if ip.is_loopback() {
        return PathKind::Lan;
    }
    match ip {
        // 私网（RFC 1918）、运营商级 NAT（100.64.0.0/10）、链路本地
        std::net::IpAddr::V4(v4)
            if v4.is_private()
                || v4.is_link_local()
                || matches!(v4.octets(), [100, b, ..] if b & 0xc0 == 64) =>
        {
            PathKind::Lan
        }
        std::net::IpAddr::V4(_) => PathKind::Public,
        std::net::IpAddr::V6(_) => {
            peerdesk_core::paths::local_kind(&SocketAddr::new(ip, addr.port()))
        }
    }
}

/// 被控端：响应一次连接请求——按两端的 NAT 类型打洞，并接上中继通道。返回的转发器要保持到会话结束。
/// 本端是难打洞的一端时，在后台开很多端口找通路，找到后主动连接控制端，这条连接和普通接受到的
/// 连接一样从 [`Node::accept`] 出来。
pub async fn answer(node: &Arc<Node>, incoming: &Incoming) -> Result<Option<Shim>, NetError> {
    let (peer, grant) = match incoming {
        Incoming::RelayOnly { peer, relay } => (*peer, Some(*relay)),
        Incoming::Peer { peer, relay, .. } => (*peer, *relay),
    };
    let shim = match grant {
        Some(grant) => {
            Some(Shim::start_bound(grant, Some(node.local_addr()?), Some((node, peer))).await?)
        }
        None => None,
    };
    let Incoming::Peer {
        addr,
        locals,
        punch,
        ..
    } = incoming
    else {
        // 仅中继不注册打洞暗号，也不会启动任何后台直连或多端口尝试。
        return Ok(shim);
    };
    let plan = punch.plan();
    crate::note!(
        info,
        "被控：{} 要连本机，打洞方式 {plan:?}（本机 NAT {:?}，对方 {:?}，{}）；对方候选：{}（{}）；中继{}",
        addr,
        punch.me,
        punch.peer,
        plan_reason(punch.me, punch.peer),
        list_candidates(locals),
        v6_note("对方", locals),
        if grant.is_some() { "已分配" } else { "没有" },
    );
    // 两端同时互相探测：向控制端的每个候选地址不停发 ping，让本机的 NAT 为它开门；
    // 控制端发来的 ping 由端口自动回 pong，控制端据此测每条路径并选路。
    let nonce = punch.nonce;
    let sub = node.subscribe(nonce);
    let mut remotes = locals.clone();
    remotes.push(Candidate {
        addr: *addr,
        kind: PathKind::Public,
    });
    let pinger = Arc::clone(node);
    let (tx, rx) = oneshot::channel();
    let early = shim
        .as_ref()
        .filter(|_| plan == PunchPlan::Sockets)
        .map(|s| (s.local_addr(), tx));
    tokio::spawn(async move {
        crate::ice::keep_pinging_with(&pinger, sub, nonce, remotes, peer, PINGING_TIME, early)
            .await;
    });
    // 本端难且双方都确认支持并行，才提前开端口。否则照旧等快路径，
    // 期间控制端已经连上来的话就不必了。
    let (node, addr) = (Arc::clone(node), *addr);
    match plan {
        PunchPlan::Skip => {}
        // 普通打洞没通（例如本端路由器把外网先到的包记了一笔，给本机换了端口，对控制端来说
        // 本端就成了“难打洞”的一端）：和控制端同时退到多端口打洞。
        PunchPlan::Plain => {
            tokio::spawn(host_sockets(node, addr, peer, nonce, PLAIN_FALLBACK, None));
        }
        PunchPlan::Spray => {
            tokio::spawn(async move {
                tokio::time::sleep(HARD_HEAD_START).await;
                if !node.accepted_recently(&peer, PINGING_TIME) {
                    crate::punch::spray(&node, addr.ip(), addr, &nonce).await;
                }
            });
        }
        PunchPlan::Sockets => {
            tokio::spawn(host_sockets(
                node,
                addr,
                peer,
                nonce,
                HARD_HEAD_START,
                Some(rx),
            ));
        }
    }
    Ok(shim)
}

/// 一条已经连到目标设备的连接。
pub struct Dialed {
    /// 连接。
    pub link: Link,
    /// 走的是哪条路。
    pub path: Path,
    /// 具体是哪种路径（局域网、IPv6、打洞、中继……）。
    pub route: PathKind,
    /// 这条路径的往返时间（微秒）：探测时测的；多端口打洞的直连是握手测得的。
    pub rtt_us: Option<u64>,
    /// 连接时测得的直连和中继往返（工具条据此给建议）。
    pub rtts: Rtts,
    /// 探测结果的说明：每条路径通不通、多快。
    pub report: String,
    /// 服务器对中继的说明：会员通道、免费通道，或者为什么没有中继。
    pub relay_note: String,
    /// 对方设备的指纹（按设备码连接时由服务器告知，连接本身核对过）。
    pub device: Fingerprint,
    /// 按两端 NAT 类型选的打洞方式。
    pub plan: PunchPlan,
    /// 各阶段耗时，写日志和诊断用。
    pub timing: DialTiming,
    /// 直连失败的原因（走了中继时）。
    pub direct_error: Option<String>,
    /// 走中继时的会话号，可以用来对账。
    pub relay_session: Option<SessionId>,
    /// 走中继时的本机转发器，要保持到会话结束。
    pub shim: Option<Shim>,
}

impl std::fmt::Debug for Dialed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dialed")
            .field("path", &self.path)
            .field("route", &self.route)
            .field("rtts", &self.rtts)
            .field("plan", &self.plan)
            .field("timing", &self.timing)
            .finish_non_exhaustive()
    }
}

/// 等目标设备从它撞上的端口连过来（对方是难打洞的一端时）。连过来的不是它就断开，继续等。
async fn accept_from(node: &Node, device: &Fingerprint) -> Result<Link, NetError> {
    while let Some(next) = node.accept().await {
        match next {
            Ok(link) if link.peer_fingerprint() == device && link.relay.is_none() => {
                return Ok(link)
            }
            // 别的设备连过来、握手失败：都不是要等的那条，继续等。
            Ok(other) => other.close("unexpected peer"),
            Err(_) => {}
        }
    }
    Err(NetError::Closed("端点已关闭".into()))
}

/// 同时进行几次连接尝试，返回第一个成功的；都失败时返回最后一个错误（指纹不符优先）。
/// 通过服务器建立连接时各阶段的耗时。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DialTiming {
    /// 连上服务器。
    pub server_connect: Duration,
    /// 向服务器查询对方地址。
    pub lookup: Duration,
    /// 并行探测所有候选路径。
    pub probe: Duration,
    /// 尝试直连（包括失败的情况）。
    pub direct: Duration,
    /// 经中继连上（没走中继时为 0）。
    pub relay: Duration,
}

/// 控制端：通过服务器连接 `lookup` 指定的设备（打不通时直接用中继，见 [`dial_via`]）。
pub async fn dial(
    node: &Node,
    server: &Server,
    lookup: &Lookup,
    policy: PathPolicy,
) -> Result<Dialed, NetError> {
    dial_via(node, &[*server], lookup, policy, "").await
}

/// 连信令服务器最多等这么久，超时就换集群里的下一个节点。
const SERVER_TIMEOUT: Duration = Duration::from_secs(3);

/// 依次试 `servers`（集群里的节点），用第一个连得上的建立连接。某个节点连不上（崩溃、网络不通）
/// 就换下一个；连上了之后的结果（例如“设备不在线”）不再换节点重试。`account` 是会员令牌
/// （空表示免费用户），走中继时记在这个账户上。打不通时直接用中继（[`RelayConsent::Allow`]）。
pub async fn dial_via(
    node: &Node,
    servers: &[Server],
    lookup: &Lookup,
    policy: PathPolicy,
    account: &str,
) -> Result<Dialed, NetError> {
    dial_with(node, servers, lookup, policy, account, &RelayConsent::Allow).await
}

/// 同 [`dial_via`]，打不通时按 `consent` 决定用不用中继（问用户、直接用、不用）。
pub async fn dial_with(
    node: &Node,
    servers: &[Server],
    lookup: &Lookup,
    policy: PathPolicy,
    account: &str,
    consent: &RelayConsent,
) -> Result<Dialed, NetError> {
    let started = Instant::now();
    let mut last = NetError::Connect("没有配置服务器".into());
    for server in servers {
        match node
            .connect_within(server.addr, server.pin.as_ref(), SERVER_TIMEOUT)
            .await
        {
            Ok(signal) => {
                let timing = DialTiming {
                    server_connect: started.elapsed(),
                    ..DialTiming::default()
                };
                let wants = Wants {
                    policy,
                    account,
                    consent,
                };
                return dial_on(node, server, signal, timing, lookup, wants).await;
            }
            Err(e) => {
                crate::note!(warn, "服务器 {} 连不上，换下一个：{e}", server.addr);
                last = e;
            }
        }
    }
    Err(unreachable(last))
}

/// 问一个服务器集群里有哪些节点（用于故障切换）。节点的指纹来自这个已经核对过身份的服务器。
pub async fn fetch_nodes(node: &Node, server: &Server) -> Result<Vec<Server>, NetError> {
    let link = node
        .connect_within(server.addr, server.pin.as_ref(), SERVER_TIMEOUT)
        .await?;
    let (mut send, mut recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Signal).await?;
    write_signal(&mut send, &SignalMsg::Nodes).await?;
    let reply = read_signal(&mut recv).await?;
    link.close("done");
    let SignalMsg::NodeList { nodes, .. } = reply else {
        return Err(NetError::Protocol("服务器的节点列表应答不对"));
    };
    Ok(nodes
        .into_iter()
        .map(|(addr, pin, _)| Server {
            addr,
            pin: Some(pin),
        })
        .collect())
}

/// 一次拨号要什么：允许的路径、会员令牌、打不通时用不用中继。
#[derive(Debug, Clone, Copy)]
struct Wants<'a> {
    policy: PathPolicy,
    account: &'a str,
    consent: &'a RelayConsent,
}

/// 直连都不通、又没有中继可用时报什么：没人能回答的连接（[`RelayConsent::Deny`]）在服务器提供了中继时
/// 报“没同意用中继”，说明怎么打开；其余报直连失败的原因（或者服务器没有中继）。
fn without_relay(
    consent: &RelayConsent,
    offered: bool,
    direct_error: Option<NetError>,
) -> NetError {
    let direct = direct_error.unwrap_or_else(|| NetError::Connect("服务器没有提供中继".into()));
    match consent {
        RelayConsent::Deny(hint) if offered => {
            NetError::RelayDeclined(format!("{hint}；直连不通：{direct}"))
        }
        RelayConsent::Deny(_) | RelayConsent::Allow | RelayConsent::Ask(_) => direct,
    }
}

/// 仅中继拨号不收集候选，也不发起打洞或探测。
async fn dial_private(
    node: &Node,
    signal: Link,
    mut timing: DialTiming,
    lookup: Lookup,
    account: &str,
) -> Result<Dialed, NetError> {
    let asked = Instant::now();
    let (mut send, mut recv) = signal.open_stream().await?;
    write_kind(&mut send, StreamKind::Signal).await?;
    let request = SignalMsg::RelayConnect {
        target: lookup,
        account: account.to_owned(),
    };
    write_signal(&mut send, &request).await?;
    let reply = read_signal(&mut recv).await?;
    signal.close("done");
    timing.lookup = asked.elapsed();
    if reply == SignalMsg::NotFound {
        return Err(NetError::Connect(match lookup {
            Lookup::Device(_) => "设备不在线".into(),
            Lookup::Code(code) => format!("设备码 {} 不存在或设备不在线", format_code(code)),
        }));
    }
    let SignalMsg::RelayPeer {
        device,
        relay,
        note,
    } = reply
    else {
        return Err(NetError::Protocol("仅中继模式不接受普通寻址或打洞请求"));
    };
    if matches!(lookup, Lookup::Device(expected) if expected != device) {
        return Err(NetError::Protocol("服务器给的设备不是要连的那台"));
    }
    let Some(grant) = relay else {
        return Err(NetError::Connect(if note.is_empty() {
            "服务器没有提供中继".into()
        } else {
            note
        }));
    };
    let tried = Instant::now();
    let shim = Shim::start(grant, Some(node.local_addr()?)).await?;
    let mut link = node.connect(shim.local_addr(), Some(&device)).await?;
    link.relay = Some(grant);
    timing.relay = tried.elapsed();
    let relay_us = Some(u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX));
    Ok(Dialed {
        link,
        path: Path::Relay,
        route: PathKind::Relay,
        rtt_us: relay_us,
        rtts: Rtts {
            direct_us: None,
            relay_us,
        },
        report: "已按仅中继策略连接，未交换直连地址".to_owned(),
        relay_note: note,
        device,
        plan: PunchPlan::Skip,
        timing,
        direct_error: Some("要求只走中继".to_owned()),
        relay_session: Some(grant.session),
        shim: Some(shim),
    })
}

/// 在已经连上的信令连接上完成一次连接。
#[allow(clippy::too_many_lines)]
async fn dial_on(
    node: &Node,
    server: &Server,
    signal: Link,
    mut timing: DialTiming,
    lookup: &Lookup,
    wants: Wants<'_>,
) -> Result<Dialed, NetError> {
    let Wants {
        policy,
        account,
        consent,
    } = wants;
    if policy == PathPolicy::RelayOnly {
        return dial_private(node, signal, timing, *lookup, account).await;
    }
    let (mut send, mut recv) = signal.open_stream().await?;
    write_kind(&mut send, StreamKind::Signal).await?;
    let mine = crate::candidates::local_candidates(
        node.local_addr()?,
        &crate::candidates::lan_addresses(),
    );
    let mine_text = format!("{}（{}）", list_candidates(&mine), v6_note("本机", &mine));
    let mine_v6 = has_v6(&mine);
    let ask = match lookup {
        Lookup::Device(target) => SignalMsg::Connect {
            target: *target,
            locals: mine,
            account: account.to_owned(),
        },
        Lookup::Code(code) => SignalMsg::ConnectCode {
            code: *code,
            locals: mine,
            account: account.to_owned(),
        },
    };
    let asked = Instant::now();
    write_signal(&mut send, &ask).await?;
    let mut reply = read_signal(&mut recv).await?;
    let stun = if let SignalMsg::Probe { relay } = reply {
        // 即使探测不可用也完成第二次寻址。绝不向未选择的地址发送带设备指纹的探测。
        let probe = probe_address(server, Some(relay));
        if let Some(probe) = probe {
            observe(node, probe);
        }
        write_signal(&mut send, &ask).await?;
        reply = read_signal(&mut recv).await?;
        probe
    } else {
        None
    };
    #[cfg(not(any(feature = "webrtc", test)))]
    let _ = stun;
    let (device, addr, locals, you, punch_info, relay, relay_note) = match reply {
        SignalMsg::Peer {
            device,
            addr,
            locals,
            you,
            punch,
            relay,
            note,
        } => (device, addr, locals, you, punch, relay, note),
        SignalMsg::NotFound => {
            return Err(NetError::Connect(match lookup {
                Lookup::Device(_) => "设备不在线".into(),
                Lookup::Code(code) => format!("设备码 {} 不存在或设备不在线", format_code(*code)),
            }));
        }
        SignalMsg::Register { .. }
        | SignalMsg::RelayConnect { .. }
        | SignalMsg::RelayPeer { .. }
        | SignalMsg::RelayIncoming { .. }
        | SignalMsg::Probe { .. }
        | SignalMsg::Check
        | SignalMsg::Nodes
        | SignalMsg::NodeList { .. }
        | SignalMsg::Checked { .. }
        | SignalMsg::Registered { .. }
        | SignalMsg::Connect { .. }
        | SignalMsg::ConnectCode { .. }
        | SignalMsg::Watch { .. }
        | SignalMsg::Presence { .. }
        | SignalMsg::Incoming { .. } => return Err(NetError::Protocol("服务器的应答不是地址")),
    };
    timing.lookup = asked.elapsed();
    if let Lookup::Device(target) = lookup {
        if *target != device {
            return Err(NetError::Protocol("服务器给的设备不是要连的那台"));
        }
    }
    signal.close("done");
    let plan = punch_info.plan();
    crate::note!(
        info,
        "服务器 {}：连上 {:?}，查到对方 {addr}（{:?}），本机公网地址 {you}，打洞方式 {plan:?}（本机 NAT {:?}，对方 {:?}，{}），中继{}",
        server.addr,
        timing.server_connect,
        timing.lookup,
        punch_info.me,
        punch_info.peer,
        plan_reason(punch_info.me, punch_info.peer),
        if relay.is_some() {
            "可用"
        } else {
            "未开启"
        }
    );
    crate::note!(
        info,
        "候选：本机 {mine_text}；对方 {}（{}）",
        list_candidates(&locals),
        v6_note("对方", &locals),
    );
    let target = &device;
    let nonce = punch_info.nonce;
    let mut sub = node.subscribe(nonce);

    // 候选：对方报告的局域网 / IPv6 / 端口映射地址，服务器看到的公网地址，还有中继。
    let mut remotes: Vec<Candidate> = Vec::new();
    if !policy.relay_only() {
        remotes.extend(locals.iter().copied());
        remotes.push(Candidate {
            addr,
            kind: PathKind::Public,
        });
    }
    if policy.relay_only() && relay.is_none() {
        return Err(NetError::Connect("服务器没有提供中继".into()));
    }
    // 拿到对方地址立刻先发一轮 ping（不等中继转发器准备好）：本端路由器先为对方开门，
    // 对方的包到达时就不会被本端路由器当成陌生来客（见 `ice::HOST_PING_DELAY`）。
    crate::ice::ping_all(node, nonce, u32::MAX, &remotes);
    // 中继也参加探测（量往返，打不通时问用户要用）。没人能回答的连接（Deny）不会用中继，不碰它。
    let deny = policy == PathPolicy::Auto && matches!(consent, RelayConsent::Deny(_));
    let shim = match (policy, relay) {
        (PathPolicy::DirectOnly, _) | (_, None) => None,
        (PathPolicy::Auto, Some(_)) if deny => None,
        (PathPolicy::Auto | PathPolicy::RelayOnly | PathPolicy::RelayFirst, Some(grant)) => {
            Some(Shim::start(grant, Some(node.local_addr()?)).await?)
        }
    };
    if let Some(shim) = &shim {
        // 中继也作为一条路径参加探测：ping 经两端的转发器过去，能和直连比快慢。
        remotes.push(Candidate {
            addr: shim.local_addr(),
            kind: PathKind::Relay,
        });
    }
    // 有一端难打洞（包括两端都难）时，公网地址基本不会通，只等快路径。
    let base = if plan == PunchPlan::Plain {
        Limits::NORMAL
    } else {
        Limits::HARD
    };
    let limits = Limits {
        nat_penalty_us: if prefer_ipv6() { NAT_PENALTY_US } else { 0 },
        ..base
    };
    let probing = Instant::now();
    let direct_allowed = !policy.relay_only();
    // 仅复用已在测往返的中继，未测、仅中继、旧端均保持原时序。
    let offer = shim
        .as_ref()
        .filter(|_| policy == PathPolicy::Auto && plan == PunchPlan::Spray)
        .map(Shim::local_addr);
    let fallback = async {
        let tried = Instant::now();
        let found = birthday(node, plan == PunchPlan::Sockets, addr, nonce, target).await;
        (tried, found)
    };
    let mut fallback = Box::pin(fallback);
    let (race, early) = crate::ice::race_with(
        node,
        &mut sub,
        nonce,
        remotes,
        limits,
        direct_allowed,
        (offer, fallback.as_mut()),
    )
    .await;
    timing.probe = probing.elapsed();
    let report = crate::ice::describe(&race);
    crate::note!(info, "{report}");
    let any_direct = race.measured.iter().any(|m| m.candidate.kind.direct());
    let direct_tried = format!(
        "直连候选试了 {} 条，通了 {} 条",
        race.candidates.iter().filter(|c| c.kind.direct()).count(),
        race.measured
            .iter()
            .filter(|m| m.candidate.kind.direct())
            .count(),
    );
    let relay_us = race.relay_rtt_us();

    let mut direct_error = None;
    if let Some(m) = race.picked.filter(|m| m.candidate.kind.direct()) {
        let tried = Instant::now();
        let link = node
            .connect_within(m.candidate.addr, Some(target), DIRECT_TIMEOUT)
            .await;
        timing.direct = tried.elapsed();
        match link {
            Ok(link) => {
                #[cfg(any(feature = "webrtc", test))]
                let link = link.with_direct_candidates(stun, relay.as_ref());
                return Ok(Dialed {
                    link,
                    path: Path::Direct,
                    route: m.candidate.kind,
                    rtt_us: Some(m.rtt_us),
                    rtts: Rtts {
                        direct_us: Some(m.rtt_us),
                        relay_us,
                    },
                    report,
                    relay_note: relay_note.clone(),
                    device,
                    plan,
                    timing,
                    direct_error: None,
                    relay_session: None,
                    shim: None,
                });
            }
            // 指纹不符说明连到的不是目标设备：不能退到中继去掩盖它。
            Err(e @ NetError::PinMismatch { .. }) => return Err(e),
            Err(e) => direct_error = Some(e),
        }
    } else if plan != PunchPlan::Skip && !any_direct && !policy.relay_only() {
        // 快路径都不通：多端口打洞（生日攻击）。普通打洞没通时，多半是对方的路由器给对方换了
        // 端口（对方成了难打洞的一端），所以本端撒包、对方开很多端口。
        let (tried, found) = match early {
            Some(result) => result,
            None => fallback.await,
        };
        // 并行段只计一次，探测耗时截止到多端口尝试启动。
        timing.probe = timing.probe.min(tried.saturating_duration_since(probing));
        timing.direct = tried.elapsed();
        match found {
            Ok(link) => {
                // 多端口打洞没有经过探测：往返用握手测得的
                let rtt = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
                crate::note!(
                    info,
                    "多端口打洞直连 {} 成功，用时 {:?}，往返 {:.1} ms",
                    link.remote_addr(),
                    timing.direct,
                    link.rtt().as_secs_f64() * 1000.0
                );
                #[cfg(any(feature = "webrtc", test))]
                let link = link.with_direct_candidates(stun, relay.as_ref());
                return Ok(Dialed {
                    link,
                    path: Path::Direct,
                    route: PathKind::PeerReflexive,
                    rtt_us: Some(rtt),
                    rtts: Rtts {
                        direct_us: Some(rtt),
                        relay_us,
                    },
                    report,
                    relay_note: relay_note.clone(),
                    device,
                    plan,
                    timing,
                    direct_error: None,
                    relay_session: None,
                    shim: None,
                });
            }
            Err(e @ NetError::PinMismatch { .. }) => return Err(e),
            Err(e) => direct_error = Some(e),
        }
    } else if !any_direct && !policy.relay_only() {
        direct_error = Some(NetError::Connect(format!(
            "两端的 NAT 都是对称型（换目的地就换端口），打洞几乎不可能成功；快路径也没通（本机{} IPv6 地址，对方{}），直接走中继",
            if mine_v6 { "有" } else { "没有" },
            if has_v6(&locals) { "报告了 IPv6 地址" } else { "没有报告 IPv6 地址" },
        )));
    }

    let (Some(shim), Some(grant)) = (shim, relay) else {
        return Err(without_relay(consent, relay.is_some(), direct_error));
    };
    // 不走直连的原因：直连失败的原因；没试直连是因为用户要求只走中继
    let why = direct_error
        .as_ref()
        .map_or_else(|| "要求只走中继".to_owned(), ToString::to_string);
    // 直连都不通：用户要求只走中继时直接用；否则（Auto）按设置，要问时问用户
    if let (PathPolicy::Auto, RelayConsent::Ask(asker)) = (policy, consent) {
        let question = RelayQuestion {
            device,
            direct_error: why.clone(),
            plan,
            relay_rtt_us: relay_us,
            relay_note: relay_note.clone(),
        };
        ask_user(asker, question, RELAY_ASK_WAIT).await?;
    }
    let tried = Instant::now();
    let mut link = node.connect(shim.local_addr(), Some(target)).await?;
    link.relay = Some(grant);
    timing.relay = tried.elapsed();
    crate::note!(
        info,
        "经中继 {} 连上，用时 {:?}；不走直连的原因：{why}；{direct_tried}",
        grant.addr,
        timing.relay
    );
    Ok(Dialed {
        link,
        path: Path::Relay,
        route: PathKind::Relay,
        rtt_us: relay_us,
        rtts: Rtts {
            direct_us: None,
            relay_us,
        },
        report,
        relay_note: relay_note.clone(),
        device,
        plan,
        timing,
        direct_error: Some(why),
        relay_session: Some(grant.session),
        shim: Some(shim),
    })
}

/// 被控端的多端口打洞：等 `after`（控制端先试快路径），控制端还没连上来就开很多端口找通路，
/// 撞上后主动连控制端，这条连接从 [`Node::accept`] 出来。
async fn host_sockets(
    node: Arc<Node>,
    addr: SocketAddr,
    peer: Fingerprint,
    nonce: [u8; 16],
    after: Duration,
    early: Option<oneshot::Receiver<()>>,
) {
    let deadline = tokio::time::Instant::now() + after;
    if let Some(rx) = early {
        tokio::select! {
            Ok(()) = rx => {},
            () = tokio::time::sleep_until(deadline) => {},
        }
    } else {
        tokio::time::sleep_until(deadline).await;
    }
    if node.accepted_recently(&peer, PINGING_TIME) {
        return;
    }
    let tail = deadline.saturating_duration_since(tokio::time::Instant::now());
    let found = crate::punch::sockets_with_tail(addr, nonce, BIRTHDAY_TIMEOUT, tail).await;
    // 撞上之前控制端可能已经从别的路连上了：不要再建第二条连接。
    let socket = found.filter(|_| !node.accepted_recently(&peer, PINGING_TIME));
    let linked = match socket {
        Some(socket) => {
            node.connect_via(socket, addr, Some(&peer), DIRECT_TIMEOUT)
                .await
        }
        None => Err(NetError::Timeout("多端口打洞没有撞上或已经不需要")),
    };
    match linked {
        Ok(link) => {
            crate::note!(info, "被控：多端口打洞成功，主动连上 {addr}");
            node.offer(link).await;
        }
        Err(e) => crate::note!(info, "被控：多端口打洞没有用上 {addr}：{e}"),
    }
}

/// 多端口打洞：本端难时开很多端口；对方难时向它撒探测包，等它从撞上的端口连过来。
async fn birthday(
    node: &Node,
    open_sockets: bool,
    addr: SocketAddr,
    nonce: [u8; 16],
    target: &Fingerprint,
) -> Result<Link, NetError> {
    if open_sockets {
        let found = crate::punch::sockets(addr, nonce, BIRTHDAY_TIMEOUT).await;
        let socket = found.ok_or(NetError::Timeout("多端口打洞没有撞上"))?;
        return node
            .connect_via(socket, addr, Some(target), DIRECT_TIMEOUT)
            .await;
    }
    let spraying = crate::punch::spray(node, addr.ip(), addr, &nonce);
    let accepting = accept_from(node, target);
    tokio::pin!(spraying, accepting);
    let deadline = tokio::time::sleep(BIRTHDAY_TIMEOUT);
    tokio::pin!(deadline);
    let mut sprayed = false;
    loop {
        tokio::select! {
            () = &mut spraying, if !sprayed => sprayed = true,
            link = &mut accepting => break link,
            () = &mut deadline => break Err(NetError::Timeout("等对方从撞上的端口连过来")),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
    use super::*;

    #[tokio::test]
    async fn legacy_relay_requests_are_rejected_without_losing_registration() {
        use crate::stream::read_kind;
        use crate::Identity;
        use peerdesk_core::crypto::Policy;

        let bind = || {
            let addr = SocketAddr::from(([127, 0, 0, 1], 0));
            Node::bind(addr, &Identity::generate().unwrap(), &Policy::recommended()).unwrap()
        };
        let (signaler, host) = (bind(), bind());
        let server = Server {
            addr: signaler.local_addr().unwrap(),
            pin: Some(*signaler.fingerprint()),
        };
        let serve = async {
            let link = signaler.accept().await.unwrap().unwrap();
            let (mut send, mut recv) = link.accept_stream().await.unwrap();
            assert_eq!(read_kind(&mut recv).await.unwrap(), StreamKind::Signal);
            assert!(matches!(
                read_signal(&mut recv).await.unwrap(),
                SignalMsg::Register { .. }
            ));
            let registered = SignalMsg::Registered {
                observed: link.remote_addr(),
                probe: None,
                code: 123_456_789,
            };
            write_signal(&mut send, &registered).await.unwrap();
            let mut old = SignalMsg::RelayIncoming {
                peer: [7; 32],
                relay: RelayGrant {
                    addr: server.addr,
                    session: [1; 16],
                    side: 1,
                    ticket: [2; peerdesk_core::relay::TICKET_LEN],
                    media: None,
                },
            }
            .encode();
            assert_eq!(old[33], 2);
            old[33] = 1;
            let len = u16::try_from(old.len()).unwrap().to_be_bytes();
            for _ in 0..2 {
                send.write_all(&len).await.unwrap();
                send.write_all(&old).await.unwrap();
            }
            let next = SignalMsg::Incoming {
                peer: [8; 32],
                addr: server.addr,
                locals: vec![],
                punch: PunchInfo {
                    nonce: [3; 16],
                    me: Nat::Unknown,
                    peer: Nat::Unknown,
                },
                relay: None,
            };
            write_signal(&mut send, &next).await.unwrap();
            (link, send, recv)
        };
        let receive = async {
            let mut registration = register(&host, &server).await.unwrap();
            let request = registration.incoming.recv().await.unwrap();
            assert!(matches!(
                request,
                Incoming::Peer { peer, relay: None, .. } if peer == [8; 32]
            ));
        };
        let _streams = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(serve, receive)
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn media_uses_only_the_authenticated_relay_and_a_separate_grant() {
        use crate::service::{RelayService, SignalService};
        use crate::Identity;
        use peerdesk_core::crypto::Policy;
        use peerdesk_core::relay::Ticket;

        let any = SocketAddr::from(([127, 0, 0, 1], 0));
        let bind = || {
            Arc::new(
                Node::bind(any, &Identity::generate().unwrap(), &Policy::recommended()).unwrap(),
            )
        };
        let (signaler, host, ctrl) = (bind(), bind(), bind());
        let relay = Arc::new(RelayService::start(any, None).await.unwrap());
        let server = Server {
            addr: signaler.local_addr().unwrap(),
            pin: Some(*signaler.fingerprint()),
        };
        let _signal = SignalService::start(signaler, Some(Arc::clone(&relay)));
        let mut registration = register(&host, &server).await.unwrap();
        let lookup = Lookup::Code(registration.code);
        let mut previous = None;
        for _ in 0..2 {
            let accepted = async {
                let request = registration.incoming.recv().await.unwrap();
                assert!(matches!(request, Incoming::RelayOnly { .. }));
                let shim = answer(&host, &request).await.unwrap().unwrap();
                (host.accept().await.unwrap().unwrap(), shim)
            };
            let ((host_link, _shim), dialed) =
                tokio::time::timeout(Duration::from_secs(12), async {
                    tokio::join!(
                        accepted,
                        dial(&ctrl, &server, &lookup, PathPolicy::RelayOnly)
                    )
                })
                .await
                .unwrap();
            let dialed = dialed.unwrap();
            let (MediaRoute::Relay(tx), MediaRoute::Relay(rx)) =
                (media_route(&host_link), media_route(&dialed.link))
            else {
                panic!("两端必须拿到同一条媒体通道");
            };
            assert!(host_link.stun_server().is_none());
            assert!(dialed.link.stun_server().is_none());
            assert_eq!(inbound_link_route(&host_link), PathKind::Relay);
            let control = dialed.link.relay.unwrap();
            assert_eq!((tx.side, rx.side), (1, 0));
            assert_eq!(tx.session, rx.session);
            assert_ne!(Some(tx.session), previous);
            previous = Some(tx.session);
            assert_ne!(tx.session, control.session);
            assert_eq!(tx.addr, control.addr);
            let first = Ticket::open(relay.key(), &control.ticket, 0).unwrap();
            let second = Ticket::open(relay.key(), &tx.ticket, 0).unwrap();
            assert_eq!(first.account, second.account);
            assert_eq!(first.subject, second.subject);
            assert_eq!(first.vip, second.vip);
            assert!(second.expires_ms >= first.expires_ms);
            assert!(
                relay.usage(&tx.session).is_none(),
                "认证前不得发送媒体登记包"
            );
        }
        // 同一主机的普通本机连接不能因为来自回环地址而拿到别人的中继票据。
        host.stun_peers
            .remember(*ctrl.fingerprint(), Some(relay.addr()));
        let direct = ctrl
            .connect(host.local_addr().unwrap(), Some(host.fingerprint()))
            .await
            .unwrap();
        let mut inbound = host.accept().await.unwrap().unwrap();
        assert_eq!(media_route(&inbound), MediaRoute::Direct);
        assert_eq!(inbound_link_route(&inbound), PathKind::Lan);
        assert_eq!(media_route(&direct), MediaRoute::Direct);
        assert_eq!(inbound.stun_server(), Some(relay.addr()));
        assert!(direct.stun_server().is_none());
        inbound.relay = Some(RelayGrant {
            addr: relay.addr(),
            session: [1; 16],
            ticket: [2; 65],
            side: 1,
            media: None,
        });
        assert_eq!(media_route(&inbound), MediaRoute::RelayUnavailable);
        assert!(inbound.stun_server().is_none());
    }

    #[tokio::test]
    async fn relay_registration_rejects_an_unexpected_quic_identity() {
        use crate::Identity;
        use peerdesk_core::crypto::Policy;

        let bind = || {
            let addr = SocketAddr::from(([127, 0, 0, 1], 0));
            Node::bind(addr, &Identity::generate().unwrap(), &Policy::recommended()).unwrap()
        };
        let (host, ctrl) = (bind(), bind());
        let grant = RelayGrant {
            addr: ([127, 0, 0, 1], 3478).into(),
            session: [1; 16],
            ticket: [2; 65],
            side: 1,
            media: None,
        };
        let source = ctrl.local_addr().unwrap();
        let lease = host.register_relay(source, [42; 32], grant).unwrap();
        assert!(host
            .register_relay(source, *ctrl.fingerprint(), grant)
            .is_err());
        let (_, accepted) = tokio::time::timeout(Duration::from_secs(12), async {
            tokio::join!(
                ctrl.connect(host.local_addr().unwrap(), Some(host.fingerprint())),
                host.accept()
            )
        })
        .await
        .unwrap();
        assert!(matches!(accepted, Some(Err(NetError::Protocol(_)))));
        drop(lease);
        assert!(host
            .register_relay(source, *ctrl.fingerprint(), grant)
            .is_ok());
    }

    #[test]
    fn stun_is_restricted_to_the_locally_selected_server() {
        let server = Server {
            addr: ([192, 0, 2, 1], 4433).into(),
            pin: None,
        };
        let valid = SocketAddr::from(([192, 0, 2, 1], 3478));
        let mapped = "[::ffff:192.0.2.1]:3478".parse().unwrap();
        assert_eq!(probe_address(&server, Some(mapped)), Some(valid));
        assert_eq!(probe_address(&server, None), None);
        assert_eq!(
            probe_address(&server, Some(([192, 0, 2, 2], 3478).into())),
            None
        );
        assert_eq!(
            probe_address(&server, Some(([192, 0, 2, 1], 0).into())),
            None
        );
    }

    #[test]
    fn ipv6_preference_defaults_on() {
        // 其他测试并行运行，这里只写默认值，不改变它们看到的行为。
        assert!(prefer_ipv6());
        set_prefer_ipv6(true);
        assert!(prefer_ipv6());
    }

    fn question() -> RelayQuestion {
        RelayQuestion {
            device: [1; 32],
            direct_error: "两端的 NAT 都是对称型".into(),
            plan: PunchPlan::Skip,
            relay_rtt_us: Some(22_000),
            relay_note: "免费通道".into(),
        }
    }

    /// 等用户回答：同意、拒绝、没回答就走了（等于拒绝）、一直不回答（到时限按拒绝，原因里写明）。
    /// 真实的时限是 [`RELAY_ASK_WAIT`]（60 秒），这里用短的时限测同一段逻辑。
    #[tokio::test]
    async fn answers_and_silence() {
        let wait = Duration::from_millis(30);
        let answered = |answer| {
            AskRelay(Arc::new(move |_| {
                let (tx, rx) = oneshot::channel();
                tx.send(answer).unwrap();
                rx
            }))
        };
        assert_eq!(
            ask_user(&answered(RelayAnswer::Use), question(), wait).await,
            Ok(())
        );
        let no = ask_user(&answered(RelayAnswer::Decline), question(), wait).await;
        assert!(
            matches!(&no, Err(NetError::RelayDeclined(why)) if why.contains("用户没有同意") && why.contains("对称型")),
            "{no:?}"
        );
        // 问的一方没回答就丢掉了发送端（例如关了窗口）：等于拒绝
        let gone = AskRelay(Arc::new(|_| oneshot::channel().1));
        assert!(matches!(
            ask_user(&gone, question(), wait).await,
            Err(NetError::RelayDeclined(_))
        ));
        // 一直不回答：到时限按拒绝处理
        let senders = Arc::new(std::sync::Mutex::new(Vec::new()));
        let keep = Arc::clone(&senders);
        let silent = AskRelay(Arc::new(move |q: RelayQuestion| {
            assert_eq!(q, question());
            let (tx, rx) = oneshot::channel();
            keep.lock().unwrap().push(tx);
            rx
        }));
        let started = Instant::now();
        let quiet = ask_user(&silent, question(), wait).await;
        assert!(started.elapsed() >= wait);
        assert!(
            matches!(&quiet, Err(NetError::RelayDeclined(why)) if why.contains("秒没有回答")),
            "{quiet:?}"
        );
        assert_eq!(senders.lock().unwrap().len(), 1, "只问了一次");
        assert_eq!(format!("{silent:?}"), "AskRelay");
        assert_eq!(RELAY_ASK_WAIT, Duration::from_secs(60));
    }

    #[test]
    fn relay_hint_needs_both_rtts() {
        let both = Rtts {
            direct_us: Some(58_000),
            relay_us: Some(22_000),
        };
        assert!(both.relay_faster());
        assert!(!Rtts {
            relay_us: None,
            ..both
        }
        .relay_faster());
        assert!(!Rtts {
            direct_us: None,
            ..both
        }
        .relay_faster());
        assert!(!Rtts {
            relay_us: Some(50_000),
            ..both
        }
        .relay_faster());
    }

    #[test]
    fn p2p_log_helpers_describe_candidates_and_routes() {
        let c = |a: &str, kind| Candidate {
            addr: a.parse().unwrap(),
            kind,
        };
        assert_eq!(list_candidates(&[]), "无");
        let both = [
            c("192.168.1.5:4433", PathKind::Lan),
            c("[2001:db8::5]:4433", PathKind::Ipv6),
        ];
        assert_eq!(
            list_candidates(&both),
            "局域网直连 192.168.1.5:4433，IPv6 直连 [2001:db8::5]:4433"
        );
        assert!(has_v6(&both) && !has_v6(&both[..1]));
        assert_eq!(v6_note("本机", &both), "本机有 1 个 IPv6 地址");
        assert_eq!(v6_note("对方", &both[..1]), "对方没有 IPv6 地址");
        assert!(plan_reason(Nat::Hard, Nat::Hard).contains("不打洞"));
        assert!(plan_reason(Nat::Hard, Nat::Unknown).contains("本端开很多端口"));
        assert!(plan_reason(Nat::Easy, Nat::Hard).contains("本端撒包"));
        assert!(plan_reason(Nat::Unknown, Nat::Easy).contains("普通打洞"));
        let route = |a: &str| direct_route(a.parse().unwrap());
        assert_eq!(route("127.0.0.1:5000"), PathKind::Lan);
        assert_eq!(route("[::1]:5000"), PathKind::Lan);
        assert_eq!(
            route("[::ffff:127.0.0.1]:5000"),
            PathKind::Lan,
            "双栈端口看到的 IPv4"
        );
        assert_eq!(route("192.168.1.9:5000"), PathKind::Lan);
        assert_eq!(route("[::ffff:10.0.0.9]:5000"), PathKind::Lan);
        assert_eq!(
            route("100.72.1.2:5000"),
            PathKind::Lan,
            "运营商级 NAT 的内侧"
        );
        assert_eq!(route("169.254.1.2:5000"), PathKind::Lan);
        assert_eq!(route("100.128.1.2:5000"), PathKind::Public);
        assert_eq!(route("203.0.113.9:5000"), PathKind::Public);
        assert_eq!(route("[2001:db8::9]:5000"), PathKind::Ipv6);
        assert_eq!(route("[fd00::9]:5000"), PathKind::Lan);
    }

    #[test]
    fn local_ip_covers_both_families() {
        assert!(local_ip(false, false).is_unspecified() && local_ip(false, false).is_ipv4());
        assert!(local_ip(false, true).is_loopback() && local_ip(false, true).is_ipv4());
        assert!(local_ip(true, false).is_unspecified() && local_ip(true, false).is_ipv6());
        assert!(local_ip(true, true).is_loopback() && local_ip(true, true).is_ipv6());
    }

    /// 控制端的转发器在本机端点开口之前不知道把包交给谁，只能丢弃；过大的包也丢弃。
    #[tokio::test]
    async fn shim_drops_what_it_cannot_forward() {
        let relay = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let grant = RelayGrant {
            addr: relay.local_addr().unwrap(),
            session: [3; 16],
            side: 0,
            ticket: [5; peerdesk_core::relay::TICKET_LEN],
            media: None,
        };
        let shim = Shim::start(grant, None).await.unwrap();
        let mut buf = [0u8; 4096];
        // 第一个包是登记用的，带着票据
        let (len, shim_addr) = relay.recv_from(&mut buf).await.unwrap();
        assert_eq!(len, RELAY_HEADER + peerdesk_core::relay::TICKET_LEN);
        assert_ne!(shim_addr, shim.local_addr());
        assert_eq!(
            &buf[RELAY_HEADER..len],
            &[5; peerdesk_core::relay::TICKET_LEN]
        );
        // 中继的通知（免费额度用完）：记下，不交给端点
        assert_eq!(shim.notice(), None);
        relay
            .send_to(
                &wrap(&[3; 16], 1, &peerdesk_core::relay::notice(1, 300)),
                shim_addr,
            )
            .await
            .unwrap();
        for _ in 0..100 {
            if shim.notice().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(shim.notice(), Some((1, 300)));
        // 端点还没出现：中继来的包没处可交
        relay
            .send_to(&wrap(&[3; 16], 1, b"early"), shim_addr)
            .await
            .unwrap();
        // 端点发一个过大的包（被丢弃），再发一个正常的
        let endpoint = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        endpoint
            .send_to(&[1u8; 2040], shim.local_addr())
            .await
            .unwrap();
        endpoint.send_to(b"hello", shim.local_addr()).await.unwrap();
        let (len, _) = relay.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..len], wrap(&[3; 16], 0, b"hello").as_slice());
        // 陌生本地端口既不能接管内部端点，也不能向外部端口伪装成中继。
        let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        other
            .send_to(b"injection", shim.local_addr())
            .await
            .unwrap();
        other
            .send_to(&wrap(&[3; 16], 1, b"fake"), shim_addr)
            .await
            .unwrap();
        endpoint
            .send_to(b"still mine", shim.local_addr())
            .await
            .unwrap();
        let (len, _) = relay.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..len], wrap(&[3; 16], 0, b"still mine").as_slice());
        // 现在中继来的包能交到端点；别的会话、自己方向、空载荷的都不交
        relay
            .send_to(&wrap(&[9; 16], 1, b"other"), shim_addr)
            .await
            .unwrap();
        relay
            .send_to(&wrap(&[3; 16], 0, b"echo"), shim_addr)
            .await
            .unwrap();
        relay.send_to(b"junk", shim_addr).await.unwrap();
        relay
            .send_to(&wrap(&[3; 16], 1, b"reply"), shim_addr)
            .await
            .unwrap();
        let (len, _) = endpoint.recv_from(&mut buf).await.unwrap();
        assert_eq!(&buf[..len], b"reply");
    }
}
