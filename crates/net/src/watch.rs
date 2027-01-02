//! 客户端订阅设备的在线状态（见 `docs/research/O-preview-1.0.md` P3）。
//!
//! 为什么是一条单独的信令连接，而不是搭被控端那条登记连接：客户端不一定有登记连接——
//! 在设置里关掉“允许别人连接”、或者没有屏幕录制权限时，被控端根本没有向服务器登记，
//! 但设备列表照样要显示别的设备在不在线。所以订阅自己一条连接，被控开着还是关着都一样。
//!
//! 流程：连上服务器，先发 `Nodes` 看服务器有没有声明 [`FEATURE_WATCH`]（老服务器认不出 `Watch`，
//! 会把整条连接关掉，所以不能直接试）；声明了才发 `Watch`，服务器马上回每台设备的现状，
//! 之后设备上线、下线时服务器推送。每个状态都有出口：
//!
//! - 没有要关注的设备：不连接，等设备列表有内容；
//! - 服务器太老：报 [`WatchEvent::Unsupported`]，过一段时间再试（服务器可能升级了）；
//! - 连接断了或连不上：报 [`WatchEvent::Lost`]，退避后重连，重连后重发订阅；
//! - 句柄丢弃：任务结束。

use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::signal::{DeviceId, SignalMsg, FEATURE_WATCH, MAX_WATCH};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::rendezvous::Server;
use crate::stream::{read_signal, write_kind, write_signal, StreamKind};
use crate::{NetError, Node};

/// 订阅发出的最小间隔：比服务器的限频（[`crate::service::WATCH_INTERVAL`]）多留一点余量，
/// 否则网络抖动时两条订阅挤在一起到达，第二条会被服务器忽略，状态就和服务器对不上了。
pub const MIN_GAP: Duration = Duration::from_millis(1200);
/// 连接服务器最多等多久。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// 重连的退避：从 1 秒开始翻倍，最长 30 秒。
const BACKOFF_START: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// 服务器太老时，隔多久再看看它升级了没有。
const UNSUPPORTED_RETRY: Duration = Duration::from_secs(600);

/// 订阅的进展，交给界面。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// 订阅生效了：收到了服务器给的第一份现状（随后的 [`WatchEvent::Presence`] 就是它）。
    Live,
    /// 设备的在线状态：第一份是订阅集合里每台设备的现状，之后只有变了的设备。
    Presence(Vec<(DeviceId, bool)>),
    /// 服务器版本太老，不支持订阅。
    Unsupported,
    /// 订阅断了或连不上，原因是 `String`，稍后会自动重连。
    Lost(String),
}

/// 订阅任务的句柄。丢弃时任务结束。
#[derive(Debug)]
pub struct Watcher {
    ids: watch::Sender<Vec<DeviceId>>,
    task: JoinHandle<()>,
}

