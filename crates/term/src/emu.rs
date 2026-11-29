//! 仿真器封装：`alacritty_terminal::Term` 加上它的公开接口里拿不到的几项状态。
//!
//! 为什么要封装（见 `docs/research/T-terminal-design.md` 第 3 节）：
//!
//! - **滚动区域**（DECSTBM）：`Term` 里是私有字段，没有读取方法。这里用 `vte::Parser`
//!   把同一份字节流再过一遍，只盯 `CSI t;b r`（设置）和 `ESC c`（复位），规则和 alacritty 的
//!   `set_scrolling_region` 逐条一致（0 当缺省、`top >= bottom` 忽略、越界截到屏幕高度）。
//!   改大小时 alacritty 会把区域复位，这里同样处理。
//! - **标题**：`Term` 的 `title` 字段私有；事件里有 `Title`，但 `ESC c`（RIS）清标题时不发事件，
//!   所以同一个解析回调里自己记：OSC 0/2 设置、`CSI 22 t` / `CSI 23 t` 入栈出栈、RIS 清空，
//!   规则抄 alacritty（含 4096 层栈深上限）。
//! - **没解析完的尾巴**：快照只反映“已经解析完”的字节。如果快照时字节流正好切在转义序列或 UTF-8
//!   字符中间，这半截的字节只存在于解析器里，快照带不走，接着发的 `Output` 又从后半截开始，
//!   控制端就会错位。所以这里另外跟踪“尾部有多少字节属于没结束的序列”（[`Emu::pending_len`]），
//!   主机把 `Snapshot.at` 设成 `总字节数 - pending_len`，让后续输出从这半截序列的开头重新发。
//! - **同步更新**（`?2026`）：`Processor` 会把 BSU 到 ESU 之间的字节先攒着。快照前必须
//!   [`Emu::stop_sync`] 把攒着的字节处理掉，否则屏幕状态落后于我们记的滚动区域。

use std::ops::Range;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use crate::proto::{CellSize, Theme};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::{Config, Osc52, Term};
use alacritty_terminal::vte::ansi::{Processor, Rgb, StdSyncHandler};
use alacritty_terminal::vte::{Params, Parser, Perform};

/// 默认的 scrollback 行数（和设计文档一致）。
pub const DEFAULT_HISTORY: usize = 10_000;
/// 仿真器给 PTY 的回复（设备属性、光标位置报告等）最多攒这么多字节，超出的丢弃。
const MAX_REPLIES: usize = 64 * 1024;

/// 终端尺寸。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// 监听器收集的东西。
#[derive(Debug, Default)]
struct Shared {
    bells: u64,
    replies: Vec<u8>,
    theme: Theme,
    cell: CellSize,
    cols: u16,
    rows: u16,
    /// 程序问颜色（OSC 10/11/12/4 的 `?`）：先攒着，喂完这批字节后用仿真器当前的调色板回答。
    color_requests: Vec<(usize, ColorFormatter)>,
}

/// 把颜色格式化成回复的函数（alacritty 给的）。
#[derive(Clone)]
struct ColorFormatter(Arc<dyn Fn(Rgb) -> String + Sync + Send + 'static>);

impl std::fmt::Debug for ColorFormatter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ColorFormatter")
    }
}

/// 仿真器事件监听器：记响铃次数和仿真器要写回 PTY 的回复。
#[derive(Debug, Clone, Default)]
pub struct Listener(Arc<Mutex<Shared>>);

impl Shared {
    fn reply(&mut self, bytes: &[u8]) {
        if self.replies.len().saturating_add(bytes.len()) <= MAX_REPLIES {
            self.replies.extend_from_slice(bytes);
        }
    }
}

