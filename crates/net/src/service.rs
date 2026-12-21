//! 服务器一侧的信令服务和中继服务。

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::billing::{AccountId, PUBLIC_ACCOUNT};
use peerdesk_core::paths::Candidate;
use peerdesk_core::relay::{
    unwrap, FreePolicy, Record, Relay, SessionId, Ticket, Usage, TICKET_LEN, TICKET_MAGIC,
};
use peerdesk_core::signal::{
    format_code, parse_observe, Caller, DeviceId, MediaTicket, Nat, RegisterCheck, Registry,
    RelayGrant, RelayTarget, SignalMsg, FEATURE_WATCH,
};
use peerdesk_core::Time;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::identity::to_hex;
use crate::stream::{read_kind, read_signal, write_signal, StreamKind};
use crate::{Link, NetError, Node};

#[cfg(feature = "rtc-sim")]
pub mod sim;
mod stun;

/// 中继会话空闲多久后作废（微秒）。
const RELAY_IDLE_US: u64 = 30_000_000;
/// 同时存在的中继会话数上限。
const RELAY_MAX_SESSIONS: usize = 10_000;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 中继服务：一个 UDP 端口，转发并计量。
pub struct RelayService {
    addr: SocketAddr,
    relay: Arc<Mutex<Relay>>,
    records: Arc<Mutex<Vec<Record>>>,
    /// NAT 探测的记录。
    probes: Arc<Mutex<Probes>>,
    /// 验证中继票据的密钥（集群共享）。
    key: Vec<u8>,
    started: Instant,
    task: JoinHandle<()>,
}

impl std::fmt::Debug for RelayService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayService")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

/// 中继的设置。
#[derive(Clone)]
pub struct RelayOptions {
    /// 签发和验证中继票据的密钥。集群里所有节点相同，信令节点签的票据其他节点才认。
    pub key: Vec<u8>,
    /// 免费通道的额度。
    pub free: FreePolicy,
    /// 记账间隔。
    pub bill_every: Duration,
}

impl std::fmt::Debug for RelayOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayOptions")
            .field("free", &self.free)
            .field("bill_every", &self.bill_every)
            .finish_non_exhaustive()
    }
}

impl RelayOptions {
    /// 单机用：随机密钥，免费通道不限额。
    #[must_use]
    pub fn local() -> Self {
        let mut key = vec![0u8; 32];
        {
            use ring::rand::SecureRandom;
            // 失败时不得使用可预测的密钥。start_with 会拒绝启动。
            if ring::rand::SystemRandom::new().fill(&mut key).is_err() {
                key.clear();
            }
        }
        Self {
            key,
            free: FreePolicy::UNLIMITED,
            bill_every: BILL_EVERY,
        }
    }
}

/// 多久记一次账（崩溃最多丢这么久的用量）。
pub const BILL_EVERY: Duration = Duration::from_secs(10);

/// 现在的 Unix 毫秒。
pub(crate) fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 处理中继端口收到的一个包，返回要转给谁。带票据的包（转发器的登记和保活）：
/// 会话还没开就凭票据开通，然后只登记发送方的地址，不转发、不计费。
fn handle(
    relay: &mut Relay,
    key: &[u8],
    now: Time,
    from: SocketAddr,
    packet: &[u8],
    unix_ms: impl FnOnce() -> u64,
) -> Option<SocketAddr> {
    let ticket = unwrap(packet).filter(|(_, _, payload)| payload.starts_with(TICKET_MAGIC));
    let Some((session, _, payload)) = ticket else {
        return relay.on_packet(now, from, packet);
    };
    if !relay.knows(&session) {
        let valid = Ticket::open(key, payload, unix_ms()).filter(|t| t.session == session)?;
        if !relay.admit(now, &valid) {
            return None;
        }
    }
    relay.touch(now, from, packet);
    None
}

/// NAT 探测的记录：每台设备最近一次的探测地址（控制端判 NAT 用），和正在判 NAT 的登记（被控端用）。
#[derive(Debug, Default)]
struct Probes {
    /// 仅普通牵线授予的 WebRTC Binding 权限。UDP 探测记录不能授权。
    bindings: stun::Bindings,
    /// 每台设备最近一次在探测端口上被看到的地址。
    last: BTreeMap<DeviceId, SocketAddr>,
    /// 正在判的登记：（设备，登记连接）→ 收到的探测包。
    checks: BTreeMap<(DeviceId, u64), RegisterCheck>,
}

impl Probes {
    /// 记下一个探测包：更新最近一次的地址，也记进这台设备正在判的登记。表满了就清空重来
    /// （只影响打洞方法的选择，下次探测又会补上）。
    fn note(&mut self, device: DeviceId, from: SocketAddr, max: usize) {
        if self.last.len() >= max {
            self.last.clear();
        }
        self.last.insert(device, from);
        for (_, check) in self.checks.range_mut((device, 0)..=(device, u64::MAX)) {
            check.note(from);
        }
    }

    /// 开始判一次登记；正在判的太多（不会发生，除非有人刷登记）时不判，返回 `false`。
    fn expect(&mut self, device: DeviceId, conn: u64, addr: SocketAddr, max: usize) -> bool {
        if self.checks.len() >= max {
            return false;
        }
        self.checks.insert((device, conn), RegisterCheck::new(addr));
        true
    }
}

/// 等控制端探测包的步数和每步时长（最多 200 毫秒）。
const PROBE_WAIT_STEPS: u32 = 20;
const PROBE_WAIT_STEP: Duration = Duration::from_millis(10);
/// 最多记住这么多台设备的探测结果；满了就清空重来（只影响打洞方法的选择）。
const MAX_OBSERVED: usize = 100_000;
/// 同时在判 NAT 的登记最多这么多。
const MAX_CHECKS: usize = 10_000;
/// 登记后最多等多久被控端口的探测包（步数，每步 [`PROBE_WAIT_STEP`]，共 1 秒）。
/// 收到和登记地址相同的包就提前结束；难打洞的设备要等满，防止它控制端端口的包先到、被误判。
const JUDGE_STEPS: u32 = 100;

impl RelayService {
    /// 在 `bind` 上启动（单机：随机票据密钥，免费通道不限额）。`advertise` 是告诉客户端的地址
    /// （服务器在 NAT 或负载均衡后面时与 `bind` 不同）。
    pub async fn start(bind: SocketAddr, advertise: Option<SocketAddr>) -> Result<Self, NetError> {
        Self::start_with(bind, advertise, RelayOptions::local()).await
    }

