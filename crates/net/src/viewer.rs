//! 控制端的一次“访问”：从点连接到最终断开。桌面界面和手机端共用。
//!
//! 一次访问里可能有好几次会话（几条连接）：
//! - 网络断了自动重连，最多 [`RECONNECT_TRIES`] 次；
//! - 走中继时在后台反复试直连，通了就在直连上重新开始（不算重连）；
//! - 用户在工具条上“改用中继”“改回直连”（[`PathSwitch`]）：在后台建好新连接再换，旧会话照常；
//!   换不成时告诉界面原因（[`ViewEvent::SwitchFailed`]），留在原来的路径上；
//! - 中继发来通知（例如免费额度用完）就结束，并把原因告诉用户。
//!
//! 直连打不通时按调用方给的 [`RelayConsent`] 决定用不用中继（问用户、直接用、不用）；同一次访问里
//! 同意过一次，断线重连时不再问。整次访问的累计数（画面字节、中继字节、往返、当前路径）放在调用方也拿着的
//! [`VisitMeter`] 里，工具条和结束汇总都从它读。
//!
//! 和界面有关的东西（画面画到哪、剪贴板、声音、显示区域、文件管理要的连接、会话记录的开关）都由调用方通过
//! [`ViewEnv`] 提供；这里只管连接和会话的先后。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::{Caps, PeerOs, Purpose};
use peerdesk_core::record::{Previous, PreviousReason};
use peerdesk_core::session::SessionConfig;
use tokio::sync::{mpsc, watch, Notify};

use crate::audio::AudioOut;
use crate::clipsync::{ClipNote, ClipboardHandle};
use crate::controller::{self, ControllerOptions, LinkHook, LinkQuality, ScreenSink};
use crate::identity::to_hex;
use crate::meter::{Counts, VisitMeter};
use crate::reason::{Failure, Reason};
use crate::recorder::{new_visit_id, RecordSetup, ViewRecordSetup};
use crate::rendezvous::{
    dial_via, dial_with, fetch_nodes, Dialed, Lookup, Path as Route, PathPolicy, RelayConsent,
    Rtts, Server, Shim,
};
use crate::stream::FRAME_DEADLINE_US;
use crate::{Fingerprint, Identity, NetError, Node};

mod credential;
mod trail;
use credential::{AfterReject, CredentialSlot};
pub use credential::{Renewal, Renewed, ACCOUNT_GRANT, PASSWORD_CHANGED};
use trail::{EndLine, Step, Trail};

/// 网络断开后最多自动重连几次。
pub const RECONNECT_TRIES: u32 = 3;
/// 断线后至少这么久内，只要原因还是网络不通就继续重连，不受 [`RECONNECT_TRIES`] 限制。
/// 实测（2027-01-01）被控端的网络整个断 10–20 秒又恢复（直连、信令、中继同时没有回应）：
/// 三次重连只撑约 15 秒，还没恢复就放弃了。
const RECONNECT_WINDOW: Duration = Duration::from_secs(60);
/// 会话撑过这么久之后再断，按新的一次断线算，重连次数从头数。
const STABLE_AFTER: Duration = Duration::from_secs(30);

/// 断线之后还要不要再连：`attempt` 是已经重连过几次，`lost` 是断线多久了。
fn may_retry(attempt: u32, lost: Duration, reason: Reason) -> bool {
    // 网络恢复之前，服务器、对方、中继都可能连不上；对方的登记也可能暂时掉了
    let network = matches!(
        reason,
        Reason::NetworkLost | Reason::NoRoute | Reason::ServerUnreachable | Reason::DeviceOffline
    );
    attempt < RECONNECT_TRIES || (network && lost < RECONNECT_WINDOW)
}

/// 两次重连之间等多久。
const RECONNECT_GAP: Duration = Duration::from_secs(1);
/// 会话中多久量一次往返和中继字节（给工具条和汇总），顺便看一次中继有没有发来通知。
const WATCH_EVERY: Duration = Duration::from_millis(500);
/// 走中继时，过多久试一次直连（中继是成本，直连更快）：先试得勤一些，之后每 5 分钟一次。
/// 打洞失败多半是 NAT 本身的限制，频繁重试没用，也给服务器添负担。
const UPGRADE_SCHEDULE: [Duration; 3] = [
    Duration::from_secs(15),
    Duration::from_secs(45),
    Duration::from_secs(120),
];
/// 之后每隔多久试一次。
const UPGRADE_EVERY: Duration = Duration::from_secs(300);
/// [`PathPolicy::RelayFirst`]：先走中继出画面，这么久之后就试直连。
const RELAY_FIRST_UPGRADE: Duration = Duration::from_secs(1);
/// 集群节点缓存文件：上次从服务器得到的节点列表，服务器崩了也能换到别的节点。
pub const NODES_FILE: &str = "cluster-nodes.txt";

/// 连谁。
#[derive(Clone, PartialEq, Eq)]
pub enum ViewTarget {
    /// 直接连这个地址；给了指纹就核对。
    Addr {
        /// 地址。
        addr: SocketAddr,
        /// 要核对的指纹。
        pin: Option<Fingerprint>,
    },
    /// 通过服务器找到这台设备（按设备码或指纹），先试直连，不通走中继。连接时核对设备指纹。
    Device {
        /// 信令服务器。
        server: Server,
        /// 被控端。
        device: Lookup,
        /// 路径策略。
        policy: PathPolicy,
        /// 会员令牌（空表示免费用户）。
        account: String,
    },
}

impl std::fmt::Debug for ViewTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Addr { addr, pin } => f
                .debug_struct("Addr")
                .field("addr", addr)
                .field("pin", pin)
                .finish(),
            Self::Device {
                server,
                device,
                policy,
                ..
            } => f
                .debug_struct("Device")
                .field("server", server)
                .field("device", device)
                .field("policy", policy)
                .finish_non_exhaustive(),
        }
    }
}

/// 一次访问的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// 会话为什么结束。
    pub end: String,
    /// 是不是本端主动断开的。
    pub cancelled: bool,
    /// 结束时（最近量到）的往返延迟。
    pub rtt: Option<Duration>,
    /// 收到的画面字节数（整次访问）。
    pub video_bytes: u64,
    /// 经过中继的线上字节数（整次访问，见 [`Counts::relay_bytes`]）。
    pub relay_bytes: u64,
    /// 访问时长。
    pub elapsed: Duration,
}

