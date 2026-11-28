//! 远程终端在网络上的两端（设计文档 `docs/research/T-terminal-design.md`）。
//!
//! 一条 QUIC 流 = 一个标签页。会话（PTY）和流是两回事：流断了只是“脱离”，shell 继续跑；
//! 只有 `Close`、shell 退出、被控端关掉终端权限才会结束会话。
//!
//! 被控端（[`TermHost`] 和 [`serve`]）：
//! - 每个会话一个任务（“演员”）：独占仿真器、环形缓冲、PTY，处理读到的输出、控制端的命令；
//!   读 PTY 的线程把输出送进有界通道（shell 只会被主机自己的 CPU 拖慢，不会被控制端的网速拖慢）；
//!   写 PTY 单独一个线程（shell 不读输入时写会阻塞，不能卡住读输出）。
//! - 命令优先于输出（`select!` 的 `biased`）：输出刷屏时，Ctrl+C 也在下一轮就写进 PTY。
//! - 背压、快照、精确续传的逻辑都在 `peerdesk_term::engine`（纯逻辑，有自己的测试），这里只搬运。
//! - 回复（设备属性、光标位置、颜色查询）只由主机侧的仿真器给，写回 PTY。
//!
//! 控制端（[`open`]、[`attach`]、[`list`]）：返回 [`TermSession`]：一个输入句柄和一个事件通道。
//! 收到的字节每 64 KB 或每 50 毫秒确认一次（`Ack`），主机据此算积压。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use peerdesk_term::engine::{Action, Attach, Engine, SnapshotResult, Viewer};
use peerdesk_term::proto::{CellSize, Deframer, SessionInfo, TermMsg, Theme};
use peerdesk_term::pty::{default_shell_spec, Dims, Pty, PtyWriter};
use peerdesk_term::session::SessionTable;
use peerdesk_term::shell::{ShellSpec, SERVICE_MODE_REFUSAL};
use quinn::{RecvStream, SendStream};
use tokio::sync::mpsc;

use crate::stream::{write_kind, StreamKind};
use crate::{Link, NetError};

/// 没有终端权限时的拒绝原因：写清楚去哪里打开。
pub const NOT_ALLOWED: &str =
    "被控端没有允许终端。请在被控端的“设置 → 权限”里打开“终端”，然后重新连接";
/// 被控端没有启用终端功能。
pub const NOT_INSTALLED: &str = "这台电脑上的被控端没有启用终端功能，请升级被控端程序";
/// 终端权限被关掉时，对已经在用的流说的话。
pub const REVOKED: &str = "被控端关闭了终端权限，会话已结束";

/// 控制端每收到这么多字节就确认一次。
const ACK_BYTES: u64 = 64 * 1024;
/// 控制端有新数据时最多隔这么久确认一次。
const ACK_INTERVAL: Duration = Duration::from_millis(50);
/// 主机定时器间隔。
const TICK: Duration = Duration::from_millis(50);
/// shell 的输出读完（EOF）之后，最多等多久拿退出码。
const EXIT_WAIT: Duration = Duration::from_secs(2);

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn closed(e: impl std::fmt::Display) -> NetError {
    NetError::Closed(e.to_string())
}

// ───────────────────────────── 被控端 ─────────────────────────────

/// 被控端终端的配置。
#[derive(Debug, Clone)]
pub struct TermConfig {
    /// 启动哪个 shell；`None` 按系统选（登录 shell）。
    pub shell: Option<ShellSpec>,
    /// 被控端是不是以 Windows 服务（SYSTEM）运行：是的话拒绝开终端，永远不给 SYSTEM shell。
    pub service_mode: bool,
    /// 每个会话的输出环形缓冲大小（字节）。
    pub ring_capacity: usize,
    /// 每个会话的 scrollback 行数。
    pub history: usize,
    /// 审计日志放哪个目录（被控端的日志目录）；`None` 不写。内容不记，只记谁、什么时候、做了什么。
    pub audit_dir: Option<PathBuf>,
}

impl Default for TermConfig {
    fn default() -> Self {
        Self {
            shell: None,
            service_mode: false,
            ring_capacity: peerdesk_term::ring::DEFAULT_CAPACITY,
            history: peerdesk_term::emu::DEFAULT_HISTORY,
            audit_dir: None,
        }
    }
}