    /// 同 [`RelayService::start`]，指定票据密钥和免费额度。
    pub async fn start_with(
        bind: SocketAddr,
        advertise: Option<SocketAddr>,
        options: RelayOptions,
    ) -> Result<Self, NetError> {
        if options.key.iter().all(|&byte| byte == 0) {
            return Err(NetError::Protocol("未提供有效的中继票据密钥"));
        }
        let io = |e: std::io::Error| NetError::Io(format!("启动中继失败：{e}"));
        let socket = UdpSocket::bind(bind).await.map_err(io)?;
        let addr = advertise.unwrap_or(socket.local_addr().map_err(io)?);
        let relay = Arc::new(Mutex::new(
            Relay::new(RELAY_IDLE_US, RELAY_MAX_SESSIONS).with_free_policy(options.free),
        ));
        let records = Arc::new(Mutex::new(Vec::new()));
        let started = Instant::now();
        let probes = Arc::new(Mutex::new(Probes::default()));
        let (relay2, records2, probes2, key) = (
            Arc::clone(&relay),
            Arc::clone(&records),
            Arc::clone(&probes),
            options.key.clone(),
        );
        let task = tokio::spawn(async move {
            let now = || Time(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
            let mut sweep = tokio::time::interval(Duration::from_secs(1));
            let mut bill = tokio::time::interval(options.bill_every);
            let mut buf = vec![0u8; 2048];
            loop {
                tokio::select! {
                    _ = sweep.tick() => {
                        let ended = lock(&relay2).expire(now());
                        lock(&records2).extend(ended);
                        lock(&probes2).bindings.expire(now());
                    }
                    _ = bill.tick() => {
                        let deltas = lock(&relay2).bill();
                        lock(&records2).extend(deltas);
                    }
                    received = socket.recv_from(&mut buf) => {
                        let Ok((len, from)) = received else { continue };
                        let packet = buf.get(..len).unwrap_or_default();
                        if let Some(device) = parse_observe(packet) {
                            // 和信令连接的地址（`Link::remote_addr`，已去掉 IPv4 映射）同一种写法才比得上：
                            // 中继绑在双栈端口上时，IPv4 来的包是 ::ffff:a.b.c.d
                            let from = crate::sidechannel::canonical(from);
                            lock(&probes2).note(device, from, MAX_OBSERVED);
                            continue;
                        }
                        if let Some(transaction) = stun::transaction(packet) {
                            // 已登记的中继会话优先，不能把它的数据当作无票据 Binding。
                            let known = unwrap(packet).is_some_and(|(id, _, _)| lock(&relay2).knows(&id));
                            if !known {
                                let reply = lock(&probes2).bindings.reply(now(), from, transaction);
                                if let Some(bytes) = reply {
                                    let _ = socket.send_to(&bytes, from).await;
                                }
                                continue;
                            }
                        }
                        let (to, notices) = {
                            let mut relay = lock(&relay2);
                            (handle(&mut relay, &key, now(), from, packet, wall_ms), relay.take_notices())
                        };
                        if let Some(to) = to {
                            let _ = socket.send_to(packet, to).await;
                        }
                        for (to, notice) in notices {
                            let _ = socket.send_to(&notice, to).await;
                        }
                    }
                }
            }
        });
        Ok(Self {
            addr,
            relay,
            records,
            probes,
            key: options.key,
            started,
            task,
        })
    }

    /// 签发中继票据用的密钥。
    #[must_use]
    pub fn key(&self) -> &[u8] {
        &self.key
    }

    /// 被限流的设备数（当前窗口里免费额度用完的）和启动以来停掉的免费通道数。
    #[must_use]
    pub fn limited(&self) -> (usize, u64) {
        let now = Time(u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX));
        let relay = lock(&self.relay);
        (relay.limited_now(now), relay.limited())
    }

    /// 只对普通牵线中两个经过 QUIC 验证的出口 IP 开放临时 STUN。
    fn allow_binding(&self, msg: &SignalMsg) {
        let SignalMsg::Peer { addr, you, .. } = msg else {
            return;
        };
        let now = Time(u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX));
        let mut probes = lock(&self.probes);
        probes.bindings.allow(now, *addr);
        probes.bindings.allow(now, *you);
    }

    /// 设备 `device` 最近一次的 NAT 探测包是从哪个地址来的。
    #[must_use]
    pub fn observed(&self, device: &DeviceId) -> Option<SocketAddr> {
        lock(&self.probes).last.get(device).copied()
    }

    /// 忘掉设备 `device` 的探测结果（马上要重新探测）。
    pub fn forget(&self, device: &DeviceId) {
        let _ = lock(&self.probes).last.remove(device);
    }

    /// 开始判设备 `device` 这次登记（连接 `conn`，服务器看到的地址 `addr`）的 NAT 类型：
    /// 之后它发来的探测包都记下来。要在回复登记之前调用，否则探测包可能先到。
    fn expect(&self, device: DeviceId, conn: u64, addr: SocketAddr) -> bool {
        lock(&self.probes).expect(device, conn, addr, MAX_CHECKS)
    }

    /// 到目前为止能不能下结论（收到了和登记地址相同的探测包）。
    fn settled(&self, device: DeviceId, conn: u64) -> bool {
        lock(&self.probes)
            .checks
            .get(&(device, conn))
            .is_some_and(RegisterCheck::settled)
    }

    /// 结束判这次登记，返回收到的探测包的情况。
    fn finish(&self, device: DeviceId, conn: u64) -> Option<RegisterCheck> {
        lock(&self.probes).checks.remove(&(device, conn))
    }

    /// 客户端应当使用的中继地址。
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 某个进行中的会话的用量。
    #[must_use]
    pub fn usage(&self, session: &SessionId) -> Option<Usage> {
        lock(&self.relay).usage(session)
    }

    /// 启动以来转发的总量、当前会话数、丢弃的包数。
    #[must_use]
    pub fn totals(&self) -> (Usage, usize, u64) {
        let relay = lock(&self.relay);
        (relay.total(), relay.sessions(), relay.dropped())
    }

    /// 取走已结束会话的账单记录。
    #[must_use]
    pub fn take_records(&self) -> Vec<Record> {
        std::mem::take(&mut *lock(&self.records))
    }
}