/// xterm 的 256 色表里第 `index`（16..=255）项。
fn xterm_256(index: usize) -> [u8; 3] {
    let level = |v: usize| u8::try_from(if v == 0 { 0 } else { 55 + 40 * v }).unwrap_or(255);
    if index >= 232 {
        let g = u8::try_from(8 + 10 * (index - 232)).unwrap_or(255);
        [g, g, g]
    } else {
        let n = index.saturating_sub(16);
        [level(n / 36), level((n / 6) % 6), level(n % 6)]
    }
}

impl Listener {
    fn with<R>(&self, f: impl FnOnce(&mut Shared) -> R) -> R {
        // 锁被毒化只说明别处 panic 过，数据本身仍可用。
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut guard)
    }
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::Bell => self.with(|s| s.bells = s.bells.saturating_add(1)),
            Event::PtyWrite(text) => self.with(|s| s.reply(text.as_bytes())),
            Event::ColorRequest(index, format) => self.with(|s| {
                if s.color_requests.len() < 64 {
                    s.color_requests.push((index, ColorFormatter(format)));
                }
            }),
            Event::TextAreaSizeRequest(format) => self.with(|s| {
                let text = format(WindowSize {
                    num_lines: s.rows,
                    num_cols: s.cols,
                    cell_width: s.cell.width,
                    cell_height: s.cell.height,
                });
                s.reply(text.as_bytes());
            }),
            // 回复只由主机侧的仿真器给（控制端的仿真器丢弃自己的回复）：控制端断开时程序的查询
            // 也有人答，不多一次往返，将来多人观看时也只有一份回答。剪贴板（OSC 52）已在配置里关闭，
            // 由控制端从原始字节流里自己处理。
            Event::Title(_)
            | Event::ResetTitle
            | Event::MouseCursorDirty
            | Event::ClipboardStore(..)
            | Event::ClipboardLoad(..)
            | Event::CursorBlinkingChange
            | Event::Wakeup
            | Event::Exit
            | Event::ChildExit(..) => {}
        }
    }
}

/// 滚动区域跟踪器的解析回调。
#[derive(Debug)]
struct RegionPerform {
    lines: usize,
    start: usize,
    end: usize,
    title: Option<String>,
    title_stack: Vec<Option<String>>,
}

/// 标题栈深度上限（和 alacritty 一样）。
const TITLE_STACK_MAX_DEPTH: usize = 4096;

impl RegionPerform {
    const fn reset_region(&mut self) {
        self.start = 0;
        self.end = self.lines;
    }
}

impl Perform for RegionPerform {
    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if !intermediates.is_empty() || ignore {
            return;
        }
        let mut it = params.iter();
        if action == 't' {
            let first = it
                .next()
                .and_then(|p| p.first().copied())
                .filter(|v| *v != 0);
            match first.unwrap_or(1) {
                22 => {
                    if self.title_stack.len() >= TITLE_STACK_MAX_DEPTH {
                        self.title_stack.remove(0);
                    }
                    self.title_stack.push(self.title.clone());
                }
                23 => {
                    if let Some(popped) = self.title_stack.pop() {
                        self.title = popped;
                    }
                }
                _ => {}
            }
            return;
        }
        if action != 'r' {
            return;
        }
        let top = match it.next().and_then(|p| p.first().copied()) {
            Some(v) if v != 0 => usize::from(v),
            _ => 1,
        };
        let bottom = it
            .next()
            .and_then(|p| p.first().copied())
            .filter(|v| *v != 0)
            .map_or(self.lines, usize::from);
        if top >= bottom {
            return;
        }
        self.start = (top - 1).min(self.lines);
        self.end = bottom.min(self.lines);
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if byte == b'c' && intermediates.is_empty() {
            self.reset_region();
            self.title = None;
            self.title_stack.clear();
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if matches!(params.first(), Some(&b"0" | &b"2")) && params.len() >= 2 {
            let title = params
                .iter()
                .skip(1)
                .flat_map(|x| std::str::from_utf8(x))
                .collect::<Vec<&str>>()
                .join(";")
                .trim()
                .to_owned();
            self.title = Some(title);
        }
    }
}

