//! PeerDesk 手机端的 Rust 核心（Android 和 iOS 共用）。界面用原生写，通过很薄的一层绑定调这里（见
//! `docs/research/R-android.md`）。
//!
//! - [`Session`]：一次访问（连上、断线重连、走中继时找机会切直连），用的是桌面端同一套驱动
//!   `peerdesk_net::viewer`。会话在自己的线程和运行时里跑，界面只拿到一个句柄。
//! - 事件用队列交给界面：界面在后台线程调 [`Session::next_event`] 取（状态、质量、错误），
//!   不从 Rust 的线程回调界面，生命周期简单。
//! - [`gesture`]：触控到鼠标的状态机。
//! - 解码器由平台层提供（Android 的 MediaCodec），Android 受助模式另启用 OpenH264。

#[cfg(any(test, target_os = "android", target_os = "ios"))]
mod account_http;
#[cfg(target_os = "android")]
mod android;
#[cfg(any(test, target_os = "android"))]
#[path = "android/assistance.rs"]
mod assistance;
pub mod backend;
pub mod decoder_setup;
pub mod gesture;
#[cfg(any(test, target_os = "ios"))]
mod ios;
pub mod keymap;
mod permission;
pub mod pump;
#[cfg(any(target_os = "android", test))]
mod share;
pub mod timing;
pub mod tools;
pub mod upload;
use permission::Permission;
use timing::{Mark, PhoneTimer};

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use peerdesk_core::auth::Auth;
use peerdesk_core::crypto::Policy;
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_core::session::SessionConfig;
use peerdesk_core::signal::parse_code;
use peerdesk_net::clipsync::ClipboardHandle;
use peerdesk_net::controller::{LinkHook, LinkQuality};
use peerdesk_net::reason::{Failure, Reason};
use peerdesk_net::recorder::{RecordSetup, Retention};
use peerdesk_net::rendezvous::{Lookup, Path as Route, PathPolicy, Server, OFFICIAL_SERVER};
use peerdesk_net::sessionlog;
use peerdesk_net::viewer::{self, ViewEnv, ViewTarget};
use peerdesk_net::{Identity, NetError, Node};
use tokio::sync::watch;

pub use peerdesk_net::controller::{DecoderFactory, ScreenSink};
pub use peerdesk_net::viewer::Summary;

/// 服务器地址没写端口时用的端口（和桌面端一样）。
pub use peerdesk_net::rendezvous::DEFAULT_PORT;
/// 输入事件队列的长度：满了就丢（界面那边按键不会快到这个程度）。
const INPUT_QUEUE: usize = 1024;

/// 每次会话（重连、升级直连之后）造一个画面去向。
pub type SinkFactory = Arc<dyn Fn() -> Box<dyn ScreenSink> + Send + Sync>;

/// 发给界面的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 连上了，开始握手。`route` 是直连还是中继，`detail` 是路径的说明（种类和往返时间）。
    Connected {
        /// TLS peer, used only after the matching Peer event.
        fingerprint: String,
        /// 直连还是中继。
        route: String,
        /// 路径说明。
        detail: String,
    },
    /// 握手完成：对方的系统和电脑名。
    Peer {
        /// 系统（Windows、macOS、Linux，老版本为未知）。
        os: String,
        /// 电脑名（老版本为空）。
        name: String,
    },
    /// 本轮握手确认的被控端权限，独立于本地暂停。
    ViewOnly { restricted: bool },
    /// 每秒一次的链路质量。
    Quality(LinkQuality),
    /// 网络断了，正在重连（第几次，原因）。
    Reconnecting {
        /// 第几次。
        attempt: u32,
        /// 原因的原文（界面放进详情）。
        why: String,
        /// 为什么在重连（界面按它说人话）。
        reason: Reason,
    },
    /// 切换未成功，原连接仍在工作。
    SwitchFailed {
        to: Route,
        why: String,
        reason: Reason,
    },
    /// 服务器的通知（例如免费额度用完），访问随之结束。
    Notice {
        /// 原文。
        text: String,
        /// 原因（界面按它说人话）。
        reason: Reason,
    },
    /// 断线重连、换线路要重新认证，而同账号的短期授权已经过期：界面向账号服务器再要一张，
    /// 用 [`Session::credential`] 交回来。
    CredentialNeeded,
    /// 访问结束。`ok` 为假时是失败，为真时是正常结束（包括自己断开）。
    Ended {
        /// 是不是正常结束（包括自己断开）。
        ok: bool,
        /// 核心的原文（界面放进可以复制的详情；老版本的界面直接显示它）。
        text: String,
        /// 原因（界面按它用本地语言说一句原因、一句办法）。
        reason: Reason,
    },
}