impl Drop for RelayService {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct SignalState {
    registry: Mutex<Registry>,
    /// 每条已登记连接的发件箱。
    outboxes: Mutex<BTreeMap<u64, mpsc::Sender<SignalMsg>>>,
    relay: Option<Arc<RelayService>>,
    /// 中继放在哪、集群里有哪些节点。
    directory: Arc<dyn Directory>,
    next_conn: AtomicU64,
    /// 设备码簿的存盘位置；`None` 表示只在内存里（测试用）。
    codes: Option<PathBuf>,
    /// 每台设备上一次传崩溃报告的时间（限频）。
    crash_seen: Mutex<BTreeMap<[u8; 32], Instant>>,
    /// 更新目录（服务器配置了才有，见 [`SignalService::serve_updates`]）。
    updates: Mutex<Option<Arc<crate::updates::UpdateStore>>>,
    /// 每台设备上一次传会话日志的时间（限频）。
    log_seen: Mutex<BTreeMap<[u8; 32], Instant>>,
    /// Independent quota bucket for anonymous quality diagnostics.
    quality_seen: Mutex<BTreeMap<[u8; 32], Instant>>,
}

/// 同一条连接上，两次订阅在线状态至少隔这么久；更频繁的订阅被忽略（不回应）。
/// 正常的客户端只在设备列表变了时才重发订阅，一秒一次绰绰有余；这个限制防的是拿订阅反复探测。
pub const WATCH_INTERVAL: Duration = Duration::from_secs(1);
/// 订阅者的发件箱容量。在线状态的推送只在状态变化时才有，攒到这么多还没发出去说明对方根本不读，
/// 之后的推送直接丢（`try_send`），不能让一个读得慢的订阅者拖住别的设备的登记。
const WATCH_OUTBOX: usize = 1024;
/// 同一台设备两次崩溃报告至少隔这么久。
const CRASH_INTERVAL: Duration = Duration::from_secs(60);
/// 服务器最多保存这么多份崩溃报告（每份不超过 260 KB，总共约 500 MB）。
const MAX_CRASH_FILES: usize = 2000;

/// 收一份崩溃报告，存到设备码簿旁边的 `crashes/` 里。没有数据目录（测试）时只记日志。
async fn serve_crash(
    state: &SignalState,
    link: &Link,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) -> Result<(), NetError> {
    let device = *link.peer_fingerprint();
    let now = Instant::now();
    {
        let mut seen = lock(&state.crash_seen);
        if seen
            .get(&device)
            .is_some_and(|t| now.duration_since(*t) < CRASH_INTERVAL)
        {
            return Err(NetError::Protocol("崩溃报告太频繁"));
        }
        let _ = seen.insert(device, now);
    }
    let report = crate::stream::read_crash(&mut recv).await?;
    crate::note!(warn, "收到崩溃报告（日志 {} 字节）", report.log.len());
    if let Some(dir) = state
        .codes
        .as_ref()
        .and_then(|p| p.parent())
        .map(|d| d.join("crashes"))
    {
        let count = std::fs::read_dir(&dir).map_or(0, Iterator::count);
        if count >= MAX_CRASH_FILES {
            return Err(NetError::Protocol("崩溃报告已存满"));
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = dir.join(peerdesk_core::crash::file_name(secs, &device));
        let mut text = format!("{}\n\n", report.summary).into_bytes();
        text.extend_from_slice(&report.log);
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|e| NetError::Io(format!("保存崩溃报告 {}：{e}", path.display())))?;
    }
    send.write_all(&[1])
        .await
        .map_err(|e| NetError::Closed(e.to_string()))?;
    let _ = send.finish();
    // 等确认送到再返回：返回后连接随之关闭，没送到的确认会被丢掉
    let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
    Ok(())
}

/// 同一台设备两次会话日志上传至少隔这么久（一次会话通常远比这长；防的是写满磁盘和刷接口）。
const LOG_INTERVAL: Duration = Duration::from_secs(30);
/// 限频表最多记这么多台设备，超了先清掉已经过期的。
const LOG_SEEN_MAX: usize = 4096;

/// 决定收不收这次会话日志上传，返回状态字节（见 [`peerdesk_core::sessionlog`]）；收的话记下这次的时间。
fn admit_log(
    seen: &Mutex<BTreeMap<[u8; 32], Instant>>,
    device: &[u8; 32],
    now: Instant,
    root: Option<&std::path::Path>,
    limits: crate::logstore::Limits,
) -> u8 {
    use peerdesk_core::sessionlog::{STATUS_DISABLED, STATUS_FULL, STATUS_OK, STATUS_TOO_OFTEN};
    let Some(root) = root else {
        return STATUS_DISABLED;
    };
    let mut seen = lock(seen);
    if seen
        .get(device)
        .is_some_and(|t| now.duration_since(*t) < LOG_INTERVAL)
    {
        return STATUS_TOO_OFTEN;
    }
    if crate::logstore::total_bytes(root) > limits.max_bytes {
        return STATUS_FULL;
    }
    if seen.len() >= LOG_SEEN_MAX {
        seen.retain(|_, t| now.duration_since(*t) < LOG_INTERVAL);
    }
    let _ = seen.insert(*device, now);
    STATUS_OK
}

/// 收一份会话日志：先回状态，收下就存到 `logs/<日期>/` 里、清理旧的，再回存下的编号。
async fn serve_session_log(
    quality: bool,
    state: &SignalState,
    link: &Link,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) -> Result<(), NetError> {
    use peerdesk_core::sessionlog::{status_text, STATUS_OK};
    let device = *link.peer_fingerprint();
    let short: String = if quality {
        "quality".to_owned()
    } else {
        to_hex(&device).chars().take(16).collect()
    };
    let root = state
        .codes
        .as_ref()
        .and_then(|p| p.parent())
        .map(|d| d.join("logs"));
    let limits = crate::logstore::Limits::default();
    let status = admit_log(
        if quality {
            &state.quality_seen
        } else {
            &state.log_seen
        },
        &device,
        Instant::now(),
        root.as_deref(),
        limits,
    );
    crate::stream::write_status(&mut send, status).await?;
    let (Some(root), STATUS_OK) = (root, status) else {
        crate::note!(
            warn,
            "拒绝会话日志上传：设备 {short}：{}",
            status_text(status)
        );
        let _ = send.finish();
        let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
        return Ok(());
    };
    let upload = if quality {
        let mut u = crate::stream::read_quality_log(&mut recv).await?;
        // 只保留两种固定标签，用服务端生成的编号，不把客户端提供的文件名或设备指纹落盘。
        let tag = if u.id.starts_with("blur-") {
            "blur"
        } else {
            "lag"
        };
        let nonce = crate::recorder::new_visit_id().map_err(|e| NetError::Io(e.to_string()))?;
        u.id = format!("{tag}-{:032x}", u128::from_be_bytes(nonce));
        u
    } else {
        crate::stream::read_session_log(&mut recv).await?
    };
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (stored, pruned) = {
        let (dir, short) = (root.clone(), short.clone());
        tokio::task::spawn_blocking(move || {
            let stored = crate::logstore::store(&dir, &short, &upload, now_secs)?;
            let pruned = crate::logstore::prune(&dir, now_secs, limits);
            Ok::<_, std::io::Error>((stored, pruned))
        })
        .await
        .map_err(|e| NetError::Io(format!("保存会话日志的任务意外结束：{e}")))?
        .map_err(|e| NetError::Io(format!("保存会话日志 {}：{e}", root.display())))?
    };
    let paths: Vec<String> = stored
        .files
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    crate::note!(
        info,
        "收到会话日志：设备 {short}，{} 字节，保存到 {}",
        stored.bytes,
        paths.join("、")
    );
    if pruned.files > 0 {
        crate::note!(
            info,
            "清理旧的会话日志：删了 {} 个文件、{} 字节",
            pruned.files,
            pruned.bytes
        );
    }
    crate::stream::write_log_ack(&mut send, &stored.id).await?;
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(5), send.stopped()).await;
    Ok(())
}