#[derive(Debug)]
struct Shared {
    table: Mutex<SessionTable>,
    enabled: AtomicBool,
    flow_log: Mutex<Vec<String>>,
    audit_dir: Option<PathBuf>,
}

impl Shared {
    fn audit(&self, device: &str, event: &str, id: Option<u32>) {
        let Some(dir) = &self.audit_dir else { return };
        let line = format!(
            "{} 设备={device} 事件={event}{}\n",
            unix_ms(),
            id.map_or_else(String::new, |i| format!(" 会话={i}"))
        );
        let _ = std::fs::create_dir_all(dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("terminal-audit.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    fn note_flow(&self, id: u32, line: String) {
        crate::note!(info, "终端会话 {id}：{line}");
        let mut log = self.flow_log.lock().unwrap_or_else(PoisonError::into_inner);
        if log.len() >= 1000 {
            log.remove(0);
        }
        log.push(format!("会话 {id}：{line}"));
    }
}

/// 被控端的终端：会话表加上每个会话的任务。一台电脑一份，被控端启动时创建、用 [`install`] 装上。
#[derive(Debug)]
pub struct TermHost {
    shared: Arc<Shared>,
    cfg: TermConfig,
    sessions: Mutex<HashMap<u32, mpsc::UnboundedSender<Cmd>>>,
    next_attach: AtomicU64,
}

static INSTALLED: OnceLock<Mutex<Option<Arc<TermHost>>>> = OnceLock::new();

/// 装上被控端的终端（进程里一份）。已经装过的会被替换。
pub fn install(host: Arc<TermHost>) {
    let cell = INSTALLED.get_or_init(|| Mutex::new(None));
    *cell.lock().unwrap_or_else(PoisonError::into_inner) = Some(host);
}

/// 取出已经装上的被控端终端。
#[must_use]
pub fn installed() -> Option<Arc<TermHost>> {
    INSTALLED
        .get()
        .and_then(|c| c.lock().unwrap_or_else(PoisonError::into_inner).clone())
}

impl TermHost {
    /// 新建。终端权限初始为关（默认关，见设计文档第 5 节），用 [`TermHost::set_enabled`] 打开。
    #[must_use]
    pub fn new(cfg: TermConfig) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared {
                table: Mutex::new(SessionTable::new()),
                enabled: AtomicBool::new(false),
                flow_log: Mutex::new(Vec::new()),
                audit_dir: cfg.audit_dir.clone(),
            }),
            cfg,
            sessions: Mutex::new(HashMap::new()),
            next_attach: AtomicU64::new(1),
        })
    }

    /// 终端权限现在是否打开。
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.shared.enabled.load(Ordering::SeqCst)
    }

    /// 打开或关闭终端权限。关闭时立刻断开所有终端流并结束所有会话。
    pub fn set_enabled(&self, on: bool) {
        let was = self.shared.enabled.swap(on, Ordering::SeqCst);
        if was && !on {
            self.shared.audit("-", "权限关闭，结束全部会话", None);
            let sessions: Vec<_> = self
                .sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .drain()
                .collect();
            for (_, tx) in sessions {
                let _ = tx.send(Cmd::Revoke);
            }
        }
    }

    /// 现有会话。
    #[must_use]
    pub fn list(&self) -> Vec<SessionInfo> {
        self.shared
            .table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .list()
    }

    /// 背压状态转换日志（每条带结论），诊断和测试用。
    #[must_use]
    pub fn flow_log(&self) -> Vec<String> {
        self.shared
            .flow_log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn session_tx(&self, id: u32) -> Option<mpsc::UnboundedSender<Cmd>> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id)
            .cloned()
    }
}

/// 主机侧演员收到的命令。
#[derive(Debug)]
enum Cmd {
    Attach(Box<AttachReq>),
    Input(u64, Vec<u8>),
    Resize(u64, u16, u16, CellSize),
    Theme(u64, Theme),
    Ack(u64, u64),
    Detach(u64),
    Close,
    Revoke,
}

#[derive(Debug)]
struct AttachReq {
    token: u64,
    have: Option<u64>,
    cols: u16,
    rows: u16,
    cell: CellSize,
    theme: Theme,
    tx: mpsc::UnboundedSender<TermMsg>,
}

