//! 在后台线程里运行会话：每个会话一个线程、一个 tokio 运行时。
//!
//! 界面线程和会话线程之间只有通道：会话线程发事件过来并请求重绘，界面每帧取走；
//! 界面通过句柄发输入、断开或停止。句柄被丢弃时会话自己结束。

mod first_picture;
mod monitors;
mod view_clipboard;
mod view_mode;
pub(super) use first_picture::Selection;
pub(super) use view_mode::ViewMode;

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{Color32, ColorImage};
use peerdesk_core::auth::{Auth, Limiter};
use peerdesk_core::crypto::Policy;
use peerdesk_core::frame::{Frame, Picture};
use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::{PeerOs, Purpose};
use peerdesk_core::screen::Screen;
use peerdesk_core::session::SessionConfig;
use peerdesk_core::signal::format_code;
use peerdesk_core::view_fps::ViewFps;
use peerdesk_core::view_picture::ViewPicture;
use peerdesk_net::clipsync::{ClipNote, ClipboardHandle};
use peerdesk_net::controller::{self, LinkHook, ScreenSink};
use peerdesk_net::host::{self, HostOptions, ScreenSource};
use peerdesk_net::identity::to_hex;
use peerdesk_net::meter::{Counts, VisitMeter};
use peerdesk_net::monitors::Monitor;
use peerdesk_net::netcheck::{prepare_host, NetReport};
use peerdesk_net::reason::Reason;
use peerdesk_net::rendezvous::{register_with, Path as Route, RelayAnswer, Rtts, Server};
use peerdesk_net::viewer::{self, PathSwitch, ViewEnv, VisitOptions};
pub use peerdesk_net::viewer::{
    free_limit_text, network_lost, server_order, Summary, RECONNECT_TRIES,
};
use peerdesk_net::{Identity, NetError, Node};
use tokio::sync::watch;

use super::form::Target;
use super::host_slots::{Arrive, Gone, Slot, Slots};
use super::picture::HostPicture;
use super::relay::{AskSlot, Asked};
use super::settings::{HostFrameRate, RelayPolicy};
use crate::local::{check_local_in, host_input, local_screen_in, Tap};
use crate::remote::{
    join_cluster, registration_error_is_transient, runtime, session, stay_registered_with,
};

/// 请求界面重绘。
pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// 关闭连接时等关闭通知送到对端的时间上限。
const CLOSE_GRACE: Duration = Duration::from_millis(500);

/// 发事件并请求重绘。
struct Emitter<E> {
    tx: Sender<E>,
    repaint: Repaint,
}

impl<E> Clone for Emitter<E> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            repaint: Arc::clone(&self.repaint),
        }
    }
}

impl<E> Emitter<E> {
    fn send(&self, event: E) {
        // 界面已经不要这个会话了：丢掉即可。
        let _ = self.tx.send(event);
        (self.repaint)();
    }
}

/// 在新线程上跑 `task`，结束后用 `last` 把结果变成最后一个事件发出。
fn spawn<E, F, T>(name: &str, emitter: Emitter<E>, task: F, last: fn(Result<T, NetError>) -> E)
where
    E: Send + 'static,
    T: Send + 'static,
    F: std::future::Future<Output = Result<T, NetError>> + Send + 'static,
{
    let inner = emitter.clone();
    let spawned = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let result = runtime().and_then(|rt| rt.block_on(task));
            inner.send(last(result));
        });
    if let Err(e) = spawned {
        emitter.send(last(Err(NetError::Io(format!("启动线程失败：{e}")))));
    }
}

/// 等到界面要求停止（或者句柄被丢弃：发送端没了，`wait_for` 返回错误，也算停止）。
async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// 退出时最多等多久让关闭帧发出去（用户点了退出，不能拖）。
const QUIT_GRACE: Duration = Duration::from_millis(300);

/// 用户退出程序之前：给所有正在进行的会话（被控端、控制端都算）发带原因的关闭，对端马上知道
/// “对方退出了 PeerDesk”，不用等超时。最多等 [`QUIT_GRACE`]。任何线程都能调用，不依赖界面刷新。
/// 只处理本端指纹满足 `mine` 的端点：退出程序时传 `|_| true`；测试里同一进程有多个身份，只处理自己的。
/// 返回通知了几个有连接的端点。
pub fn say_goodbye(mine: impl Fn(&peerdesk_net::Fingerprint) -> bool) -> usize {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build();
    match runtime {
        Ok(rt) => rt.block_on(peerdesk_net::node::quit_matching(QUIT_GRACE, mine)),
        Err(e) => {
            log::warn!("退出前通知对端失败：{e}");
            0
        }
    }
}

/// 先关端点，再等关闭通知发出去（有上限）。
async fn close_nodes(nodes: &[Arc<Node>]) {
    for node in nodes {
        node.close();
    }
    let _ = tokio::time::timeout(CLOSE_GRACE, async {
        for node in nodes {
            node.wait_idle().await;
        }
    })
    .await;
}

// ---------------------------------------------------------------- 在线状态订阅

/// 在线状态订阅线程的句柄。丢弃时停止。
///
/// 订阅有自己的一条信令连接，不借被控端的登记连接：关掉“允许别人连接”或者缺权限时，
/// 被控端没有登记，设备列表照样要显示别的设备在不在线（见 `peerdesk_net::watch`）。
#[derive(Debug)]
pub struct WatchHandle {
    events: Receiver<peerdesk_net::watch::WatchEvent>,
    ids: watch::Sender<Vec<peerdesk_core::signal::DeviceId>>,
    stop: watch::Sender<bool>,
}

impl WatchHandle {
    /// 取走到目前为止的事件。
    pub fn poll(&self) -> Vec<peerdesk_net::watch::WatchEvent> {
        self.events.try_iter().collect()
    }

    /// 换要关注的设备（整个替换，内容没变时什么都不发）。
    pub fn set(&self, ids: &[peerdesk_core::signal::DeviceId]) {
        self.ids.send_if_modified(|current| {
            let changed = current.as_slice() != ids;
            if changed {
                ids.clone_into(current);
            }
            changed
        });
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

/// 开始订阅 `server` 上设备的在线状态。线程自己起不来（身份文件读不了、端口绑不上）时，
/// 发一个 [`peerdesk_net::watch::WatchEvent::Lost`] 说明原因。
pub fn start_watch(data_dir: PathBuf, server: Server, repaint: Repaint) -> WatchHandle {
    let (tx, events) = mpsc::channel();
    let (ids, ids_rx) = watch::channel(Vec::new());
    let (stop, stop_rx) = watch::channel(false);
    let emitter = Emitter { tx, repaint };
    let task = watch_main(data_dir, server, ids_rx, stop_rx, emitter.clone());
    spawn("peerdesk-watch", emitter, task, |r| match r {
        // 正常结束是句柄被丢弃，界面已经不看事件了。
        Ok(()) => peerdesk_net::watch::WatchEvent::Lost(String::new()),
        Err(e) => peerdesk_net::watch::WatchEvent::Lost(e.to_string()),
    });
    WatchHandle { events, ids, stop }
}

async fn watch_main(
    data_dir: PathBuf,
    server: Server,
    mut ids: watch::Receiver<Vec<peerdesk_core::signal::DeviceId>>,
    mut stop: watch::Receiver<bool>,
    ev: Emitter<peerdesk_net::watch::WatchEvent>,
) -> Result<(), NetError> {
    let identity = Identity::load_or_create(&data_dir)?;
    let bind = if server.addr.is_ipv6() {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), 0)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0)
    };
    let node = Arc::new(Node::bind(bind, &identity, &Policy::recommended())?);
    let watcher = peerdesk_net::watch::start(Arc::clone(&node), server, move |e| ev.send(e));
    loop {
        watcher.set(&ids.borrow_and_update());
        tokio::select! {
            () = stopped(&mut stop) => break,
            changed = ids.changed() => if changed.is_err() { break },
        }
    }
    drop(watcher);
    close_nodes(&[node]).await;
    Ok(())
}