/// 一次连接的中继安排。
#[derive(Clone, PartialEq, Eq)]
pub struct RelayPlan {
    /// 中继地址、会话号和票据；`None` 表示没有中继可用。
    pub relay: Option<(SocketAddr, SessionId, [u8; TICKET_LEN])>,
    /// 媒体占独立端口，签发时沿用控制连接的节点、会员身份和计费账户。
    pub media: Option<MediaTicket>,
    /// 给用户看的说明：走会员通道还是免费通道，或者为什么没有中继。
    pub note: String,
}

impl std::fmt::Debug for RelayPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayPlan")
            .field("addr", &self.relay.map(|(a, _, _)| a))
            .field("media", &self.media.is_some())
            .finish_non_exhaustive()
    }
}

impl RelayPlan {
    /// 统一选点后签两张票据。只有实际发送登记包时才占用中继资源。
    #[must_use]
    pub fn signed(
        addr: SocketAddr,
        key: &[u8],
        caller: &DeviceId,
        account: AccountId,
        vip: bool,
        note: String,
    ) -> Self {
        let control = issue_ticket(key, caller, account, vip, TICKET_TTL_MS);
        let media = issue_ticket(key, caller, account, vip, MEDIA_TICKET_TTL_MS);
        match (control, media) {
            (Some((id, ticket)), Some((session, media_ticket))) if id != session => Self {
                relay: Some((addr, id, ticket)),
                media: Some(MediaTicket {
                    session,
                    ticket: media_ticket,
                }),
                note,
            },
            _ => Self {
                relay: None,
                media: None,
                note: "中继票据签发失败".to_owned(),
            },
        }
    }
}

/// 信令服务向“目录”查询：这次连接的中继放在哪台节点上、集群里有哪些节点。
/// 服务端的集群实现它（按节点角色、负载、会员额度选中继）；单机部署用 [`LocalDirectory`]。
pub trait Directory: Send + Sync {
    /// 为发起连接的 `caller`（带着会员令牌 `account`，空表示免费用户）安排中继。
    fn plan_relay(&self, caller: &DeviceId, account: &str) -> RelayPlan;
    /// 集群里存活的节点：（信令地址，证书指纹，是否付费节点）。
    fn nodes(&self) -> Vec<(SocketAddr, DeviceId, bool)>;
}

/// 签一张中继票据，返回会话号和票据。票据 60 秒内有效（只用来开通道，开了以后不再检查）。
#[must_use]
pub fn sign_ticket(
    key: &[u8],
    caller: &DeviceId,
    account: AccountId,
    vip: bool,
) -> (SessionId, [u8; TICKET_LEN]) {
    // 历史调用方的接口不带错误。取随机数失败时返回无法登记的空凭据，不能签发固定的会话号。
    issue_ticket(key, caller, account, vip, TICKET_TTL_MS).unwrap_or(([0; 16], [0; TICKET_LEN]))
}

fn issue_ticket(
    key: &[u8],
    caller: &DeviceId,
    account: AccountId,
    vip: bool,
    ttl_ms: u64,
) -> Option<(SessionId, [u8; TICKET_LEN])> {
    if key.iter().all(|&byte| byte == 0) {
        return None;
    }
    let session = new_session_id().filter(|id| *id != [0; 16])?;
    let mut subject = [0u8; 8];
    for (d, s) in subject.iter_mut().zip(caller.iter()) {
        *d = *s;
    }
    let ticket = Ticket {
        session,
        account,
        vip,
        subject,
        expires_ms: wall_ms().saturating_add(ttl_ms),
    }
    .seal(key);
    let mut fixed = [0u8; TICKET_LEN];
    for (d, s) in fixed.iter_mut().zip(ticket.iter()) {
        *d = *s;
    }
    Some((session, fixed))
}

/// 票据的有效期。
const TICKET_TTL_MS: u64 = 60_000;
// 媒体须等用户确认中继（最多 60 秒）及画面授权，再开始登记。过期或换端口时整条重拨。
const MEDIA_TICKET_TTL_MS: u64 = TICKET_TTL_MS + 60_000;

/// 单机部署的目录：中继就是本机的中继；会员令牌用本机的密钥验证；集群只有自己。
pub struct LocalDirectory {
    relay: Option<Arc<RelayService>>,
    billing_key: Option<Vec<u8>>,
}

impl std::fmt::Debug for LocalDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalDirectory")
            .field("relay", &self.relay.as_ref().map(|r| r.addr()))
            .finish_non_exhaustive()
    }
}

impl LocalDirectory {
    /// 本机的中继（可以没有）和会员令牌的密钥（可以没有：那样所有人都按免费用户）。
    #[must_use]
    pub fn new(relay: Option<Arc<RelayService>>, billing_key: Option<Vec<u8>>) -> Self {
        Self { relay, billing_key }
    }
}

/// 验证会员令牌：有效时返回账户；空令牌、无效令牌返回 `None`，并说明原因（空令牌没有说明）。
#[must_use]
pub fn member(
    key: Option<&[u8]>,
    token: &str,
) -> (Option<peerdesk_core::billing::Account>, Option<String>) {
    if token.trim().is_empty() {
        return (None, None);
    }
    match key.map(|k| peerdesk_core::billing::verify(k, token)) {
        Some(Ok(account)) => (Some(account), None),
        Some(Err(_)) | None => (None, Some("会员令牌无效，按免费用户处理".into())),
    }
}

impl Directory for LocalDirectory {
    fn plan_relay(&self, caller: &DeviceId, account: &str) -> RelayPlan {
        let (member, why) = member(self.billing_key.as_deref(), account);
        let Some(relay) = &self.relay else {
            return RelayPlan {
                relay: None,
                media: None,
                note: "服务器没有提供中继".into(),
            };
        };
        let vip = member.is_some();
        let id = member.map_or(PUBLIC_ACCOUNT, |m| m.id);
        let channel = if vip { "会员通道" } else { "免费通道" };
        let note = why.map_or_else(|| channel.to_owned(), |w| format!("{channel}（{w}）"));
        RelayPlan::signed(relay.addr(), relay.key(), caller, id, vip, note)
    }

    fn nodes(&self) -> Vec<(SocketAddr, DeviceId, bool)> {
        Vec::new()
    }
}

/// 设备码的候选：由设备指纹算出（第 `k` 个候选，冲突时试下一个）。集群里每个节点对同一台设备
/// 算出同一个码，不用互相协调；只有极少见的哈希冲突时，不同节点上的码才可能不同。
fn code_candidate(device: &DeviceId, k: u32) -> u32 {
    let mut input = device.to_vec();
    input.extend_from_slice(&k.to_be_bytes());
    let digest = ring::digest::digest(&ring::digest::SHA256, &input);
    let mut b = [0u8; 4];
    for (d, s) in b.iter_mut().zip(digest.as_ref()) {
        *d = *s;
    }
    u32::from_be_bytes(b)
}