struct Current {
    token: u64,
    viewer: Viewer,
    tx: mpsc::UnboundedSender<TermMsg>,
}

struct Actor {
    id: u32,
    shared: Arc<Shared>,
    engine: Engine,
    pty: Pty,
    input: std::sync::mpsc::Sender<Vec<u8>>,
    cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    pty_rx: mpsc::Receiver<Vec<u8>>,
    start: Instant,
    cur: Option<Current>,
    eof: bool,
    eof_at: Option<Instant>,
    exit: Option<i32>,
    /// 接入时需要的快照还在等（流停在超长序列中间）。
    initial_wait: bool,
    /// 落后补快照还在等。
    snapshot_wait: Option<u64>,
    done: bool,
}

impl Actor {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn log_flow(&mut self) {
        if let Some(cur) = &mut self.cur {
            for t in cur.viewer.take_log() {
                self.shared.note_flow(
                    self.id,
                    format!("{} → {}：{}", t.from.name(), t.to.name(), t.conclusion),
                );
            }
        }
    }

    fn send(&self, msg: TermMsg) {
        if let Some(cur) = &self.cur {
            let _ = cur.tx.send(msg);
        }
    }

    fn run_actions(&mut self, actions: Vec<Action>) {
        for a in actions {
            match a {
                Action::Send(m) => self.send(m),
                Action::NeedSnapshot { skipped_lines } => self.snapshot_for_catch_up(skipped_lines),
                Action::Stalled => {
                    self.shared
                        .note_flow(self.id, "这条流没有进展，关闭它（会话继续）".into());
                    self.cur = None;
                }
            }
        }
        self.log_flow();
    }

    fn snapshot_for_catch_up(&mut self, skipped_lines: u64) {
        let now = self.now_ms();
        match self.engine.snapshot(now, skipped_lines) {
            SnapshotResult::Wait => self.snapshot_wait = Some(skipped_lines),
            SnapshotResult::Ready {
                msg,
                gave_up_on_tail,
            } => {
                self.snapshot_wait = None;
                if gave_up_on_tail {
                    self.shared.note_flow(
                        self.id,
                        "字节流停在一个超过 64 KB 的序列中间，等了 1 秒仍未结束：快照照发，\
                         输出从这个序列结束之后继续（只丢这个序列自己的效果）"
                            .into(),
                    );
                }
                let actions = match &mut self.cur {
                    Some(cur) => cur.viewer.snapshot_sent(now, msg, gave_up_on_tail),
                    None => Vec::new(),
                };
                self.run_actions(actions);
            }
        }
    }

    fn attach(&mut self, req: AttachReq) {
        let now = self.now_ms();
        self.engine.resize(req.cols, req.rows, req.cell);
        self.engine.set_theme(req.theme);
        let _ = self.pty.resize(Dims {
            cols: req.cols,
            rows: req.rows,
            cell_w: req.cell.width,
            cell_h: req.cell.height,
        });
        // 顶掉旧的接入者：丢掉它的发送端，它那条流的写任务就结束。
        self.cur = Some(Current {
            token: req.token,
            viewer: Viewer::new(now),
            tx: req.tx,
        });
        self.initial_wait = false;
        self.snapshot_wait = None;
        let actions = match self.engine.attach(req.have) {
            Attach::Resume { chunks, from } => match &mut self.cur {
                Some(cur) => cur.viewer.on_resume(now, from, &chunks),
                None => Vec::new(),
            },
            Attach::Snapshot => {
                self.initial_snapshot();
                Vec::new()
            }
        };
        self.run_actions(actions);
        if self.exit.is_some() {
            self.deliver_exit();
        }
    }

