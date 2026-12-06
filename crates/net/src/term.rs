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
//! 确认（`Ack`）由应用发（[`TermInput::ack`]）：意思是“我已经处理（解析进仿真器）到这里了”。
//! 主机据此算积压；应用处理得慢，积压就涨，到上限主机就跳到最新屏幕。以前在这里收到就确认，
//! 收到但还没解析的最多能攒 256 条（约 16 MB），Ctrl+C 之后屏幕要先把这些放完（实测约 1.5–1.9 秒）。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use peerdesk_term::engine::{Effect, Engine, Session};
use peerdesk_term::proto::{CellSize, Deframer, RefuseCode, SessionInfo, TermMsg, Theme};
use peerdesk_term::pty::{default_shell_spec, Dims, Pty, PtyWriter};
use peerdesk_term::session::SessionTable;
use peerdesk_term::shell::{ShellSpec, SERVICE_MODE_REFUSAL};
use quinn::{RecvStream, SendStream};
use tokio::sync::mpsc;

use crate::stream::{write_kind, StreamKind};
use crate::{Link, NetError};

/// 没有终端权限时的拒绝原因：写清楚去哪里打开。
pub const NOT_ALLOWED: &str =
    "被控端没有允许终端。请在被控端的“设置 → 远程终端”里打开“允许远程终端”，然后重试";
/// 被控端没有启用终端功能。
pub const NOT_INSTALLED: &str = "这台电脑上的被控端没有启用终端功能，请升级被控端程序";
/// 终端权限被关掉时，对已经在用的流说的话。
pub const REVOKED: &str = "被控端关闭了终端权限，会话已结束";

/// 主机定时器间隔。
const TICK: Duration = Duration::from_millis(50);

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
    /// 现在接着的终端流有几条（被控端界面据此提示“对方正在用终端”）。
    attached: AtomicUsize,
}

/// 一条流是会话当前的接入者：活着时计数加一，不再是（脱离、被顶掉、会话结束、权限收回）时减一。
struct AttachedGuard(Arc<TermHost>);

impl AttachedGuard {
    fn new(host: &Arc<TermHost>) -> Self {
        host.attached.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(host))
    }
}

impl Drop for AttachedGuard {
    fn drop(&mut self) {
        self.0.attached.fetch_sub(1, Ordering::SeqCst);
    }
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
            attached: AtomicUsize::new(0),
        })
    }

    /// 现在有几条终端流接着会话（有人正在看、能输入）。被控端的界面用它提示“对方正在用终端”。
    #[must_use]
    pub fn attached(&self) -> usize {
        self.attached.load(Ordering::SeqCst)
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

/// 会话的任务：只搬运。所有决定（谁是当前接入者、要不要发快照、落后、退出）都在
/// `peerdesk_term::engine::Session`，这里把它给出的 [`Effect`] 照着执行。
struct Actor {
    id: u32,
    shared: Arc<Shared>,
    session: Session,
    pty: Pty,
    input: std::sync::mpsc::Sender<Vec<u8>>,
    cmd_rx: mpsc::UnboundedReceiver<Cmd>,
    pty_rx: mpsc::Receiver<Vec<u8>>,
    start: Instant,
    /// 当前接入者的流。
    tx: Option<mpsc::UnboundedSender<TermMsg>>,
    done: bool,
}

impl Actor {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn table<R>(&self, f: impl FnOnce(&mut SessionTable) -> R) -> R {
        f(&mut self
            .shared
            .table
            .lock()
            .unwrap_or_else(PoisonError::into_inner))
    }

    fn apply(&mut self, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Send(m) => {
                    if let Some(tx) = &self.tx {
                        let _ = tx.send(m);
                    }
                }
                Effect::CloseViewer => self.tx = None,
                Effect::WritePty(bytes) => {
                    let _ = self.input.send(bytes);
                }
                Effect::ResizePty { cols, rows, cell } => {
                    let _ = self.pty.resize(Dims {
                        cols,
                        rows,
                        cell_w: cell.width,
                        cell_h: cell.height,
                    });
                }
                Effect::Log(line) => self.shared.note_flow(self.id, line),
                Effect::TableOutput => self.table(|t| t.output(self.id, unix_ms())),
                Effect::TableTitle(title) => self.table(|t| t.set_title(self.id, &title)),
                Effect::TableExited(code) => self.table(|t| t.exited(self.id, code)),
                Effect::TableRemoveExited => {
                    let _ = self.table(|t| t.remove_exited(self.id));
                }
                Effect::TableClose => {
                    let _ = self.table(|t| t.close(self.id));
                }
                Effect::KillTree => self.pty.kill_tree(),
                Effect::ReleasePty => self.pty.release(),
                Effect::Audit(what) => self.shared.audit("-", what, Some(self.id)),
                Effect::Done => self.done = true,
            }
        }
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        let now = self.now_ms();
        let effects = match cmd {
            Cmd::Attach(req) => {
                self.tx = Some(req.tx);
                self.session.attach(
                    now,
                    req.token,
                    req.have,
                    (req.cols, req.rows),
                    req.cell,
                    req.theme,
                )
            }
            Cmd::Input(t, bytes) => self.session.input(t, bytes),
            Cmd::Resize(t, cols, rows, cell) => self.session.resize(t, cols, rows, cell),
            Cmd::Theme(t, theme) => {
                self.session.theme(t, theme);
                Vec::new()
            }
            Cmd::Ack(t, at) => self.session.ack(now, t, at),
            Cmd::Detach(t) => self.session.detach(t),
            Cmd::Close => Session::close(),
            Cmd::Revoke => self.session.revoke(REVOKED),
        };
        self.apply(effects);
    }

    fn on_tick(&mut self) {
        let now = self.now_ms();
        let sync_expired = self
            .session
            .engine()
            .emu()
            .sync_deadline()
            .is_some_and(|d| Instant::now() >= d);
        // 以进程句柄为准：Windows 的 ConPTY 在进程退出后读线程不会 EOF。
        let exit = self
            .session
            .wants_exit_poll()
            .then(|| self.pty.exit_code())
            .flatten();
        let effects = self.session.tick(now, sync_expired, exit);
        self.apply(effects);
    }
}

