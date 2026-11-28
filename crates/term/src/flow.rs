//! 背压状态机（设计文档第 4 节）：控制端跟不上时，主机丢掉中间的输出，只发最新的屏幕。
//!
//! 主机永远在读 PTY（shell 不会因为控制端慢而被卡住）。每条流有自己的发送积压上限：
//! `max(256 KB, 估计速率 × 250 ms)`。积压超过上限时不再发 `Output`，记下跳过了多少；
//! 积压排空后发一条 `Snapshot` 把屏幕补上，再回到正常发送。
//!
//! ```text
//!                 积压 + 新输出 > 上限                   积压排空
//!   Normal ───────────────────────────▶ Behind ─────────────────────▶ （要求发快照）
//!     ▲                                    │                              │
//!     │  快照排空                          │ 30 秒没有进展                │ 发出后
//!     └────────────── CatchUp ◀────────────┼──────────────────────────────┘
//!                        │                 ▼
//!                        └──30 秒没进展──▶ Stalled（终点：调用者关掉这条流，会话不受影响）
//! ```
//!
//! 每个状态都有出口：`Normal` 靠上限判断进入 `Behind`；`Behind` 靠排空进入 `CatchUp`；`CatchUp`
//! 靠快照排空回到 `Normal`；任何状态下积压 30 秒没有一个字节被排出去（流死了），进入 `Stalled`。
//! 每次转换都写进日志（[`Flow::take_log`]），带结论：为什么、跳过了多少。
//!
//! 纯逻辑：时间由调用者传入（毫秒，单调递增），积压量由调用者在写入流、流排空时报告。
//! 快照本身（可能有几 MB）不算在上限里，否则每次补快照都会立刻又“落后”。

/// 积压上限的下限：256 KB。
pub const MIN_LIMIT: u64 = 256 * 1024;
/// 积压上限的上限：8 MB（再快的链路也不该攒这么多没发出去的字节）。
pub const MAX_LIMIT: u64 = 8 * 1024 * 1024;
/// 积压按多长时间的速率算（毫秒）。
pub const LIMIT_WINDOW_MS: u64 = 250;
/// 积压不为空但一个字节也没排出去，超过这么久就认为流死了（毫秒）。
pub const STALL_MS: u64 = 30_000;
/// 速率估计的采样窗口（毫秒）。
const RATE_WINDOW_MS: u64 = 100;
/// 日志最多留多少条（调用者应当经常取走）。
const MAX_LOG: usize = 256;

/// 状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// 正常发送。
    Normal,
    /// 落后：不发输出，只记录跳过了多少，等积压排空。
    Behind,
    /// 追赶：快照已经交给流，等它排空。
    CatchUp,
    /// 流死了。终点状态。
    Stalled,
}

impl State {
    /// 状态名（日志用）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            State::Normal => "正常",
            State::Behind => "落后",
            State::CatchUp => "追赶",
            State::Stalled => "停滞",
        }
    }
}

/// 一条新输出该怎么处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputDecision {
    /// 发出去（调用者发送后要调用 [`Flow::on_queued`] 的效果已经包含在内，不用再报告）。
    Send,
    /// 不发（已经记入跳过的量）。
    Skip,
}

/// 需要调用者去做的事。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 积压排空了：现在生成并发送一条快照，然后调用 [`Flow::on_snapshot_queued`]。
    SendSnapshot {
        /// 这段时间跳过的输出字节数。
        skipped_bytes: u64,
        /// 这段时间跳过的输出大约有多少行（`Snapshot.skipped_lines`）。
        skipped_lines: u64,
    },
    /// 流死了：关掉这条流（等于断开，会话继续活着）。
    Stalled,
}

/// 一次状态转换的记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transition {
    /// 发生时刻（毫秒）。
    pub at_ms: u64,
    /// 原状态。
    pub from: State,
    /// 新状态。
    pub to: State,
    /// 结论：为什么转换，带关键数字。
    pub conclusion: String,
}

/// 数一数有多少行：换行符的个数。
#[must_use]
pub fn count_lines(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.iter().filter(|b| **b == b'\n').count()).unwrap_or(u64::MAX)
}

