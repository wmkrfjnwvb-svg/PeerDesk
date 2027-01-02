//! 在后台线程里运行会话：每个会话一个线程、一个 tokio 运行时。
//!
//! 界面线程和会话线程之间只有通道：会话线程发事件过来并请求重绘，界面每帧取走；
//! 界面通过句柄发输入、断开或停止。句柄被丢弃时会话自己结束。

mod startup;
mod view_clipboard;
mod view_mode;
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
use peerdesk_net::clipsync::{ClipNote, ClipboardHandle};
use peerdesk_net::controller::{self, LinkHook, ScreenSink};
use peerdesk_net::host::{self, HostOptions, ScreenSource};
use peerdesk_net::identity::to_hex;
use peerdesk_net::meter::{Counts, VisitMeter};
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
use super::relay::{AskSlot, Asked};
use super::settings::RelayPolicy;
#[cfg(test)]
use crate::local::host_input;
use crate::local::{check_local_in, session_devices, LocalProblem, Tap};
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
    let bind = if server.addr.prefers_ipv6() {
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
    /// 没有屏幕、键鼠的权限，或者系统不支持：不提供远程，被控已关闭。带着原因。
    Unavailable(String),
    /// 有权限，但现在采集不到屏幕（或者用不了键鼠）：仍然登记、仍在线，连接进来会被带着原因拒绝。
    /// 恢复后再发一次 `None`。和服务器连没连上、能不能控制别人无关。
    CaptureProblem(Option<String>),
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

/// 界面和被控端线程共享的东西。
#[derive(Debug)]
struct HostShared {
    peer_lease: Mutex<Option<host::PeerLease>>,
    view_only: bool,
    changing_permissions: AtomicBool,
    auth: Mutex<Auth>,
    kicked: AtomicBool,
    tap: Arc<Tap>,
}

/// 被控端线程的句柄。丢弃时停止。
#[derive(Debug)]
pub struct HostHandle {
    events: Receiver<HostEvent>,
    stop: watch::Sender<bool>,
    shared: Arc<HostShared>,
}

impl HostHandle {
    pub(super) fn peer_lease(&self, lease: Option<host::PeerLease>) {
        *self
            .shared
            .peer_lease
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = lease;
    }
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
        *self
            .shared
            .auth
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = auth;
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
    start_host_with(config, Auth::Password(password.into()), view_only, repaint)
}

pub(super) fn start_host_with(
    config: HostConfig,
    auth: Auth,
    view_only: bool,
    repaint: Repaint,
) -> HostHandle {
    let (tx, events) = mpsc::channel();
    let (stop, stop_rx) = watch::channel(false);
    let shared = Arc::new(HostShared {
        peer_lease: Mutex::default(),
        view_only,
        changing_permissions: AtomicBool::new(false),
        auth: Mutex::new(auth),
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
    shared: Arc<HostShared>,
    announce: Option<Emitter<HostEvent>>,
}

impl ScreenSource for Watched {
    fn picture_epoch(&self) -> Option<u64> {
        if self.shared.kicked.load(Ordering::Relaxed) {
            return None;
        }
        self.inner.picture_epoch()
    }

    fn capture_generation(&self) -> u64 {
        self.inner.capture_generation()
    }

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
        self.inner.stats_line()
    }

    fn on_operation(&mut self, seq: u32) {
        self.inner.on_operation(seq);
    }

    fn on_interaction(&self) {
        self.inner.on_interaction();
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.inner.on_new_frame(wake);
    }
}

/// 采集不到屏幕时隔多久再试一次。
const CAPTURE_RECHECK: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(30)
};

/// 隔一阵重新检查，能采集了就告诉界面。检查会等系统好几秒，放在单独的线程里，关闭被控时不等它。
async fn until_capture_works(data_dir: PathBuf, view_only: bool, ev: Emitter<HostEvent>) {
    loop {
        tokio::time::sleep(CAPTURE_RECHECK).await;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let dir = data_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("peerdesk-recheck".into())
            .spawn(move || {
                let _ = tx.send(check_local_in(&dir, view_only).is_ok());
            });
        if spawned.is_ok() && matches!(rx.await, Ok(true)) {
            peerdesk_net::note!(info, "被控：屏幕采集恢复，可以被控制了");
            ev.send(HostEvent::CaptureProblem(None));
            return;
        }
    }
}

async fn host_main(
    config: HostConfig,
    shared: Arc<HostShared>,
    mut stop: watch::Receiver<bool>,
    ev: Emitter<HostEvent>,
) -> Result<(), NetError> {
    // 没有权限就不提供远程：仅观看时只检查屏幕，控制模式另检查键鼠，再开始监听。
    // 有权限却采集不到（老 Mac 上系统的录屏服务没回应、正在锁屏）时照常登记：原来在这里就退出，
    // 设备从不登记，界面一直显示“未连接”，同账号的别的设备也看不到它，原因谁也不知道。
    let problem = match check_local_in(&config.data_dir, shared.view_only) {
        Ok(()) => None,
        Err(LocalProblem::Denied(why)) => {
            peerdesk_net::note!(warn, "被控：不能开启：{why}");
            peerdesk_net::connlog::set_hosting(Err(why.clone()));
            ev.send(HostEvent::Unavailable(why));
            return Ok(());
        }
        Err(LocalProblem::Failing(why)) => Some(why),
    };
    let mut recheck = tokio::task::JoinSet::new();
    let policy = Policy::recommended();
    let identity = Identity::load_or_create(&config.data_dir)?;
    let (nodes, ipv6) = bind_nodes(config.port, &identity, &policy)?;
    let mut port = config.port;
    for node in &nodes {
        port = node.local_addr()?.port();
    }
    ev.send(HostEvent::Listening { port, ipv6 });
    let _hosting = peerdesk_net::connlog::hosting();
    if let Some(why) = problem {
        peerdesk_net::note!(warn, "被控：照常登记，但现在不能被控制：{why}");
        ev.send(HostEvent::CaptureProblem(Some(why)));
        recheck.spawn(until_capture_works(
            config.data_dir.clone(),
            shared.view_only,
            ev.clone(),
        ));
    }

    if let Some(server) = config.server {
        // 与服务器同一地址族的端点优先（Windows 上 IPv6 套接字不收 IPv4）。
        let same_family = nodes.iter().find(|n| {
            n.local_addr()
                .is_ok_and(|a| a.is_ipv6() == server.addr.prefers_ipv6())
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

/// 被换掉的旧连接最多等多久放开屏幕：等不到也照样开新的（旧连接已经关了，只是还没收尾）。
const RELEASE_WAIT: Duration = Duration::from_secs(3);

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
        let auth = self
            .shared
            .auth
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut opts = HostOptions {
            peer_lease: self
                .shared
                .peer_lease
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            record: crate::diag_record::setup(&self.data_dir),
            on_picture: Some(crate::sessionlog::quality::picture_hook(
                self.data_dir.clone(),
            )),
            limiter: Arc::clone(&self.limiter),
            view_only: self.shared.view_only,
            name: crate::local::device_name(),
            ..HostOptions::new(
                session(self.identity, self.policy, auth),
                self.fps,
                self.data_dir.join("received"),
            )
        };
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
            let (link_id, started) = (peerdesk_net::connlog::link_id(&link), Instant::now());
            let served = serve_one(link, opts, &ctx).await;
            // 没开成的在认证那一行里已经写了原因
            if let Served::Done(result) = &served {
                peerdesk_net::connlog::host_end(&link_id, started.elapsed(), result.as_deref());
            }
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
async fn serve_one(link: Arc<peerdesk_net::Link>, opts: HostOptions, ctx: &Ctx) -> Served {
    let open = |purpose: Purpose, _: Option<bool>| async move {
        // 同一个控制端在同一位置上的旧连接（换了通道）：关掉它，等它放开屏幕再开新的
        for mut done in take_over(&ctx.table, ctx.id, Slot::of(purpose)) {
            let _ = tokio::time::timeout(RELEASE_WAIT, done.wait_for(|d| *d)).await;
        }
        if !purpose.picture() {
            return Ok(None);
        }
        session_devices(
            &ctx.data_dir,
            Arc::clone(&ctx.shared.tap),
            ctx.shared.view_only,
        )
        .map(Some)
    };
    let admitted = match host::admit_with_latency(link, opts, open).await {
        Ok(admitted) => admitted,
        Err(e) => return Served::Done(Err(e)),
    };
    match admitted {
        host::Admission::Refused(why) => Served::Refused(why),
        host::Admission::Accepted(accepted, Some((screen, input))) => {
            let source = Watched {
                inner: screen,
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
        host::Admission::Accepted(accepted, None) => {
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

#[derive(Debug)]
struct QueuedPicture {
    picture: Picture,
    deadline: Option<Instant>,
    frame_id: u32,
    queued: Instant,
}

/// 最新一帧画面，界面取走后清空。存解码器给的格式（NV12 或 RGB），界面在显卡上转颜色。
#[derive(Debug, Default)]
pub struct FrameSlot {
    host_view_only: AtomicBool,
    image: Mutex<Option<QueuedPicture>>,
    pulls: Mutex<startup::Pulls>,
    frames: AtomicU64,
    size: AtomicU32,
}

impl FrameSlot {
    /// 到期前只保留最新候选；没有后续帧时，窗口按返回的时长自行唤醒。
    pub(super) fn display(&self, now: Instant) -> Result<Option<Picture>, Duration> {
        let mut image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(deadline) = image.as_ref().and_then(|p| p.deadline) {
            if let Some(wait) = startup::remaining(deadline, now) {
                return Err(wait);
            }
        }
        let Some(frame) = image.take() else {
            return Ok(None);
        };
        let timeout = frame.deadline.is_some();
        if timeout {
            self.frames.fetch_add(1, Ordering::Relaxed);
        }
        drop(image);
        let line = self
            .pulls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(frame.frame_id, frame.queued, now, timeout);
        if let Some(line) = line {
            log::info!("{line}");
        }
        Ok(Some(frame.picture))
    }

    fn flush_pulls(&self) {
        let line = self
            .pulls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_line();
        if let Some(line) = line {
            log::info!("{line}");
        }
    }

    /// 取走最新的解码输出（包括未放行的候选），窗口显示用 display。
    pub fn take(&self) -> Option<Picture> {
        self.image
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .map(|frame| frame.picture)
    }

    /// 自动切路时废弃旧连接未展示的候选。已经放行的窗口无需再等。
    fn begin_stream(&self) -> bool {
        let mut image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        if image.as_ref().is_some_and(|frame| frame.deadline.is_some()) {
            let stale = image.take();
            drop(image);
            drop(stale);
            return true;
        }
        self.frames() == 0
    }

    /// 已放行的画面数，未达首屏条件且被替代的候选不计入。
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    /// 最近一帧的尺寸。
    pub fn size(&self) -> [u16; 2] {
        let [w0, w1, h0, h1] = self.size.load(Ordering::Relaxed).to_be_bytes();
        [u16::from_be_bytes([w0, w1]), u16::from_be_bytes([h0, h1])]
    }

    #[cfg(test)]
    fn put(&self, frame_id: u32, picture: Picture, deadline: Option<Instant>) -> bool {
        self.put_and_wake(frame_id, picture, deadline, || {})
    }

    /// 相同截止时间的候选复用第一次设置的窗口定时器。
    fn put_and_wake(
        &self,
        frame_id: u32,
        picture: Picture,
        deadline: Option<Instant>,
        repaint: impl FnOnce(),
    ) -> bool {
        let (w, h) = picture.size();
        let [w0, w1] = w.to_be_bytes();
        let [h0, h1] = h.to_be_bytes();
        self.size
            .store(u32::from_be_bytes([w0, w1, h0, h1]), Ordering::Relaxed);
        let mut image = self.image.lock().unwrap_or_else(PoisonError::into_inner);
        let wake = deadline.is_none()
            || image
                .as_ref()
                .is_none_or(|frame| frame.deadline != deadline);
        let previous = image.replace(QueuedPicture {
            frame_id,
            picture,
            deadline,
            queued: Instant::now(),
        });
        if deadline.is_none() {
            self.frames.fetch_add(1, Ordering::Relaxed);
        }
        // 锁里只交换句柄。释放旧画面的最后一个引用时可能归还系统解码表面，
        // 不能让正在取新画面的显示线程也等这一步。
        drop(image);
        // 先通知窗口，新画面可以和旧解码表面的归还并行。
        if wake {
            repaint();
        }
        drop(previous);
        wake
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
    deadline: Instant,
    mode: ViewMode,
    slot: Arc<FrameSlot>,
    repaint: Repaint,
    /// 声音开关（助手里切换，默认关）；重连后的新会话也看同一个开关。
    sound: watch::Receiver<bool>,
    /// 显示画面的区域（像素，0×0 表示不限）：被控端按这个大小编码；重连后的新会话也看它。
    view: watch::Receiver<(u16, u16)>,
    /// 当前连接（对方支持文件管理时有），文件管理在上面开浏览流；重连后换成新连接。
    files: FilesLink,
}

/// 文件管理用的当前连接。
type FilesLink = Arc<Mutex<Option<Arc<peerdesk_net::Link>>>>;

impl ScreenSink for GuiSink {
    fn latency_trial(&mut self, id: u32, host_accepted: bool) {
        self.mode.established(id, host_accepted);
    }

    fn host_view_only(&mut self, restricted: bool) {
        self.slot
            .host_view_only
            .store(restricted, Ordering::Release);
        (self.repaint)();
    }

    fn startup_probe(&self, sharp_start: bool) -> Option<controller::StartupProbe> {
        let deadline = self.deadline;
        self.slot.flush_pulls();
        if !self.slot.begin_stream() || Instant::now() >= deadline {
            return None;
        }
        if sharp_start {
            log::info!("startup_probe=0（清晰起步决定首幅什么时候显示）");
            return None;
        }
        let mut reader = peerdesk_media::slice_qp::SliceQp::new();
        let mut quality = startup::Quality::default();
        let mut first = true;
        Some(Box::new(move |job| {
            let now = Instant::now();
            let expired = now >= deadline;
            let tile = job.header.codec == peerdesk_core::video::Codec::Tile;
            let size = (job.header.width, job.header.height);
            let qp = if expired || tile {
                None
            } else {
                reader.frame(&job.data).qp
            };
            let ready = expired || tile || quality.clear(size, qp);
            if first || ready {
                let elapsed = now
                    .saturating_duration_since(deadline - startup::LIMIT)
                    .as_millis();
                log::info!("startup_probe frame={} elapsed_ms={elapsed} size={}x{} qp={qp:?} expired={expired} ready={ready}", job.frame_id, size.0, size.1);
                first = false;
            }
            ready
        }))
    }

    fn deliver(&mut self, frame_id: u32, ready: bool, picture: &Picture) {
        // 只复制引用，过渡候选复用同一个唤醒定时器。
        self.slot.put_and_wake(
            frame_id,
            picture.clone(),
            (!ready).then_some(self.deadline),
            || (self.repaint)(),
        );
    }

    fn preview(&mut self, picture: &Picture) {
        self.deliver(0, false, picture);
    }

    fn present(&mut self, picture: &Picture) {
        self.deliver(0, true, picture);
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
    mode: ViewMode,
    events: Receiver<ViewEvent>,
    input: tokio::sync::mpsc::Sender<InputEvent>,
    stop: watch::Sender<bool>,
    slot: Arc<FrameSlot>,
    sound: watch::Sender<bool>,
    view: watch::Sender<(u16, u16)>,
    files: FilesLink,
    meter: Arc<VisitMeter>,
    switch: Arc<PathSwitch>,
    ask: Arc<AskSlot>,
    relay: RelayPolicy,
}

impl ViewHandle {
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

    pub(super) fn trial_status(&self) -> Option<(bool, bool, peerdesk_media::DirectState)> {
        self.mode.trial_status()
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
            let _ = self.input.try_send(InputEvent::ReleaseAll);
        });
    }

    /// 发一个输入事件。仅观看、队列已满或会话已结束时返回 `false`。
    pub fn send(&self, event: InputEvent) -> bool {
        !self.host_view_only()
            && self.mode.can_send(self.input.capacity())
            && self.input.try_send(event).is_ok()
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
        Login::default(),
    )
}

/// 这次连接的凭证什么时候拿到、过期了到哪去换。填的密码不会过期，不用换。
#[derive(Clone)]
pub(super) struct Login {
    pub issued: Instant,
    pub renewer: Option<Renewer>,
}

impl Default for Login {
    fn default() -> Self {
        Self {
            issued: Instant::now(),
            renewer: None,
        }
    }
}

/// 向账号服务器再要一张同账号连接的票据（见 [`viewer::ViewEnv::renew`]）。
#[derive(Clone)]
pub(super) struct Renewer(pub Arc<dyn Fn() -> viewer::Renewal + Send + Sync>);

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
    login: Login,
) -> ViewHandle {
    let (tx, events) = mpsc::channel();
    let (stop, stop_rx) = watch::channel(false);
    let (input, input_rx) = tokio::sync::mpsc::channel(1024);
    let slot = Arc::new(FrameSlot::default());
    let auth = if password.is_empty() {
        Auth::Open
    } else {
        Auth::Password(password.to_owned())
    };
    let emitter = Emitter { tx, repaint };
    let (sound, sound_rx) = watch::channel(false);
    let (view, view_rx) = watch::channel((0, 0));
    let files = FilesLink::default();
    let meter = Arc::new(VisitMeter::new());
    let switch = Arc::new(PathSwitch::new());
    let ask = Arc::new(AskSlot::default());
    let (target, consent) =
        super::relay::plan(relay, target, ask.asker(Arc::clone(&emitter.repaint)));
    let options = VisitOptions {
        consent,
        meter: Arc::clone(&meter),
        switch: Arc::clone(&switch),
        issued: login.issued,
    };
    let sink = GuiSink {
        deadline: Instant::now() + startup::LIMIT,
        mode: mode.clone(),
        slot: Arc::clone(&slot),
        repaint: Arc::clone(&emitter.repaint),
        sound: sound_rx,
        view: view_rx,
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
        login.renewer,
    );
    spawn("peerdesk-view", emitter, task, ViewEvent::Ended);
    ViewHandle {
        mode,
        events,
        input,
        stop,
        slot,
        sound,
        view,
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
    let server = super::settings::ServerSettings::try_load(data_dir)
        .ok()
        .and_then(|s| s.server(&super::i18n::ZH).ok());
    crate::sessionlog::upload_in_background(data_dir, server, role, start);
}

#[allow(clippy::too_many_arguments)]
async fn view_main(
    purpose: Purpose,
    target: Target,
    auth: Auth,
    data_dir: PathBuf,
    sink: GuiSink,
    input: tokio::sync::mpsc::Receiver<InputEvent>,
    mut stop: watch::Receiver<bool>,
    ev: Emitter<ViewEvent>,
    options: VisitOptions,
    renewer: Option<Renewer>,
) -> Result<Summary, NetError> {
    let policy = Policy::recommended();
    let identity = Identity::load_or_create(&data_dir)?;
    let bind = viewer::bind_for(&target);
    // 系统不支持 IPv6 时退回 IPv4。
    let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
    let node = Arc::new(Node::bind_first(&[bind, v4], &identity, &policy)?);
    let upload_dir = data_dir.clone();
    let slot = Arc::clone(&sink.slot);
    let env: Arc<dyn ViewEnv> = Arc::new(GuiEnv {
        lag: Mutex::default(),
        purpose,
        sink,
        ev,
        data_dir,
        renewer,
    });
    let started = Instant::now();
    let started_at = std::time::SystemTime::now();
    let meter = Arc::clone(&options.meter);
    let finished = tokio::select! {
        () = stopped(&mut stop) => None,
        r = viewer::drive_with(&node, &identity, &policy, target, auth, env, input, options) => Some(r),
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
    slot.flush_pulls();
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
    lag: Mutex<crate::sessionlog::quality::Detector>,
    purpose: Purpose,
    sink: GuiSink,
    ev: Emitter<ViewEvent>,
    data_dir: PathBuf,
    renewer: Option<Renewer>,
}

impl ViewEnv for GuiEnv {
    fn renew(&self) -> Option<viewer::Renewal> {
        self.renewer.as_ref().map(|renewer| (renewer.0)())
    }

    fn decoder(&self) -> Option<controller::DecoderFactory> {
        let mode = self.sink.mode.clone();
        Some(controller::DecoderFactory(Arc::new(move || {
            Ok(Box::new(
                peerdesk_media::AutoH264Decoder::for_display_with_direct(
                    mode.direct(),
                    mode.new_direct_status(),
                )?,
            ))
        })))
    }

    fn purpose(&self) -> Purpose {
        self.purpose
    }

    fn event(&self, event: viewer::ViewEvent) {
        if let viewer::ViewEvent::Connected { route, rtts, .. } = &event {
            let elapsed = Instant::now()
                .saturating_duration_since(self.sink.deadline - startup::LIMIT)
                .as_millis();
            log::info!(
                "visit_path elapsed_ms={elapsed} route={route:?} direct_us={:?} relay_us={:?}",
                rtts.direct_us,
                rtts.relay_us
            );
        }
        if let viewer::ViewEvent::Quality(q) = &event {
            self.sink.mode.report_direct(&q.decoder);
        }
        crate::sessionlog::quality::observe_view(&self.lag, &self.data_dir, &event);
        self.ev.send(ViewEvent::from(event));
    }

    fn sink(&self) -> Box<dyn ScreenSink> {
        Box::new(self.sink.clone())
    }

    fn session(&self, identity: &Identity, policy: &Policy, auth: Auth) -> SessionConfig {
        let mut config = session(identity, policy, auth);
        if let Some(enabled) = self.sink.mode.trial().filter(|_| self.purpose.picture()) {
            config.caps = config.caps.with_latency_trial(enabled);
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
    /// 走正常放行路径。只有完成首屏的夹具才允许使用远端操作。
    pub(super) fn offline_picture(&self) {
        self.slot
            .put(0, Picture::Rgb(Arc::new(Screen::new(320, 192, 0))), None);
    }

    pub(super) fn offline_restrict_control(&self) {
        self.slot.host_view_only.store(true, Ordering::Release);
    }

    pub(super) fn offline_input(&mut self) -> tokio::sync::mpsc::Receiver<InputEvent> {
        let (input, events) = tokio::sync::mpsc::channel(256);
        self.input = input;
        events
    }

    pub(super) fn offline_sound(&self) -> watch::Receiver<bool> {
        self.sound.subscribe()
    }

    /// Render the real viewer in UI tests with no socket, clipboard or OS input handler.
    pub(super) fn offline_ui() -> Self {
        Self {
            mode: ViewMode::default(),
            events: mpsc::channel().1,
            input: tokio::sync::mpsc::channel(1).0,
            stop: watch::channel(false).0,
            slot: Arc::new(FrameSlot::default()),
            sound: watch::channel(false).0,
            view: watch::channel((0, 0)).0,
            files: FilesLink::default(),
            meter: Arc::new(VisitMeter::new()),
            switch: Arc::new(PathSwitch::new()),
            ask: Arc::new(AskSlot::default()),
            relay: RelayPolicy::Ask,
        }
    }
}