// ---------------------------------------------------------------- 被控端

/// 被控端的设置。
#[derive(Debug, Clone)]
pub struct HostConfig {
    /// 监听端口；0 表示随便选一个（测试用）。
    pub port: u16,
    /// 数据目录：设备身份、收到的文件。
    pub data_dir: PathBuf,
    /// 登记到这台信令服务器上。
    pub server: Option<Server>,
    /// 帧率上限。
    pub fps: u32,
}

/// 被控端会话线程发给界面的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    /// 开始监听。`ipv6` 表示 IPv6 地址也能连。
    Listening {
        /// 实际的端口。
        port: u16,
        /// 是否同时在 IPv6 上监听。
        ipv6: bool,
    },
    /// 已在信令服务器登记。
    Registered {
        /// 服务器看到的本机地址。
        observed: SocketAddr,
        /// 服务器分配的设备码。
        code: u32,
    },
    /// 网络体检的结果。
    Network(NetReport),
    /// 登记失败（不影响直连）。
    RegisterFailed(NetError),
    /// 有控制端连上来，正在验证。
    Peer {
        /// 对端地址。
        addr: SocketAddr,
        /// 对端指纹。
        fingerprint: String,
    },
    /// 控制端通过了验证，开始发画面。
    Established,
    /// 本机屏幕或键鼠打不开（多半是没有权限）：不提供远程，被控已关闭。带着原因。
    Unavailable(String),
    /// 拒绝了这次连接（如屏幕打不开），且已无其他连接，继续等待下一次。带着原因。
    Refused(String),
    /// 会话结束：结束原因，或者失败原因（例如密码错误）。
    SessionEnded(Result<String, NetError>),
    /// 连接握手失败。
    HandshakeFailed(NetError),
    /// 对方要重启或关闭这台电脑，已经接受，几秒后执行：界面要让这台电脑前的人看到。
    PowerRequested {
        /// 重启还是关机。
        action: peerdesk_core::proto::PowerAction,
        /// 对方设备的简短标识。
        peer: String,
    },
    /// 不再接受连接。出错退出时带着原因。
    Stopped(Option<NetError>),
}

/// 每条连接开始时取一次快照，之后改设置不会影响已经打开的采集和编码器。
#[derive(Debug, Clone)]
struct NextSession {
    auth: Auth,
    frame_rate: HostFrameRate,
    picture: HostPicture,
}

/// 界面和被控端线程共享的东西。
#[derive(Debug)]
struct HostShared {
    view_only: bool,
    changing_permissions: AtomicBool,
    next: Mutex<NextSession>,
    kicked: AtomicBool,
    tap: Arc<Tap>,
}

impl HostShared {
    fn next_session(&self) -> NextSession {
        self.next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// 被控端线程的句柄。丢弃时停止。
#[derive(Debug)]
pub struct HostHandle {
    events: Receiver<HostEvent>,
    stop: watch::Sender<bool>,
    shared: Arc<HostShared>,
}

impl HostHandle {
    /// 取走到目前为止的事件。
    pub fn poll(&self) -> Vec<HostEvent> {
        self.events.try_iter().collect()
    }

    /// 停止：断开当前会话，关闭端口。线程结束时发 [`HostEvent::Stopped`]。
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    /// 断开当前的控制端，继续等待下一个。
    pub fn kick(&self) {
        self.shared.kicked.store(true, Ordering::Relaxed);
    }

    /// 切换权限必须连同文件和终端连接一起关掉，旧会话不能继承新权限。
    pub(super) fn stop_for_permission_change(&self) {
        self.shared
            .changing_permissions
            .store(true, Ordering::Release);
        self.stop();
    }

    /// 换密码。只影响之后的连接。
    pub fn set_password(&self, password: &str) {
        self.set_auth(Auth::Password(password.to_owned()));
    }

    pub(super) fn set_auth(&self, auth: Auth) {
        self.shared
            .next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .auth = auth;
    }

    pub(super) fn set_picture(&self, picture: HostPicture) {
        self.shared
            .next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .picture = picture;
    }

    pub(super) fn set_frame_rate(&self, rate: HostFrameRate) {
        self.shared
            .next
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frame_rate = rate;
    }

    /// 收到的输入。
    #[must_use]
    pub fn tap(&self) -> &Tap {
        &self.shared.tap
    }
}

impl Drop for HostHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 开始作为被控端等待连接。
pub fn start_host(config: HostConfig, password: &str, repaint: Repaint) -> HostHandle {
    let view_only = super::host_view_only::enabled(&config.data_dir);
    start_host_with(
        config,
        Auth::Password(password.into()),
        HostFrameRate::default(),
        HostPicture::default(),
        view_only,
        repaint,
    )
}

pub(super) fn start_host_with(
    config: HostConfig,
    auth: Auth,
    frame_rate: HostFrameRate,
    picture: HostPicture,
    view_only: bool,
    repaint: Repaint,
) -> HostHandle {
    let (tx, events) = mpsc::channel();
    let (stop, stop_rx) = watch::channel(false);
    let shared = Arc::new(HostShared {
        view_only,
        changing_permissions: AtomicBool::new(false),
        next: Mutex::new(NextSession {
            auth,
            frame_rate,
            picture,
        }),
        kicked: AtomicBool::new(false),
        tap: Arc::default(),
    });
    let emitter = Emitter { tx, repaint };
    let task = host_main(config, Arc::clone(&shared), stop_rx, emitter.clone());
    spawn("peerdesk-host", emitter, task, |r| {
        HostEvent::Stopped(r.err())
    });
    HostHandle {
        events,
        stop,
        shared,
    }
}

/// 绑定监听端口：IPv4 必须成功；同一端口上再试一个 IPv6 端点。
/// Linux 和 macOS 的 IPv6 套接字默认也收 IPv4，和 IPv4 端点冲突而绑定失败，这时只用 IPv4；
/// Windows 上两者互不影响，IPv6 地址也能连。
fn bind_nodes(
    port: u16,
    identity: &Identity,
    policy: &Policy,
) -> Result<(Vec<Arc<Node>>, bool), NetError> {
    // 优先一个双栈端口（IPv4 和 IPv6 都收发，打洞和 IPv6 直连用同一个端口）；
    // 系统不支持 IPv6 时只开 IPv4。
    let tries = [
        SocketAddr::new(IpAddr::V6(Ipv6Addr::UNSPECIFIED), port),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port),
    ];
    let node = Node::bind_first(&tries, identity, policy)?;
    let ipv6 = node.local_addr()?.is_ipv6();
    Ok((vec![Arc::new(node)], ipv6))
}

/// 画面来源的包装：第一次取画面时告诉界面“验证通过了”；界面要求断开时返回 `None` 结束会话。
struct Watched {
    inner: Box<dyn ScreenSource>,
    binding: Option<Arc<monitors::Binding>>,
    shared: Arc<HostShared>,
    announce: Option<Emitter<HostEvent>>,
}

impl ScreenSource for Watched {
    fn frame(&mut self) -> Option<Frame> {
        if let Some(emitter) = self.announce.take() {
            emitter.send(HostEvent::Established);
        }
        if self.shared.kicked.load(Ordering::Relaxed) {
            return None;
        }
        self.inner.frame()
    }