impl Summary {
    /// 结束汇总：整次访问的累计数（[`VisitMeter::counts`]）加上为什么结束、是不是本端断开的、时长。
    /// 用户关窗口时调用方也用它，不再是一份空汇总。
    #[must_use]
    pub const fn of(counts: Counts, end: String, cancelled: bool, elapsed: Duration) -> Self {
        Self {
            end,
            cancelled,
            rtt: counts.rtt,
            video_bytes: counts.video_bytes,
            relay_bytes: counts.relay_bytes,
            elapsed,
        }
    }
}

/// 一次访问的选项（[`drive_with`]）。
#[derive(Debug, Clone)]
pub struct VisitOptions {
    /// 通过服务器连接、[`PathPolicy::Auto`] 时直连打不通怎么办。同意过一次（走了中继）之后，
    /// 这次访问里断线重连不再问。
    pub consent: RelayConsent,
    /// 整次访问的累计数：调用方留一份同样的，工具条和结束汇总从它读。
    pub meter: Arc<VisitMeter>,
    /// 用户换路径的要求：调用方留一份同样的，工具条上点“改用中继”“改回直连”时调 [`PathSwitch::request`]。
    pub switch: Arc<PathSwitch>,
    /// 传给 [`drive_with`] 的认证凭证是什么时候拿到的。只对会过期的凭证有意义（见 [`ViewEnv::renew`]）。
    pub issued: Instant,
}

impl Default for VisitOptions {
    /// 打不通时直接用中继（和以前一样），计数是新的一份，没有换路径的要求。
    fn default() -> Self {
        Self {
            consent: RelayConsent::Allow,
            meter: Arc::new(VisitMeter::new()),
            switch: Arc::new(PathSwitch::new()),
            issued: Instant::now(),
        }
    }
}

/// 用户在会话中换路径的要求（工具条上的“改用中继”“改回直连”，见 `docs/design/peerdesk/pages/relay.md`）。
///
/// 只放最新的一个要求：访问驱动在后台按它拨号（改用中继只走中继，改回直连只走直连），新连接建好之前
/// 旧会话照常；换不成时发 [`ViewEvent::SwitchFailed`]，留在原来的路径上。
#[derive(Debug, Default)]
pub struct PathSwitch {
    wanted: Mutex<Option<Route>>,
    wake: Notify,
}

impl PathSwitch {
    /// 还没有要求。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 要求换到 `to`。还没处理的要求被新的替换。
    pub fn request(&self, to: Route) {
        *self.wanted.lock().unwrap_or_else(PoisonError::into_inner) = Some(to);
        self.wake.notify_one();
    }

    /// 等下一个要求。
    async fn next(&self) -> Route {
        loop {
            let wanted = self
                .wanted
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(to) = wanted {
                return to;
            }
            // 要求在“看过是空的”之后才到时，notify_one 留下的许可让这里立刻醒来，不会漏掉
            self.wake.notified().await;
        }
    }
}

/// 访问过程中发给界面的事件（结束由 [`drive`] 的返回值给出）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewEvent {
    /// 连上了，开始握手。
    Connected {
        /// 对端指纹。
        peer: String,
        /// 对端地址。
        remote: SocketAddr,
        /// 直连还是中继。
        route: Route,
        /// 路径的具体说明（种类和往返时间），直接连地址时为空。
        detail: String,
        /// 连接时测得的直连和中继往返（测不到为空；中继的见 [`Counts::rtts`]）。中继快 15 ms 以上时
        /// 工具条建议改用中继（[`Rtts::relay_faster`]）。
        rtts: Rtts,
    },
    /// 网络断了，正在换通道重连（第几次，断开的原因）。
    Reconnecting {
        /// 第几次重连。
        attempt: u32,
        /// 断开的原因（原文，界面放进详情）。
        why: String,
        /// 为什么在重连：网络断了；重拨也失败时是重拨失败的原因（例如对方不在线了）。
        reason: Reason,
    },
    /// 服务器的通知（例如免费额度用完），访问随之结束。
    Notice(String),
    /// 剪贴板事件（内容太大没有同步等），界面短暂提示，会话继续。
    Clipboard(ClipNote),
    /// 每秒一次的链路质量（往返时间、丢包、排队），工具条据此提示网络状况。
    Quality(LinkQuality),
    /// 握手完成，得知被控端的系统和电脑名（老版本为未知、空）。
    Peer(PeerOs, String),
    /// 用户要求换到 `to` 没换成（`why` 是原因），会话留在原来的路径上。换成了的是一个新的
    /// [`ViewEvent::Connected`]。
    SwitchFailed {
        /// 要换到的路径。
        to: Route,
        /// 没换成的原因（原文）。
        why: String,
        /// 原因的分类（界面按语言说）。
        reason: Reason,
    },
}

/// 调用方（桌面界面、手机端）提供的东西。每次会话（重连、升级直连之后）都重新要一遍。
pub trait ViewEnv: Send + Sync {
    /// 发一个事件给界面。
    fn event(&self, event: ViewEvent);
    /// 这一次会话的画面去向。
    fn sink(&self) -> Box<dyn ScreenSink>;
    /// 握手配置（本端的能力、认证方式）。
    fn session(&self, identity: &Identity, policy: &Policy, auth: Auth) -> SessionConfig;
    /// 本机剪贴板；`None` 表示不同步剪贴板。
    fn clipboard(&self) -> Option<ClipboardHandle>;
    /// 声音去向；`None` 表示本机不播放声音。
    fn audio(&self) -> Option<AudioOut>;
    /// 显示画面的区域（像素），变了被控端按它编码；`None` 表示不告诉被控端。
    fn view(&self) -> Option<watch::Receiver<(u16, u16)>>;
    /// 握手完成后交出连接（文件管理用），会话结束时交出 `None`。
    fn on_link(&self) -> Option<LinkHook>;
    /// 会话记录的设置；开关关着时为 `None`。
    fn record(&self) -> Option<RecordSetup>;
    /// 数据目录：身份、集群节点缓存。
    fn data_dir(&self) -> &Path;
    /// H.264 解码器从哪来；默认 `None`，用控制端默认的（见 [`ControllerOptions::decoder`]）。
    fn decoder(&self) -> Option<controller::DecoderFactory> {
        None
    }
    /// 这次访问要什么。默认是画面和键鼠（远程控制）；只要终端或文件时给不含画面的用途：
    /// 被控端不开采集和编码，也就不发画面，这里不解码、不显示（不调 [`ViewEnv::sink`]、
    /// [`ViewEnv::clipboard`]、[`ViewEnv::audio`]、[`ViewEnv::view`]、[`ViewEnv::decoder`]），输入也不用。
    /// 走中继时这样的访问几乎不花中继流量，是它存在的理由之一。
    fn purpose(&self) -> Purpose {
        Purpose::PICTURE
    }
    /// 是否允许在已连接的中继上自动改走直连。调用方无法接续正在使用的流时可关闭。
    /// 仅影响会话中的自动切换，不改变初次拨号策略或用户明确选择的路径。
    fn allow_direct_upgrade(&self) -> bool {
        true
    }
    /// 重新取一份认证凭证。同账号连接用的是服务器签发的短期票据，几分钟就失效：断线重连、升级直连、
    /// 换路径都是一条新连接，要用新票据，不能拿开始时那张（见 `viewer/credential.rs`）。
    /// `None`（默认）表示凭证是用户填的密码，不会过期，也没有地方重新取。
    fn renew(&self) -> Option<Renewal> {
        None
    }
}

