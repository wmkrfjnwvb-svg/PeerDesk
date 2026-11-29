//! 按键编码：egui 的按键 → 发给 shell 的字节（xterm 的规则，程序打开时用 kitty 键盘协议）。
//!
//! 规则（xterm 的 ctlseqs、kitty 的 keyboard-protocol 文档）：
//! - 方向键、Home、End：没有修饰键时普通模式 `CSI x`、光标键模式（DECCKM）`SS3 x`；有修饰键时一律
//!   `CSI 1 ; m x`，`m = 1 + Shift(1) + Alt(2) + Ctrl(4)`。
//! - Insert、Delete、PgUp、PgDn、F5–F12：`CSI n ~`，有修饰键 `CSI n ; m ~`。F1–F4 没有修饰键时 `SS3 P..S`，
//!   有修饰键时 `CSI 1 ; m P..S`。
//! - Ctrl 加字母是控制字符（a = 0x01 … z = 0x1a），Ctrl+Space、Ctrl+2 是 NUL，Ctrl+[ \ ] 6 / 是 0x1b–0x1f。
//! - Alt（当 Meta 用时）在字符前面加 ESC；Shift+Tab 是 `CSI Z`；Backspace 发 DEL（0x7f），Ctrl+Backspace 发 BS。
//! - kitty 协议（程序用 `CSI > 1 u` 打开“消除歧义”，Claude Code 靠它分出 Shift+Enter）：Esc、带修饰键的
//!   Enter/Tab/Backspace、Ctrl/Alt 加字符都改成 `CSI 码 ; m u`（码是不带 Shift 的字符），F3 是 `CSI 13 ~`；
//!   方向键等功能键和不带修饰键的文字照旧。“所有键都发转义序列”等更高的级别按“消除歧义”处理。
//!
//! 文字由 egui 的 `Text` 事件给（输入法、键盘布局都已经算好），这里只管它之外的按键：返回 `None`
//! 的按键由随后的 `Text` 事件发出。返回了字节的按键，调用者要丢掉紧跟着的那个 `Text`（同一次按键）。
//!
//! macOS 上 Option 默认不当 Meta：Option+字母打出的是特殊字符（和“终端”、iTerm2 的默认一致），
//! 只有方向键、Backspace 这类不出字的键带上 Alt 修饰。

use eframe::egui::{Key, Modifiers};

/// 和按键编码有关的终端模式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modes {
    /// 光标键模式（DECCKM，`CSI ? 1 h`）：方向键发 `SS3`。
    pub app_cursor: bool,
    /// 程序打开了 kitty 键盘协议（任何一级）。
    pub kitty: bool,
    /// 换行模式（LNM）：回车发 CR LF。
    pub newline: bool,
    /// Alt 当 Meta 用（字符前加 ESC）。Windows、Linux 上是；macOS 上 Option 用来打特殊字符。
    pub alt_is_meta: bool,
}

const ESC: u8 = 0x1b;

/// 这个系统上 Alt 是否当 Meta 用。
#[must_use]
pub const fn alt_is_meta_here() -> bool {
    !cfg!(target_os = "macos")
}

/// xterm 的修饰键参数：没有修饰键时为 `None`。
fn modifier_param(m: Modifiers) -> Option<u8> {
    let bits = u8::from(m.shift) | (u8::from(m.alt) << 1) | (u8::from(m.ctrl) << 2);
    (bits != 0).then_some(1 + bits)
}

fn csi(body: &str) -> Vec<u8> {
    let mut out = vec![ESC, b'['];
    out.extend_from_slice(body.as_bytes());
    out
}

/// `CSI 1 ; m x` 或者（没有修饰键时）`CSI x` / `SS3 x`。
fn letter_key(final_byte: char, m: Option<u8>, ss3: bool) -> Vec<u8> {
    match m {
        Some(m) => csi(&format!("1;{m}{final_byte}")),
        None if ss3 => {
            let mut out = vec![ESC, b'O'];
            let mut buf = [0u8; 4];
            out.extend_from_slice(final_byte.encode_utf8(&mut buf).as_bytes());
            out
        }
        None => csi(&final_byte.to_string()),
    }
}