impl Event {
    #[cfg(any(test, target_os = "android", target_os = "ios"))]
    fn resets_gestures(&self) -> bool {
        matches!(
            self,
            Self::Connected { .. }
                | Self::Reconnecting { .. }
                | Self::ViewOnly { .. }
                | Self::Ended { .. }
        )
    }

    /// 写成一行 JSON 给界面（Kotlin、Swift 解析）。字段名固定，界面按 `type` 分。
    #[must_use]
    pub fn to_json(&self) -> String {
        match self {
            Self::Connected { route, detail, fingerprint } => format!(
                "{{\"type\":\"connected\",\"route\":{},\"detail\":{},\"fingerprint\":{}}}",
                json_string(route),
                json_string(detail), json_string(fingerprint)
            ),
            Self::Peer { os, name } => format!(
                "{{\"type\":\"peer\",\"os\":{},\"name\":{}}}",
                json_string(os),
                json_string(name)
            ),
            Self::ViewOnly { restricted } => format!(
                r#"{{"type":"view_only","restricted":{restricted}}}"#
            ),
            Self::Quality(q) => format!(
                "{{\"type\":\"quality\",\"rtt_ms\":{},\"loss_permille\":{},\"queue_ms\":{},\"fps\":{},\
                 \"recv_kbps\":{},\"decode_ms\":{},\"width\":{},\"height\":{},\"router_ms\":{},\
                 \"decoder\":{},\"fec\":{}}}",
                q.rtt_ms,
                q.loss_permille,
                q.queue_ms,
                q.fps,
                q.recv_kbps,
                q.decode_ms,
                q.width,
                q.height,
                q.router_ms
                    .map_or_else(|| "null".to_owned(), |ms| ms.to_string()),
                json_string(&q.decoder),
                json_string(q.fec)
            ),
            // 原来的字段不变，新加 `reason`（原因代号，见 `peerdesk_net::reason::Reason::code`）
            Self::Reconnecting {
                attempt,
                why,
                reason,
            } => format!(
                "{{\"type\":\"reconnecting\",\"attempt\":{attempt},\"why\":{},\"reason\":{}}}",
                json_string(why),
                json_string(reason.code())
            ),
            Self::SwitchFailed { to, why, reason } => format!(
                r#"{{"type":"switch_failed","to":"{to:?}","why":{},"reason":{}}}"#,
                json_string(why),
                json_string(reason.code())
            ),
            Self::CredentialNeeded => r#"{"type":"credential_needed"}"#.to_owned(),
            Self::Notice { text, reason } => format!(
                "{{\"type\":\"notice\",\"text\":{},\"reason\":{}}}",
                json_string(text),
                json_string(reason.code())
            ),
            Self::Ended { ok, text, reason } => format!(
                "{{\"type\":\"ended\",\"ok\":{ok},\"text\":{},\"reason\":{}}}",
                json_string(text),
                json_string(reason.code())
            ),
        }
    }
}

impl Event {
    /// 访问驱动的事件换成给界面的事件。剪贴板事件没有对应的（手机端第一版不同步剪贴板，
    /// `ViewEnv::clipboard` 给的是 `None`，不会有这个事件），为 None。
    #[must_use]
    pub fn from_view(event: viewer::ViewEvent) -> Option<Self> {
        Some(match event {
            viewer::ViewEvent::Connected {
                route,
                detail,
                peer,
                ..
            } => Self::Connected {
                fingerprint: peer,
                route: format!("{route:?}"),
                detail,
            },
            viewer::ViewEvent::Peer(os, name) => Self::Peer {
                os: format!("{os:?}"),
                name,
            },
            viewer::ViewEvent::Quality(q) => Self::Quality(q),
            viewer::ViewEvent::Reconnecting {
                attempt,
                why,
                reason,
            } => Self::Reconnecting {
                attempt,
                why,
                reason,
            },
            viewer::ViewEvent::Notice(text) => Self::Notice {
                reason: Reason::of_text(&text),
                text,
            },
            viewer::ViewEvent::Clipboard(_) => return None,
            viewer::ViewEvent::SwitchFailed { to, why, reason } => {
                Self::SwitchFailed { to, why, reason }
            }
        })
    }

    /// 还没开始就失败（例如设备码填错、服务器名查不到）的结束事件。
    #[must_use]
    pub fn failed(text: String) -> Self {
        let failure = Failure::of_text(&text);
        Self::Ended {
            ok: false,
            text: failure.details,
            reason: failure.reason,
        }
    }
}