async fn run_actor(mut a: Actor) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut eof = false;
    while !a.done {
        tokio::select! {
            // 命令优先：输出刷屏时 Ctrl+C 也不会排在后面。
            biased;
            cmd = a.cmd_rx.recv() => match cmd {
                Some(c) => a.on_cmd(c),
                None => break,
            },
            out = a.pty_rx.recv(), if !eof => {
                let now = a.now_ms();
                if let Some(bytes) = out {
                    let effects = a.session.pty_output(now, &bytes);
                    a.apply(effects);
                } else {
                    eof = true;
                    a.session.pty_eof(now);
                }
            },
            _ = tick.tick() => a.on_tick(),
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
    ) -> Result<(u32, String), (RefuseCode, String)> {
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
            table
                .open(unix_ms())
                .map_err(|e| (e.code(), e.message()))?
                .id
        };
        let spawned: Result<(Pty, Box<dyn Read + Send>, PtyWriter), String> =
            Pty::spawn(&spec, dims).map_err(|e| {
                format!(
                    "启动 shell 失败（{}）：{e}。请确认被控端的账户能正常登录和使用 shell",
                    spec.program
                )
            });
        let (pty, mut reader, mut writer) = match spawned {
            Ok(v) => v,
            Err(reason) => {
                let _ = self
                    .shared
                    .table
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .close(id);
                return Err((RefuseCode::ShellFailed, reason));
            }
        };
        // 读线程：有界通道，主机处理不过来时才会拖慢 shell。
        let (pty_tx, pty_rx) = mpsc::channel::<Vec<u8>>(64);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            // 读到 EOF、出错（shell 那一端关了）或者演员已经不收了就结束。
            let _ = std::iter::from_fn(|| match reader.read(&mut buf) {
                Ok(n) if n > 0 => Some(buf.get(..n).unwrap_or_default().to_vec()),
                Ok(_) | Err(_) => None,
            })
            .try_for_each(|chunk| pty_tx.blocking_send(chunk));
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
        let engine = Engine::with_capacity(
            cols,
            rows,
            theme,
            cell,
            self.cfg.ring_capacity,
            self.cfg.history,
        );
        let actor = Actor {
            id,
            shared: Arc::clone(&self.shared),
            session: Session::new(engine),
            pty,
            input: in_tx,
            cmd_rx,
            pty_rx,
            start: Instant::now(),
            tx: None,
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

async fn refuse(mut send: SendStream, code: RefuseCode, reason: &str) -> Result<(), NetError> {
    let _ = write_msg(
        &mut send,
        &TermMsg::Refused {
            code,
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
    activity: &crate::flow::Activity,
) -> Result<(), NetError> {
    let Some(host) = installed() else {
        return refuse(send, RefuseCode::Unavailable, NOT_INSTALLED).await;
    };
    serve_watched(&host, send, recv, allowed, device, activity.clone()).await
}

/// 和 [`serve`] 一样，但指定用哪个 [`TermHost`]（测试里每个用例各用各的）。
pub async fn serve_on(
    host: &Arc<TermHost>,
    send: SendStream,
    recv: RecvStream,
    allowed: bool,
    device: &str,
) -> Result<(), NetError> {
    serve_watched(
        host,
        send,
        recv,
        allowed,
        device,
        crate::flow::Activity::default(),
    )
    .await
}

/// 同 [`serve_on`]，每次写终端输出时记进 `activity`（同一对端的文件据此降低排队目标，回显不排在文件后面）。
async fn serve_watched(
    host: &Arc<TermHost>,
    mut send: SendStream,
    mut recv: RecvStream,
    allowed: bool,
    device: &str,
    activity: crate::flow::Activity,
) -> Result<(), NetError> {
    if !allowed || !host.enabled() {
        host.shared.audit(device, "拒绝（没有终端权限）", None);
        return refuse(send, RefuseCode::NoPermission, NOT_ALLOWED).await;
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
                return refuse(send, RefuseCode::ServiceMode, SERVICE_MODE_REFUSAL).await;
            }
            match host.spawn_session(cols, rows, cell, theme) {
                Ok((id, shell)) => {
                    host.shared.audit(device, "打开", Some(id));
                    (id, cols, rows, cell, theme, Some(0), Some(shell))
                }
                Err((code, reason)) => return refuse(send, code, &reason).await,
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
            host.shared.audit(device, "接入", Some(id));
            (id, cols, rows, cell, theme, have, None)
        }
        _ => {
            return refuse(
                send,
                RefuseCode::Other,
                "第一条消息必须是 Open、Attach 或 List",
            )
            .await
        }
    };
    // 这条流从这里起算接入者（写任务结束时计数减一）。要在发 `Opened` 之前加：控制端看到 `Opened`
    // 时被控端的“对方正在用终端”必须已经亮了。会话不存在时随着返回撤销。
    let attached = AttachedGuard::new(host);
    if let Some(shell) = opened {
        let opened = TermMsg::Opened {
            id,
            shell,
            start: 0,
        };
        write_msg(&mut send, &opened).await?;
    }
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
    // 会话不存在（或者刚好结束）：同一个原因，告诉怎么办。
    let Some(cmd) = host
        .session_tx(id)
        .filter(|c| c.send(Cmd::Attach(Box::new(attach))).is_ok())
    else {
        let err = peerdesk_term::session::SessionError::NoSuchSession(id);
        return refuse(send, err.code(), &err.message()).await;
    };
    // 写任务：演员发来的消息依次写进流；演员丢掉发送端（被顶掉、会话结束）就结束这条流。
    // 写失败说明对端已经走了，读那一头很快会发现并脱离，这里只管把队列排空。
    let writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if matches!(msg, TermMsg::Output { .. }) {
                activity.touch(crate::node::process_now());
            }
            let _ = write_msg(&mut send, &msg).await;
        }
        drop(attached);
        let _ = send.finish();
        // 给对端一点时间读完再整体关闭。
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    // 读：控制端发来的命令。
    let mut pending: Vec<TermMsg> = first.collect();
    let mut result = Ok(());
    'read: loop {
        for msg in std::mem::take(&mut pending) {
            match step(token, msg) {
                Step::Command(c) => {
                    // 演员已经结束的话，下一次读流也会结束，这里不用单独处理。
                    let _ = cmd.send(c);
                }
                Step::CloseSession => {
                    host.shared.audit(device, "关闭", Some(id));
                    let _ = cmd.send(Cmd::Close);
                    break 'read;
                }
                Step::Unexpected => {
                    result = Err(NetError::Protocol("终端流里收到了不该出现的消息"));
                    break 'read;
                }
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

/// 控制端的一条消息该怎么处理。
#[derive(Debug)]
enum Step {
    Command(Cmd),
    CloseSession,
    /// 只有被控端才该发的消息：断开这条流。
    Unexpected,
}

fn step(token: u64, msg: TermMsg) -> Step {
    match msg {
        TermMsg::Input { bytes } => Step::Command(Cmd::Input(token, bytes)),
        TermMsg::Resize { cols, rows, cell } => Step::Command(Cmd::Resize(token, cols, rows, cell)),
        TermMsg::SetTheme { theme } => Step::Command(Cmd::Theme(token, theme)),
        TermMsg::Ack { at } => Step::Command(Cmd::Ack(token, at)),
        TermMsg::Close => Step::CloseSession,
        TermMsg::Open { .. }
        | TermMsg::Attach { .. }
        | TermMsg::List
        | TermMsg::Opened { .. }
        | TermMsg::Snapshot { .. }
        | TermMsg::Output { .. }
        | TermMsg::Sessions { .. }
        | TermMsg::Exit { .. }
        | TermMsg::Refused { .. } => Step::Unexpected,
    }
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
fn to_event(msg: TermMsg) -> Option<TermEvent> {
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
fn sessions_reply(msgs: Vec<TermMsg>) -> Result<Vec<SessionInfo>, ListError> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn every_message() -> Vec<TermMsg> {
        vec![
            TermMsg::Open {
                cols: 1,
                rows: 1,
                cell: CellSize::default(),
                theme: Theme::default(),
            },
            TermMsg::Attach {
                id: 1,
                cols: 1,
                rows: 1,
                have: None,
                cell: CellSize::default(),
                theme: Theme::default(),
            },
            TermMsg::List,
            TermMsg::Opened {
                id: 1,
                shell: "sh".into(),
                start: 0,
            },
            TermMsg::Snapshot {
                at: 5,
                skipped_lines: 2,
                bytes: vec![1],
            },
            TermMsg::Output {
                at: 7,
                bytes: vec![1, 2],
            },
            TermMsg::Sessions { list: vec![] },
            TermMsg::Exit { code: 3 },
            TermMsg::Input { bytes: vec![1] },
            TermMsg::Resize {
                cols: 1,
                rows: 1,
                cell: CellSize::default(),
            },
            TermMsg::SetTheme {
                theme: Theme::default(),
            },
            TermMsg::Ack { at: 9 },
            TermMsg::Close,
            TermMsg::Refused {
                code: RefuseCode::NoPermission,
                reason: "no".into(),
            },
        ]
    }

    #[test]
    fn controller_messages_become_commands_and_host_messages_are_unexpected() {
        let kinds: Vec<&str> = every_message()
            .into_iter()
            .map(|m| match step(1, m) {
                Step::Command(_) => "cmd",
                Step::CloseSession => "close",
                Step::Unexpected => "bad",
            })
            .collect();
        assert_eq!(
            kinds,
            vec![
                "bad", "bad", "bad", "bad", "bad", "bad", "bad", "bad", "cmd", "cmd", "cmd", "cmd",
                "close", "bad"
            ]
        );
    }

    #[test]
    fn host_messages_become_events_and_the_rest_are_ignored() {
        let events: Vec<Option<TermEvent>> = every_message().into_iter().map(to_event).collect();
        assert_eq!(events.iter().filter(|e| e.is_some()).count(), 5);
        assert!(matches!(&events[3], Some(TermEvent::Opened { id: 1, .. })));
        assert!(matches!(
            &events[4],
            Some(TermEvent::Snapshot {
                at: 5,
                skipped_lines: 2,
                ..
            })
        ));
        assert!(matches!(&events[5], Some(TermEvent::Output { at: 7, .. })));
        assert_eq!(events[7], Some(TermEvent::Exit { code: 3 }));
        assert_eq!(
            events[13],
            Some(TermEvent::Refused {
                code: RefuseCode::NoPermission,
                reason: "no".into()
            })
        );
    }

    #[test]
    fn list_reply_is_the_sessions_or_the_refusal() {
        assert_eq!(
            sessions_reply(vec![TermMsg::List, TermMsg::Sessions { list: vec![] }]).unwrap(),
            vec![]
        );
        let refused = sessions_reply(vec![TermMsg::Refused {
            code: RefuseCode::NoPermission,
            reason: "no".into(),
        }]);
        assert!(matches!(
            &refused,
            Err(ListError::Refused { code: RefuseCode::NoPermission, reason }) if reason == "no"
        ));
        assert_eq!(refused.unwrap_err().to_string(), "no");
        let bad = sessions_reply(vec![TermMsg::Close]);
        assert!(matches!(bad, Err(ListError::Net(NetError::Protocol(_)))));
        assert!(!bad.unwrap_err().to_string().is_empty());
        assert!(matches!(
            sessions_reply(vec![]),
            Err(ListError::Net(NetError::Protocol(_)))
        ));
        assert!(matches!(
            ListError::from(NetError::Protocol("x")),
            ListError::Net(_)
        ));
    }

    #[test]
    fn input_is_split_to_the_message_limit() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let input = TermInput { tx };
        input.input(&vec![b'a'; peerdesk_term::proto::MAX_INPUT * 2 + 1]);
        let mut sizes = Vec::new();
        while let Ok(TermMsg::Input { bytes }) = rx.try_recv() {
            sizes.push(bytes.len());
        }
        assert_eq!(
            sizes,
            vec![
                peerdesk_term::proto::MAX_INPUT,
                peerdesk_term::proto::MAX_INPUT,
                1
            ]
        );
    }

    #[test]
    fn flow_log_is_capped() {
        let shared = Shared {
            table: Mutex::new(SessionTable::new()),
            enabled: AtomicBool::new(true),
            flow_log: Mutex::new(Vec::new()),
            audit_dir: None,
        };
        for i in 0..1100 {
            shared.note_flow(1, format!("{i}"));
        }
        let log = shared.flow_log.lock().unwrap();
        assert_eq!(log.len(), 1000);
        assert!(log[0].ends_with("100"));
    }
}
