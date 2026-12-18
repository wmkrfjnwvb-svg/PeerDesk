//! 控制端（[`open`]、[`attach`]、[`list`]）：返回 [`TermSession`]：一个输入句柄和一个事件通道。
//! 确认（`Ack`）由应用发（[`TermInput::ack`]）：意思是“我已经处理（解析进仿真器）到这里了”。
//! 主机据此算积压；应用处理得慢，积压就涨，到上限主机就跳到最新屏幕。以前在这里收到就确认，
//! 收到但还没解析的最多能攒 256 条（约 16 MB），Ctrl+C 之后屏幕要先把这些放完（实测约 1.5–1.9 秒）。

use crate::stream::{write_kind, StreamKind};
use crate::{Link, NetError};
pub use peerdesk_term::proto::{CellSize, Deframer, RefuseCode, SessionInfo, TermMsg, Theme};
use quinn::{RecvStream, SendStream};
use tokio::sync::mpsc;

fn closed(e: impl std::fmt::Display) -> NetError {
    NetError::Closed(e.to_string())
}

pub(crate) async fn read_msgs(
    recv: &mut RecvStream,
    d: &mut Deframer,
) -> Result<Vec<TermMsg>, NetError> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match recv.read(&mut buf).await.map_err(closed)? {
            None => return Ok(Vec::new()),
            Some(n) => {
                let msgs = d.push(buf.get(..n).unwrap_or_default())?;
                if !msgs.is_empty() {
                    return Ok(msgs);
                }
            }
        }
    }
}

pub(crate) async fn write_msg(send: &mut SendStream, msg: &TermMsg) -> Result<(), NetError> {
    send.write_all(&msg.frame()?).await.map_err(closed)
}

// ───────────────────────────── 控制端 ─────────────────────────────

/// 控制端收到的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    /// 新会话已创建。
    Opened {
        /// 会话号。
        id: u32,
        /// shell 路径。
        shell: String,
    },
    /// 快照：用转义序列重现屏幕；之后的输出从 `at` 开始。
    Snapshot {
        /// 下一个输出的序号。
        at: u64,
        /// 跳过了大约多少行（0 表示不是因为跟不上）。
        skipped_lines: u32,
        /// 转义序列。
        bytes: Vec<u8>,
    },
    /// 输出。
    Output {
        /// 第一个字节的序号。
        at: u64,
        /// 字节。
        bytes: Vec<u8>,
    },
    /// shell 退出了。
    Exit {
        /// 退出码。
        code: i32,
    },
    /// 被控端拒绝或结束：种类（界面按它说话）和原文（写了怎么办）。
    Refused {
        /// 种类。
        code: RefuseCode,
        /// 原文。
        reason: String,
    },
    /// 流结束了（网络断开、被顶掉等）。会话在被控端还活着，可以用 [`attach`] 重新接入。
    Closed(String),
}

/// 给终端发命令的句柄，可以克隆。
#[derive(Debug, Clone)]
pub struct TermInput {
    pub(crate) tx: mpsc::UnboundedSender<TermMsg>,
}

impl TermInput {
    /// 键盘、粘贴、鼠标上报（已经编码好）。超过单条上限的会自动分条。
    pub fn input(&self, bytes: &[u8]) {
        for chunk in bytes.chunks(peerdesk_term::proto::MAX_INPUT) {
            let _ = self.tx.send(TermMsg::Input {
                bytes: chunk.to_vec(),
            });
        }
    }

    /// 窗口大小变了。
    pub fn resize(&self, cols: u16, rows: u16, cell: CellSize) {
        let _ = self.tx.send(TermMsg::Resize { cols, rows, cell });
    }

    /// 换了配色。
    pub fn set_theme(&self, theme: Theme) {
        let _ = self.tx.send(TermMsg::SetTheme { theme });
    }

    /// 结束会话（杀掉 shell 的整个进程树）。
    pub fn close(&self) {
        let _ = self.tx.send(TermMsg::Close);
    }

    /// 确认：已经处理（解析进仿真器）到第 `at` 个字节（下一个想要的）。处理完一批就调用，
    /// 比如界面每帧解析完调用一次；不确认，主机就认为控制端跟不上，跳到最新屏幕。
    pub fn ack(&self, at: u64) {
        let _ = self.tx.send(TermMsg::Ack { at });
    }
}

/// 控制端的一个终端会话。
#[derive(Debug)]
pub struct TermSession {
    /// 发命令。
    pub input: TermInput,
    /// 收事件。
    pub events: mpsc::Receiver<TermEvent>,
}

async fn start(link: &Link, first: TermMsg) -> Result<(SendStream, RecvStream), NetError> {
    let (mut send, recv) = link.open_stream().await?;
    // 被控端拒绝时不等读完第一条消息就关了流，这里的写入会失败：忽略，
    // 读那一头会拿到 `Refused`（原因）或者流结束。
    let _ = write_kind(&mut send, StreamKind::Terminal).await;
    let _ = write_msg(&mut send, &first).await;
    Ok((send, recv))
}

