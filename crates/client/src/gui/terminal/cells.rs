//! 一行格子 → 绘制规格：背景色块、文字段、画线字符、下划线和删除线。不碰字体和 egui 的上下文。
//!
//! 文字按格子定位：每一段文字从某一列开始，每个字占 1 格或 2 格（宽字符）。画的时候每段单独排版、
//! 放在“列 × 格宽”的位置，段里的字距调成正好一格（见 `render.rs`），所以中文、表情、
//! 字体里没有而退到别的字体的字，都不会把后面的字挤歪（“网格不漂移”）。
//!
//! 分段的规则：颜色、粗体、斜体、宽度（1 格或 2 格）都相同、而且列挨着的字放一段。空格不画字，
//! 只断开段落；画线字符不进文字段（自己画，见 [`super::boxdraw`]）；带组合字符（声调、重音）的格子
//! 自成一段，组合字符跟在它后面。宽字符后面的占位格（`WIDE_CHAR_SPACER`）不单独画。
//!
//! 只保留真正的组合附加符号（U+0300 这一类）。零宽连接符（ZWJ）、变体选择符 egui 不会排（它不做字形组合），
//! 不画：连起来的表情（👨‍👩‍👧）按仿真器给的格子各画各的，和格子对得上，只是不合成一个。

use std::hash::{Hash, Hasher};

use eframe::egui::Color32;
use peerdesk_term::alacritty_terminal::term::cell::{Cell, Flags};
use peerdesk_term::alacritty_terminal::vte::ansi::Color as AnsiColor;

use super::boxdraw;
use super::colors::Resolver;

/// 一段背景色（左闭右开的列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// 起始列。
    pub start: usize,
    /// 结束列（不含）。
    pub end: usize,
    /// 颜色。
    pub color: Color32,
}

/// 字的样式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Style {
    /// 颜色。
    pub fg: Color32,
    /// 粗体。
    pub bold: bool,
    /// 斜体。
    pub italic: bool,
}

/// 一段文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRun {
    /// 起始列。
    pub col: usize,
    /// 每个字占几格（1 或 2）。
    pub width: usize,
    /// 一共占几格。
    pub cells: usize,
    /// 文字（组合字符跟在它的基字后面）。
    pub text: String,
    /// 样式。
    pub style: Style,
    /// 这一段有组合字符（排版时不能把字距平均摊到每个字上）。
    pub combining: bool,
}

/// 一个自己画的画线或方块字符。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoxCell {
    /// 列。
    pub col: usize,
    /// 字符。
    pub c: char,
    /// 颜色。
    pub color: Color32,
}

/// 线的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineKind {
    /// 下划线。
    Underline,
    /// 双下划线。
    Double,
    /// 波浪线（拼写检查、诊断信息）。
    Curly,
    /// 点线。
    Dotted,
    /// 虚线。
    Dashed,
    /// 删除线。
    Strike,
}

/// 一段下划线或删除线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deco {
    /// 起始列。
    pub start: usize,
    /// 结束列（不含）。
    pub end: usize,
    /// 种类。
    pub kind: LineKind,
    /// 颜色。
    pub color: Color32,
}

/// 一行的绘制规格。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowSpec {
    /// 背景色块（默认背景不画）。
    pub bgs: Vec<Span>,
    /// 文字段。
    pub texts: Vec<TextRun>,
    /// 画线、方块字符。
    pub boxes: Vec<BoxCell>,
    /// 下划线、删除线。
    pub decos: Vec<Deco>,
}