/// 没结束的序列最长多少字节；超过就当作已经结束（vte 对过长的 OSC 本来也会丢弃内容）。
const MAX_PENDING: usize = 64 * 1024;

/// 转义序列扫描状态（和 vte 的状态机一一对应，只关心“是不是回到了起点”）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scan {
    Ground,
    Esc,
    Csi,
    /// OSC：BEL 或 ST 结束。
    Osc,
    /// DCS、SOS、PM、APC：只有 ST 结束。
    Str,
}

/// 跟踪字节流末尾有多少字节属于没结束的转义序列或 UTF-8 字符。
#[derive(Debug, Clone)]
struct Pending {
    state: Scan,
    /// 当前没结束的序列已经有几字节（`Ground` 时为 0）。
    len: usize,
    /// 最近喂入的最多 3 个字节，用来判断末尾是不是半个 UTF-8 字符。
    recent: [u8; 3],
    recent_len: usize,
    /// 当前这一段超过了 [`MAX_PENDING`]：不知道还要多久才结束。
    overlong: bool,
    /// 上一段超长序列结束时的位置（喂入的总字节数）；被取走后清空。
    overlong_end: Option<u64>,
}

impl Pending {
    const fn new() -> Self {
        Self {
            state: Scan::Ground,
            len: 0,
            recent: [0; 3],
            recent_len: 0,
            overlong: false,
            overlong_end: None,
        }
    }

    /// `end` 是处理完这个字节后，喂入的总字节数。
    fn step(&mut self, b: u8, end: u64) {
        const CAN: u8 = 0x18;
        const SUB: u8 = 0x1a;
        const ESC: u8 = 0x1b;
        const BEL: u8 = 0x07;
        self.len += 1;
        if b == CAN || b == SUB {
            self.state = Scan::Ground;
        } else if b == ESC {
            // ESC 总是放弃手头的序列、开始新的一个（vte 在 OSC、DCS 里遇到 ESC 会先把它们
            // 收尾分发），所以没结束的部分从这个 ESC 算起。
            self.state = Scan::Esc;
            self.len = 1;
        } else {
            self.state = match self.state {
                Scan::Esc => match b {
                    b'[' => Scan::Csi,
                    b']' => Scan::Osc,
                    b'P' | b'X' | b'^' | b'_' => Scan::Str,
                    0x30..=0x7e => Scan::Ground,
                    _ => Scan::Esc,
                },
                Scan::Csi => match b {
                    0x40..=0x7e => Scan::Ground,
                    _ => Scan::Csi,
                },
                Scan::Osc => {
                    if b == BEL {
                        Scan::Ground
                    } else {
                        Scan::Osc
                    }
                }
                Scan::Str | Scan::Ground => self.state,
            };
        }
        if self.len > MAX_PENDING {
            // 太长（比如大段 OSC 52、内嵌图片）：不再计数，也不假装它已经结束；
            // 结束时记下位置，让主机知道从哪里重新发。
            self.overlong = true;
            self.len = MAX_PENDING + 1;
        }
        if self.state == Scan::Ground {
            if self.overlong {
                self.overlong_end = Some(end);
            }
            self.overlong = false;
            self.len = 0;
        }
    }

    fn feed(&mut self, bytes: &[u8], base: u64) {
        let mut rest = bytes;
        while !rest.is_empty() {
            if self.state == Scan::Ground {
                // 平常绝大部分字节都在这里：直接跳到下一个 ESC。
                match rest.iter().position(|b| *b == 0x1b) {
                    Some(i) => {
                        rest = rest.get(i..).unwrap_or_default();
                        self.state = Scan::Esc;
                        self.len = 1;
                        rest = rest.get(1..).unwrap_or_default();
                    }
                    None => break,
                }
            } else {
                let (head, tail) = rest.split_first().map_or((0, &[][..]), |(h, t)| (*h, t));
                rest = tail;
                let end = base.saturating_add(u64::try_from(bytes.len() - rest.len()).unwrap_or(0));
                self.step(head, end);
            }
        }
        // 记下最后 3 个字节。
        let keep = bytes.len().min(3);
        let old = self.recent_len.min(3 - keep);
        let mut next = [0u8; 3];
        let mut n = 0;
        for b in self
            .recent
            .iter()
            .take(self.recent_len)
            .skip(self.recent_len - old)
            .chain(bytes.iter().skip(bytes.len() - keep))
        {
            if let Some(slot) = next.get_mut(n) {
                *slot = *b;
                n += 1;
            }
        }
        self.recent = next;
        self.recent_len = n;
    }

