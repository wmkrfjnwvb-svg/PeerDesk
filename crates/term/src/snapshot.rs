//! 快照：把仿真器的状态序列化成转义序列。
//!
//! 一个全新的、同样大小的仿真器吃下这段字节后，屏幕、滚动区域之外的 scrollback、光标、模式都和
//! 原仿真器一致（见 `docs/research/T-terminal-design.md` 第 3 节）。控制端因此不需要为快照另写
//! 一条代码路径，和 tmux 重新连接时重画屏幕是同一个思路。
//!
//! 顺序：
//! 1. `ESC c` 复位；
//! 2. 主屏：最近 N 行 scrollback 加整屏，一路顺着写下去（自然换行的行末不加 CRLF，保留换行标记，
//!    控制端改大小时才能正确重排）；
//! 3. 如果当前在备用屏：主屏的光标和笔，再 `?1049h`，然后写备用屏；
//! 4. 保存的光标（DECSC）、滚动区域、原点模式、光标位置、“等待换行”状态、笔（颜色和属性）；
//! 5. 其余模式（鼠标、括号粘贴、应用光标键等）、kitty 键盘协议、光标形状、调色板、标题。
//!
//! # 公开接口够不够用（`alacritty_terminal` 0.26.0）
//!
//! - 备用屏时主屏没有读取方法，只能 `swap_alt()` 切过去。`swap_alt` 切到备用屏时会清空备用屏，
//!   所以先克隆备用屏，用完切回来再整个写回（`grid_mut()`）。快照因此需要 `&mut Emu`，
//!   并且有一个已知的、可忽略的副作用：主屏保存的光标（DECSC）被设成当前光标。
//!   用 `?1049h` 进备用屏时本来就是这样，只有用 `?47`/`?1047` 进入并且之前在主屏存过光标才会不同。
//! - 滚动区域、标题：见 [`crate::emu`]，自己跟踪。
//! - 取不到、也不还原的状态：自定义制表位（HTS/TBC）、当前字符集（`ESC ( 0` 的画线模式；
//!   画线字符本身已经在格子里是 Unicode，只影响之后的输出）、标题栈、OSC 8 之外的 OSC。
//!   这些在 Agent 和常见全屏程序里几乎不出现；要补的话得在主机侧再加一个字节流扫描器，或者给
//!   alacritty_terminal 提一个补丁。

use std::fmt::Write as _;
use std::io::Write as _;

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};

use crate::emu::Emu;

/// 快照选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotOptions {
    /// 最多带多少行 scrollback。
    pub max_history_lines: usize,
    /// scrollback 部分最多多少字节（超出时去掉最旧的行）。
    pub max_history_bytes: usize,
}

impl Default for SnapshotOptions {
    fn default() -> Self {
        Self {
            max_history_lines: 10_000,
            max_history_bytes: 2 * 1024 * 1024,
        }
    }
}

/// 参与比较和输出的文字属性位（不含换行、宽字符这类结构标记）。
fn sgr_flags() -> Flags {
    Flags::INVERSE
        | Flags::BOLD
        | Flags::ITALIC
        | Flags::UNDERLINE
        | Flags::DIM
        | Flags::HIDDEN
        | Flags::STRIKEOUT
        | Flags::DOUBLE_UNDERLINE
        | Flags::UNDERCURL
        | Flags::DOTTED_UNDERLINE
        | Flags::DASHED_UNDERLINE
}

/// “笔”：之后写入的字符带什么颜色和属性。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Pen {
    fg: Color,
    bg: Color,
    flags: Flags,
    underline: Option<Color>,
}

impl Pen {
    fn default_pen() -> Self {
        Self::of(&Cell::default())
    }

    fn of(cell: &Cell) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags & sgr_flags(),
            underline: cell.underline_color(),
        }
    }
}

/// 是不是没有任何内容的默认空格。
fn is_blank(cell: &Cell) -> bool {
    cell.c == ' '
        && cell.fg == Color::Named(NamedColor::Foreground)
        && cell.bg == Color::Named(NamedColor::Background)
        && cell.flags.is_empty()
        && cell.extra.is_none()
}