    fn initial_snapshot(&mut self) {
        let now = self.now_ms();
        match self.engine.snapshot(now, 0) {
            SnapshotResult::Wait => self.initial_wait = true,
            SnapshotResult::Ready {
                msg,
                gave_up_on_tail,
            } => {
                self.initial_wait = false;
                let at = if let TermMsg::Snapshot { at, .. } = &msg {
                    *at
                } else {
                    0
                };
                let mut actions = match &mut self.cur {
                    Some(cur) => cur.viewer.on_initial_snapshot(now, msg, gave_up_on_tail),
                    None => Vec::new(),
                };
                // 快照停在没结束的序列开头：这半截从环形缓冲里补发。
                if !gave_up_on_tail {
                    if let Attach::Resume { chunks, from } = self.engine.attach(Some(at)) {
                        if let Some(cur) = &mut self.cur {
                            actions.extend(cur.viewer.on_resume(now, from, &chunks));
                        }
                    }
                }
                self.run_actions(actions);
            }
        }
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        let current = |a: &Self, t: u64| a.cur.as_ref().is_some_and(|c| c.token == t);
        match cmd {
            Cmd::Attach(req) => self.attach(*req),
            Cmd::Input(t, bytes) if current(self, t) => {
                let _ = self.input.send(bytes);
            }
            Cmd::Resize(t, cols, rows, cell) if current(self, t) => {
                self.engine.resize(cols, rows, cell);
                let _ = self.pty.resize(Dims {
                    cols,
                    rows,
                    cell_w: cell.width,
                    cell_h: cell.height,
                });
            }
            Cmd::Theme(t, theme) if current(self, t) => self.engine.set_theme(theme),
            Cmd::Ack(t, at) if current(self, t) => {
                let now = self.now_ms();
                let actions = self
                    .cur
                    .as_mut()
                    .map(|c| c.viewer.on_ack(now, at))
                    .unwrap_or_default();
                self.run_actions(actions);
            }
            Cmd::Detach(t) if current(self, t) => self.cur = None,
            Cmd::Close => {
                self.pty.kill_tree();
                self.shared
                    .table
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .close(self.id)
                    .ok();
                self.done = true;
            }
            Cmd::Revoke => {
                self.send(TermMsg::Refused {
                    reason: REVOKED.into(),
                });
                self.pty.kill_tree();
                self.shared
                    .table
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .close(self.id)
                    .ok();
                self.done = true;
            }
            // 旧接入者迟到的命令：忽略。
            Cmd::Input(..) | Cmd::Resize(..) | Cmd::Theme(..) | Cmd::Ack(..) | Cmd::Detach(..) => {}
        }
    }

    fn on_output(&mut self, bytes: &[u8]) {
        let now = self.now_ms();
        let chunk = self.engine.on_pty_output(bytes);
        let replies = self.engine.take_replies();
        if !replies.is_empty() {
            let _ = self.input.send(replies);
        }
        self.shared
            .table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .output(self.id, unix_ms());
        if let Some(cur) = &mut self.cur {
            let actions = cur.viewer.on_output(now, &chunk);
            self.run_actions(actions);
        }
        // 标题变化记进会话表。
        if let Some(title) = self.engine.emu().title() {
            self.shared
                .table
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .set_title(self.id, &title);
        }
    }

    fn on_tick(&mut self) {
        let now = self.now_ms();
        if self
            .engine
            .emu()
            .sync_deadline()
            .is_some_and(|d| Instant::now() >= d)
        {
            self.engine.emu_mut().stop_sync();
        }
        if let Some(cur) = &mut self.cur {
            let actions = cur.viewer.on_tick(now);
            self.run_actions(actions);
        }
        if self.initial_wait {
            self.initial_snapshot();
        }
        if let Some(skipped) = self.snapshot_wait {
            self.snapshot_for_catch_up(skipped);
        }
        if self.eof && self.exit.is_none() {
            let waited = self.eof_at.is_some_and(|t| t.elapsed() >= EXIT_WAIT);
            if let Some(code) = self.pty.exit_code().or(waited.then_some(0)) {
                self.exit = Some(code);
                self.shared
                    .table
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .exited(self.id, code);
                self.shared.audit("-", "shell 退出", Some(self.id));
                self.deliver_exit();
            }
        }
    }

    /// 把退出码交给接入者，之后会话就结束了。没人接入时留着，等下次接入再交。
    fn deliver_exit(&mut self) {
        let Some(code) = self.exit else { return };
        if self.cur.is_none() {
            return;
        }
        // 落后时最新的屏幕还没发给它：补一份快照再告诉它退出。
        let behind = self
            .cur
            .as_mut()
            .is_some_and(|c| c.viewer.flow().state() != peerdesk_term::flow::State::Normal);
        if behind {
            let now = self.now_ms();
            if let SnapshotResult::Ready { msg, .. } = self.engine.snapshot(now, 0) {
                self.send(msg);
            }
        }
        self.send(TermMsg::Exit { code });
        self.shared
            .table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove_exited(self.id)
            .ok();
        self.done = true;
    }
}

