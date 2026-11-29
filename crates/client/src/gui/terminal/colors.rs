//! 终端配色：深浅两套默认配色（跟随界面的深浅）、256 色表、格子的颜色怎么算、最小对比度。
//!
//! 格子的颜色（`alacritty_terminal` 的 `Color`）有三种：16 个具名色加前景/背景/光标这些特殊色、
//! 256 色表里的序号、24 位真彩。程序用 OSC 4/10/11 改过的颜色（仿真器的 `Colors`）优先。
//! 再按属性处理：暗淡（DIM）往背景色靠，反显（INVERSE）前景背景对调，隐藏（HIDDEN）前景等于背景。
//!
//! 最小对比度（照 iTerm2 的“Minimum contrast”）：前景和背景太接近时（WCAG 对比度低于
//! [`MIN_CONTRAST`]），把前景往远离背景的方向（深底变亮、浅底变暗）调到刚好够，色相大体不变。
//! 程序以为能看清、在我们的配色下看不清的字（比如深色配色里的深蓝）因此不会消失。

use eframe::egui::Color32;
use peerdesk_term::alacritty_terminal::term::cell::Flags;
use peerdesk_term::alacritty_terminal::term::color::Colors;
use peerdesk_term::alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor, Rgb};
use peerdesk_term::proto::Theme;

use crate::gui::theme::contrast;

/// 前景和背景至少要有这么大的对比度（WCAG 的大字号 AA 标准）。
pub const MIN_CONTRAST: f32 = 3.0;
/// 暗淡的字往背景色靠多少（0 不变，1 等于背景）。
const DIM_TOWARD_BG: f32 = 0.4;

/// 一套终端配色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scheme {
    /// 深色配色。
    pub dark: bool,
    /// 默认前景。
    pub fg: Color32,
    /// 默认背景。
    pub bg: Color32,
    /// 光标。
    pub cursor: Color32,
    /// 方块光标里的字。
    pub cursor_text: Color32,
    /// 选中区域的底（半透明，叠在背景上）。
    pub selection: Color32,
    /// 16 色（0–7 普通，8–15 亮色）。
    pub ansi: [Color32; 16],
}

const fn rgb(v: u32) -> Color32 {
    let [_, r, g, b] = v.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

impl Scheme {
    /// 深色：底色接近界面的深色窗口，16 色取 One Dark 一类的柔和色（数值是我们自己定的）。
    pub const DARK: Self = Self {
        dark: true,
        fg: rgb(0xD8_DB_E0),
        bg: rgb(0x15_17_1C),
        cursor: rgb(0x3C_C5_B8),
        cursor_text: rgb(0x15_17_1C),
        // 界面的直连青绿，约 35% 不透明（预乘）
        selection: Color32::from_rgba_premultiplied(0x15, 0x45, 0x40, 0x59),
        ansi: [
            rgb(0x3A_3F_4B),
            rgb(0xE0_6C_75),
            rgb(0x98_C3_79),
            rgb(0xE5_C0_7B),
            rgb(0x61_AF_EF),
            rgb(0xC6_78_DD),
            rgb(0x56_B6_C2),
            rgb(0xAB_B2_BF),
            rgb(0x5C_63_70),
            rgb(0xEF_7F_88),
            rgb(0xA9_D4_8A),
            rgb(0xF0_CF_8E),
            rgb(0x7C_C0_F5),
            rgb(0xD4_9A_E8),
            rgb(0x6F_C8_D3),
            rgb(0xE6_E9_EE),
        ],
    };

    /// 浅色：近白的底，16 色偏深（白底上的“白色”是灰色，黄色是深黄，都看得清）。
    pub const LIGHT: Self = Self {
        dark: false,
        fg: rgb(0x24_29_2F),
        bg: rgb(0xFB_FB_FC),
        cursor: rgb(0x0B_7A_75),
        cursor_text: rgb(0xFF_FF_FF),
        selection: Color32::from_rgba_premultiplied(0x03, 0x29, 0x27, 0x40),
        ansi: [
            rgb(0x24_29_2F),
            rgb(0xCF_22_2E),
            rgb(0x11_63_29),
            rgb(0x8A_5A_00),
            rgb(0x09_69_DA),
            rgb(0x82_50_DF),
            rgb(0x1B_7C_83),
            rgb(0x6E_77_81),
            rgb(0x57_60_6A),
            rgb(0xA4_0E_26),
            rgb(0x1A_7F_37),
            rgb(0x6B_45_00),
            rgb(0x21_8B_FF),
            rgb(0xA4_75_F9),
            rgb(0x31_92_AA),
            rgb(0x8C_95_9F),
        ],
    };

    /// 跟随界面的深浅。
    #[must_use]
    pub const fn for_dark(dark: bool) -> &'static Self {
        if dark {
            &Self::DARK
        } else {
            &Self::LIGHT
        }
    }

    /// 发给被控端的配色（它用来回答程序的颜色查询，vim、Claude Code 靠 OSC 11 判断深浅）。
    #[must_use]
    pub fn to_theme(&self) -> Theme {
        let c = |c: Color32| [c.r(), c.g(), c.b()];
        let mut palette = [[0u8; 3]; 16];
        for (slot, color) in palette.iter_mut().zip(self.ansi) {
            *slot = c(color);
        }
        Theme {
            fg: c(self.fg),
            bg: c(self.bg),
            cursor: c(self.cursor),
            palette,
        }
    }
}

