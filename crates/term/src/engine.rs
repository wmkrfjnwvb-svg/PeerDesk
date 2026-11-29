//! 主机侧一个终端会话的逻辑（不含 PTY 和网络）：
//! PTY 输出 → 仿真器 → 环形缓冲 →（每条流一个 [`Viewer`]，带背压状态机）→ 消息。
//!
//! - [`Engine`]：一个会话一份。喂 PTY 输出，维护仿真器和环形缓冲，回答重新接入（精确续传还是快照）。
//! - [`Viewer`]：一条流一份。决定每段输出发不发（背压），落后时要快照，处理 `Ack`。
//!
//! 网络层只做搬运：读 PTY 的线程调用 [`Engine::on_pty_output`]，把结果交给当前流的 [`Viewer`]，
//! 把 `Viewer` 返回的消息写进流；收到 `Ack` 调用 [`Viewer::on_ack`]。

use crate::emu::{Emu, DEFAULT_HISTORY};
use crate::exit::ExitWatch;
use crate::flow::{count_lines, Decision, Flow, OutputDecision, Transition};
use crate::proto::{CellSize, TermMsg, Theme, MAX_OUTPUT};
use crate::ring::{Ring, DEFAULT_CAPACITY};
use crate::snapshot::{snapshot, SnapshotOptions};

/// 序列号不明时最多等多久再发快照（毫秒）。
pub const UNKNOWN_TAIL_WAIT_MS: u64 = 1000;

/// PTY 新来的一批输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    /// 第一个字节的序号。
    pub at: u64,
    /// 字节。
    pub bytes: Vec<u8>,
    /// 这批输出里有一个超长序列（大段 OSC 52、内嵌图片）结束了，结束位置是这个序号。
    pub overlong_end: Option<u64>,
}

/// 重新接入时的安排。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attach {
    /// 精确续传：缓冲里有 `have` 之后的全部输出。
    Resume {
        /// 从 `have` 起的输出，按 [`MAX_OUTPUT`] 切块。
        chunks: Vec<Vec<u8>>,
        /// 第一块的序号。
        from: u64,
    },
    /// 不能精确续传：发快照。
    Snapshot,
}

/// 做快照的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotResult {
    /// 现在不能做：字节流正停在一个还没结束的超长序列中间，再等等（最多
    /// [`UNKNOWN_TAIL_WAIT_MS`]）。
    Wait,
    /// 快照消息，和快照之后的输出从哪里开始。
    Ready {
        /// 要发的 `Snapshot` 消息。
        msg: TermMsg,
        /// 等了很久还没结束的超长序列：快照照发，输出要等它结束之后才继续（记日志）。
        gave_up_on_tail: bool,
    },
}

/// 一个终端会话的主机侧状态。
#[derive(Debug)]
pub struct Engine {
    emu: Emu,
    ring: Ring,
    unknown_since: Option<u64>,
}

impl Engine {
    /// 新会话。
    #[must_use]
    pub fn new(cols: u16, rows: u16, theme: Theme, cell: CellSize) -> Self {
        Self::with_capacity(cols, rows, theme, cell, DEFAULT_CAPACITY, DEFAULT_HISTORY)
    }

    /// 指定环形缓冲容量和 scrollback 行数（测试用）。
    #[must_use]
    pub fn with_capacity(
        cols: u16,
        rows: u16,
        theme: Theme,
        cell: CellSize,
        ring: usize,
        history: usize,
    ) -> Self {
        let mut emu = Emu::new(cols, rows, history);
        emu.set_theme(theme);
        emu.set_cell_size(cell);
        Self {
            emu,
            ring: Ring::new(ring, 0),
            unknown_since: None,
        }
    }

    /// 下一个输出字节的序号。
    #[must_use]
    pub fn end(&self) -> u64 {
        self.ring.end()
    }

    /// 仿真器（只读）：标题等。
    #[must_use]
    pub const fn emu(&self) -> &Emu {
        &self.emu
    }

    /// 仿真器（可写）：同步更新超时时调用 `stop_sync`。
    pub fn emu_mut(&mut self) -> &mut Emu {
        &mut self.emu
    }

    /// 改大小和格子像素大小。
    pub fn resize(&mut self, cols: u16, rows: u16, cell: CellSize) {
        self.emu.set_cell_size(cell);
        self.emu.resize(cols, rows);
    }

    /// 换配色。
    pub fn set_theme(&mut self, theme: Theme) {
        self.emu.set_theme(theme);
    }

    /// 取走仿真器要写回 PTY 的回复。
    pub fn take_replies(&mut self) -> Vec<u8> {
        self.emu.take_replies()
    }

    /// PTY 有了新输出：喂仿真器、进环形缓冲。
    pub fn on_pty_output(&mut self, bytes: &[u8]) -> Chunk {
        self.emu.feed(bytes);
        let at = self.ring.push(bytes);
        let overlong_end = self.emu.take_overlong_end();
        if overlong_end.is_some() {
            self.unknown_since = None;
        }
        Chunk {
            at,
            bytes: bytes.to_vec(),
            overlong_end,
        }
    }

    /// 重新接入：`have` 是控制端已经有的下一个序号。
    #[must_use]
    pub fn attach(&self, have: Option<u64>) -> Attach {
        match have.and_then(|h| self.ring.since(h).map(|r| (h, r))) {
            Some((from, resume)) => Attach::Resume {
                chunks: resume.chunks(MAX_OUTPUT),
                from,
            },
            None => Attach::Snapshot,
        }
    }

    /// 做快照。`skipped_lines` 是因为跟不上而跳过的行数（第一次接入时为 0）。
    ///
    /// 字节流正停在超长序列中间时返回 [`SnapshotResult::Wait`]，调用者过一会儿（比如每 50 毫秒）
    /// 再来；等够 [`UNKNOWN_TAIL_WAIT_MS`] 还不行就照发，输出等序列结束再继续。
    pub fn snapshot(&mut self, now_ms: u64, skipped_lines: u64) -> SnapshotResult {
        let snap = snapshot(&mut self.emu, &SnapshotOptions::default());
        let end = self.ring.end();
        let (at, gave_up) = match snap.pending {
            Some(pending) => {
                self.unknown_since = None;
                (
                    end.saturating_sub(u64::try_from(pending).unwrap_or(0)),
                    false,
                )
            }
            None => {
                let since = *self.unknown_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) < UNKNOWN_TAIL_WAIT_MS {
                    return SnapshotResult::Wait;
                }
                (end, true)
            }
        };
        SnapshotResult::Ready {
            msg: TermMsg::Snapshot {
                at,
                skipped_lines: u32::try_from(skipped_lines).unwrap_or(u32::MAX),
                bytes: snap.bytes,
            },
            gave_up_on_tail: gave_up,
        }
    }
}

