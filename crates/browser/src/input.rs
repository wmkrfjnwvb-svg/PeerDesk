//! 输入：我们自己的输入类型（[`BrowserInput`]），转成 CDP 的 `Input.dispatchMouseEvent`、
//! `Input.dispatchKeyEvent`、`Input.insertText`；以及从远程桌面现有的输入事件
//! （`peerdesk_core::input::InputEvent`）翻译过来的 [`InputTranslator`]。
//!
//! 翻译的约定和被控端注入系统键鼠时一致（`crates/platform/src/pointer.rs`、`keymap.rs`）：
//! - 按键是 USB HID 用途码（物理键位）。网页要的是字符，这里按美式键盘布局出字（和 Puppeteer 的
//!   `USKeyboardLayout` 同一套键名、键码）；输入法上屏的文字走 `Input.insertText`；
//! - 鼠标位置是归一化坐标 0..=65535，按网页视口的 CSS 像素换算；
//! - 鼠标按键 0 左、1 右、2 中、3 后退、4 前进；
//! - 滚轮是高精度增量，120 为一格，纵向正数是向上滚（Windows 的 WHEEL_DELTA 约定）。CDP 的
//!   `deltaY` 正数是向下，所以取反；一格按 100 像素（Chrome 在 Windows 上一格滚动的距离）。
//!
//! 编辑快捷键：macOS 上 Command+C 这类快捷键是菜单和系统的按键绑定处理的，网页渲染进程自己不认，
//! 后台 Chrome 收不到菜单事件，所以要在 `dispatchKeyEvent` 里带上 `commands`（如 `["copy"]`）。
//! 其他系统上渲染进程自己认 Ctrl+C，带上 `commands` 时执行的是同一个命令（实测 Linux 上 Ctrl+C、V、Z 照常）。

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// 修饰键，按 CDP 的位：Alt=1、Ctrl=2、Meta（Command、Windows 键）=4、Shift=8。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers(pub u8);

impl Modifiers {
    /// Alt（Option）。
    pub const ALT: u8 = 1;
    /// Ctrl。
    pub const CTRL: u8 = 2;
    /// Meta（Command、Windows 键）。
    pub const META: u8 = 4;
    /// Shift。
    pub const SHIFT: u8 = 8;

    /// 是否按下了某个修饰键（`bit` 是上面的常量）。
    #[must_use]
    pub const fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }
}

/// 鼠标按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    /// 左键。
    Left,
    /// 中键。
    Middle,
    /// 右键。
    Right,
    /// 侧键：后退。
    Back,
    /// 侧键：前进。
    Forward,
}

impl MouseButton {
    /// CDP 里的名字。
    #[must_use]
    pub const fn cdp_name(self) -> &'static str {
        match self {
            MouseButton::Left => "left",
            MouseButton::Middle => "middle",
            MouseButton::Right => "right",
            MouseButton::Back => "back",
            MouseButton::Forward => "forward",
        }
    }

    /// 在 `buttons` 位图里的位（和 DOM 的 `MouseEvent.buttons` 相同）。
    #[must_use]
    pub const fn bit(self) -> u8 {
        match self {
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 4,
            MouseButton::Back => 8,
            MouseButton::Forward => 16,
        }
    }

    /// 远程输入的按键编号（0 左、1 右、2 中、3 后退、4 前进）。
    #[must_use]
    pub const fn from_remote(index: u8) -> Option<Self> {
        match index {
            0 => Some(MouseButton::Left),
            1 => Some(MouseButton::Right),
            2 => Some(MouseButton::Middle),
            3 => Some(MouseButton::Back),
            4 => Some(MouseButton::Forward),
            _ => None,
        }
    }
}

/// 一个按键事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInput {
    /// 按下为 true，抬起为 false。
    pub down: bool,
    /// DOM 的 `key`（例如 `a`、`A`、`Enter`、`Control`）。
    pub key: String,
    /// DOM 的 `code`（物理键位，例如 `KeyA`、`ControlLeft`）。
    pub code: String,
    /// Windows 虚拟键码（DOM 的 `keyCode`）。
    pub key_code: u16,
    /// 这个键产生的文字（只有按下时有）。
    pub text: Option<String>,
    /// 位置：0 普通、1 左、2 右、3 小键盘。
    pub location: u8,
    /// 修饰键状态。
    pub modifiers: Modifiers,
    /// 按住不放的自动重复。
    pub auto_repeat: bool,
    /// 要执行的编辑命令（`copy`、`paste`、`selectAll` 等）。
    pub commands: Vec<String>,
}

/// 发给网页的一个输入。坐标是视口里的 CSS 像素。
#[derive(Debug, Clone, PartialEq)]
pub enum BrowserInput {
    /// 鼠标移动。
    MouseMove {
        /// 横坐标。
        x: f64,
        /// 纵坐标。
        y: f64,
        /// 按住的按键（[`MouseButton::bit`] 的组合），拖动时不为 0。
        buttons: u8,
        /// 修饰键。
        modifiers: Modifiers,
    },
    /// 鼠标按下或抬起。
    MouseButton {
        /// 横坐标。
        x: f64,
        /// 纵坐标。
        y: f64,
        /// 哪个键。
        button: MouseButton,
        /// 按下为 true。
        down: bool,
        /// 这次之后按住的按键。
        buttons: u8,
        /// 连击次数：1 单击、2 双击、3 三击（选中整段）。
        click_count: u32,
        /// 修饰键。
        modifiers: Modifiers,
    },
    /// 滚轮。`delta_y` 正数向下滚，`delta_x` 正数向右滚（CSS 像素）。
    Wheel {
        /// 横坐标。
        x: f64,
        /// 纵坐标。
        y: f64,
        /// 横向滚动量。
        delta_x: f64,
        /// 纵向滚动量。
        delta_y: f64,
        /// 修饰键。
        modifiers: Modifiers,
    },
    /// 按键。
    Key(KeyInput),
    /// 直接插入文字（输入法上屏、粘贴控制端剪贴板里的文字）。
    InsertText(String),
}