/// `CSI n ~` 或 `CSI n ; m ~`。
fn tilde_key(n: u8, m: Option<u8>) -> Vec<u8> {
    match m {
        Some(m) => csi(&format!("{n};{m}~")),
        None => csi(&format!("{n}~")),
    }
}

/// kitty 协议的 `CSI 码 ; m u`（没有修饰键时 `CSI 码 u`）。
fn kitty_u(code: u32, m: Option<u8>) -> Vec<u8> {
    match m {
        Some(m) => csi(&format!("{code};{m}u")),
        None => csi(&format!("{code}u")),
    }
}

/// 字母、数字、标点键不带 Shift 时的字符（kitty 协议的码、Alt 前缀的字符）。
fn base_char(key: Key) -> Option<char> {
    let c = match key {
        Key::A => 'a',
        Key::B => 'b',
        Key::C => 'c',
        Key::D => 'd',
        Key::E => 'e',
        Key::F => 'f',
        Key::G => 'g',
        Key::H => 'h',
        Key::I => 'i',
        Key::J => 'j',
        Key::K => 'k',
        Key::L => 'l',
        Key::M => 'm',
        Key::N => 'n',
        Key::O => 'o',
        Key::P => 'p',
        Key::Q => 'q',
        Key::R => 'r',
        Key::S => 's',
        Key::T => 't',
        Key::U => 'u',
        Key::V => 'v',
        Key::W => 'w',
        Key::X => 'x',
        Key::Y => 'y',
        Key::Z => 'z',
        Key::Num0 => '0',
        Key::Num1 => '1',
        Key::Num2 => '2',
        Key::Num3 => '3',
        Key::Num4 => '4',
        Key::Num5 => '5',
        Key::Num6 => '6',
        Key::Num7 => '7',
        Key::Num8 => '8',
        Key::Num9 => '9',
        Key::Space => ' ',
        Key::Colon => ':',
        Key::Comma => ',',
        Key::Backslash => '\\',
        Key::Slash => '/',
        Key::Pipe => '|',
        Key::Questionmark => '?',
        Key::Exclamationmark => '!',
        Key::OpenBracket => '[',
        Key::CloseBracket => ']',
        Key::OpenCurlyBracket => '{',
        Key::CloseCurlyBracket => '}',
        Key::Backtick => '`',
        Key::Minus => '-',
        Key::Period => '.',
        Key::Plus => '+',
        Key::Equals => '=',
        Key::Semicolon => ';',
        Key::Quote => '\'',
        Key::ArrowDown
        | Key::ArrowLeft
        | Key::ArrowRight
        | Key::ArrowUp
        | Key::Escape
        | Key::Tab
        | Key::Backspace
        | Key::Enter
        | Key::Insert
        | Key::Delete
        | Key::Home
        | Key::End
        | Key::PageUp
        | Key::PageDown
        | Key::Copy
        | Key::Cut
        | Key::Paste
        | Key::F1
        | Key::F2
        | Key::F3
        | Key::F4
        | Key::F5
        | Key::F6
        | Key::F7
        | Key::F8
        | Key::F9
        | Key::F10
        | Key::F11
        | Key::F12
        | Key::F13
        | Key::F14
        | Key::F15
        | Key::F16
        | Key::F17
        | Key::F18
        | Key::F19
        | Key::F20
        | Key::F21
        | Key::F22
        | Key::F23
        | Key::F24
        | Key::F25
        | Key::F26
        | Key::F27
        | Key::F28
        | Key::F29
        | Key::F30
        | Key::F31
        | Key::F32
        | Key::F33
        | Key::F34
        | Key::F35
        | Key::BrowserBack => return None,
    };
    Some(c)
}