/// 会话结束的原因是不是网络断了（应当换通道重连），而不是对方或自己结束的（见 [`crate::reason`]）。
pub use crate::reason::network_lost;

/// 一次访问的结果给界面看的原因：自己断开的是 [`Reason::Cancelled`]，正常结束看结束原因，出错看错误。
#[must_use]
pub fn visit_failure(result: &Result<Summary, NetError>) -> Failure {
    match result {
        Ok(summary) if summary.cancelled => Failure {
            reason: Reason::Cancelled,
            details: summary.end.clone(),
        },
        Ok(summary) => Failure::of_text(&summary.end),
        Err(e) => Failure::of_error(e),
    }
}

/// 免费额度用完时给用户看的话。
#[must_use]
pub fn free_limit_text(retry_secs: u32) -> String {
    let minutes = retry_secs.div_ceil(60).max(1);
    format!(
        "{}，请约 {minutes} 分钟后重试（免费用户每 10 分钟的中继流量有限额）",
        crate::reason::FREE_LIMIT
    )
}

/// 要试的服务器：用户配置的那个在前，然后是缓存的其他节点（去重）。
#[must_use]
pub fn server_order(seed: Server, cached: Vec<Server>) -> Vec<Server> {
    let mut list = vec![seed];
    for n in cached {
        if !list.iter().any(|s| s.addr == n.addr) {
            list.push(n);
        }
    }
    list
}

/// 读缓存的集群节点（每行 `地址 指纹`），读不懂的行跳过。
#[must_use]
pub fn load_nodes(dir: &Path) -> Vec<Server> {
    std::fs::read_to_string(dir.join(NODES_FILE))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (addr, pin) = line.split_once(' ')?;
            Some(Server {
                addr: addr.parse::<SocketAddr>().ok()?.into(),
                pin: Some(crate::identity::parse_hex(pin.trim()).ok()?),
            })
        })
        .collect()
}

/// 存集群节点缓存。
///
/// # Errors
/// 写文件失败。
pub fn save_nodes(dir: &Path, nodes: &[Server]) -> std::io::Result<()> {
    let text: String = nodes
        .iter()
        .filter_map(|n| {
            Some(format!(
                "{} {}\n",
                n.addr.socket()?,
                to_hex(n.pin.as_ref()?)
            ))
        })
        .collect();
    std::fs::write(dir.join(NODES_FILE), text)
}

/// 控制端绑定的地址：直接连地址时跟它同一地址族；通过服务器连接时用双栈端口
/// （IPv4 和 IPv6 的候选路径都能探测）。
#[must_use]
pub const fn bind_for(target: &ViewTarget) -> SocketAddr {
    match target {
        ViewTarget::Addr { addr, .. } if addr.is_ipv6() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
        }
        ViewTarget::Addr { .. } => SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
        ViewTarget::Device { .. } => SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0),
    }
}

/// 控制端的一次访问：访问号，以及上一份记录的会话号和“为什么有下一份”。
///
/// 升级直连、断线重连会换新连接和新会话号；新的那份会话记录的文件头写上一份的会话号和原因，两份能接上。
#[derive(Debug)]
pub struct Visit {
    id: Option<[u8; 16]>,
    last_session: Option<[u8; 16]>,
    pending: Option<PreviousReason>,
}

impl Visit {
    /// 开始一次访问。生成不出访问号（系统随机数不可用）时写日志，这次访问不记录。
    #[must_use]
    pub fn new() -> Self {
        let id = new_visit_id()
            .inspect_err(|e| log::warn!("生成访问号失败，这次访问不记录会话：{e}"))
            .ok();
        Self {
            id,
            last_session: None,
            pending: None,
        }
    }

    /// 一次新的会话（新连接握手完成）开始：交出这份记录的设置，并记下它的会话号给下一份用。
    /// 记录关着（`setup` 为 `None`）、或没有访问号时为 `None`。
    pub fn begin(
        &mut self,
        session_id: Option<[u8; 16]>,
        setup: Option<RecordSetup>,
    ) -> Option<ViewRecordSetup> {
        let previous = self
            .last_session
            .zip(self.pending.take())
            .map(|(session_id, reason)| Previous { session_id, reason });
        self.last_session = session_id;
        Some(ViewRecordSetup {
            setup: setup?,
            visit_id: self.id?,
            previous,
        })
    }

    /// 走中继时打通了直连，要在直连上重新开始。
    pub const fn note_upgrade(&mut self) {
        self.pending = Some(PreviousReason::Upgraded);
    }

    /// 用户换了路径，要在新路径上重新开始。
    pub const fn note_switch(&mut self) {
        self.pending = Some(PreviousReason::Switched);
    }

    /// 网络断了，要重连。
    pub const fn note_lost(&mut self) {
        self.pending = Some(PreviousReason::Reconnected);
    }
}

impl Default for Visit {
    fn default() -> Self {
        Self::new()
    }
}

/// 一次访问里跨会话的状态：会话记录的串联、打不通时用不用中继、累计数、用户换路径。
struct VisitState {
    visit: Mutex<Visit>,
    /// 走了中继（同意过）之后改成 [`RelayConsent::Allow`]：断线重连时不再问。
    consent: Mutex<RelayConsent>,
    meter: Arc<VisitMeter>,
    switch: Arc<PathSwitch>,
    /// 用户主动改用了中继：这次访问不再自动升级回直连，断线重连也只走中继；改回直连后清掉。
    relay_chosen: AtomicBool,
    /// 当前的认证凭证：会过期的在每条新连接之前换新。
    credential: CredentialSlot,
    /// 这次访问已经通过一次认证（之后的断线、切换失败都应当重连，认证失败也不再是“密码填错了”）。
    established: Arc<AtomicBool>,
    trail: Trail,
}