impl BrowserInput {
    /// CDP 的方法和参数。
    #[must_use]
    pub fn to_cdp(&self) -> (&'static str, Value) {
        match self {
            BrowserInput::MouseMove {
                x,
                y,
                buttons,
                modifiers,
            } => (
                "Input.dispatchMouseEvent",
                json!({"type": "mouseMoved", "x": x, "y": y, "button": "none",
                       "buttons": buttons, "modifiers": modifiers.0}),
            ),
            BrowserInput::MouseButton {
                x,
                y,
                button,
                down,
                buttons,
                click_count,
                modifiers,
            } => (
                "Input.dispatchMouseEvent",
                json!({"type": if *down { "mousePressed" } else { "mouseReleased" },
                       "x": x, "y": y, "button": button.cdp_name(), "buttons": buttons,
                       "clickCount": click_count, "modifiers": modifiers.0}),
            ),
            BrowserInput::Wheel {
                x,
                y,
                delta_x,
                delta_y,
                modifiers,
            } => (
                "Input.dispatchMouseEvent",
                json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": delta_x,
                       "deltaY": delta_y, "modifiers": modifiers.0}),
            ),
            BrowserInput::Key(key) => {
                // 有文字的按下用 keyDown（Chrome 会同时生成 keypress 和输入），没有的用 rawKeyDown。
                let kind = match (key.down, key.text.is_some()) {
                    (true, true) => "keyDown",
                    (true, false) => "rawKeyDown",
                    (false, _) => "keyUp",
                };
                let mut params = json!({
                    "type": kind, "key": key.key, "code": key.code,
                    "windowsVirtualKeyCode": key.key_code, "nativeVirtualKeyCode": key.key_code,
                    "location": key.location, "modifiers": key.modifiers.0,
                    "autoRepeat": key.auto_repeat, "isKeypad": key.location == 3,
                });
                if let (Some(text), Some(map)) = (&key.text, params.as_object_mut()) {
                    map.insert("text".into(), json!(text));
                    map.insert("unmodifiedText".into(), json!(text));
                }
                if let (false, Some(map)) = (key.commands.is_empty(), params.as_object_mut()) {
                    map.insert("commands".into(), json!(key.commands));
                }
                ("Input.dispatchKeyEvent", params)
            }
            BrowserInput::InsertText(text) => ("Input.insertText", json!({"text": text})),
        }
    }
}

/// 一个键在美式键盘上的定义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KeyDef {
    code: &'static str,
    key: &'static str,
    /// 按住 Shift 时的 `key`（有字符的键才有）。
    shifted: Option<&'static str>,
    key_code: u16,
    location: u8,
}

const fn def(code: &'static str, key: &'static str, key_code: u16) -> KeyDef {
    KeyDef {
        code,
        key,
        shifted: None,
        key_code,
        location: 0,
    }
}

const fn sym(
    code: &'static str,
    key: &'static str,
    shifted: &'static str,
    key_code: u16,
) -> KeyDef {
    KeyDef {
        code,
        key,
        shifted: Some(shifted),
        key_code,
        location: 0,
    }
}

const fn at(d: KeyDef, location: u8) -> KeyDef {
    KeyDef { location, ..d }
}

const LETTERS: [(&str, &str, &str); 26] = [
    ("KeyA", "a", "A"),
    ("KeyB", "b", "B"),
    ("KeyC", "c", "C"),
    ("KeyD", "d", "D"),
    ("KeyE", "e", "E"),
    ("KeyF", "f", "F"),
    ("KeyG", "g", "G"),
    ("KeyH", "h", "H"),
    ("KeyI", "i", "I"),
    ("KeyJ", "j", "J"),
    ("KeyK", "k", "K"),
    ("KeyL", "l", "L"),
    ("KeyM", "m", "M"),
    ("KeyN", "n", "N"),
    ("KeyO", "o", "O"),
    ("KeyP", "p", "P"),
    ("KeyQ", "q", "Q"),
    ("KeyR", "r", "R"),
    ("KeyS", "s", "S"),
    ("KeyT", "t", "T"),
    ("KeyU", "u", "U"),
    ("KeyV", "v", "V"),
    ("KeyW", "w", "W"),
    ("KeyX", "x", "X"),
    ("KeyY", "y", "Y"),
    ("KeyZ", "z", "Z"),
];

const DIGITS: [(&str, &str, &str); 10] = [
    ("Digit1", "1", "!"),
    ("Digit2", "2", "@"),
    ("Digit3", "3", "#"),
    ("Digit4", "4", "$"),
    ("Digit5", "5", "%"),
    ("Digit6", "6", "^"),
    ("Digit7", "7", "&"),
    ("Digit8", "8", "*"),
    ("Digit9", "9", "("),
    ("Digit0", "0", ")"),
];

const F_KEYS: [&str; 24] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];