/// Ctrl 加这个字符是哪个控制字符（xterm 的表）；没有的返回 `None`。
fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => u8::try_from(u32::from(c) - u32::from('a') + 1).ok(),
        ' ' | '2' | '`' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' | '|' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '6' => Some(0x1e),
        '/' | '7' | '-' => Some(0x1f),
        '8' | '?' => Some(0x7f),
        _ => None,
    }
}

/// 一次按键要发的字节；`None` 表示这个键不由这里发（文字由随后的 `Text` 事件给，或者是界面自己的快捷键）。
#[must_use]
pub fn encode(key: Key, m: Modifiers, modes: Modes) -> Option<Vec<u8>> {
    // macOS 的 Cmd 组合键是程序的快捷键（新标签、复制粘贴……），不发给 shell。
    if m.mac_cmd {
        return None;
    }
    let param = modifier_param(m);
    let meta = m.alt && modes.alt_is_meta;
    if let Some(base) = base_char(key) {
        return encode_char_key(base, m, param, meta, modes);
    }
    let ss3 = modes.app_cursor;
    let bytes = match key {
        Key::ArrowUp => letter_key('A', param, ss3),
        Key::ArrowDown => letter_key('B', param, ss3),
        Key::ArrowRight => letter_key('C', param, ss3),
        Key::ArrowLeft => letter_key('D', param, ss3),
        Key::Home => letter_key('H', param, ss3),
        Key::End => letter_key('F', param, ss3),
        Key::Insert => tilde_key(2, param),
        Key::Delete => tilde_key(3, param),
        Key::PageUp => tilde_key(5, param),
        Key::PageDown => tilde_key(6, param),
        Key::F1 => letter_key('P', param, true),
        Key::F2 => letter_key('Q', param, true),
        Key::F3 if modes.kitty && param.is_some() => tilde_key(13, param),
        Key::F3 => letter_key('R', param, true),
        Key::F4 => letter_key('S', param, true),
        Key::F5 => tilde_key(15, param),
        Key::F6 => tilde_key(17, param),
        Key::F7 => tilde_key(18, param),
        Key::F8 => tilde_key(19, param),
        Key::F9 => tilde_key(20, param),
        Key::F10 => tilde_key(21, param),
        Key::F11 => tilde_key(23, param),
        Key::F12 => tilde_key(24, param),
        Key::Escape if modes.kitty => kitty_u(27, param),
        Key::Escape if meta => vec![ESC, ESC],
        Key::Escape => vec![ESC],
        Key::Enter if modes.kitty && param.is_some() => kitty_u(13, param),
        Key::Enter => {
            let mut out = Vec::new();
            if meta {
                out.push(ESC);
            }
            out.push(b'\r');
            if modes.newline {
                out.push(b'\n');
            }
            out
        }
        Key::Tab if modes.kitty && param.is_some() => kitty_u(9, param),
        Key::Tab if m.shift => csi("Z"),
        Key::Tab if meta => vec![ESC, b'\t'],
        Key::Tab => vec![b'\t'],
        Key::Backspace if modes.kitty && param.is_some() => kitty_u(127, param),
        Key::Backspace => {
            let mut out = Vec::new();
            if m.alt {
                out.push(ESC);
            }
            out.push(if m.ctrl { 0x08 } else { 0x7f });
            out
        }
        // 出字符的键上面已经处理了；F13 以上和专门的复制粘贴键不发
        Key::Space
        | Key::Colon
        | Key::Comma
        | Key::Backslash
        | Key::Slash
        | Key::Pipe
        | Key::Questionmark
        | Key::Exclamationmark
        | Key::OpenBracket
        | Key::CloseBracket
        | Key::OpenCurlyBracket
        | Key::CloseCurlyBracket
        | Key::Backtick
        | Key::Minus
        | Key::Period
        | Key::Plus
        | Key::Equals
        | Key::Semicolon
        | Key::Quote
        | Key::Num0
        | Key::Num1
        | Key::Num2
        | Key::Num3
        | Key::Num4
        | Key::Num5
        | Key::Num6
        | Key::Num7
        | Key::Num8
        | Key::Num9
        | Key::A
        | Key::B
        | Key::C
        | Key::D
        | Key::E
        | Key::F
        | Key::G
        | Key::H
        | Key::I
        | Key::J
        | Key::K
        | Key::L
        | Key::M
        | Key::N
        | Key::O
        | Key::P
        | Key::Q
        | Key::R
        | Key::S
        | Key::T
        | Key::U
        | Key::V
        | Key::W
        | Key::X
        | Key::Y
        | Key::Z
        | Key::Copy
        | Key::Cut
        | Key::Paste
        | Key::F13
        | Key::F14
        | Key::F15
        | Key::F16
        | Key::F17
        | Key::F18
        | Key::F19
        | Key::F20
        | Key::F21
        | Key::F22
        | Key::F23
        | Key::F24
        | Key::F25
        | Key::F26
        | Key::F27
        | Key::F28
        | Key::F29
        | Key::F30
        | Key::F31
        | Key::F32
        | Key::F33
        | Key::F34
        | Key::F35
        | Key::BrowserBack => return None,
    };
    Some(bytes)
}