/// JSON 字符串（带引号），控制字符、引号、反斜杠转义。
fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// 按用户填的服务器地址和设备码，得到要连的目标。服务器空着用官方服务器（[`OFFICIAL_SERVER`]）；
/// 填了自己的服务器就用它，可以写域名，没写端口用 [`DEFAULT_PORT`]。
///
/// # Errors
/// 设备码不是 9 位数字、服务器地址解析不了（原因写成白话）。
pub fn device_target(server: &str, code: &str) -> Result<ViewTarget, String> {
    let code = parse_code(code).ok_or_else(|| "设备码应为 9 位数字".to_owned())?;
    Ok(ViewTarget::Device {
        server: resolve_server(server)?,
        device: Lookup::Code(code),
        policy: PathPolicy::Auto,
        account: String::new(),
    })
}

/// Resolve an outbound application session. Only the pinned service receives
/// the device relay credential, even if a custom host resolves to the same IP.
///
/// # Errors
/// Invalid address or code, or no scoped credential for the official service.
pub fn device_target_with_relay(
    server: &str,
    code: &str,
    relay: String,
) -> Result<ViewTarget, String> {
    let mut target = device_target(server, code)?;
    if let ViewTarget::Device {
        server, account, ..
    } = &mut target
    {
        if server.addr == OFFICIAL_SERVER.addr {
            // The native client obtains both values over the authenticated
            // account API. The TLS pin must never be part of the wire token.
            let (credential, pin) = relay
                .split_once('@')
                .ok_or_else(|| "请先登录官方账号，或在网络设置中选择自建服务器".to_owned())?;
            let valid = credential.strip_prefix("r1.").is_some_and(|token| {
                token.len() == 43
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            });
            if !valid {
                return Err("请先登录官方账号，或在网络设置中选择自建服务器".into());
            }
            let signal_pin = peerdesk_net::identity::parse_hex(pin)
                .ok()
                .filter(|fingerprint| {
                    *fingerprint != [0; 32] && !pin.bytes().any(|b| b.is_ascii_uppercase())
                })
                .ok_or_else(|| "官方信令服务器指纹无效".to_owned())?;
            server.pin = Some(signal_pin);
            *account = credential.to_owned();
        } else if relay.strip_prefix("s1.").is_some_and(|token| {
            token.len() == 64
                && token
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        }) {
            *account = relay;
        }
    }
    Ok(target)
}

/// A restored password must only be presented to the authenticated device
/// that supplied it, even if its public code was reassigned.
///
/// # Errors
/// Invalid account, server, code or cloud password fingerprint.
pub fn session_target(
    server: &str,
    code: &str,
    relay: String,
    pin: &str,
) -> Result<ViewTarget, String> {
    let mut target = device_target_with_relay(server, code, relay)?;
    if !pin.is_empty() {
        let ViewTarget::Device {
            device, account, ..
        } = &mut target
        else {
            return Err("无法确认设备身份".into());
        };
        if account.is_empty() {
            return Err("请先登录以使用云端密码".into());
        }
        let fingerprint =
            peerdesk_net::identity::parse_hex(pin).map_err(|_| "无法确认设备身份".to_owned())?;
        if fingerprint == [0; 32] {
            return Err("无法确认设备身份".into());
        }
        *device = Lookup::Device(fingerprint);
    }
    Ok(target)
}

fn resolve_server(server: &str) -> Result<Server, String> {
    let server = server.trim();
    if server.is_empty() {
        return Ok(OFFICIAL_SERVER);
    }
    // 从聊天或网页粘贴时可能夹带零宽字符，中文输入法也可能写入全角标点。
    // 保留真正空白输入才走官方服务器的语义，错误的自建地址不能回退到官方。
    let text: String = server
        .chars()
        .filter_map(|c| match c {
            '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2060}' | '\u{feff}' => None,
            '。' | '．' | '｡' => Some('.'),
            '：' => Some(':'),
            '０'..='９' => char::from_u32(u32::from(c) - u32::from('０') + u32::from('0')),
            _ => Some(c),
        })
        .collect();
    let text = text.trim();
    let invalid = || format!("找不到服务器 {text}：请填写 IP 或域名，并检查端口号");
    // 只有 [IPv6]:端口、IPv4:端口和域名:端口才拆分。裸 IPv6 的末段属于地址。
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.trim_end().ends_with(']') => {
            let port = port.trim();
            if !port.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            (
                host.trim_end(),
                Some(port.parse::<u16>().map_err(|_| invalid())?),
            )
        }
        _ => (text, None),
    };
    if peerdesk_net::rendezvous::ServerAddr::is_official_host(host, port) {
        return Ok(OFFICIAL_SERVER);
    }
    let domain = host.trim_end_matches('.').to_ascii_lowercase();
    if domain == "peerdesk.cn" || domain.ends_with(".peerdesk.cn") {
        return Err(invalid());
    }
    let port = port.unwrap_or(DEFAULT_PORT);
    let addr = if let Ok(ip) = host.parse::<IpAddr>() {
        SocketAddr::new(ip, port)
    } else if host.starts_with('[') {
        format!("{host}:{port}").parse().map_err(|_| invalid())?
    } else {
        // 格式错误的 IP 不发给系统解析器，避免被当作域名或八进制地址。
        if host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            || !host
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
        {
            return Err(invalid());
        }
        (host, port)
            .to_socket_addrs()
            .map_err(|e| format!("找不到服务器 {text}：{e}"))?
            .next()
            .ok_or_else(|| format!("找不到服务器 {text}"))?
    };
    Ok(Server {
        addr: addr.into(),
        pin: None,
    })
}