    fn native_size(&self) -> Option<(u16, u16)> {
        self.inner.native_size()
    }

    fn set_target_size(&mut self, size: (u16, u16)) {
        self.inner.set_target_size(size);
    }

    fn change_seq(&self) -> Option<u64> {
        self.inner.change_seq()
    }

    fn stats_line(&mut self) -> Option<String> {
        if let Some(binding) = &self.binding {
            binding.check();
        }
        self.inner.stats_line()
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.inner.on_new_frame(wake);
    }
}

async fn host_main(
    config: HostConfig,
    shared: Arc<HostShared>,
    mut stop: watch::Receiver<bool>,
    ev: Emitter<HostEvent>,
) -> Result<(), NetError> {
    // 没有权限就不提供远程：仅观看时只检查屏幕，控制模式另检查键鼠，再开始监听。
    if let Err(why) = check_local_in(&config.data_dir, shared.view_only) {
        ev.send(HostEvent::Unavailable(why));
        return Ok(());
    }
    let policy = Policy::recommended();
    let identity = Identity::load_or_create(&config.data_dir)?;
    let (nodes, ipv6) = bind_nodes(config.port, &identity, &policy)?;
    let mut port = config.port;
    for node in &nodes {
        port = node.local_addr()?.port();
    }
    ev.send(HostEvent::Listening { port, ipv6 });

    if let Some(server) = config.server {
        // 与服务器同一地址族的端点优先（Windows 上 IPv6 套接字不收 IPv4）。
        let same_family = nodes.iter().find(|n| {
            n.local_addr()
                .is_ok_and(|a| a.is_ipv4() == server.addr.is_ipv4())
        });
        if let Some(node) = same_family.or(nodes.first()) {
            // 先体检、请路由器映射端口（映射出来的地址也报告给服务器），结果给界面显示。
            let (report, extra) = prepare_host(node, Some(&server)).await;
            for (item, value) in report.lines() {
                peerdesk_net::note!(info, "网络体检 {item}：{value}");
            }
            ev.send(HostEvent::Network(report));
            let (initial, retry) = match register_with(node, &server, extra.clone()).await {
                Ok(registration) => {
                    peerdesk_net::note!(
                        info,
                        "已在服务器 {} 登记：设备码 {}，服务器看到的本机地址 {}",
                        server.addr,
                        format_code(registration.code),
                        registration.observed
                    );
                    ev.send(HostEvent::Registered {
                        observed: registration.observed,
                        code: registration.code,
                    });
                    (Some(registration), true)
                }
                Err(e) => {
                    peerdesk_net::note!(warn, "在服务器 {} 登记失败：{e}", server.addr);
                    let retry = registration_error_is_transient(&e);
                    ev.send(HostEvent::RegisterFailed(e));
                    (None, retry)
                }
            };
            if retry {
                let registered = ev.clone();
                tokio::spawn(stay_registered_with(
                    Arc::clone(node),
                    server,
                    initial,
                    extra.clone(),
                    move |observed, code| {
                        registered.send(HostEvent::Registered { observed, code });
                    },
                ));
                // 主节点暂时不可达时，也可以通过已经缓存的集群节点上线。
                tokio::spawn(join_cluster(
                    Arc::clone(node),
                    server,
                    extra,
                    config.data_dir.clone(),
                ));
            }
        }
    }

    // 所有端点收到的连接汇到一处。一次只服务一个控制端；它的画面、终端、文件各一条连接，可以同时在
    // （规则见 `host_slots.rs`：终端、文件各走各的连接，不挤画面的流量）。
    let (tx, mut incoming) = tokio::sync::mpsc::channel(8);
    for node in &nodes {
        let (node, tx) = (Arc::clone(node), tx.clone());
        tokio::spawn(async move {
            while let Some(link) = node.accept().await {
                if tx.send(link).await.is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);

    let mut serving = Serving {
        identity: &identity,
        policy: &policy,
        data_dir: config.data_dir.clone(),
        fps: config.fps,
        shared: Arc::clone(&shared),
        ev: ev.clone(),
        limiter: Arc::new(Mutex::new(Limiter::default())),
        table: Arc::new(Mutex::new(Table::default())),
        running: tokio::task::JoinSet::new(),
        visit_start: None,
        ids: std::collections::HashMap::new(),
    };
    // 别的控制端的连接：等现在这个控制端的连接全断了，按到达顺序服务
    let mut waiting: std::collections::VecDeque<peerdesk_net::Link> =
        std::collections::VecDeque::new();
    let mut incoming_open = true;
    loop {
        tokio::select! {
            () = stopped(&mut stop) => break,
            next = incoming.recv(), if incoming_open => match next {
                Some(Ok(link)) => {
                    if let Some(link) = serving.start(link) {
                        waiting.push_back(link);
                    }
                }
                Some(Err(e)) => {
                    peerdesk_net::note!(warn, "被控：握手失败：{e}");
                    ev.send(HostEvent::HandshakeFailed(e));
                }
                // 端点都关了：不再等新连接（否则这里会一直立刻返回、空转）
                None => incoming_open = false,
            },
            Some(joined) = serving.running.join_next_with_id() => {
                serving.finished(joined);
                if serving.idle() {
                    for link in std::mem::take(&mut waiting) {
                        if let Some(link) = serving.start(link) {
                            waiting.push_back(link);
                        }
                    }
                }
            }
        }
    }
    if shared.changing_permissions.load(Ordering::Acquire) {
        // 先断开所有连接，再等正常收尾释放按住的键和鼠标。超时才取消任务。
        for node in &nodes {
            node.close();
        }
        let _ = tokio::time::timeout(RELEASE_WAIT, async {
            while serving.running.join_next().await.is_some() {}
        })
        .await;
    }
    serving.running.shutdown().await;
    close_nodes(&nodes).await;
    Ok(())
}

/// 被控端正在服务的连接：占哪个位置（见 [`Slots`]）、连接本身（被同一位置的新连接替换时关掉它）、
/// 结束信号（替换它的连接等它放开屏幕再开新的）。
#[derive(Default)]
struct Table {
    slots: Slots,
    links: Vec<(u64, Arc<peerdesk_net::Link>, watch::Receiver<bool>)>,
}

/// 所有旧画面共用同一个交接时限。
const RELEASE_WAIT: Duration = Duration::from_secs(3);

async fn wait_for_release(
    previous: Vec<watch::Receiver<bool>>,
    deadline: tokio::time::Instant,
) -> bool {
    for mut done in previous {
        if !matches!(
            tokio::time::timeout_at(deadline, done.wait_for(|released| *released)).await,
            Ok(Ok(_))
        ) {
            return false;
        }
    }
    true
}

/// 连接 `id` 握手读到用途、占 `slot`：关掉同一位置上的旧连接，返回它们的结束信号。
fn take_over(table: &Mutex<Table>, id: u64, slot: Slot) -> Vec<watch::Receiver<bool>> {
    let mut t = table.lock().unwrap_or_else(PoisonError::into_inner);
    let old = t.slots.claim(id, slot);
    t.links
        .iter()
        .filter(|(i, ..)| old.contains(i))
        .map(|(_, link, done)| {
            link.close("同一个控制端换了通道");
            done.clone()
        })
        .collect()
}

/// 被控端服务连接要用的东西。
struct Serving<'a> {
    identity: &'a Identity,
    policy: &'a Policy,
    data_dir: PathBuf,
    fps: u32,
    shared: Arc<HostShared>,
    ev: Emitter<HostEvent>,
    limiter: Arc<Mutex<Limiter>>,
    table: Arc<Mutex<Table>>,
    running: tokio::task::JoinSet<(u64, Served)>,
    /// 这一次被控（从第一条连接到最后一条断开）的开始时间，结束时用来上传日志。
    visit_start: Option<std::time::SystemTime>,
    /// 任务编号 → 连接编号（任务意外结束时也能认出是哪条连接）。
    ids: std::collections::HashMap<tokio::task::Id, u64>,
}

impl Serving<'_> {
    /// 开始服务一条新连接；别的控制端正在用时原样交回（排队）。
    fn start(&mut self, link: peerdesk_net::Link) -> Option<peerdesk_net::Link> {
        let who = *link.peer_fingerprint();
        let arrive = self
            .table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .slots
            .arrive(who);
        let short = to_hex(&who).get(..16).unwrap_or_default().to_owned();
        let id = match arrive {
            Arrive::Wait => return Some(link),
            Arrive::First(id) => {
                peerdesk_net::note!(
                    info,
                    "被控：{} 连上来（{short}，{}，握手往返 {:.1} ms）",
                    link.remote_addr(),
                    peerdesk_net::rendezvous::inbound_route(link.remote_addr()).label(),
                    link.rtt().as_secs_f64() * 1000.0
                );
                self.ev.send(HostEvent::Peer {
                    addr: link.remote_addr(),
                    fingerprint: to_hex(&who),
                });
                self.shared.kicked.store(false, Ordering::Relaxed);
                self.visit_start = Some(std::time::SystemTime::now());
                id
            }
            Arrive::Joined(id) => {
                peerdesk_net::note!(
                    info,
                    "被控：{short} 又连上来一条（{}，{}），和已有的连接同时服务",
                    link.remote_addr(),
                    peerdesk_net::rendezvous::inbound_route(link.remote_addr()).label()
                );
                id
            }
        };
        let NextSession {
            auth,
            frame_rate,
            picture,
        } = self.shared.next_session();
        let (fps, policy) = frame_rate.resolve(self.fps);
        let policy = policy.with_quality(picture.quality).with_mode(picture.mode);
        let fps = policy.sending_fps(fps);
        let mut opts = HostOptions {
            start_bps: policy.start_bps,
            max_bps: policy.max_bps,
            policy,
            record: crate::diag_record::setup(&self.data_dir),
            limiter: Arc::clone(&self.limiter),
            view_only: self.shared.view_only,
            name: crate::local::device_name(),
            ..HostOptions::new(
                session(self.identity, self.policy, auth),
                fps,
                self.data_dir.join("received"),
            )
        };
        opts.session.caps = opts.session.caps.with(peerdesk_core::proto::Caps::VIEW_FPS);
        if !opts.view_only {
            opts.clipboard = system_clipboard(Box::new(|_| {}));
            opts.audio = SYSTEM_AUDIO.0();
            // 远程重启、关机：执行器在这里（也只在这里）装上；开关是进程里共用的那一个，界面改了马上生效
            opts.power = Some(super::power_host::setup(
                super::power_host::shipped(),
                super::power_host::switch(&self.data_dir),
                super::power_host::comes_back(),
                {
                    let ev = self.ev.clone();
                    Arc::new(move |action, who| {
                        ev.send(HostEvent::PowerRequested {
                            action,
                            peer: who.to_owned(),
                        });
                    })
                },
            ));
            // 终端：每次连接都放行，由“允许远程终端”开关（`TermHost::set_enabled`）实时把关——
            // 连接建立后才打开开关也能马上用，关掉时正在用的立刻断开（见 gui/terminal/host.rs）。
            opts.permissions.terminal = true;
        }
        let link = Arc::new(link);
        let (done_tx, done_rx) = watch::channel(false);
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .links
            .push((id, Arc::clone(&link), done_rx));
        let ctx = Ctx {
            id,
            data_dir: self.data_dir.clone(),
            shared: Arc::clone(&self.shared),
            ev: self.ev.clone(),
            table: Arc::clone(&self.table),
        };
        let task = self.running.spawn(async move {
            let served = serve_one(link, opts, &ctx).await;
            // 屏幕、键鼠已经随会话放开：替换它的连接可以开新的了
            let _ = done_tx.send(true);
            (ctx.id, served)
        });
        let _ = self.ids.insert(task.id(), id);
        None
    }

    /// 一条连接的任务结束了：这个控制端最后一条连接才报告会话结束。
    fn finished(
        &mut self,
        joined: Result<(tokio::task::Id, (u64, Served)), tokio::task::JoinError>,
    ) {
        let (task, served) = match joined {
            Ok((task, (_, served))) => (task, Some(served)),
            Err(e) => {
                peerdesk_net::note!(warn, "被控：服务一条连接的任务意外结束：{e}");
                (e.id(), None)
            }
        };
        let Some(id) = self.ids.remove(&task) else {
            return;
        };
        let gone = {
            let mut t = self.table.lock().unwrap_or_else(PoisonError::into_inner);
            t.links.retain(|(i, ..)| *i != id);
            t.slots.end(id)
        };
        let result = match served {
            Some(Served::Refused(why)) => {
                // 若仍有文件或终端连接，界面应保持忙碌，控制端会从该连接收到拒绝原因。
                if gone == Gone::Last {
                    self.visit_start = None;
                    self.ev.send(HostEvent::Refused(why));
                }
                return;
            }
            Some(Served::Done(r)) => r,
            None => Err(NetError::Protocol("服务连接的任务意外结束")),
        };
        match &result {
            Ok(end) => peerdesk_net::note!(info, "被控：连接结束：{end}"),
            Err(e) => peerdesk_net::note!(warn, "被控：连接出错：{e}"),
        }
        if gone == Gone::Last {
            if let Some(start) = self.visit_start.take() {
                upload_logs(&self.data_dir, peerdesk_core::sessionlog::Role::Host, start);
            }
            self.ev.send(HostEvent::SessionEnded(result));
        }
    }

    /// 现在没有控制端在用。
    fn idle(&self) -> bool {
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .slots
            .active()
            .is_none()
    }
}

/// 服务一条连接的任务要用的东西。
struct Ctx {
    id: u64,
    data_dir: PathBuf,
    shared: Arc<HostShared>,
    ev: Emitter<HostEvent>,
    table: Arc<Mutex<Table>>,
}

/// 一条连接怎么结束的。
enum Served {
    /// 握手后服务到结束（或出错）。
    Done(Result<String, NetError>),
    /// 要画面但本机屏幕或键鼠打不开：已带着原因拒绝，连接关了。
    Refused(String),
}

/// 服务一条连接：握手，再按它这次要什么服务。
async fn serve_one(link: Arc<peerdesk_net::Link>, mut opts: HostOptions, ctx: &Ctx) -> Served {
    let displays = monitors::inventory(&ctx.data_dir);
    let multiple = displays.len() > 1;
    if multiple {
        opts.monitors = displays
            .iter()
            .take(peerdesk_net::monitors::MAX_MONITORS)
            .map(monitors::describe)
            .collect();
    }
    let fps = opts.fps;
    let manual = opts.policy.has_fixed_target();
    let open = |purpose: Purpose| async move {
        // 同一个控制端在同一位置上的旧连接（换了通道）：关掉它，等它放开屏幕再开新的
        let previous = take_over(&ctx.table, ctx.id, Slot::of(purpose));
        let released = wait_for_release(previous, tokio::time::Instant::now() + RELEASE_WAIT).await;
        if !purpose.picture() {
            return Ok(None);
        }
        // 拔掉副屏后本次清单可能只剩一个显示器，仍须等旧画面放开它按下的键鼠。
        if !released {
            return Err("上一条画面连接还未释放键鼠，请稍后重试".to_owned());
        }
        if manual {
            peerdesk_net::note!(
                info,
                "被控：发送目标上限 {fps} fps，设备过载或带宽不足时降档"
            );
        }
        // 多屏必须等认证后选定再打开；单屏沿用握手前的权限检查和拒绝路径。
        if multiple {
            return Ok(None);
        }
        let screen = local_screen_in(&ctx.data_dir, fps, None)?;
        let input = host_input(Arc::clone(&ctx.shared.tap), 0, ctx.shared.view_only)?;
        Ok(Some((screen, input)))
    };
    let admitted = match host::admit(Arc::clone(&link), opts, open).await {
        Ok(admitted) => admitted,
        Err(e) => return Served::Done(Err(e)),
    };
    match admitted {
        host::Admission::Refused(why) => Served::Refused(why),
        host::Admission::Accepted(accepted, ready) if accepted.purpose().picture() => {
            let (screen, input, binding) = if let Some((screen, input)) = ready {
                (screen, input, None)
            } else {
                let Some(d) = displays.get(accepted.monitor()) else {
                    return Served::Refused("显示器序号越界".into());
                };
                let binding = Arc::new(monitors::Binding::new(
                    d.clone(),
                    &ctx.data_dir,
                    Arc::clone(&link),
                ));
                match binding.open(fps, Arc::clone(&ctx.shared.tap), ctx.shared.view_only) {
                    Ok((screen, input)) => (screen, input, Some(binding)),
                    Err(why) => {
                        link.close(&why);
                        return Served::Refused(why);
                    }
                }
            };
            let source = Watched {
                inner: screen,
                binding,
                shared: Arc::clone(&ctx.shared),
                announce: Some(ctx.ev.clone()),
            };
            Served::Done(
                accepted
                    .serve_picture(Box::new(source), input)
                    .await
                    .map(|report| report.end),
            )
        }
        host::Admission::Accepted(accepted, _) => {
            // 没有画面，也就没有“第一帧”可以报告：握手完成就是“有人在用了”
            ctx.ev.send(HostEvent::Established);
            let kicked = {
                let shared = Arc::clone(&ctx.shared);
                async move {
                    let mut tick = tokio::time::interval(Duration::from_millis(250));
                    while !shared.kicked.load(Ordering::Relaxed) {
                        tick.tick().await;
                    }
                }
            };
            Served::Done(
                accepted
                    .serve_quiet_until(kicked)
                    .await
                    .map(|report| report.end),
            )
        }
    }
}

// ---------------------------------------------------------------- 控制端

#[derive(Debug, Default)]
struct PendingPicture {
    startup: first_picture::FirstPicture,
    received: super::stats::FpsMeter,
    connection: u64,
    picture: Option<Picture>,
}

/// 最新一帧画面，界面取走后清空。存解码器给的格式（NV12 或 RGB），界面在显卡上转颜色。
#[derive(Debug, Default)]
pub struct FrameSlot {
    host_view_only: AtomicBool,
    image: Mutex<PendingPicture>,
    monitors: Mutex<(Option<Monitor>, Vec<Monitor>)>,
    frames: AtomicU64,
    size: AtomicU32,
    view_limit: AtomicBool,
    view_fps: AtomicBool,
}

impl FrameSlot {
    pub(super) fn supports_view_fps(&self) -> bool {
        self.view_fps.load(Ordering::Relaxed)
    }

    pub(super) fn supports_view_limit(&self) -> bool {
        self.view_limit.load(Ordering::Relaxed)
    }

    /// 取走最新的画面（没有新画面时为 `None`）。
    pub fn take(&self) -> Option<Picture> {
        self.image
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .picture
            .take()
    }

    /// 一共收到的画面数。
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// 最近一帧的尺寸。
    pub fn size(&self) -> [u16; 2] {
        let [w0, w1, h0, h1] = self.size.load(Ordering::Relaxed).to_be_bytes();
        [u16::from_be_bytes([w0, w1]), u16::from_be_bytes([h0, h1])]
    }

    pub(super) fn put(&self, picture: Picture) {
        let (w, h) = picture.size();
        let [w0, w1] = w.to_be_bytes();
        let [h0, h1] = h.to_be_bytes();
        self.size
            .store(u32::from_be_bytes([w0, w1, h0, h1]), Ordering::Relaxed);
        let mut image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        image.received.mark(now);
        image.startup.receive(now);
        image.picture = Some(picture);
        self.frames.fetch_add(1, Ordering::Relaxed);
    }

    /// 会话线程在发布 Connected 之前切换编号。旧窗口可能已收完事件、还没取帧。
    fn begin_connection(&self) {
        let mut image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        image.connection = image.connection.wrapping_add(1);
        image.startup.connect(Instant::now());
        image.picture = None;
        image.received = super::stats::FpsMeter::default();
        self.size.store(0, Ordering::Relaxed);
    }

    /// 界面只取自己已处理过握手事件的连接的帧；新连接首帧留给下一次重绘。
    pub(super) fn take_for(&self, connection: u64) -> Option<Picture> {
        self.take_and_fps(connection).0
    }

    /// 替换的帧也算接收。与取帧共用一把锁和连接编号。
    pub(super) fn take_and_fps(
        &self,
        connection: u64,
    ) -> (Option<Picture>, usize, Option<Selection>) {
        let mut image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        if image.connection != connection {
            return (None, 0, None);
        }
        let now = Instant::now();
        let selection = image
            .picture
            .as_ref()
            .and_then(|_| image.startup.select(now));
        (image.picture.take(), image.received.sample(now), selection)
    }

    pub(super) fn submitted(&self, connection: u64) {
        let mut image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        if image.connection == connection {
            image.startup.finish();
        }
    }
}

/// 画面（像素是 `0x00RRGGBB`）转成 egui 的图片。
#[must_use]
pub fn to_color_image(screen: &Screen) -> ColorImage {
    let pixels = screen
        .pixels()
        .iter()
        .map(|p| {
            let [_, r, g, b] = p.to_be_bytes();
            Color32::from_rgb(r, g, b)
        })
        .collect();
    ColorImage::new(
        [usize::from(screen.width()), usize::from(screen.height())],
        pixels,
    )
}

#[derive(Clone)]
struct GuiSink {
    mode: ViewMode,
    slot: Arc<FrameSlot>,
    repaint: Repaint,
    /// 声音开关（助手里切换，默认关）；重连后的新会话也看同一个开关。
    sound: watch::Receiver<bool>,
    /// 显示画面的区域（像素，0×0 表示不限）：被控端按这个大小编码；重连后的新会话也看它。
    view: watch::Receiver<(u16, u16)>,
    view_fps: watch::Receiver<ViewFps>,
    view_picture: watch::Receiver<ViewPicture>,
    /// 当前连接（对方支持文件管理时有），文件管理在上面开浏览流；重连后换成新连接。
    files: FilesLink,
}

/// 文件管理用的当前连接。
type FilesLink = Arc<Mutex<Option<Arc<peerdesk_net::Link>>>>;

impl ScreenSink for GuiSink {
    fn host_view_only(&mut self, restricted: bool) {
        self.slot
            .host_view_only
            .store(restricted, Ordering::Release);
        (self.repaint)();
    }

    fn select_monitor(&mut self, list: &[Monitor]) -> Result<u8, NetError> {
        let mut selection = self
            .slot
            .monitors
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let index = peerdesk_net::monitors::choose(list, selection.0)?;
        *selection = (list.get(usize::from(index)).copied(), list.to_vec());
        Ok(index)
    }

    fn view_picture(&mut self) -> Option<watch::Receiver<ViewPicture>> {
        Some(self.view_picture.clone())
    }

    fn view_fps(&mut self) -> Option<watch::Receiver<ViewFps>> {
        self.slot.view_fps.store(true, Ordering::Relaxed);
        Some(self.view_fps.clone())
    }

    fn view_limit_supported(&mut self, supported: bool) {
        self.slot.view_limit.store(supported, Ordering::Relaxed);
        (self.repaint)();
    }

    fn present(&mut self, picture: &Picture) {
        // 只是多一个引用，不拷贝像素、不转颜色
        self.slot.put(picture.clone());
        (self.repaint)();
    }
}

/// 控制端会话线程发给界面的事件。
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
        /// 连接时测得的直连和中继往返（工具条的建议用，见 [`Rtts::relay_faster`]）。
        rtts: Rtts,
    },
    /// 会话结束。
    Ended(Result<Summary, NetError>),
    /// 网络断了，正在换通道重连（第几次，断开的原因）。
    Reconnecting {
        /// 第几次重连。
        attempt: u32,
        /// 断开的原因（原文）。
        why: String,
        /// 为什么在重连（网络断了，或者重拨失败的原因）。
        reason: Reason,
    },
    /// 服务器的通知（例如免费额度用完），会话随之结束。
    Notice(String),
    /// 剪贴板事件（内容太大没有同步等），界面短暂提示，会话继续。
    Clipboard(ClipNote),
    /// 每秒一次的链路质量（往返时间、丢包、排队），工具条据此提示网络状况。
    Quality(controller::LinkQuality),
    /// 握手完成，得知被控端的系统和电脑名（老版本为未知、空）。助手据此选 Ctrl 还是 Cmd，
    /// 设备列表据此显示电脑名。
    Peer(PeerOs, String),
    /// 用户在工具条上要求换到 `to`，没换成，会话留在原来的路径上（换成了的是一个新的 `Connected`）。
    SwitchFailed {
        /// 要换到的路径。
        to: Route,
        /// 原因（原文）。
        why: String,
        /// 原因的分类（按界面语言说）。
        reason: Reason,
    },
}