/// 把码簿写到磁盘：先写临时文件再改名，写一半断电也不会坏掉原文件。
fn save_codes(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// 信令服务：接受设备的连接，登记在线设备，为控制端和被控端牵线。
pub struct SignalService {
    state: Arc<SignalState>,
    task: JoinHandle<()>,
    /// 更新目录的定时重新扫描。
    rescan: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for SignalService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignalService")
            .field("online", &self.online())
            .finish()
    }
}

fn new_session_id() -> Option<SessionId> {
    use ring::rand::SecureRandom;
    let mut id = [0u8; 16];
    ring::rand::SystemRandom::new().fill(&mut id).ok()?;
    Some(id)
}

// 与普通牵线分开，确保没有先发地址、再在拨号端过滤的时间窗口。
async fn introduce_private(
    state: &SignalState,
    caller: DeviceId,
    lookup: RelayTarget,
    account: &str,
    send: &mut quinn::SendStream,
) -> Result<(), NetError> {
    let target = match lookup {
        RelayTarget::Device(id) => Some(id),
        RelayTarget::Code(code) => lock(&state.registry).device_of(code),
    };
    let Some(target) = target.filter(|id| lock(&state.registry).is_online(id)) else {
        return write_signal(send, &SignalMsg::NotFound).await;
    };
    let plan = state.directory.plan_relay(&caller, account);
    let grant = plan.relay.map(|(addr, session, ticket)| RelayGrant {
        addr,
        session,
        ticket,
        side: 0,
        media: plan.media,
    });
    let intro = lock(&state.registry).connect_private(caller, target, grant, plan.note);
    if let Some((conn, msg)) = intro.to_host {
        let host = lock(&state.outboxes).get(&conn).cloned();
        let Some(host) = host else {
            return write_signal(send, &SignalMsg::NotFound).await;
        };
        if host.send(msg).await.is_err() {
            return write_signal(send, &SignalMsg::NotFound).await;
        }
    }
    write_signal(send, &intro.to_controller).await
}

/// 控制端要连 `target`（`None` 表示找不到这台设备）：分配中继，通知被控端，回复控制端。
async fn introduce(
    state: &SignalState,
    link: &Link,
    target: Option<DeviceId>,
    locals: Vec<Candidate>,
    account: String,
    probed: &mut bool,
    send: &mut quinn::SendStream,
) -> Result<(), NetError> {
    let online = target.filter(|t| lock(&state.registry).is_online(t));
    let Some(target) = online else {
        return write_signal(send, &SignalMsg::NotFound).await;
    };
    let me = *link.peer_fingerprint();
    // 先让控制端从连接用的端口向探测地址发包，好判断它的 NAT 类型（每条信令连接问一次）。
    if let (Some(relay), false) = (state.relay.as_ref(), *probed) {
        *probed = true;
        relay.forget(&me);
        return write_signal(
            send,
            &SignalMsg::Probe {
                relay: relay.addr(),
            },
        )
        .await;
    }
    if let Some(relay) = state.relay.as_ref() {
        // 探测包走 UDP，可能比这条请求晚到一点。
        for _ in 0..PROBE_WAIT_STEPS {
            if relay.observed(&me).is_some() {
                break;
            }
            tokio::time::sleep(PROBE_WAIT_STEP).await;
        }
    }
    let nonce = new_session_id().unwrap_or_default();
    let probe_of = |d: &DeviceId| state.relay.as_ref().and_then(|r| r.observed(d));
    // 中继记在发起连接一端的账户上（会员令牌），没有令牌时是免费通道。
    let plan = state.directory.plan_relay(&me, &account);
    let relay = plan.relay;
    let caller = Caller {
        device: me,
        addr: link.remote_addr(),
        locals,
    };
    let (mut intro, judged) = {
        let registry = lock(&state.registry);
        let intro = registry.connect(&caller, &target, relay, nonce, &probe_of);
        (intro, registry.nat_of(&target).is_some())
    };
    if let SignalMsg::Peer { note, relay, .. } = &mut intro.to_controller {
        note.clone_from(&plan.note);
        if let Some(grant) = relay {
            grant.media = plan.media;
        }
    }
    if let Some((
        _,
        SignalMsg::Incoming {
            relay: Some(grant), ..
        },
    )) = &mut intro.to_host
    {
        grant.media = plan.media;
    }
    let plan = intro
        .to_controller
        .punch()
        .map(|p| {
            format!(
                "控制端 {:?}、被控端 {:?}，打洞方式 {:?}",
                p.me,
                p.peer,
                p.plan()
            )
        })
        .unwrap_or_default();
    let probe = probe_of(&me).map_or_else(|| "没收到".to_owned(), |a| a.to_string());
    crate::note!(
        info,
        "牵线 {} → {}（NAT：{plan}；控制端探测包来自 {probe}；被控端的 NAT {}），中继{}",
        link.remote_addr(),
        to_hex(&target).get(..16).unwrap_or_default(),
        if judged {
            "是登记时判的"
        } else {
            "还没判完，按探测表现比"
        },
        if relay.is_some() {
            "已分配"
        } else {
            "未开启"
        },
    );
    if let Some((host_conn, msg)) = intro.to_host {
        let host = lock(&state.outboxes).get(&host_conn).cloned();
        if let Some(host) = host {
            if let (Ok(()), Some(service)) = (host.send(msg).await, &state.relay) {
                service.allow_binding(&intro.to_controller);
            }
        }
    }
    write_signal(send, &intro.to_controller).await
}

/// 登记时 NAT 结论的理由（写进日志）：`other` 是收到的、和登记地址不同的同一地址族探测包来源。
fn nat_reason(nat: Nat, other: Option<SocketAddr>) -> String {
    match (nat, other) {
        (Nat::Easy, _) => "探测包和登记连接是同一个地址".to_owned(),
        (Nat::Hard, Some(other)) => format!("探测包来自 {other}，换目的地就换端口"),
        (Nat::Hard | Nat::Unknown, _) => "没收到同一地址族的探测包".to_owned(),
    }
}