/// 要交给调用者的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// 写进流。
    Send(TermMsg),
    /// 需要快照：调用 [`Engine::snapshot`]，把结果交给 [`Viewer::snapshot_sent`]。
    NeedSnapshot {
        /// 跳过的行数。
        skipped_lines: u64,
    },
    /// 流死了：关掉它（会话不受影响）。
    Stalled,
}

/// 一条流的发送状态。
#[derive(Debug)]
pub struct Viewer {
    flow: Flow,
    /// 快照没发完整之前（超长序列还没结束）输出一律不发。
    wait_overlong: bool,
    /// 到这个序号之前的输出不发（超长序列结束之前的部分）。
    skip_before: u64,
}

impl Viewer {
    /// 新建。
    #[must_use]
    pub const fn new(now_ms: u64) -> Self {
        Self {
            flow: Flow::new(now_ms),
            wait_overlong: false,
            skip_before: 0,
        }
    }

    /// 背压状态机（读日志、状态）。
    pub fn flow(&mut self) -> &mut Flow {
        &mut self.flow
    }

    /// 取走背压状态转换日志。
    pub fn take_log(&mut self) -> Vec<Transition> {
        self.flow.take_log()
    }

    fn emit(&mut self, now_ms: u64, at: u64, bytes: &[u8]) -> Vec<Action> {
        let lines = count_lines(bytes);
        match self.flow.on_output(now_ms, bytes.len(), lines) {
            OutputDecision::Skip => Vec::new(),
            OutputDecision::Send => bytes
                .chunks(MAX_OUTPUT)
                .scan(at, |pos, c| {
                    let a = *pos;
                    *pos += u64::try_from(c.len()).unwrap_or(0);
                    Some(Action::Send(TermMsg::Output {
                        at: a,
                        bytes: c.to_vec(),
                    }))
                })
                .collect(),
        }
    }

    /// 接入时精确续传的那些块（计入积压，基准是 `from`）。
    pub fn on_resume(&mut self, now_ms: u64, from: u64, chunks: &[Vec<u8>]) -> Vec<Action> {
        self.flow.set_base(from);
        let mut at = from;
        let mut out = Vec::new();
        for c in chunks {
            out.extend(self.emit(now_ms, at, c));
            at += u64::try_from(c.len()).unwrap_or(0);
        }
        out
    }

    /// 接入时直接发快照。
    pub fn on_initial_snapshot(
        &mut self,
        now_ms: u64,
        msg: TermMsg,
        gave_up_on_tail: bool,
    ) -> Vec<Action> {
        self.note_snapshot(now_ms, &msg, true);
        self.wait_overlong = gave_up_on_tail;
        vec![Action::Send(msg)]
    }

    fn note_snapshot(&mut self, now_ms: u64, msg: &TermMsg, initial: bool) {
        if let TermMsg::Snapshot { at, bytes, .. } = msg {
            if initial {
                self.flow.on_initial_snapshot(now_ms, bytes.len(), *at);
            } else {
                self.flow.on_snapshot_queued(now_ms, bytes.len(), *at);
            }
        }
    }

    /// PTY 有了新输出（`chunk` 来自 [`Engine::on_pty_output`]）。
    pub fn on_output(&mut self, now_ms: u64, chunk: &Chunk) -> Vec<Action> {
        if let Some(end) = chunk.overlong_end {
            // 超长序列结束了：从这里开始继续发。
            self.wait_overlong = false;
            self.skip_before = end;
        }
        if self.wait_overlong {
            return Vec::new();
        }
        let len = u64::try_from(chunk.bytes.len()).unwrap_or(0);
        let chunk_end = chunk.at.saturating_add(len);
        if chunk_end <= self.skip_before {
            return Vec::new();
        }
        let skip = usize::try_from(self.skip_before.saturating_sub(chunk.at)).unwrap_or(0);
        let from = chunk.at + u64::try_from(skip).unwrap_or(0);
        let bytes = chunk.bytes.get(skip..).unwrap_or_default();
        self.emit(now_ms, from, bytes)
    }

    fn actions(decision: Option<Decision>) -> Vec<Action> {
        match decision {
            Some(Decision::SendSnapshot { skipped_lines, .. }) => {
                vec![Action::NeedSnapshot { skipped_lines }]
            }
            Some(Decision::Stalled) => vec![Action::Stalled],
            None => Vec::new(),
        }
    }

    /// 控制端发来 `Ack`。
    pub fn on_ack(&mut self, now_ms: u64, at: u64) -> Vec<Action> {
        Self::actions(self.flow.on_ack(now_ms, at))
    }

    /// 定时调用（比如每 50 毫秒）。
    pub fn on_tick(&mut self, now_ms: u64) -> Vec<Action> {
        Self::actions(self.flow.on_tick(now_ms))
    }

    /// 补发的快照已经交给流。`gave_up_on_tail` 来自 [`SnapshotResult::Ready`]。
    pub fn snapshot_sent(
        &mut self,
        now_ms: u64,
        msg: TermMsg,
        gave_up_on_tail: bool,
    ) -> Vec<Action> {
        self.note_snapshot(now_ms, &msg, false);
        self.wait_overlong = gave_up_on_tail;
        vec![Action::Send(msg)]
    }
}

/// 会话要交给外面执行的事（写流、写 PTY、更新会话表、记日志……）。
/// [`Session`] 只做决定、不碰 IO，网络层的演员只照着执行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// 发给当前接入者。
    Send(TermMsg),
    /// 关掉当前接入者的流（脱离或没进展）；会话不受影响。
    CloseViewer,
    /// 写给 shell（键盘输入，或仿真器的回复）。
    WritePty(Vec<u8>),
    /// 改 PTY 的大小。
    ResizePty {
        /// 列数。
        cols: u16,
        /// 行数。
        rows: u16,
        /// 格子像素大小。
        cell: CellSize,
    },
    /// 一行日志（背压转换、放弃等，带结论）。
    Log(String),
    /// 会话有了输出（更新最近输出时间）。
    TableOutput,
    /// 标题变了。
    TableTitle(String),
    /// shell 退出了。
    TableExited(i32),
    /// 退出码已经交给控制端：从会话表移除。
    TableRemoveExited,
    /// 会话结束：从会话表移除。
    TableClose,
    /// 杀掉 shell 的整个进程树。
    KillTree,
    /// 释放 PTY（Windows 的 ConPTY 要靠这个才会让读线程结束）；进程已经退出、输出也读完了。
    ReleasePty,
    /// 审计日志。
    Audit(&'static str),
    /// 会话结束，任务可以退出了。
    Done,
}