impl From<viewer::ViewEvent> for ViewEvent {
    fn from(event: viewer::ViewEvent) -> Self {
        match event {
            viewer::ViewEvent::Connected {
                peer,
                remote,
                route,
                detail,
                rtts,
            } => Self::Connected {
                peer,
                remote,
                route,
                detail,
                rtts,
            },
            viewer::ViewEvent::Reconnecting {
                attempt,
                why,
                reason,
            } => Self::Reconnecting {
                attempt,
                why,
                reason,
            },
            viewer::ViewEvent::Notice(text) => Self::Notice(text),
            viewer::ViewEvent::Clipboard(note) => Self::Clipboard(note),
            viewer::ViewEvent::Quality(q) => Self::Quality(q),
            viewer::ViewEvent::Peer(os, name) => Self::Peer(os, name),
            viewer::ViewEvent::SwitchFailed { to, why, reason } => {
                Self::SwitchFailed { to, why, reason }
            }
        }
    }
}

/// 打开本机系统剪贴板。测试构建里没有（测试不碰开发者电脑的剪贴板）。
const SYSTEM_CLIPBOARD: fn(peerdesk_platform::OnNote) -> Option<ClipboardHandle> = if cfg!(test) {
    no_clipboard
} else {
    peerdesk_platform::open_clipboard
};