const NUMPAD_DIGITS: [(&str, &str); 10] = [
    ("Numpad1", "1"),
    ("Numpad2", "2"),
    ("Numpad3", "3"),
    ("Numpad4", "4"),
    ("Numpad5", "5"),
    ("Numpad6", "6"),
    ("Numpad7", "7"),
    ("Numpad8", "8"),
    ("Numpad9", "9"),
    ("Numpad0", "0"),
];

/// HID 用途码（键盘页 0x07）→ 美式键盘上的键。
fn key_def(hid: u16) -> Option<KeyDef> {
    let index = |base: u16| usize::from(hid - base);
    Some(match hid {
        0x04..=0x1D => {
            let (code, key, shifted) = *LETTERS.get(index(0x04))?;
            // 字母的键码就是大写字母的 ASCII。
            sym(code, key, shifted, 0x41 + (hid - 0x04))
        }
        0x1E..=0x27 => {
            let (code, key, shifted) = *DIGITS.get(index(0x1E))?;
            // 1..9 是 0x31..0x39，0 是 0x30。
            sym(
                code,
                key,
                shifted,
                if hid == 0x27 {
                    0x30
                } else {
                    0x31 + (hid - 0x1E)
                },
            )
        }
        0x28 => def("Enter", "Enter", 13),
        0x29 => def("Escape", "Escape", 27),
        0x2A => def("Backspace", "Backspace", 8),
        0x2B => def("Tab", "Tab", 9),
        0x2C => def("Space", " ", 32),
        0x2D => sym("Minus", "-", "_", 189),
        0x2E => sym("Equal", "=", "+", 187),
        0x2F => sym("BracketLeft", "[", "{", 219),
        0x30 => sym("BracketRight", "]", "}", 221),
        // 0x32 是 ISO 键盘回车旁边的 #~ 键，W3C 的 code 规范里也叫 Backslash。
        0x31 | 0x32 => sym("Backslash", "\\", "|", 220),
        0x33 => sym("Semicolon", ";", ":", 186),
        0x34 => sym("Quote", "'", "\"", 222),
        0x35 => sym("Backquote", "`", "~", 192),
        0x36 => sym("Comma", ",", "<", 188),
        0x37 => sym("Period", ".", ">", 190),
        0x38 => sym("Slash", "/", "?", 191),
        0x39 => def("CapsLock", "CapsLock", 20),
        0x3A..=0x45 => {
            let name = *F_KEYS.get(index(0x3A))?;
            def(name, name, 112 + (hid - 0x3A))
        }
        0x46 => def("PrintScreen", "PrintScreen", 44),
        0x47 => def("ScrollLock", "ScrollLock", 145),
        0x48 => def("Pause", "Pause", 19),
        0x49 => def("Insert", "Insert", 45),
        0x4A => def("Home", "Home", 36),
        0x4B => def("PageUp", "PageUp", 33),
        0x4C => def("Delete", "Delete", 46),
        0x4D => def("End", "End", 35),
        0x4E => def("PageDown", "PageDown", 34),
        0x4F => def("ArrowRight", "ArrowRight", 39),
        0x50 => def("ArrowLeft", "ArrowLeft", 37),
        0x51 => def("ArrowDown", "ArrowDown", 40),
        0x52 => def("ArrowUp", "ArrowUp", 38),
        0x53 => def("NumLock", "NumLock", 144),
        0x54 => at(def("NumpadDivide", "/", 111), 3),
        0x55 => at(def("NumpadMultiply", "*", 106), 3),
        0x56 => at(def("NumpadSubtract", "-", 109), 3),
        0x57 => at(def("NumpadAdd", "+", 107), 3),
        0x58 => at(def("NumpadEnter", "Enter", 13), 3),
        0x59..=0x62 => {
            let (code, key) = *NUMPAD_DIGITS.get(index(0x59))?;
            // 小键盘 1..9 是 97..105，0 是 96。
            at(
                def(code, key, if hid == 0x62 { 96 } else { 97 + (hid - 0x59) }),
                3,
            )
        }
        0x63 => at(def("NumpadDecimal", ".", 110), 3),
        0x64 => sym("IntlBackslash", "\\", "|", 226),
        0x65 => def("ContextMenu", "ContextMenu", 93),
        0x68..=0x73 => {
            let name = *F_KEYS.get(index(0x68) + 12)?;
            def(name, name, 124 + (hid - 0x68))
        }
        0xE0 => at(def("ControlLeft", "Control", 17), 1),
        0xE1 => at(def("ShiftLeft", "Shift", 16), 1),
        0xE2 => at(def("AltLeft", "Alt", 18), 1),
        0xE3 => at(def("MetaLeft", "Meta", 91), 1),
        0xE4 => at(def("ControlRight", "Control", 17), 2),
        0xE5 => at(def("ShiftRight", "Shift", 16), 2),
        0xE6 => at(def("AltRight", "Alt", 18), 2),
        0xE7 => at(def("MetaRight", "Meta", 92), 2),
        _ => return None,
    })
}

/// 修饰键的 HID 用途码 → 对应的位。
const fn modifier_bit(hid: u16) -> u8 {
    match hid {
        0xE0 | 0xE4 => Modifiers::CTRL,
        0xE1 | 0xE5 => Modifiers::SHIFT,
        0xE2 | 0xE6 => Modifiers::ALT,
        0xE3 | 0xE7 => Modifiers::META,
        _ => 0,
    }
}