/// 一条流的背压状态。
#[derive(Debug, Clone)]
pub struct Flow {
    state: State,
    /// 交给流但还没排出去的字节数（含快照）。
    queued: u64,
    /// 其中快照的部分（排在前面，先排空）。
    snapshot_pending: u64,
    /// 已经决定发快照但调用者还没报告快照大小。
    awaiting_snapshot: bool,
    /// 快照之后的输出从这个序号开始（控制端确认到这里就说明快照已经用上了）。
    snapshot_at: u64,
    /// 控制端确认过的最远序号。
    acked_at: u64,
    skipped_bytes: u64,
    skipped_lines: u64,
    /// 积压最近一次从 0 变成非 0、或者最近一次有字节排出的时刻。
    progress_ms: u64,
    // 速率估计。
    rate_bps: u64,
    window_start_ms: u64,
    window_bytes: u64,
    log: Vec<Transition>,
}

impl Flow {
    /// 新建，`now_ms` 是当前时刻。
    #[must_use]
    pub const fn new(now_ms: u64) -> Self {
        Self {
            state: State::Normal,
            queued: 0,
            snapshot_pending: 0,
            awaiting_snapshot: false,
            snapshot_at: 0,
            acked_at: 0,
            skipped_bytes: 0,
            skipped_lines: 0,
            progress_ms: now_ms,
            rate_bps: 0,
            window_start_ms: now_ms,
            window_bytes: 0,
            log: Vec::new(),
        }
    }

    /// 当前状态。
    #[must_use]
    pub const fn state(&self) -> State {
        self.state
    }

    /// 积压字节数（含快照）。
    #[must_use]
    pub const fn queued(&self) -> u64 {
        self.queued
    }

    /// 估计的排空速率（字节/秒）。
    #[must_use]
    pub const fn rate_bps(&self) -> u64 {
        self.rate_bps
    }

    /// 当前的积压上限。
    #[must_use]
    pub fn limit(&self) -> u64 {
        (self.rate_bps.saturating_mul(LIMIT_WINDOW_MS) / 1000).clamp(MIN_LIMIT, MAX_LIMIT)
    }

    /// 取走已经记下的转换日志。
    pub fn take_log(&mut self) -> Vec<Transition> {
        std::mem::take(&mut self.log)
    }

    fn transition(&mut self, now_ms: u64, to: State, conclusion: String) {
        if self.log.len() >= MAX_LOG {
            self.log.remove(0);
        }
        self.log.push(Transition {
            at_ms: now_ms,
            from: self.state,
            to,
            conclusion,
        });
        self.state = to;
    }

    /// 不算快照的积压。
    const fn output_backlog(&self) -> u64 {
        self.queued.saturating_sub(self.snapshot_pending)
    }

    /// PTY 有了新输出：`len` 字节，其中 `lines` 行。
    ///
    /// 返回 `Send` 时这些字节已经记入积压，调用者随后写入流；返回 `Skip` 时调用者不发。
    pub fn on_output(&mut self, now_ms: u64, len: usize, lines: u64) -> OutputDecision {
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        match self.state {
            State::Stalled | State::Behind => {
                self.skipped_bytes = self.skipped_bytes.saturating_add(len);
                self.skipped_lines = self.skipped_lines.saturating_add(lines);
                OutputDecision::Skip
            }
            State::Normal | State::CatchUp => {
                let backlog = self.output_backlog();
                let limit = self.limit();
                // 积压为空时一块再大也发（上限管的是堆积，不是单块大小）。
                if backlog > 0 && backlog.saturating_add(len) > limit {
                    self.skipped_bytes = len;
                    self.skipped_lines = lines;
                    let conclusion = format!(
                        "积压 {backlog} 字节，再加 {len} 字节超过上限 {limit} 字节（速率约 {} 字节/秒），\
                         停止发送输出，等积压排空后补发快照",
                        self.rate_bps
                    );
                    self.transition(now_ms, State::Behind, conclusion);
                    return OutputDecision::Skip;
                }
                self.add_queued(now_ms, len);
                OutputDecision::Send
            }
        }
    }

    fn add_queued(&mut self, now_ms: u64, len: u64) {
        if self.queued == 0 && len > 0 {
            self.progress_ms = now_ms;
        }
        self.queued = self.queued.saturating_add(len);
    }

