//! 一个标签里的终端（不画界面）：仿真器、收到的字节、状态机、输入、选择、滚动、改大小、分隔线。
//!
//! - **回复丢掉**：程序的查询（设备属性、光标位置、颜色）只由被控端的仿真器回答（设计文档第 2 节），
//!   这边仿真器想写回的字节每次解析完都取走扔掉。
//! - **快照**：解析进一个新的仿真器，解析完才换上（大快照分几帧解析，中间不显示半截的屏幕）。
//! - **分隔线**：快照说跳过了 N 行（网络跟不上）时，快照本身带着最近的 scrollback（最多 1 万行）。
//!   跳过的行大多就在里面；只有超出它的部分才真的没有：约 `N − 快照里的历史行数` 行。这个数大于 0 时，
//!   在 scrollback 的最上面（翻到顶时）画一条我们自己的分隔线，终端内容里不插任何字。
//!   备用屏（全屏程序）跳过的只是重画，不画分隔线。
//! - **改大小**：窗口大小变了以后等 100 毫秒不再变，才改本地仿真器的大小并通知被控端，
//!   两边的仿真器始终同样大（拖动窗口时不会每一帧都让 shell 重排）。

use std::time::{Duration, Instant};

use peerdesk_net::term::{TermEvent, TermInput};
use peerdesk_term::alacritty_terminal::grid::{Dimensions, Scroll};
use peerdesk_term::alacritty_terminal::index::{Column, Line, Point, Side};
use peerdesk_term::alacritty_terminal::selection::{Selection, SelectionType};
use peerdesk_term::alacritty_terminal::term::{TermDamage, TermMode};
use peerdesk_term::emu::{Emu, DEFAULT_HISTORY};
use peerdesk_term::proto::{CellSize, Theme, MAX_DIM};
use tokio::sync::mpsc;

use super::colors::Scheme;
use super::feed::{Accepted, Feed, Sink};
use super::keys;
use super::mouse;
use super::tab::{Event, Link, Phase, Request, Tab};

/// 改大小的防抖时间。
pub const RESIZE_DEBOUNCE: Duration = Duration::from_millis(100);

/// 发给被控端的命令（真实会话里是 [`TermInput`]，测试里换成记录器）。
pub trait Wire: Send {
    /// 键盘、粘贴、鼠标上报。
    fn input(&self, bytes: &[u8]);
    /// 改大小。
    fn resize(&self, cols: u16, rows: u16, cell: CellSize);
    /// 换配色。
    fn set_theme(&self, theme: Theme);
    /// 结束会话。
    fn close(&self);
    /// 确认已经解析到第 `at` 个字节。
    fn ack(&self, at: u64);
}

impl Wire for TermInput {
    fn input(&self, bytes: &[u8]) {
        Self::input(self, bytes);
    }
    fn resize(&self, cols: u16, rows: u16, cell: CellSize) {
        Self::resize(self, cols, rows, cell);
    }
    fn set_theme(&self, theme: Theme) {
        Self::set_theme(self, theme);
    }
    fn close(&self) {
        Self::close(self);
    }
    fn ack(&self, at: u64) {
        Self::ack(self, at);
    }
}

/// 一条会话流：发命令、收事件。
pub struct Io {
    /// 发命令。
    pub wire: Box<dyn Wire>,
    /// 收事件。
    pub events: mpsc::Receiver<TermEvent>,
}

impl std::fmt::Debug for Io {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Io")
    }
}

/// 分隔线：scrollback 最上面之前大约有多少行没收到。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skip {
    /// 大约多少行。
    pub lines: u64,
}

/// 快照跳过了 `skipped` 行、快照里带了 `history` 行 scrollback 时，真正缺的行数（备用屏不算）。
#[must_use]
pub fn missing_lines(skipped: u32, history: usize, alt_screen: bool) -> Option<Skip> {
    if alt_screen {
        return None;
    }
    let lines = u64::from(skipped).saturating_sub(u64::try_from(history).unwrap_or(u64::MAX));
    (lines > 0).then_some(Skip { lines })
}

/// 选择的种类（单击拖动、双击选词、三击选行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectKind {
    /// 按字符。
    Simple,
    /// 按词。
    Word,
    /// 按行。
    Line,
}