/// 是不是要画的组合附加符号（声调、重音等）。
#[must_use]
pub fn is_combining_mark(c: char) -> bool {
    matches!(
        u32::from(c),
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

fn underline_kind(flags: Flags) -> Option<LineKind> {
    if flags.contains(Flags::UNDERCURL) {
        Some(LineKind::Curly)
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Some(LineKind::Double)
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Some(LineKind::Dotted)
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Some(LineKind::Dashed)
    } else if flags.contains(Flags::UNDERLINE) {
        Some(LineKind::Underline)
    } else {
        None
    }
}

fn push_span(spans: &mut Vec<Span>, start: usize, end: usize, color: Color32) {
    if let Some(last) = spans.last_mut() {
        if last.end == start && last.color == color {
            last.end = end;
            return;
        }
    }
    spans.push(Span { start, end, color });
}

fn push_deco(decos: &mut Vec<Deco>, start: usize, end: usize, kind: LineKind, color: Color32) {
    if let Some(last) = decos
        .iter_mut()
        .rev()
        .find(|d| d.kind == kind && d.end == start)
    {
        if last.color == color {
            last.end = end;
            return;
        }
    }
    decos.push(Deco {
        start,
        end,
        kind,
        color,
    });
}

/// 决定格子颜色的东西：前景、背景、暗淡/反显/隐藏。
type StyleKey = (AnsiColor, AnsiColor, Flags);

/// 把一行格子变成绘制规格。`cells` 是从第 0 列起的格子（最多 `cols` 个）。
#[must_use]
pub fn build_row<'a>(cells: impl Iterator<Item = &'a Cell>, r: &Resolver<'_>) -> RowSpec {
    let mut spec = RowSpec::default();
    let default_bg = r.scheme().bg;
    // 挨着的格子多半同色：上一个格子的结果直接用（最小对比度要算好几次幂，满屏刷新时省一大截）
    let mut memo: Option<(StyleKey, (Color32, Color32))> = None;
    let style_flags = Flags::DIM | Flags::INVERSE | Flags::HIDDEN;
    for (col, cell) in cells.enumerate() {
        let flags = cell.flags;
        if flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let width = if flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        let end = col + width;
        let key = (cell.fg, cell.bg, flags & style_flags);
        let (fg, bg) = match memo {
            Some((k, v)) if k == key => v,
            Some(_) | None => {
                let v = r.cell(cell.fg, cell.bg, flags);
                memo = Some((key, v));
                v
            }
        };
        if bg != default_bg {
            push_span(&mut spec.bgs, col, end, bg);
        }
        if let Some(kind) = underline_kind(flags) {
            let color = cell.underline_color().map_or(fg, |c: AnsiColor| r.color(c));
            push_deco(&mut spec.decos, col, end, kind, color);
        }
        if flags.contains(Flags::STRIKEOUT) {
            push_deco(&mut spec.decos, col, end, LineKind::Strike, fg);
        }
        let c = cell.c;
        if flags.contains(Flags::HIDDEN)
            || flags.contains(Flags::LEADING_WIDE_CHAR_SPACER)
            || c == ' '
            || c == '\t'
            || c.is_control()
        {
            continue;
        }
        if boxdraw::handles(c) {
            spec.boxes.push(BoxCell { col, c, color: fg });
            continue;
        }
        let style = Style {
            fg,
            bold: flags.contains(Flags::BOLD),
            italic: flags.contains(Flags::ITALIC),
        };
        let marks: Vec<char> = cell
            .zerowidth()
            .unwrap_or_default()
            .iter()
            .copied()
            .filter(|c| is_combining_mark(*c))
            .collect();
        let combining = !marks.is_empty();
        if let Some(last) = spec.texts.last_mut() {
            if !combining
                && !last.combining
                && last.style == style
                && last.width == width
                && last.col + last.cells == col
            {
                last.text.push(c);
                last.cells += width;
                continue;
            }
        }
        let mut text = String::new();
        text.push(c);
        text.extend(marks);
        spec.texts.push(TextRun {
            col,
            width,
            cells: width,
            text,
            style,
            combining,
        });
    }
    spec
}

fn color_key(c: AnsiColor) -> u32 {
    match c {
        AnsiColor::Named(n) => n as u32,
        AnsiColor::Spec(rgb) => 0x0100_0000 | u32::from_be_bytes([0, rgb.r, rgb.g, rgb.b]),
        AnsiColor::Indexed(i) => 0x0200_0000 | u32::from(i),
    }
}

/// 一行格子内容的散列（字符、颜色、属性、组合字符、下划线颜色）：内容一样的行（只是滚动了位置）
/// 可以直接用缓存里排好的版。
#[must_use]
pub fn row_hash<'a>(cells: impl Iterator<Item = &'a Cell>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for cell in cells {
        cell.c.hash(&mut h);
        color_key(cell.fg).hash(&mut h);
        color_key(cell.bg).hash(&mut h);
        cell.flags.hash(&mut h);
        if let Some(z) = cell.zerowidth() {
            z.hash(&mut h);
        }
        cell.underline_color().map(color_key).hash(&mut h);
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::terminal::colors::Scheme;
    use peerdesk_term::alacritty_terminal::index::{Column, Line};
    use peerdesk_term::alacritty_terminal::term::color::Colors;
    use peerdesk_term::emu::Emu;

    /// 仿真器吃下字节后第 `line` 行的规格。
    fn row_of(bytes: &[u8], cols: u16, line: i32) -> RowSpec {
        let mut e = Emu::new(cols, 4, 10);
        e.feed(bytes);
        let colors = Colors::default();
        let r = Resolver::new(&Scheme::DARK, &colors);
        let grid = e.term().grid();
        build_row(grid[Line(line)].into_iter(), &r)
    }

    fn texts(spec: &RowSpec) -> Vec<(usize, usize, &str)> {
        spec.texts
            .iter()
            .map(|t| (t.col, t.width, t.text.as_str()))
            .collect()
    }

    #[test]
    fn wide_characters_take_exactly_two_cells_and_nothing_drifts() {
        // 中文、表情、ASCII 混排：每段的起始列就是它在网格里的列
        let spec = row_of("ab中文c😀d".as_bytes(), 20, 0);
        assert_eq!(
            texts(&spec),
            vec![
                (0, 1, "ab"),
                (2, 2, "中文"),
                (6, 1, "c"),
                (7, 2, "😀"),
                (9, 1, "d")
            ]
        );
        assert_eq!(spec.texts[1].cells, 4);
        // 一行写满时宽字符换到下一行，行尾留一个占位格，不画
        let spec = row_of("abcd中".as_bytes(), 5, 0);
        assert_eq!(texts(&spec), vec![(0, 1, "abcd")]);
        let spec = row_of("abcd中".as_bytes(), 5, 1);
        assert_eq!(texts(&spec), vec![(0, 2, "中")]);
    }

    #[test]
    fn box_drawing_is_separate_and_spaces_break_runs() {
        let spec = row_of("╭─ ab ─╮".as_bytes(), 20, 0);
        assert_eq!(texts(&spec), vec![(3, 1, "ab")]);
        let boxes: Vec<(usize, char)> = spec.boxes.iter().map(|b| (b.col, b.c)).collect();
        assert_eq!(boxes, vec![(0, '╭'), (1, '─'), (6, '─'), (7, '╮')]);
        assert!(spec.bgs.is_empty(), "默认背景不画");
    }

    #[test]
    fn colours_and_attributes_split_runs() {
        // 红字、粗体蓝底、正常
        let spec = row_of(b"\x1b[31mred\x1b[1;44mBB\x1b[0m ok", 20, 0);
        assert_eq!(
            texts(&spec),
            vec![(0, 1, "red"), (3, 1, "BB"), (6, 1, "ok")]
        );
        assert_eq!(spec.texts[0].style.fg, Scheme::DARK.ansi[1]);
        assert!(spec.texts[1].style.bold && !spec.texts[0].style.bold);
        assert_eq!(
            spec.bgs,
            vec![Span {
                start: 3,
                end: 5,
                color: Scheme::DARK.ansi[4]
            }]
        );
        // 斜体
        let spec = row_of(b"\x1b[3mit\x1b[0m", 20, 0);
        assert!(spec.texts[0].style.italic);
        // 反显：默认颜色对调，底色画出来
        let spec = row_of(b"\x1b[7mrev\x1b[0m", 20, 0);
        assert_eq!(spec.bgs[0].color, Scheme::DARK.fg);
        // 隐藏：不画字
        let spec = row_of(b"\x1b[8msecret\x1b[0m", 20, 0);
        assert!(spec.texts.is_empty());
        // 真彩
        let spec = row_of(b"\x1b[38;2;255;128;0mtc\x1b[0m", 20, 0);
        assert_eq!(spec.texts[0].style.fg, Color32::from_rgb(255, 128, 0));
        // 256 色背景
        let spec = row_of(b"\x1b[48;5;196m  \x1b[0m", 20, 0);
        assert_eq!(spec.bgs[0].color, Color32::from_rgb(255, 0, 0));
        assert_eq!((spec.bgs[0].start, spec.bgs[0].end), (0, 2));
    }

    #[test]
    fn underline_styles_and_strikethrough() {
        let spec = row_of(
            b"\x1b[4mu\x1b[0m\x1b[4:2md\x1b[0m\x1b[4:3mc\x1b[0m\x1b[4:4mo\x1b[0m\x1b[4:5ma\x1b[0m\x1b[9ms\x1b[0m",
            20,
            0,
        );
        let kinds: Vec<(usize, LineKind)> = spec.decos.iter().map(|d| (d.start, d.kind)).collect();
        assert_eq!(
            kinds,
            vec![
                (0, LineKind::Underline),
                (1, LineKind::Double),
                (2, LineKind::Curly),
                (3, LineKind::Dotted),
                (4, LineKind::Dashed),
                (5, LineKind::Strike),
            ]
        );
        // 下划线颜色（SGR 58）；连续同色的合成一段，空格下面也画
        let spec = row_of(b"\x1b[4;58;2;1;2;3mab cd\x1b[0m", 20, 0);
        assert_eq!(spec.decos.len(), 1);
        assert_eq!((spec.decos[0].start, spec.decos[0].end), (0, 5));
        assert_eq!(spec.decos[0].color, Color32::from_rgb(1, 2, 3));
        // 宽字符的下划线占两格
        let spec = row_of("\x1b[4m中\x1b[0m".as_bytes(), 20, 0);
        assert_eq!((spec.decos[0].start, spec.decos[0].end), (0, 2));
        // 不同颜色的不合并
        let spec = row_of(b"\x1b[4;31ma\x1b[32mb\x1b[0m", 20, 0);
        assert_eq!(spec.decos.len(), 2);
    }

    #[test]
    fn combining_marks_stay_on_their_cell() {
        // é = e + U+0301；组合字符的格子自成一段，后面的字从正确的列开始
        let spec = row_of("ae\u{301}b".as_bytes(), 20, 0);
        assert_eq!(
            texts(&spec),
            vec![(0, 1, "a"), (1, 1, "e\u{301}"), (2, 1, "b")]
        );
        assert!(spec.texts[1].combining);
        // 表情的零宽连接（ZWJ）不画：连起来的表情按仿真器的格子各占各的两格，网格不乱
        let spec = row_of("👨\u{200d}👩x".as_bytes(), 20, 0);
        assert_eq!(texts(&spec)[0], (0, 2, "👨👩"));
        assert_eq!(spec.texts[0].cells, 4);
        assert_eq!(texts(&spec)[1], (4, 1, "x"));
        assert!(is_combining_mark('\u{20d0}') && !is_combining_mark('\u{200d}'));
    }

    #[test]
    fn same_content_hashes_the_same() {
        let mut e = Emu::new(10, 3, 10);
        e.feed(b"\x1b[31mab\x1b[0m\r\n\x1b[31mab\x1b[0m\r\n\x1b[32mab");
        let grid = e.term().grid();
        let h = |l: i32| row_hash(grid[Line(l)].into_iter());
        assert_eq!(h(0), h(1));
        assert_ne!(h(0), h(2));
        let _ = Column(0);
        let mut e2 = Emu::new(10, 3, 10);
        e2.feed("e\u{301}\x1b[4;58;5;3mx\x1b[48;2;1;2;3my".as_bytes());
        let g2 = e2.term().grid();
        assert_ne!(row_hash(g2[Line(0)].into_iter()), h(0));
    }
}