    /// 流排出去了 `n` 字节（对端确认收到，或者写入返回）。
    ///
    /// 积压排空且处在落后状态时返回 [`Decision::SendSnapshot`]。
    pub fn on_drained(&mut self, now_ms: u64, n: usize) -> Option<Decision> {
        self.drained(now_ms, u64::try_from(n).unwrap_or(u64::MAX))
    }

    /// 控制端发来 `Ack { at }`：它已经处理到序号 `at`。积压 = 已发出的字节 - 确认的字节，
    /// 不能拿 QUIC 的写入返回当“排空”：写入返回只说明数据进了 quinn 的缓冲，不说明对端收到了。
    /// 快照没有序号：确认到快照的 `at` 就说明快照用上了。
    pub fn on_ack(&mut self, now_ms: u64, at: u64) -> Option<Decision> {
        let snapshot_done = self.snapshot_pending > 0 && at >= self.snapshot_at;
        let base = if snapshot_done {
            self.acked_at.max(self.snapshot_at)
        } else {
            self.acked_at
        };
        let mut n = at.saturating_sub(base);
        if snapshot_done {
            n = n.saturating_add(self.snapshot_pending);
        }
        self.acked_at = self.acked_at.max(at);
        self.drained(now_ms, n)
    }

    fn drained(&mut self, now_ms: u64, n: u64) -> Option<Decision> {
        let n = n.min(self.queued);
        if n > 0 {
            self.queued -= n;
            self.progress_ms = now_ms;
            // 快照排在前面，先排空。
            let from_snapshot = n.min(self.snapshot_pending);
            self.snapshot_pending -= from_snapshot;
            self.sample_rate(now_ms, n);
        }
        self.poll(now_ms)
    }

    /// 第一次接入时直接发快照（不是因为落后）：快照共 `len` 字节，之后的输出从序号 `at` 开始。
    pub fn on_initial_snapshot(&mut self, now_ms: u64, len: usize, at: u64) {
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        self.add_queued(now_ms, len);
        self.snapshot_pending = self.snapshot_pending.saturating_add(len);
        self.snapshot_at = at;
        self.acked_at = at;
    }

    /// 第一次接入时从序号 `at` 起续传：控制端已经有 `at` 之前的全部输出。
    pub const fn set_base(&mut self, at: u64) {
        self.acked_at = at;
    }

    /// 快照已经生成并交给流，共 `len` 字节，快照之后的输出从序号 `at` 开始。
    pub fn on_snapshot_queued(&mut self, now_ms: u64, len: usize, at: u64) {
        if !self.awaiting_snapshot {
            return;
        }
        self.awaiting_snapshot = false;
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        self.add_queued(now_ms, len);
        self.snapshot_pending = len;
        self.snapshot_at = at;
        self.acked_at = self.acked_at.max(at);
        if len == 0 {
            self.finish_catch_up(now_ms);
        }
    }

    /// 定时检查（没有其他事件时也要定期调用，比如每 100 毫秒一次）。
    pub fn on_tick(&mut self, now_ms: u64) -> Option<Decision> {
        self.poll(now_ms)
    }

    fn finish_catch_up(&mut self, now_ms: u64) {
        let conclusion = "快照已排空，恢复正常发送".to_owned();
        self.transition(now_ms, State::Normal, conclusion);
    }

    fn poll(&mut self, now_ms: u64) -> Option<Decision> {
        if self.state == State::Stalled {
            return None;
        }
        if self.queued > 0 && now_ms.saturating_sub(self.progress_ms) >= STALL_MS {
            let conclusion = format!(
                "积压 {} 字节，{} 毫秒没有任何字节排出，认为这条流已经死了",
                self.queued,
                now_ms.saturating_sub(self.progress_ms)
            );
            self.transition(now_ms, State::Stalled, conclusion);
            return Some(Decision::Stalled);
        }
        match self.state {
            State::Behind if self.queued == 0 => {
                let (bytes, lines) = (self.skipped_bytes, self.skipped_lines);
                let conclusion =
                    format!("积压已排空，跳过了 {bytes} 字节、约 {lines} 行，现在补发快照");
                self.transition(now_ms, State::CatchUp, conclusion);
                self.skipped_bytes = 0;
                self.skipped_lines = 0;
                self.awaiting_snapshot = true;
                Some(Decision::SendSnapshot {
                    skipped_bytes: bytes,
                    skipped_lines: lines,
                })
            }
            State::CatchUp if !self.awaiting_snapshot && self.snapshot_pending == 0 => {
                self.finish_catch_up(now_ms);
                None
            }
            State::Normal | State::Behind | State::CatchUp | State::Stalled => None,
        }
    }

