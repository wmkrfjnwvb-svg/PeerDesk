//! 收到的终端字节：记位置（重连时的 `have`）、处理重叠和跳跃、按每帧的时间预算交给仿真器。
//!
//! - **位置**：被控端给每个输出字节编号。`have` 是“下一个想要的字节”，就是最后收到的那一段的末尾
//!   （排队还没解析的也算收到了：它们一定会被解析）。重连时 `Attach` 带上它，被控端从这里精确续传。
//! - **确认**：[`Feed::parsed`] 是真的解析进了仿真器的位置（快照解析完才算到它的 `at`）。确认（`Ack`）
//!   发的是它，不是收到的位置：被控端按确认算积压，这边解析不过来时积压就涨，被控端就跳到最新屏幕，
//!   Ctrl+C 之后屏幕上很快就是新的提示符。
//! - **重叠**：`Output.at` 比 `have` 小（重连后重发了一点）时去掉已经有的那部分；整段都有了就丢掉。
//! - **跳跃**：`Output.at` 比 `have` 大，是被控端跳过了一个超长的 OSC（大段剪贴板、内嵌图片，见设计文档
//!   第 3 节）：照收，从新位置接着算。仿真器只丢那个 OSC 自己的效果。
//! - **快照**：位置从 `Snapshot.at` 重新开始；快照的字节进一个新的仿真器（见 `view.rs`）。
//! - **预算**：每帧最多花大约 4 毫秒解析（设计文档第 4 节），剩下的下一帧接着来；每次至少解析一小块，
//!   保证有进展。排队的字节超过 [`BACKLOG_LIMIT`] 时不再从网络取，压力经 QUIC 流控传回被控端，
//!   被控端的积压超过上限就跳到最新屏幕（快照）。

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// 每帧解析的时间预算。
pub const FRAME_BUDGET: Duration = Duration::from_millis(4);
/// 一次交给仿真器的最大字节数（解析完一块再看时间）。
const CHUNK: usize = 16 * 1024;
/// 排队的字节到这么多就先不从网络取。
pub const BACKLOG_LIMIT: usize = 1024 * 1024;

/// 一项排队的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Item {
    /// 快照：之后的输出从 `at` 开始；`skipped_lines` 是被控端说跳过了多少行。
    Snapshot {
        at: u64,
        skipped_lines: u32,
        bytes: Vec<u8>,
    },
    /// 输出：`at` 是第一个字节的位置。
    Output { at: u64, bytes: Vec<u8> },
}

/// 解析的去向（仿真器）。
pub trait Sink {
    /// 快照开始：准备一个新的仿真器。
    fn snapshot_begin(&mut self, skipped_lines: u32);
    /// 快照的一段字节。
    fn snapshot_bytes(&mut self, bytes: &[u8]);
    /// 快照解析完：换上新的仿真器。
    fn snapshot_end(&mut self);
    /// 输出的一段字节。
    fn output(&mut self, bytes: &[u8]);
}

/// 收到的输出怎么处理了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    /// 接上了。
    InOrder,
    /// 前面 `n` 个字节已经有了，去掉了。
    Trimmed(u64),
    /// 整段都已经有了。
    Duplicate,
    /// 被控端跳过了 `n` 个字节（超长的 OSC）。
    Jumped(u64),
}

/// 排队的字节和位置。
#[derive(Debug, Default)]
pub struct Feed {
    queue: VecDeque<Item>,
    /// 队首那一项已经解析了多少字节。
    offset: usize,
    queued: usize,
    have: Option<u64>,
    /// 解析到的位置（确认发这个）。
    parsed: Option<u64>,
    /// 队首的快照已经开始解析了。
    snapshot_started: bool,
}