/// 手机端给访问驱动的东西。
struct MobileEnv {
    permission: Permission,
    events: mpsc::Sender<Event>,
    sink: SinkFactory,
    decoder: Option<DecoderFactory>,
    view: watch::Receiver<(u16, u16)>,
    data_dir: PathBuf,
    timer: PhoneTimer,
    /// 界面能换新授权时才有（见 [`Session::start_with_account`]）。
    renewal: Option<GrantDesk>,
}

/// 向界面要同账号的新授权：核心发一个事件，界面取到后交回来。画面会话和文件、终端连接都用它。
#[derive(Clone, Default)]
struct GrantDesk(Arc<Mutex<Option<tokio::sync::oneshot::Sender<Option<String>>>>>);

impl std::fmt::Debug for GrantDesk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GrantDesk")
    }
}

impl GrantDesk {
    /// 密码是同账号的短期授权时才要换；用户填的密码不会过期，为 `None`。
    fn for_secret(password: &str) -> Option<Self> {
        peerdesk_core::auth::peer_slot(password).map(|_| Self::default())
    }

    /// 要一张新的。`notify` 把事件发给界面。上一次还没答复的请求作废。
    fn ask(&self, notify: impl FnOnce() + Send + 'static) -> viewer::Renewal {
        let desk = self.clone();
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            *desk.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(tx);
            notify();
            match rx.await {
                Ok(Some(ticket)) => Ok(viewer::Renewed {
                    auth: Auth::Password(ticket),
                    account: None,
                }),
                Ok(None) | Err(_) => Err("对方不在线，或者账号需要重新登录".to_owned()),
            }
        })
    }

    /// 界面的答复；`None` 或者不是授权的文字都算没取到。没有在等时什么也不做。
    fn answer(&self, ticket: Option<String>) {
        let waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(tx) = waiting {
            let _ = tx.send(ticket.filter(|t| peerdesk_core::auth::peer_slot(t).is_some()));
        }
    }
}

/// 手机端控制端声明的能力。第一版不带剪贴板、声音、文件管理（界面还没有），其余和桌面端一样。
///
/// 分段计时（`STAGE_TIMING`）报的是解码用时：Android 的解码调用会等系统解码器出图，报得出真数；
/// iOS 只是把码流交给系统显示层，量到的是入队时间，报过去会让被控端的诊断误以为解码几乎不花时间，所以不声明。
fn caps() -> Caps {
    let caps = base_caps();
    if cfg!(target_os = "ios") {
        caps
    } else {
        caps.with(Caps::STAGE_TIMING)
    }
}

fn base_caps() -> Caps {
    Caps::H264
        .with(Caps::H264_SAME_SOURCE)
        .with(Caps::OFFICE_REPAIR)
        .with(Caps::FEC_RS)
        .with(Caps::HOST_STATS)
        .with(Caps::VIEW_SIZE)
        .with(Caps::TRANSPORT_CC)
        .with(Caps::PROBE_TRAIN)
        .with(Caps::PROBE_ID)
        .with(Caps::INPUT_STAMP)
}

impl ViewEnv for MobileEnv {
    fn renew(&self) -> Option<viewer::Renewal> {
        let events = self.events.clone();
        Some(self.renewal.as_ref()?.ask(move || {
            let _ = events.send(Event::CredentialNeeded);
        }))
    }