async fn run_actor(mut a: Actor) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            // 命令优先：输出刷屏时 Ctrl+C 也不会排在后面。
            biased;
            cmd = a.cmd_rx.recv() => match cmd {
                Some(c) => a.on_cmd(c),
                None => break,
            },
            out = a.pty_rx.recv(), if !a.eof => match out {
                Some(bytes) => a.on_output(&bytes),
                None => {
                    a.eof = true;
                    a.eof_at = Some(Instant::now());
                }
            },
            _ = tick.tick() => a.on_tick(),
        }
        if a.done {
            break;
        }
    }
    a.pty.kill_tree();
}

impl TermHost {
    fn spawn_session(
        self: &Arc<Self>,
        cols: u16,
        rows: u16,
        cell: CellSize,
        theme: Theme,
    ) -> Result<(u32, String), String> {
        let spec = self.cfg.shell.clone().unwrap_or_else(default_shell_spec);
        let dims = Dims {
            cols,
            rows,
            cell_w: cell.width,
            cell_h: cell.height,
        };
        let id = {
            let mut table = self
                .shared
                .table
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            table.open(unix_ms()).map_err(|e| e.message())?.id
        };
        let (pty, mut reader, mut writer): (Pty, Box<dyn Read + Send>, PtyWriter) =
            match Pty::spawn(&spec, dims) {
                Ok(v) => v,
                Err(e) => {
                    let _ = self
                        .shared
                        .table
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .close(id);
                    return Err(format!(
                        "启动 shell 失败（{}）：{e}。请确认被控端的账户能正常登录和使用 shell",
                        spec.program
                    ));
                }
            };
        // 读线程：有界通道，主机处理不过来时才会拖慢 shell。
        let (pty_tx, pty_rx) = mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0
                    || pty_tx
                        .blocking_send(buf.get(..n).unwrap_or_default().to_vec())
                        .is_err()
                {
                    break;
                }
            }
        });
        // 写线程。
        let (in_tx, in_rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(bytes) = in_rx.recv() {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, cmd_tx);
        let actor = Actor {
            id,
            shared: Arc::clone(&self.shared),
            engine: Engine::with_capacity(
                cols,
                rows,
                theme,
                cell,
                self.cfg.ring_capacity,
                self.cfg.history,
            ),
            pty,
            input: in_tx,
            cmd_rx,
            pty_rx,
            start: Instant::now(),
            cur: None,
            eof: false,
            eof_at: None,
            exit: None,
            initial_wait: false,
            snapshot_wait: None,
            done: false,
        };
        let host = Arc::clone(self);
        tokio::spawn(async move {
            run_actor(actor).await;
            host.sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
        });
        Ok((id, spec.program))
    }
}