    /// 末尾没结束的字节数：没结束的转义序列，或半个 UTF-8 字符。
    /// 没结束的序列已经超过上限时返回 `None`（不知道多长）。
    fn len(&self) -> Option<usize> {
        if self.state != Scan::Ground {
            return if self.overlong { None } else { Some(self.len) };
        }
        let recent = self.recent.get(..self.recent_len).unwrap_or_default();
        for k in 1..=recent.len().min(3) {
            let tail = recent.get(recent.len() - k..).unwrap_or_default();
            let need = match tail.first() {
                Some(0xc2..=0xdf) => 2,
                Some(0xe0..=0xef) => 3,
                Some(0xf0..=0xf4) => 4,
                _ => continue,
            };
            let rest_ok = tail
                .get(1..)
                .is_some_and(|r| r.iter().all(|b| (0x80..=0xbf).contains(b)));
            if need > k && rest_ok {
                return Some(k);
            }
        }
        Some(0)
    }
}

/// 带滚动区域、标题的仿真器。
pub struct Emu {
    term: Term<Listener>,
    processor: Processor<StdSyncHandler>,
    tracker: Parser,
    region: RegionPerform,
    listener: Listener,
    pending: Pending,
    fed: u64,
    cols: usize,
    rows: usize,
}

impl std::fmt::Debug for Emu {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Emu")
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .finish_non_exhaustive()
    }
}

/// 两端仿真器共用的配置。
///
/// 开启 kitty 键盘协议（Claude Code 等会用）；OSC 52 关闭：剪贴板写入由控制端从原始字节流里
/// 自己处理并征求用户同意（设计文档第 5 节），仿真器本身不碰。
#[must_use]
pub fn term_config(history: usize) -> Config {
    Config {
        scrolling_history: history,
        kitty_keyboard: true,
        osc52: Osc52::Disabled,
        ..Config::default()
    }
}

impl Emu {
    /// 新建。`cols`、`rows` 至少为 1（0 按 1 处理），`history` 是 scrollback 最大行数。
    #[must_use]
    pub fn new(cols: u16, rows: u16, history: usize) -> Self {
        let cols = usize::from(cols.max(1));
        let rows = usize::from(rows.max(1));
        let listener = Listener::default();
        listener.with(|s| {
            s.theme = Theme::default();
            s.cols = u16::try_from(cols).unwrap_or(u16::MAX);
            s.rows = u16::try_from(rows).unwrap_or(u16::MAX);
        });
        let term = Term::new(term_config(history), &Size { cols, rows }, listener.clone());
        Self {
            term,
            processor: Processor::new(),
            tracker: Parser::new(),
            region: RegionPerform {
                lines: rows,
                start: 0,
                end: rows,
                title: None,
                title_stack: Vec::new(),
            },
            listener,
            pending: Pending::new(),
            fed: 0,
            cols,
            rows,
        }
    }

    /// 喂入 PTY 输出（或快照）的字节。
    pub fn feed(&mut self, bytes: &[u8]) {
        self.tracker.advance(&mut self.region, bytes);
        self.processor.advance(&mut self.term, bytes);
        self.answer_color_requests();
        self.pending.feed(bytes, self.fed);
        self.fed = self
            .fed
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    }