    fn event(&self, event: viewer::ViewEvent) {
        match &event {
            viewer::ViewEvent::Connected { route, remote, .. } => {
                self.permission.lock().disconnect();
                self.timer.connected(*route, remote.is_ipv6());
            }
            viewer::ViewEvent::Reconnecting { .. } => {
                self.permission.lock().disconnect();
                self.timer.reconnecting();
            }
            viewer::ViewEvent::Peer(..) => self.permission.lock().established(),
            viewer::ViewEvent::Quality(q) => self.timer.second(q),
            viewer::ViewEvent::Notice(_)
            | viewer::ViewEvent::Clipboard(_)
            | viewer::ViewEvent::SwitchFailed { .. } => {}
        }
        if let Some(event) = Event::from_view(event) {
            let _ = self.events.send(event);
        }
    }

    fn sink(&self) -> Box<dyn ScreenSink> {
        self.permission
            .sink((self.sink)(), self.events.clone(), self.timer.clone())
    }

    fn session(&self, identity: &Identity, policy: &Policy, auth: Auth) -> SessionConfig {
        SessionConfig {
            device_id: identity.device_id(),
            region: String::new(),
            caps: caps(),
            policy: policy.clone(),
            auth,
            binding: Vec::new(),
        }
    }

    fn clipboard(&self) -> Option<ClipboardHandle> {
        None
    }

    fn audio(&self) -> Option<peerdesk_net::audio::AudioOut> {
        None
    }

    fn view(&self) -> Option<watch::Receiver<(u16, u16)>> {
        Some(self.view.clone())
    }

    fn on_link(&self) -> Option<LinkHook> {
        None
    }

    fn record(&self) -> Option<RecordSetup> {
        sessionlog::records_enabled(&self.data_dir).then(|| RecordSetup {
            dir: self.data_dir.join(sessionlog::RECORDS_DIR),
            retention: RECORD_RETENTION,
            program_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            commit: Some(upload::COMMIT.to_owned()),
        })
    }

    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn decoder(&self) -> Option<DecoderFactory> {
        self.decoder.clone()
    }
}

/// 一次访问的句柄。丢弃时断开。
#[derive(Debug)]
pub struct Session {
    permission: Permission,
    /// 放在锁里：界面可能从不同的线程调句柄（取事件在后台线程、触控在界面线程）。
    events: Mutex<mpsc::Receiver<Event>>,
    input: tokio::sync::mpsc::Sender<InputEvent>,
    stop: watch::Sender<bool>,
    view: watch::Sender<(u16, u16)>,
    switch: std::sync::Weak<viewer::PathSwitch>,
    timer: PhoneTimer,
    renewal: Option<GrantDesk>,
}

/// 手机端日志文件的大小上限（轮换一份，最多占两份）。比桌面端小：手机空间紧，导出时也要打进压缩包。
/// 会话中一分钟约 150 KB，刚轮换完也至少留着最近 6 MB，够 40 分钟的会话，开头的连接过程不会被冲掉。
pub(crate) const LOG_MAX_BYTES: u64 = 6 * 1024 * 1024;
/// 手机端保留的会话记录：份数和桌面端一样，合计从 200 MB 收到 48 MB。连同日志两份，诊断数据最多约 60 MB
/// （正在写的那一份不删，可以暂时超出）。
const RECORD_RETENTION: Retention = Retention {
    max_files: 20,
    max_bytes: 48 * 1024 * 1024,
};

/// 打开文件日志（只在进程里第一次生效）：写到 `<data_dir>/logs/peerdesk.log`，和桌面端同一个日志器、同一种行格式。
/// 内容是连接各阶段（找服务器、打洞、直连还是中继、各用了多久、失败原因）和会话中每秒一行的统计；
/// 不记录画面、键盘输入的内容和密码。
pub fn init_logging(data_dir: &Path) {
    peerdesk_net::logfile::init_with(&data_dir.join("logs"), LOG_MAX_BYTES, false);
    static ONCE: std::sync::Once = std::sync::Once::new();
    // 版本和机型在每次会话的 `phone_session` 里；这一行只说明应用是什么时候重新启动的
    ONCE.call_once(|| {
        peerdesk_net::conn!("start", "side=mobile pid={}", std::process::id());
    });
    peerdesk_net::connlog::start_status();
}

/// 日志里怎么写“连谁”：设备码只留最后 3 位，不写密码（密码根本不会传到这里）。
#[must_use]
pub fn describe_target(target: &ViewTarget) -> String {
    match target {
        ViewTarget::Addr { addr, .. } => format!("直连地址 {addr}"),
        ViewTarget::Device { server, device, .. } => match device {
            Lookup::Code(code) => format!("设备码 ***{:03}，服务器 {}", code % 1000, server.addr),
            Lookup::Device(_) => format!("按设备指纹，服务器 {}", server.addr),
        },
    }
}