async fn read_msgs(recv: &mut RecvStream, d: &mut Deframer) -> Result<Vec<TermMsg>, NetError> {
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

async fn write_msg(send: &mut SendStream, msg: &TermMsg) -> Result<(), NetError> {
    send.write_all(&msg.frame()?).await.map_err(closed)
}

async fn refuse(mut send: SendStream, reason: &str) -> Result<(), NetError> {
    let _ = write_msg(
        &mut send,
        &TermMsg::Refused {
            reason: reason.into(),
        },
    )
    .await;
    let _ = send.finish();
    Ok(())
}

/// 被控端：处理控制端打开的一条终端流（`StreamKind::Terminal` 的标记已经读掉）。
///
/// `allowed` 是这次连接的终端权限（`Permissions::terminal`），`device` 是控制端设备的指纹，
/// 只用于审计日志。
pub async fn serve(
    send: SendStream,
    recv: RecvStream,
    allowed: bool,
    device: &str,
) -> Result<(), NetError> {
    let Some(host) = installed() else {
        return refuse(send, NOT_INSTALLED).await;
    };
    serve_on(&host, send, recv, allowed, device).await
}

/// 和 [`serve`] 一样，但指定用哪个 [`TermHost`]（测试里每个用例各用各的）。
pub async fn serve_on(
    host: &Arc<TermHost>,
    mut send: SendStream,
    mut recv: RecvStream,
    allowed: bool,
    device: &str,
) -> Result<(), NetError> {
    if !allowed || !host.enabled() {
        host.shared.audit(device, "拒绝（没有终端权限）", None);
        return refuse(send, NOT_ALLOWED).await;
    }
    let mut deframer = Deframer::new();
    let mut first = read_msgs(&mut recv, &mut deframer).await?.into_iter();
    let (id, cols, rows, cell, theme, have, opened) = match first.next() {
        Some(TermMsg::List) => {
            let list = host.list();
            write_msg(&mut send, &TermMsg::Sessions { list }).await?;
            let _ = send.finish();
            return Ok(());
        }
        Some(TermMsg::Open {
            cols,
            rows,
            cell,
            theme,
        }) => {
            if host.cfg.service_mode {
                host.shared.audit(device, "拒绝（服务模式）", None);
                return refuse(send, SERVICE_MODE_REFUSAL).await;
            }
            match host.spawn_session(cols, rows, cell, theme) {
                Ok((id, shell)) => {
                    host.shared.audit(device, "打开", Some(id));
                    (id, cols, rows, cell, theme, Some(0), Some(shell))
                }
                Err(reason) => return refuse(send, &reason).await,
            }
        }
        Some(TermMsg::Attach {
            id,
            cols,
            rows,
            have,
            cell,
            theme,
        }) => {
            let known = host
                .shared
                .table
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .attach(id);
            if let Err(e) = known {
                return refuse(send, &e.message()).await;
            }
            host.shared.audit(device, "接入", Some(id));
            (id, cols, rows, cell, theme, have, None)
        }
        _ => return refuse(send, "第一条消息必须是 Open、Attach 或 List").await,
    };
    if let Some(shell) = opened {
        write_msg(
            &mut send,
            &TermMsg::Opened {
                id,
                shell,
                start: 0,
            },
        )
        .await?;
    }
    let Some(cmd) = host.session_tx(id) else {
        return refuse(
            send,
            &peerdesk_term::session::SessionError::NoSuchSession(id).message(),
        )
        .await;
    };
    let token = host.next_attach.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::unbounded_channel::<TermMsg>();
    let attach = AttachReq {
        token,
        have,
        cols,
        rows,
        cell,
        theme,
        tx,
    };
    if cmd.send(Cmd::Attach(Box::new(attach))).is_err() {
        return refuse(send, "会话已经结束").await;
    }
    // 写任务：演员发来的消息依次写进流；演员丢掉发送端（被顶掉、会话结束）就结束这条流。
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if write_msg(&mut send, &msg).await.is_err() {
                return;
            }
        }
        let _ = send.finish();
        // 给对端一点时间读完再整体关闭。
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    // 读：控制端发来的命令。
    let mut pending: Vec<TermMsg> = first.collect();
    let mut result = Ok(());
    'read: loop {
        for msg in std::mem::take(&mut pending) {
            let c = match msg {
                TermMsg::Input { bytes } => Cmd::Input(token, bytes),
                TermMsg::Resize { cols, rows, cell } => Cmd::Resize(token, cols, rows, cell),
                TermMsg::SetTheme { theme } => Cmd::Theme(token, theme),
                TermMsg::Ack { at } => Cmd::Ack(token, at),
                TermMsg::Close => {
                    host.shared.audit(device, "关闭", Some(id));
                    let _ = cmd.send(Cmd::Close);
                    break 'read;
                }
                TermMsg::Open { .. }
                | TermMsg::Attach { .. }
                | TermMsg::List
                | TermMsg::Opened { .. }
                | TermMsg::Snapshot { .. }
                | TermMsg::Output { .. }
                | TermMsg::Sessions { .. }
                | TermMsg::Exit { .. }
                | TermMsg::Refused { .. } => {
                    result = Err(NetError::Protocol("终端流里收到了不该出现的消息"));
                    break 'read;
                }
            };
            if cmd.send(c).is_err() {
                break 'read;
            }
        }
        match read_msgs(&mut recv, &mut deframer).await {
            Ok(msgs) if msgs.is_empty() => break,
            Ok(msgs) => pending = msgs,
            Err(e) => {
                result = Err(e);
                break;
            }
        }
    }
    // 脱离（不杀会话）。
    host.shared.audit(device, "脱离", Some(id));
    let _ = cmd.send(Cmd::Detach(token));
    let _ = tokio::time::timeout(Duration::from_secs(3), writer).await;
    result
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
    /// 被控端拒绝或结束，原因里写了怎么办。
    Refused(String),
    /// 流结束了（网络断开、被顶掉等）。会话在被控端还活着，可以用 [`attach`] 重新接入。
    Closed(String),
}

