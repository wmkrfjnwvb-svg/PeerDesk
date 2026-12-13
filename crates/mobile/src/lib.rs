//! PeerDesk 手机端的 Rust 核心（Android 和 iOS 共用）。界面用原生写，通过很薄的一层绑定调这里（见
//! `docs/research/R-android.md`）。
//!
//! - [`Session`]：一次访问（连上、断线重连、走中继时找机会切直连），用的是桌面端同一套驱动
//!   `peerdesk_net::viewer`。会话在自己的线程和运行时里跑，界面只拿到一个句柄。
//! - 事件用队列交给界面：界面在后台线程调 [`Session::next_event`] 取（状态、质量、错误），
//!   不从 Rust 的线程回调界面，生命周期简单。
//! - [`gesture`]：触控到鼠标的状态机。
//! - 解码器由平台层提供（Android 的 MediaCodec），这里不带 OpenH264。

#[cfg(target_os = "android")]
mod android;
pub mod decoder_setup;
mod display;
pub mod gesture;
#[cfg(any(test, target_os = "ios"))]
mod ios;
pub mod keymap;
#[cfg(any(test, target_os = "android"))]
mod surface;

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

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
use peerdesk_net::rendezvous::{Lookup, PathPolicy, Server, OFFICIAL_SERVER};
use peerdesk_net::viewer::{self, ViewEnv, ViewTarget};
use peerdesk_net::{Identity, NetError, Node};
use tokio::sync::watch;

pub use peerdesk_net::controller::{DecoderFactory, ScreenSink};
pub use peerdesk_net::viewer::Summary;

/// 服务器地址没写端口时用的端口（和桌面端一样）。
pub const DEFAULT_PORT: u16 = 4433;
/// 输入事件队列的长度：满了就丢（界面那边按键不会快到这个程度）。
const INPUT_QUEUE: usize = 1024;

/// 每次会话（重连、升级直连之后）造一个画面去向。
pub type SinkFactory = Arc<dyn Fn() -> Box<dyn ScreenSink> + Send + Sync>;