impl Watcher {
    /// 换一批要关注的设备（整个替换，最多 [`MAX_WATCH`] 个，多的忽略）。内容没变不会重发。
    pub fn set(&self, ids: &[DeviceId]) {
        let mut ids: Vec<DeviceId> = ids.iter().copied().take(MAX_WATCH).collect();
        ids.sort_unstable();
        ids.dedup();
        self.ids.send_if_modified(|current| {
            let changed = *current != ids;
            if changed {
                *current = ids;
            }
            changed
        });
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 开始订阅。`emit` 在订阅任务里被调用，不要在里面做耗时的事。
#[must_use]
pub fn start(
    node: Arc<Node>,
    server: Server,
    emit: impl Fn(WatchEvent) + Send + Sync + 'static,
) -> Watcher {
    let (ids, ids_rx) = watch::channel(Vec::new());
    let task = tokio::spawn(run(node, server, ids_rx, emit));
    Watcher { ids, task }
}

/// 一次连接是怎么结束的。
enum Ended {
    /// 服务器不支持订阅。
    Unsupported,
    /// 句柄丢弃了。
    Stopped,
}

async fn run(
    node: Arc<Node>,
    server: Server,
    mut ids: watch::Receiver<Vec<DeviceId>>,
    emit: impl Fn(WatchEvent),
) {
    let mut backoff = BACKOFF_START;
    // 订阅断着从什么时候起、连着几次没连上（写日志用）
    let down = std::sync::Mutex::new((Instant::now(), 0u32));
    let emit = |event: WatchEvent| {
        log_event(&event, &down);
        emit(event);
    };
    loop {
        // 没有要关注的设备就不占服务器的连接。
        while ids.borrow_and_update().is_empty() {
            if ids.changed().await.is_err() {
                return;
            }
        }
        let wait = match session(&node, &server, &mut ids, &emit, &mut backoff).await {
            Ok(Ended::Stopped) => return,
            Ok(Ended::Unsupported) => {
                emit(WatchEvent::Unsupported);
                UNSUPPORTED_RETRY
            }
            Err(e) => {
                crate::note!(warn, "在线状态订阅断了：{e}（{backoff:?} 后重连）");
                emit(WatchEvent::Lost(e.to_string()));
                let wait = backoff;
                backoff = (backoff * 2).min(BACKOFF_MAX);
                wait
            }
        };
        // 退避期间界面可以换设备列表，但不提前重连（否则服务器连不上时每次改列表都去敲一次）。
        tokio::time::sleep(wait).await;
    }
}

/// 订阅通了、断了各写一行；连着连不上时第 1、2、4、8……次才写。
fn log_event(event: &WatchEvent, down: &std::sync::Mutex<(Instant, u32)>) {
    let mut down = down
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (since, tries) = *down;
    let ms = crate::connlog::ms(since.elapsed());
    match event {
        WatchEvent::Live => {
            crate::conn!("watch", "state=live down_ms={ms} failed_tries={tries}");
            *down = (Instant::now(), 0);
        }
        WatchEvent::Lost(why) => {
            let tries = tries.saturating_add(1);
            // 第一次断：`ms` 是之前连着多久
            *down = (if tries == 1 { Instant::now() } else { since }, tries);
            if tries.is_power_of_two() {
                crate::conn!(
                    "watch",
                    "state=lost failed_tries={tries} since_change_ms={ms} why={}",
                    crate::connlog::quote(why)
                );
            }
        }
        WatchEvent::Unsupported => crate::conn!("watch", "state=unsupported"),
        WatchEvent::Presence(_) => {}
    }
}

/// 读服务器发来的消息，转给通道。单独一个任务：在 `select!` 里直接读，别的分支抢先时
/// 读到一半的消息会丢（`read_exact` 不能取消）。
fn read_task(
    mut recv: quinn::RecvStream,
) -> (mpsc::Receiver<Result<SignalMsg, NetError>>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel(8);
    let task = tokio::spawn(async move {
        loop {
            let msg = read_signal(&mut recv).await;
            let failed = msg.is_err();
            if tx.send(msg).await.is_err() || failed {
                break;
            }
        }
    });
    (rx, task)
}

async fn session(
    node: &Node,
    server: &Server,
    ids: &mut watch::Receiver<Vec<DeviceId>>,
    emit: &impl Fn(WatchEvent),
    backoff: &mut Duration,
) -> Result<Ended, NetError> {
    let link = server.connect_within(node, CONNECT_TIMEOUT).await?;
    let (mut send, recv) = link.open_stream().await?;
    write_kind(&mut send, StreamKind::Signal).await?;
    let (mut messages, reader) = read_task(recv);
    let result = talk(&mut send, &mut messages, ids, emit, backoff).await;
    reader.abort();
    link.close("done");
    result
}

async fn talk(
    send: &mut quinn::SendStream,
    messages: &mut mpsc::Receiver<Result<SignalMsg, NetError>>,
    ids: &mut watch::Receiver<Vec<DeviceId>>,
    emit: &impl Fn(WatchEvent),
    backoff: &mut Duration,
) -> Result<Ended, NetError> {
    // 问功能用 `Nodes`：老服务器也认识，而且没有副作用（`Check` 会清掉服务器记的本机 NAT 探测结果）。
    write_signal(send, &SignalMsg::Nodes).await?;
    let SignalMsg::NodeList { features, .. } = next(messages).await? else {
        return Err(NetError::Protocol("服务器对节点列表的应答不对"));
    };
    if features & FEATURE_WATCH == 0 {
        return Ok(Ended::Unsupported);
    }
    let mut sent: Option<(Instant, Vec<DeviceId>)> = None;
    let mut live = false;
    loop {
        let want = ids.borrow_and_update().clone();
        if sent.as_ref().map(|(_, s)| s) != Some(&want) {
            // 离上一次发订阅不够 MIN_GAP 就等一等，等的时候取最新的集合。
            if let Some((at, _)) = &sent {
                tokio::time::sleep_until(*at + MIN_GAP).await;
            }
            let want = ids.borrow_and_update().clone();
            write_signal(send, &SignalMsg::Watch { ids: want.clone() }).await?;
            sent = Some((Instant::now(), want));
            continue;
        }
        tokio::select! {
            msg = next(messages) => {
                if let SignalMsg::Presence { items } = msg? {
                    if !live {
                        live = true;
                        *backoff = BACKOFF_START;
                        emit(WatchEvent::Live);
                    }
                    emit(WatchEvent::Presence(items));
                }
            }
            changed = ids.changed() => {
                if changed.is_err() {
                    return Ok(Ended::Stopped);
                }
            }
        }
    }
}

async fn next(
    messages: &mut mpsc::Receiver<Result<SignalMsg, NetError>>,
) -> Result<SignalMsg, NetError> {
    messages
        .recv()
        .await
        .unwrap_or(Err(NetError::Closed("信令连接关闭了".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_the_limit() {
        let mut b = BACKOFF_START;
        let mut seen = Vec::new();
        for _ in 0..8 {
            seen.push(b.as_secs());
            b = (b * 2).min(BACKOFF_MAX);
        }
        assert_eq!(seen, [1, 2, 4, 8, 16, 30, 30, 30]);
    }

    #[test]
    fn the_gap_clears_the_server_rate_limit() {
        assert!(MIN_GAP > crate::service::WATCH_INTERVAL);
    }

    fn pair() -> (Arc<Node>, Server, crate::service::SignalService) {
        let policy = peerdesk_core::crypto::Policy::recommended();
        let id = crate::Identity::generate().unwrap();
        let server_node = Arc::new(Node::bind(([127, 0, 0, 1], 0).into(), &id, &policy).unwrap());
        let server = Server {
            addr: server_node.local_addr().unwrap().into(),
            pin: Some(id.fingerprint()),
        };
        let service = crate::service::SignalService::start(server_node, None);
        let me = crate::Identity::generate().unwrap();
        let node = Arc::new(Node::bind(([127, 0, 0, 1], 0).into(), &me, &policy).unwrap());
        (node, server, service)
    }

    /// 订阅集合的发送端没了（调用方不要订阅了）：任务自己结束，不留在后台空转。
    #[tokio::test]
    async fn the_task_ends_when_nobody_can_change_the_watch_set_any_more() {
        let (node, server, _service) = pair();
        // 还没连接的时候
        let (tx, rx) = watch::channel(Vec::new());
        drop(tx);
        tokio::time::timeout(
            Duration::from_secs(2),
            run(Arc::clone(&node), server, rx, |_| {}),
        )
        .await
        .unwrap();
        // 已经连着订阅的时候
        let (tx, rx) = watch::channel(vec![[1u8; 32]]);
        let (events, mut live) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(node, server, rx, move |e| {
            let _ = events.send(e);
        }));
        while live.recv().await != Some(WatchEvent::Live) {}
        drop(tx);
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap();
    }
}
