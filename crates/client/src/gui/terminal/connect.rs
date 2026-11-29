//! 后台连接：在远程会话的连接上列终端会话、新开、接回（tokio，界面线程不等）。
//!
//! 结果从一个 `std::sync::mpsc` 通道回来，界面每帧看一眼。会话流上来的事件转到一个小的有界通道里，
//! 每来一件就叫界面重画；界面只在自己排队的字节不多时才取（见 [`super::feed::BACKLOG_LIMIT`]），
//! 取不动时这里也停，压力经过 QUIC 的流控传回被控端，被控端按确认算积压、跟不上就跳到最新屏幕。

use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use peerdesk_net::term::{self as net_term, TermEvent};
use peerdesk_net::Link;
use peerdesk_term::proto::{CellSize, SessionInfo, Theme};

use super::view::Io;

/// 叫界面重画。
pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// 新开或接回要带的参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Open {
    /// 列、行。
    pub size: (u16, u16),
    /// 格子的物理像素。
    pub cell: CellSize,
    /// 配色。
    pub theme: Theme,
    /// 接回哪个会话，以及已经收到的位置；`None` 是新开。
    pub attach: Option<(u32, Option<u64>)>,
}

/// 列会话失败：被控端拒绝时有种类，网络出错时没有；原文放进详情。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListFailure {
    /// 被控端给的种类。
    pub code: Option<peerdesk_term::proto::RefuseCode>,
    /// 原文。
    pub details: String,
}

/// 转发事件的通道多大：和网络层的一样（256 条）。界面每帧只取一次，通道小了每帧就只能拿到几条
/// （输出常常是一条 4 KB），实测接收被卡在约 1 MB/s，Ctrl+C 之后被控端已经发出的 2 MB 要两秒才到。
/// 积压不靠它管：确认是解析完才发的，被控端在途的字节不超过它的上限。
const FORWARD: usize = 256;

/// 后台连接器（一个小的 tokio 运行时）。
pub struct Connector {
    rt: Option<tokio::runtime::Runtime>,
    repaint: Repaint,
}

impl Drop for Connector {
    fn drop(&mut self) {
        // 不等后台任务收尾：界面线程（或者别的运行时里）不能阻塞
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl std::fmt::Debug for Connector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connector")
    }
}

impl Connector {
    /// 起后台线程。
    ///
    /// # Errors
    /// 系统起不了线程时返回原因。
    pub fn new(repaint: Repaint) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("peerdesk-term")
            .enable_all()
            .build()?;
        Ok(Self {
            rt: Some(rt),
            repaint,
        })
    }

    fn spawn(&self, task: impl std::future::Future<Output = ()> + Send + 'static) {
        // 运行时只在 drop 时取走，这里总是有
        let _ = self.rt.as_ref().map(|rt| rt.spawn(task));
    }

    /// 列出被控端的终端会话。失败时带上被控端给的种类（网络出错时没有）和原文。
    pub fn list(&self, link: Arc<Link>) -> Receiver<Result<Vec<SessionInfo>, ListFailure>> {
        let (tx, rx) = mpsc::channel();
        let repaint = Arc::clone(&self.repaint);
        self.spawn(async move {
            let result = net_term::list(&link).await.map_err(|e| match e {
                net_term::ListError::Refused { code, reason } => ListFailure {
                    code: Some(code),
                    details: reason,
                },
                net_term::ListError::Net(e) => ListFailure {
                    code: None,
                    details: e.to_string(),
                },
            });
            let _ = tx.send(result);
            repaint();
        });
        rx
    }

    /// 新开或接回。
    pub fn open(&self, link: Arc<Link>, req: Open) -> Receiver<Result<Io, String>> {
        let (tx, rx) = mpsc::channel();
        let repaint = Arc::clone(&self.repaint);
        self.spawn(async move {
            let (cols, rows) = req.size;
            let session = match req.attach {
                None => net_term::open(&link, cols, rows, req.cell, req.theme).await,
                Some((id, have)) => {
                    net_term::attach(&link, id, cols, rows, have, req.cell, req.theme).await
                }
            };
            let result = session.map_err(|e| e.to_string()).map(|s| {
                let (fwd, events) = tokio::sync::mpsc::channel::<TermEvent>(FORWARD);
                let mut source = s.events;
                let repaint2 = Arc::clone(&repaint);
                tokio::spawn(async move {
                    while let Some(ev) = source.recv().await {
                        if fwd.send(ev).await.is_err() {
                            break;
                        }
                        repaint2();
                    }
                });
                Io {
                    wire: Box::new(s.input),
                    events,
                }
            });
            let _ = tx.send(result);
            repaint();
        });
        rx
    }
}