fn no_clipboard(_on_note: peerdesk_platform::OnNote) -> Option<ClipboardHandle> {
    None
}

fn system_clipboard(on_note: peerdesk_platform::OnNote) -> Option<ClipboardHandle> {
    SYSTEM_CLIPBOARD(on_note)
}

type OpenCapture = fn() -> Option<peerdesk_net::audio::CaptureHandle>;
type OpenPlayback = fn() -> peerdesk_net::audio::PlaybackHandle;

/// 本机声卡：被控端的声音来源、控制端的声音去向。测试构建里换成合成声音和录音器（不碰开发者的声卡）。
const SYSTEM_AUDIO: (OpenCapture, OpenPlayback) = if cfg!(test) {
    (test_capture, test_playback)
} else {
    (
        peerdesk_platform::system_capture,
        peerdesk_platform::system_playback,
    )
};

fn test_capture() -> Option<peerdesk_net::audio::CaptureHandle> {
    Some(peerdesk_net::audio::CaptureHandle(Arc::new(
        peerdesk_net::audio::ToneCapture,
    )))
}

fn test_playback() -> peerdesk_net::audio::PlaybackHandle {
    peerdesk_net::audio::PlaybackHandle(Arc::new(peerdesk_net::audio::Recorder::default()))
}

/// 控制端会话的句柄。丢弃时断开。
#[derive(Debug)]
pub struct ViewHandle {
    /// 按“打不通时”设置修正后的实际拨号策略。
    pub(super) selecting_route: bool,
    mode: ViewMode,
    events: Receiver<ViewEvent>,
    input: tokio::sync::mpsc::Sender<controller::QueuedInput>,
    stop: watch::Sender<bool>,
    slot: Arc<FrameSlot>,
    sound: watch::Sender<bool>,
    view: watch::Sender<(u16, u16)>,
    view_fps: watch::Sender<ViewFps>,
    view_picture: watch::Sender<ViewPicture>,
    files: FilesLink,
    meter: Arc<VisitMeter>,
    switch: Arc<PathSwitch>,
    ask: Arc<AskSlot>,
    relay: RelayPolicy,
}