impl Session {
    /// 开始一次访问：在自己的线程里连接并跑会话。`data_dir` 放身份（第一次自动生成）、集群节点缓存和会话记录；
    /// `password` 为空表示不带密码。结果和过程都从 [`Self::next_event`] 取，最后一定有一个 [`Event::Ended`]。
    #[must_use]
    pub fn start(
        data_dir: PathBuf,
        target: ViewTarget,
        password: &str,
        sink: SinkFactory,
        decoder: Option<DecoderFactory>,
    ) -> Self {
        Self::start_with(data_dir, move || Ok(target), password, sink, decoder)
    }

    /// 同 [`Self::start`]，但目标在会话线程里才算出来：按服务器名连接时要查 DNS，不能卡住调用的线程
    /// （手机端是界面线程）。`resolve` 失败时，第一个事件就是带原因的 [`Event::Ended`]。
    #[must_use]
    pub fn start_with(
        data_dir: PathBuf,
        resolve: impl FnOnce() -> Result<ViewTarget, String> + Send + 'static,
        password: &str,
        sink: SinkFactory,
        decoder: Option<DecoderFactory>,
    ) -> Self {
        Self::start_timed(
            data_dir,
            resolve,
            password,
            sink,
            decoder,
            PhoneTimer::new(),
        )
    }

    /// 同 [`Self::start_with`]，延迟账由调用方给：平台层的解码器往同一份账里记（见 [`timing`]）。
    #[must_use]
    pub fn start_timed(
        data_dir: PathBuf,
        resolve: impl FnOnce() -> Result<ViewTarget, String> + Send + 'static,
        password: &str,
        sink: SinkFactory,
        decoder: Option<DecoderFactory>,
        timer: PhoneTimer,
    ) -> Self {
        Self::launch(data_dir, resolve, password, sink, decoder, (timer, None))
    }

    /// 同 [`Self::start_timed`]，界面会处理 [`Event::CredentialNeeded`]：`password` 是同账号的短期授权时，
    /// 断线重连前向界面要新的。
    #[must_use]
    pub fn start_with_account(
        data_dir: PathBuf,
        resolve: impl FnOnce() -> Result<ViewTarget, String> + Send + 'static,
        password: &str,
        sink: SinkFactory,
        decoder: Option<DecoderFactory>,
        timer: PhoneTimer,
    ) -> Self {
        let renewal = GrantDesk::for_secret(password);
        Self::launch(data_dir, resolve, password, sink, decoder, (timer, renewal))
    }

    fn launch(
        data_dir: PathBuf,
        resolve: impl FnOnce() -> Result<ViewTarget, String> + Send + 'static,
        password: &str,
        sink: SinkFactory,
        decoder: Option<DecoderFactory>,
        (timer, renewal): (PhoneTimer, Option<GrantDesk>),
    ) -> Self {
        init_logging(&data_dir);
        let started = SystemTime::now();
        let upload_dir = data_dir.clone();
        let (tx, events) = mpsc::channel();
        let (input, input_rx) = tokio::sync::mpsc::channel(INPUT_QUEUE);
        let (stop, stop_rx) = watch::channel(false);
        let (view, view_rx) = watch::channel((0, 0));
        let auth = if password.is_empty() {
            Auth::Open
        } else {
            Auth::Password(password.to_owned())
        };
        let permission = Permission::default();
        let env = MobileEnv {
            permission: permission.clone(),
            events: tx.clone(),
            sink,
            decoder,
            view: view_rx,
            data_dir,
            timer: timer.clone(),
            renewal: renewal.clone(),
        };
        let account = timer.clone();
        let options = viewer::VisitOptions::default();
        let switch = Arc::downgrade(&options.switch);
        let spawned = std::thread::Builder::new()
            .name("peerdesk-session".to_owned())
            .spawn(move || {
                account.mark(Mark::Launched);
                account.session();
                upload::log_last(&upload_dir);
                let mut server = None;
                let event = match resolve() {
                    Ok(target) => {
                        account.mark(Mark::Resolved);
                        server = upload::server_of(&target);
                        peerdesk_net::note!(info, "手机端会话开始：{}", describe_target(&target));
                        ended(run(target, auth, env, input_rx, stop_rx, options))
                    }
                    Err(text) => Event::failed(text),
                };
                if let Event::Ended { ok, text, reason } = &event {
                    account.ended(*ok, reason.code());
                    peerdesk_net::note!(
                        info,
                        "手机端会话结束：成功={ok}，原因={text}（{}）",
                        reason.code()
                    );
                }
                let _ = tx.send(event);
                // 界面已经拿到结束事件。上传在另一个线程里做（见 `upload`），不挡下一次连接。
                // 没连上、超时、重连失败也走到这里：这些正是最需要日志的时候。
                upload::after_session(&upload_dir, server, started);
            });
        if let Err(e) = spawned {
            // 线程都起不来：直接告诉界面，不装作在连
            return Self::failed(format!("启动会话失败：{e}"));
        }
        Self {
            permission,
            events: Mutex::new(events),
            input,
            stop,
            view,
            switch,
            timer,
            renewal,
        }
    }