fn len64(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

impl Feed {
    /// 新建（还没有位置）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 下一个想要的字节（重连时的 `have`）；还没收到过任何东西时为 `None`。
    #[must_use]
    pub const fn have(&self) -> Option<u64> {
        self.have
    }

    /// 新会话从 `start` 开始计数（`Opened`）。
    pub fn start_at(&mut self, start: u64) {
        self.have.get_or_insert(start);
        self.parsed.get_or_insert(start);
    }

    /// 真的解析进了仿真器的位置（下一个要解析的字节）；还没有时为 `None`。确认发这个。
    #[must_use]
    pub const fn parsed(&self) -> Option<u64> {
        self.parsed
    }

    /// 排队还没解析的字节数。
    #[must_use]
    pub const fn backlog(&self) -> usize {
        self.queued
    }

    /// 还要不要从网络取（排队的字节不多）。
    #[must_use]
    pub const fn wants_more(&self) -> bool {
        self.queued < BACKLOG_LIMIT
    }

    /// 还有没解析的。
    #[must_use]
    pub fn pending(&self) -> bool {
        !self.queue.is_empty()
    }

    /// 收到快照：之后的输出从 `at` 开始。快照之前还没解析的输出没用了（快照已经包含它们的结果）。
    pub fn snapshot(&mut self, at: u64, skipped_lines: u32, bytes: Vec<u8>) {
        // 排着的都作废（新快照包含了它们的结果）；只有已经开始解析的那个快照要先收尾，保留它。
        let keep = usize::from(self.snapshot_started && !self.queue.is_empty());
        self.queue.truncate(keep);
        if keep == 0 {
            self.offset = 0;
        }
        let remaining: usize = self.queue.iter().map(item_len).sum();
        self.queued = remaining.saturating_sub(self.offset) + bytes.len();
        self.queue.push_back(Item::Snapshot {
            at,
            skipped_lines,
            bytes,
        });
        self.have = Some(at);
    }

    /// 收到输出。
    pub fn output(&mut self, at: u64, mut bytes: Vec<u8>) -> Accepted {
        let end = at.saturating_add(len64(&bytes));
        let (result, start) = match self.have {
            Some(have) if end <= have => return Accepted::Duplicate,
            Some(have) if at < have => {
                let cut = have - at;
                bytes.drain(..usize::try_from(cut).unwrap_or(bytes.len()).min(bytes.len()));
                (Accepted::Trimmed(cut), have)
            }
            Some(have) if at > have => (Accepted::Jumped(at - have), at),
            Some(_) | None => (Accepted::InOrder, at),
        };
        self.have = Some(end);
        self.queued = self.queued.saturating_add(bytes.len());
        // 挨着的输出拼成一项，解析时按块切（跳过了一段的不拼：位置不连续）
        if let Some(Item::Output {
            at: last_at,
            bytes: last,
        }) = self.queue.back_mut()
        {
            if last.len() < CHUNK * 4 && *last_at + len64(last) == start {
                last.extend_from_slice(&bytes);
                return result;
            }
        }
        self.queue.push_back(Item::Output { at: start, bytes });
        result
    }

    /// 在预算内解析。`now` 是时钟（测试里换成假的）。返回这次解析了多少字节。
    pub fn drain(
        &mut self,
        budget: Duration,
        now: &mut dyn FnMut() -> Instant,
        sink: &mut dyn Sink,
    ) -> usize {
        let start = now();
        let mut done = 0usize;
        while let Some(item) = self.queue.front() {
            let total = item_len(item);
            let from = self.offset.min(total);
            let to = (from + CHUNK).min(total);
            match item {
                Item::Snapshot {
                    at,
                    skipped_lines,
                    bytes,
                } => {
                    if !self.snapshot_started {
                        sink.snapshot_begin(*skipped_lines);
                        self.snapshot_started = true;
                    }
                    sink.snapshot_bytes(bytes.get(from..to).unwrap_or_default());
                    if to == total {
                        sink.snapshot_end();
                        self.snapshot_started = false;
                        self.parsed = Some(*at);
                    }
                }
                Item::Output { at, bytes } => {
                    sink.output(bytes.get(from..to).unwrap_or_default());
                    self.parsed = Some(at.saturating_add(u64::try_from(to).unwrap_or(u64::MAX)));
                }
            }
            let n = to - from;
            done += n;
            self.queued = self.queued.saturating_sub(n);
            if to == total {
                self.queue.pop_front();
                self.offset = 0;
            } else {
                self.offset = to;
            }
            if now().duration_since(start) >= budget {
                break;
            }
        }
        done
    }
}

fn item_len(item: &Item) -> usize {
    match item {
        Item::Snapshot { bytes, .. } | Item::Output { bytes, .. } => bytes.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[derive(Debug, Default)]
    struct Rec {
        log: Vec<String>,
        out: Vec<u8>,
        snap: Vec<u8>,
    }

    impl Sink for Rec {
        fn snapshot_begin(&mut self, skipped_lines: u32) {
            self.log.push(format!("begin {skipped_lines}"));
            self.snap.clear();
        }
        fn snapshot_bytes(&mut self, bytes: &[u8]) {
            self.snap.extend_from_slice(bytes);
        }
        fn snapshot_end(&mut self) {
            self.log.push(format!("end {}", self.snap.len()));
        }
        fn output(&mut self, bytes: &[u8]) {
            self.out.extend_from_slice(bytes);
        }
    }

    fn drain_all(f: &mut Feed, sink: &mut Rec) -> usize {
        let mut clock = Instant::now;
        f.drain(Duration::from_secs(60), &mut clock, sink)
    }

    #[test]
    fn positions_overlap_and_jumps() {
        let mut f = Feed::new();
        assert_eq!(f.have(), None);
        f.start_at(0);
        assert_eq!(f.have(), Some(0));
        assert_eq!(f.output(0, b"hello".to_vec()), Accepted::InOrder);
        assert_eq!(f.have(), Some(5));
        // 重发的一段：去掉已经有的
        assert_eq!(f.output(3, b"lo world".to_vec()), Accepted::Trimmed(2));
        assert_eq!(f.have(), Some(11));
        assert_eq!(f.output(2, b"ll".to_vec()), Accepted::Duplicate);
        // 被控端跳过了一个超长的 OSC：从新位置接着
        assert_eq!(f.output(20, b"!".to_vec()), Accepted::Jumped(9));
        assert_eq!(f.have(), Some(21));
        let mut sink = Rec::default();
        assert_eq!(f.backlog(), 12);
        // 收到了还没解析：确认的位置不动
        assert_eq!(f.parsed(), Some(0));
        assert_eq!(drain_all(&mut f, &mut sink), 12);
        assert_eq!(sink.out, b"hello world!");
        assert_eq!(
            f.parsed(),
            Some(21),
            "解析完了才确认到末尾（跳过的那段也算过去了）"
        );
        assert_eq!(f.backlog(), 0);
        assert!(!f.pending());
        // 已经开始计数后 start_at 不改位置
        f.start_at(0);
        assert_eq!(f.have(), Some(21));
        // 没开始计数时收到输出：从它的位置开始
        let mut g = Feed::new();
        assert_eq!(g.output(7, b"x".to_vec()), Accepted::InOrder);
        assert_eq!(g.have(), Some(8));
    }

    #[test]
    fn snapshot_replaces_what_is_queued_and_resets_the_position() {
        let mut f = Feed::new();
        f.output(0, b"old output".to_vec());
        f.snapshot(100, 42, b"SNAP".to_vec());
        assert_eq!(f.have(), Some(100));
        f.output(100, b"new".to_vec());
        assert_eq!(f.backlog(), 7);
        let mut sink = Rec::default();
        assert_eq!(f.parsed(), None);
        drain_all(&mut f, &mut sink);
        assert_eq!(f.parsed(), Some(103));
        assert_eq!(sink.log, vec!["begin 42", "end 4"]);
        assert_eq!(sink.snap, b"SNAP");
        assert_eq!(sink.out, b"new", "快照之前的输出不用再解析");
    }

    #[test]
    fn the_budget_is_respected_and_the_rest_carries_over() {
        // 假时钟：每看一次走 2 毫秒，预算 4 毫秒 → 一帧解析两块
        let t0 = Instant::now();
        let ticks = Cell::new(0u64);
        let mut clock = || {
            ticks.set(ticks.get() + 1);
            t0 + Duration::from_millis(2 * ticks.get())
        };
        let mut f = Feed::new();
        f.output(0, vec![b'x'; CHUNK * 5]);
        let mut sink = Rec::default();
        let n = f.drain(FRAME_BUDGET, &mut clock, &mut sink);
        assert_eq!(n, CHUNK * 2);
        assert!(f.pending());
        assert_eq!(f.backlog(), CHUNK * 3);
        // 预算为 0 也至少解析一块，保证有进展
        let n = f.drain(Duration::ZERO, &mut clock, &mut sink);
        assert_eq!(n, CHUNK);
        assert_eq!(sink.out.len(), CHUNK * 3);
    }

    #[test]
    fn a_large_snapshot_is_parsed_across_frames_then_swapped_in() {
        let mut f = Feed::new();
        f.snapshot(9, 0, vec![b's'; CHUNK * 2 + 10]);
        f.output(9, b"after".to_vec());
        let mut sink = Rec::default();
        let mut clock = Instant::now;
        // 每帧零预算：一块一块来；快照没解析完，确认不到它的位置
        f.drain(Duration::ZERO, &mut clock, &mut sink);
        assert_eq!(sink.log, vec!["begin 0"]);
        assert_eq!(f.parsed(), None);
        f.drain(Duration::ZERO, &mut clock, &mut sink);
        assert_eq!(sink.log, vec!["begin 0"]);
        // 解析到一半又来了新快照：旧的先收尾，新的接着解析
        f.snapshot(50, 3, b"NEW".to_vec());
        assert_eq!(f.backlog(), 10 + 3);
        f.drain(Duration::ZERO, &mut clock, &mut sink);
        assert_eq!(
            sink.log,
            vec!["begin 0".to_owned(), format!("end {}", CHUNK * 2 + 10)]
        );
        drain_all(&mut f, &mut sink);
        assert_eq!(sink.log.last().map(String::as_str), Some("end 3"));
        assert!(sink.out.is_empty(), "旧快照之后的输出作废");
        assert_eq!(f.have(), Some(50));
    }

    #[test]
    fn backpressure_stops_taking_from_the_network() {
        let mut f = Feed::new();
        assert!(f.wants_more());
        f.output(0, vec![0; BACKLOG_LIMIT]);
        assert!(!f.wants_more());
        // 大块输出不会拼成一项无限大
        f.output(len64(&[0; BACKLOG_LIMIT]), vec![1; 10]);
        assert_eq!(f.backlog(), BACKLOG_LIMIT + 10);
        let mut sink = Rec::default();
        drain_all(&mut f, &mut sink);
        assert_eq!(sink.out.len(), BACKLOG_LIMIT + 10);
        assert!(f.wants_more());
    }
}