/// 出字符的键（字母、数字、标点、空格）：只有带 Ctrl 或当 Meta 用的 Alt 时才由这里发。
fn encode_char_key(
    base: char,
    m: Modifiers,
    param: Option<u8>,
    meta: bool,
    modes: Modes,
) -> Option<Vec<u8>> {
    if !m.ctrl && !meta {
        return None;
    }
    if modes.kitty {
        return Some(kitty_u(u32::from(base), param));
    }
    let mut out = Vec::new();
    if meta {
        out.push(ESC);
    }
    if m.ctrl {
        out.push(control_byte(base)?);
    } else if m.shift && base.is_ascii_lowercase() {
        out.push(u8::try_from(u32::from(base.to_ascii_uppercase())).ok()?);
    } else {
        let mut buf = [0u8; 4];
        out.extend_from_slice(base.encode_utf8(&mut buf).as_bytes());
    }
    Some(out)
}

/// 粘贴：程序打开了括号粘贴（`?2004`）时前后包上 `CSI 200~`、`CSI 201~`，并去掉里面的 ESC
/// （否则粘贴的内容里藏一个 `CSI 201~` 就能提前结束括号、把后面的字当命令执行）；
/// 没打开时把换行统一成回车（和按回车一样）。
#[must_use]
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let mut out = csi("200~");
        out.extend(text.bytes().filter(|b| *b != ESC));
        out.extend_from_slice(&csi("201~"));
        out
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// 窗口得到、失去焦点时要发的字节（程序打开了焦点上报 `?1004` 时）。
#[must_use]
pub fn focus(gained: bool) -> Vec<u8> {
    csi(if gained { "I" } else { "O" })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers::NONE;

    fn mods(shift: bool, alt: bool, ctrl: bool) -> Modifiers {
        Modifiers {
            alt,
            ctrl,
            shift,
            mac_cmd: false,
            command: ctrl,
        }
    }

    fn linux() -> Modes {
        Modes {
            alt_is_meta: true,
            ..Modes::default()
        }
    }

    fn enc(key: Key, m: Modifiers, modes: Modes) -> Vec<u8> {
        encode(key, m, modes).unwrap_or_default()
    }

    #[test]
    fn arrows_follow_cursor_key_mode_and_modifiers() {
        let app = Modes {
            app_cursor: true,
            ..linux()
        };
        assert_eq!(enc(Key::ArrowUp, NONE, linux()), b"\x1b[A");
        assert_eq!(enc(Key::ArrowDown, NONE, linux()), b"\x1b[B");
        assert_eq!(enc(Key::ArrowRight, NONE, app), b"\x1bOC");
        assert_eq!(enc(Key::ArrowLeft, NONE, app), b"\x1bOD");
        // 有修饰键时一律 CSI 1;m，光标键模式不影响
        assert_eq!(
            enc(Key::ArrowLeft, mods(false, false, true), app),
            b"\x1b[1;5D"
        );
        assert_eq!(
            enc(Key::ArrowUp, mods(true, false, false), linux()),
            b"\x1b[1;2A"
        );
        assert_eq!(
            enc(Key::ArrowUp, mods(false, true, false), linux()),
            b"\x1b[1;3A"
        );
        assert_eq!(
            enc(Key::ArrowUp, mods(true, true, true), linux()),
            b"\x1b[1;8A"
        );
        assert_eq!(enc(Key::Home, NONE, linux()), b"\x1b[H");
        assert_eq!(enc(Key::End, NONE, app), b"\x1bOF");
        assert_eq!(enc(Key::End, mods(true, false, false), app), b"\x1b[1;2F");
    }

    #[test]
    fn editing_and_function_keys() {
        assert_eq!(enc(Key::Insert, NONE, linux()), b"\x1b[2~");
        assert_eq!(enc(Key::Delete, NONE, linux()), b"\x1b[3~");
        assert_eq!(enc(Key::PageUp, NONE, linux()), b"\x1b[5~");
        assert_eq!(
            enc(Key::PageDown, mods(true, false, false), linux()),
            b"\x1b[6;2~"
        );
        let f: Vec<Vec<u8>> = [
            Key::F1,
            Key::F2,
            Key::F3,
            Key::F4,
            Key::F5,
            Key::F6,
            Key::F7,
            Key::F8,
            Key::F9,
            Key::F10,
            Key::F11,
            Key::F12,
        ]
        .into_iter()
        .map(|k| enc(k, NONE, linux()))
        .collect();
        let want: [&[u8]; 12] = [
            b"\x1bOP",
            b"\x1bOQ",
            b"\x1bOR",
            b"\x1bOS",
            b"\x1b[15~",
            b"\x1b[17~",
            b"\x1b[18~",
            b"\x1b[19~",
            b"\x1b[20~",
            b"\x1b[21~",
            b"\x1b[23~",
            b"\x1b[24~",
        ];
        assert_eq!(f, want);
        assert_eq!(
            enc(Key::F1, mods(false, false, true), linux()),
            b"\x1b[1;5P"
        );
        assert_eq!(
            enc(Key::F5, mods(true, false, false), linux()),
            b"\x1b[15;2~"
        );
        // F13 以上不发
        assert_eq!(encode(Key::F13, NONE, linux()), None);
    }

    #[test]
    fn control_characters() {
        let ctrl = mods(false, false, true);
        assert_eq!(enc(Key::C, ctrl, linux()), [0x03]);
        assert_eq!(enc(Key::A, ctrl, linux()), [0x01]);
        assert_eq!(enc(Key::Z, ctrl, linux()), [0x1a]);
        assert_eq!(enc(Key::Space, ctrl, linux()), [0x00]);
        assert_eq!(enc(Key::Num2, ctrl, linux()), [0x00]);
        assert_eq!(enc(Key::OpenBracket, ctrl, linux()), [0x1b]);
        assert_eq!(enc(Key::Backslash, ctrl, linux()), [0x1c]);
        assert_eq!(enc(Key::CloseBracket, ctrl, linux()), [0x1d]);
        assert_eq!(enc(Key::Num6, ctrl, linux()), [0x1e]);
        assert_eq!(enc(Key::Slash, ctrl, linux()), [0x1f]);
        assert_eq!(enc(Key::Num8, ctrl, linux()), [0x7f]);
        // Ctrl+Shift+字母照样是控制字符（复制粘贴的快捷键 egui 已经拿走了）
        assert_eq!(enc(Key::D, mods(true, false, true), linux()), [0x04]);
        // Ctrl+Alt+字母：ESC 加控制字符
        assert_eq!(enc(Key::X, mods(false, true, true), linux()), [0x1b, 0x18]);
        // 没有控制字符的组合不发
        assert_eq!(encode(Key::Period, ctrl, linux()), None);
    }

    #[test]
    fn alt_is_an_escape_prefix_except_on_mac() {
        let alt = mods(false, true, false);
        assert_eq!(enc(Key::F, alt, linux()), b"\x1bf");
        assert_eq!(enc(Key::F, mods(true, true, false), linux()), b"\x1bF");
        assert_eq!(enc(Key::Period, alt, linux()), b"\x1b.");
        assert_eq!(enc(Key::Enter, alt, linux()), b"\x1b\r");
        assert_eq!(enc(Key::Escape, alt, linux()), b"\x1b\x1b");
        assert_eq!(enc(Key::Tab, alt, linux()), b"\x1b\t");
        assert_eq!(enc(Key::Backspace, alt, linux()), b"\x1b\x7f");
        // macOS：Option+字母出的是特殊字符，由 Text 事件给；不出字的键照样带 Alt
        let mac = Modes::default();
        assert_eq!(encode(Key::F, alt, mac), None);
        assert_eq!(enc(Key::Enter, alt, mac), b"\r");
        assert_eq!(enc(Key::Backspace, alt, mac), b"\x1b\x7f");
        assert_eq!(enc(Key::ArrowLeft, alt, mac), b"\x1b[1;3D");
        // 不带修饰键的字符不由这里发
        assert_eq!(encode(Key::F, NONE, linux()), None);
        assert_eq!(encode(Key::Space, mods(true, false, false), linux()), None);
        // Cmd 组合键是程序的快捷键
        let cmd = Modifiers {
            mac_cmd: true,
            command: true,
            ..NONE
        };
        assert_eq!(encode(Key::T, cmd, mac), None);
        assert_eq!(encode(Key::ArrowUp, cmd, mac), None);
        assert_eq!(encode(Key::Copy, NONE, linux()), None);
        assert!(alt_is_meta_here() != cfg!(target_os = "macos"));
    }

    #[test]
    fn enter_tab_backspace_escape() {
        assert_eq!(enc(Key::Enter, NONE, linux()), b"\r");
        let lnm = Modes {
            newline: true,
            ..linux()
        };
        assert_eq!(enc(Key::Enter, NONE, lnm), b"\r\n");
        assert_eq!(enc(Key::Enter, mods(true, false, false), linux()), b"\r");
        assert_eq!(enc(Key::Tab, NONE, linux()), b"\t");
        assert_eq!(enc(Key::Tab, mods(true, false, false), linux()), b"\x1b[Z");
        assert_eq!(enc(Key::Backspace, NONE, linux()), [0x7f]);
        assert_eq!(
            enc(Key::Backspace, mods(false, false, true), linux()),
            [0x08]
        );
        assert_eq!(enc(Key::Escape, NONE, linux()), [0x1b]);
    }

    #[test]
    fn kitty_disambiguates_escape_and_modified_keys() {
        let k = Modes {
            kitty: true,
            ..linux()
        };
        assert_eq!(enc(Key::Escape, NONE, k), b"\x1b[27u");
        assert_eq!(enc(Key::Enter, NONE, k), b"\r");
        // Claude Code 的 Shift+Enter（换行不提交）
        assert_eq!(enc(Key::Enter, mods(true, false, false), k), b"\x1b[13;2u");
        assert_eq!(enc(Key::Tab, mods(false, false, true), k), b"\x1b[9;5u");
        assert_eq!(enc(Key::Tab, NONE, k), b"\t");
        assert_eq!(
            enc(Key::Backspace, mods(false, true, false), k),
            b"\x1b[127;3u"
        );
        assert_eq!(enc(Key::Backspace, NONE, k), [0x7f]);
        assert_eq!(enc(Key::C, mods(false, false, true), k), b"\x1b[99;5u");
        assert_eq!(enc(Key::A, mods(true, false, true), k), b"\x1b[97;6u");
        assert_eq!(enc(Key::Num1, mods(false, true, false), k), b"\x1b[49;3u");
        assert_eq!(enc(Key::Space, mods(false, false, true), k), b"\x1b[32;5u");
        assert_eq!(enc(Key::F3, mods(true, false, false), k), b"\x1b[13;2~");
        assert_eq!(enc(Key::F3, NONE, k), b"\x1bOR");
        assert_eq!(enc(Key::ArrowUp, NONE, k), b"\x1b[A");
        assert_eq!(encode(Key::A, NONE, k), None);
    }

    #[test]
    fn every_printable_key_has_a_base_character() {
        let keys = [
            Key::Colon,
            Key::Comma,
            Key::Pipe,
            Key::Questionmark,
            Key::Exclamationmark,
            Key::OpenCurlyBracket,
            Key::CloseCurlyBracket,
            Key::Backtick,
            Key::Minus,
            Key::Plus,
            Key::Equals,
            Key::Semicolon,
            Key::Quote,
            Key::Num0,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num7,
            Key::Num9,
        ];
        let alt = mods(false, true, false);
        let sent: Vec<u8> = keys
            .into_iter()
            .flat_map(|k| enc(k, alt, linux()).into_iter().skip(1))
            .collect();
        assert_eq!(sent, b":,|?!{}`-+=;'034579");
        let ctrl = mods(false, false, true);
        assert_eq!(enc(Key::Num3, ctrl, linux()), [0x1b]);
        assert_eq!(enc(Key::Num4, ctrl, linux()), [0x1c]);
        assert_eq!(enc(Key::Num5, ctrl, linux()), [0x1d]);
        assert_eq!(enc(Key::Num7, ctrl, linux()), [0x1f]);
        assert_eq!(enc(Key::Minus, ctrl, linux()), [0x1f]);
        assert_eq!(enc(Key::Questionmark, ctrl, linux()), [0x7f]);
        assert_eq!(enc(Key::Backtick, ctrl, linux()), [0x00]);
        assert_eq!(enc(Key::Pipe, ctrl, linux()), [0x1c]);
        for k in [
            Key::B,
            Key::E,
            Key::G,
            Key::H,
            Key::I,
            Key::J,
            Key::K,
            Key::L,
            Key::M,
            Key::N,
            Key::O,
            Key::P,
            Key::Q,
            Key::R,
            Key::S,
            Key::T,
            Key::U,
            Key::V,
            Key::W,
            Key::Y,
        ] {
            assert_eq!(enc(k, ctrl, linux()).len(), 1, "{k:?}");
        }
        for k in [
            Key::Cut,
            Key::Paste,
            Key::F14,
            Key::F15,
            Key::F16,
            Key::F17,
            Key::F18,
            Key::F19,
            Key::F20,
            Key::F21,
            Key::F22,
            Key::F23,
            Key::F24,
            Key::F25,
            Key::F26,
            Key::F27,
            Key::F28,
            Key::F29,
            Key::F30,
            Key::F31,
            Key::F32,
            Key::F33,
            Key::F34,
            Key::F35,
            Key::BrowserBack,
        ] {
            assert_eq!(encode(k, ctrl, linux()), None, "{k:?}");
        }
    }

    #[test]
    fn paste_and_focus() {
        assert_eq!(paste("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(
            paste("rm -rf x\x1b[201~\nboom", true),
            b"\x1b[200~rm -rf x[201~\nboom\x1b[201~"
        );
        assert_eq!(focus(true), b"\x1b[I");
        assert_eq!(focus(false), b"\x1b[O");
    }
}