/// 判一台设备这次登记作为被控端的 NAT 类型（规则见 [`RegisterCheck`]），存进登记表，写日志。
/// 收到和登记地址相同的探测包就结束；否则等满 [`JUDGE_STEPS`] 步。
async fn judge_nat(
    state: Arc<SignalState>,
    relay: Arc<RelayService>,
    device: DeviceId,
    conn: u64,
    addr: SocketAddr,
) {
    let started = Instant::now();
    for _ in 0..JUDGE_STEPS {
        if relay.settled(device, conn) {
            break;
        }
        tokio::time::sleep(PROBE_WAIT_STEP).await;
    }
    let Some(check) = relay.finish(device, conn) else {
        return;
    };
    let nat = check.verdict();
    let kept = lock(&state.registry).set_nat(&device, conn, nat);
    let why = nat_reason(nat, check.other());
    crate::note!(
        info,
        "设备 {} 被控端口的 NAT：{nat:?}（登记地址 {addr}，{why}，用时 {} ms）{}",
        to_hex(&device).get(..16).unwrap_or_default(),
        started.elapsed().as_millis(),
        if kept {
            ""
        } else {
            "；已重新登记，不用这次的结论"
        },
    );
}

/// 把设备的上线、下线推给订阅了它的连接。在持有登记表的锁时调用：同一台设备的两次变化
/// 按它们在登记表里发生的先后顺序进入发件箱，订阅者不会先收到“上线”再收到更早的“下线”。
/// 发件箱满了的订阅者（不读消息）直接跳过，不能阻塞登记。
fn push_presence(
    registry: &Registry,
    outboxes: &Mutex<BTreeMap<u64, mpsc::Sender<SignalMsg>>>,
    changes: &[(DeviceId, bool)],
) {
    let boxes = lock(outboxes);
    for (device, online) in changes {
        for watcher in registry.watchers_of(device) {
            if let Some(tx) = boxes.get(&watcher) {
                let msg = SignalMsg::Presence {
                    items: vec![(*device, *online)],
                };
                if tx.try_send(msg).is_err() {
                    crate::note!(
                        warn,
                        "订阅者 {watcher} 的发件箱满了或已关闭，丢掉一条在线状态"
                    );
                }
            }
        }
    }
}

async fn serve_device(state: Arc<SignalState>, link: Link) -> Result<(), NetError> {
    let conn = state.next_conn.fetch_add(1, Ordering::Relaxed);
    let (mut send, mut recv) = link.accept_stream().await?;
    match read_kind(&mut recv).await? {
        StreamKind::Signal => {}
        StreamKind::Crash => return serve_crash(&state, &link, send, recv).await,
        StreamKind::Update => {
            let store = lock(&state.updates).clone();
            return crate::updates::serve(store, link.remote_addr(), send, recv).await;
        }
        StreamKind::SessionLog => return serve_session_log(false, &state, &link, send, recv).await,
        StreamKind::QualityLog => return serve_session_log(true, &state, &link, send, recv).await,
        StreamKind::Control
        | StreamKind::File
        | StreamKind::Clipboard
        | StreamKind::Audio
        | StreamKind::Browse
        | StreamKind::View
        | StreamKind::Terminal
        | StreamKind::Power => {
            return Err(NetError::Protocol("信令端口只接受信令流和崩溃报告"));
        }
    }
    let (tx, mut outbox) = mpsc::channel::<SignalMsg>(WATCH_OUTBOX);
    let mut probed = false;
    let mut last_watch: Option<Instant> = None;
    // 读消息放在单独的任务里：在 select! 里直接读，别的分支抢先时读到一半的消息会丢，
    // 订阅 256 台设备的 `Watch`（约 8 KB，要分好几个包到达）正好会碰上。
    let (msg_tx, mut messages) = mpsc::channel::<SignalMsg>(4);
    let reader = tokio::spawn(async move {
        while let Ok(msg) = read_signal(&mut recv).await {
            if msg_tx.send(msg).await.is_err() {
                break;
            }
        }
    });
    let result = loop {
        tokio::select! {
            Some(msg) = outbox.recv() => {
                if let Err(e) = write_signal(&mut send, &msg).await { break Err(e); }
            }
            msg = messages.recv() => match msg.ok_or(()) {
                Err(()) => break Ok(()),
                Ok(SignalMsg::Register { locals }) => {
                    let device = *link.peer_fingerprint();
                    let mut k = 0u32;
                    let mut next_code = || {
                        k = k.wrapping_add(1);
                        code_candidate(&device, k)
                    };
                    let (done, text) = {
                        let mut registry = lock(&state.registry);
                        let done = registry
                            .register(conn, *link.peer_fingerprint(), link.remote_addr(), &locals, state.relay.as_ref().map(|r| r.addr()), &mut next_code);
                        let text = done.as_ref().filter(|d| d.new_code).map(|_| registry.codes_text());
                        (done, text)
                    };
                    let Some(done) = done else { break Err(NetError::Protocol("设备码已分配完")); };
                    if let (Some(path), Some(text)) = (&state.codes, text) {
                        if let Err(e) = save_codes(path, &text) {
                            crate::note!(error, "保存设备码簿 {} 失败：{e}", path.display());
                        }
                    }
                    crate::note!(info,
                        "设备登记 {} 码 {} 地址 {}",
                        to_hex(link.peer_fingerprint()).get(..16).unwrap_or_default(),
                        format_code(done.code),
                        link.remote_addr(),
                    );
                    lock(&state.outboxes).insert(conn, tx.clone());
                    if done.came_online {
                        let registry = lock(&state.registry);
                        push_presence(&registry, &state.outboxes, &[(device, true)]);
                    }
                    // 回复登记之前开始收它的探测包（回复后它马上从同一个端口发探测包）
                    let judging = state.relay.as_ref().filter(|r| r.expect(device, conn, link.remote_addr())).cloned();
                    if let Err(e) = write_signal(&mut send, &done.reply).await { break Err(e); }
                    if let Some(relay) = judging {
                        tokio::spawn(judge_nat(Arc::clone(&state), relay, device, conn, link.remote_addr()));
                    }
                }
                Ok(SignalMsg::Check) => {
                    let me = *link.peer_fingerprint();
                    let checked = SignalMsg::Checked {
                        observed: link.remote_addr(),
                        probe: state.relay.as_ref().map(|r| r.addr()),
                        seen: state.relay.as_ref().and_then(|r| r.observed(&me)),
                    };
                    // 下一次体检看的是这次之后的探测包。
                    if let Some(relay) = state.relay.as_ref() {
                        relay.forget(&me);
                    }
                    if let Err(e) = write_signal(&mut send, &checked).await { break Err(e); }
                }
                Ok(SignalMsg::Connect { target, locals, account }) => {
                    if let Err(e) = introduce(&state, &link, Some(target), locals, account, &mut probed, &mut send).await { break Err(e); }
                }
                Ok(SignalMsg::Nodes) => {
                    let list = SignalMsg::NodeList { nodes: state.directory.nodes(), features: FEATURE_WATCH };
                    if let Err(e) = write_signal(&mut send, &list).await { break Err(e); }
                }
                Ok(SignalMsg::RelayConnect { target, account }) => {
                    if let Err(e) = introduce_private(&state, *link.peer_fingerprint(), target, &account, &mut send).await { break Err(e); }
                }
                Ok(SignalMsg::ConnectCode { code, locals, account }) => {
                    let target = lock(&state.registry).device_of(code);
                    if target.is_none() {
                        crate::note!(info, "按设备码 {} 连接：码不存在，来自 {}", format_code(code), link.remote_addr());
                    }
                    if let Err(e) = introduce(&state, &link, target, locals, account, &mut probed, &mut send).await { break Err(e); }
                }
                Ok(SignalMsg::Watch { ids }) => {
                    // 太频繁的订阅直接忽略（不回应，也不断开）：正常客户端自己限了频。
                    let now = Instant::now();
                    if last_watch.is_some_and(|t| now.duration_since(t) < WATCH_INTERVAL) {
                        crate::note!(debug, "忽略太频繁的订阅：{}", link.remote_addr());
                        continue;
                    }
                    last_watch = Some(now);
                    let items = lock(&state.registry).watch(conn, &ids);
                    lock(&state.outboxes).insert(conn, tx.clone());
                    if let Err(e) = write_signal(&mut send, &SignalMsg::Presence { items }).await { break Err(e); }
                }
                Ok(
                    SignalMsg::Registered { .. }
                    | SignalMsg::NodeList { .. }
                    | SignalMsg::Checked { .. }
                    | SignalMsg::Probe { .. }
                    | SignalMsg::Peer { .. }
                    | SignalMsg::Incoming { .. }
                    | SignalMsg::RelayIncoming { .. }
                    | SignalMsg::RelayPeer { .. }
                    | SignalMsg::Presence { .. }
                    | SignalMsg::NotFound,
                ) => break Err(NetError::Protocol("设备不该发这种信令")),
            },
        }
    };
    reader.abort();
    {
        let mut registry = lock(&state.registry);
        let gone: Vec<(DeviceId, bool)> = registry
            .disconnect(conn)
            .into_iter()
            .map(|id| (id, false))
            .collect();
        push_presence(&registry, &state.outboxes, &gone);
    }
    lock(&state.outboxes).remove(&conn);
    link.close("bye");
    result
}