/// 给终端发命令的句柄，可以克隆。
#[derive(Debug, Clone)]
pub struct TermInput {
    tx: mpsc::UnboundedSender<TermMsg>,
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
    // 有界：应用处理得慢时读任务就停在这里（QUIC 的流控把压力传回主机），
    // 确认也只在事件交给应用之后才发，主机算出来的积压才是真的。
    let (ev_tx, ev_rx) = mpsc::channel::<TermEvent>(256);
    // 写：命令和确认。
    let out_tx = cmd_tx.clone();
    tokio::spawn(async move {
        let mut send = send;
        while let Some(msg) = cmd_rx.recv().await {
            if write_msg(&mut send, &msg).await.is_err() {
                break;
            }
        }
        let _ = send.finish();
    });
    // 读：事件，并按 64 KB / 50 毫秒确认收到的位置。
    tokio::spawn(async move {
        let mut recv = recv;
        let mut deframer = Deframer::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut next = 0u64;
        let mut acked = 0u64;
        let mut tick = tokio::time::interval(ACK_INTERVAL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let reason = loop {
            tokio::select! {
                read = recv.read(&mut buf) => {
                    let n = match read {
                        Ok(Some(n)) => n,
                        Ok(None) => break "流结束".to_owned(),
                        Err(e) => break e.to_string(),
                    };
                    let msgs = match deframer.push(buf.get(..n).unwrap_or_default()) {
                        Ok(m) => m,
                        Err(e) => break e.to_string(),
                    };
                    for msg in msgs {
                        let ev = match msg {
                            TermMsg::Opened { id, shell, .. } => TermEvent::Opened { id, shell },
                            TermMsg::Snapshot { at, skipped_lines, bytes } => {
                                next = at;
                                TermEvent::Snapshot { at, skipped_lines, bytes }
                            }
                            TermMsg::Output { at, bytes } => {
                                next = at.saturating_add(u64::try_from(bytes.len()).unwrap_or(0));
                                TermEvent::Output { at, bytes }
                            }
                            TermMsg::Exit { code } => TermEvent::Exit { code },
                            TermMsg::Refused { reason } => TermEvent::Refused(reason),
                            TermMsg::Open { .. }
                            | TermMsg::Attach { .. }
                            | TermMsg::List
                            | TermMsg::Sessions { .. }
                            | TermMsg::Input { .. }
                            | TermMsg::Resize { .. }
                            | TermMsg::SetTheme { .. }
                            | TermMsg::Ack { .. }
                            | TermMsg::Close => continue,
                        };
                        if ev_tx.send(ev).await.is_err() {
                            return;
                        }
                    }
                    if next.saturating_sub(acked) >= ACK_BYTES {
                        acked = next;
                        let _ = out_tx.send(TermMsg::Ack { at: next });
                    }
                }
                _ = tick.tick() => {
                    if next > acked {
                        acked = next;
                        let _ = out_tx.send(TermMsg::Ack { at: next });
                    }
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
pub async fn list(link: &Link) -> Result<Vec<SessionInfo>, NetError> {
    let (_send, mut recv) = start(link, TermMsg::List).await?;
    let mut d = Deframer::new();
    for msg in read_msgs(&mut recv, &mut d).await? {
        match msg {
            TermMsg::Sessions { list } => return Ok(list),
            TermMsg::Refused { reason } => return Err(NetError::Connect(reason)),
            TermMsg::Open { .. }
            | TermMsg::Attach { .. }
            | TermMsg::List
            | TermMsg::Opened { .. }
            | TermMsg::Snapshot { .. }
            | TermMsg::Output { .. }
            | TermMsg::Exit { .. }
            | TermMsg::Input { .. }
            | TermMsg::Resize { .. }
            | TermMsg::SetTheme { .. }
            | TermMsg::Ack { .. }
            | TermMsg::Close => {}
        }
    }
    Err(NetError::Protocol("没有收到会话列表"))
}