/// 快照之后的输出从哪个序号接着发。
const fn snapshot_at(msg: &TermMsg) -> u64 {
    if let TermMsg::Snapshot { at, .. } = msg {
        *at
    } else {
        0
    }
}

/// 接入者。
#[derive(Debug)]
struct Current {
    token: u64,
    viewer: Viewer,
}

/// 一个会话的全部决定：把 [`Engine`] 和当前接入者的 [`Viewer`] 合在一起，
/// 事件进来（命令、PTY 输出、定时），效果出去（[`Effect`]）。
#[derive(Debug)]
pub struct Session {
    engine: Engine,
    cur: Option<Current>,
    exit: Option<i32>,
    watch: ExitWatch,
    /// 接入时需要的快照还在等（流停在超长序列中间）。
    initial_wait: bool,
    /// 落后补快照还在等。
    snapshot_wait: Option<u64>,
    title: Option<String>,
}

impl Session {
    /// 新会话。
    #[must_use]
    pub fn new(engine: Engine) -> Self {
        Self {
            engine,
            cur: None,
            exit: None,
            watch: ExitWatch::new(),
            initial_wait: false,
            snapshot_wait: None,
            title: None,
        }
    }

    /// 仿真器（只读）。
    #[must_use]
    pub const fn engine(&self) -> &Engine {
        &self.engine
    }

    fn is_current(&self, token: u64) -> bool {
        self.cur.as_ref().is_some_and(|c| c.token == token)
    }

    fn flow_log(&mut self, out: &mut Vec<Effect>) {
        if let Some(cur) = &mut self.cur {
            for t in cur.viewer.take_log() {
                out.push(Effect::Log(format!(
                    "{} → {}：{}",
                    t.from.name(),
                    t.to.name(),
                    t.conclusion
                )));
            }
        }
    }

    fn run(&mut self, now_ms: u64, actions: Vec<Action>, out: &mut Vec<Effect>) {
        for a in actions {
            match a {
                Action::Send(m) => out.push(Effect::Send(m)),
                Action::NeedSnapshot { skipped_lines } => {
                    self.catch_up_snapshot(now_ms, skipped_lines, out);
                }
                Action::Stalled => {
                    out.push(Effect::Log("这条流没有进展，关闭它（会话继续）".into()));
                    self.cur = None;
                    out.push(Effect::CloseViewer);
                }
            }
        }
        self.flow_log(out);
    }

    fn catch_up_snapshot(&mut self, now_ms: u64, skipped_lines: u64, out: &mut Vec<Effect>) {
        match self.engine.snapshot(now_ms, skipped_lines) {
            SnapshotResult::Wait => self.snapshot_wait = Some(skipped_lines),
            SnapshotResult::Ready {
                msg,
                gave_up_on_tail,
            } => {
                self.snapshot_wait = None;
                if gave_up_on_tail {
                    out.push(Effect::Log(
                        "字节流停在一个超过 64 KB 的序列中间，等了 1 秒仍未结束：快照照发，\
                         输出从这个序列结束之后继续（只丢这个序列自己的效果）"
                            .into(),
                    ));
                }
                let at = snapshot_at(&msg);
                let mut actions = self
                    .cur
                    .as_mut()
                    .map(|c| c.viewer.snapshot_sent(now_ms, msg, gave_up_on_tail))
                    .unwrap_or_default();
                if !gave_up_on_tail {
                    self.snapshot_tail(now_ms, at, &mut actions);
                }
                self.run(now_ms, actions, out);
            }
        }
    }

    /// 快照截在没结束的序列开头之前（`at` 比环形缓冲的结尾早）：这半截从环形缓冲里补发，
    /// 控制端解析完和主机停在同一个状态。接入时、落后补快照时都要。
    fn snapshot_tail(&mut self, now_ms: u64, at: u64, actions: &mut Vec<Action>) {
        if let (Attach::Resume { chunks, from }, Some(cur)) =
            (self.engine.attach(Some(at)), &mut self.cur)
        {
            actions.extend(cur.viewer.on_resume(now_ms, from, &chunks));
        }
    }

    fn initial_snapshot(&mut self, now_ms: u64, out: &mut Vec<Effect>) {
        match self.engine.snapshot(now_ms, 0) {
            SnapshotResult::Wait => self.initial_wait = true,
            SnapshotResult::Ready {
                msg,
                gave_up_on_tail,
            } => {
                self.initial_wait = false;
                let at = snapshot_at(&msg);
                let mut actions = self
                    .cur
                    .as_mut()
                    .map(|c| c.viewer.on_initial_snapshot(now_ms, msg, gave_up_on_tail))
                    .unwrap_or_default();
                if !gave_up_on_tail {
                    self.snapshot_tail(now_ms, at, &mut actions);
                }
                self.run(now_ms, actions, out);
            }
        }
    }

    /// 控制端接入（新开或重新接入）。顶掉旧的接入者。
    #[allow(clippy::too_many_arguments)]
    pub fn attach(
        &mut self,
        now_ms: u64,
        token: u64,
        have: Option<u64>,
        size: (u16, u16),
        cell: CellSize,
        theme: Theme,
    ) -> Vec<Effect> {
        let mut out = Vec::new();
        self.engine.resize(size.0, size.1, cell);
        self.engine.set_theme(theme);
        out.push(Effect::ResizePty {
            cols: size.0,
            rows: size.1,
            cell,
        });
        self.cur = Some(Current {
            token,
            viewer: Viewer::new(now_ms),
        });
        self.initial_wait = false;
        self.snapshot_wait = None;
        let actions = match self.engine.attach(have) {
            Attach::Resume { chunks, from } => self
                .cur
                .as_mut()
                .map(|c| c.viewer.on_resume(now_ms, from, &chunks))
                .unwrap_or_default(),
            Attach::Snapshot => {
                self.initial_snapshot(now_ms, &mut out);
                Vec::new()
            }
        };
        self.run(now_ms, actions, &mut out);
        self.deliver_exit(now_ms, &mut out);
        out
    }

    /// 键盘输入（只认当前接入者）。
    #[must_use]
    pub fn input(&self, token: u64, bytes: Vec<u8>) -> Vec<Effect> {
        if self.is_current(token) {
            vec![Effect::WritePty(bytes)]
        } else {
            Vec::new()
        }
    }