/// 一次会话的结果：正常结束（结束原因）、网络断了（可以重连）、服务器通知（例如免费额度用完）。
enum Outcome {
    Done(String),
    Lost(String),
    Notice(String),
    /// 在后台建好了另一条路径的连接（自动升级到直连，或者用户换路径）：结束这一次会话，在新连接上重新开始。
    Moved(Box<Dialed>, PreviousReason),
}

/// 通过服务器连接时拨号要的东西（换路径、升级时再拨一次）。
struct Via {
    servers: Vec<Server>,
    device: Lookup,
    account: String,
}

/// 这次拨号（开始、断线重连）按什么路径要求：用户主动改用了中继，断线重连也只走中继
/// （不再自动升级回直连）；没改过的照会话原来的要求。
const fn reconnect_policy(policy: PathPolicy, relay_chosen: bool) -> PathPolicy {
    if relay_chosen {
        PathPolicy::RelayOnly
    } else {
        policy
    }
}

/// 用户要换的路径怎么拨：改用中继只走中继（用户自己选的，不用再问），改回直连只走直连。
const fn switch_policy(to: Route) -> PathPolicy {
    match to {
        Route::Relay => PathPolicy::RelayOnly,
        Route::Direct => PathPolicy::DirectOnly,
    }
}

/// 等用户换路径的要求，在后台按要求的路径拨号，通了就交出新连接。已经在那条路径上的要求不用管；
/// 换不成（直接连地址的会话没有服务器可问、拨号失败）时告诉界面原因，留在原来的路径上，等下一个要求。
async fn switch_on_request(
    node: &Node,
    via: Option<&Via>,
    route: Route,
    state: &VisitState,
    env: &Arc<dyn ViewEnv>,
) -> Dialed {
    loop {
        let to = state.switch.next().await;
        if to == route {
            crate::note!(info, "控制：已经在 {to:?} 上，不用换");
            continue;
        }
        crate::note!(
            info,
            "控制：用户要求换到 {to:?}，在后台建新连接，旧会话照常"
        );
        let result = match via {
            Some(via) => {
                let account = state.credential.account_or(&via.account);
                match dial_via(node, &via.servers, &via.device, switch_policy(to), &account).await {
                    // 新连接要重新认证：旧会话还在时就把新凭证取好，取不到就不换
                    Ok(dialed) => state
                        .credential
                        .refresh(env, credential::BEFORE_MOVE)
                        .await
                        .map(|()| dialed)
                        .map_err(|why| (why, Reason::AccountGrant)),
                    Err(e) => Err((e.to_string(), Reason::of_error(&e))),
                }
            }
            None => Err((
                "直接连地址的会话不经过服务器，没有别的路径可换".to_owned(),
                Reason::Other,
            )),
        };
        match result {
            Ok(dialed) => return dialed,
            Err((why, reason)) => {
                crate::note!(warn, "控制：换到 {to:?} 没成功（{why}），留在 {route:?} 上");
                env.event(ViewEvent::SwitchFailed { to, why, reason });
            }
        }
    }
}

/// 走了中继（同意过，或者本来就允许）：这次访问里断线重连时不再问。
fn remember_consent(consent: &Mutex<RelayConsent>, path: Route) {
    if path == Route::Relay {
        *consent.lock().unwrap_or_else(PoisonError::into_inner) = RelayConsent::Allow;
    }
}

/// 走中继时每次试直连之前等多久：先走中继出画面的（[`PathPolicy::RelayFirst`]）1 秒后就试；
/// 打不通才走的中继刚试过直连，按 [`UPGRADE_SCHEDULE`] 逐渐拉长；之后每 [`UPGRADE_EVERY`] 一次。
fn upgrade_waits(policy: PathPolicy) -> impl Iterator<Item = Duration> {
    let first = if policy == PathPolicy::RelayFirst {
        vec![RELAY_FIRST_UPGRADE]
    } else {
        UPGRADE_SCHEDULE.to_vec()
    };
    first.into_iter().chain(std::iter::repeat(UPGRADE_EVERY))
}

/// 走中继时在后台反复试直连，通了就交出这条连接（不返回就是一直没通）。
async fn find_direct(
    node: &Node,
    servers: &[Server],
    device: &Lookup,
    policy: PathPolicy,
    account: &str,
    credential: &CredentialSlot,
    env: &Arc<dyn ViewEnv>,
) -> Dialed {
    let mut waits = upgrade_waits(policy);
    loop {
        let wait = waits.next().unwrap_or(UPGRADE_EVERY);
        tokio::time::sleep(wait).await;
        // 只试直连：成功的一定是直连（不碰中继，也就不用问用户）
        let account = credential.account_or(account);
        match dial_via(node, servers, device, PathPolicy::DirectOnly, &account).await {
            Ok(dialed) => {
                // 新连接要重新认证：没有新凭证就切过去，只会被拒绝、把正常的中继会话也断掉
                if let Err(why) = credential.refresh(env, credential::BEFORE_MOVE).await {
                    crate::note!(warn, "控制：直连打通了，但{why}，继续走中继");
                    continue;
                }
                crate::note!(
                    info,
                    "控制：直连打通了（{}），从中继切过去",
                    dialed.route.label()
                );
                return dialed;
            }
            Err(e) => crate::note!(info, "控制：试直连没通（{e}），继续走中继"),
        }
    }
}

/// 跑一次访问：连上、跑会话；网络断了重连，走中继时打通直连就切过去，直到正常结束、
/// 收到服务器通知或重连次数用完。`input` 里的事件转给当前这一次会话（重连后转给新会话）。
/// 打不通时直接用中继，计数不交给调用方（见 [`drive_with`]）。
///
/// # Errors
/// 第一次就连不上，或者重连次数用完。
pub async fn drive(
    node: &Node,
    identity: &Identity,
    policy: &Policy,
    target: ViewTarget,
    auth: Auth,
    env: Arc<dyn ViewEnv>,
    input: mpsc::Receiver<InputEvent>,
) -> Result<Summary, NetError> {
    let options = VisitOptions::default();
    drive_with(node, identity, policy, target, auth, env, input, options).await
}