impl SignalService {
    /// 在一个已绑定的端点上启动。`relay` 是可选的中继服务。设备码只记在内存里。
    #[must_use]
    pub fn start(node: Arc<Node>, relay: Option<Arc<RelayService>>) -> Self {
        Self::start_with_codes(node, relay, None)
    }

    /// 同 [`SignalService::start`]，设备码簿存在 `codes` 文件里，服务器重启后设备码不变。
    #[must_use]
    pub fn start_with_codes(
        node: Arc<Node>,
        relay: Option<Arc<RelayService>>,
        codes: Option<PathBuf>,
    ) -> Self {
        let directory = Arc::new(LocalDirectory::new(relay.clone(), None));
        Self::start_with_directory(node, relay, directory, codes)
    }

    /// 同 [`SignalService::start_with_codes`]，中继安排和节点列表由 `directory` 决定（集群用）。
    /// `relay` 是本机的中继，只用来做 NAT 探测。
    #[must_use]
    pub fn start_with_directory(
        node: Arc<Node>,
        relay: Option<Arc<RelayService>>,
        directory: Arc<dyn Directory>,
        codes: Option<PathBuf>,
    ) -> Self {
        let mut registry = Registry::new();
        if let Some(path) = &codes {
            match std::fs::read_to_string(path) {
                Ok(text) => {
                    let bad = registry.load_codes(&text);
                    crate::note!(
                        info,
                        "读取设备码簿 {}：{} 台设备，跳过 {bad} 行",
                        path.display(),
                        registry.known()
                    );
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => crate::note!(error, "读取设备码簿 {} 失败：{e}", path.display()),
            }
        }
        let state = Arc::new(SignalState {
            registry: Mutex::new(registry),
            outboxes: Mutex::new(BTreeMap::new()),
            relay,
            directory,
            next_conn: AtomicU64::new(1),
            codes,
            crash_seen: Mutex::new(BTreeMap::new()),
            updates: Mutex::new(None),
            log_seen: Mutex::new(BTreeMap::new()),
            quality_seen: Mutex::new(BTreeMap::new()),
        });
        let accept_state = Arc::clone(&state);
        let task = tokio::spawn(async move {
            while let Some(incoming) = node.accept().await {
                if let Ok(link) = incoming {
                    tokio::spawn(serve_device(Arc::clone(&accept_state), link));
                }
            }
        });
        Self {
            state,
            task,
            rescan: Mutex::new(None),
        }
    }

    /// 开始提供应用内更新：`dir` 是更新目录（不存在就创建），之后每分钟重新扫一次。
    /// 要在异步运行时里调用（后台扫描用它的任务）。第一次扫描在这里同步做完，返回时已经能回答查询。
    pub fn serve_updates(&self, dir: PathBuf) {
        let store = crate::updates::UpdateStore::open(dir);
        let rescan = store.spawn_rescan(crate::updates::RESCAN_EVERY);
        if let Some(old) = lock(&self.rescan).replace(rescan) {
            old.abort();
        }
        *lock(&self.state.updates) = Some(store);
    }

    /// 在线设备数。
    #[must_use]
    pub fn online(&self) -> usize {
        lock(&self.state.registry).online()
    }

    /// 设备登记时判出的、作为被控端的 NAT 类型；不在线或还没判完时为 `None`。
    #[must_use]
    pub fn nat_of(&self, device: &DeviceId) -> Option<Nat> {
        lock(&self.state.registry).nat_of(device)
    }

    /// 正在订阅在线状态的连接数。
    #[must_use]
    pub fn watching(&self) -> usize {
        lock(&self.state.registry).watching()
    }
}

impl Drop for SignalService {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(rescan) = lock(&self.rescan).take() {
            rescan.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn uninitialized_ticket_key_neither_starts_nor_signs() {
        let addr = SocketAddr::from(([127, 0, 0, 1], 0));
        for key in [vec![], vec![0; 32]] {
            let plan =
                RelayPlan::signed(addr, &key, &[8; 32], PUBLIC_ACCOUNT, false, String::new());
            assert!(plan.relay.is_none() && plan.media.is_none());
            let options = RelayOptions {
                key,
                ..RelayOptions::local()
            };
            assert!(RelayService::start_with(addr, None, options).await.is_err());
        }
    }

    #[test]
    fn codes_derive_from_the_fingerprint() {
        assert_eq!(code_candidate(&[1; 32], 1), code_candidate(&[1; 32], 1));
        assert_ne!(code_candidate(&[1; 32], 1), code_candidate(&[1; 32], 2));
        assert_ne!(code_candidate(&[1; 32], 1), code_candidate(&[2; 32], 1));
    }