    /// 窗口大小变了。
    pub fn resize(&mut self, token: u64, cols: u16, rows: u16, cell: CellSize) -> Vec<Effect> {
        if !self.is_current(token) {
            return Vec::new();
        }
        self.engine.resize(cols, rows, cell);
        vec![Effect::ResizePty { cols, rows, cell }]
    }

    /// 换配色。
    pub fn theme(&mut self, token: u64, theme: Theme) {
        if self.is_current(token) {
            self.engine.set_theme(theme);
        }
    }

    /// 控制端的确认。
    pub fn ack(&mut self, now_ms: u64, token: u64, at: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.is_current(token) {
            let actions = self
                .cur
                .as_mut()
                .map(|c| c.viewer.on_ack(now_ms, at))
                .unwrap_or_default();
            self.run(now_ms, actions, &mut out);
        }
        out
    }

    /// 控制端脱离（不杀会话）。
    pub fn detach(&mut self, token: u64) -> Vec<Effect> {
        if self.is_current(token) {
            self.cur = None;
            vec![Effect::CloseViewer]
        } else {
            Vec::new()
        }
    }

    /// 控制端要求结束会话。
    #[must_use]
    pub fn close() -> Vec<Effect> {
        vec![Effect::KillTree, Effect::TableClose, Effect::Done]
    }