fn spawn_client(send: SendStream, recv: RecvStream) -> TermSession {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<TermMsg>();
    // 有界：应用取得慢时读任务就停在这里。积压不靠它：确认由应用处理完才发（见模块说明），
    // 主机在途的字节不超过它的积压上限。
    let (ev_tx, ev_rx) = mpsc::channel::<TermEvent>(256);
    // 写：命令和确认。
    tokio::spawn(async move {
        let mut send = send;
        while let Some(msg) = cmd_rx.recv().await {
            if write_msg(&mut send, &msg).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    });
    // 读：事件。
    tokio::spawn(async move {
        let mut recv = recv;
        let mut deframer = Deframer::new();
        let mut buf = vec![0u8; 64 * 1024];
        let reason = loop {
            let n = match recv.read(&mut buf).await {
                Ok(Some(n)) => n,
                Ok(None) => break "流结束".to_owned(),
                Err(e) => break e.to_string(),
            };
            let msgs = match deframer.push(buf.get(..n).unwrap_or_default()) {
                Ok(m) => m,
                Err(e) => break e.to_string(),
            };
            for ev in msgs.into_iter().filter_map(to_event) {
                if ev_tx.send(ev).await.is_err() {
                    return;
                }
            }
        };
        let _ = ev_tx.send(TermEvent::Closed(reason)).await;
    });
    TermSession {
        input: TermInput { tx: cmd_tx },
        events: ev_rx,
    }
}

/// 被控端的消息 → 控制端事件；控制端发出去的那些消息不会从被控端回来，忽略。
pub(crate) fn to_event(msg: TermMsg) -> Option<TermEvent> {
    match msg {
        TermMsg::Opened { id, shell, .. } => Some(TermEvent::Opened { id, shell }),
        TermMsg::Snapshot {
            at,
            skipped_lines,
            bytes,
        } => Some(TermEvent::Snapshot {
            at,
            skipped_lines,
            bytes,
        }),
        TermMsg::Output { at, bytes } => Some(TermEvent::Output { at, bytes }),
        TermMsg::Exit { code } => Some(TermEvent::Exit { code }),
        TermMsg::Refused { code, reason } => Some(TermEvent::Refused { code, reason }),
        TermMsg::Open { .. }
        | TermMsg::Attach { .. }
        | TermMsg::List
        | TermMsg::Sessions { .. }
        | TermMsg::Input { .. }
        | TermMsg::Resize { .. }
        | TermMsg::SetTheme { .. }
        | TermMsg::Ack { .. }
        | TermMsg::Close => None,
    }
}

/// 列会话失败的原因。
#[derive(Debug)]
pub enum ListError {
    /// 被控端拒绝（种类和原文）。
    Refused {
        /// 种类。
        code: RefuseCode,
        /// 原文。
        reason: String,
    },
    /// 网络或协议出错。
    Net(NetError),
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused { reason, .. } => f.write_str(reason),
            Self::Net(e) => e.fmt(f),
        }
    }
}

impl From<NetError> for ListError {
    fn from(e: NetError) -> Self {
        Self::Net(e)
    }
}

/// `List` 的回复：会话列表；被拒绝时返回种类和原因。
pub(crate) fn sessions_reply(msgs: Vec<TermMsg>) -> Result<Vec<SessionInfo>, ListError> {
    for msg in msgs {
        if let TermMsg::Sessions { list } = msg {
            return Ok(list);
        } else if let TermMsg::Refused { code, reason } = msg {
            return Err(ListError::Refused { code, reason });
        }
    }
    Err(ListError::Net(NetError::Protocol("没有收到会话列表")))
}

/// 控制端：新开一个终端会话。
pub async fn open(
    link: &Link,
    cols: u16,
    rows: u16,
    cell: CellSize,
    theme: Theme,
) -> Result<TermSession, NetError> {
    let (send, recv) = start(
        link,
        TermMsg::Open {
            cols,
            rows,
            cell,
            theme,
        },
    )
    .await?;
    Ok(spawn_client(send, recv))
}

/// 控制端：重新接入已有的会话。`have` 是已经收到的下一个序号（没有则 `None`，主机发快照）。
pub async fn attach(
    link: &Link,
    id: u32,
    cols: u16,
    rows: u16,
    have: Option<u64>,
    cell: CellSize,
    theme: Theme,
) -> Result<TermSession, NetError> {
    let msg = TermMsg::Attach {
        id,
        cols,
        rows,
        have,
        cell,
        theme,
    };
    let (send, recv) = start(link, msg).await?;
    Ok(spawn_client(send, recv))
}

/// 控制端：列出被控端的终端会话。
///
/// # Errors
/// 被控端拒绝（[`ListError::Refused`]，带种类）或网络出错。
pub async fn list(link: &Link) -> Result<Vec<SessionInfo>, ListError> {
    let (_send, mut recv) = start(link, TermMsg::List).await?;
    let mut d = Deframer::new();
    sessions_reply(read_msgs(&mut recv, &mut d).await?)
}