    /// 订阅者的发件箱满了或者已经关了：丢掉这一条，不阻塞，也不影响别的订阅者。
    #[test]
    fn presence_push_skips_a_full_or_closed_outbox() {
        let mut registry = Registry::new();
        let device = [5; 32];
        for conn in [1, 2, 3] {
            registry.watch(conn, &[device]);
        }
        let (full_tx, mut full_rx) = mpsc::channel(1);
        let (ok_tx, mut ok_rx) = mpsc::channel(4);
        let (closed_tx, closed_rx) = mpsc::channel(1);
        drop(closed_rx);
        let outboxes = Mutex::new(BTreeMap::from([(1, full_tx), (2, ok_tx), (3, closed_tx)]));
        let up = [(device, true)];
        push_presence(&registry, &outboxes, &up);
        push_presence(&registry, &outboxes, &[(device, false)]);
        // 满的那个只留下第一条；正常的那个两条都收到，顺序不乱
        assert_eq!(
            full_rx.try_recv().ok(),
            Some(SignalMsg::Presence {
                items: vec![(device, true)]
            })
        );
        assert!(full_rx.try_recv().is_err());
        assert_eq!(
            ok_rx.try_recv().ok(),
            Some(SignalMsg::Presence {
                items: vec![(device, true)]
            })
        );
        assert_eq!(
            ok_rx.try_recv().ok(),
            Some(SignalMsg::Presence {
                items: vec![(device, false)]
            })
        );
        // 没订阅的设备没有人收到
        push_presence(&registry, &outboxes, &[([9; 32], true)]);
        assert!(ok_rx.try_recv().is_err());
    }

    #[test]
    fn session_log_admission_rules() {
        use peerdesk_core::sessionlog::{
            STATUS_DISABLED, STATUS_FULL, STATUS_OK, STATUS_TOO_OFTEN,
        };
        let dir = std::env::temp_dir().join(format!("peerdesk-admit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let seen = Mutex::new(BTreeMap::new());
        let limits = crate::logstore::Limits::default();
        let t0 = Instant::now();
        let a = [1; 32];
        // 没有数据目录：不存
        assert_eq!(admit_log(&seen, &a, t0, None, limits), STATUS_DISABLED);
        // 第一次收，马上第二次太频繁，别的设备不受影响，隔够久又可以
        assert_eq!(admit_log(&seen, &a, t0, Some(&dir), limits), STATUS_OK);
        assert_eq!(
            admit_log(&seen, &a, t0, Some(&dir), limits),
            STATUS_TOO_OFTEN
        );
        assert_eq!(
            admit_log(&seen, &[2; 32], t0, Some(&dir), limits),
            STATUS_OK
        );
        let later = t0 + LOG_INTERVAL;
        assert_eq!(admit_log(&seen, &a, later, Some(&dir), limits), STATUS_OK);
        // 存满了：不收，也不占限频
        std::fs::create_dir_all(dir.join("2026-12-07")).unwrap();
        std::fs::write(dir.join("2026-12-07").join("x"), [0u8; 10]).unwrap();
        let tiny = crate::logstore::Limits {
            max_bytes: 5,
            ..limits
        };
        assert_eq!(
            admit_log(&seen, &[3; 32], later, Some(&dir), tiny),
            STATUS_FULL
        );
        assert!(!lock(&seen).contains_key(&[3; 32]));
        // 限频表太大时清掉过期的
        for i in 0..LOG_SEEN_MAX {
            let mut id = [0u8; 32];
            id[..8].copy_from_slice(&u64::try_from(i).unwrap().to_be_bytes());
            let _ = lock(&seen).insert(id, t0);
        }
        let much_later = later + LOG_INTERVAL * 2;
        assert_eq!(
            admit_log(&seen, &[9; 32], much_later, Some(&dir), limits),
            STATUS_OK
        );
        assert_eq!(lock(&seen).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nat_reasons_say_why() {
        let other = SocketAddr::from(([1, 2, 3, 4], 6));
        assert_eq!(nat_reason(Nat::Easy, None), "探测包和登记连接是同一个地址");
        assert_eq!(
            nat_reason(Nat::Hard, Some(other)),
            "探测包来自 1.2.3.4:6，换目的地就换端口"
        );
        assert_eq!(nat_reason(Nat::Hard, None), "没收到同一地址族的探测包");
        assert_eq!(nat_reason(Nat::Unknown, None), "没收到同一地址族的探测包");
    }

    /// 这次登记没在判（或者已经判完取走了）：等满之后什么也不改，登记表里没有结论。
    #[tokio::test]
    async fn judging_without_a_pending_check_changes_nothing() -> Result<(), NetError> {
        let relay = RelayService::start(SocketAddr::from(([127, 0, 0, 1], 0)), None).await?;
        let relay = Arc::new(relay);
        let state = Arc::new(SignalState {
            registry: Mutex::new(Registry::new()),
            outboxes: Mutex::new(BTreeMap::new()),
            relay: Some(Arc::clone(&relay)),
            directory: Arc::new(LocalDirectory::new(Some(Arc::clone(&relay)), None)),
            next_conn: AtomicU64::new(1),
            codes: None,
            crash_seen: Mutex::new(BTreeMap::new()),
            updates: Mutex::new(None),
            log_seen: Mutex::new(BTreeMap::new()),
            quality_seen: Mutex::new(BTreeMap::new()),
        });
        let device = [7; 32];
        let addr = SocketAddr::from(([1, 2, 3, 4], 5));
        judge_nat(Arc::clone(&state), Arc::clone(&relay), device, 1, addr).await;
        assert_eq!(lock(&state.registry).nat_of(&device), None);
        assert!(relay.finish(device, 1).is_none());
        Ok(())
    }

    #[test]
    fn probes_clear_when_full_and_feed_pending_checks() {
        let a: SocketAddr = "1.2.3.4:5"
            .parse()
            .unwrap_or(SocketAddr::from(([0, 0, 0, 0], 0)));
        let b = SocketAddr::from(([1, 2, 3, 4], 6));
        let mut probes = Probes::default();
        probes.note([1; 32], a, 2);
        probes.note([2; 32], a, 2);
        probes.note([3; 32], a, 2);
        assert_eq!(probes.last.len(), 1);
        assert_eq!(probes.last.get(&[3; 32]), Some(&a));
        // 正在判的登记只收自己这台设备的包，同一台设备的两次登记各记各的
        assert!(probes.expect([1; 32], 1, a, 3));
        assert!(probes.expect([1; 32], 2, b, 3));
        assert!(probes.expect([2; 32], 3, a, 3));
        assert!(!probes.expect([4; 32], 4, a, 3), "满了不再判");
        probes.note([1; 32], b, 10);
        let verdict = |p: &Probes, k| p.checks.get(&k).map(RegisterCheck::verdict);
        assert_eq!(verdict(&probes, ([1; 32], 1)), Some(Nat::Hard));
        assert_eq!(verdict(&probes, ([1; 32], 2)), Some(Nat::Easy));
        assert_eq!(verdict(&probes, ([2; 32], 3)), Some(Nat::Unknown));
    }
}