/// 同 [`drive`]，打不通时按 `options.consent` 决定用不用中继，累计数写进 `options.meter`。
///
/// # Errors
/// 第一次就连不上、用户没同意用中继，或者重连次数用完。
#[allow(clippy::too_many_arguments)]
pub async fn drive_with(
    node: &Node,
    identity: &Identity,
    policy: &Policy,
    target: ViewTarget,
    auth: Auth,
    env: Arc<dyn ViewEnv>,
    input: mpsc::Receiver<InputEvent>,
    options: VisitOptions,
) -> Result<Summary, NetError> {
    let current: Arc<Mutex<Option<mpsc::Sender<InputEvent>>>> = Arc::new(Mutex::new(None));
    let forward = Arc::clone(&current);
    let mut input = input;
    let forwarder = tokio::spawn(async move {
        while let Some(event) = input.recv().await {
            let tx = forward
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(tx) = tx {
                let _ = tx.send(event).await;
            }
        }
    });
    let started = Instant::now();
    let mut attempt = 0u32;
    let mut upgraded: Option<Box<Dialed>> = None;
    // 一次访问（从点连接到最终断开）：升级直连和断线重连换了连接，记录靠它串起来
    let visit = Visit::new();
    let trail = Trail::new(visit.id);
    let _end = EndLine(trail.clone());
    let state = VisitState {
        visit: Mutex::new(visit),
        trail,
        consent: Mutex::new(options.consent),
        meter: options.meter,
        switch: options.switch,
        relay_chosen: AtomicBool::new(false),
        credential: CredentialSlot::new(auth, options.issued),
        established: Arc::new(AtomicBool::new(false)),
    };
    let mut rejected = false;
    // 这一轮断线从什么时候开始
    let mut lost_at = Instant::now();
    let result = loop {
        let (tx, rx) = mpsc::channel(256);
        *current.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
        let session_started = Instant::now();
        state.trail.enter(Step::Dial, "", None);
        let outcome = one_session(
            node,
            identity,
            policy,
            &target,
            &env,
            rx,
            upgraded.take(),
            &state,
        )
        .await;
        rejected &= outcome.is_err();
        match outcome {
            Ok(Outcome::Done(end)) => {
                break Ok(Summary::of(
                    state.meter.counts(),
                    end,
                    false,
                    started.elapsed(),
                ))
            }
            // 换了路径（升级到直连、用户换路径）：不算重连次数
            Ok(Outcome::Moved(dialed, why)) => {
                state
                    .trail
                    .enter(Step::Move, &format!("{why:?} 到 {:?}", dialed.path), None);
                let mut visit = state.visit.lock().unwrap_or_else(PoisonError::into_inner);
                if why == PreviousReason::Switched {
                    visit.note_switch();
                    state
                        .relay_chosen
                        .store(dialed.path == Route::Relay, Ordering::Relaxed);
                } else {
                    visit.note_upgrade();
                }
                upgraded = Some(dialed);
            }
            Ok(Outcome::Notice(text)) => {
                env.event(ViewEvent::Notice(text.clone()));
                break Ok(Summary::of(
                    state.meter.counts(),
                    text,
                    false,
                    started.elapsed(),
                ));
            }
            Ok(Outcome::Lost(why)) => {
                if attempt == 0 || session_started.elapsed() >= STABLE_AFTER {
                    attempt = 0;
                    lost_at = Instant::now();
                }
                state
                    .trail
                    .enter(Step::Lost, &why, Some(Reason::NetworkLost));
                if !may_retry(attempt, lost_at.elapsed(), Reason::NetworkLost) {
                    break Err(NetError::Closed(why));
                }
                attempt += 1;
                state
                    .visit
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .note_lost();
                crate::note!(warn, "控制：网络断开（{why}），第 {attempt} 次重连");
                env.event(ViewEvent::Reconnecting {
                    attempt,
                    why,
                    reason: Reason::NetworkLost,
                });
                tokio::time::sleep(RECONNECT_GAP).await;
            }
            // 对方不认这次的凭证
            Err(e) if Reason::of_error(&e) == Reason::WrongPassword => {
                let established = state.established.load(Ordering::Relaxed);
                state
                    .trail
                    .enter(Step::Rejected, &e.to_string(), Some(Reason::of_error(&e)));
                match state.credential.after_reject(&env, established, rejected) {
                    AfterReject::Renew => {
                        rejected = true;
                        crate::note!(warn, "控制：对方不认这张账号票据（{e}），换一张新的再连");
                        if established {
                            env.event(ViewEvent::Reconnecting {
                                attempt: attempt.max(1),
                                why: e.to_string(),
                                reason: Reason::AccountGrant,
                            });
                        }
                    }
                    AfterReject::Stop(why) => break Err(NetError::Closed(why)),
                    AfterReject::Report => break Err(e),
                }
            }
            // 第一次就连不上：直接报错；连上过之后（断线重连、换路径后的新会话）连不上：再试，
            // 用完次数再报错。用户没同意用中继也直接结束：再试只会再问一遍。
            Err(e)
                if (attempt > 0 || state.established.load(Ordering::Relaxed))
                    && may_retry(
                        attempt,
                        // 换路径后的新会话直接连不上：这一轮断线从现在开始算
                        if attempt == 0 {
                            Duration::ZERO
                        } else {
                            lost_at.elapsed()
                        },
                        Reason::of_error(&e),
                    )
                    && !matches!(e, NetError::RelayDeclined(_)) =>
            {
                if attempt == 0 {
                    lost_at = Instant::now();
                }
                attempt += 1;
                state
                    .trail
                    .enter(Step::Lost, &e.to_string(), Some(Reason::of_error(&e)));
                env.event(ViewEvent::Reconnecting {
                    attempt,
                    why: e.to_string(),
                    reason: Reason::of_error(&e),
                });
                tokio::time::sleep(RECONNECT_GAP).await;
            }
            Err(e) => break Err(e),
        }
    };
    forwarder.abort();
    let since_lost = if attempt == 0 {
        Duration::ZERO
    } else {
        lost_at.elapsed()
    };
    state.trail.end(
        result.as_ref().map(|summary| summary.end.as_str()),
        since_lost,
    );
    result
}

/// 节点缓存只供下次拨号使用。优先推进当前会话，并行刷新一次。
/// 会话结束、切路或取消时，未完成的查询随会话释放，不留后台任务。
async fn with_node_refresh<T>(
    session: impl std::future::Future<Output = T>,
    node: &Node,
    target: &ViewTarget,
    data_dir: &Path,
) -> T {
    let ViewTarget::Device { server, .. } = target else {
        return session.await;
    };
    tokio::pin!(session);
    let refresh = tokio::select! {
        biased;
        result = &mut session => return result,
        nodes = fetch_nodes(node, server) => nodes,
    };
    if let Ok(nodes) = refresh {
        if !nodes.is_empty() {
            let _ = save_nodes(data_dir, &nodes);
        }
    }
    session.await
}