/// xterm 的 256 色表里第 16–255 项（6×6×6 的色块和 24 级灰）。0–15 由配色决定（[`Resolver`] 不走这里），
/// 这里给深色配色的值。
#[must_use]
pub fn xterm256(index: u8) -> Color32 {
    let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
    match index {
        232..=255 => {
            let g = 8 + 10 * (index - 232);
            Color32::from_rgb(g, g, g)
        }
        16..=231 => {
            let n = index - 16;
            Color32::from_rgb(level(n / 36), level((n / 6) % 6), level(n % 6))
        }
        0..=15 => Scheme::DARK
            .ansi
            .get(usize::from(index))
            .copied()
            .unwrap_or(Color32::BLACK),
    }
}

/// 两个颜色按比例混合（`t = 0` 是 `a`，`1` 是 `b`）。
#[must_use]
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |x: u8, y: u8| {
        let v = f32::from(x) + (f32::from(y) - f32::from(x)) * t;
        // 0..=255 之内，四舍五入
        num_traits::ToPrimitive::to_u8(&v.round()).unwrap_or(if v > 127.0 { 255 } else { 0 })
    };
    Color32::from_rgb(ch(a.r(), b.r()), ch(a.g(), b.g()), ch(a.b(), b.b()))
}

/// 最小对比度：`fg` 和 `bg` 的对比度不到 `ratio` 时，把 `fg` 往远离背景的方向调到刚好够。
///
/// 方向是黑白两头里和背景对比度高的那一头（深底变亮、浅底变暗）；那一头本身都不够时（要求高于
/// 背景能达到的上限）就用那一头。
#[must_use]
pub fn min_contrast(fg: Color32, bg: Color32, ratio: f32) -> Color32 {
    if contrast(fg, bg) >= ratio {
        return fg;
    }
    let target = if contrast(Color32::WHITE, bg) >= contrast(Color32::BLACK, bg) {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    if contrast(target, bg) < ratio {
        return target;
    }
    // 二分找刚好够的混合比例：往这一头混得越多，对比度越高（单调）。
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if contrast(mix(fg, target, mid), bg) >= ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix(fg, target, hi)
}

/// 把格子的颜色换成屏幕上的颜色。
#[derive(Clone, Copy)]
pub struct Resolver<'a> {
    scheme: &'a Scheme,
    overrides: &'a Colors,
}

impl std::fmt::Debug for Resolver<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolver")
            .field("scheme", self.scheme)
            .finish_non_exhaustive()
    }
}