/// 编辑快捷键用哪个修饰键。被控端是 macOS 时是 Command，其他系统是 Ctrl。
/// 控制端已经按被控端的系统换好了（Mac 控制 Windows 时把 Command 换成 Ctrl 等），这里只看被控端。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutKey {
    /// Ctrl（Windows、Linux）。
    Ctrl,
    /// Command（macOS）。
    Meta,
}

impl ShortcutKey {
    /// 这台机器（被控端）上的编辑快捷键。
    #[must_use]
    pub const fn for_this_os() -> Self {
        #[cfg(target_os = "macos")]
        let key = ShortcutKey::Meta;
        #[cfg(not(target_os = "macos"))]
        let key = ShortcutKey::Ctrl;
        key
    }

    const fn bit(self) -> u8 {
        match self {
            ShortcutKey::Ctrl => Modifiers::CTRL,
            ShortcutKey::Meta => Modifiers::META,
        }
    }
}

/// 快捷键对应的编辑命令（Cmd/Ctrl + C、V、A、X、Z，Shift+Z 重做）。
fn edit_command(code: &str, modifiers: Modifiers, shortcut: ShortcutKey) -> Option<&'static str> {
    if !modifiers.has(shortcut.bit()) || modifiers.has(Modifiers::ALT) {
        return None;
    }
    let shift = modifiers.has(Modifiers::SHIFT);
    match (code, shift) {
        ("KeyC", false) => Some("copy"),
        ("KeyX", false) => Some("cut"),
        ("KeyV", false) => Some("paste"),
        ("KeyA", false) => Some("selectAll"),
        ("KeyZ", false) => Some("undo"),
        ("KeyZ", true) => Some("redo"),
        _ => None,
    }
}

/// 一格滚轮的高精度增量。
const NOTCH: f64 = 120.0;
/// 一格滚轮在网页里滚多少 CSS 像素。
const PIXELS_PER_NOTCH: f64 = 100.0;
/// 两次按下算连击的最长间隔。
const MULTI_CLICK_TIME: Duration = Duration::from_millis(500);
/// 两次按下算连击的最远距离（CSS 像素）。
const MULTI_CLICK_DISTANCE: f64 = 4.0;

#[derive(Debug, Clone, Copy)]
struct Click {
    button: MouseButton,
    at: Instant,
    x: f64,
    y: f64,
    count: u32,
}

/// 把远程桌面的输入事件（`peerdesk_core::input::InputEvent`）翻译成 [`BrowserInput`]。
/// 每个方法对应 `InputEvent` 的一种，被控端按事件类型调用对应的方法：
///
/// | `InputEvent` | 方法 |
/// |---|---|
/// | `Key { code, down }` | [`InputTranslator::key`] |
/// | `MouseMove { x, y }` | [`InputTranslator::mouse_move`] |
/// | `MouseRelative { dx, dy }` | [`InputTranslator::mouse_relative`] |
/// | `MouseButton { button, down }` | [`InputTranslator::mouse_button`] |
/// | `Wheel { dx, dy }` | [`InputTranslator::wheel`] |
/// | `Text(s)` | [`InputTranslator::text`] |
/// | `ReleaseAll` | [`InputTranslator::release_all`] |
///
/// 它记着鼠标位置、按住的键和按钮、修饰键、Caps Lock、上一次点击（判断双击）。
#[derive(Debug, Clone)]
pub struct InputTranslator {
    width: f64,
    height: f64,
    shortcut: ShortcutKey,
    x: f64,
    y: f64,
    buttons: u8,
    keys: BTreeSet<u16>,
    modifiers: Modifiers,
    caps_lock: bool,
    last_click: Option<Click>,
}

impl InputTranslator {
    /// `width`、`height` 是网页视口的 CSS 像素。
    #[must_use]
    pub fn new(width: u32, height: u32, shortcut: ShortcutKey) -> Self {
        Self {
            width: f64::from(width),
            height: f64::from(height),
            shortcut,
            x: 0.0,
            y: 0.0,
            buttons: 0,
            keys: BTreeSet::new(),
            modifiers: Modifiers::default(),
            caps_lock: false,
            last_click: None,
        }
    }

    /// 视口变了（例如控制端窗口改大小）。
    pub fn set_viewport(&mut self, width: u32, height: u32) {
        self.width = f64::from(width);
        self.height = f64::from(height);
        self.x = self.x.min(self.width);
        self.y = self.y.min(self.height);
    }

    /// 当前鼠标位置（CSS 像素）。
    #[must_use]
    pub const fn position(&self) -> (f64, f64) {
        (self.x, self.y)
    }