    /// 一共喂入了多少字节。
    #[must_use]
    pub const fn fed(&self) -> u64 {
        self.fed
    }

    /// 字节流末尾有多少字节属于没结束的转义序列（或半个 UTF-8 字符）。
    ///
    /// 屏幕状态只反映这些字节**之前**的内容。快照的 `at` 要设成 `fed() - pending_len()`，
    /// 后续输出从这里重新发。
    #[must_use]
    ///
    /// 没结束的序列超过 64 KB（大段 OSC 52 剪贴板、iTerm2 内嵌图片）时返回 `None`：不知道它多长，
    /// 调用者等它结束（[`Emu::take_overlong_end`]），等不到就只能从它结束之后重新发。
    pub fn pending_len(&self) -> Option<usize> {
        self.pending.len()
    }

    /// 取走“上一段超长序列结束的位置”（喂入的总字节数）；没有则为 `None`。
    pub fn take_overlong_end(&mut self) -> Option<u64> {
        self.pending.overlong_end.take()
    }

    /// 设置控制端的配色（用来回答程序的颜色查询）。
    pub fn set_theme(&mut self, theme: Theme) {
        self.listener.with(|s| s.theme = theme);
    }

    /// 设置字符格的像素大小（用来回答 `CSI 14 t`）。
    pub fn set_cell_size(&mut self, cell: CellSize) {
        self.listener.with(|s| s.cell = cell);
    }

    /// 回答攒着的颜色查询：仿真器里程序自己设过的颜色优先，其次是控制端的配色。
    fn answer_color_requests(&mut self) {
        let requests = self
            .listener
            .with(|s| std::mem::take(&mut s.color_requests));
        for (index, format) in requests {
            let rgb = self.term.colors()[index].unwrap_or_else(|| {
                let theme = self.listener.with(|s| s.theme);
                let c = match index {
                    0..=15 => theme.palette.get(index).copied().unwrap_or(theme.fg),
                    16..=255 => xterm_256(index),
                    257 => theme.bg,
                    258 => theme.cursor,
                    _ => theme.fg,
                };
                Rgb {
                    r: c[0],
                    g: c[1],
                    b: c[2],
                }
            });
            let text = (format.0)(rgb);
            self.listener.with(|s| s.reply(text.as_bytes()));
        }
    }

    /// 结束同步更新，把攒着的字节处理掉。快照前必须调用；主机侧的读循环也要在
    /// [`Emu::sync_deadline`] 到点时调用它（和 alacritty 的做法一致）。
    pub fn stop_sync(&mut self) {
        self.processor.stop_sync(&mut self.term);
    }

    /// 同步更新的超时时刻；没有在攒字节时为 `None`。
    #[must_use]
    pub fn sync_deadline(&self) -> Option<Instant> {
        self.processor.sync_timeout().sync_timeout()
    }

