//! 鼠标：程序打开鼠标上报时怎么编码（xterm 的 1000/1002/1003 加 1006/1005），以及单击、双击、三击的计数。
//!
//! 上报格式：
//! - SGR（`?1006`，现代程序都用它）：`CSI < 按钮 ; 列 ; 行 M`，松开是小写 `m`，列和行从 1 开始，没有上限。
//! - 旧格式：`CSI M` 后面三个字节 `32+按钮`、`32+列`、`32+行`，松开的按钮是 3；坐标超过 223 发不出去，丢掉。
//!   `?1005` 时坐标按 UTF-8 编码，最大 2015。
//!
//! 按钮号：左 0、中 1、右 2；滚轮上 64、下 65、左 66、右 67；移动时加 32；Shift 加 4、Alt 加 8、Ctrl 加 16。
//! 1000 只报按下和松开（和滚轮），1002 再报按着键时的移动，1003 报所有移动。移动只在换了格子时报。

use std::time::{Duration, Instant};

use eframe::egui::Modifiers;

/// 鼠标按钮（含滚轮）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    /// 左键。
    Left,
    /// 中键。
    Middle,
    /// 右键。
    Right,
    /// 滚轮向上。
    WheelUp,
    /// 滚轮向下。
    WheelDown,
    /// 没有按着键（只用于 1003 的移动）。
    None,
}

/// 发生了什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 按下（滚轮滚一格也是按下）。
    Press,
    /// 松开。
    Release,
    /// 移动。
    Motion,
}

/// 程序打开的鼠标模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modes {
    /// 1000：报按下、松开。
    pub click: bool,
    /// 1002：按着键时报移动。
    pub drag: bool,
    /// 1003：报所有移动。
    pub motion: bool,
    /// 1006：SGR 格式。
    pub sgr: bool,
    /// 1005：坐标用 UTF-8。
    pub utf8: bool,
}

impl Modes {
    /// 程序要不要鼠标事件（要的话鼠标不再用来选文字，按住 Shift 才选）。
    #[must_use]
    pub const fn reporting(&self) -> bool {
        self.click || self.drag || self.motion
    }
}

const fn button_code(b: Button) -> u32 {
    match b {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
        Button::None => 3,
        Button::WheelUp => 64,
        Button::WheelDown => 65,
    }
}

fn push_coord(out: &mut Vec<u8>, v: u32, utf8: bool) -> Option<()> {
    let code = 32 + v + 1;
    if utf8 {
        if code > 2047 {
            return None;
        }
        let c = char::from_u32(code)?;
        let mut buf = [0u8; 4];
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    } else {
        out.push(u8::try_from(code).ok()?);
    }
    Some(())
}

/// 编码一个鼠标事件。`col`、`row` 是从 0 起的格子坐标。程序没要这种事件时返回 `None`。
#[must_use]
pub fn report(
    button: Button,
    action: Action,
    col: usize,
    row: usize,
    m: Modifiers,
    modes: Modes,
) -> Option<Vec<u8>> {
    let wanted = match action {
        Action::Press | Action::Release => modes.reporting(),
        Action::Motion if button == Button::None => modes.motion,
        Action::Motion => modes.drag || modes.motion,
    };
    // 滚轮没有“松开”
    let wheel = matches!(button, Button::WheelUp | Button::WheelDown);
    if !wanted || (wheel && action != Action::Press) {
        return None;
    }
    let mut code = button_code(button);
    if action == Action::Motion {
        code += 32;
    }
    code += u32::from(m.shift) * 4 + u32::from(m.alt) * 8 + u32::from(m.ctrl) * 16;
    let (x, y) = (u32::try_from(col).ok()?, u32::try_from(row).ok()?);
    if modes.sgr {
        let end = if action == Action::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{};{}{end}", x + 1, y + 1).into_bytes());
    }
    // 旧格式的松开不带按钮号
    if action == Action::Release {
        code = 3 + (code & !3);
    }
    let mut out = b"\x1b[M".to_vec();
    out.push(u8::try_from(32 + code).ok()?);
    push_coord(&mut out, x, modes.utf8)?;
    push_coord(&mut out, y, modes.utf8)?;
    Some(out)
}

/// 连续点击的间隔上限（和多数系统的双击时间差不多）。
pub const MULTI_CLICK: Duration = Duration::from_millis(400);

/// 单击、双击、三击的计数：在同一个格子上、间隔够短才算连击，三击之后从头算。
#[derive(Debug, Clone, Default)]
pub struct Clicks {
    last: Option<(Instant, (usize, usize), u8)>,
}