    /// 速率估计：每个窗口（100 毫秒）算一次排空速率，和旧值各占一半。
    fn sample_rate(&mut self, now_ms: u64, n: u64) {
        self.window_bytes = self.window_bytes.saturating_add(n);
        let dt = now_ms.saturating_sub(self.window_start_ms);
        if dt >= RATE_WINDOW_MS {
            let sample = self.window_bytes.saturating_mul(1000) / dt;
            self.rate_bps = if self.rate_bps == 0 {
                sample
            } else {
                self.rate_bps / 2 + sample / 2
            };
            self.window_start_ms = now_ms;
            self.window_bytes = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KB: usize = 1024;

    #[test]
    fn normal_flow_never_goes_behind_when_drained_promptly() {
        let mut f = Flow::new(0);
        for i in 0..100u64 {
            assert_eq!(f.on_output(i, 10 * KB, 5), OutputDecision::Send);
            assert_eq!(f.on_drained(i, 10 * KB), None);
        }
        assert_eq!(f.state(), State::Normal);
        assert_eq!(f.queued(), 0);
        assert!(f.take_log().is_empty());
    }

    #[test]
    fn limit_has_a_floor_and_follows_the_rate() {
        let mut f = Flow::new(0);
        assert_eq!(f.limit(), MIN_LIMIT);
        // 每 100 毫秒排出 1 MB：10 MB/s，上限 = 2.5 MB。
        for i in 1..=20u64 {
            assert_eq!(f.on_output(i * 100, 1024 * KB, 1), OutputDecision::Send);
            f.on_drained(i * 100, 1024 * KB);
        }
        assert!(
            f.rate_bps() > 9_000_000 && f.rate_bps() < 11_000_000,
            "{}",
            f.rate_bps()
        );
        assert!(
            f.limit() > 2_000_000 && f.limit() <= MAX_LIMIT,
            "{}",
            f.limit()
        );
        // 极快的速率被封顶。
        let mut fast = Flow::new(0);
        fast.on_output(0, 1, 0);
        fast.on_drained(1000, 1);
        fast.rate_bps = u64::MAX / 2000;
        assert_eq!(fast.limit(), MAX_LIMIT);
    }

    #[test]
    fn behind_then_snapshot_then_normal() {
        let mut f = Flow::new(0);
        // 先塞满 200 KB，再来 100 KB：超过 256 KB。
        assert_eq!(f.on_output(1, 200 * KB, 10), OutputDecision::Send);
        assert_eq!(f.on_output(2, 100 * KB, 7), OutputDecision::Skip);
        assert_eq!(f.state(), State::Behind);
        // 落后期间的输出都跳过并累计。
        assert_eq!(f.on_output(3, 50 * KB, 3), OutputDecision::Skip);
        assert_eq!(f.on_output(4, 1, 0), OutputDecision::Skip);
        // 排空一部分：还不能补快照。
        assert_eq!(f.on_drained(10, 100 * KB), None);
        assert_eq!(f.state(), State::Behind);
        // 排空：要求发快照，跳过量 = 100K + 50K + 1，行数 10。
        let d = f.on_drained(20, 100 * KB).unwrap();
        assert_eq!(
            d,
            Decision::SendSnapshot {
                skipped_bytes: u64::try_from(150 * KB + 1).unwrap(),
                skipped_lines: 10
            }
        );
        assert_eq!(f.state(), State::CatchUp);
        // 快照 2 MB，不算在上限里：之后的小输出照常发送。
        f.on_snapshot_queued(21, 2048 * KB, 0);
        assert_eq!(f.queued(), u64::try_from(2048 * KB).unwrap());
        assert_eq!(f.on_output(22, 10 * KB, 1), OutputDecision::Send);
        assert_eq!(f.state(), State::CatchUp);
        // 快照排空：回到 Normal。
        assert_eq!(f.on_drained(100, 2048 * KB), None);
        assert_eq!(f.state(), State::Normal);
        assert_eq!(f.on_drained(101, 10 * KB), None);
        let log = f.take_log();
        let path: Vec<_> = log.iter().map(|t| (t.from, t.to)).collect();
        assert_eq!(
            path,
            vec![
                (State::Normal, State::Behind),
                (State::Behind, State::CatchUp),
                (State::CatchUp, State::Normal)
            ]
        );
        assert!(log[0].conclusion.contains("超过上限"));
        assert!(log[1].conclusion.contains("约 10 行"));
        assert!(f.take_log().is_empty());
    }

    #[test]
    fn a_single_huge_chunk_into_an_empty_queue_is_still_sent() {
        let mut f = Flow::new(0);
        assert_eq!(f.on_output(0, 1024 * KB, 0), OutputDecision::Send);
        assert_eq!(f.state(), State::Normal);
        // 但紧接着再来就超限。
        assert_eq!(f.on_output(1, 1, 0), OutputDecision::Skip);
        assert_eq!(f.state(), State::Behind);
    }

    #[test]
    fn falling_behind_again_while_the_snapshot_drains() {
        let mut f = Flow::new(0);
        f.on_output(0, 200 * KB, 0);
        f.on_output(1, 100 * KB, 4);
        f.on_drained(5, 200 * KB);
        f.on_snapshot_queued(6, 300 * KB, 0);
        assert_eq!(f.state(), State::CatchUp);
        // 快照还没排空，新输出已经超过上限：再次落后。
        assert_eq!(f.on_output(7, 200 * KB, 0), OutputDecision::Send);
        assert_eq!(f.on_output(8, 100 * KB, 9), OutputDecision::Skip);
        assert_eq!(f.state(), State::Behind);
        // 全部排空后再发一次快照。
        let d = f.on_drained(50, 500 * KB).unwrap();
        assert!(matches!(
            d,
            Decision::SendSnapshot {
                skipped_lines: 9,
                ..
            }
        ));
        f.on_snapshot_queued(51, 0, 0);
        assert_eq!(f.state(), State::Normal);
    }

    #[test]
    fn stalled_stream_is_detected_in_every_state() {
        // Normal：积压不动。
        let mut f = Flow::new(0);
        f.on_output(100, 10 * KB, 0);
        assert_eq!(f.on_tick(100 + STALL_MS - 1), None);
        assert_eq!(f.on_tick(100 + STALL_MS), Some(Decision::Stalled));
        assert_eq!(f.state(), State::Stalled);
        // 终点：之后什么都不做，输出一律跳过。
        assert_eq!(f.on_tick(999_999), None);
        assert_eq!(f.on_output(1_000_000, 1, 1), OutputDecision::Skip);
        assert_eq!(f.on_drained(1_000_001, 1), None);
        assert!(f.take_log().last().unwrap().conclusion.contains("死了"));

        // Behind：积压排不动。
        let mut f = Flow::new(0);
        f.on_output(0, 200 * KB, 0);
        f.on_output(1, 100 * KB, 0);
        assert_eq!(f.state(), State::Behind);
        assert_eq!(f.on_tick(STALL_MS), Some(Decision::Stalled));

        // CatchUp：快照排不动。
        let mut f = Flow::new(0);
        f.on_output(0, 200 * KB, 0);
        f.on_output(1, 100 * KB, 0);
        f.on_drained(10, 200 * KB);
        f.on_snapshot_queued(11, KB, 0);
        assert_eq!(f.state(), State::CatchUp);
        assert_eq!(f.on_tick(11 + STALL_MS), Some(Decision::Stalled));
    }

    #[test]
    fn progress_resets_the_stall_clock() {
        let mut f = Flow::new(0);
        f.on_output(0, 100 * KB, 0);
        // 每 20 秒排出一点：永远不会停滞。
        for i in 1..=5u64 {
            assert_eq!(f.on_drained(i * 20_000, KB), None);
        }
        assert_eq!(f.state(), State::Normal);
        // 队列空了就不算停滞。
        let mut idle = Flow::new(0);
        assert_eq!(idle.on_tick(10 * STALL_MS), None);
    }

    #[test]
    fn stray_events_are_harmless() {
        let mut f = Flow::new(0);
        // 没有要快照时报告快照：忽略。
        f.on_snapshot_queued(0, 100, 0);
        assert_eq!(f.queued(), 0);
        // 排空的比积压多：按积压算。
        f.on_output(1, 10, 0);
        assert_eq!(f.on_drained(2, 1000), None);
        assert_eq!(f.queued(), 0);
        // 排空 0 字节。
        assert_eq!(f.on_drained(3, 0), None);
        // 日志不会无限增长。
        let mut g = Flow::new(0);
        for i in 0..400u64 {
            g.state = State::Normal;
            g.queued = 0;
            g.snapshot_pending = 0;
            g.on_output(i, 200 * KB, 0);
            g.on_output(i, 200 * KB, 0);
        }
        assert!(g.take_log().len() <= MAX_LOG);
    }

    #[test]
    fn acks_drive_the_backlog() {
        let mut f = Flow::new(0);
        // 序号 0..200K 发出，没有确认前积压在。
        assert_eq!(f.on_output(1, 200 * KB, 0), OutputDecision::Send);
        assert_eq!(f.on_output(2, 100 * KB, 5), OutputDecision::Skip);
        assert_eq!(f.state(), State::Behind);
        assert_eq!(f.on_ack(3, 100 * 1024), None);
        assert_eq!(f.queued(), u64::try_from(100 * KB).unwrap());
        // 重复、倒退的确认不改变什么。
        assert_eq!(f.on_ack(4, 100 * 1024), None);
        assert_eq!(f.on_ack(5, 10), None);
        assert_eq!(f.queued(), u64::try_from(100 * KB).unwrap());
        // 全部确认：补快照。快照从序号 300K 之后继续。
        let d = f.on_ack(6, 200 * 1024).unwrap();
        assert!(matches!(
            d,
            Decision::SendSnapshot {
                skipped_lines: 5,
                ..
            }
        ));
        f.on_snapshot_queued(7, 50 * KB, 300 * 1024);
        assert_eq!(f.state(), State::CatchUp);
        // 控制端用上快照后确认 300K：快照排空，回到正常。
        assert_eq!(f.on_ack(8, 300 * 1024), None);
        assert_eq!(f.state(), State::Normal);
        assert_eq!(f.queued(), 0);
        // 快照之后的输出，确认前不算排空。
        assert_eq!(f.on_output(9, 10 * KB, 0), OutputDecision::Send);
        assert_eq!(f.on_ack(10, 300 * 1024 + 10 * 1024), None);
        assert_eq!(f.queued(), 0);
    }

    #[test]
    fn count_lines_counts_newlines() {
        assert_eq!(count_lines(b""), 0);
        assert_eq!(count_lines(b"a\nb\r\nc"), 2);
        assert_eq!(State::Normal.name(), "正常");
        assert_eq!(State::Behind.name(), "落后");
        assert_eq!(State::CatchUp.name(), "追赶");
        assert_eq!(State::Stalled.name(), "停滞");
    }

    /// 随机事件序列：不变式在任何时候都成立。
    #[test]
    fn random_events_keep_the_invariants() {
        let mut seed = 99u64;
        let mut next = |m: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % m
        };
        for _ in 0..50 {
            let mut f = Flow::new(0);
            let mut now = 0u64;
            for _ in 0..500 {
                now += next(50);
                match next(4) {
                    0 => {
                        let len = usize::try_from(next(300_000)).unwrap();
                        let _ = f.on_output(now, len, next(100));
                    }
                    1 => {
                        let n = usize::try_from(next(200_000)).unwrap();
                        if let Some(Decision::SendSnapshot { .. }) = f.on_drained(now, n) {
                            let len = usize::try_from(next(1_000_000)).unwrap();
                            f.on_snapshot_queued(now, len, 0);
                        }
                    }
                    _ => {
                        if let Some(Decision::SendSnapshot { .. }) = f.on_tick(now) {
                            f.on_snapshot_queued(now, 1000, 0);
                        }
                    }
                }
                assert!(f.snapshot_pending <= f.queued);
                // 落后时一定有积压（排空就会转入追赶），否则就没有出口了。
                if f.state() == State::Behind {
                    assert!(f.queued > 0);
                }
            }
        }
    }
}