impl ViewHandle {
    pub(super) fn monitors(&self) -> (Option<Monitor>, Vec<Monitor>) {
        self.slot
            .monitors
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 开始这次会话时的“打不通时”设置（工具条据此决定给不给“改用中继”）。
    #[must_use]
    pub const fn relay_setting(&self) -> RelayPolicy {
        self.relay
    }

    /// 用户在工具条上要求换路径（改用中继、改回直连）：后台建好新连接再换，旧会话照常；
    /// 换成了是一个新的 [`ViewEvent::Connected`]，换不成是 [`ViewEvent::SwitchFailed`]。
    pub fn switch_path(&self, to: Route) {
        self.switch.request(to);
    }

    /// 打不通、设置是“每次询问”时：正在问用户的问题和还剩多久（弹框显示）。
    #[must_use]
    pub fn relay_question(&self) -> Option<Asked> {
        self.ask.pending(Instant::now())
    }

    /// 用户对弹框的回答。没有在问的问题时返回 `false`。
    pub fn answer_relay(&self, answer: RelayAnswer) -> bool {
        self.ask.answer(answer)
    }

    /// 上一次弹框没人点，60 秒到了按取消处理（结束页据此说明）。
    #[must_use]
    pub fn relay_expired(&self) -> bool {
        self.ask.expired()
    }

    /// 这次访问到现在的累计数：当前路径、最近往返、画面字节、本次中继字节（工具条显示）。
    #[must_use]
    pub fn counts(&self) -> Counts {
        self.meter.counts()
    }

    /// 打开或关闭远程声音（默认关）。
    pub fn set_sound(&self, on: bool) {
        let _ = self.sound.send(on);
    }

    pub(super) fn view_picture(&self) -> ViewPicture {
        *self.view_picture.borrow()
    }

    pub(super) fn set_view_picture(&self, request: ViewPicture) {
        let _ = self.view_picture.send_if_modified(|current| {
            let changed = *current != request;
            *current = request;
            changed
        });
    }

    /// 希望本次观看采用的帧率上限，换路时由新连接重新协商。
    pub(super) fn view_fps(&self) -> ViewFps {
        *self.view_fps.borrow()
    }

    pub(super) fn set_view_fps(&self, request: ViewFps) {
        let _ = self.view_fps.send_if_modified(|current| {
            let changed = *current != request;
            *current = request;
            changed
        });
    }

    /// 显示画面的区域变了（像素；0×0 表示不限，例如“原始大小”）。被控端按它编码。
    pub fn set_view(&self, size: (u16, u16)) {
        let _ = self.view.send_if_modified(|v| {
            let changed = *v != size;
            *v = size;
            changed
        });
    }

    /// 文件管理用的连接：已连上、对方支持文件管理时有。
    #[must_use]
    pub fn files_link(&self) -> Option<Arc<peerdesk_net::Link>> {
        self.files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 远程声音是否打开。
    #[must_use]
    pub fn sound(&self) -> bool {
        *self.sound.borrow()
    }

    /// 取走到目前为止的事件。
    pub fn poll(&self) -> Vec<ViewEvent> {
        self.events.try_iter().collect()
    }

    pub(super) fn view_only(&self) -> bool {
        self.host_view_only() || self.mode.view_only()
    }

    pub(super) fn host_view_only(&self) -> bool {
        self.slot.host_view_only.load(Ordering::Acquire)
    }

    pub(super) fn toggle_view_only(&self) {
        if self.host_view_only() {
            return;
        }
        self.mode.toggle(|| {
            // 即使本地没有按键记录也放开：工具条直发的快捷键不经过输入翻译器。
            // 若上一次 ReleaseAll 仍占着最后一个位置，此后还没有输入能入队。
            let _ = self.input.try_send(InputEvent::ReleaseAll.into());
        });
    }

    /// 发一个输入事件。仅观看、队列已满或会话已结束时返回 `false`。
    pub fn send(&self, event: InputEvent) -> bool {
        !self.host_view_only()
            && self.mode.can_send(self.input.capacity())
            && self.input.try_send(event.into()).is_ok()
    }

    /// 断开。线程结束时发 [`ViewEvent::Ended`]。
    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    /// 收到的画面。
    #[must_use]
    pub fn frames(&self) -> &FrameSlot {
        &self.slot
    }
}

impl Drop for ViewHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 开始一次观看会话。`password` 为空表示不带密码（对端信任本机时可用）。
/// 打不通时按“自动用中继”处理；界面按用户的设置连（[`start_view_for`]）。
pub fn start_view(
    target: Target,
    password: &str,
    data_dir: PathBuf,
    repaint: Repaint,
) -> ViewHandle {
    start_view_for(
        Purpose::PICTURE,
        target,
        password,
        data_dir,
        RelayPolicy::Auto,
        repaint,
    )
}

/// 开始一次会话，说明这次要什么：画面和键鼠（[`start_view`]），或者只要终端、文件
/// （被控端不采集、不编码，这边不解码、不显示；连接交给终端、文件管理窗口用，见 [`ViewHandle::files_link`]）。
/// 直连打不通时按 `relay`（设置里的“打不通时”）决定：问用户（[`ViewHandle::relay_question`]）、
/// 自动用中继，或者不用中继。
pub fn start_view_for(
    purpose: Purpose,
    target: Target,
    password: &str,
    data_dir: PathBuf,
    relay: RelayPolicy,
    repaint: Repaint,
) -> ViewHandle {
    start_view_in_mode(
        purpose,
        target,
        password,
        data_dir,
        relay,
        repaint,
        ViewMode::default(),
        None,
    )
}

// 手动重试也在后台线程启动前绑定原窗口的模式，避免重连时短暂打开剪贴板。
#[allow(clippy::too_many_arguments)]
pub(super) fn start_view_in_mode(
    purpose: Purpose,
    target: Target,
    password: &str,
    data_dir: PathBuf,
    relay: RelayPolicy,
    repaint: Repaint,
    mode: ViewMode,
    monitor: Option<Monitor>,
) -> ViewHandle {
    let (tx, events) = mpsc::channel();
    let (stop, stop_rx) = watch::channel(false);
    let (input, input_rx) = tokio::sync::mpsc::channel(1024);
    let slot = Arc::new(FrameSlot {
        image: Mutex::new(PendingPicture {
            startup: first_picture::FirstPicture::requested(Instant::now()),
            ..PendingPicture::default()
        }),
        monitors: Mutex::new((monitor, Vec::new())),
        ..FrameSlot::default()
    });
    let auth = if password.is_empty() {
        Auth::Open
    } else {
        Auth::Password(password.to_owned())
    };
    let emitter = Emitter { tx, repaint };
    let (sound, sound_rx) = watch::channel(false);
    let (view, view_rx) = watch::channel((0, 0));
    let (view_fps, fps_rx) = watch::channel(ViewFps::Adaptive);
    let (view_picture, picture_rx) = watch::channel(ViewPicture::default());
    let files = FilesLink::default();
    let meter = Arc::new(VisitMeter::new());
    let switch = Arc::new(PathSwitch::new());
    let ask = Arc::new(AskSlot::default());
    let (target, consent) =
        super::relay::plan(relay, target, ask.asker(Arc::clone(&emitter.repaint)));
    let selecting_route = matches!(
        target,
        Target::Device {
            policy: peerdesk_net::rendezvous::PathPolicy::Auto,
            ..
        }
    );
    let options = VisitOptions {
        consent,
        meter: Arc::clone(&meter),
        switch: Arc::clone(&switch),
    };
    let sink = GuiSink {
        mode: mode.clone(),
        slot: Arc::clone(&slot),
        repaint: Arc::clone(&emitter.repaint),
        sound: sound_rx,
        view: view_rx,
        view_fps: fps_rx,
        view_picture: picture_rx,
        files: Arc::clone(&files),
    };
    let task = view_main(
        purpose,
        target,
        auth,
        data_dir,
        sink,
        input_rx,
        stop_rx,
        emitter.clone(),
        options,
    );
    spawn("peerdesk-view", emitter, task, ViewEvent::Ended);
    ViewHandle {
        selecting_route,
        mode,
        events,
        input,
        stop,
        slot,
        sound,
        view,
        view_fps,
        view_picture,
        files,
        meter,
        switch,
        ask,
        relay,
    }
}

/// 会话结束后上传日志给本机用的服务器（设置里自己填的，没填是官方服务器；填错了不传，不悄悄换成官方服务器）。
fn upload_logs(
    data_dir: &std::path::Path,
    role: peerdesk_core::sessionlog::Role,
    start: std::time::SystemTime,
) {
    let server = super::settings::ServerSettings::load(data_dir)
        .server(&super::i18n::ZH)
        .ok();
    crate::sessionlog::upload_in_background(data_dir, server, role, start);
}

#[allow(clippy::too_many_arguments)]
async fn view_main(
    purpose: Purpose,
    target: Target,
    auth: Auth,
    data_dir: PathBuf,
    sink: GuiSink,
    input: tokio::sync::mpsc::Receiver<controller::QueuedInput>,
    mut stop: watch::Receiver<bool>,
    ev: Emitter<ViewEvent>,
    options: VisitOptions,
) -> Result<Summary, NetError> {
    let policy = Policy::recommended();
    let identity = Identity::load_or_create(&data_dir)?;
    let bind = viewer::bind_for(&target);
    // 系统不支持 IPv6 时退回 IPv4。
    let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    let node = Arc::new(Node::bind_first(&[bind, v4], &identity, &policy)?);
    let upload_dir = data_dir.clone();
    let env: Arc<dyn ViewEnv> = Arc::new(GuiEnv {
        purpose,
        sink,
        ev,
        data_dir,
    });
    let started = Instant::now();
    let started_at = std::time::SystemTime::now();
    let meter = Arc::clone(&options.meter);
    let finished = tokio::select! {
        () = stopped(&mut stop) => None,
        r = viewer::drive_queued(&node, &identity, &policy, target, auth, env, controller::InputQueue::Timed(input), options) => Some(r),
    };
    // 用户关窗口：会话在上面被丢掉，汇总从整次访问的计数取（不是一份空汇总）
    let result = finished.unwrap_or_else(|| {
        Ok(Summary::of(
            meter.counts(),
            String::new(),
            true,
            started.elapsed(),
        ))
    });
    close_nodes(&[node]).await;
    match &result {
        Ok(summary) => peerdesk_net::note!(
            info,
            "控制：会话结束（{:?}），时长 {:?}，画面 {} KB，中继 {} KB，RTT {:?}",
            summary.end,
            summary.elapsed,
            summary.video_bytes / 1024,
            summary.relay_bytes / 1024,
            summary.rtt
        ),
        Err(e) => peerdesk_net::note!(warn, "控制：连接或会话失败：{e}"),
    }
    // 会话结束：后台上传这次的日志（立刻返回，不挡收尾；开关、超时、失败都在 sessionlog 里处理）
    upload_logs(
        &upload_dir,
        peerdesk_core::sessionlog::Role::Controller,
        started_at,
    );
    result
}

/// 桌面界面给访问驱动（[`viewer::drive`]）的东西：画面进界面的槽，事件进界面的通道。
struct GuiEnv {
    purpose: Purpose,
    sink: GuiSink,
    ev: Emitter<ViewEvent>,
    data_dir: PathBuf,
}

impl ViewEnv for GuiEnv {
    fn purpose(&self) -> Purpose {
        self.purpose
    }

    fn event(&self, event: viewer::ViewEvent) {
        if matches!(event, viewer::ViewEvent::Connected { .. }) {
            self.sink.slot.begin_connection();
        }
        self.ev.send(ViewEvent::from(event));
    }

    fn sink(&self) -> Box<dyn ScreenSink> {
        // 自动重连沿用 FrameSlot。新一轮协商前不沿用上一个对端的能力。
        self.sink.slot.view_limit.store(false, Ordering::Relaxed);
        self.sink.slot.view_fps.store(false, Ordering::Relaxed);
        Box::new(self.sink.clone())
    }

    fn session(&self, identity: &Identity, policy: &Policy, auth: Auth) -> SessionConfig {
        let mut config = session(identity, policy, auth);
        if self.purpose.picture() {
            config.caps = config
                .caps
                .with(peerdesk_core::proto::Caps::MONITORS)
                .with(peerdesk_core::proto::Caps::VIEW_FPS);
        }
        config
    }

    fn clipboard(&self) -> Option<ClipboardHandle> {
        let ev = self.ev.clone();
        system_clipboard(Box::new(move |note| ev.send(ViewEvent::Clipboard(note))))
            .map(|board| view_clipboard::guarded(board, self.sink.mode.clone()))
    }

    fn audio(&self) -> Option<peerdesk_net::audio::AudioOut> {
        Some(peerdesk_net::audio::AudioOut {
            playback: SYSTEM_AUDIO.1(),
            on: self.sink.sound.clone(),
        })
    }

    fn view(&self) -> Option<watch::Receiver<(u16, u16)>> {
        Some(self.sink.view.clone())
    }

    fn on_link(&self) -> Option<LinkHook> {
        let files = Arc::clone(&self.sink.files);
        Some(LinkHook(Arc::new(move |link| {
            *files.lock().unwrap_or_else(PoisonError::into_inner) = link;
        })))
    }

    fn record(&self) -> Option<peerdesk_net::recorder::RecordSetup> {
        crate::diag_record::setup(&self.data_dir)
    }

    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
impl ViewHandle {
    /// 在内存里构建观看窗口，不启动拨号、采集、日志上传或任何系统输入。
    pub(super) fn offline_viewer() -> Self {
        Self {
            selecting_route: true,
            mode: ViewMode::default(),
            events: mpsc::channel().1,
            input: tokio::sync::mpsc::channel(1).0,
            stop: watch::channel(false).0,
            slot: Arc::new(FrameSlot {
                view_limit: AtomicBool::new(true),
                view_fps: AtomicBool::new(true),
                ..FrameSlot::default()
            }),
            sound: watch::channel(false).0,
            view: watch::channel((0, 0)).0,
            view_fps: watch::channel(ViewFps::Adaptive).0,
            view_picture: watch::channel(ViewPicture::default()).0,
            files: FilesLink::default(),
            meter: Arc::new(VisitMeter::new()),
            switch: Arc::new(PathSwitch::new()),
            ask: Arc::new(AskSlot::default()),
            relay: RelayPolicy::Ask,
        }
    }
}