fn from_rgb(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

/// 具名的暗色（DimRed 等）对应哪个普通色。
const fn undim(n: NamedColor) -> Option<NamedColor> {
    match n {
        NamedColor::DimBlack => Some(NamedColor::Black),
        NamedColor::DimRed => Some(NamedColor::Red),
        NamedColor::DimGreen => Some(NamedColor::Green),
        NamedColor::DimYellow => Some(NamedColor::Yellow),
        NamedColor::DimBlue => Some(NamedColor::Blue),
        NamedColor::DimMagenta => Some(NamedColor::Magenta),
        NamedColor::DimCyan => Some(NamedColor::Cyan),
        NamedColor::DimWhite => Some(NamedColor::White),
        NamedColor::DimForeground => Some(NamedColor::Foreground),
        NamedColor::Black
        | NamedColor::Red
        | NamedColor::Green
        | NamedColor::Yellow
        | NamedColor::Blue
        | NamedColor::Magenta
        | NamedColor::Cyan
        | NamedColor::White
        | NamedColor::BrightBlack
        | NamedColor::BrightRed
        | NamedColor::BrightGreen
        | NamedColor::BrightYellow
        | NamedColor::BrightBlue
        | NamedColor::BrightMagenta
        | NamedColor::BrightCyan
        | NamedColor::BrightWhite
        | NamedColor::Foreground
        | NamedColor::Background
        | NamedColor::Cursor
        | NamedColor::BrightForeground => None,
    }
}

impl<'a> Resolver<'a> {
    /// `overrides` 是仿真器里程序设过的颜色（`Term::colors()`）。
    #[must_use]
    pub const fn new(scheme: &'a Scheme, overrides: &'a Colors) -> Self {
        Self { scheme, overrides }
    }

    /// 配色。
    #[must_use]
    pub const fn scheme(&self) -> &Scheme {
        self.scheme
    }

    fn overridden(&self, index: usize) -> Option<Color32> {
        // 先查范围：`Colors` 的索引越界会 panic（具名色和 256 色的序号本来都在范围内）。
        (index < peerdesk_term::alacritty_terminal::term::color::COUNT)
            .then(|| self.overrides[index])
            .flatten()
            .map(from_rgb)
    }

    fn named(&self, n: NamedColor) -> Color32 {
        if let Some(c) = self.overridden(n as usize) {
            return c;
        }
        let s = self.scheme;
        match n {
            NamedColor::Foreground | NamedColor::BrightForeground => s.fg,
            NamedColor::Background => s.bg,
            NamedColor::Cursor => s.cursor,
            NamedColor::DimBlack
            | NamedColor::DimRed
            | NamedColor::DimGreen
            | NamedColor::DimYellow
            | NamedColor::DimBlue
            | NamedColor::DimMagenta
            | NamedColor::DimCyan
            | NamedColor::DimWhite
            | NamedColor::DimForeground => {
                undim(n).map_or(s.fg, |base| mix(self.named(base), s.bg, DIM_TOWARD_BG))
            }
            NamedColor::Black
            | NamedColor::Red
            | NamedColor::Green
            | NamedColor::Yellow
            | NamedColor::Blue
            | NamedColor::Magenta
            | NamedColor::Cyan
            | NamedColor::White
            | NamedColor::BrightBlack
            | NamedColor::BrightRed
            | NamedColor::BrightGreen
            | NamedColor::BrightYellow
            | NamedColor::BrightBlue
            | NamedColor::BrightMagenta
            | NamedColor::BrightCyan
            | NamedColor::BrightWhite => s.ansi.get(n as usize).copied().unwrap_or(s.fg),
        }
    }

    /// 一个颜色值。
    #[must_use]
    pub fn color(&self, c: AnsiColor) -> Color32 {
        match c {
            AnsiColor::Spec(rgb) => from_rgb(rgb),
            AnsiColor::Named(n) => self.named(n),
            AnsiColor::Indexed(i) => self.overridden(usize::from(i)).unwrap_or_else(|| {
                if i < 16 {
                    self.scheme
                        .ansi
                        .get(usize::from(i))
                        .copied()
                        .unwrap_or(self.scheme.fg)
                } else {
                    xterm256(i)
                }
            }),
        }
    }

    /// 一个格子最后的前景和背景（考虑暗淡、反显、隐藏和最小对比度）。
    #[must_use]
    pub fn cell(&self, fg: AnsiColor, bg: AnsiColor, flags: Flags) -> (Color32, Color32) {
        let mut f = self.color(fg);
        let mut b = self.color(bg);
        if flags.contains(Flags::DIM) {
            f = mix(f, b, DIM_TOWARD_BG);
        }
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut f, &mut b);
        }
        if flags.contains(Flags::HIDDEN) {
            return (b, b);
        }
        (min_contrast(f, b, MIN_CONTRAST), b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors() -> Colors {
        Colors::default()
    }

    #[test]
    fn schemes_are_readable_and_follow_the_ui() {
        for s in [&Scheme::DARK, &Scheme::LIGHT] {
            assert!(contrast(s.fg, s.bg) >= 7.0, "正文对比度");
            assert!(contrast(s.cursor, s.bg) >= 3.0);
            // 普通色和亮色在默认背景上都至少看得清（最小对比度兜底之前）
            for (i, c) in s.ansi.iter().enumerate().skip(1) {
                assert!(contrast(*c, s.bg) >= 2.5, "{} 色 {i}", s.dark);
            }
        }
        assert_eq!(*Scheme::for_dark(true), Scheme::DARK);
        assert_eq!(*Scheme::for_dark(false), Scheme::LIGHT);
        let t = Scheme::DARK.to_theme();
        assert_eq!(t.bg, [0x15, 0x17, 0x1c]);
        assert_eq!(t.palette[1], [0xe0, 0x6c, 0x75]);
        assert_eq!(t.cursor, [0x3c, 0xc5, 0xb8]);
    }

    #[test]
    fn the_256_colour_table_matches_xterm() {
        assert_eq!(xterm256(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(xterm256(196), Color32::from_rgb(255, 0, 0));
        assert_eq!(xterm256(21), Color32::from_rgb(0, 0, 255));
        assert_eq!(xterm256(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(xterm256(232), Color32::from_rgb(8, 8, 8));
        assert_eq!(xterm256(255), Color32::from_rgb(238, 238, 238));
        assert_eq!(xterm256(1), Scheme::DARK.ansi[1]);
    }

    #[test]
    fn colours_resolve_with_program_overrides_first() {
        let mut c = colors();
        let r = Resolver::new(&Scheme::DARK, &c);
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::Red)),
            Scheme::DARK.ansi[1]
        );
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::BrightWhite)),
            Scheme::DARK.ansi[15]
        );
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::Foreground)),
            Scheme::DARK.fg
        );
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::BrightForeground)),
            Scheme::DARK.fg
        );
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::Background)),
            Scheme::DARK.bg
        );
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::Cursor)),
            Scheme::DARK.cursor
        );
        assert_eq!(r.color(AnsiColor::Indexed(2)), Scheme::DARK.ansi[2]);
        assert_eq!(
            r.color(AnsiColor::Indexed(196)),
            Color32::from_rgb(255, 0, 0)
        );
        assert_eq!(
            r.color(AnsiColor::Spec(Rgb { r: 1, g: 2, b: 3 })),
            Color32::from_rgb(1, 2, 3)
        );
        // 暗色在普通色和背景之间
        let dim = r.color(AnsiColor::Named(NamedColor::DimRed));
        assert_eq!(
            dim,
            mix(Scheme::DARK.ansi[1], Scheme::DARK.bg, DIM_TOWARD_BG)
        );
        for n in [
            NamedColor::DimBlack,
            NamedColor::DimGreen,
            NamedColor::DimYellow,
            NamedColor::DimBlue,
            NamedColor::DimMagenta,
            NamedColor::DimCyan,
            NamedColor::DimWhite,
            NamedColor::DimForeground,
        ] {
            let base = undim(n).unwrap_or(NamedColor::Foreground);
            assert_eq!(
                r.color(AnsiColor::Named(n)),
                mix(
                    r.color(AnsiColor::Named(base)),
                    Scheme::DARK.bg,
                    DIM_TOWARD_BG
                )
            );
        }
        assert_eq!(r.scheme().bg, Scheme::DARK.bg);
        // 程序用 OSC 4 / OSC 11 改过的颜色优先
        c[1] = Some(Rgb { r: 9, g: 9, b: 9 });
        c[NamedColor::Background as usize] = Some(Rgb { r: 7, g: 7, b: 7 });
        c[200] = Some(Rgb { r: 5, g: 5, b: 5 });
        let r = Resolver::new(&Scheme::DARK, &c);
        assert_eq!(r.color(AnsiColor::Indexed(1)), Color32::from_rgb(9, 9, 9));
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::Red)),
            Color32::from_rgb(9, 9, 9)
        );
        assert_eq!(
            r.color(AnsiColor::Named(NamedColor::Background)),
            Color32::from_rgb(7, 7, 7)
        );
        assert_eq!(r.color(AnsiColor::Indexed(200)), Color32::from_rgb(5, 5, 5));
    }

    #[test]
    fn cell_attributes() {
        let c = colors();
        let r = Resolver::new(&Scheme::DARK, &c);
        let fg = AnsiColor::Named(NamedColor::Foreground);
        let bg = AnsiColor::Named(NamedColor::Background);
        assert_eq!(
            r.cell(fg, bg, Flags::empty()),
            (Scheme::DARK.fg, Scheme::DARK.bg)
        );
        // 反显
        assert_eq!(
            r.cell(fg, bg, Flags::INVERSE),
            (Scheme::DARK.bg, Scheme::DARK.fg)
        );
        // 隐藏：字和底同色
        assert_eq!(
            r.cell(fg, bg, Flags::HIDDEN),
            (Scheme::DARK.bg, Scheme::DARK.bg)
        );
        // 暗淡：比正常的字更靠近背景，但仍然够得上最小对比度
        let (dim, _) = r.cell(fg, bg, Flags::DIM);
        assert!(contrast(dim, Scheme::DARK.bg) < contrast(Scheme::DARK.fg, Scheme::DARK.bg));
        assert!(contrast(dim, Scheme::DARK.bg) >= MIN_CONTRAST - 0.01);
        // 黑底上的黑字（程序以为是亮底）：被调亮到看得清
        let black = AnsiColor::Named(NamedColor::Black);
        let (f, b) = r.cell(black, bg, Flags::empty());
        assert_eq!(b, Scheme::DARK.bg);
        assert!(contrast(f, b) >= MIN_CONTRAST - 0.01);
    }

    #[test]
    fn minimum_contrast_moves_lightness_away_from_the_background() {
        let dark = Color32::from_rgb(0x15, 0x17, 0x1c);
        let navy = Color32::from_rgb(0x10, 0x20, 0x60);
        let fixed = min_contrast(navy, dark, 3.0);
        assert!(contrast(fixed, dark) >= 3.0 - 0.01);
        assert!(contrast(fixed, dark) < 3.3, "只调到刚好够");
        // 色相大体不变：蓝色仍然最亮
        assert!(fixed.b() > fixed.r() && fixed.b() > fixed.g());
        // 浅底往黑调
        let white = Color32::from_rgb(0xfb, 0xfb, 0xfc);
        let yellow = Color32::from_rgb(0xf0, 0xe0, 0x40);
        let fixed = min_contrast(yellow, white, 3.0);
        assert!(contrast(fixed, white) >= 3.0 - 0.01);
        assert!(fixed.r() < yellow.r());
        // 够了就不动
        assert_eq!(min_contrast(Color32::WHITE, dark, 3.0), Color32::WHITE);
        // 中灰的底：往对比度高的那一头（这里是黑）调；要求高于上限时就用那一头
        let mid = Color32::from_rgb(0x77, 0x77, 0x77);
        let fixed = min_contrast(mid, mid, 4.5);
        assert!(contrast(fixed, mid) >= 4.5 - 0.01);
        assert!(fixed.r() < mid.r());
        assert_eq!(min_contrast(mid, mid, 20.0), Color32::BLACK);
        let darker = Color32::from_rgb(0x60, 0x60, 0x60);
        assert_eq!(min_contrast(darker, darker, 20.0), Color32::WHITE);
    }

    #[test]
    fn helpers_and_debug() {
        assert_eq!(rgb(0x00_01_02_03), Color32::from_rgb(1, 2, 3));
        let c = colors();
        let r = Resolver::new(&Scheme::LIGHT, &c);
        assert!(format!("{r:?}").contains("Resolver"));
        // 不是暗色的具名色没有对应的普通色
        assert_eq!(undim(NamedColor::Background), None);
        assert_eq!(undim(NamedColor::BrightRed), None);
    }

    #[test]
    fn mixing() {
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 0.0), Color32::BLACK);
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 1.0), Color32::WHITE);
        assert_eq!(
            mix(Color32::BLACK, Color32::WHITE, 0.5),
            Color32::from_rgb(128, 128, 128)
        );
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 7.0), Color32::WHITE);
    }
}