    /// 按键。没按下过的键的抬起不发（和注入系统键盘时一样，免得打乱状态）。
    pub fn key(&mut self, hid: u16, down: bool) -> Vec<BrowserInput> {
        let Some(def) = key_def(hid) else {
            return Vec::new();
        };
        let bit = modifier_bit(hid);
        let auto_repeat = if down {
            !self.keys.insert(hid)
        } else if self.keys.remove(&hid) {
            false
        } else {
            return Vec::new();
        };
        // 修饰键自己按下时，状态里已经包含它；抬起时已经去掉它（和浏览器里的 keydown/keyup 一致）。
        if bit != 0 && !self.keys.iter().any(|k| modifier_bit(*k) == bit) {
            self.modifiers.0 &= !bit;
        }
        if bit != 0 && down {
            self.modifiers.0 |= bit;
        }
        if down && hid == 0x39 && !auto_repeat {
            self.caps_lock = !self.caps_lock;
        }
        let key = self.key_name(def);
        let text = if down { self.text_of(def, &key) } else { None };
        let commands = if down {
            edit_command(def.code, self.modifiers, self.shortcut)
                .map(|c| vec![c.to_owned()])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        vec![BrowserInput::Key(KeyInput {
            down,
            key,
            code: def.code.to_owned(),
            key_code: def.key_code,
            text,
            location: def.location,
            modifiers: self.modifiers,
            auto_repeat,
            commands,
        })]
    }

    fn key_name(&self, def: KeyDef) -> String {
        let shift = self.modifiers.has(Modifiers::SHIFT);
        let is_letter = def.code.starts_with("Key");
        // Caps Lock 只影响字母，和 Shift 相互抵消。
        let upper = if is_letter {
            shift != self.caps_lock
        } else {
            shift
        };
        match (upper, def.shifted) {
            (true, Some(shifted)) => shifted.to_owned(),
            (true, None) | (false, _) => def.key.to_owned(),
        }
    }

    /// 按下这个键产生的文字。按住 Ctrl、Command、Alt 时不出字（是快捷键）。
    fn text_of(&self, def: KeyDef, key: &str) -> Option<String> {
        let chord = Modifiers::CTRL | Modifiers::META | Modifiers::ALT;
        if self.modifiers.0 & chord != 0 {
            return None;
        }
        if def.key == "Enter" {
            return Some("\r".to_owned());
        }
        (key.chars().count() == 1).then(|| key.to_owned())
    }

    fn to_css(norm: u16, size: f64) -> f64 {
        f64::from(norm) / f64::from(u16::MAX) * (size - 1.0).max(0.0)
    }

    /// 鼠标移到归一化坐标（0..=65535 对应视口的两边）。
    pub fn mouse_move(&mut self, x: u16, y: u16) -> Vec<BrowserInput> {
        self.x = Self::to_css(x, self.width);
        self.y = Self::to_css(y, self.height);
        vec![self.moved()]
    }

    /// 鼠标相对移动，单位按 CSS 像素算，限制在视口里。
    pub fn mouse_relative(&mut self, dx: i16, dy: i16) -> Vec<BrowserInput> {
        self.x = (self.x + f64::from(dx)).clamp(0.0, (self.width - 1.0).max(0.0));
        self.y = (self.y + f64::from(dy)).clamp(0.0, (self.height - 1.0).max(0.0));
        vec![self.moved()]
    }

    fn moved(&self) -> BrowserInput {
        BrowserInput::MouseMove {
            x: self.x,
            y: self.y,
            buttons: self.buttons,
            modifiers: self.modifiers,
        }
    }

    /// 鼠标按键。`now` 用来判断双击。不认识的按键、没按下过的按键的抬起不发。
    pub fn mouse_button(&mut self, index: u8, down: bool, now: Instant) -> Vec<BrowserInput> {
        let Some(button) = MouseButton::from_remote(index) else {
            return Vec::new();
        };
        let pressed = self.buttons & button.bit() != 0;
        if !down && !pressed {
            return Vec::new();
        }
        let click_count = if down {
            let count = match self.last_click {
                Some(last)
                    if last.button == button
                        && now.saturating_duration_since(last.at) <= MULTI_CLICK_TIME
                        && (last.x - self.x).hypot(last.y - self.y) <= MULTI_CLICK_DISTANCE =>
                {
                    last.count + 1
                }
                Some(_) | None => 1,
            };
            self.last_click = Some(Click {
                button,
                at: now,
                x: self.x,
                y: self.y,
                count,
            });
            self.buttons |= button.bit();
            count
        } else {
            self.buttons &= !button.bit();
            self.last_click.map_or(1, |c| c.count)
        };
        vec![BrowserInput::MouseButton {
            x: self.x,
            y: self.y,
            button,
            down,
            buttons: self.buttons,
            click_count,
            modifiers: self.modifiers,
        }]
    }

    /// 滚轮（120 为一格，纵向正数向上，横向正数向右）。
    pub fn wheel(&mut self, dx: i16, dy: i16) -> Vec<BrowserInput> {
        if dx == 0 && dy == 0 {
            return Vec::new();
        }
        let scale = PIXELS_PER_NOTCH / NOTCH;
        vec![BrowserInput::Wheel {
            x: self.x,
            y: self.y,
            delta_x: f64::from(dx) * scale,
            delta_y: -f64::from(dy) * scale,
            modifiers: self.modifiers,
        }]
    }

    /// 直接输入的文字（输入法上屏）。
    pub fn text(&mut self, text: &str) -> Vec<BrowserInput> {
        if text.is_empty() {
            return Vec::new();
        }
        vec![BrowserInput::InsertText(text.to_owned())]
    }

    /// 释放所有按住的键和鼠标按键（断线、失焦时）。
    pub fn release_all(&mut self) -> Vec<BrowserInput> {
        let mut out = Vec::new();
        for button in [
            MouseButton::Left,
            MouseButton::Right,
            MouseButton::Middle,
            MouseButton::Back,
            MouseButton::Forward,
        ] {
            if self.buttons & button.bit() != 0 {
                self.buttons &= !button.bit();
                out.push(BrowserInput::MouseButton {
                    x: self.x,
                    y: self.y,
                    button,
                    down: false,
                    buttons: self.buttons,
                    click_count: 1,
                    modifiers: self.modifiers,
                });
            }
        }
        // 先放普通键，最后放修饰键。
        let mut keys: Vec<u16> = self.keys.iter().copied().collect();
        keys.sort_by_key(|k| modifier_bit(*k) != 0);
        for hid in keys {
            out.extend(self.key(hid, false));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_of(events: &[BrowserInput]) -> &KeyInput {
        let [BrowserInput::Key(k)] = events else {
            panic!("{events:?}")
        };
        k
    }

    fn fresh() -> InputTranslator {
        InputTranslator::new(1001, 501, ShortcutKey::Ctrl)
    }

    #[test]
    fn remote_button_numbers() {
        let buttons: Vec<Option<MouseButton>> = (0..=5).map(MouseButton::from_remote).collect();
        assert_eq!(
            buttons,
            [
                Some(MouseButton::Left),
                Some(MouseButton::Right),
                Some(MouseButton::Middle),
                Some(MouseButton::Back),
                Some(MouseButton::Forward),
                None
            ]
        );
    }

    #[test]
    fn letters_digits_and_symbols_follow_the_us_layout() {
        let mut t = fresh();
        let a = t.key(0x04, true);
        let k = key_of(&a);
        assert_eq!(
            (k.key.as_str(), k.code.as_str(), k.key_code),
            ("a", "KeyA", 65)
        );
        assert_eq!(k.text.as_deref(), Some("a"));
        assert!(!k.auto_repeat);
        // 按住不放：自动重复。
        assert!(key_of(&t.key(0x04, true)).auto_repeat);
        let up = t.key(0x04, false);
        assert_eq!((key_of(&up).down, key_of(&up).text.as_ref()), (false, None));
        // 再抬起一次：没按下过，不发。
        assert!(t.key(0x04, false).is_empty());
        // Shift + 1 = !，Shift + z = Z
        t.key(0xE1, true);
        assert_eq!(key_of(&t.key(0x1E, true)).text.as_deref(), Some("!"));
        assert_eq!(key_of(&t.key(0x1D, true)).key, "Z");
        let shift_up = t.key(0xE1, false);
        assert_eq!(key_of(&shift_up).modifiers, Modifiers(0));
        for (hid, key, code, key_code) in [
            (0x1D, "z", "KeyZ", 90),
            (0x26, "9", "Digit9", 57),
            (0x27, "0", "Digit0", 48),
            (0x28, "Enter", "Enter", 13),
            (0x2C, " ", "Space", 32),
            (0x34, "'", "Quote", 222),
            (0x32, "\\", "Backslash", 220),
            (0x3A, "F1", "F1", 112),
            (0x45, "F12", "F12", 123),
            (0x68, "F13", "F13", 124),
            (0x73, "F24", "F24", 135),
            (0x50, "ArrowLeft", "ArrowLeft", 37),
            (0x59, "1", "Numpad1", 97),
            (0x62, "0", "Numpad0", 96),
            (0x58, "Enter", "NumpadEnter", 13),
            (0x64, "\\", "IntlBackslash", 226),
        ] {
            let mut t = fresh();
            let k = key_of(&t.key(hid, true)).clone();
            assert_eq!(
                (k.key.as_str(), k.code.as_str(), k.key_code),
                (key, code, key_code),
                "{hid:#x}"
            );
        }
        assert!(t.key(0x00, true).is_empty(), "不认识的键不发");
        assert!(t.key(0x66, true).is_empty());
    }

    #[test]
    fn every_known_hid_has_a_definition() {
        let known: Vec<u16> = (0x04..=0x65)
            .chain(0x68..=0x73)
            .chain(0xE0..=0xE7)
            .collect();
        for hid in known {
            assert!(key_def(hid).is_some(), "{hid:#x}");
        }
    }

    #[test]
    fn enter_types_a_carriage_return_and_named_keys_type_nothing() {
        let mut t = fresh();
        assert_eq!(key_of(&t.key(0x28, true)).text.as_deref(), Some("\r"));
        assert_eq!(key_of(&t.key(0x2A, true)).text, None, "退格不出字");
        assert_eq!(key_of(&t.key(0x2B, true)).text, None, "Tab 不出字");
        assert_eq!(key_of(&t.key(0x54, true)).text.as_deref(), Some("/"));
        assert_eq!(key_of(&t.key(0x54, true)).location, 3);
    }

    #[test]
    fn caps_lock_toggles_letters_only() {
        let mut t = fresh();
        t.key(0x39, true);
        t.key(0x39, true); // 自动重复不再切换
        t.key(0x39, false);
        assert_eq!(key_of(&t.key(0x04, true)).text.as_deref(), Some("A"));
        assert_eq!(key_of(&t.key(0x1E, true)).text.as_deref(), Some("1"));
        t.key(0xE1, true);
        assert_eq!(
            key_of(&t.key(0x05, true)).text.as_deref(),
            Some("b"),
            "Shift 抵消 Caps Lock"
        );
        t.key(0xE1, false);
        t.key(0x39, true);
        assert_eq!(key_of(&t.key(0x06, true)).text.as_deref(), Some("c"));
    }

    #[test]
    fn modifiers_track_left_and_right_keys() {
        let mut t = fresh();
        let ctrl = t.key(0xE0, true);
        assert_eq!(
            key_of(&ctrl).modifiers,
            Modifiers(Modifiers::CTRL),
            "按下修饰键时状态里已经有它"
        );
        assert_eq!(
            (key_of(&ctrl).key.as_str(), key_of(&ctrl).location),
            ("Control", 1)
        );
        t.key(0xE4, true);
        // 松开左 Ctrl，右 Ctrl 还按着。
        assert_eq!(
            key_of(&t.key(0xE0, false)).modifiers,
            Modifiers(Modifiers::CTRL)
        );
        assert_eq!(key_of(&t.key(0xE4, false)).modifiers, Modifiers(0));
        t.key(0xE2, true);
        t.key(0xE3, true);
        let k = t.key(0x04, true);
        assert_eq!(
            key_of(&k).modifiers,
            Modifiers(Modifiers::ALT | Modifiers::META)
        );
        assert_eq!(key_of(&k).text, None, "带 Alt、Command 不出字");
        assert_eq!(key_of(&t.key(0xE7, true)).key_code, 92);
    }

    #[test]
    fn edit_shortcuts_carry_commands() {
        let mut t = InputTranslator::new(100, 100, ShortcutKey::Meta);
        t.key(0xE3, true);
        for (hid, command) in [
            (0x06, "copy"),
            (0x1B, "cut"),
            (0x19, "paste"),
            (0x04, "selectAll"),
            (0x1D, "undo"),
        ] {
            let k = key_of(&t.key(hid, true)).clone();
            assert_eq!(k.commands, vec![command.to_owned()], "{hid:#x}");
            assert_eq!(k.text, None);
            let up = t.key(hid, false);
            assert!(key_of(&up).commands.is_empty(), "抬起不带命令");
        }
        t.key(0xE1, true);
        assert_eq!(key_of(&t.key(0x1D, true)).commands, vec!["redo".to_owned()]);
        assert!(
            key_of(&t.key(0x06, true)).commands.is_empty(),
            "Shift+Cmd+C 不是复制"
        );
        t.key(0xE1, false);
        t.key(0xE2, true);
        assert!(
            key_of(&t.key(0x19, true)).commands.is_empty(),
            "带 Alt 的不是"
        );
        // 这台被控端的快捷键是 Command：Ctrl+C 不带命令。
        let mut t = InputTranslator::new(100, 100, ShortcutKey::Meta);
        t.key(0xE0, true);
        assert!(key_of(&t.key(0x06, true)).commands.is_empty());
        assert!(
            key_of(&t.key(0x07, true)).commands.is_empty(),
            "Ctrl+D 没有命令"
        );
        // 其他系统上是 Ctrl。
        let mut t = InputTranslator::new(100, 100, ShortcutKey::Ctrl);
        t.key(0xE4, true);
        assert_eq!(
            key_of(&t.key(0x19, true)).commands,
            vec!["paste".to_owned()]
        );
        assert_eq!(
            ShortcutKey::for_this_os() == ShortcutKey::Meta,
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn mouse_positions_are_css_pixels_of_the_viewport() {
        let mut t = fresh();
        assert_eq!(
            t.mouse_move(0, u16::MAX),
            vec![BrowserInput::MouseMove {
                x: 0.0,
                y: 500.0,
                buttons: 0,
                modifiers: Modifiers(0)
            }]
        );
        t.mouse_move(u16::MAX / 2 + 1, 0);
        assert!((t.position().0 - 500.0).abs() < 0.01, "{:?}", t.position());
        t.mouse_relative(-10, 30);
        assert!((t.position().0 - 490.0).abs() < 0.01);
        assert!((t.position().1 - 30.0).abs() < 0.01);
        t.mouse_relative(i16::MIN, i16::MAX);
        assert_eq!(t.position(), (0.0, 500.0), "限制在视口里");
        t.set_viewport(200, 100);
        assert_eq!(t.position(), (0.0, 100.0));
        t.mouse_move(u16::MAX, u16::MAX);
        assert_eq!(t.position(), (199.0, 99.0));
        let mut empty = InputTranslator::new(0, 0, ShortcutKey::Ctrl);
        empty.mouse_move(u16::MAX, u16::MAX);
        assert_eq!(empty.position(), (0.0, 0.0));
    }

    #[test]
    fn clicks_count_up_when_quick_and_close() {
        let mut t = fresh();
        let t0 = Instant::now();
        t.mouse_move(1000, 1000);
        let down = t.mouse_button(0, true, t0);
        assert!(
            matches!(
                down[..],
                [BrowserInput::MouseButton {
                    button: MouseButton::Left,
                    down: true,
                    buttons: 1,
                    click_count: 1,
                    ..
                }]
            ),
            "{down:?}"
        );
        let up = t.mouse_button(0, false, t0);
        assert!(matches!(
            up[..],
            [BrowserInput::MouseButton {
                down: false,
                buttons: 0,
                click_count: 1,
                ..
            }]
        ));
        // 200 毫秒内第二次：双击；第三次：三击。
        let second = t0 + Duration::from_millis(200);
        assert!(matches!(
            t.mouse_button(0, true, second)[..],
            [BrowserInput::MouseButton { click_count: 2, .. }]
        ));
        assert!(matches!(
            t.mouse_button(0, false, second)[..],
            [BrowserInput::MouseButton { click_count: 2, .. }]
        ));
        assert!(matches!(
            t.mouse_button(0, true, second + Duration::from_millis(100))[..],
            [BrowserInput::MouseButton { click_count: 3, .. }]
        ));
        t.mouse_button(0, false, second);
        // 太慢：重新数。
        assert!(matches!(
            t.mouse_button(0, true, second + Duration::from_secs(2))[..],
            [BrowserInput::MouseButton { click_count: 1, .. }]
        ));
        t.mouse_button(0, false, second);
        // 换了按键：重新数。
        assert!(matches!(
            t.mouse_button(1, true, second + Duration::from_secs(2))[..],
            [BrowserInput::MouseButton {
                button: MouseButton::Right,
                click_count: 1,
                ..
            }]
        ));
        t.mouse_button(1, false, second);
        // 移远了：重新数。
        let far = second + Duration::from_secs(4);
        t.mouse_button(0, true, far);
        t.mouse_button(0, false, far);
        t.mouse_move(30000, 30000);
        assert!(matches!(
            t.mouse_button(0, true, far)[..],
            [BrowserInput::MouseButton { click_count: 1, .. }]
        ));
        // 拖动：移动时带着按住的键。
        assert!(matches!(
            t.mouse_move(31000, 31000)[..],
            [BrowserInput::MouseMove { buttons: 1, .. }]
        ));
        // 不认识的按键、没按下的抬起：不发。
        assert!(t.mouse_button(9, true, far).is_empty());
        assert!(t.mouse_button(2, false, far).is_empty());
        // 第一次抬起之前没有点击记录（例如状态被重置过）：按 1 次算。
        let mut new = fresh();
        new.buttons = MouseButton::Middle.bit();
        assert!(matches!(
            new.mouse_button(2, false, far)[..],
            [BrowserInput::MouseButton { click_count: 1, .. }]
        ));
    }

    #[test]
    fn wheel_direction_and_scale() {
        let mut t = fresh();
        assert!(t.wheel(0, 0).is_empty());
        let w = t.wheel(-120, 240);
        let [BrowserInput::Wheel {
            delta_x, delta_y, ..
        }] = w[..]
        else {
            panic!("{w:?}")
        };
        assert!((delta_x + 100.0).abs() < 1e-9, "向左一格");
        assert!((delta_y + 200.0).abs() < 1e-9, "向上两格是负的 deltaY");
    }

    #[test]
    fn text_and_release_all() {
        let mut t = fresh();
        assert!(t.text("").is_empty());
        assert_eq!(
            t.text("你好"),
            vec![BrowserInput::InsertText("你好".into())]
        );
        let now = Instant::now();
        t.key(0xE0, true);
        t.key(0x04, true);
        t.mouse_button(0, true, now);
        t.mouse_button(2, true, now);
        let released = t.release_all();
        assert!(
            matches!(
                &released[..],
                [
                    BrowserInput::MouseButton { button: MouseButton::Left, down: false, .. },
                    BrowserInput::MouseButton { button: MouseButton::Middle, down: false, .. },
                    BrowserInput::Key(a),
                    BrowserInput::Key(ctrl),
                ] if !a.down && a.code == "KeyA" && !ctrl.down && ctrl.code == "ControlLeft"
            ),
            "{released:?}"
        );
        assert!(t.release_all().is_empty(), "第二次没有可放的");
    }

    #[test]
    fn cdp_params() {
        let (m, p) = BrowserInput::MouseMove {
            x: 1.5,
            y: 2.0,
            buttons: 1,
            modifiers: Modifiers(2),
        }
        .to_cdp();
        assert_eq!(m, "Input.dispatchMouseEvent");
        assert_eq!(
            p,
            json!({"type": "mouseMoved", "x": 1.5, "y": 2.0, "button": "none", "buttons": 1, "modifiers": 2})
        );
        for (button, down, kind) in [
            (MouseButton::Right, true, "mousePressed"),
            (MouseButton::Middle, false, "mouseReleased"),
            (MouseButton::Back, true, "mousePressed"),
            (MouseButton::Forward, true, "mousePressed"),
        ] {
            let (_, p) = BrowserInput::MouseButton {
                x: 0.0,
                y: 0.0,
                button,
                down,
                buttons: 0,
                click_count: 2,
                modifiers: Modifiers(0),
            }
            .to_cdp();
            assert_eq!(p["type"], kind);
            assert_eq!(p["button"], button.cdp_name());
            assert_eq!(p["clickCount"], 2);
        }
        let (_, p) = BrowserInput::Wheel {
            x: 3.0,
            y: 4.0,
            delta_x: 0.0,
            delta_y: 100.0,
            modifiers: Modifiers(0),
        }
        .to_cdp();
        assert_eq!(p["type"], "mouseWheel");
        assert_eq!(p["deltaY"], 100.0);
        let mut t = fresh();
        let (m, p) = t.key(0x04, true)[0].to_cdp();
        assert_eq!(m, "Input.dispatchKeyEvent");
        assert_eq!(p["type"], "keyDown");
        assert_eq!(p["text"], "a");
        assert_eq!(p["unmodifiedText"], "a");
        assert!(p.get("commands").is_none());
        let (_, p) = t.key(0x29, true)[0].to_cdp();
        assert_eq!(p["type"], "rawKeyDown", "没有文字的按下");
        assert!(p.get("text").is_none());
        let (_, p) = t.key(0x29, false)[0].to_cdp();
        assert_eq!(p["type"], "keyUp");
        t.key(0xE0, true);
        let (_, p) = t.key(0x06, true)[0].to_cdp();
        assert_eq!(p["commands"], json!(["copy"]));
        assert_eq!(p["modifiers"], 2);
        let (_, p) = t.key(0x55, true)[0].to_cdp();
        assert_eq!(p["isKeypad"], true);
        let (m, p) = BrowserInput::InsertText("x".into()).to_cdp();
        assert_eq!((m, p), ("Input.insertText", json!({"text": "x"})));
        assert_eq!(MouseButton::Forward.bit(), 16);
        assert_eq!(modifier_bit(0x04), 0);
    }
}