impl Clicks {
    /// 按下了一次，返回这是第几击（1、2、3）。
    pub fn press(&mut self, now: Instant, cell: (usize, usize)) -> u8 {
        let count = match self.last {
            Some((at, c, n)) if c == cell && now.duration_since(at) <= MULTI_CLICK && n < 3 => {
                n + 1
            }
            Some(_) | None => 1,
        };
        self.last = Some((now, cell, count));
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Modes = Modes {
        click: true,
        drag: true,
        motion: true,
        sgr: true,
        utf8: false,
    };

    fn sgr(b: Button, a: Action, col: usize, row: usize, m: Modifiers) -> String {
        String::from_utf8(report(b, a, col, row, m, ALL).unwrap_or_default()).unwrap_or_default()
    }

    #[test]
    fn sgr_reports_press_release_motion_and_wheel() {
        let none = Modifiers::NONE;
        assert_eq!(sgr(Button::Left, Action::Press, 0, 0, none), "\x1b[<0;1;1M");
        assert_eq!(
            sgr(Button::Left, Action::Release, 4, 2, none),
            "\x1b[<0;5;3m"
        );
        assert_eq!(
            sgr(Button::Right, Action::Press, 9, 9, none),
            "\x1b[<2;10;10M"
        );
        assert_eq!(
            sgr(Button::Middle, Action::Press, 0, 0, none),
            "\x1b[<1;1;1M"
        );
        assert_eq!(
            sgr(Button::Left, Action::Motion, 1, 1, none),
            "\x1b[<32;2;2M"
        );
        assert_eq!(
            sgr(Button::None, Action::Motion, 1, 1, none),
            "\x1b[<35;2;2M"
        );
        assert_eq!(
            sgr(Button::WheelUp, Action::Press, 3, 4, none),
            "\x1b[<64;4;5M"
        );
        assert_eq!(
            sgr(Button::WheelDown, Action::Press, 3, 4, none),
            "\x1b[<65;4;5M"
        );
        assert_eq!(sgr(Button::WheelUp, Action::Release, 3, 4, none), "");
        // 修饰键：Shift 4、Alt 8、Ctrl 16
        let m = Modifiers {
            shift: true,
            alt: true,
            ctrl: true,
            ..none
        };
        assert_eq!(sgr(Button::Left, Action::Press, 0, 0, m), "\x1b[<28;1;1M");
        // 大坐标没有上限
        assert_eq!(
            sgr(Button::Left, Action::Press, 499, 299, none),
            "\x1b[<0;500;300M"
        );
    }

    #[test]
    fn modes_decide_what_is_reported() {
        let click = Modes {
            click: true,
            sgr: true,
            ..Modes::default()
        };
        let none = Modifiers::NONE;
        assert!(report(Button::Left, Action::Press, 0, 0, none, click).is_some());
        assert!(report(Button::Left, Action::Motion, 0, 0, none, click).is_none());
        assert!(report(Button::None, Action::Motion, 0, 0, none, click).is_none());
        let drag = Modes {
            drag: true,
            ..click
        };
        assert!(report(Button::Left, Action::Motion, 0, 0, none, drag).is_some());
        assert!(report(Button::None, Action::Motion, 0, 0, none, drag).is_none());
        assert!(report(Button::Left, Action::Press, 0, 0, none, Modes::default()).is_none());
        assert!(!Modes::default().reporting() && drag.reporting());
        let motion = Modes {
            motion: true,
            ..Modes::default()
        };
        assert!(motion.reporting());
    }

    #[test]
    fn legacy_and_utf8_encodings() {
        let legacy = Modes {
            click: true,
            ..Modes::default()
        };
        let none = Modifiers::NONE;
        assert_eq!(
            report(Button::Left, Action::Press, 0, 0, none, legacy),
            Some(b"\x1b[M\x20\x21\x21".to_vec())
        );
        // 松开的按钮号是 3
        assert_eq!(
            report(Button::Right, Action::Release, 1, 2, none, legacy),
            Some(b"\x1b[M\x23\x22\x23".to_vec())
        );
        // 坐标超过 223 发不出去
        assert_eq!(
            report(Button::Left, Action::Press, 300, 0, none, legacy),
            None
        );
        // UTF-8 坐标
        let utf8 = Modes {
            utf8: true,
            ..legacy
        };
        let out = report(Button::Left, Action::Press, 300, 0, none, utf8).unwrap_or_default();
        assert_eq!(out[..4], *b"\x1b[M\x20");
        assert_eq!(
            std::str::from_utf8(&out[4..out.len() - 1]).ok(),
            Some("\u{14d}")
        );
        assert_eq!(
            report(Button::Left, Action::Press, 3000, 0, none, utf8),
            None
        );
    }

    #[test]
    fn click_counting() {
        let t = Instant::now();
        let mut c = Clicks::default();
        assert_eq!(c.press(t, (1, 1)), 1);
        assert_eq!(c.press(t + Duration::from_millis(200), (1, 1)), 2);
        assert_eq!(c.press(t + Duration::from_millis(400), (1, 1)), 3);
        // 三击之后从头算
        assert_eq!(c.press(t + Duration::from_millis(500), (1, 1)), 1);
        // 换了格子、隔得太久都从头算
        assert_eq!(c.press(t + Duration::from_millis(600), (2, 1)), 1);
        assert_eq!(c.press(t + Duration::from_millis(1200), (2, 1)), 1);
    }
}