/// 去掉控制字符，免得标题、链接地址把我们自己的转义序列截断或注入。
fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// 输出缓冲加“终端现在在什么状态”的记账。
struct Out {
    buf: Vec<u8>,
    pen: Pen,
    link: Option<(String, String)>,
    /// 我们认为光标在本行的哪一列。
    col: usize,
    /// 上一行是不是自然换行的（下一行不用 CRLF）。
    prev_wrapped: bool,
    /// 这一屏是不是已经写过行（第一行前面不用 CRLF）。
    started: bool,
}

impl Out {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            pen: Pen::default_pen(),
            link: None,
            col: 0,
            prev_wrapped: false,
            started: false,
        }
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    fn fmt(&mut self, args: std::fmt::Arguments<'_>) {
        // 写 Vec<u8> 不会失败。
        let _ = self.buf.write_fmt(args);
    }

    /// 绝对定位，行列都从 0 起。
    fn cup(&mut self, row: usize, col: usize) {
        self.fmt(format_args!("\x1b[{};{}H", row + 1, col + 1));
        self.col = col;
    }

    fn set_link(&mut self, want: Option<(String, String)>) {
        if self.link == want {
            return;
        }
        match &want {
            Some((id, uri)) if id.is_empty() => self.fmt(format_args!("\x1b]8;;{uri}\x1b\\")),
            Some((id, uri)) => self.fmt(format_args!("\x1b]8;id={id};{uri}\x1b\\")),
            None => self.raw(b"\x1b]8;;\x1b\\"),
        }
        self.link = want;
    }

    fn set_pen(&mut self, want: &Pen) {
        if self.pen == *want {
            return;
        }
        self.raw(b"\x1b[0");
        let f = want.flags;
        for (flag, code) in [
            (Flags::BOLD, "1"),
            (Flags::DIM, "2"),
            (Flags::ITALIC, "3"),
            (Flags::UNDERLINE, "4"),
            (Flags::DOUBLE_UNDERLINE, "4:2"),
            (Flags::UNDERCURL, "4:3"),
            (Flags::DOTTED_UNDERLINE, "4:4"),
            (Flags::DASHED_UNDERLINE, "4:5"),
            (Flags::INVERSE, "7"),
            (Flags::HIDDEN, "8"),
            (Flags::STRIKEOUT, "9"),
        ] {
            if f.contains(flag) {
                self.fmt(format_args!(";{code}"));
            }
        }
        let mut params = String::new();
        color_params(&mut params, want.fg, true);
        color_params(&mut params, want.bg, false);
        if let Some(c) = want.underline {
            underline_params(&mut params, c);
        }
        self.raw(params.as_bytes());
        self.raw(b"m");
        self.pen = want.clone();
    }

    fn reset_pen(&mut self) {
        self.set_pen(&Pen::default_pen());
    }

    /// 写一个格子：笔、链接、字符、零宽字符。调用者负责光标在正确的列。
    fn write_cell(&mut self, cell: &Cell, width: usize) {
        self.set_pen(&Pen::of(cell));
        self.set_link(cell.hyperlink().map(|h| (clean_id(h.id()), clean(h.uri()))));
        let mut tmp = [0u8; 4];
        self.raw(cell.c.encode_utf8(&mut tmp).as_bytes());
        if let Some(zw) = cell.zerowidth() {
            for c in zw {
                self.raw(c.encode_utf8(&mut tmp).as_bytes());
            }
        }
        self.col += width;
    }
}

/// 链接 id 里带 `;`、`:` 或控制字符就不带 id（还原后由控制端自己编号）。
fn clean_id(id: &str) -> String {
    if id.chars().any(|c| c.is_control() || c == ';' || c == ':') {
        String::new()
    } else {
        id.to_owned()
    }
}

