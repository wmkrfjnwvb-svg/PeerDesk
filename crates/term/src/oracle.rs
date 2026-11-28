//! 快照的“标准答案”比较：两个仿真器的状态是不是完全一致。
//!
//! 逐格比较字符、零宽字符、宽字符标记、前景、背景、属性、下划线颜色、链接，再比较光标（位置、
//! 等待换行、笔）、保存的光标、所有模式、滚动区域、光标形状、调色板、标题，以及 scrollback 的每一行。
//! 在备用屏时主屏也要比较（见 [`crate::snapshot`] 里的说明）。

use alacritty_terminal::grid::{Dimensions, Grid};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Cell;
use alacritty_terminal::term::TermMode;

use crate::emu::Emu;
use crate::snapshot::with_screens;

/// 一个格子里和显示有关的全部内容，便于比较和打印。
#[derive(Debug, PartialEq)]
struct CellView {
    c: char,
    zerowidth: Vec<char>,
    fg: String,
    bg: String,
    flags: u16,
    underline: String,
    link: Option<String>,
}

/// 不分配内存的快速比较；只有发现不同时才生成可读的描述。
fn same(a: &Cell, b: &Cell) -> bool {
    a.c == b.c
        && a.fg == b.fg
        && a.bg == b.bg
        && a.flags == b.flags
        && a.zerowidth() == b.zerowidth()
        && a.underline_color() == b.underline_color()
        && a.hyperlink().map(|h| h.uri().to_owned()) == b.hyperlink().map(|h| h.uri().to_owned())
}

fn view(cell: &Cell) -> CellView {
    CellView {
        c: cell.c,
        zerowidth: cell.zerowidth().map(<[char]>::to_vec).unwrap_or_default(),
        fg: format!("{:?}", cell.fg),
        bg: format!("{:?}", cell.bg),
        flags: cell.flags.bits(),
        underline: format!("{:?}", cell.underline_color()),
        link: cell.hyperlink().map(|h| h.uri().to_owned()),
    }
}

/// 一块屏幕里的状态（不含格子）。
#[derive(Debug, PartialEq)]
struct GridState {
    columns: usize,
    screen_lines: usize,
    history: usize,
    cursor: (i32, usize, bool),
    template: CellView,
    saved: (i32, usize),
    saved_template: CellView,
}

fn state(grid: &Grid<Cell>) -> GridState {
    GridState {
        columns: grid.columns(),
        screen_lines: grid.screen_lines(),
        history: grid.history_size(),
        cursor: (
            grid.cursor.point.line.0,
            grid.cursor.point.column.0,
            grid.cursor.input_needs_wrap,
        ),
        template: view(&grid.cursor.template),
        saved: (
            grid.saved_cursor.point.line.0,
            grid.saved_cursor.point.column.0,
        ),
        saved_template: view(&grid.saved_cursor.template),
    }
}

fn compare_grids(name: &str, a: &Grid<Cell>, b: &Grid<Cell>) -> Option<String> {
    let (sa, sb) = (state(a), state(b));
    if sa != sb {
        return Some(format!("{name}: 屏幕状态不同\n  A: {sa:?}\n  B: {sb:?}"));
    }
    let first = -i32::try_from(sa.history).unwrap_or(i32::MAX);
    let last = i32::try_from(sa.screen_lines).unwrap_or(i32::MAX);
    for l in first..last {
        for c in 0..sa.columns {
            let (ca, cb) = (&a[Line(l)][Column(c)], &b[Line(l)][Column(c)]);
            if !same(ca, cb) {
                return Some(format!(
                    "{name}: 第 {l} 行第 {c} 列不同（负数行是 scrollback）\n  A: {:?}\n  B: {:?}",
                    view(ca),
                    view(cb)
                ));
            }
        }
    }
    None
}

/// 比较两个仿真器。一致返回 `None`，不一致返回第一处差异的描述。
///
/// 需要 `&mut`：备用屏时要临时切换才能读到主屏，比较完会还原。
pub fn diff(a: &mut Emu, b: &mut Emu) -> Option<String> {
    if (a.cols(), a.rows()) != (b.cols(), b.rows()) {
        return Some("尺寸不同".to_owned());
    }
    // VI 模式只是界面上的光标，不是终端状态。
    let modes = |e: &Emu| *e.term().mode() & !TermMode::VI;
    if modes(a) != modes(b) {
        return Some(format!(
            "模式不同\n  A: {:?}\n  B: {:?}",
            modes(a),
            modes(b)
        ));
    }
    if a.scroll_region() != b.scroll_region() {
        return Some(format!(
            "滚动区域不同：A {:?}，B {:?}",
            a.scroll_region(),
            b.scroll_region()
        ));
    }
    if a.title() != b.title() {
        return Some(format!("标题不同：A {:?}，B {:?}", a.title(), b.title()));
    }
    if a.term().cursor_style() != b.term().cursor_style() {
        return Some("光标形状不同".to_owned());
    }
    for i in 0..269usize {
        let (ca, cb) = (a.term().colors()[i], b.term().colors()[i]);
        if ca != cb {
            return Some(format!("调色板第 {i} 项不同：A {ca:?}，B {cb:?}"));
        }
    }
    with_screens(a, |a, pa, aa| {
        with_screens(b, |_, pb, ab| {
            let _ = a;
            if let Some(d) = compare_grids("主屏", pa, pb) {
                return Some(d);
            }
            match (aa, ab) {
                (Some(x), Some(y)) => compare_grids("备用屏", x, y),
                (None, None) => None,
                (Some(_), None) | (None, Some(_)) => Some("备用屏状态不同".to_owned()),
            }
        })
    })
}