    /// 交回 [`Event::CredentialNeeded`] 要的新授权；`None` 表示没取到。没有在等时什么也不做。
    pub fn credential(&self, ticket: Option<String>) {
        if let Some(desk) = &self.renewal {
            desk.answer(ticket);
        }
    }

    /// 一个还没开始就失败了的访问（例如设备码填错）：第一个事件就是 [`Event::Ended`]，原因是 `text`。
    /// 界面照常取事件、显示原因，不用另写一条出错的路径。
    #[must_use]
    pub fn failed(text: String) -> Self {
        let permission = Permission::default();
        let (tx, events) = mpsc::channel();
        let _ = tx.send(Event::failed(text));
        let (input, _) = tokio::sync::mpsc::channel(1);
        let (stop, _) = watch::channel(false);
        let (view, _) = watch::channel((0, 0));
        Self {
            permission,
            events: Mutex::new(events),
            input,
            stop,
            view,
            switch: std::sync::Weak::new(),
            timer: PhoneTimer::new(),
            renewal: None,
        }
    }

    /// 取下一个事件，最多等 `timeout`；没有就返回 `None`。[`Event::Ended`] 之后不会再有事件。
    #[must_use]
    pub fn next_event(&self, timeout: Duration) -> Option<Event> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recv_timeout(timeout)
            .ok()
    }

    /// 发一个输入事件。队列满或会话已结束时返回 `false`（事件丢弃）。
    pub fn send(&self, event: InputEvent) -> bool {
        if *self.stop.borrow() {
            return false;
        }
        let permission = self.permission.lock();
        self.timer.input_queued(&event);
        let sent = permission.send(&self.input, event);
        if !sent {
            self.timer.input_refused();
        }
        sent
    }

    /// 这次访问的延迟账（平台层记触点的时间）。
    #[must_use]
    pub const fn timer(&self) -> &PhoneTimer {
        &self.timer
    }

    /// 本机暂停输入，不影响显示设置。必须成功排入释放事件才切换。
    #[must_use]
    pub fn set_view_only(&self, enabled: bool) -> bool {
        !*self.stop.borrow() && self.permission.lock().set(&self.input, enabled)
    }

    /// 后台建立新线路。返回 true 只表示要求已提交，最终结果由 Connected 或 SwitchFailed 告知。
    #[must_use]
    pub fn switch_route(&self, relay: bool) -> bool {
        let Some(switch) = self.switch.upgrade() else {
            return false;
        };
        if *self.stop.borrow() {
            return false;
        }
        switch.request(if relay { Route::Relay } else { Route::Direct });
        true
    }

    /// 显示画面的区域变了（像素）：被控端按这个大小编码，手机屏幕小就不用传大画面。0×0 表示不限。
    pub fn set_view(&self, width: u16, height: u16) {
        self.timer.viewport((width, height));
        let _ = self.view.send_if_modified(|v| {
            let changed = *v != (width, height);
            *v = (width, height);
            changed
        });
    }

    /// 断开。之后会收到 [`Event::Ended`]。
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 句柄（堆上对象的地址）换成交给 Java 的 `long`：按位原样放进去，不当数值换算。
///
/// 为什么不用 `i64::try_from`：Android 11 起堆指针的最高字节带标记（Scudo 的 pointer tagging，例如 `0xb4…`），
/// 当成无符号数大于 `i64::MAX`，换算会失败（第一版就是因此返回 0，界面报“显示界面不可用”）。
#[must_use]
pub fn handle_from_addr(addr: usize) -> i64 {
    let bits = u64::try_from(addr).unwrap_or(0);
    i64::from_ne_bytes(bits.to_ne_bytes())
}

/// [`handle_from_addr`] 的反过程。0 是“没有句柄”，返回 `None`。
#[must_use]
pub fn addr_from_handle(handle: i64) -> Option<usize> {
    let bits = u64::from_ne_bytes(handle.to_ne_bytes());
    usize::try_from(bits).ok().filter(|&a| a != 0)
}