/// 前景（`fg == true`）或背景颜色的 SGR 参数，每个参数前面带分号。
fn color_params(out: &mut String, color: Color, fg: bool) {
    let (base, bright, ext) = if fg {
        (30u16, 90u16, 38u16)
    } else {
        (40, 100, 48)
    };
    match color {
        Color::Named(named) => {
            let n = named as usize;
            if n < 8 {
                let _ = write!(out, ";{}", base + u16::try_from(n).unwrap_or(0));
            } else if n < 16 {
                let _ = write!(out, ";{}", bright + u16::try_from(n - 8).unwrap_or(0));
            }
            // 默认前景、背景色：前面的 `0` 已经复位过了，不用再写；
            // 其余具名色（光标色、暗色系）不会出现在格子里。
        }
        Color::Indexed(i) => {
            let _ = write!(out, ";{ext};5;{i}");
        }
        Color::Spec(rgb) => {
            let _ = write!(out, ";{ext};2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
    }
}

fn underline_params(out: &mut String, color: Color) {
    match color {
        Color::Indexed(i) => {
            let _ = write!(out, ";58;5;{i}");
        }
        Color::Spec(rgb) => {
            let _ = write!(out, ";58;2;{};{};{}", rgb.r, rgb.g, rgb.b);
        }
        Color::Named(_) => {}
    }
}

/// 下一个制表位（默认每 8 列一个；最右列是终点）。
const fn next_tab_stop(col: usize, cols: usize) -> usize {
    let next = (col / 8 + 1) * 8;
    let last = cols.saturating_sub(1);
    if next < last {
        next
    } else {
        last
    }
}

/// 写一行。返回这一行是否是自然换行到下一行的。
fn emit_row(out: &mut Out, grid: &Grid<Cell>, line: Line, continuation: bool) -> bool {
    let cols = grid.columns();
    let row = &grid[line];
    let wrapped = row[Column(cols - 1)].flags.contains(Flags::WRAPLINE);
    // 行尾连续的默认空格不用写（新仿真器本来就是空的）。
    let mut end = (0..cols)
        .rev()
        .find(|c| !is_blank(&row[Column(*c)]))
        .map_or(0, |c| c + 1);
    if continuation {
        // 上一行在等待换行，这一行的第一格必须真的写一个字符才会触发换行。
        end = end.max(1);
    }
    for c in 0..end {
        let cell = &row[Column(c)];
        let flags = cell.flags;
        if flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        if flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            // 宽字符放不下被挤到下一行：光标要停在最后一列，下一行的宽字符才会触发同样的换行。
            if out.col != c {
                out.fmt(format_args!("\x1b[{}G", c + 1));
                out.col = c;
            }
            continue;
        }
        let forced = continuation && c == 0;
        if is_blank(cell) && !forced {
            // 中间的默认空格不写，遇到有内容的格子时用 CHA 跳过去。
            continue;
        }
        if out.col != c {
            out.fmt(format_args!("\x1b[{}G", c + 1));
            out.col = c;
        }
        if cell.c == '\t' {
            // 制表符格子：先按它自己的属性写一个空格占位，再退回去写制表符
            // （alacritty 只在格子里是空格时才把它改成制表符，且不动颜色）。
            let mut blank = cell.clone();
            blank.c = ' ';
            out.write_cell(&blank, 1);
            out.fmt(format_args!("\x1b[{}G", c + 1));
            out.raw(b"\t");
            out.col = next_tab_stop(c, cols);
        } else {
            let width = if flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            out.write_cell(cell, width);
        }
    }
    wrapped
}

/// 顺着写 `first..=last` 这些行（行号可以是负的，表示 scrollback）。
fn emit_flow(out: &mut Out, grid: &Grid<Cell>, first: i32, last: i32) {
    for l in first..=last {
        let continuation = out.started && out.prev_wrapped;
        if out.started && !out.prev_wrapped {
            out.reset_pen();
            out.set_link(None);
            out.raw(b"\r\n");
        }
        out.started = true;
        out.col = 0;
        out.prev_wrapped = emit_row(out, grid, Line(l), continuation);
    }
}

/// 要读主屏和（如果有的话）备用屏时，借出两块屏幕。
///
/// 在备用屏时主屏要靠 `swap_alt()` 才能读到；`swap_alt` 切到备用屏会清空备用屏，所以事先克隆、
/// 事后写回。先 [`Emu::stop_sync`]，保证屏幕状态已经包含收到的全部字节。
pub(crate) fn with_screens<R>(
    emu: &mut Emu,
    f: impl FnOnce(&Emu, &Grid<Cell>, Option<&Grid<Cell>>) -> R,
) -> R {
    emu.stop_sync();
    if !emu.term().mode().contains(TermMode::ALT_SCREEN) {
        return f(emu, emu.term().grid(), None);
    }
    let alt = emu.term().grid().clone();
    emu.term_mut().swap_alt();
    let result = f(emu, emu.term().grid(), Some(&alt));
    emu.term_mut().swap_alt();
    *emu.term_mut().grid_mut() = alt;
    result
}

fn row_to_usize(line: Line) -> usize {
    usize::try_from(line.0).unwrap_or(0)
}

/// 光标所在位置、笔等“当前屏”的收尾状态。`grid` 是当前屏。
fn emit_cursor_state(out: &mut Out, emu: &Emu, grid: &Grid<Cell>) {
    let mode = *emu.term().mode();
    let cols = grid.columns();
    let region = emu.scroll_region();
    let cursor = &grid.cursor;

    // 保存的光标（DECSC）：用绝对坐标，所以要在设原点模式之前。
    let saved = &grid.saved_cursor;
    if saved.point != Default::default() || saved.template != Cell::default() {
        out.cup(row_to_usize(saved.point.line), saved.point.column.0);
        out.set_pen(&Pen::of(&saved.template));
        out.set_link(
            saved
                .template
                .hyperlink()
                .map(|h| (clean_id(h.id()), clean(h.uri()))),
        );
        out.raw(b"\x1b7");
    }

    // 滚动区域（会让光标回家）和原点模式。
    out.reset_pen();
    out.set_link(None);
    if region != (0..emu.rows()) {
        out.fmt(format_args!("\x1b[{};{}r", region.start + 1, region.end));
    }
    let origin = mode.contains(TermMode::ORIGIN);
    if origin {
        out.raw(b"\x1b[?6h");
    }
    let top = if origin { region.start } else { 0 };

    let line = row_to_usize(cursor.point.line);
    let column = cursor.point.column.0.min(cols.saturating_sub(1));
    out.cup(line.saturating_sub(top), column);

    // 光标停在最后一列并且等着换行：只有真的在最后一列写入一个字符才能进入这个状态。
    // 把那个格子原样再写一遍（内容、属性都和原来一样，格子不变）。
    if cursor.input_needs_wrap {
        let cell = &grid[cursor.point.line][Column(column)];
        let (col, width) = if cell.flags.contains(Flags::WIDE_CHAR_SPACER) && column > 0 {
            (column - 1, 2)
        } else {
            (column, 1)
        };
        let target = &grid[cursor.point.line][Column(col)];
        out.cup(line.saturating_sub(top), col);
        out.write_cell(target, width);
    }

    // 笔：之后写入的字符用什么颜色和属性、是否在链接里。
    out.set_pen(&Pen::of(&cursor.template));
    out.set_link(
        cursor
            .template
            .hyperlink()
            .map(|h| (clean_id(h.id()), clean(h.uri()))),
    );
}

/// 不影响屏幕内容的模式、光标形状、调色板、标题。
fn emit_modes(out: &mut Out, emu: &Emu) {
    let mode = *emu.term().mode();
    // 鼠标模式在 alacritty 里互相排斥，先全部关掉再开需要的。
    out.raw(b"\x1b[?1000l\x1b[?1002l\x1b[?1003l");
    for (flag, code) in [
        (TermMode::SHOW_CURSOR, 25),
        (TermMode::APP_CURSOR, 1),
        (TermMode::BRACKETED_PASTE, 2004),
        (TermMode::MOUSE_REPORT_CLICK, 1000),
        (TermMode::MOUSE_DRAG, 1002),
        (TermMode::MOUSE_MOTION, 1003),
        (TermMode::SGR_MOUSE, 1006),
        (TermMode::UTF8_MOUSE, 1005),
        (TermMode::FOCUS_IN_OUT, 1004),
        (TermMode::ALTERNATE_SCROLL, 1007),
        (TermMode::URGENCY_HINTS, 1042),
    ] {
        let on = mode.contains(flag);
        out.fmt(format_args!("\x1b[?{code}{}", if on { 'h' } else { 'l' }));
    }
    out.raw(if mode.contains(TermMode::APP_KEYPAD) {
        b"\x1b="
    } else {
        b"\x1b>"
    });
    // 这三个会影响之后的写入，放在所有内容之后。
    out.fmt(format_args!(
        "\x1b[?7{}",
        if mode.contains(TermMode::LINE_WRAP) {
            'h'
        } else {
            'l'
        }
    ));
    out.fmt(format_args!(
        "\x1b[20{}",
        if mode.contains(TermMode::LINE_FEED_NEW_LINE) {
            'h'
        } else {
            'l'
        }
    ));
    out.fmt(format_args!(
        "\x1b[4{}",
        if mode.contains(TermMode::INSERT) {
            'h'
        } else {
            'l'
        }
    ));

    // kitty 键盘协议当前生效的标志位。
    let mut kitty = 0u8;
    for (flag, bit) in [
        (TermMode::DISAMBIGUATE_ESC_CODES, 1u8),
        (TermMode::REPORT_EVENT_TYPES, 2),
        (TermMode::REPORT_ALTERNATE_KEYS, 4),
        (TermMode::REPORT_ALL_KEYS_AS_ESC, 8),
        (TermMode::REPORT_ASSOCIATED_TEXT, 16),
    ] {
        if mode.contains(flag) {
            kitty |= bit;
        }
    }
    if kitty != 0 {
        out.fmt(format_args!("\x1b[={kitty};1u"));
    }

    // 光标形状（DECSCUSR）。
    let style = emu.term().cursor_style();
    let code = match (style.shape, style.blinking) {
        (CursorShape::Block, true) => 1,
        (CursorShape::Underline, true) => 3,
        (CursorShape::Underline, false) => 4,
        (CursorShape::Beam, true) => 5,
        (CursorShape::Beam, false) => 6,
        (CursorShape::Block | CursorShape::HollowBlock | CursorShape::Hidden, false)
        | (CursorShape::HollowBlock | CursorShape::Hidden, true) => 2,
    };
    out.fmt(format_args!("\x1b[{code} q"));

    // 调色板：只发应用改过的。
    let colors = emu.term().colors();
    for index in 0..259usize {
        if let Some(rgb) = colors[index] {
            let spec = format!("rgb:{:02x}/{:02x}/{:02x}", rgb.r, rgb.g, rgb.b);
            match index {
                0..=255 => out.fmt(format_args!("\x1b]4;{index};{spec}\x1b\\")),
                256 => out.fmt(format_args!("\x1b]10;{spec}\x1b\\")),
                257 => out.fmt(format_args!("\x1b]11;{spec}\x1b\\")),
                _ => out.fmt(format_args!("\x1b]12;{spec}\x1b\\")),
            }
        }
    }

    if let Some(title) = emu.title() {
        out.fmt(format_args!("\x1b]2;{}\x1b\\", clean(&title)));
    }
}

/// 生成主屏部分（含 scrollback）。`first` 是最早的行号（负数）。
/// 返回输出和其中 scrollback 部分的字节数。
fn render_primary(grid: &Grid<Cell>, first: i32) -> (Out, usize) {
    let mut out = Out::new();
    out.raw(b"\x1bc");
    if first < 0 {
        emit_flow(&mut out, grid, first, -1);
    }
    let history_bytes = out.buf.len();
    let bottom = i32::try_from(grid.screen_lines()).unwrap_or(i32::MAX) - 1;
    emit_flow(&mut out, grid, 0, bottom);
    (out, history_bytes)
}

/// 取最后 `keep` 行 scrollback 的起点：不在自然换行的中间切断。
fn history_start(grid: &Grid<Cell>, keep: usize) -> i32 {
    let total = grid.history_size();
    let mut first = -i32::try_from(keep).unwrap_or(i32::MAX);
    let oldest = -i32::try_from(total).unwrap_or(i32::MAX);
    while first < 0
        && first > oldest
        && grid[Line(first - 1)][Column(grid.columns() - 1)]
            .flags
            .contains(Flags::WRAPLINE)
    {
        first += 1;
    }
    first
}

/// 快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// 转义序列：新仿真器吃下它就得到当时的状态。
    pub bytes: Vec<u8>,
    /// 快照时字节流末尾有多少字节属于没结束的转义序列（见 [`Emu::pending_len`]）；
    /// `None` 表示那段序列超过 64 KB，不知道多长。
    /// 快照反映的是这些字节**之前**的状态，所以后续输出要从 `fed - pending` 开始发。
    pub pending: Option<usize>,
}