    /// 权限被收回：告诉接入者，结束会话。
    #[must_use]
    pub fn revoke(&self, reason: &str) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.cur.is_some() {
            out.push(Effect::Send(TermMsg::Refused {
                code: crate::proto::RefuseCode::Revoked,
                reason: reason.into(),
            }));
        }
        out.extend(Self::close());
        out
    }

    /// PTY 有了新输出。
    pub fn pty_output(&mut self, now_ms: u64, bytes: &[u8]) -> Vec<Effect> {
        let mut out = Vec::new();
        self.watch.on_output(now_ms);
        let chunk = self.engine.on_pty_output(bytes);
        let replies = self.engine.take_replies();
        if !replies.is_empty() {
            out.push(Effect::WritePty(replies));
        }
        out.push(Effect::TableOutput);
        // 快照还在等（字节流停在超长序列中间）：等到的快照会包含这段输出，不单独发。单独发的话
        // 它的序号在快照之前，确认到快照时不算排空，积压就一直减不下来。
        let snapshot_pending = self.initial_wait || self.snapshot_wait.is_some();
        if let (Some(cur), false) = (&mut self.cur, snapshot_pending) {
            let actions = cur.viewer.on_output(now_ms, &chunk);
            self.run(now_ms, actions, &mut out);
        }
        let title = self.engine.emu().title();
        if title != self.title {
            if let Some(t) = &title {
                out.push(Effect::TableTitle(t.clone()));
            }
            self.title = title;
        }
        out
    }

    /// PTY 的输出读完了（shell 那一端关了）。
    pub fn pty_eof(&mut self, now_ms: u64) {
        self.watch.on_eof(now_ms);
    }

    /// 要不要去问 PTY 拿退出码。
    #[must_use]
    pub const fn wants_exit_poll(&self) -> bool {
        self.watch.wants_poll()
    }

    /// 定时（比如每 50 毫秒）。`sync_expired`：同步更新的等待超时了；`exit_code`：向 PTY 问到的退出码。
    pub fn tick(&mut self, now_ms: u64, sync_expired: bool, exit_code: Option<i32>) -> Vec<Effect> {
        let mut out = Vec::new();
        if sync_expired {
            self.engine.emu_mut().stop_sync();
        }
        let actions = self
            .cur
            .as_mut()
            .map(|c| c.viewer.on_tick(now_ms))
            .unwrap_or_default();
        self.run(now_ms, actions, &mut out);
        if self.initial_wait {
            self.initial_snapshot(now_ms, &mut out);
        }
        if let Some(skipped) = self.snapshot_wait {
            self.catch_up_snapshot(now_ms, skipped, &mut out);
        }
        if let Some(v) = self.watch.poll(now_ms, exit_code) {
            if v.release {
                out.push(Effect::ReleasePty);
            }
            self.exit = Some(v.code);
            out.push(Effect::TableExited(v.code));
            out.push(Effect::Audit("shell 退出"));
            self.deliver_exit(now_ms, &mut out);
        }
        out
    }

    /// 把退出码交给接入者，之后会话就结束了。没人接入时留着，等下次接入再交。
    fn deliver_exit(&mut self, now_ms: u64, out: &mut Vec<Effect>) {
        let (Some(code), Some(cur)) = (self.exit, self.cur.as_mut()) else {
            return;
        };
        // 落后时最新的屏幕还没发给它：补一份快照再告诉它退出。
        if cur.viewer.flow().state() != crate::flow::State::Normal {
            if let SnapshotResult::Ready { msg, .. } = self.engine.snapshot(now_ms, 0) {
                out.push(Effect::Send(msg));
            }
        }
        out.push(Effect::Send(TermMsg::Exit { code }));
        out.push(Effect::TableRemoveExited);
        out.push(Effect::Done);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::State;
    use crate::oracle::diff;

    fn engine() -> Engine {
        Engine::with_capacity(40, 10, Theme::default(), CellSize::default(), 4096, 1000)
    }

    /// 模拟控制端：按收到的消息喂自己的仿真器，记下下一个想要的序号。
    struct Controller {
        emu: Emu,
        next: u64,
    }

    impl Controller {
        fn new() -> Self {
            Self {
                emu: Emu::new(40, 10, 1000),
                next: 0,
            }
        }

        fn apply(&mut self, msg: &TermMsg) {
            if let TermMsg::Snapshot { at, bytes, .. } = msg {
                self.emu.feed(bytes);
                self.next = *at;
            } else if let TermMsg::Output { at, bytes } = msg {
                assert!(*at >= self.next, "输出序号倒退：{at} < {}", self.next);
                self.emu.feed(bytes);
                self.next = at + u64::try_from(bytes.len()).unwrap();
            } else {
                panic!("不该收到 {msg:?}");
            }
        }
    }

    fn deliver(c: &mut Controller, actions: &[Action]) {
        for a in actions {
            if let Action::Send(m) = a {
                c.apply(m);
            }
        }
    }

    /// 要快照的结果必须是现成的。
    fn ready(r: SnapshotResult) -> (TermMsg, bool) {
        assert!(r != SnapshotResult::Wait, "快照应该现成");
        if let SnapshotResult::Ready {
            msg,
            gave_up_on_tail,
        } = r
        {
            (msg, gave_up_on_tail)
        } else {
            (TermMsg::Close, false)
        }
    }

    fn resume(a: Attach) -> (Vec<Vec<u8>>, u64) {
        assert!(a != Attach::Snapshot, "应该能精确续传");
        if let Attach::Resume { chunks, from } = a {
            (chunks, from)
        } else {
            (Vec::new(), 0)
        }
    }

    /// 处理一批动作直到没有后续：发送的交给控制端，要快照就做、发出、确认。
    fn pump(
        e: &mut Engine,
        v: &mut Viewer,
        ctl: &mut Controller,
        now: u64,
        actions: Vec<Action>,
    ) -> usize {
        let mut snapshots = 0;
        let mut todo = actions;
        while !todo.is_empty() {
            let mut next = Vec::new();
            for a in todo {
                match a {
                    Action::Send(m) => ctl.apply(&m),
                    Action::NeedSnapshot { skipped_lines } => {
                        let (msg, gave_up) = ready(e.snapshot(now, skipped_lines));
                        if let TermMsg::Snapshot {
                            skipped_lines: n, ..
                        } = &msg
                        {
                            assert!(*n > 0, "落后补的快照要带跳过的行数");
                        }
                        snapshots += 1;
                        for a in v.snapshot_sent(now, msg, gave_up) {
                            if let Action::Send(m) = &a {
                                ctl.apply(m);
                            }
                        }
                        next.extend(v.on_ack(now, ctl.next));
                    }
                    Action::Stalled => panic!("不该停滞"),
                }
            }
            todo = next;
        }
        snapshots
    }

    #[test]
    fn exact_resume_loses_nothing() {
        let mut e = engine();
        let mut ctl = Controller::new();
        let mut v = Viewer::new(0);
        for i in 0..5 {
            let chunk = e.on_pty_output(format!("line {i}\r\n").as_bytes());
            deliver(&mut ctl, &v.on_output(i, &chunk));
        }
        // 断线：控制端保留自己的仿真器，主机继续产生输出。
        for i in 5..9 {
            e.on_pty_output(format!("line {i}\r\n").as_bytes());
        }
        let (chunks, from) = resume(e.attach(Some(ctl.next)));
        assert_eq!(from, ctl.next);
        let mut v2 = Viewer::new(100);
        deliver(&mut ctl, &v2.on_resume(100, from, &chunks));
        let mut reference = Emu::new(40, 10, 1000);
        for i in 0..9 {
            reference.feed(format!("line {i}\r\n").as_bytes());
        }
        assert!(diff(&mut ctl.emu, &mut reference).is_none());
        // 已经是最新：什么都不用补。
        let (chunks, _) = resume(e.attach(Some(e.end())));
        assert!(chunks.is_empty());
    }

    #[test]
    fn falling_out_of_the_ring_gives_a_snapshot() {
        let mut e = engine();
        let mut ctl = Controller::new();
        let chunk = e.on_pty_output(b"first\r\n");
        deliver(&mut ctl, &Viewer::new(0).on_output(0, &chunk));
        // 断线期间输出超过环形缓冲（4096）。
        for i in 0..300 {
            e.on_pty_output(format!("filler line {i:04}\r\n").as_bytes());
        }
        assert_eq!(e.attach(Some(ctl.next)), Attach::Snapshot);
        assert_eq!(e.attach(None), Attach::Snapshot);
        assert_eq!(
            e.attach(Some(e.end() + 1)),
            Attach::Snapshot,
            "控制端比主机多"
        );
        let (msg, gave_up_on_tail) = ready(e.snapshot(0, 0));
        assert!(!gave_up_on_tail);
        let mut v = Viewer::new(10);
        let actions = v.on_initial_snapshot(10, msg, false);
        let mut fresh = Controller::new();
        deliver(&mut fresh, &actions);
        assert_eq!(fresh.next, e.end());
        assert!(diff(&mut fresh.emu, e.emu_mut()).is_none());
        // 之后的输出接着发。
        let chunk = e.on_pty_output(b"after\r\n");
        deliver(&mut fresh, &v.on_output(11, &chunk));
        assert!(diff(&mut fresh.emu, e.emu_mut()).is_none());
    }

    #[test]
    fn snapshot_in_the_middle_of_an_escape_sequence_resumes_from_its_start() {
        let mut e = engine();
        let mut v = Viewer::new(0);
        let mut ctl = Controller::new();
        let c1 = e.on_pty_output(b"hello \x1b[1;3");
        deliver(&mut ctl, &v.on_output(0, &c1));
        // 另一个控制端此时接入：快照从没结束的序列开头之后重发。
        let (msg, _) = ready(e.snapshot(0, 0));
        assert!(
            matches!(msg, TermMsg::Snapshot { at: 6, .. }),
            "序列从第 7 个字节（序号 6）开始"
        );
        let mut late = Controller::new();
        let mut v2 = Viewer::new(1);
        deliver(&mut late, &v2.on_initial_snapshot(1, msg, false));
        // 控制端从 at 起要补发这半截：由调用者用 attach(Some(at)) 取。
        let (chunks, from) = resume(e.attach(Some(6)));
        deliver(&mut late, &v2.on_resume(2, from, &chunks));
        let c2 = e.on_pty_output(b"1mred\r\n");
        deliver(&mut late, &v2.on_output(3, &c2));
        assert!(diff(&mut late.emu, e.emu_mut()).is_none());
    }

    #[test]
    fn a_slow_controller_is_skipped_ahead_and_ends_up_identical() {
        let mut e = Engine::with_capacity(
            40,
            10,
            Theme::default(),
            CellSize::default(),
            1 << 20,
            100_000,
        );
        let mut v = Viewer::new(0);
        let mut ctl = Controller::new();
        let mut now = 0u64;
        let mut snapshots = 0;
        // 控制端慢：每 5 个块才处理并确认一次；主机产生大量输出。
        let mut unacked: Vec<Action> = Vec::new();
        for i in 0..100 {
            now += 1;
            let text = format!("\x1b[3{}mline {i:05} {}\x1b[0m\r\n", i % 8, "x".repeat(60));
            let chunk = e.on_pty_output(text.repeat(1200).as_bytes());
            unacked.extend(v.on_output(now, &chunk));
            if i % 5 == 4 {
                snapshots += pump(&mut e, &mut v, &mut ctl, now, std::mem::take(&mut unacked));
                let acks = v.on_ack(now, ctl.next);
                snapshots += pump(&mut e, &mut v, &mut ctl, now, acks);
            }
        }
        // 最后处理剩下的并确认，直到追上。
        snapshots += pump(&mut e, &mut v, &mut ctl, now, std::mem::take(&mut unacked));
        let acks = v.on_ack(now, ctl.next);
        snapshots += pump(&mut e, &mut v, &mut ctl, now, acks);
        assert!(snapshots > 0, "控制端这么慢，应该落后过");
        let log = v.take_log();
        assert!(log.iter().any(|t| t.to == State::Behind));
        assert!(log
            .iter()
            .any(|t| t.from == State::CatchUp && t.to == State::Normal));
        assert_eq!(v.flow().state(), State::Normal);
        // 追上之后两边屏幕完全一致；控制端的 scrollback 是主机的一部分（中间跳过的不在）。
        let (host_rows, ctl_rows) = (e.emu().text(true), ctl.emu.text(true));
        assert_eq!(e.emu().text(false), ctl.emu.text(false), "屏幕必须一致");
        assert!(ctl_rows.len() <= host_rows.len() && ctl_rows.len() > 10);
        // 把控制端的状态用快照走一遍，和主机的屏幕也一致（颜色等属性也对）。
        let snap = snapshot(e.emu_mut(), &SnapshotOptions::default());
        let mut copy = Emu::new(40, 10, 100_000);
        copy.feed(&snap.bytes);
        let snap2 = snapshot(&mut ctl.emu, &SnapshotOptions::default());
        let mut copy2 = Emu::new(40, 10, 100_000);
        copy2.feed(&snap2.bytes);
        assert_eq!(copy.text(false), copy2.text(false));
    }

    #[test]
    fn an_overlong_sequence_delays_the_snapshot_then_output_resumes_after_it() {
        let mut e = engine();
        let mut v = Viewer::new(0);
        let mut ctl = Controller::new();
        let c = e.on_pty_output(b"before\r\n\x1b]52;c;");
        deliver(&mut ctl, &v.on_output(0, &c));
        let big = vec![b'A'; 70_000];
        let c = e.on_pty_output(&big);
        assert_eq!(c.overlong_end, None);
        // 超长序列还没结束：先等。
        assert_eq!(e.snapshot(10, 0), SnapshotResult::Wait);
        assert_eq!(e.snapshot(500, 0), SnapshotResult::Wait);
        // 等够 1 秒：照发，但输出要等序列结束。
        let (msg, gave_up_on_tail) = ready(e.snapshot(1010, 0));
        assert!(gave_up_on_tail);
        let mut late = Controller::new();
        let mut v2 = Viewer::new(1010);
        deliver(&mut late, &v2.snapshot_sent(1010, msg, true));
        // 序列期间的输出不发。
        assert!(v2.on_output(1011, &c).is_empty());
        let c = e.on_pty_output(b"more-osc-data");
        assert!(v2.on_output(1012, &c).is_empty());
        // 序列结束：从结束之后继续发（结束符本身不发）。
        let before = e.end();
        let c = e.on_pty_output(b"\x07after\r\n");
        assert_eq!(c.overlong_end, Some(before + 1));
        let sent = v2.on_output(1013, &c);
        assert_eq!(
            sent,
            vec![Action::Send(TermMsg::Output {
                at: before + 1,
                bytes: b"after\r\n".to_vec()
            })]
        );
        deliver(&mut late, &sent);
        // 结束后再做快照又恢复正常。
        assert!(matches!(
            e.snapshot(2000, 0),
            SnapshotResult::Ready {
                gave_up_on_tail: false,
                ..
            }
        ));
    }

    #[test]
    fn overlong_end_inside_a_chunk_that_is_partly_before_skip() {
        let mut v = Viewer::new(0);
        v.wait_overlong = true;
        let c = Chunk {
            at: 100,
            bytes: b"xxxxEND-after".to_vec(),
            overlong_end: Some(108),
        };
        let out = v.on_output(0, &c);
        assert_eq!(
            out,
            vec![Action::Send(TermMsg::Output {
                at: 108,
                bytes: b"after".to_vec()
            })]
        );
        // 整块都在 skip 之前：不发。
        let c = Chunk {
            at: 0,
            bytes: b"old".to_vec(),
            overlong_end: None,
        };
        assert!(v.on_output(1, &c).is_empty());
    }

    #[test]
    fn large_chunks_are_split_to_the_message_limit() {
        let mut e =
            Engine::with_capacity(40, 10, Theme::default(), CellSize::default(), 1 << 20, 1000);
        let mut v = Viewer::new(0);
        let c = e.on_pty_output(&vec![b'a'; MAX_OUTPUT * 2 + 5]);
        let sizes: Vec<usize> = v
            .on_output(0, &c)
            .iter()
            .map(|a| {
                if let Action::Send(TermMsg::Output { bytes, .. }) = a {
                    bytes.len()
                } else {
                    0
                }
            })
            .collect();
        assert_eq!(sizes, vec![MAX_OUTPUT, MAX_OUTPUT, 5]);
        // 续传也切块。
        let (chunks, _) = resume(e.attach(Some(0)));
        assert_eq!(
            chunks.iter().map(Vec::len).sum::<usize>(),
            MAX_OUTPUT * 2 + 5
        );
        let acts = Viewer::new(1).on_resume(1, 0, &chunks);
        assert_eq!(acts.len(), 3);
    }

    #[test]
    fn stalled_and_tick() {
        let mut v = Viewer::new(0);
        let mut e = engine();
        let c = e.on_pty_output(b"x");
        assert_eq!(v.on_output(0, &c).len(), 1);
        assert!(v.on_tick(1000).is_empty());
        assert_eq!(v.on_tick(31_000), vec![Action::Stalled]);
    }

    #[test]
    fn exit_while_behind_is_preceded_by_a_snapshot_state_check() {
        // 没有落后的接入者：Normal。
        let mut v = Viewer::new(0);
        assert_eq!(v.flow().state(), State::Normal);
    }

    #[test]
    fn engine_passthroughs() {
        let mut e = engine();
        e.resize(
            50,
            12,
            CellSize {
                width: 8,
                height: 16,
            },
        );
        assert_eq!((e.emu().cols(), e.emu().rows()), (50, 12));
        e.on_pty_output(b"\x1b[14t\x1b]11;?\x07");
        let r = String::from_utf8(e.take_replies()).unwrap();
        assert!(r.contains("\x1b[4;192;400t"), "{r:?}");
        let t = Theme {
            bg: [1, 2, 3],
            ..Theme::default()
        };
        e.set_theme(t);
        e.on_pty_output(b"\x1b]11;?\x07");
        assert!(String::from_utf8(e.take_replies())
            .unwrap()
            .contains("0101/0202/0303"));
        let _ = Engine::new(80, 24, Theme::default(), CellSize::default());
        e.emu_mut().stop_sync();
    }

    // ───────────── Session ─────────────

    fn session() -> Session {
        Session::new(engine())
    }

    fn sent(effects: &[Effect]) -> Vec<TermMsg> {
        effects
            .iter()
            .filter_map(|e| {
                if let Effect::Send(m) = e {
                    Some(m.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    fn attach(s: &mut Session, now: u64, token: u64, have: Option<u64>) -> Vec<Effect> {
        s.attach(
            now,
            token,
            have,
            (40, 10),
            CellSize::default(),
            Theme::default(),
        )
    }

    #[test]
    fn session_attach_input_resize_detach_and_stale_tokens() {
        let mut s = session();
        let fx = attach(&mut s, 0, 1, Some(0));
        assert!(matches!(
            fx[0],
            Effect::ResizePty {
                cols: 40,
                rows: 10,
                ..
            }
        ));
        assert_eq!(
            s.input(1, b"ls".to_vec()),
            vec![Effect::WritePty(b"ls".to_vec())]
        );
        assert!(s.input(2, b"x".to_vec()).is_empty());
        let cell = CellSize {
            width: 9,
            height: 18,
        };
        assert_eq!(
            s.resize(1, 50, 20, cell),
            vec![Effect::ResizePty {
                cols: 50,
                rows: 20,
                cell
            }]
        );
        assert!(s.resize(2, 1, 1, cell).is_empty());
        assert_eq!(s.engine().emu().cols(), 50);
        s.theme(
            2,
            Theme {
                bg: [9, 9, 9],
                ..Theme::default()
            },
        );
        s.theme(
            1,
            Theme {
                bg: [1, 2, 3],
                ..Theme::default()
            },
        );
        // 新接入顶掉旧的：旧 token 的命令不再起作用，旧的脱离也不会踢掉新的。
        attach(&mut s, 5, 2, Some(0));
        assert!(s.input(1, b"x".to_vec()).is_empty());
        assert!(s.ack(6, 1, 100).is_empty());
        assert!(s.detach(1).is_empty());
        assert_eq!(s.detach(2), vec![Effect::CloseViewer]);
        assert!(s.input(2, b"x".to_vec()).is_empty());
    }

    #[test]
    fn session_output_replies_title_and_table_updates() {
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        let fx = s.pty_output(1, b"hi\x1b]2;my title\x07\x1b[6n");
        assert!(fx.contains(&Effect::TableOutput));
        assert!(fx.contains(&Effect::TableTitle("my title".into())));
        assert!(fx.contains(&Effect::WritePty(b"\x1b[1;3R".to_vec())));
        assert!(matches!(sent(&fx)[0], TermMsg::Output { at: 0, .. }));
        // 标题没变就不再通知。
        let fx = s.pty_output(2, b"more");
        assert!(!fx.iter().any(|e| matches!(e, Effect::TableTitle(_))));
        // 没人接入时输出照样进缓冲，只更新会话表。
        s.detach(1);
        let fx = s.pty_output(3, b"x");
        assert_eq!(fx, vec![Effect::TableOutput]);
    }

    #[test]
    fn session_exit_is_delivered_now_or_on_the_next_attach() {
        // 有人接入：退出码立刻交给他，会话结束。
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        s.pty_eof(10);
        assert!(s.wants_exit_poll());
        assert!(
            s.tick(20, false, None).is_empty(),
            "还没拿到退出码也没到等待上限"
        );
        let fx = s.tick(30, false, Some(7));
        assert!(fx.contains(&Effect::TableExited(7)));
        assert!(fx.contains(&Effect::Send(TermMsg::Exit { code: 7 })));
        assert!(fx.contains(&Effect::TableRemoveExited) && fx.contains(&Effect::Done));
        assert!(!s.wants_exit_poll());
        // 没人接入：先记下，不结束；下次接入交给他。
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        s.detach(1);
        s.pty_eof(0);
        let fx = s.tick(5, false, Some(3));
        assert_eq!(
            fx,
            vec![Effect::TableExited(3), Effect::Audit("shell 退出")]
        );
        let fx = attach(&mut s, 10, 2, Some(0));
        assert!(sent(&fx).contains(&TermMsg::Exit { code: 3 }));
        assert!(fx.contains(&Effect::Done));
        // 等了 2 秒还拿不到退出码：按 0 处理，别永远等下去。
        let mut s = session();
        s.pty_eof(100);
        assert!(s.tick(2099, false, None).is_empty());
        assert!(s.tick(2100, false, None).contains(&Effect::TableExited(0)));
    }

    #[test]
    fn session_exit_without_eof_releases_the_pty_after_the_output_goes_quiet() {
        // ConPTY：进程退出了，读线程不 EOF。
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        s.pty_output(10, b"exit 3\r\n");
        assert!(
            s.tick(100, false, Some(3)).is_empty(),
            "刚退出，等剩下的输出"
        );
        s.pty_output(150, b"tail\r\n");
        assert!(s.tick(300, false, Some(3)).is_empty());
        let fx = s.tick(350, false, Some(3));
        let release = fx.iter().position(|e| *e == Effect::ReleasePty);
        let exit = fx
            .iter()
            .position(|e| *e == Effect::Send(TermMsg::Exit { code: 3 }));
        assert!(
            release.is_some() && exit.is_some() && release < exit,
            "{fx:?}"
        );
        assert!(fx.contains(&Effect::Done));
        // 释放后读线程 EOF：不再有新的结论。
        s.pty_eof(400);
        assert!(!s.wants_exit_poll());
        assert!(s.tick(500, false, Some(3)).is_empty());
    }

    #[test]
    fn session_exit_while_behind_sends_the_latest_screen_first() {
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        // 没有确认：输出超过上限，落后。
        for i in 0..20 {
            s.pty_output(i, &vec![b'x'; 40_000]);
        }
        s.pty_output(30, b"\r\nlast line");
        s.pty_eof(31);
        let fx = s.tick(32, false, Some(0));
        let msgs = sent(&fx);
        let snap = msgs
            .iter()
            .position(|m| matches!(m, TermMsg::Snapshot { .. }));
        let exit = msgs.iter().position(|m| matches!(m, TermMsg::Exit { .. }));
        assert!(snap.is_some() && exit.is_some() && snap < exit, "{msgs:?}");
    }

    #[test]
    fn session_catch_up_logs_and_stalled_closes_the_viewer() {
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        let mut logs = Vec::new();
        for i in 0..8 {
            logs.extend(s.pty_output(i, &vec![b'y'; 60_000]));
        }
        assert!(logs
            .iter()
            .any(|e| matches!(e, Effect::Log(l) if l.contains("落后"))));
        // 全部确认：补快照。
        let end = s.engine().end();
        let fx = s.ack(100, 1, end);
        assert!(sent(&fx)
            .iter()
            .any(|m| matches!(m, TermMsg::Snapshot { .. })));
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::Log(l) if l.contains("追赶"))));
        // 之后 30 秒没有确认：关掉这条流。
        s.pty_output(200, b"z");
        let fx = s.tick(200 + 31_000, false, None);
        assert!(fx.contains(&Effect::CloseViewer));
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::Log(l) if l.contains("没有进展"))));
        assert!(s.input(1, b"x".to_vec()).is_empty(), "流已经关了");
    }

    #[test]
    fn session_waits_for_an_overlong_sequence_then_sends_anyway() {
        // 接入时：流停在超长序列中间。
        let mut s = session();
        s.pty_output(0, b"ok\r\n\x1b]52;c;");
        s.pty_output(1, &vec![b'A'; 70_000]);
        let fx = attach(&mut s, 10, 1, None);
        assert!(sent(&fx).is_empty(), "要等");
        assert!(sent(&s.tick(500, false, None)).is_empty());
        let fx = s.tick(1011, false, None);
        assert!(sent(&fx)
            .iter()
            .any(|m| matches!(m, TermMsg::Snapshot { .. })));
        // 落后补快照时同样要等，放弃时留日志。
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        for i in 0..8 {
            s.pty_output(i, &vec![b'y'; 60_000]);
        }
        s.pty_output(9, b"\x1b]52;c;");
        s.pty_output(10, &vec![b'A'; 70_000]);
        let end = s.engine().end();
        let fx = s.ack(20, 1, end);
        assert!(sent(&fx).is_empty(), "落后补快照要等序列结束");
        assert!(sent(&s.tick(500, false, None)).is_empty());
        let fx = s.tick(1021, false, None);
        assert!(sent(&fx)
            .iter()
            .any(|m| matches!(m, TermMsg::Snapshot { .. })));
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::Log(l) if l.contains("超过 64 KB"))));
    }

    #[test]
    fn catch_up_snapshot_in_the_middle_of_a_sequence_also_sends_its_start() {
        // 落后补快照时字节流停在一个序列中间（比如 Ctrl+C 让 tty 丢掉了输出的后半截，接着 shell 的
        // 回话接在半截序列后面）：快照截在序列开头之前，这半截要从环形缓冲里补发，和接入时一样。
        // 不补的话控制端少了序列开头，后面的字节被当成文字印出来，和主机对不上。
        let mut s = session();
        let mut ctl = Controller::new();
        let apply = |ctl: &mut Controller, fx: &[Effect]| {
            for m in sent(fx) {
                ctl.apply(&m);
            }
        };
        apply(&mut ctl, &attach(&mut s, 0, 1, Some(0)));
        for i in 0..8 {
            apply(&mut ctl, &s.pty_output(i, &vec![b'y'; 60_000]));
        }
        apply(&mut ctl, &s.pty_output(9, b"\r\nhello \x1b[1;3"));
        let fx = s.ack(20, 1, ctl.next);
        let msgs = sent(&fx);
        let at = msgs
            .iter()
            .find_map(|m| {
                if let TermMsg::Snapshot { at, .. } = m {
                    Some(*at)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(at, s.engine().end() - 5, "快照截在序列开头之前");
        apply(&mut ctl, &fx);
        assert_eq!(ctl.next, s.engine().end(), "半截序列补发了");
        apply(&mut ctl, &s.pty_output(30, b"1mred\r\n"));
        assert!(diff(&mut ctl.emu, s.engine.emu_mut()).is_none());
    }

    /// 控制端确认到收到的最远处（快照的 `at`，或者输出的结尾）。
    fn end_of(msgs: &[TermMsg]) -> u64 {
        msgs.iter()
            .map(|m| {
                if let TermMsg::Snapshot { at, .. } = m {
                    *at
                } else if let TermMsg::Output { at, bytes } = m {
                    at + u64::try_from(bytes.len()).unwrap()
                } else {
                    0
                }
            })
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn output_while_a_snapshot_waits_is_left_to_the_snapshot_and_the_backlog_drains() {
        // 快照在等超长序列结束时来的输出：快照会包含它，不单独发。单独发的话它的序号在快照之前，
        // 确认到快照时不算排空，积压一直减不下来，之后每次都更早“落后”，积压超过上限就再也出不来，
        // 30 秒后流被判停滞。接入时、落后补快照时都一样。
        let check = |s: &mut Session, mut got: Vec<TermMsg>| {
            assert!(got.is_empty(), "要等序列结束");
            // 等的时候序列结束了，后面又有输出。
            let fx = s.pty_output(30, b"\x07after\r\n");
            assert!(sent(&fx).is_empty(), "快照还没发，输出交给快照");
            got.extend(sent(&s.tick(80, false, None)));
            assert!(got.iter().any(|m| matches!(m, TermMsg::Snapshot { .. })));
            s.ack(90, 1, end_of(&got));
            let flow = s.cur.as_mut().unwrap().viewer.flow();
            assert_eq!(flow.queued(), 0, "全部确认了，积压应该清零");
            assert_eq!(flow.state(), State::Normal);
        };
        let mut s = session();
        s.pty_output(0, b"ok\r\n\x1b]52;c;");
        s.pty_output(1, &vec![b'A'; 70_000]);
        let got = sent(&attach(&mut s, 10, 1, None));
        check(&mut s, got);
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        for i in 0..8 {
            s.pty_output(i, &vec![b'y'; 60_000]);
        }
        s.pty_output(9, b"\x1b]52;c;");
        s.pty_output(10, &vec![b'A'; 70_000]);
        let end = s.engine().end();
        let got = sent(&s.ack(20, 1, end));
        check(&mut s, got);
    }

    #[test]
    fn session_ends_on_close_and_revoke_and_sync_updates_expire() {
        assert_eq!(
            Session::close(),
            vec![Effect::KillTree, Effect::TableClose, Effect::Done]
        );
        let mut s = session();
        attach(&mut s, 0, 1, Some(0));
        let fx = s.revoke("bye");
        assert_eq!(
            fx[0],
            Effect::Send(TermMsg::Refused {
                code: crate::proto::RefuseCode::Revoked,
                reason: "bye".into()
            })
        );
        assert!(fx.contains(&Effect::Done));
        let nobody = session().revoke("bye");
        assert_eq!(nobody, Session::close());
        // 同步更新攒着的字节，超时后处理掉。
        let mut s = session();
        s.pty_output(0, b"\x1b[?2026hinside");
        assert_eq!(s.engine().emu().text(false)[0], "");
        s.tick(10, true, None);
        assert_eq!(s.engine().emu().text(false)[0], "inside");
    }
}