/// 手势状态机的输出：输入事件发给被控端，缩放、平移、震动交回界面（一行 JSON 数组，没有就是 `None`）。
pub fn apply(session: &Session, actions: Vec<gesture::Action>) -> Option<String> {
    let mut view = Vec::new();
    for action in actions {
        match action {
            gesture::Action::Input(event) => {
                let _ = session.send(event);
            }
            gesture::Action::Zoom { factor, cx, cy } => view.push(format!(
                "{{\"type\":\"zoom\",\"factor\":{factor},\"cx\":{cx},\"cy\":{cy}}}"
            )),
            gesture::Action::Pan { dx, dy } => {
                view.push(format!("{{\"type\":\"pan\",\"dx\":{dx},\"dy\":{dy}}}"));
            }
            gesture::Action::Haptic | gesture::Action::Tap { .. }
                if session.permission.lock().watching() => {}
            gesture::Action::Haptic => view.push("{\"type\":\"haptic\"}".to_owned()),
            gesture::Action::Tap { x, y, button } => view.push(format!(
                "{{\"type\":\"tap\",\"x\":{x},\"y\":{y},\"button\":{button}}}"
            )),
        }
    }
    (!view.is_empty()).then(|| format!("[{}]", view.join(",")))
}

fn ended(result: Result<Summary, NetError>) -> Event {
    let failure = viewer::visit_failure(&result);
    match result {
        Ok(summary) => Event::Ended {
            ok: true,
            text: if summary.cancelled {
                "已断开".to_owned()
            } else {
                summary.end
            },
            reason: failure.reason,
        },
        Err(_) => Event::Ended {
            ok: false,
            text: failure.details,
            reason: failure.reason,
        },
    }
}

fn run(
    target: ViewTarget,
    auth: Auth,
    env: MobileEnv,
    input: tokio::sync::mpsc::Receiver<InputEvent>,
    mut stop: watch::Receiver<bool>,
    options: viewer::VisitOptions,
) -> Result<Summary, NetError> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| NetError::Io(format!("启动运行时失败：{e}")))?;
    let policy = Policy::recommended();
    let identity = Identity::load_or_create(&env.data_dir)?;
    runtime.block_on(async move {
        let bind = viewer::bind_for(&target);
        // 系统不支持 IPv6 时退回 IPv4
        let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        let node = Arc::new(Node::bind_first(&[bind, v4], &identity, &policy)?);
        let env: Arc<dyn ViewEnv> = Arc::new(env);
        let started = Instant::now();
        let result = tokio::select! {
            () = stopped(&mut stop) => Ok(Summary {
                cancelled: true,
                elapsed: started.elapsed(),
                ..Summary::default()
            }),
            r = viewer::drive_with(&node, &identity, &policy, target, auth, env, input, options) => r,
        };
        node.close();
        let _ = tokio::time::timeout(Duration::from_millis(500), node.wait_idle()).await;
        result
    })
}

/// 等到界面要求断开（句柄被丢弃也算）。
async fn stopped(stop: &mut watch::Receiver<bool>) {
    loop {
        if *stop.borrow_and_update() {
            return;
        }
        if stop.changed().await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_can_unpack_negotiated_h264_proofs() {
        assert!(caps().h264_proof().is_some());
    }

    /// 手机连桌面时，被控端默认打开的改动里只有清晰起步协商不到。iOS 另外不报解码耗时（见 [`caps`]）。
    /// 列在这里，是为了少一项或多一项都看得见；真机验过再补声明。
    #[test]
    fn only_sharp_start_is_out_of_reach_for_a_phone() {
        let caps = caps().common(Caps::ALL);
        let host = peerdesk_net::switches::HostSwitches::new(&|_| None, Caps::ALL, caps);
        let off: Vec<_> = host.off().map(|(name, _)| name).collect();
        if cfg!(target_os = "ios") {
            assert_eq!(off, ["sharp_start", "decode_adapt"]);
        } else {
            assert_eq!(off, ["sharp_start"]);
        }
    }

    #[test]
    fn remote_end_keeps_the_peer_reason_and_local_stop_reports_cancelled() {
        let text = peerdesk_net::reason::PEER_ENDED;
        let summary = Summary {
            end: text.into(),
            ..Summary::default()
        };
        assert_eq!(
            ended(Ok(summary.clone())),
            Event::Ended {
                ok: true,
                text: text.into(),
                reason: Reason::PeerClosed
            }
        );
        assert_eq!(
            ended(Ok(Summary {
                cancelled: true,
                ..summary
            })),
            Event::Ended {
                ok: true,
                text: "已断开".into(),
                reason: Reason::Cancelled
            }
        );
    }

    #[tokio::test]
    async fn losing_the_ui_handle_also_stops_a_waiting_session() {
        let (stop, mut rx) = watch::channel(false);
        drop(stop);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), stopped(&mut rx))
                .await
                .is_ok()
        );
    }
}