/// 序列化仿真器的当前状态。
///
/// 会先结束同步更新（见 [`Emu::stop_sync`]）。备用屏时需要临时切换屏幕，所以要 `&mut`；
/// 调用前后仿真器状态不变（见模块说明里的唯一例外）。
pub fn snapshot(emu: &mut Emu, opts: &SnapshotOptions) -> Snapshot {
    let pending = emu.pending_len();
    let bytes = with_screens(emu, |emu, primary, alt| {
        // scrollback 超过字节预算时，按比例减少行数重新生成（行数严格递减，一定会停）。
        let mut keep = primary.history_size().min(opts.max_history_lines);
        let mut out = loop {
            let (out, history_bytes) = render_primary(primary, history_start(primary, keep));
            if keep == 0 || history_bytes <= opts.max_history_bytes {
                break out;
            }
            let scaled = keep.saturating_mul(opts.max_history_bytes) / history_bytes;
            keep = (scaled - scaled / 10).min(keep - 1);
        };
        match alt {
            None => emit_cursor_state(&mut out, emu, primary),
            Some(alt) => {
                // 主屏的光标和笔先摆好，再进备用屏（`?1049h` 会记下这个光标）。
                let cursor = &primary.cursor;
                out.reset_pen();
                out.set_link(None);
                out.cup(
                    row_to_usize(cursor.point.line),
                    cursor
                        .point
                        .column
                        .0
                        .min(primary.columns().saturating_sub(1)),
                );
                out.set_pen(&Pen::of(&cursor.template));
                out.raw(b"\x1b[?1049h\x1b[H\x1b[0m");
                out.pen = Pen::default_pen();
                out.link = None;
                out.started = false;
                out.prev_wrapped = false;
                out.col = 0;
                let bottom = i32::try_from(alt.screen_lines()).unwrap_or(i32::MAX) - 1;
                emit_flow(&mut out, alt, 0, bottom);
                emit_cursor_state(&mut out, emu, alt);
            }
        }
        emit_modes(&mut out, emu);
        out.buf
    });
    Snapshot { bytes, pending }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_underline_colors_are_not_emitted() {
        let mut s = String::new();
        underline_params(&mut s, Color::Named(NamedColor::Red));
        assert!(s.is_empty());
        underline_params(&mut s, Color::Indexed(5));
        assert_eq!(s, ";58;5;5");
    }

    #[test]
    fn link_ids_with_separators_are_dropped() {
        assert_eq!(clean_id("abc"), "abc");
        assert_eq!(clean_id("a;b"), "");
        assert_eq!(clean_id("a:b"), "");
        assert_eq!(clean("a\x1bb\n"), "ab");
    }
}