/// 发给界面的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 连上了，开始握手。`route` 是直连还是中继，`detail` 是路径的说明（种类和往返时间）。
    Connected {
        /// 本次访问中递增的连接序号。
        generation: i64,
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
        /// 仅在认证完成的本地事件中提供，缺失时不按设备保存。
        display_key: Option<peerdesk_net::identity::DisplayKey>,
    },
    /// 本轮握手中被控端给出的强制观看限制，不能用本地开关取消。
    ViewOnly { restricted: bool },
    /// 本次连接已确认的观看设置能力，每次携带完整快照。
    Display {
        fps: bool,
        picture: bool,
        resolution: bool,
    },
    /// 当前认证连接提供的显示器列表。界面仅得到序号和几何位置。
    Monitors {
        generation: i64,
        active: u8,
        screens: Vec<peerdesk_net::monitors::Monitor>,
    },
    /// 首幅图交给本轮显示器，独立于接收统计。
    Presented {
        generation: i64,
        width: u16,
        height: u16,
    },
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
    /// 服务器的通知（例如免费额度用完），访问随之结束。
    Notice {
        /// 原文。
        text: String,
        /// 原因（界面按它说人话）。
        reason: Reason,
    },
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
            Self::Connected{generation,route,detail}=>format!(
                r#"{{"type":"connected","generation":{generation},"route":{},"detail":{}}}"#,
                json_string(route),json_string(detail)),
            Self::Monitors{generation,active,screens}=>format!(
                r#"{{"type":"monitors","generation":{generation},"active":{active},"screens":[{}]}}"#,
                display::screens::json(screens)),
            Self::Presented{generation,width,height}=>format!(
                r#"{{"type":"presented","generation":{generation},"width":{width},"height":{height}}}"#),
            Self::Peer { os, name, display_key } => {
                let extra = display_key.map_or_else(String::new, |key| {
                    format!(r#","display_key":"{}""#, key.hex())
                });
                format!(r#"{{"type":"peer","os":{},"name":{}{extra}}}"#,
                    json_string(os), json_string(name))
            }
            Self::ViewOnly { restricted } => format!(
                r#"{{"type":"view_only","restricted":{restricted}}}"#
            ),
            Self::Display { fps, picture, resolution } => format!(
                r#"{{"type":"display","fps":{fps},"picture":{picture},"resolution":{resolution}}}"#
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
    /// `ViewEnv::clipboard` 给的是 `None`，不会有这个事件），为 `None`；换路径没换成也是（手机端还没有
    /// 换路径的按钮，不会发出要求）。
    #[must_use]
    pub fn from_view(event: viewer::ViewEvent) -> Option<Self> {
        Some(match event {
            viewer::ViewEvent::Connected { route, detail, .. } => Self::Connected {
                generation: 1,
                route: format!("{route:?}"),
                detail,
            },
            viewer::ViewEvent::Peer(os, name) => Self::Peer {
                display_key: None,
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
            viewer::ViewEvent::Clipboard(_) | viewer::ViewEvent::SwitchFailed { .. } => {
                return None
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
    let server = server.trim();
    if server.is_empty() {
        return Ok(ViewTarget::Device {
            server: OFFICIAL_SERVER,
            device: Lookup::Code(code),
            policy: PathPolicy::Auto,
            account: String::new(),
        });
    }
    let with_port = if server.parse::<SocketAddr>().is_ok()
        || server
            .rsplit_once(':')
            .is_some_and(|(h, p)| !h.ends_with(']') && !h.contains(':') && p.parse::<u16>().is_ok())
    {
        server.to_owned()
    } else if server.starts_with('[') {
        format!("{server}:{DEFAULT_PORT}")
    } else if server.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6()) {
        format!("[{server}]:{DEFAULT_PORT}")
    } else {
        format!("{server}:{DEFAULT_PORT}")
    };
    let addr = with_port
        .to_socket_addrs()
        .map_err(|e| format!("找不到服务器 {server}：{e}"))?
        .next()
        .ok_or_else(|| format!("找不到服务器 {server}"))?;
    Ok(ViewTarget::Device {
        server: Server { addr, pin: None },
        device: Lookup::Code(code),
        policy: PathPolicy::Auto,
        account: String::new(),
    })
}

/// 手机端给访问驱动的东西。
struct MobileEnv {
    events: mpsc::Sender<Event>,
    sink: SinkFactory,
    decoder: Option<DecoderFactory>,
    display: Arc<display::Display>,
    data_dir: PathBuf,
}

/// 手机端控制端声明的能力。第一版不带剪贴板、声音、文件管理（界面还没有），其余和桌面端一样。
fn caps() -> Caps {
    Caps::H264
        .with(Caps::FEC_RS)
        .with(Caps::HOST_STATS)
        .with(Caps::MONITORS)
        .with(Caps::VIEW_SIZE)
        .with(Caps::VIEW_FPS)
        .with(Caps::VIEW_LIMIT)
        .with(Caps::TRANSPORT_CC)
        .with(Caps::PROBE_TRAIN)
        .with(Caps::PROBE_ID)
        .with(Caps::INPUT_STAMP)
}

impl ViewEnv for MobileEnv {
    fn event(&self, event: viewer::ViewEvent) {
        let generation = match &event {
            viewer::ViewEvent::Connected { peer, .. } => Some(self.display.begin(peer)),
            _ => None,
        };
        if let Some(mut event) = Event::from_view(event) {
            match &mut event {
                Event::Connected { generation: id, .. } => *id = generation.unwrap_or(1),
                Event::Peer { display_key, .. } => *display_key = self.display.established(),
                _ => {}
            }
            let _ = self.events.send(event);
        }
    }

    fn sink(&self) -> Box<dyn ScreenSink> {
        Box::new(self.display.attach((self.sink)(), self.events.clone()))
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
        Some(self.display.view())
    }

    fn on_link(&self) -> Option<LinkHook> {
        None
    }

    fn record(&self) -> Option<RecordSetup> {
        Some(RecordSetup {
            dir: self.data_dir.join("records"),
            retention: Retention::default(),
            program_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
            commit: None,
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
    /// 放在锁里：界面可能从不同的线程调句柄（取事件在后台线程、触控在界面线程）。
    events: Mutex<mpsc::Receiver<Event>>,
    stop: watch::Sender<bool>,
    display: Arc<display::Display>,
}

/// 手机端日志文件的大小上限（轮换一份，最多占两份）。比桌面端小：手机空间紧，导出时也要打进压缩包。
const LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// 打开文件日志（只在进程里第一次生效）：写到 `<data_dir>/logs/peerdesk.log`，和桌面端同一个日志器、同一种行格式。
/// 内容是连接各阶段（找服务器、打洞、直连还是中继、各用了多久、失败原因）和会话中每秒一行的统计；
/// 不记录画面、键盘输入的内容和密码。
pub fn init_logging(data_dir: &Path) {
    peerdesk_net::logfile::init_with(&data_dir.join("logs"), LOG_MAX_BYTES, false);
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
        Self::start_on(
            data_dir,
            resolve,
            password,
            sink,
            decoder,
            Arc::new(display::Display::new()),
        )
    }

    fn start_on(
        data_dir: PathBuf,
        resolve: impl FnOnce() -> Result<ViewTarget, String> + Send + 'static,
        password: &str,
        sink: SinkFactory,
        decoder: Option<DecoderFactory>,
        display: Arc<display::Display>,
    ) -> Self {
        init_logging(&data_dir);
        let (tx, events) = mpsc::channel();
        let (stop, stop_rx) = watch::channel(false);
        let auth = if password.is_empty() {
            Auth::Open
        } else {
            Auth::Password(password.to_owned())
        };
        let env = MobileEnv {
            events: tx.clone(),
            sink,
            decoder,
            display: Arc::clone(&display),
            data_dir,
        };
        let spawned = std::thread::Builder::new()
            .name("peerdesk-session".to_owned())
            .spawn(move || {
                let event = match resolve() {
                    Ok(target) => {
                        peerdesk_net::note!(info, "手机端会话开始：{}", describe_target(&target));
                        ended(run(target, auth, env, stop_rx))
                    }
                    Err(text) => Event::failed(text),
                };
                if let Event::Ended { ok, text, reason } = &event {
                    peerdesk_net::note!(
                        info,
                        "手机端会话结束：成功={ok}，原因={text}（{}）",
                        reason.code()
                    );
                }
                let _ = tx.send(event);
            });
        if let Err(e) = spawned {
            // 线程都起不来：直接告诉界面，不装作在连
            return Self::failed(format!("启动会话失败：{e}"));
        }
        Self {
            events: Mutex::new(events),
            stop,
            display,
        }
    }

    /// 一个还没开始就失败了的访问（例如设备码填错）：第一个事件就是 [`Event::Ended`]，原因是 `text`。
    /// 界面照常取事件、显示原因，不用另写一条出错的路径。
    #[must_use]
    pub fn failed(text: String) -> Self {
        let (tx, events) = mpsc::channel();
        let _ = tx.send(Event::failed(text));
        let (stop, _) = watch::channel(false);
        let display = Arc::new(display::Display::new());
        Self {
            events: Mutex::new(events),
            stop,
            display,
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
        !*self.stop.borrow() && self.display.send(event)
    }

    /// 请求重连到本轮清单内的另一屏。只有新握手确认身份并实际出图后切换才完成。
    #[must_use]
    pub fn select_monitor(&self, generation: i64, index: i32) -> bool {
        !*self.stop.borrow() && self.display.select(generation, index)
    }

    /// 本机暂停输入，不影响显示设置。必须成功排入释放事件才切换。
    #[must_use]
    pub fn set_view_only(&self, enabled: bool) -> bool {
        !*self.stop.borrow() && self.display.watch_only(enabled)
    }

    /// 显示画面的区域变了（像素）：被控端按这个大小编码，手机屏幕小就不用传大画面。0×0 表示不限。
    pub fn set_view(&self, width: u16, height: u16) {
        self.display.viewport(width, height);
    }

    /// 请求当前会话的帧率上限、画质和模式或分辨率。返回值表示本机已受理，
    /// 远端实际帧率、画质与尺寸仍受被控端策略、网络及编解码资源限制。
    #[must_use]
    pub fn set_display(&self, kind: i32, value: i32) -> bool {
        !*self.stop.borrow() && self.display.set(kind, value)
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
            gesture::Action::Haptic | gesture::Action::Tap { .. } if session.display.watching() => {
            }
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
    mut stop: watch::Receiver<bool>,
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
        let display=Arc::clone(&env.display);
        let mut restart=display.restart();
        let env: Arc<dyn ViewEnv> = Arc::new(env);
        let started=Instant::now();
        loop{
            // 每次主动切屏用新的连接和输入队列。旧队列尚未转发的输入只能到旧连接。
            let node=Arc::new(Node::bind_first(&[bind,v4],&identity,&policy)?);
            let input=display.open_input();
            let result=tokio::select!{
                biased;
                ()=stopped(&mut stop)=>Some(Ok(Summary{
                    cancelled:true,elapsed:started.elapsed(),..Summary::default()
                })),
                _=restart.changed()=>None,
                r=viewer::drive(&node,&identity,&policy,target.clone(),auth.clone(),Arc::clone(&env),input)=>Some(r),
            };
            node.close();
            let _=tokio::time::timeout(Duration::from_millis(500),node.wait_idle()).await;
            if let Some(result)=result{return result;}
        }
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
        tokio::time::timeout(Duration::from_secs(1), stopped(&mut rx))
            .await
            .unwrap();
    }
}