/// 输入法的状态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ime {
    /// 正在组字（从开始组字到上屏或取消）。
    pub composing: bool,
    /// 组字中的文字（画在光标处）。
    pub preedit: String,
}

/// 这一帧哪些可见行要重画。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Damage {
    /// 全部。
    Full,
    /// 这些行（从屏幕顶上数，0 起）。
    Lines(Vec<usize>),
}

/// 给每个标签一个固定的编号（界面控件的 Id 用它，会话号变了焦点也不丢）。
static NEXT_UID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 一个标签里的终端。
pub struct TermView {
    /// 这个标签属于哪台设备（远程会话的标题）。
    pub device: String,
    /// 标签的编号（进程里唯一，不变）。
    pub uid: u64,
    tab: Tab,
    emu: Emu,
    /// 正在解析的快照。
    next: Option<(Emu, u32)>,
    feed: Feed,
    io: Option<Io>,
    /// 这条流上确认到的位置。
    acked: Option<u64>,
    scheme: Scheme,
    /// 本地仿真器和被控端现在的大小。
    size: (u16, u16),
    cell: CellSize,
    /// 窗口想要的大小和开始想要的时刻（防抖）。
    wanted: Option<((u16, u16), CellSize, Instant)>,
    skip: Option<Skip>,
    last_history: usize,
    full_damage: bool,
    clicks: mouse::Clicks,
    /// 拖动选择中。
    selecting: bool,
    /// 鼠标上报：按着的键、上一次报告的格子。
    held: Option<mouse::Button>,
    last_motion: Option<(usize, usize)>,
    ime: Ime,
    /// 刚由按键发出了字节：丢掉紧跟着的同一次按键的文字事件。
    swallow_text: bool,
    shell: String,
    /// 收到的输出里被控端跳过的超长序列有几次（诊断）。
    jumps: u64,
    /// 回复丢掉了多少字节（诊断）。
    dropped_replies: u64,
    /// Alt 当不当 Meta 用（按本机系统）。
    alt_is_meta: bool,
    /// 截图、演示用的标签（不连网络）。
    preview: bool,
}

impl std::fmt::Debug for TermView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TermView")
            .field("device", &self.device)
            .field("phase", self.tab.phase())
            .finish_non_exhaustive()
    }
}

/// 快照、输出的去向。
struct Screens<'a> {
    emu: &'a mut Emu,
    next: &'a mut Option<(Emu, u32)>,
    skip: &'a mut Option<Skip>,
    size: (u16, u16),
    swapped: bool,
    dropped: u64,
}

impl Sink for Screens<'_> {
    fn snapshot_begin(&mut self, skipped_lines: u32) {
        *self.next = Some((
            Emu::new(self.size.0, self.size.1, DEFAULT_HISTORY),
            skipped_lines,
        ));
    }

    fn snapshot_bytes(&mut self, bytes: &[u8]) {
        if let Some((emu, _)) = self.next.as_mut() {
            emu.feed(bytes);
            self.dropped += len64(&emu.take_replies());
        }
    }

    fn snapshot_end(&mut self) {
        if let Some((emu, skipped)) = self.next.take() {
            *self.emu = emu;
            let grid = self.emu.term().grid();
            let alt = self.emu.term().mode().contains(TermMode::ALT_SCREEN);
            *self.skip = missing_lines(skipped, grid.history_size(), alt);
            self.swapped = true;
        }
    }

    fn output(&mut self, bytes: &[u8]) {
        self.emu.feed(bytes);
        self.dropped += len64(&self.emu.take_replies());
    }
}

