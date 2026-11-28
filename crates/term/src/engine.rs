//! 主机侧一个终端会话的逻辑（不含 PTY 和网络）：
//! PTY 输出 → 仿真器 → 环形缓冲 →（每条流一个 [`Viewer`]，带背压状态机）→ 消息。
//!
//! - [`Engine`]：一个会话一份。喂 PTY 输出，维护仿真器和环形缓冲，回答重新接入（精确续传还是快照）。
//! - [`Viewer`]：一条流一份。决定每段输出发不发（背压），落后时要快照，处理 `Ack`。
//!
//! 网络层只做搬运：读 PTY 的线程调用 [`Engine::on_pty_output`]，把结果交给当前流的 [`Viewer`]，
//! 把 `Viewer` 返回的消息写进流；收到 `Ack` 调用 [`Viewer::on_ack`]。

use crate::emu::{Emu, DEFAULT_HISTORY};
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
            match msg {
                TermMsg::Snapshot { at, bytes, .. } => {
                    self.emu.feed(bytes);
                    self.next = *at;
                }
                TermMsg::Output { at, bytes } => {
                    assert!(*at >= self.next, "输出序号倒退：{at} < {}", self.next);
                    self.emu.feed(bytes);
                    self.next = at + u64::try_from(bytes.len()).unwrap();
                }
                TermMsg::Open { .. }
                | TermMsg::Attach { .. }
                | TermMsg::List
                | TermMsg::Opened { .. }
                | TermMsg::Sessions { .. }
                | TermMsg::Exit { .. }
                | TermMsg::Input { .. }
                | TermMsg::Resize { .. }
                | TermMsg::SetTheme { .. }
                | TermMsg::Ack { .. }
                | TermMsg::Close
                | TermMsg::Refused { .. } => panic!("不该收到 {msg:?}"),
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
        let Attach::Resume { chunks, from } = e.attach(Some(ctl.next)) else {
            panic!("应该能精确续传");
        };
        assert_eq!(from, ctl.next);
        let mut v2 = Viewer::new(100);
        deliver(&mut ctl, &v2.on_resume(100, from, &chunks));
        let mut reference = Emu::new(40, 10, 1000);
        for i in 0..9 {
            reference.feed(format!("line {i}\r\n").as_bytes());
        }
        assert!(diff(&mut ctl.emu, &mut reference).is_none());
        // 已经是最新：什么都不用补。
        let Attach::Resume { chunks, .. } = e.attach(Some(e.end())) else {
            panic!()
        };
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
        let SnapshotResult::Ready {
            msg,
            gave_up_on_tail,
        } = e.snapshot(0, 0)
        else {
            panic!()
        };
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
        let SnapshotResult::Ready { msg, .. } = e.snapshot(0, 0) else {
            panic!()
        };
        let TermMsg::Snapshot { at, .. } = &msg else {
            panic!()
        };
        assert_eq!(*at, 6, "序列从第 7 个字节（序号 6）开始");
        let mut late = Controller::new();
        let mut v2 = Viewer::new(1);
        deliver(&mut late, &v2.on_initial_snapshot(1, msg, false));
        // 控制端从 at 起要补发这半截：由调用者用 attach(Some(at)) 取。
        let Attach::Resume { chunks, from } = e.attach(Some(6)) else {
            panic!()
        };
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
        // 控制端慢：每 5 个块才确认一次；主机产生大量输出。
        let mut unacked_actions: Vec<Action> = Vec::new();
        let mut snapshots = 0;
        for i in 0..100 {
            now += 1;
            let text = format!("\x1b[3{}mline {i:05} {}\x1b[0m\r\n", i % 8, "x".repeat(60));
            let chunk = e.on_pty_output(text.repeat(1200).as_bytes());
            unacked_actions.extend(v.on_output(now, &chunk));
            if i % 5 == 4 {
                // 控制端处理收到的，然后确认。
                let mut follow = Vec::new();
                for a in std::mem::take(&mut unacked_actions) {
                    if let Action::Send(m) = &a {
                        ctl.apply(m);
                    }
                }
                follow.extend(v.on_ack(now, ctl.next));
                for a in follow {
                    if let Action::NeedSnapshot { skipped_lines } = a {
                        let SnapshotResult::Ready {
                            msg,
                            gave_up_on_tail,
                        } = e.snapshot(now, skipped_lines)
                        else {
                            panic!()
                        };
                        if let TermMsg::Snapshot {
                            skipped_lines: n, ..
                        } = &msg
                        {
                            assert!(*n > 0);
                        }
                        snapshots += 1;
                        for a in v.snapshot_sent(now, msg, gave_up_on_tail) {
                            if let Action::Send(m) = &a {
                                ctl.apply(m);
                            }
                        }
                        let a = v.on_ack(now, ctl.next);
                        assert!(a.is_empty());
                    }
                }
            }
        }
        // 最后让一切排空：确认、补快照，直到追上。
        for _ in 0..4 {
            for a in std::mem::take(&mut unacked_actions) {
                if let Action::Send(m) = &a {
                    ctl.apply(m);
                }
            }
            for a in v.on_ack(now, ctl.next) {
                if let Action::NeedSnapshot { skipped_lines } = a {
                    let SnapshotResult::Ready {
                        msg,
                        gave_up_on_tail,
                    } = e.snapshot(now, skipped_lines)
                    else {
                        panic!()
                    };
                    snapshots += 1;
                    for a in v.snapshot_sent(now, msg, gave_up_on_tail) {
                        if let Action::Send(m) = &a {
                            ctl.apply(m);
                        }
                    }
                    v.on_ack(now, ctl.next);
                }
            }
        }
        assert!(snapshots > 0, "控制端这么慢，应该落后过");
        let log = v.take_log();
        assert!(log.iter().any(|t| t.to == State::Behind));
        assert!(log
            .iter()
            .any(|t| t.from == State::CatchUp && t.to == State::Normal));
        assert_eq!(v.flow().state(), State::Normal);
        // 追上之后两边屏幕完全一致（scrollback 因为跳过而不同，只比屏幕：用快照还原的状态）。
        let host_snap = snapshot(e.emu_mut(), &SnapshotOptions::default());
        let mut a = Emu::new(40, 10, 100_000);
        a.feed(&host_snap.bytes);
        let ctl_snap = snapshot(&mut ctl.emu, &SnapshotOptions::default());
        let cb = ctl_snap.bytes;
        let mut b = Emu::new(40, 10, 100_000);
        b.feed(&cb);
        let rows = |e: &Emu, hist: bool| -> Vec<String> {
            use alacritty_terminal::grid::Dimensions;
            use alacritty_terminal::index::{Column, Line};
            let g = e.term().grid();
            let first = if hist {
                -i32::try_from(g.history_size()).unwrap()
            } else {
                0
            };
            (first..10)
                .map(|l| (0..40).map(|c| g[Line(l)][Column(c)].c).collect::<String>())
                .collect()
        };
        assert_eq!(rows(&a, false), rows(&b, false), "屏幕必须一致");
        // 控制端的 scrollback 是主机的后缀（中间跳过的部分不在）。
        let (ra, rb) = (rows(&a, true), rows(&b, true));
        assert!(rb.len() <= ra.len());
        assert!(rb.len() > 10);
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
        let SnapshotResult::Ready {
            msg,
            gave_up_on_tail,
        } = e.snapshot(1010, 0)
        else {
            panic!("等了 1 秒应该照发")
        };
        assert!(gave_up_on_tail);
        let mut late = Controller::new();
        let mut v2 = Viewer::new(1010);
        let actions = v2.snapshot_sent(1010, msg, true);
        deliver(&mut late, &actions);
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
        let out = v.on_output(0, &c);
        let sizes: Vec<usize> = out
            .iter()
            .map(|a| match a {
                Action::Send(TermMsg::Output { bytes, .. }) => bytes.len(),
                Action::Send(_) | Action::NeedSnapshot { .. } | Action::Stalled => panic!("{a:?}"),
            })
            .collect();
        assert_eq!(sizes, vec![MAX_OUTPUT, MAX_OUTPUT, 5]);
        // 续传也切块。
        let Attach::Resume { chunks, .. } = e.attach(Some(0)) else {
            panic!()
        };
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
}