    /// 改大小。和 alacritty 一样，滚动区域复位为整屏。
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = usize::from(cols.max(1));
        let rows = usize::from(rows.max(1));
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.term.resize(Size { cols, rows });
        self.cols = cols;
        self.rows = rows;
        self.listener.with(|s| {
            s.cols = u16::try_from(cols).unwrap_or(u16::MAX);
            s.rows = u16::try_from(rows).unwrap_or(u16::MAX);
        });
        self.region.lines = rows;
        self.region.reset_region();
    }

    /// 列数。
    #[must_use]
    pub const fn cols(&self) -> usize {
        self.cols
    }

    /// 行数。
    #[must_use]
    pub const fn rows(&self) -> usize {
        self.rows
    }

    /// 底层仿真器（只读）。
    #[must_use]
    pub const fn term(&self) -> &Term<Listener> {
        &self.term
    }

    /// 底层仿真器（可写）。快照用它临时切换屏幕读主屏；控制端用它选择文字（`selection`）、
    /// 翻看 scrollback（`scroll_display`）、取脏行（`damage`）。
    ///
    /// 不要通过它改大小或喂字节：滚动区域、标题、未结束序列的跟踪都在 [`Emu`] 里，绕过会不同步。
    pub const fn term_mut(&mut self) -> &mut Term<Listener> {
        &mut self.term
    }

    /// 当前滚动区域，行号从 0 起，左闭右开；整屏时为 `0..rows`。
    #[must_use]
    pub const fn scroll_region(&self) -> Range<usize> {
        self.region.start..self.region.end
    }

    /// 屏幕上的文字，每行一个字符串（去掉行尾空格）。`with_history` 为真时前面带上 scrollback。
    /// 只取字符，不含颜色（测试和诊断用）。
    #[must_use]
    pub fn text(&self, with_history: bool) -> Vec<String> {
        use alacritty_terminal::index::{Column, Line};
        let grid = self.term.grid();
        let first = if with_history {
            -i32::try_from(grid.history_size()).unwrap_or(0)
        } else {
            0
        };
        let last = i32::try_from(self.rows).unwrap_or(i32::MAX);
        (first..last)
            .map(|l| {
                (0..self.cols)
                    .map(|c| grid[Line(l)][Column(c)].c)
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    /// 当前标题（OSC 0/2）。
    #[must_use]
    pub fn title(&self) -> Option<String> {
        self.region.title.clone()
    }

    /// 到目前为止响过几次铃。
    #[must_use]
    pub fn bells(&self) -> u64 {
        self.listener.with(|s| s.bells)
    }

    /// 取走仿真器想写回 PTY 的回复（对设备属性查询、光标位置查询的应答等）。
    pub fn take_replies(&mut self) -> Vec<u8> {
        self.listener.with(|s| std::mem::take(&mut s.replies))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_follows_decstbm_ris_and_resize() {
        let mut e = Emu::new(20, 10, 100);
        assert_eq!(e.scroll_region(), 0..10);
        e.feed(b"\x1b[2;5r");
        assert_eq!(e.scroll_region(), 1..5);
        // 只给 top：bottom 缺省为屏幕底。0 当缺省。
        e.feed(b"\x1b[3r");
        assert_eq!(e.scroll_region(), 2..10);
        e.feed(b"\x1b[0;0r");
        assert_eq!(e.scroll_region(), 0..10);
        // top >= bottom 忽略。
        e.feed(b"\x1b[2;5r\x1b[6;4r");
        assert_eq!(e.scroll_region(), 1..5);
        // 越界截到屏幕高度。
        e.feed(b"\x1b[3;99r");
        assert_eq!(e.scroll_region(), 2..10);
        // 带中间字节的不是 DECSTBM（CSI ? r 是恢复私有模式）。
        e.feed(b"\x1b[?2;5r");
        assert_eq!(e.scroll_region(), 2..10);
        e.feed(b"\x1b[2;5r\x1bc");
        assert_eq!(e.scroll_region(), 0..10);
        e.feed(b"\x1b[2;5r");
        e.resize(20, 8);
        assert_eq!(e.scroll_region(), 0..8);
        e.feed(b"\x1b[2;5r");
        e.resize(20, 8);
        assert_eq!(e.scroll_region(), 1..5, "大小没变不复位");
        assert_eq!((e.cols(), e.rows()), (20, 8));
    }

    #[test]
    fn region_matches_term_behaviour() {
        // 区域真的在仿真器里生效：在 2..5 区域里换行只滚动这一段。
        let mut e = Emu::new(10, 6, 100);
        e.feed(b"\x1b[1;1Hrow0\x1b[2;1Hrow1\x1b[3;1Hrow2\x1b[4;1Hrow3\x1b[5;1Hrow4\x1b[6;1Hrow5");
        e.feed(b"\x1b[2;4r\x1b[4;1H\n");
        let row = |e: &Emu, l: i32| -> String {
            use alacritty_terminal::index::{Column, Line};
            (0..4)
                .map(|c| e.term().grid()[Line(l)][Column(c)].c)
                .collect()
        };
        assert_eq!(row(&e, 0), "row0");
        assert_eq!(row(&e, 1), "row2");
        assert_eq!(row(&e, 2), "row3");
        assert_eq!(row(&e, 4), "row4");
        assert_eq!(e.scroll_region(), 1..4);
    }

    #[test]
    fn title_bell_and_replies() {
        let mut e = Emu::new(20, 5, 10);
        assert_eq!(e.title(), None);
        e.feed(b"\x1b]2;hello\x07");
        assert_eq!(e.title().as_deref(), Some("hello"));
        e.feed(b"\x1b]0;\xe4\xb8\xad\xe6\x96\x87\x1b\\");
        assert_eq!(e.title().as_deref(), Some("中文"));
        e.feed(b"\x07\x07");
        assert_eq!(e.bells(), 2);
        // 设备状态查询（DSR 6）：仿真器回光标位置，由主机写回 PTY。
        e.feed(b"\x1b[3;4H\x1b[6n");
        assert_eq!(e.take_replies(), b"\x1b[3;4R");
        assert!(e.take_replies().is_empty());
        e.feed(b"\x1bc");
        assert_eq!(e.title(), None);
        // 标题栈：22 入栈，23 出栈；栈空时出栈不动；中间的分号当作标题的一部分。
        e.feed(b"\x1b]2;one\x07\x1b[22t\x1b]2;a;b\x07");
        assert_eq!(e.title().as_deref(), Some("a;b"));
        e.feed(b"\x1b[23t");
        assert_eq!(e.title().as_deref(), Some("one"));
        e.feed(b"\x1b[23t\x1b[14t");
        assert_eq!(e.title().as_deref(), Some("one"));
        for _ in 0..(TITLE_STACK_MAX_DEPTH + 5) {
            e.feed(b"\x1b[22t");
        }
        assert_eq!(e.region.title_stack.len(), TITLE_STACK_MAX_DEPTH);
        // 用不到的事件不影响状态。
        e.feed(b"\x1b]52;c;aGk=\x07\x1b]11;?\x07\x1b[18t");
    }

    #[test]
    fn replies_are_bounded() {
        let mut e = Emu::new(20, 5, 10);
        for _ in 0..20_000 {
            e.feed(b"\x1b[6n");
        }
        assert!(e.take_replies().len() <= MAX_REPLIES);
    }

    #[test]
    fn sync_update_is_buffered_until_stopped() {
        let mut e = Emu::new(20, 5, 10);
        e.feed(b"\x1b[?2026hhello");
        assert!(e.sync_deadline().is_some());
        let text = |e: &Emu| -> char {
            use alacritty_terminal::index::{Column, Line};
            e.term().grid()[Line(0)][Column(0)].c
        };
        assert_eq!(text(&e), ' ');
        e.stop_sync();
        assert_eq!(text(&e), 'h');
        assert!(e.sync_deadline().is_none());
    }

    #[test]
    fn text_extracts_rows_with_and_without_history() {
        let mut e = Emu::new(5, 2, 10);
        e.feed(b"ab\r\ncd");
        assert_eq!(e.text(false), vec!["ab", "cd"]);
        assert_eq!(e.text(true), vec!["ab", "cd"]);
        e.feed(b"\r\nef");
        assert_eq!(e.text(false), vec!["cd", "ef"]);
        assert_eq!(e.text(true), vec!["ab", "cd", "ef"]);
    }

    #[test]
    fn zero_size_is_clamped() {
        let e = Emu::new(0, 0, 0);
        assert_eq!((e.cols(), e.rows()), (1, 1));
        assert!(format!("{e:?}").contains("Emu"));
        let size = Size { cols: 3, rows: 2 };
        assert_eq!(
            (size.total_lines(), size.screen_lines(), size.columns()),
            (2, 2, 3)
        );
    }
}