fn len64(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

/// 窗口大小 → 格子数（至少 2 列 1 行，最多协议上限）。
#[must_use]
pub fn grid_size(width: f32, height: f32, cell_w: f32, cell_h: f32) -> (u16, u16) {
    let count = |len: f32, cell: f32, min: u16| {
        if cell <= 0.0 || !len.is_finite() {
            return min;
        }
        let n = (len / cell)
            .floor()
            .clamp(f32::from(min), f32::from(MAX_DIM));
        num_traits::ToPrimitive::to_u16(&n).unwrap_or(min)
    };
    (count(width, cell_w, 2), count(height, cell_h, 1))
}

impl TermView {
    /// 新标签：`tab` 决定新开还是接回。大小在第一次 [`TermView::layout`] 时定下来。
    #[must_use]
    pub fn new(device: &str, tab: Tab, scheme: Scheme) -> Self {
        Self {
            device: device.to_owned(),
            uid: NEXT_UID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            tab,
            emu: Emu::new(80, 24, DEFAULT_HISTORY),
            next: None,
            feed: Feed::new(),
            io: None,
            acked: None,
            scheme,
            size: (80, 24),
            cell: CellSize::default(),
            wanted: None,
            skip: None,
            last_history: 0,
            full_damage: true,
            clicks: mouse::Clicks::default(),
            selecting: false,
            held: None,
            last_motion: None,
            ime: Ime::default(),
            swallow_text: false,
            shell: String::new(),
            jumps: 0,
            dropped_replies: 0,
            alt_is_meta: keys::alt_is_meta_here(),
            preview: false,
        }
    }

    /// 截图和演示用：不连网络，把录下来的字节喂进仿真器，状态定在 `phase`。
    #[must_use]
    pub fn preview(
        device: &str,
        cols: u16,
        rows: u16,
        bytes: &[u8],
        tab: Tab,
        scheme: Scheme,
    ) -> Self {
        let mut v = Self::new(device, tab, scheme);
        v.size = (cols.max(2), rows.max(1));
        v.emu = Emu::new(v.size.0, v.size.1, DEFAULT_HISTORY);
        v.emu.feed(bytes);
        let _ = v.emu.take_replies();
        v.preview = true;
        v
    }

    /// 演示用的标签：定在某个状态（不发请求）。
    pub fn preview_phase(&mut self, phase: Phase) {
        self.tab = Tab::forced(phase, self.tab.id());
    }

    /// 是不是演示用的标签。
    #[must_use]
    pub const fn is_preview(&self) -> bool {
        self.preview
    }

    /// 状态机。
    #[must_use]
    pub const fn tab(&self) -> &Tab {
        &self.tab
    }

    /// 仿真器（只读）。
    #[must_use]
    pub const fn emu(&self) -> &Emu {
        &self.emu
    }

    /// 配色。
    #[must_use]
    pub const fn scheme(&self) -> &Scheme {
        &self.scheme
    }

    /// 现在的大小（列、行）。
    #[must_use]
    pub const fn size(&self) -> (u16, u16) {
        self.size
    }

    /// 分隔线（翻到 scrollback 顶上时画）。
    #[must_use]
    pub const fn skip(&self) -> Option<Skip> {
        self.skip
    }

    /// 输入法状态。
    #[must_use]
    pub const fn ime(&self) -> &Ime {
        &self.ime
    }

    /// 被控端的 shell（`Opened` 里给的）。
    #[must_use]
    pub fn shell(&self) -> &str {
        &self.shell
    }

    /// 标签上显示的标题：程序设的（OSC 0/2），没有时用 shell 的名字。
    #[must_use]
    pub fn title(&self) -> String {
        self.emu
            .title()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                self.shell
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            })
    }

    /// 诊断：被控端跳过的超长序列次数、丢掉的回复字节数。
    #[must_use]
    pub const fn diagnostics(&self) -> (u64, u64) {
        (self.jumps, self.dropped_replies)
    }

    /// 还有没解析完的字节（要接着重画）。
    #[must_use]
    pub fn busy(&self) -> bool {
        self.feed.pending()
    }

    /// 已经确认到的位置（测试和诊断用）。
    #[must_use]
    pub const fn acked(&self) -> Option<u64> {
        self.acked
    }

    /// 收到了还没解析的字节数。
    #[must_use]
    pub const fn backlog(&self) -> usize {
        self.feed.backlog()
    }

    /// 重连时的 `have`。
    #[must_use]
    pub const fn have(&self) -> Option<u64> {
        self.feed.have()
    }

    /// 仿真器的模式。
    #[must_use]
    pub fn mode(&self) -> TermMode {
        *self.emu.term().mode()
    }

    /// 换上一条会话流（窗口执行完请求后调用）。
    pub fn attach_io(&mut self, now: Instant, io: Io) {
        self.io = Some(io);
        self.acked = None;
        self.tab.started(now, Ok(()));
    }

    /// 请求失败（开不了流）。
    pub fn request_failed(&mut self, now: Instant, why: String) {
        self.tab.started(now, Err(why));
    }

    /// 定时调用：该发请求时返回（窗口去执行，结果用 [`TermView::attach_io`] 或
    /// [`TermView::request_failed`] 告诉这里）。
    pub fn poll(&mut self, now: Instant, link: Link) -> Option<Request> {
        self.tab.poll(now, link)
    }

    /// 收事件、在预算内解析。`clock` 是时钟（测试里换成假的）。返回这一帧有没有变化。
    pub fn pump(
        &mut self,
        now: Instant,
        budget: Duration,
        clock: &mut dyn FnMut() -> Instant,
    ) -> bool {
        let mut changed = false;
        while self.feed.wants_more() {
            let Some(io) = self.io.as_mut() else { break };
            let ev = match io.events.try_recv() {
                Ok(ev) => ev,
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    TermEvent::Closed("会话流结束".into())
                }
            };
            changed = true;
            self.on_event(now, ev);
        }
        let mut screens = Screens {
            emu: &mut self.emu,
            next: &mut self.next,
            skip: &mut self.skip,
            size: self.size,
            swapped: false,
            dropped: 0,
        };
        let parsed = self.feed.drain(budget, clock, &mut screens);
        let swapped = screens.swapped;
        self.dropped_replies = self.dropped_replies.saturating_add(screens.dropped);
        if swapped {
            self.full_damage = true;
        }
        // 确认真的解析到的位置：被控端按它算积压（每帧最多一次）
        if let (Some(io), Some(at)) = (&self.io, self.feed.parsed()) {
            if self.acked.is_none_or(|a| at > a) {
                io.wire.ack(at);
                self.acked = Some(at);
            }
        }
        if self.emu.sync_deadline().is_some_and(|d| now >= d) {
            self.emu.stop_sync();
            changed = true;
        }
        // scrollback 被清掉了（`CSI 3 J`、复位）：分隔线没有意义了
        let history = self.emu.term().grid().history_size();
        if history < self.last_history && !swapped {
            self.skip = None;
        }
        self.last_history = history;
        changed || parsed > 0
    }

    fn on_event(&mut self, now: Instant, ev: TermEvent) {
        match ev {
            TermEvent::Opened { id, shell } => {
                self.shell = shell;
                self.feed.start_at(0);
                self.tab.on_event(now, Event::Opened(id));
            }
            TermEvent::Snapshot {
                at,
                skipped_lines,
                bytes,
            } => {
                self.feed.snapshot(at, skipped_lines, bytes);
                self.tab.on_event(now, Event::Data);
            }
            TermEvent::Output { at, bytes } => {
                if let Accepted::Jumped(n) = self.feed.output(at, bytes) {
                    self.jumps += 1;
                    log::info!("终端：被控端跳过了 {n} 字节（超长的 OSC），从 {at} 接着显示");
                }
                self.tab.on_event(now, Event::Data);
            }
            TermEvent::Exit { code } => self.tab.on_event(now, Event::Exit(code)),
            TermEvent::Refused { code, reason } => self
                .tab
                .on_event(now, Event::Refused(super::tab::Refusal { code, reason })),
            TermEvent::Closed(why) => {
                self.io = None;
                self.tab.on_event(now, Event::Closed(why));
            }
        }
    }

    /// 窗口给出的大小（每帧调用）。变了以后防抖 100 毫秒再生效；还没有会话时马上生效。
    pub fn layout(&mut self, size: (u16, u16), cell: CellSize, now: Instant) {
        if size == self.size && cell == self.cell {
            self.wanted = None;
            return;
        }
        let since = match self.wanted {
            Some((s, c, t)) if s == size && c == cell => t,
            Some(_) | None => now,
        };
        self.wanted = Some((size, cell, since));
        if self.io.is_none() || now.duration_since(since) >= RESIZE_DEBOUNCE {
            self.apply_size(size, cell);
        }
    }

    /// 防抖期间要不要接着重画（到点了好生效）。
    #[must_use]
    pub const fn resize_pending(&self) -> bool {
        self.wanted.is_some()
    }

    fn apply_size(&mut self, size: (u16, u16), cell: CellSize) {
        self.wanted = None;
        let resized = size != self.size;
        self.size = size;
        self.cell = cell;
        if resized {
            self.emu.resize(size.0, size.1);
            if let Some((next, _)) = self.next.as_mut() {
                next.resize(size.0, size.1);
            }
            self.full_damage = true;
        }
        if let Some(io) = &self.io {
            io.wire.resize(size.0, size.1, cell);
        }
    }

    /// 新开、接回时带的大小和格子像素。
    #[must_use]
    pub const fn request_size(&self) -> ((u16, u16), CellSize) {
        (self.size, self.cell)
    }

    /// 界面换了深浅：换配色，告诉被控端（它用来回答程序的颜色查询）。
    pub fn set_scheme(&mut self, scheme: Scheme) {
        if scheme == self.scheme {
            return;
        }
        self.scheme = scheme;
        self.full_damage = true;
        if let Some(io) = &self.io {
            io.wire.set_theme(scheme.to_theme());
        }
    }

    /// 这一帧要重画的行（取完清掉）。
    pub fn take_damage(&mut self) -> Damage {
        let full = std::mem::take(&mut self.full_damage);
        let term = self.emu.term_mut();
        let damage = match term.damage() {
            TermDamage::Full => Damage::Full,
            TermDamage::Partial(lines) => Damage::Lines(lines.map(|l| l.line).collect()),
        };
        term.reset_damage();
        if full {
            Damage::Full
        } else {
            damage
        }
    }

    /// 发字节给 shell（在线时）。翻看 scrollback 时回到底部。返回发了没有。
    pub fn send(&mut self, bytes: &[u8]) -> bool {
        let Some(io) = self.io.as_ref().filter(|_| self.tab.can_type()) else {
            return false;
        };
        if bytes.is_empty() {
            return false;
        }
        io.wire.input(bytes);
        self.emu.term_mut().scroll_display(Scroll::Bottom);
        true
    }

    fn key_modes(&self) -> keys::Modes {
        let mode = self.mode();
        keys::Modes {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            kitty: mode.intersects(TermMode::KITTY_KEYBOARD_PROTOCOL),
            newline: mode.contains(TermMode::LINE_FEED_NEW_LINE),
            alt_is_meta: self.alt_is_meta,
        }
    }

    /// 测试用：指定 Alt 是不是 Meta（默认按本机系统）。
    pub fn set_alt_is_meta(&mut self, on: bool) {
        self.alt_is_meta = on;
    }

    /// 一次按键（按下）。已经退出的会话按回车开一个新的。返回这个键有没有被用掉。
    pub fn key(&mut self, key: eframe::egui::Key, m: eframe::egui::Modifiers) -> bool {
        self.swallow_text = false;
        if matches!(self.tab.phase(), Phase::Exited(_)) && key == eframe::egui::Key::Enter {
            self.restart(true);
            return true;
        }
        // 组字时方向键、退格、回车、Esc 交给输入法
        if self.ime.composing
            && matches!(
                key,
                eframe::egui::Key::Backspace
                    | eframe::egui::Key::ArrowUp
                    | eframe::egui::Key::ArrowDown
                    | eframe::egui::Key::ArrowLeft
                    | eframe::egui::Key::ArrowRight
                    | eframe::egui::Key::Enter
                    | eframe::egui::Key::Escape
            )
        {
            return false;
        }
        let Some(bytes) = keys::encode(key, m, self.key_modes()) else {
            return false;
        };
        self.swallow_text = true;
        self.send(&bytes)
    }

    /// 文字（键盘布局、Option 组合出来的字）。紧跟在发过字节的按键后面的，是同一次按键，丢掉。
    pub fn text(&mut self, text: &str) -> bool {
        if std::mem::take(&mut self.swallow_text) || self.ime.composing {
            return false;
        }
        self.send(text.as_bytes())
    }

    /// 这一帧的输入事件处理完了：同一次按键的按键和文字事件总在同一帧里，下一帧的文字不再丢。
    pub fn end_of_events(&mut self) {
        self.swallow_text = false;
    }

    /// 输入法：开始组字。
    pub fn ime_enabled(&mut self) {
        self.ime.composing = true;
    }

    /// 输入法：组字中的文字变了。
    pub fn ime_preedit(&mut self, text: &str) {
        self.ime.composing = true;
        text.clone_into(&mut self.ime.preedit);
    }

    /// 输入法：上屏。
    pub fn ime_commit(&mut self, text: &str) -> bool {
        self.ime = Ime::default();
        self.swallow_text = false;
        self.send(text.as_bytes())
    }

    /// 输入法：取消、关闭。
    pub fn ime_disabled(&mut self) {
        self.ime = Ime::default();
    }

    /// 粘贴（程序打开括号粘贴时包上括号）。
    pub fn paste(&mut self, text: &str) -> bool {
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        self.send(&keys::paste(text, bracketed))
    }

    /// 窗口得到、失去焦点（程序打开焦点上报时告诉它）。
    pub fn focus_changed(&mut self, gained: bool) -> bool {
        if self.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.send(&keys::focus(gained))
        } else {
            false
        }
    }

    /// 程序打开的鼠标模式。
    #[must_use]
    pub fn mouse_modes(&self) -> mouse::Modes {
        let mode = self.mode();
        mouse::Modes {
            click: mode.contains(TermMode::MOUSE_REPORT_CLICK),
            drag: mode.contains(TermMode::MOUSE_DRAG),
            motion: mode.contains(TermMode::MOUSE_MOTION),
            sgr: mode.contains(TermMode::SGR_MOUSE),
            utf8: mode.contains(TermMode::UTF8_MOUSE),
        }
    }

    /// 鼠标事件交给程序（程序要、并且没按 Shift 时）。返回有没有上报。
    pub fn mouse_report(
        &mut self,
        button: mouse::Button,
        action: mouse::Action,
        cell: (usize, usize),
        m: eframe::egui::Modifiers,
    ) -> bool {
        let modes = self.mouse_modes();
        if !modes.reporting() || m.shift {
            return false;
        }
        match action {
            mouse::Action::Press
                if !matches!(button, mouse::Button::WheelUp | mouse::Button::WheelDown) =>
            {
                self.held = Some(button);
            }
            mouse::Action::Release => self.held = None,
            mouse::Action::Motion => {
                if self.last_motion == Some(cell) {
                    return true;
                }
            }
            mouse::Action::Press => {}
        }
        self.last_motion = Some(cell);
        let button = if action == mouse::Action::Motion {
            self.held.unwrap_or(mouse::Button::None)
        } else {
            button
        };
        if let Some(bytes) = mouse::report(button, action, cell.0, cell.1, m, modes) {
            self.send(&bytes);
        }
        true
    }

    /// 屏幕上第 `row` 行（0 起，算上翻看的偏移）第 `col` 列 → 仿真器的坐标。
    fn point(&self, col: usize, row: usize) -> Point {
        let offset = self.emu.term().grid().display_offset();
        let line = i32::try_from(row).unwrap_or(i32::MAX) - i32::try_from(offset).unwrap_or(0);
        let cols = usize::from(self.size.0);
        Point::new(Line(line), Column(col.min(cols.saturating_sub(1))))
    }

    /// 鼠标按下开始选择（第几击决定按字、按词、按行；按着 Shift 时延长已有的选择）。
    pub fn select_press(&mut self, now: Instant, col: usize, row: usize, side: Side, extend: bool) {
        let count = self.clicks.press(now, (col, row));
        let point = self.point(col, row);
        let term = self.emu.term_mut();
        if extend {
            if let Some(sel) = term.selection.as_mut() {
                sel.update(point, side);
                self.selecting = true;
                return;
            }
        }
        let kind = match count {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        term.selection = Some(Selection::new(kind, point, side));
        self.selecting = true;
    }

    /// 拖动中。
    pub fn select_drag(&mut self, col: usize, row: usize, side: Side) {
        if !self.selecting {
            return;
        }
        let point = self.point(col, row);
        if let Some(sel) = self.emu.term_mut().selection.as_mut() {
            sel.update(point, side);
        }
    }

    /// 松开。没拖出东西的单击清掉选择。
    pub fn select_release(&mut self) {
        self.selecting = false;
        let term = self.emu.term_mut();
        if term.selection.as_ref().is_some_and(Selection::is_empty) {
            term.selection = None;
        }
    }

    /// 选中的文字。
    #[must_use]
    pub fn selection_text(&self) -> Option<String> {
        self.emu
            .term()
            .selection_to_string()
            .filter(|s| !s.is_empty())
    }

    /// 选择的种类（测试用）。
    #[must_use]
    pub fn selection_kind(&self) -> Option<SelectKind> {
        self.emu.term().selection.as_ref().map(|s| match s.ty {
            SelectionType::Semantic => SelectKind::Word,
            SelectionType::Lines => SelectKind::Line,
            SelectionType::Simple | SelectionType::Block => SelectKind::Simple,
        })
    }

    /// Find literal text in the local grid, including scrollback and wrapped lines.
    /// This deliberately bypasses mouse reporting and never writes to the remote PTY.
    pub fn find_output(&mut self, query: &str, backward: bool, from_selection: bool) -> bool {
        use peerdesk_term::alacritty_terminal::index::{Boundary, Direction};
        use peerdesk_term::alacritty_terminal::term::search::RegexSearch;
        if query.is_empty() {
            self.clear_selection();
            return false;
        }
        let mut literal = String::new();
        for c in query.chars() {
            if r"\.^$*+?()[]{}|".contains(c) {
                literal.push('\\');
            }
            literal.push(c);
        }
        let Ok(mut search) = RegexSearch::new(&literal) else {
            return false;
        };
        let term = self.emu.term_mut();
        let last = Point::new(term.bottommost_line(), term.last_column());
        let first = Point::new(term.topmost_line(), Column(0));
        let range = term
            .selection
            .take()
            .and_then(|sel| sel.to_range(term))
            .filter(|_| from_selection);
        let (origin, direction) = if backward {
            (
                range.map_or(last, |r| r.start.sub(term, Boundary::None, 1)),
                Direction::Left,
            )
        } else {
            (
                range.map_or(first, |r| r.end.add(term, Boundary::None, 1)),
                Direction::Right,
            )
        };
        let Some(found) = term.search_next(&mut search, origin, direction, direction, None) else {
            return false;
        };
        term.scroll_to_point(*found.start());
        let mut sel = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        sel.update(*found.end(), Side::Right);
        term.selection = Some(sel);
        true
    }

    /// 清掉选择。
    pub fn clear_selection(&mut self) {
        self.emu.term_mut().selection = None;
    }

    /// 滚轮滚了 `lines` 行（正数向上）。主屏翻 scrollback；备用屏上程序没要鼠标时转成方向键（1007）。
    pub fn scroll(&mut self, lines: i32, cell: (usize, usize), m: eframe::egui::Modifiers) {
        if lines == 0 {
            return;
        }
        let button = if lines > 0 {
            mouse::Button::WheelUp
        } else {
            mouse::Button::WheelDown
        };
        let mode = self.mode();
        if self.mouse_modes().reporting() && !m.shift {
            for _ in 0..lines.unsigned_abs().min(10) {
                self.mouse_report(button, mouse::Action::Press, cell, m);
            }
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let key = if lines > 0 {
                eframe::egui::Key::ArrowUp
            } else {
                eframe::egui::Key::ArrowDown
            };
            let mut bytes = Vec::new();
            let modes = self.key_modes();
            for _ in 0..lines.unsigned_abs().min(20) {
                bytes.extend(
                    keys::encode(key, eframe::egui::Modifiers::NONE, modes).unwrap_or_default(),
                );
            }
            self.send(&bytes);
        } else {
            self.emu.term_mut().scroll_display(Scroll::Delta(lines));
        }
    }

    /// 翻到哪里：（往上翻了几行，scrollback 一共几行）。
    #[must_use]
    pub fn scroll_position(&self) -> (usize, usize) {
        let grid = self.emu.term().grid();
        (grid.display_offset(), grid.history_size())
    }

    /// 分隔线要不要现在画（翻到了 scrollback 的最上面）。
    #[must_use]
    pub fn skip_visible(&self) -> Option<Skip> {
        let (offset, history) = self.scroll_position();
        self.skip.filter(|_| offset > 0 && offset == history)
    }

    /// 用户点了“重试”“重新接入”，或者在已退出的标签里按了回车（开一个新的，清空屏幕）。
    pub fn restart(&mut self, new_session: bool) {
        self.io = None;
        self.tab.restart(new_session);
        if new_session {
            self.emu = Emu::new(self.size.0, self.size.1, DEFAULT_HISTORY);
            self.feed = Feed::new();
            self.next = None;
            self.skip = None;
            self.full_damage = true;
            self.shell.clear();
        }
    }

    /// “结束会话”：让被控端杀掉 shell。返回发了没有（不在线时发不了）。
    pub fn end_session(&mut self) -> bool {
        match self.io.as_ref().filter(|_| self.tab.can_type()) {
            Some(io) => {
                io.wire.close();
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests;