/// 连一次并跑一次会话。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
async fn one_session(
    node: &Node,
    identity: &Identity,
    policy: &Policy,
    target: &ViewTarget,
    env: &Arc<dyn ViewEnv>,
    input: mpsc::Receiver<InputEvent>,
    upgraded: Option<Box<Dialed>>,
    state: &VisitState,
) -> Result<Outcome, NetError> {
    let data_dir = env.data_dir();
    // 走中继时，会话中在后台试直连（用户没要求只走中继、也没主动改用中继时）
    let mut direct_search = None;
    let relay_chosen = state.relay_chosen.load(Ordering::Relaxed);
    // 通过服务器连接时换路径要用的
    let mut via = None;
    // 走中继时的本机转发器要保持到会话结束。
    let (link, shim, route, detail, rtts): (_, Option<Shim>, _, _, _) = match target {
        ViewTarget::Addr { addr, pin } => (
            {
                let started = Instant::now();
                let link = state
                    .credential
                    .alongside(env, node.connect(*addr, pin.as_ref()))
                    .await;
                crate::conn!(
                    "dial",
                    "ok={} {} path=Addr family={} local_port={} remote_port={} total_ms={} why={}",
                    u8::from(link.is_ok()),
                    state.trail.tag(),
                    crate::connlog::family(addr),
                    node.local_addr().map_or(0, |a| a.port()),
                    addr.port(),
                    crate::connlog::ms(started.elapsed()),
                    link.as_ref().err().map_or_else(
                        || "none".to_owned(),
                        |e| crate::connlog::quote(&e.to_string())
                    )
                );
                link?
            },
            None,
            Route::Direct,
            String::new(),
            Rtts::default(),
        ),
        ViewTarget::Device {
            server,
            device,
            policy,
            account,
        } => {
            // 历史缓存可能来自另一家自建服务器。带会话的连接只使用本次配置的种子。
            let servers = if account.is_empty() {
                server_order(*server, load_nodes(data_dir))
            } else {
                vec![*server]
            };
            let dialed = match upgraded {
                Some(dialed) => *dialed,
                None => {
                    let consent = state
                        .consent
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    let consent = match consent {
                        // 连上过之后再拨都是断线重连：中继也不通时先别问
                        RelayConsent::Ask(ask) if state.established.load(Ordering::Relaxed) => {
                            RelayConsent::AskWhenReachable(ask)
                        }
                        other @ (RelayConsent::Ask(_)
                        | RelayConsent::AskWhenReachable(_)
                        | RelayConsent::Allow
                        | RelayConsent::Deny(_)) => other,
                    };
                    let policy = reconnect_policy(*policy, relay_chosen);
                    let account = state.credential.account_or(account);
                    // 换凭证和拨号同时进行，不多等；拨号失败就不必换了
                    state
                        .credential
                        .alongside(
                            env,
                            dial_with(node, &servers, device, policy, &account, &consent),
                        )
                        .await?
                }
            };
            remember_consent(&state.consent, dialed.path);
            if dialed.shim.is_some()
                && policy.upgrades()
                && !relay_chosen
                && env.allow_direct_upgrade()
            {
                direct_search = Some((servers.clone(), *device, *policy, account.clone()));
            }
            via = Some(Via {
                servers: servers.clone(),
                device: *device,
                account: account.clone(),
            });
            let rtt = dialed.rtt_us.map_or_else(String::new, |us| {
                format!(
                    " {:.1} ms",
                    Duration::from_micros(us).as_secs_f64() * 1000.0
                )
            });
            let note = if dialed.shim.is_some() && !dialed.relay_note.is_empty() {
                format!("，{}", dialed.relay_note)
            } else {
                String::new()
            };
            let detail = format!("{}{rtt}{note}", dialed.route.label());
            (dialed.link, dialed.shim, dialed.path, detail, dialed.rtts)
        }
    };
    crate::note!(
        info,
        "控制：已连上 {}（{}），路径 {route:?} {detail}",
        link.remote_addr(),
        to_hex(link.peer_fingerprint())
            .get(..16)
            .unwrap_or_default()
    );
    // 计数：会话把连接拿走之后靠这个句柄量往返和中继字节；它只活到这次会话结束
    let tap = link.tap();
    state.meter.begin(route, rtts);
    state.meter.sample(&tap, route);
    env.event(ViewEvent::Connected {
        peer: to_hex(link.peer_fingerprint()),
        remote: link.remote_addr(),
        route,
        detail,
        // 和计数里的一致：升级成直连时没量中继，沿用这次访问里之前量到的
        rtts: state.meter.counts().rtts,
    });
    // 会话记录：会话号在 link 交给会话之前取
    let record = state
        .visit
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .begin(link.session_id().ok(), env.record());
    let auth = state.credential.auth();
    // 认证的结果写一行（对方那边也有一行，用 link 对照）：通过在回调里写，没通过在会话返回后写
    let credential = format!(
        "side=controller {} link={} route={route:?} {}",
        state.trail.tag(),
        crate::connlog::link_id(&link),
        state.credential.describe()
    );
    let handshake = Instant::now();
    let accepted = Arc::new(AtomicBool::new(false));
    let established = {
        let env = Arc::clone(env);
        let passed = Arc::clone(&state.established);
        let (accepted, credential) = (Arc::clone(&accepted), credential.clone());
        let trail = state.trail.clone();
        controller::EstablishedHook(Arc::new(move |caps: Caps, name: &str| {
            passed.store(true, Ordering::Relaxed);
            accepted.store(true, Ordering::Relaxed);
            crate::conn!(
                "auth",
                "{credential} ok=1 handshake_ms={} peer_os={:?}",
                crate::connlog::ms(handshake.elapsed()),
                caps.os()
            );
            trail.enter(Step::Live, "认证通过", None);
            env.event(ViewEvent::Peer(caps.os(), name.to_owned()));
        }))
    };
    let purpose = env.purpose();
    // 两种会话收成同一个结果：为什么结束、收到的画面字节数
    let session = async {
        if purpose.picture() {
            let report = controller::run(
                link,
                ControllerOptions {
                    decoder: env.decoder(),
                    record,
                    session: env.session(identity, policy, auth.clone()),
                    deadline_us: FRAME_DEADLINE_US,
                    duration: None,
                    clipboard: env.clipboard(),
                    on_established: Some(established),
                    on_link: env.on_link(),
                    on_quality: {
                        let (env, meter) = (Arc::clone(env), Arc::clone(&state.meter));
                        Some(controller::QualityHook(Arc::new(move |q| {
                            meter.video(q.video_bytes);
                            env.event(ViewEvent::Quality(q));
                        })))
                    },
                    audio: env.audio(),
                    view: env.view(),
                },
                env.sink(),
                input,
                None,
            )
            .await?;
            Ok((report.end, report.video_bytes))
        } else {
            // 没有画面：不要解码器、剪贴板、声音、显示区域，会话记录也没有可记的画面
            let _ = (record, input);
            let report = controller::run_quiet(
                link,
                controller::QuietOptions {
                    session: env.session(identity, policy, auth.clone()),
                    purpose,
                    on_established: Some(established),
                    on_link: env.on_link(),
                },
            )
            .await?;
            Ok::<_, NetError>((report.end, 0))
        }
    };
    // 定时量往返和中继字节（工具条、关窗口时的汇总要用）；走中继时盯着中继的通知：
    // 免费额度用完就结束会话并告诉用户原因。
    let watch = async {
        loop {
            tokio::time::sleep(WATCH_EVERY).await;
            state.meter.sample(&tap, route);
            if let Some((_, retry)) = shim.as_ref().and_then(Shim::notice) {
                return free_limit_text(retry);
            }
        }
    };
    let upgrade = async {
        match &direct_search {
            Some((servers, device, policy, account)) => {
                find_direct(
                    node,
                    servers,
                    device,
                    *policy,
                    account,
                    &state.credential,
                    env,
                )
                .await
            }
            None => std::future::pending().await,
        }
    };
    let switch = switch_on_request(node, via.as_ref(), route, state, env);
    let outcome = tokio::select! {
        // 旧连接随会话一起放开；被控端看到同一个控制端的新连接就结束旧会话（见 host_main）
        dialed = upgrade => Ok(Outcome::Moved(Box::new(dialed), PreviousReason::Upgraded)),
        dialed = switch => Ok(Outcome::Moved(Box::new(dialed), PreviousReason::Switched)),
        report = with_node_refresh(session, node, target, data_dir) => report.map(|(end, video_bytes)| {
            state.meter.video(video_bytes);
            if network_lost(&end) {
                Outcome::Lost(end)
            } else {
                Outcome::Done(end)
            }
        }),
        text = watch => Ok(Outcome::Notice(text)),
    };
    if let (Err(e), false) = (&outcome, accepted.load(Ordering::Relaxed)) {
        crate::conn!(
            "auth",
            "{credential} ok=0 handshake_ms={} why={} text={}",
            crate::connlog::ms(handshake.elapsed()),
            Reason::of_error(e).code(),
            crate::connlog::quote(&e.to_string())
        );
    }
    // 会话结束（不论原因）：最后量一次，这次会话的数并入整次访问
    state.meter.sample(&tap, route);
    state.meter.end();
    outcome
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::recorder::Retention;

    fn setup() -> Option<RecordSetup> {
        Some(RecordSetup {
            dir: std::env::temp_dir().join("peerdesk-viewer-visit"),
            retention: Retention::default(),
            program_version: None,
            commit: None,
        })
    }

    /// 网络断十几秒又恢复：重连要撑得过去；不是网络的原因（对方忙、拒绝）仍只试三次。
    #[test]
    fn reconnecting_outlasts_a_short_network_outage() {
        let s = Duration::from_secs;
        for reason in [
            Reason::NoRoute,
            Reason::ServerUnreachable,
            Reason::DeviceOffline,
        ] {
            assert!(may_retry(8, s(40), reason), "{reason:?}");
            assert!(!may_retry(8, s(61), reason), "{reason:?}");
        }
        assert!(may_retry(2, s(100), Reason::NoRoute));
        assert!(!may_retry(RECONNECT_TRIES, s(5), Reason::Busy));
        assert!(!may_retry(RECONNECT_TRIES, s(5), Reason::HostPermission));
    }

    /// 用户主动改用了中继：断线重连也只走中继；没改过的照原来的要求（包括先中继后升级）。
    #[test]
    fn a_reconnect_after_choosing_the_relay_stays_on_the_relay() {
        for policy in [PathPolicy::Auto, PathPolicy::RelayFirst] {
            assert_eq!(reconnect_policy(policy, true), PathPolicy::RelayOnly);
            assert_eq!(reconnect_policy(policy, false), policy);
        }
    }

    #[test]
    fn a_visit_chains_its_sessions() {
        let mut visit = Visit::new();
        // 第一份：没有上一份
        let first = visit.begin(Some([1; 16]), setup()).unwrap();
        assert_eq!(first.previous, None);
        assert_ne!(first.visit_id, [0; 16]);
        // 升级直连：第二份接着第一份
        visit.note_upgrade();
        let second = visit.begin(Some([2; 16]), setup()).unwrap();
        assert_eq!(second.visit_id, first.visit_id, "同一次访问");
        assert_eq!(
            second.previous,
            Some(Previous {
                session_id: [1; 16],
                reason: PreviousReason::Upgraded
            })
        );
        // 断线重连：第三份接着第二份；原因只用一次
        visit.note_lost();
        let third = visit.begin(Some([3; 16]), setup()).unwrap();
        assert_eq!(third.previous.unwrap().session_id, [2; 16]);
        assert_eq!(third.previous.unwrap().reason, PreviousReason::Reconnected);
        // 用户换路径：第四份接着第三份，原因是换路径
        visit.note_switch();
        let fourth = visit.begin(Some([4; 16]), setup()).unwrap();
        assert_eq!(fourth.previous.unwrap().reason, PreviousReason::Switched);
        let again = visit.begin(Some([4; 16]), setup()).unwrap();
        assert_eq!(again.previous, None);
        // 会话号导不出来：下一份没有上一份可接
        visit.begin(None, setup()).unwrap();
        visit.note_lost();
        assert_eq!(visit.begin(Some([5; 16]), setup()).unwrap().previous, None);
        // 记录关着：不给设置，但串联的状态照常走
        visit.note_lost();
        assert!(visit.begin(Some([6; 16]), None).is_none());
        assert_eq!(
            visit.begin(Some([7; 16]), setup()).unwrap().previous,
            None,
            "原因在关着的那一份上用掉了"
        );
        // 没有访问号：不记录
        let mut broken = Visit {
            id: None,
            ..Visit::default()
        };
        assert!(broken.begin(Some([8; 16]), setup()).is_none());
    }

    /// 同一次访问里同意过一次（走了中继），之后断线重连时不再问；还没走过中继时照样问。
    #[test]
    fn consent_is_asked_once_per_visit() {
        let ask = crate::rendezvous::AskRelay(Arc::new(|_| tokio::sync::oneshot::channel().1));
        let consent = Mutex::new(RelayConsent::Ask(ask));
        remember_consent(&consent, Route::Direct);
        assert!(matches!(*consent.lock().unwrap(), RelayConsent::Ask(_)));
        remember_consent(&consent, Route::Relay);
        assert!(matches!(*consent.lock().unwrap(), RelayConsent::Allow));
        // 访问的默认选项：打不通直接用中继（和以前一样），计数从 0 开始
        let options = VisitOptions::default();
        assert!(matches!(options.consent, RelayConsent::Allow));
        assert_eq!(options.meter.counts(), Counts::default());
        // 汇总从计数来
        let counts = Counts {
            video_bytes: 5,
            relay_bytes: 7,
            rtt: Some(Duration::from_millis(3)),
            ..Counts::default()
        };
        let summary = Summary::of(counts, "完".into(), true, Duration::from_secs(2));
        assert_eq!(
            summary,
            Summary {
                end: "完".into(),
                cancelled: true,
                rtt: Some(Duration::from_millis(3)),
                video_bytes: 5,
                relay_bytes: 7,
                elapsed: Duration::from_secs(2),
            }
        );
    }

    /// 换路径的要求只留最新的一个；要求先到、等的人后来也拿得到；拨法和要求的路径一致。
    #[tokio::test]
    async fn switch_requests_keep_the_latest() {
        let switch = PathSwitch::new();
        switch.request(Route::Relay);
        switch.request(Route::Direct);
        assert_eq!(switch.next().await, Route::Direct);
        // 没有要求时一直等；要求来了就醒
        let waiting = tokio::time::timeout(Duration::from_millis(20), switch.next());
        assert!(waiting.await.is_err());
        let switch = Arc::new(switch);
        let later = Arc::clone(&switch);
        let woke = tokio::spawn(async move { later.next().await });
        tokio::task::yield_now().await;
        switch.request(Route::Relay);
        assert_eq!(woke.await.unwrap(), Route::Relay);
        assert_eq!(switch_policy(Route::Relay), PathPolicy::RelayOnly);
        assert_eq!(switch_policy(Route::Direct), PathPolicy::DirectOnly);
    }

    /// 试直连的间隔：先走中继出画面的 1 秒后就试；打不通才走的中继按计划逐渐拉长；之后固定间隔。
    #[test]
    fn upgrade_schedule() {
        let relay_first: Vec<_> = upgrade_waits(PathPolicy::RelayFirst).take(3).collect();
        assert_eq!(
            relay_first,
            [RELAY_FIRST_UPGRADE, UPGRADE_EVERY, UPGRADE_EVERY]
        );
        let after_consent: Vec<_> = upgrade_waits(PathPolicy::Auto).take(4).collect();
        assert_eq!(
            after_consent,
            [UPGRADE_SCHEDULE.as_slice(), &[UPGRADE_EVERY]].concat()
        );
    }

    /// 走中继时在后台试直连：没通（这里是设备不在线）就照常走中继，过一会儿再试，不会返回。
    #[tokio::test]
    async fn failed_upgrade_attempts_keep_the_relay() {
        let policy = Policy::recommended();
        let any: SocketAddr = ([127, 0, 0, 1], 0).into();
        let server_id = Identity::generate().unwrap();
        let server_node = Arc::new(Node::bind(any, &server_id, &policy).unwrap());
        let server = Server {
            addr: server_node.local_addr().unwrap().into(),
            pin: Some(server_id.fingerprint()),
        };
        let _signal = crate::service::SignalService::start(server_node, None);
        let ctrl = Node::bind(any, &Identity::generate().unwrap(), &policy).unwrap();
        let device = Lookup::Code(123_456_789);
        let servers = [server];
        let credential = CredentialSlot::new(Auth::Open, Instant::now());
        let env = credential::tests::password_env();
        let search = find_direct(
            &ctrl,
            &servers,
            &device,
            PathPolicy::RelayFirst,
            "",
            &credential,
            &env,
        );
        let waited = RELAY_FIRST_UPGRADE + Duration::from_millis(800);
        assert!(tokio::time::timeout(waited, search).await.is_err());
    }

    #[test]
    fn helpers_explain_and_order() {
        assert!(network_lost("timed out") && network_lost("connection lost"));
        assert!(!network_lost("对端结束会话：timed out") && !network_lost("用户结束"));
        assert!(free_limit_text(0).contains("约 1 分钟"));
        assert_eq!(Reason::of_text(&free_limit_text(30)), Reason::RelayQuota);
        let cancelled = Summary {
            cancelled: true,
            ..Summary::default()
        };
        assert_eq!(visit_failure(&Ok(cancelled)).reason, Reason::Cancelled);
        let ended = Summary {
            end: crate::reason::PEER_ENDED.into(),
            ..Summary::default()
        };
        assert_eq!(visit_failure(&Ok(ended)).reason, Reason::PeerClosed);
        let failed = visit_failure(&Err(NetError::Timeout("握手")));
        assert_eq!(
            (failed.reason, failed.details.as_str()),
            (Reason::NoRoute, "超时：握手")
        );
        assert!(free_limit_text(61).contains("约 2 分钟"));
        let s = |port: u16| Server {
            addr: SocketAddr::from(([1, 2, 3, 4], port)).into(),
            pin: None,
        };
        let order = server_order(s(1), vec![s(2), s(1), s(3), s(2)]);
        assert_eq!(order, vec![s(1), s(2), s(3)]);
        let device = ViewTarget::Device {
            server: s(1),
            device: Lookup::Device([0; 32]),
            policy: PathPolicy::Auto,
            account: String::new(),
        };
        assert!(bind_for(&device).is_ipv6());
        let v4 = ViewTarget::Addr {
            addr: s(1).addr.socket().unwrap(),
            pin: None,
        };
        let v6 = ViewTarget::Addr {
            addr: "[::1]:1".parse().unwrap(),
            pin: None,
        };
        assert!(bind_for(&v4).is_ipv4() && bind_for(&v6).is_ipv6());
    }
}

#[cfg(test)]
mod node_refresh_tests;
