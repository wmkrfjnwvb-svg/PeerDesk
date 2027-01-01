//! 终端窗口（egui 接线）：上面一排标签，下面是当前标签的终端；打开时先列出对方的会话，有就让用户接回。
//!
//! 逻辑都在 [`super::terminal`]（状态机、输入编码、画法、连接），这里只排控件、把点击和请求转过去。
//! 和 `files_window.rs` 一样走远程会话（观看窗口）的连接，不计入覆盖率（要有窗口系统才能跑）。

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText, ViewportBuilder, ViewportId};
use peerdesk_net::Link;
use peerdesk_term::proto::SessionInfo;

use super::home::unix_now;
use super::i18n::Strings;
use super::state::ViewPhase;
use super::terminal::clip::{self, TermClipboard};
use super::terminal::colors::Scheme;
use super::terminal::connect::{Connector, ListFailure, Open, Repaint};
use super::terminal::render::{self, RowCache};
use super::terminal::tab::{Link as TabLink, Phase, Request, Tab};
use super::terminal::texts::{
    action_label, reattachable, session_label, session_meta, state_text, RemoteWatch, Severity,
    StateAction,
};
use super::terminal::view::{Io, TermView};
use super::theme::{
    empty_state, font, icon, notice, primary_button, quiet_icon, radius, secondary_button, size,
    space, text, ControlSize, Palette, Signal, Weight,
};
use super::{launch::Tool, session_nav};

/// 一个远程会话（观看窗口）：标题、连接、状态。
#[derive(Debug)]
pub struct Remote {
    /// 标题（设备码或地址）。
    pub title: String,
    /// 连接（对方支持时有）。
    pub link: Option<Arc<Link>>,
    /// 观看窗口的状态。
    pub phase: ViewPhase,
}

/// 当前标签内的本地输出查找，不会发送给对方。
#[derive(Default)]
struct FindOutput {
    query: String,
    missing: bool,
    focus: bool,
}

/// 一个标签。
struct Entry {
    find: Option<FindOutput>,
    view: TermView,
    cache: RowCache,
    pending: Option<Receiver<Result<Io, String>>>,
}

/// 列会话的进度。
enum Listing {
    /// 等远程会话连上。
    Waiting,
    /// 在列。
    Asking(Receiver<Result<Vec<SessionInfo>, ListFailure>>),
    /// 列出来了（已经去掉开着的）。
    Ready(Vec<SessionInfo>),
    /// 列不出来（被控端给的种类、原文）。
    Failed(ListFailure),
}

/// 打开窗口时的“接回还是新开”。
struct Picker {
    device: String,
    listing: Listing,
    since: Instant,
    /// 这台设备的远程会话现在的状态（等它连上时，进度和失败原因在这里说）。
    phase: Option<ViewPhase>,
}

/// 演示（截图）用的场景。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    /// 在线。
    Live,
    /// 重连中。
    Reconnecting,
    /// 被拒（没有打开终端权限）。
    Refused,
    /// 进程退出。
    Exited,
    /// 会话列表。
    Picker,
    /// 点了“终端”、不要画面的连接正在建立（进度在终端窗口里说，没有远程画面窗口）。
    Connecting,
    /// 同上，没连上：密码不对。
    WrongPassword,
}

impl Preview {
    /// 环境变量的值 → 场景。
    #[must_use]
    pub fn parse(v: &str) -> Option<Self> {
        match v {
            "live" => Some(Self::Live),
            "reconnecting" => Some(Self::Reconnecting),
            "refused" => Some(Self::Refused),
            "exited" => Some(Self::Exited),
            "picker" => Some(Self::Picker),
            "connecting" => Some(Self::Connecting),
            "wrong-password" => Some(Self::WrongPassword),
            _ => None,
        }
    }
}

/// 终端窗口。
pub struct TerminalWindow {
    /// 是否显示。
    pub open: bool,
    switch: Option<(String, &'static str)>,
    session_tools: bool,
    end_requested: Option<(String, u32)>,
    id: ViewportId,
    tabs: Vec<Entry>,
    active: usize,
    connector: Result<Connector, String>,
    picker: Option<Picker>,
    watch: HashMap<String, RemoteWatch>,
    focus_terminal: bool,
    /// 只控制字符画布。None 跟随桌面主题，标题和工具始终使用界面主题。
    canvas_dark: Option<bool>,
    /// 系统里没找到中日韩字体（终端里的生僻字会是方框）。
    no_cjk_font: bool,
    note: Option<(String, Instant)>,
    /// 截图用：不连网络，固定的会话列表。
    preview_list: Option<Vec<SessionInfo>>,
    /// 截图用：固定的远程会话状态（连接中、没连上）。
    preview_phase: Option<ViewPhase>,
    s: &'static Strings,
}

impl std::fmt::Debug for TerminalWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalWindow")
            .field("open", &self.open)
            .field("tabs", &self.tabs.len())
            .finish_non_exhaustive()
    }
}

fn link_key(link: &Arc<Link>) -> usize {
    Arc::as_ptr(link) as usize
}

fn terminal_shortcut(key: char) -> String {
    if cfg!(target_os = "macos") {
        format!("Cmd+{key}")
    } else {
        format!("Ctrl+Shift+{key}")
    }
}

/// 先给接回按钮留出宽度，长会话名和时间说明按剩余空间截短。
fn session_row(ui: &mut egui::Ui, p: &Palette, s: &Strings, info: &SessionInfo, now: u64) -> bool {
    let name = session_label(info, s);
    let meta = session_meta(info, now, s);
    let mut picked = false;
    let row = ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), space::S48),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let ink = if info.exited { p.muted } else { p.accent.text };
            let (tile, _) = ui
                .allocate_exact_size(egui::Vec2::splat(size::CONTROL_SMALL), egui::Sense::hover());
            ui.painter().rect_filled(
                tile,
                radius::CONTROL,
                if info.exited {
                    p.row_hover
                } else {
                    p.accent.soft
                },
            );
            ui.painter().text(
                tile.center(),
                egui::Align2::CENTER_CENTER,
                icon::TERMINAL_WINDOW,
                super::theme::font_id(font::ICON, Weight::Regular),
                ink,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let button =
                    secondary_button(ui, p, s.term_pick_reattach, ControlSize::Small, true);
                if button.has_focus() {
                    button.scroll_to_me(None);
                }
                picked = button.clicked();
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = space::S2;
                    ui.add(egui::Label::new(text(&name, font::BODY, Weight::Semibold)).truncate())
                        .on_hover_text(name);
                    ui.add(
                        egui::Label::new(RichText::new(&meta).size(font::SMALL).color(p.muted))
                            .truncate(),
                    )
                    .on_hover_text(meta);
                });
            });
        },
    );
    let bounds = row.response.rect;
    ui.painter().hline(
        (bounds.left() + space::S36)..=bounds.right(),
        bounds.bottom() - 0.5,
        egui::Stroke::new(size::LINE, p.line_soft),
    );
    picked
}

impl TerminalWindow {
    /// 创建（不打开）。`no_cjk_font` 是字体装好后的结果。
    #[must_use]
    pub fn new(s: &'static Strings, repaint: Repaint, no_cjk_font: bool) -> Self {
        Self {
            open: false,
            switch: None,
            session_tools: false,
            end_requested: None,
            id: ViewportId::from_hash_of("peerdesk-terminal"),
            tabs: Vec::new(),
            active: 0,
            connector: Connector::new(repaint).map_err(|e| e.to_string()),
            picker: None,
            watch: HashMap::new(),
            focus_terminal: false,
            canvas_dark: Some(true),
            no_cjk_font,
            note: None,
            preview_list: None,
            preview_phase: None,
            s,
        }
    }

    /// 终端窗口的视口编号（设备行点“已打开”的终端时把它切到前台）。
    #[must_use]
    pub const fn viewport_id(&self) -> ViewportId {
        self.id
    }

    /// 界面换了语言。
    pub fn set_strings(&mut self, s: &'static Strings) {
        self.s = s;
    }

    pub(super) fn take_switch(&mut self) -> Option<(String, &'static str)> {
        self.switch.take()
    }

    /// Focus the requested device in this shared viewport before accepting input.
    pub(super) fn focus_for(&mut self, title: &str) {
        self.session_tools = false;
        if self
            .picker
            .as_ref()
            .is_some_and(|picker| picker.device == title)
        {
            return;
        }
        if let Some(index) = self.tabs.iter().position(|e| e.view.device == title) {
            if self
                .tabs
                .get(self.active)
                .is_none_or(|e| e.view.device != title)
            {
                self.active = index;
            }
            self.picker = None;
            self.focus_terminal = true;
        }
    }

    /// 打开这台设备的终端：先列出它上面的会话，有就让用户选接回哪个，没有就新开一个。
    pub fn open_for(&mut self, device: &str) {
        self.session_tools = false;
        self.open = true;
        self.picker = Some(Picker {
            device: device.to_owned(),
            listing: Listing::Waiting,
            since: Instant::now(),
            phase: None,
        });
    }

    /// 窗口里现在用着的设备（标签上的、正在选接回哪个的）；窗口没开时为空。
    /// 只开了终端的会话据此判断窗口还要不要它（见 `launch::idle`）。
    #[must_use]
    pub fn devices(&self) -> Vec<String> {
        if !self.open {
            return Vec::new();
        }
        let mut list: Vec<String> = self.tabs.iter().map(|e| e.view.device.clone()).collect();
        list.extend(self.picker.as_ref().map(|p| p.device.clone()));
        list
    }

    /// 截图用：一个标签，喂录下来的字节，状态定在 `scenario`。
    pub fn preview(&mut self, scenario: Preview, bytes: &[u8], dark: bool) {
        self.open = true;
        if matches!(scenario, Preview::Connecting | Preview::WrongPassword) {
            self.preview_phase = Some(match scenario {
                Preview::WrongPassword => ViewPhase::Ended {
                    // 预览沿用真实认证失败的本地化原因、处理建议和可复制详情。
                    status: super::state::Status::failed(
                        peerdesk_net::reason::Failure {
                            reason: peerdesk_net::reason::Reason::WrongPassword,
                            details: "wrong_password".into(),
                        },
                        self.s,
                    ),
                    summary: None,
                    route: None,
                    notice: None,
                },
                Preview::Live
                | Preview::Reconnecting
                | Preview::Refused
                | Preview::Exited
                | Preview::Picker
                | Preview::Connecting => ViewPhase::Connecting,
            });
            self.picker = Some(Picker {
                device: "PeerDesk — 731 054 268".into(),
                listing: Listing::Waiting,
                since: Instant::now()
                    .checked_sub(Duration::from_secs(2))
                    .unwrap_or_else(Instant::now),
                phase: None,
            });
            return;
        }
        let scheme = *Scheme::for_dark(dark);
        let tab = match scenario {
            Preview::Live | Preview::Picker => Tab::attach(1),
            Preview::Connecting | Preview::WrongPassword => Tab::open(),
            Preview::Reconnecting => Tab::attach(1),
            Preview::Refused => Tab::open(),
            Preview::Exited => Tab::attach(1),
        };
        let mut view = TermView::preview("PeerDesk — 731 054 268", 100, 30, bytes, tab, scheme);
        view.preview_phase(match scenario {
            Preview::Live | Preview::Picker | Preview::Connecting | Preview::WrongPassword => {
                Phase::Live
            }
            Preview::Reconnecting => Phase::Reconnecting {
                attempt: 2,
                waiting_link: false,
                why: "连接超时".into(),
            },
            Preview::Refused => Phase::Refused(super::terminal::tab::Refusal {
                code: peerdesk_term::proto::RefuseCode::NoPermission,
                reason: peerdesk_net::term::NOT_ALLOWED.into(),
            }),
            Preview::Exited => Phase::Exited(0),
        });
        self.tabs.push(Entry {
            find: None,
            view,
            cache: RowCache::default(),
            pending: None,
        });
        self.focus_terminal = true;
        if scenario == Preview::Picker {
            let now_ms = unix_now() * 1000;
            self.preview_list = Some(vec![
                SessionInfo {
                    id: 2,
                    title: "claude".into(),
                    started_ms: now_ms - 3 * 3600 * 1000,
                    last_output_ms: now_ms - 2 * 60 * 1000,
                    exited: false,
                },
                SessionInfo {
                    id: 3,
                    title: "npm run dev".into(),
                    started_ms: now_ms - 26 * 3600 * 1000,
                    last_output_ms: now_ms - 3600 * 1000,
                    exited: false,
                },
                SessionInfo {
                    id: 4,
                    title: String::new(),
                    started_ms: now_ms - 5 * 3600 * 1000,
                    last_output_ms: now_ms - 4 * 3600 * 1000,
                    exited: true,
                },
            ]);
            self.picker = Some(Picker {
                device: "127.0.0.1:4433".into(),
                listing: Listing::Waiting,
                since: Instant::now(),
                phase: None,
            });
        }
    }

    fn remote_link(&mut self, device: &str, remotes: &[Remote], now: Instant) -> TabLink {
        let watch = self.watch.entry(device.to_owned()).or_default();
        match remotes.iter().find(|r| r.title == device) {
            Some(r) => watch.link(&r.phase, r.link.as_ref().map(link_key), now),
            None => TabLink::Gone(None),
        }
    }

    fn open_ids(&self, device: &str) -> Vec<u32> {
        self.tabs
            .iter()
            .filter(|e| e.view.device == device)
            .filter_map(|e| e.view.tab().id())
            .collect()
    }

    fn add_tab(&mut self, device: &str, tab: Tab, dark: bool) {
        self.tabs.push(Entry {
            find: None,
            view: TermView::new(device, tab, *Scheme::for_dark(dark)),
            cache: RowCache::default(),
            pending: None,
        });
        self.active = self.tabs.len() - 1;
        self.focus_terminal = true;
    }

    /// 列会话的进度。
    fn step_picker(&mut self, remotes: &[Remote], dark: bool) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        if let Some(list) = &self.preview_list {
            picker.listing = Listing::Ready(list.clone());
            return;
        }
        let device = picker.device.clone();
        if let Some(phase) = &self.preview_phase {
            picker.phase = Some(phase.clone());
            return;
        }
        picker.phase = remotes
            .iter()
            .find(|r| r.title == device)
            .map(|r| r.phase.clone());
        match &picker.listing {
            Listing::Waiting => {
                let link = remotes
                    .iter()
                    .find(|r| r.title == device)
                    .and_then(|r| r.link.clone());
                if let (Some(link), Ok(c)) = (link, &self.connector) {
                    picker.listing = Listing::Asking(c.list(link));
                }
            }
            Listing::Asking(rx) => match rx.try_recv() {
                Ok(Ok(list)) => {
                    let open = self.open_ids(&device);
                    let choices = reattachable(&list, &open);
                    let has_tab = self.tabs.iter().any(|e| e.view.device == device);
                    if choices.is_empty() {
                        // 没有可以接回的：有这台设备的标签就切过去，没有就新开一个
                        if let Some(i) = self.tabs.iter().position(|e| e.view.device == device) {
                            self.active = i;
                        } else if !has_tab {
                            self.add_tab(&device, Tab::open(), dark);
                        }
                        self.picker = None;
                    } else if let Some(p) = self.picker.as_mut() {
                        p.listing = Listing::Ready(choices);
                    }
                }
                Ok(Err(why)) => picker.listing = Listing::Failed(why),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    picker.listing = Listing::Failed(ListFailure {
                        code: None,
                        details: self.s.term_thread_gone.into(),
                    });
                }
            },
            Listing::Ready(_) | Listing::Failed(_) => {}
        }
    }

    /// 每个标签：收请求的结果、按状态机发请求。后台的标签也接着收、解析（每帧 1 毫秒），
    /// 不然后台标签里跑着的构建会让被控端以为这边跟不上、跳过输出。
    fn step_tabs(&mut self, remotes: &[Remote], now: Instant, dark: bool) {
        let scheme = *Scheme::for_dark(dark);
        let active = self.active;
        for (i, e) in self.tabs.iter_mut().enumerate() {
            if i != active || self.picker.is_some() || !e.view.tab().can_type() {
                e.cache.next_key = egui::Modifiers::NONE;
            }
            if i != active {
                let mut clock = Instant::now;
                e.view.pump(now, Duration::from_millis(1), &mut clock);
            }
        }
        for i in 0..self.tabs.len() {
            let device = self
                .tabs
                .get(i)
                .map(|e| e.view.device.clone())
                .unwrap_or_default();
            if self.preview_list.is_some() || self.tabs.get(i).is_some_and(|e| e.view.is_preview())
            {
                continue;
            }
            let link_state = self.remote_link(&device, remotes, now);
            let link = remotes
                .iter()
                .find(|r| r.title == device)
                .and_then(|r| r.link.clone());
            let connector = self.connector.as_ref().ok();
            let Some(entry) = self.tabs.get_mut(i) else {
                continue;
            };
            entry.view.set_scheme(scheme);
            if let Some(rx) = &entry.pending {
                match rx.try_recv() {
                    Ok(Ok(io)) => {
                        entry.view.attach_io(now, io);
                        entry.pending = None;
                    }
                    Ok(Err(why)) => {
                        entry.view.request_failed(now, why);
                        entry.pending = None;
                    }
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => {
                        entry
                            .view
                            .request_failed(now, self.s.term_thread_gone.into());
                        entry.pending = None;
                    }
                }
            }
            // 第一次排版之前不发请求：新开、接回要带上窗口真正的大小
            let laid_out = entry.view.request_size().1 != peerdesk_term::proto::CellSize::default();
            if !laid_out {
                continue;
            }
            if let Some(req) = entry.view.poll(now, link_state) {
                let ((cols, rows), cell) = entry.view.request_size();
                let open = Open {
                    size: (cols, rows),
                    cell,
                    theme: scheme.to_theme(),
                    attach: match req {
                        Request::Open => None,
                        Request::Attach(id) => Some((id, entry.view.have())),
                    },
                };
                match (link, connector) {
                    (Some(link), Some(c)) => entry.pending = Some(c.open(link, open)),
                    (None, _) => entry.view.request_failed(now, self.s.term_link_gone.into()),
                    (_, None) => entry
                        .view
                        .request_failed(now, self.s.term_thread_fail.into()),
                }
            }
        }
    }

    /// 显示窗口。`remotes` 是当前的远程会话。
    pub fn show(&mut self, ctx: &egui::Context, remotes: &[Remote]) {
        if !self.open {
            return;
        }
        let now = Instant::now();
        let dark = self
            .canvas_dark
            .unwrap_or_else(|| ctx.style().visuals.dark_mode);
        self.step_picker(remotes, dark);
        self.step_tabs(remotes, now, dark);
        let busy = self.picker.is_some()
            || self.tabs.iter().any(|e| {
                e.pending.is_some()
                    || !matches!(
                        e.view.tab().phase(),
                        Phase::Live | Phase::Exited(_) | Phase::Refused(_) | Phase::Disconnected(_)
                    )
            });
        let builder = ViewportBuilder::default()
            .with_title(self.s.term_window_title)
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([480.0, 300.0]);
        ctx.show_viewport_immediate(self.id, builder, |ctx, _| {
            if ctx.input(|i| i.viewport().close_requested()) {
                self.end_requested = None;
                // 关窗口：所有标签脱离，会话留在对方电脑上，下次打开可以接回
                self.open = false;
                self.tabs.clear();
                self.picker = None;
            }
            self.ui(ctx, now);
        });
        if busy {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context, dark: bool) {
        // macOS：Cmd+T / Cmd+W；其他系统 Ctrl+Shift+T / Ctrl+Shift+W（Ctrl+T、Ctrl+W 要留给 shell）
        let mods = if cfg!(target_os = "macos") {
            egui::Modifiers::MAC_CMD
        } else {
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT
        };
        let new_tab = ctx.input_mut(|i| i.consume_key(mods, egui::Key::T));
        let close_tab = ctx.input_mut(|i| i.consume_key(mods, egui::Key::W));
        if ctx.input_mut(|i| i.consume_key(mods, egui::Key::F)) {
            self.toggle_find();
        }
        if new_tab {
            if let Some(device) = self.current_device() {
                self.add_tab(&device, Tab::open(), dark);
            }
        }
        if close_tab && self.active < self.tabs.len() {
            self.detach(self.active);
        }
    }

    /// Closing a background tab must never redirect keyboard input to another host.
    fn detach(&mut self, index: usize) {
        self.tabs.remove(index);
        if index < self.active {
            self.active -= 1;
        } else if index == self.active {
            self.active = self.active.min(self.tabs.len().saturating_sub(1));
            self.focus_terminal = !self.tabs.is_empty();
        }
    }

    fn current_device(&self) -> Option<String> {
        self.tabs
            .get(self.active)
            .map(|e| e.view.device.clone())
            .or_else(|| self.picker.as_ref().map(|p| p.device.clone()))
    }

    fn ui(&mut self, ctx: &egui::Context, now: Instant) {
        let p = Palette::of(ctx);
        let s = self.s;
        let dark = self
            .canvas_dark
            .unwrap_or_else(|| ctx.style().visuals.dark_mode);
        // Confirmation belongs to the shell captured by request_end. Keep
        // local shortcuts and terminal keystrokes out of the dismissal frame.
        let confirming = self.end_requested.is_some();
        if confirming {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
                self.end_requested = None;
                self.focus_terminal = true;
            }
        } else if self.picker.is_none() {
            self.shortcuts(ctx, dark);
        }
        if self.picker.is_none() && !self.tabs.is_empty() {
            if let Some(target) = session_nav::rail(ctx, &p, s, Tool::Terminal, !confirming) {
                self.switch = self.current_device().map(|device| (device, target));
                self.session_tools = false;
            }
        }
        if !self.tabs.is_empty() {
            egui::TopBottomPanel::top("term-tabs")
                .exact_height(if ctx.screen_rect().height() >= 480. {
                    64.
                } else {
                    48.
                })
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(12, 8)),
                )
                .show(ctx, |ui| self.tab_bar(ui, &p, dark));
        }
        let blocked = confirming || self.end_requested.is_some();
        let live = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.view.tab().can_type());
        if self.picker.is_none() && live && ctx.screen_rect().height() >= 290. {
            egui::TopBottomPanel::bottom("term-keys")
                .exact_height(if ctx.screen_rect().height() >= 480. {
                    59.
                } else {
                    50.
                })
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(
                            if ctx.available_rect().width() > 690. {
                                22
                            } else {
                                12
                            },
                            6,
                        )),
                )
                .show(ctx, |ui| {
                    if blocked {
                        ui.disable();
                    }
                    self.key_strip(ui, &p);
                });
        }
        if self.picker.is_none()
            && !blocked
            && self.tabs.get(self.active).is_some_and(|t| t.find.is_some())
        {
            egui::TopBottomPanel::top("term-find")
                .exact_height(52.)
                .show_separator_line(false)
                .frame(
                    egui::Frame::new()
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(14, 6)),
                )
                .show(ctx, |ui| self.find_bar(ui, &p));
        }
        if self.no_cjk_font
            || self
                .tabs
                .get(self.active)
                .is_some_and(|e| e.cache.missing_glyphs > 0)
        {
            egui::TopBottomPanel::bottom("term-fonts").show(ctx, |ui| {
                let missing = self
                    .tabs
                    .get(self.active)
                    .map_or(0, |e| e.cache.missing_glyphs);
                let cause = if self.no_cjk_font {
                    s.term_no_cjk_font.to_owned()
                } else {
                    s.term_missing_glyphs.replace("{n}", &missing.to_string())
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("{}  {cause}", icon::WARNING)).color(p.relay.text),
                    );
                    ui.label(RichText::new(s.term_font_fix).color(p.muted));
                });
            });
        }
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new().fill(if self.picker.is_some() || self.tabs.is_empty() {
                    p.surface
                } else {
                    Scheme::for_dark(dark).bg
                }),
            )
            .show(ctx, |ui| {
                if self.picker.is_some() {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.picker_ui(ui, &p, dark);
                        });
                } else if self.tabs.is_empty() {
                    ui.add_space(((ui.available_height() - 160.) / 2.).max(0.));
                    empty_state(ui, &p, icon::TERMINAL_WINDOW, s.term_no_tabs);
                    ui.vertical_centered(|ui| {
                        if secondary_button(ui, &p, s.close, ControlSize::Medium, true).clicked() {
                            self.open = false;
                        }
                    });
                } else {
                    if blocked {
                        ui.disable();
                    }
                    self.terminal_ui(ui, &p, now);
                }
            });
        // 反馈独立于可滚动的标签，长错误不会挤掉右上角菜单。
        if let Some((note, at)) = &self.note {
            if let Some(left) = Duration::from_secs(3).checked_sub(at.elapsed()) {
                egui::Area::new(egui::Id::new("terminal-note"))
                    .anchor(
                        egui::Align2::RIGHT_BOTTOM,
                        egui::vec2(-space::S12, -space::S12),
                    )
                    .interactable(false)
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        ui.set_max_width(
                            (ctx.screen_rect().width() - space::S36).clamp(120., 400.),
                        );
                        egui::Frame::popup(ui.style())
                            .fill(p.surface)
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        text(note, font::SMALL, Weight::Medium).color(p.ink),
                                    )
                                    .wrap(),
                                );
                            });
                    });
                ctx.request_repaint_after(left);
            } else {
                self.note = None;
            }
        }
    }

    fn toggle_find(&mut self) {
        let Some(entry) = self.tabs.get_mut(self.active) else {
            return;
        };
        if entry.find.take().is_some() {
            entry.view.clear_selection();
            self.focus_terminal = true;
        } else {
            entry.find = Some(FindOutput {
                focus: true,
                ..Default::default()
            });
            self.focus_terminal = false;
        }
    }

    fn find_bar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(entry) = self.tabs.get_mut(self.active) else {
            return;
        };
        let Some(find) = entry.find.as_mut() else {
            return;
        };
        let zh = self.s.lang == super::i18n::Lang::Zh;
        let close = ui
            .horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                ui.add_space((ui.available_width() - 596.).max(0.));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut find.query)
                        .desired_width((ui.available_width() - 194.).max(100.))
                        .hint_text(if zh {
                            "查找终端输出"
                        } else {
                            "Find in output"
                        })
                        .char_limit(256)
                        .margin(egui::Margin::symmetric(10, 7)),
                );
                if std::mem::take(&mut find.focus) {
                    field.request_focus();
                }
                let (esc, enter, shift) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::Escape),
                        i.key_pressed(egui::Key::Enter),
                        i.modifiers.shift,
                    )
                });
                if find.missing {
                    ui.label(
                        RichText::new(if zh { "未找到" } else { "No match" })
                            .size(font::SMALL)
                            .color(p.muted),
                    );
                }
                let prev = quiet_icon(
                    ui,
                    p,
                    icon::CARET_UP,
                    if zh { "上一个" } else { "Previous" },
                )
                .clicked();
                let next = quiet_icon(ui, p, icon::CARET_DOWN, if zh { "下一个" } else { "Next" })
                    .clicked();
                let step = prev || next || (enter && field.lost_focus());
                if field.changed() || step {
                    let hit = entry.view.find_output(
                        &find.query,
                        if step { prev || (enter && shift) } else { true },
                        step,
                    );
                    find.missing = !find.query.is_empty() && !hit;
                    field.request_focus();
                }
                // Esc dismisses the local search without also reaching the remote app.
                let dismiss = esc && (field.has_focus() || field.lost_focus());
                if dismiss {
                    ui.input_mut(|i| {
                        i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                    });
                }
                quiet_icon(ui, p, icon::X, self.s.close).clicked() || dismiss
            })
            .inner;
        if close {
            self.toggle_find();
        }
    }

    fn font_controls(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let points = tab.cache.points.unwrap_or(render::FONT_SIZE);
        let mut keys = [("−", -1.), ("", 0.), ("+", 1.)];
        if ui.layout().main_dir() == egui::Direction::RightToLeft {
            keys.reverse();
        }
        for (label, step) in keys {
            let next = if step == 0. {
                render::FONT_SIZE
            } else {
                points + step
            };
            let content = if step == 0. {
                format!("{points} px")
            } else {
                label.to_owned()
            };
            let response = ui.add_enabled(
                (10.0..=26.0).contains(&next),
                egui::Button::new(
                    RichText::new(content)
                        .size(if step == 0. { font::BODY } else { font::ICON })
                        .color(if step == 0. { p.ink } else { p.muted }),
                )
                .frame_when_inactive(false)
                .min_size(egui::vec2(
                    if step == 0. { 54. } else { 32. },
                    size::CONTROL_SMALL,
                )),
            );
            if response
                .on_hover_text(format!("{points} px → {next} px"))
                .clicked()
            {
                tab.cache.points = Some(next);
                self.focus_terminal = true;
            }
        }
    }

    fn key_strip(&mut self, ui: &mut egui::Ui, p: &Palette) {
        use egui::Key;
        let Some(entry) = self.tabs.get_mut(self.active) else {
            return;
        };
        if !entry.view.tab().can_type() {
            entry.cache.next_key = egui::Modifiers::NONE;
            ui.disable();
        }
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.spacing_mut().button_padding.x = space::S4;
            let width = ui.available_width();
            let wide = width >= 710.;
            let w = if wide {
                42.
            } else {
                ((width - 108.) / 8.).clamp(30., 46.)
            };
            for (label, key) in [
                ("Esc", Some(Key::Escape)),
                ("Tab", Some(Key::Tab)),
                ("Ctrl", None),
                ("Alt", None),
                ("←", Some(Key::ArrowLeft)),
                ("↑", Some(Key::ArrowUp)),
                ("↓", Some(Key::ArrowDown)),
                ("→", Some(Key::ArrowRight)),
                ("Home", Some(Key::Home)),
                ("End", Some(Key::End)),
                ("^C", Some(Key::C)),
                ("^L", Some(Key::L)),
                ("Enter", Some(Key::Enter)),
            ] {
                if !wide && matches!(label, "Home" | "End" | "^C" | "^L") {
                    continue;
                }
                let latch = &mut entry.cache.next_key;
                let on = (label == "Ctrl" && latch.ctrl) || (label == "Alt" && latch.alt);
                let button =
                    egui::Button::new(RichText::new(label).size(font::SMALL).color(if on {
                        p.accent.text
                    } else {
                        p.ink
                    }))
                    .fill(if on { p.accent.soft } else { p.surface })
                    .stroke(egui::Stroke::new(
                        1.0_f32,
                        if on { p.accent.solid } else { p.line_strong },
                    ))
                    .corner_radius(radius::CONTROL);
                let bw = match label {
                    "Enter" => 60.,
                    "Home" => 56.,
                    _ => w,
                };
                let r = ui.add_sized([bw, 36.], button);
                if r.hovered() || r.has_focus() {
                    ui.painter().rect_stroke(
                        r.rect,
                        radius::CONTROL,
                        egui::Stroke::new(1.0_f32, p.accent.solid),
                        egui::StrokeKind::Inside,
                    );
                }
                if r.clicked() {
                    match key {
                        Some(k) => {
                            let mut mods = std::mem::take(latch);
                            if label.starts_with('^') {
                                mods = egui::Modifiers::CTRL;
                            }
                            entry.view.key(k, mods);
                        }
                        None if label == "Ctrl" => latch.ctrl = !latch.ctrl,
                        None => latch.alt = !latch.alt,
                    }
                    self.focus_terminal = true;
                }
            }
            if width > 830. {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (cols, rows) = entry.view.size();
                    let shell = entry
                        .view
                        .shell()
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or_default();
                    let shown = super::theme::middle_ellipsis(
                        ui,
                        shell,
                        (ui.available_width() - 148.).max(0.),
                        super::theme::font_id(font::SMALL, Weight::Regular),
                    );
                    ui.label(
                        text(
                            format!("{cols} × {rows}      UTF-8      {shown}"),
                            font::SMALL,
                            Weight::Regular,
                        )
                        .color(p.muted),
                    );
                });
            }
        });
    }

    fn request_end(&mut self) {
        self.end_requested = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.view.tab().id().map(|id| (tab.view.device.clone(), id)));
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui, p: &Palette, dark: bool) {
        let s = self.s;
        ui.horizontal_centered(|ui| {
            let divider = |ui: &mut egui::Ui| {
                let (line, _) = ui.allocate_exact_size(egui::vec2(12., 19.), egui::Sense::hover());
                ui.painter().vline(
                    line.center().x,
                    line.y_range(),
                    egui::Stroke::new(1.0_f32, p.line_strong),
                );
            };
            ui.spacing_mut().item_spacing.x = 4.;
            if let Some((device, id)) = self.end_requested.take() {
                let same_shell = self.picker.is_none()
                    && self.tabs.get(self.active).is_some_and(|tab| {
                        tab.view.device == device
                            && tab.view.tab().id() == Some(id)
                            && tab.view.tab().can_type()
                    });
                if same_shell {
                    let cancel =
                        secondary_button(ui, p, s.cancel, ControlSize::Small, true).clicked();
                    let end =
                        super::theme::danger_button(ui, p, s.term_end_session, ControlSize::Small)
                            .on_hover_text(s.term_end_hint)
                            .clicked();
                    ui.add(egui::Label::new(format!("{device} · Shell {id}")).truncate())
                        .on_hover_text(s.term_end_hint);
                    if end {
                        if self
                            .tabs
                            .get_mut(self.active)
                            .is_some_and(|tab| tab.view.end_session())
                        {
                            self.detach(self.active);
                        }
                    } else if cancel {
                        self.focus_terminal = true;
                    } else {
                        self.end_requested = Some((device, id));
                    }
                    return;
                }
            }
            if self.picker.is_none() {
                let wide = session_nav::has_rail(ui.ctx());
                if wide && !self.session_tools {
                    if let Some(device) = self.current_device() {
                        let target = device.trim_start_matches("PeerDesk — ");
                        let font = super::theme::font_id(font::BODY, Weight::Semibold);
                        let label = super::theme::middle_ellipsis(ui, target, 205., font);
                        if ui
                            .add(
                                egui::Button::new(
                                    text(label, font::BODY, Weight::Semibold).color(p.ink),
                                )
                                .frame_when_inactive(false),
                            )
                            .on_hover_text(&device)
                            .clicked()
                        {
                            self.session_tools = true;
                        }
                    }
                }
                let glyph = if self.session_tools {
                    icon::CARET_LEFT
                } else if wide {
                    icon::CARET_DOWN
                } else {
                    icon::TERMINAL_WINDOW
                };
                if quiet_icon(ui, p, glyph, s.term_more).clicked() {
                    self.session_tools = !self.session_tools;
                }
                divider(ui);
                if self.session_tools {
                    if let Some(device) = self.current_device() {
                        for (target, glyph, hint) in [
                            ("desktop", icon::DESKTOP, s.remote_control),
                            ("files", icon::FOLDER, s.row_files),
                        ] {
                            if quiet_icon(ui, p, glyph, hint).clicked() {
                                self.switch = Some((device.clone(), target));
                                self.session_tools = false;
                            }
                        }
                    }
                    if quiet_icon(ui, p, icon::X, s.term_close_tab).clicked() {
                        self.session_tools = false;
                        self.detach(self.active);
                    }
                    if self.tabs.is_empty() {
                        return;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let live = self
                            .tabs
                            .get(self.active)
                            .is_some_and(|e| e.view.tab().can_type());
                        if ui
                            .add_enabled(
                                live,
                                egui::Button::new(
                                    RichText::new(icon::PHONE_DISCONNECT)
                                        .size(font::ICON)
                                        .color(p.problem.text),
                                )
                                .frame_when_inactive(false),
                            )
                            .on_hover_text(s.term_end_hint)
                            .clicked()
                        {
                            self.session_tools = false;
                            self.request_end();
                        }
                    });
                    return;
                }
            }
            if self.picker.is_none() && !session_nav::has_rail(ui.ctx()) {
                if let Some(device) = self.current_device() {
                    if let Some(target) = session_nav::shortcuts(ui, p, s, Tool::Terminal, true) {
                        self.switch = Some((device, target));
                    }
                }
            }
            let show_size = ui.available_width() >= 532.;
            let show_actions = ui.available_width() >= 365.;
            let reserved = (ControlSize::Small.height() + ui.spacing().item_spacing.x)
                * if show_actions { 4. } else { 2. }
                + if show_size { 136. } else { 0. };
            let available = (ui.available_width() - reserved).max(0.);
            ui.spacing_mut().scroll = egui::style::ScrollStyle {
                floating_allocated_width: 0.,
                floating_width: space::S2,
                bar_width: space::S4,
                ..egui::style::ScrollStyle::thin()
            };
            egui::ScrollArea::horizontal()
                .id_salt("terminal-tabs")
                .max_width(available)
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| self.tabs_ui(ui, p, available));
                });
            if self.picker.is_some() {
                return;
            }
            if let Some(device) = self.current_device() {
                let hint = format!("{}  {}", s.term_new_tab, terminal_shortcut('T'));
                if quiet_icon(ui, p, icon::PLUS, &hint).clicked() {
                    self.add_tab(&device, Tab::open(), dark);
                }
            }
            if self.tabs.is_empty() {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let more = quiet_icon(ui, p, icon::DOTS_THREE, s.term_more);
                if show_actions {
                    let zh = s.lang == super::i18n::Lang::Zh;
                    // Ask the shell itself to navigate history. Never record typed text,
                    // which would also capture passwords and interactive application input.
                    let enabled = self
                        .tabs
                        .get(self.active)
                        .is_some_and(|e| e.view.tab().can_type());
                    let history = ui
                        .add_enabled_ui(enabled, |ui| {
                            quiet_icon(
                                ui,
                                p,
                                icon::CLOCK_COUNTER_CLOCKWISE,
                                if zh {
                                    "命令历史"
                                } else {
                                    "Command history"
                                },
                            )
                        })
                        .inner;
                    egui::Popup::menu(&history).show(|ui| {
                        ui.set_min_width(190.);
                        for (title, binding, key, mods) in [
                            (
                                if zh {
                                    "上一条命令"
                                } else {
                                    "Previous command"
                                },
                                "↑",
                                egui::Key::ArrowUp,
                                egui::Modifiers::NONE,
                            ),
                            (
                                if zh {
                                    "下一条命令"
                                } else {
                                    "Next command"
                                },
                                "↓",
                                egui::Key::ArrowDown,
                                egui::Modifiers::NONE,
                            ),
                            (
                                if zh {
                                    "搜索 Shell 历史"
                                } else {
                                    "Search shell history"
                                },
                                "Ctrl+R",
                                egui::Key::R,
                                egui::Modifiers::CTRL,
                            ),
                        ] {
                            if ui
                                .add_enabled(
                                    enabled,
                                    egui::Button::new(title).shortcut_text(binding),
                                )
                                .clicked()
                            {
                                if let Some(e) = self.tabs.get_mut(self.active) {
                                    e.cache.next_key = egui::Modifiers::NONE;
                                    e.view.key(key, mods);
                                }
                                self.focus_terminal = true;
                                ui.close();
                            }
                        }
                    });
                    if quiet_icon(
                        ui,
                        p,
                        icon::MAGNIFYING_GLASS,
                        if zh {
                            "查找终端输出"
                        } else {
                            "Find in output"
                        },
                    )
                    .clicked()
                    {
                        self.toggle_find();
                    }
                }
                if show_size {
                    divider(ui);
                    self.font_controls(ui, p);
                }
                egui::Popup::menu(&more).show(|ui| {
                    ui.set_min_width(196.);
                    if !show_size {
                        ui.horizontal(|ui| self.font_controls(ui, p));
                        if !show_actions
                            && ui
                                .button(if s.lang == super::i18n::Lang::Zh {
                                    "查找终端输出"
                                } else {
                                    "Find in output"
                                })
                                .clicked()
                        {
                            self.toggle_find();
                            ui.close();
                        }
                        ui.separator();
                    }
                    ui.spacing_mut().interact_size.y = size::CONTROL_SMALL;
                    ui.horizontal(|ui| {
                        for (choice, glyph, hint) in [
                            (None, icon::CIRCLE_HALF, s.appearance_system),
                            (Some(false), icon::SUN, s.appearance_light),
                            (Some(true), icon::MOON, s.appearance_dark),
                        ] {
                            let response = ui.add(
                                egui::Button::new(RichText::new(glyph).size(font::ICON))
                                    .selected(self.canvas_dark == choice)
                                    .min_size(egui::Vec2::splat(size::CONTROL_SMALL)),
                            );
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::Button,
                                    true,
                                    self.canvas_dark == choice,
                                    hint,
                                )
                            });
                            if response.on_hover_text(hint).clicked() {
                                self.canvas_dark = choice;
                                self.focus_terminal = true;
                                ui.close();
                            }
                        }
                    });
                    ui.separator();
                    if let Some(device) = self.current_device() {
                        if ui.button(s.term_reattach_menu).clicked() {
                            self.open_for(&device);
                            ui.close();
                        }
                    }
                    ui.separator();
                    let live = self
                        .tabs
                        .get(self.active)
                        .is_some_and(|e| e.view.tab().can_type());
                    if ui
                        .add_enabled(
                            live,
                            egui::Button::new(
                                RichText::new(s.term_end_session).color(p.problem.text),
                            ),
                        )
                        .on_hover_text(s.term_end_hint)
                        .clicked()
                    {
                        ui.close();
                        self.request_end();
                    }
                });
            });
        });
    }

    fn tabs_ui(&mut self, ui: &mut egui::Ui, p: &Palette, available: f32) {
        let s = self.s;
        let several_devices = self.tabs.iter().any(|e| {
            self.tabs
                .first()
                .is_some_and(|f| f.view.device != e.view.device)
        });
        let mut close = None;
        for (i, e) in self.tabs.iter().enumerate() {
            let mut label = e.view.title();
            if label.is_empty() {
                // 没有标题：有会话号说“会话 N”；在连就说在连；其他（被拒、断开）就叫“终端”
                label = match (e.view.tab().id(), e.view.tab().phase()) {
                    (Some(id), _) => format!("Shell {id}"),
                    (None, Phase::Connecting) => s.term_connecting.to_owned(),
                    (None, _) => s.row_terminal.to_owned(),
                };
            }
            let include_device = several_devices || !session_nav::has_rail(ui.ctx());
            if include_device {
                let target = e.view.device.trim_start_matches("PeerDesk — ");
                label = format!("{label} · {target}");
            }
            let live = matches!(e.view.tab().phase(), Phase::Live);
            let busy = matches!(
                e.view.tab().phase(),
                Phase::Connecting | Phase::Reconnecting { .. }
            );
            // 一个标签 = 状态点 + 名称 + 关闭：画在同一块圆角底上（选中 = 主色浅底）
            let font = super::theme::font_id(font::BODY, Weight::Medium);
            let color = if i == self.active {
                p.accent.text
            } else {
                p.ink
            };
            let galley = ui
                .painter()
                .layout_no_wrap(label.clone(), font.clone(), color);
            let width = galley.size().x + space::S24 + space::S36;
            let (rect, tab) = ui.allocate_exact_size(
                egui::vec2(width.min(available.clamp(90., 260.)), size::CONTROL_SMALL),
                egui::Sense::click(),
            );
            tab.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Button, true, i == self.active, &label)
            });
            if tab.has_focus() || (i == self.active && self.focus_terminal) {
                tab.scroll_to_me(None);
            }
            let close_rect = egui::Rect::from_center_size(
                egui::pos2(rect.right() - space::S16, rect.center().y),
                egui::Vec2::splat(space::S24),
            );
            let close_hit = ui.interact(close_rect, tab.id.with("close"), egui::Sense::click());
            close_hit.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, s.term_close_tab)
            });
            let active = super::theme::transition(ui, tab.id.with("active-tab"), i == self.active);
            let hover = super::theme::transition(ui, tab.id.with("pointed-tab"), tab.hovered());
            let background = super::theme::lerp(p.surface, p.hover, hover);
            ui.painter().rect_filled(
                rect,
                radius::CONTROL,
                super::theme::lerp(background, p.accent.soft, active),
            );
            if tab.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    radius::CONTROL,
                    egui::Stroke::new(size::LINE_STRONG, p.ring),
                    egui::StrokeKind::Inside,
                );
            }
            let dot_color = if live {
                p.direct.solid
            } else if busy {
                p.relay.solid
            } else {
                p.idle.solid
            };
            let dot_at = egui::pos2(rect.left() + space::S12, rect.center().y);
            if live || busy {
                ui.painter().circle_filled(dot_at, 4.0, dot_color);
            } else {
                ui.painter()
                    .circle_stroke(dot_at, 3.5, egui::Stroke::new(1.5_f32, dot_color));
            }
            let label_at = egui::pos2(rect.left() + space::S24, rect.center().y);
            let room = close_rect.left() - label_at.x - space::S4;
            let shown = super::theme::middle_ellipsis(ui, &label, room, font.clone());
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(rect.with_max_x(close_rect.left())))
                .text(label_at, egui::Align2::LEFT_CENTER, shown, font, color);
            if tab.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    radius::CONTROL,
                    egui::Stroke::new(size::LINE_STRONG, p.ring),
                    egui::StrokeKind::Inside,
                );
            }
            if close_hit.has_focus() {
                close_hit.scroll_to_me(None);
            }
            let hot = super::theme::transition(
                ui,
                close_hit.id.with("close-over"),
                close_hit.hovered() || close_hit.has_focus(),
            );
            ui.painter()
                .rect_filled(close_rect, radius::CONTROL, p.track.gamma_multiply(hot));
            if close_hit.has_focus() {
                ui.painter().rect_stroke(
                    close_rect,
                    radius::CONTROL,
                    egui::Stroke::new(size::LINE_STRONG, p.ring),
                    egui::StrokeKind::Inside,
                );
            }
            ui.painter().text(
                close_rect.center(),
                egui::Align2::CENTER_CENTER,
                icon::X,
                super::theme::font_id(font::SMALL, Weight::Regular),
                p.muted,
            );
            let _ = close_hit
                .clone()
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("{}  {}", s.term_close_tab, terminal_shortcut('W')));
            let hint = if include_device {
                label
            } else {
                format!("{label} · {}", e.view.device)
            };
            if !close_hit.hovered() {
                let _ = tab
                    .clone()
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(hint);
            }
            if close_hit.clicked() {
                close = Some(i);
            } else if tab.clicked() {
                self.active = i;
                self.focus_terminal = true;
            }
        }
        if let Some(i) = close {
            // 关标签只是脱离：会话在对方电脑上接着跑
            self.detach(i);
        }
    }

    fn picker_ui(&mut self, ui: &mut egui::Ui, p: &Palette, dark: bool) {
        let s = self.s;
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let device = picker.device.clone();
        let mut action: Option<Option<u32>> = None;
        let mut cancel = ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let mut retry = false;
        let width = (ui.available_width() - 2. * space::S16).clamp(180., 600.);
        let short = ui.available_height() < 400.;
        ui.add_space(if short { space::S12 } else { space::S36 });
        ui.vertical_centered(|ui| {
            ui.set_max_width(width);
            // 连接状态条已经带有底色、描边和内边距。直接展示，给设备码和错误原因留出空间。
            let banner_phase = picker.phase.as_ref().filter(|phase| {
                matches!(picker.listing, Listing::Waiting)
                    && super::launch::banner(phase, &device, s).is_some()
            });
            let panel = egui::Frame::new().inner_margin(egui::Margin::symmetric(
                if short { 8 } else { 20 },
                if short { 10 } else { 16 },
            ));
            panel.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    match &picker.listing {
                        Listing::Waiting => {
                            // 连接的进度、没连上的原因（密码不对、对方不在线……）：这个窗口就是连接的界面，
                            // 没有远程画面窗口替它说
                            if let Some(phase) = banner_phase {
                                if super::tool_banner::show(ui, p, s, phase, &device).is_some() {
                                    cancel = true;
                                }
                            } else if picker.since.elapsed() > Duration::from_millis(300) {
                                // 0.3 秒内不闪提示
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new());
                                    ui.label(s.term_waiting_remote.replace("{device}", &device));
                                });
                            }
                        }
                        Listing::Asking(_) => {
                            if picker.since.elapsed() > Duration::from_millis(300) {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new());
                                    ui.label(s.term_listing.replace("{device}", &device));
                                });
                            }
                        }
                        Listing::Failed(why) => {
                            // 被控端拒绝：按种类说；网络出错：说打不开连接
                            let t = why.code.map_or(
                                super::reasons::ReasonText {
                                    cause: s.term_open_failed,
                                    fix: s.term_open_failed_fix,
                                },
                                |code| super::reasons::term_refusal_text(code, s.lang),
                            );
                            let why = &why.details;
                            ui.label(text(
                                s.term_list_failed.replace("{device}", &device),
                                font::SUBTITLE,
                                Weight::Semibold,
                            ));
                            ui.add_space(space::S8);
                            notice(ui, p, Signal::Problem, |ui, colors| {
                                ui.label(RichText::new(t.cause).color(colors.text));
                                ui.label(RichText::new(t.fix).color(colors.text));
                            });
                            ui.add_space(space::S8);
                            ui.horizontal(|ui| {
                                retry =
                                    primary_button(ui, p, s.term_retry, ControlSize::Medium, true)
                                        .clicked();
                                cancel |= secondary_button(
                                    ui,
                                    p,
                                    s.term_pick_cancel,
                                    ControlSize::Medium,
                                    true,
                                )
                                .clicked();
                                // 原始诊断可能来自另一语言或旧版主机。保持可查看、可复制，
                                // 不让它和本地化的处理建议并列出现。
                                if !why.is_empty()
                                    && secondary_button(
                                        ui,
                                        p,
                                        s.copy_details,
                                        ControlSize::Medium,
                                        true,
                                    )
                                    .on_hover_text(why)
                                    .clicked()
                                {
                                    ui.ctx().copy_text(why.clone());
                                }
                            });
                        }
                        Listing::Ready(list) => {
                            if short {
                                ui.spacing_mut().item_spacing.y = space::S4;
                            }
                            let title = s
                                .term_pick_title
                                .replace("{device}", &device)
                                .replace("{n}", &list.len().to_string());
                            let title_size = if short { font::SUBTITLE } else { font::HEADING };
                            let title_font = super::theme::font_id(title_size, Weight::Semibold);
                            let shown = super::theme::middle_ellipsis(
                                ui,
                                &title,
                                ui.available_width(),
                                title_font,
                            );
                            ui.label(text(shown, title_size, Weight::Semibold))
                                .on_hover_text(title);
                            ui.label(
                                RichText::new(s.term_pick_hint)
                                    .size(font::SMALL)
                                    .color(p.muted),
                            );
                            ui.separator();
                            let now = unix_now();
                            // 预留新建、取消以及边距，首屏不从标题或时间中间截断。
                            let room = ui.available_height()
                                - space::S48
                                - if short { space::S8 } else { space::S24 };
                            let height = (room / space::S48).floor().max(1.) * space::S48;
                            ui.spacing_mut().scroll = super::theme::menu_scroll();
                            ui.visuals_mut().clip_rect_margin = 0.;
                            egui::ScrollArea::vertical()
                                .id_salt(("term-session-list", &device))
                                .min_scrolled_height(space::S48)
                                .max_height(height)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.;
                                    for info in list {
                                        if ui
                                            .push_id(info.id, |ui| session_row(ui, p, s, info, now))
                                            .inner
                                        {
                                            action = Some(Some(info.id));
                                        }
                                    }
                                });
                            ui.add_space(space::S8);
                            ui.horizontal(|ui| {
                                if primary_button(ui, p, s.term_pick_new, ControlSize::Medium, true)
                                    .clicked()
                                {
                                    action = Some(None);
                                }
                                cancel |= secondary_button(
                                    ui,
                                    p,
                                    s.term_pick_cancel,
                                    ControlSize::Medium,
                                    true,
                                )
                                .clicked();
                            });
                        }
                    }
                });
            });
        });
        if retry {
            self.open_for(&device);
        } else if cancel {
            self.picker = None;
            if self.tabs.is_empty() {
                self.open = false;
            }
        } else if let Some(choice) = action {
            self.picker = None;
            self.preview_list = None;
            let tab = choice.map_or_else(Tab::open, Tab::attach);
            self.add_tab(&device, tab, dark);
        }
    }

    fn terminal_ui(&mut self, ui: &mut egui::Ui, p: &Palette, now: Instant) {
        let s = self.s;
        let focus = ui.is_enabled() && std::mem::take(&mut self.focus_terminal);
        let Some(entry) = self.tabs.get_mut(self.active) else {
            return;
        };
        entry.view.set_scheme(*Scheme::for_dark(
            self.canvas_dark.unwrap_or_else(|| ui.visuals().dark_mode),
        ));
        let mut action = None;
        let mut copy_note = None;
        if let Some(t) = state_text(entry.view.tab().phase(), s) {
            let signal = match t.severity {
                Severity::Progress => Signal::Idle,
                Severity::Warning => Signal::Relay,
                Severity::Problem => Signal::Problem,
                Severity::Info => Signal::Idle,
            };
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    notice(ui, p, signal, |ui, colors| {
                        ui.horizontal(|ui| {
                            if t.severity == Severity::Progress || t.severity == Severity::Warning {
                                ui.add(egui::Spinner::new().size(font::ICON));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if let Some(a) = t.action {
                                        if secondary_button(
                                            ui,
                                            p,
                                            action_label(a, s),
                                            ControlSize::Small,
                                            true,
                                        )
                                        .clicked()
                                        {
                                            action = Some(a);
                                        }
                                    }
                                    if let Some(details) = &t.details {
                                        if quiet_icon(ui, p, icon::COPY, s.copy_details)
                                            .on_hover_text(details.as_str())
                                            .clicked()
                                        {
                                            copy_note =
                                                Some(clip::copy(&mut SystemTermClip, details));
                                        }
                                    }
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = space::S4;
                                        ui.add(
                                            egui::Label::new(
                                                text(&t.cause, font::BODY, Weight::Semibold)
                                                    .color(colors.text),
                                            )
                                            .wrap(),
                                        );
                                        if let Some(fix) = &t.fix {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(fix)
                                                        .size(font::SMALL)
                                                        .color(colors.text),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    });
                                },
                            );
                        });
                    });
                });
        }
        if let Some(a) = action {
            entry.view.restart(a == StateAction::NewSession);
            entry.pending = None;
        }
        let area = ui.available_rect_before_wrap();
        // The grid handles its own 8 px inset. Leave extra whitespace on roomy
        // windows only, so low-height split views retain enough interactive rows.
        let area = area.shrink2(egui::vec2(
            if area.width() >= 720. { 22. } else { 4. },
            if area.height() >= 400. { 15. } else { 0. },
        ));
        let opts = render::Options {
            mac_shortcuts: cfg!(target_os = "macos"),
            take_focus: focus,
            now,
        };
        let shown = render::show(ui, area, &mut entry.view, &mut entry.cache, s, opts);
        let mut refocus = false;
        if let Some(response) = &shown.response {
            response.context_menu(|ui| {
                ui.set_max_width(300.);
                ui.spacing_mut().interact_size.y = size::CONTROL_SMALL;
                let selected = entry.view.selection_text();
                let hint =
                    clip::copy_hint(s, selected.is_some(), entry.view.mouse_modes().reporting());
                let copy = ui.add_enabled(
                    selected.is_some(),
                    egui::Button::new(s.term_copy).shortcut_text(terminal_shortcut('C')),
                );
                if let Some(hint) = hint {
                    // 点不了时直接写在菜单里说为什么、怎么选（悬停才出的说明容易看不到）
                    ui.add(
                        egui::Label::new(RichText::new(hint).size(font::SMALL).color(p.muted))
                            .wrap(),
                    );
                }
                if copy.clicked() {
                    // 和键盘复制、粘贴同一个系统剪贴板，当场写、读回核对（见 terminal/clip.rs）
                    if let Some(result) = clip::copy_selection(&entry.view, &mut SystemTermClip) {
                        copy_note = Some(result);
                    }
                    ui.close();
                }
                if ui
                    .add_enabled(
                        entry.view.tab().can_type(),
                        egui::Button::new(s.term_paste).shortcut_text(terminal_shortcut('V')),
                    )
                    .clicked()
                {
                    // 点了才读剪贴板，读到就贴进这个终端；贴完把焦点还给终端，接着能打字
                    match clip::paste(&mut entry.view, &mut SystemTermClip, None) {
                        Ok(()) => refocus = true,
                        Err(render::PasteFailure::Empty) => {
                            self.note = Some((s.term_paste_empty.to_owned(), Instant::now()));
                        }
                        Err(render::PasteFailure::Unreadable(why)) => {
                            self.note = Some((
                                s.term_paste_unreadable.replace("{why}", &why),
                                Instant::now(),
                            ));
                        }
                    }
                    ui.close();
                }
            });
        }
        if refocus {
            self.focus_terminal = true;
        }
        // 键盘复制、粘贴（Cmd+C/V、Ctrl+Shift+C/V）：渲染只记下请求，这里走同一个系统剪贴板
        let outcomes = clip::handle_requests(
            &mut entry.view,
            &mut SystemTermClip,
            shown.copy.as_deref(),
            shown.paste.as_deref(),
        );
        if let Some(result) = copy_note {
            let outcome = result.map_or_else(clip::Outcome::CopyFailed, |()| clip::Outcome::Copied);
            self.note = Some((outcome.note(s), Instant::now()));
        }
        if let Some(last) = outcomes.last() {
            self.note = Some((last.note(s), Instant::now()));
        }
        if shown.busy {
            ui.ctx().request_repaint();
        }
    }
}

/// 真实的系统剪贴板（系统胶水，测试里不创建）：读写走平台层同一个句柄。
struct SystemTermClip;

impl TermClipboard for SystemTermClip {
    fn read_text(&mut self) -> Result<Option<String>, String> {
        peerdesk_platform::read_clipboard_text()
    }
    fn write_text(&mut self, text: &str) -> Result<(), String> {
        peerdesk_platform::write_clipboard_text(text)
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use crate::gui::i18n::EN;

    struct Strip {
        ctx: egui::Context,
        window: TerminalWindow,
    }

    impl Strip {
        fn new() -> Self {
            let ctx = egui::Context::default();
            let _ = super::super::theme::install(&ctx);
            let window = TerminalWindow::new(&EN, Arc::new(|| {}), false);
            Self { ctx, window }
        }

        fn frame(&mut self, width: f32, events: Vec<egui::Event>) -> egui::FullOutput {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 300.),
                )),
                events,
                ..Default::default()
            };
            self.ctx.run(input, |ctx| {
                self.window.ui(ctx, Instant::now());
            })
        }

        fn click(&mut self, width: f32, glyph: &str) -> egui::FullOutput {
            self.frame(width, vec![]);
            let output = self.frame(width, vec![]);
            let pos = output
                .shapes
                .iter()
                .find_map(|item| {
                    let egui::Shape::Text(t) = &item.shape else {
                        return None;
                    };
                    let center = t.visual_bounding_rect().center();
                    (t.galley.text() == glyph
                        && item.clip_rect.contains(center)
                        && center.x > 0.
                        && center.x < width)
                        .then_some(center)
                })
                .unwrap_or_else(|| panic!("control {glyph:?} was clipped at width {width}"));
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(
                width,
                vec![egui::Event::PointerMoved(pos), button(true), button(false)],
            )
        }
    }

    #[test]
    fn unavailable_host_shows_a_recovery_path_and_keeps_raw_details_copyable() {
        use peerdesk_term::proto::RefuseCode;
        for (s, expected) in [(&EN, "desktop app"), (&crate::gui::i18n::ZH, "桌面端")] {
            let mut bar = Strip::new();
            bar.window.set_strings(s);
            bar.window.preview(Preview::Picker, b"", false);
            let details = peerdesk_net::term::NOT_INSTALLED;
            bar.window.picker.as_mut().unwrap().listing = Listing::Failed(ListFailure {
                code: Some(RefuseCode::Unavailable),
                details: details.into(),
            });
            bar.frame(480., vec![]);
            let out = bar.frame(480., vec![]);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480., 300.));
            for label in [s.term_retry, s.term_pick_cancel, s.copy_details, expected] {
                assert!(
                    out.shapes.iter().any(|item| {
                        matches!(&item.shape, egui::Shape::Text(t)
                        if t.galley.text().contains(label)
                        && screen.intersect(item.clip_rect).contains_rect(t.visual_bounding_rect()))
                    }),
                    "missing or clipped {label}"
                );
            }
            assert!(!out.shapes.iter().any(|item| {
                matches!(&item.shape, egui::Shape::Text(t) if t.galley.text().contains(details))
            }));
            let click = bar.click(480., s.copy_details);
            assert!(click
                .platform_output
                .commands
                .iter()
                .any(|c| { matches!(c, egui::OutputCommand::CopyText(text) if text == details) }));
            bar.click(480., s.term_pick_cancel);
            assert!(bar.window.picker.is_none());
        }
    }

    #[test]
    fn a_live_terminal_identifies_the_device_and_uses_the_left_rail() {
        let mut strip = Strip::new();
        strip.window.preview(Preview::Live, b"$ ", true);
        let device = strip.window.current_device().unwrap();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1080., 700.),
            )),
            ..Default::default()
        };
        let mut frame = || {
            strip
                .ctx
                .run(input(), |ctx| strip.window.ui(ctx, Instant::now()))
        };
        let _ = frame();
        let view = frame();
        let visible = |name: &str| {
            view.shapes.iter().find_map(|shape| {
                let egui::Shape::Text(t) = &shape.shape else {
                    return None;
                };
                let rect = t.visual_bounding_rect();
                (shape.clip_rect.contains_rect(rect) && t.galley.text().contains(name))
                    .then_some(rect.center())
            })
        };
        for label in [EN.row_files, EN.row_terminal] {
            assert!(
                visible(label).is_some_and(|pt| pt.x < 100.),
                "missing left tab {label}"
            );
        }
        assert!(
            visible(device.trim_start_matches("PeerDesk — ")).is_some(),
            "no visible target for this Shell"
        );
    }

    #[test]
    fn short_noninteractive_tabs_give_the_key_strip_back_to_output() {
        for preview in [Preview::Exited, Preview::Reconnecting, Preview::Refused] {
            let mut strip = Strip::new();
            strip.window.preview(preview, b"first\r\nlast", true);
            let _ = strip.frame(480., vec![]);
            let out = strip.frame(480., vec![]);
            assert!(
                !out.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::Shape::Text(t) if t.galley.text() == "Ctrl"
                )),
                "inactive shortcuts consume the last lines of the terminal"
            );
        }
    }

    #[test]
    fn local_find_takes_keyboard_focus_and_escape_returns_to_the_shell() {
        let mut strip = Strip::new();
        strip.window.preview(Preview::Live, b"$ files.txt", true);
        strip.frame(480., vec![]);
        let press = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let local = if cfg!(target_os = "macos") {
            egui::Modifiers::MAC_CMD
        } else {
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT
        };
        strip.frame(480., vec![press(egui::Key::F, egui::Modifiers::CTRL)]);
        assert!(strip.window.tabs[0].find.is_none());
        strip.frame(480., vec![press(egui::Key::F, local)]);
        let terminal = egui::Id::new(("terminal", strip.window.tabs[0].view.uid));
        strip.frame(480., vec![egui::Event::Text("files.txt".into())]);
        assert!(!strip.ctx.memory(|m| m.has_focus(terminal)));
        assert_eq!(
            strip.window.tabs[0].view.selection_text().as_deref(),
            Some("files.txt")
        );
        strip.frame(480., vec![press(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(
            strip.window.tabs[0].view.selection_text().as_deref(),
            Some("files.txt")
        );
        strip.frame(480., vec![press(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(strip.window.tabs[0].find.is_none());
        assert!(strip.window.tabs[0].view.selection_text().is_none());
        assert!(strip.ctx.memory(|m| m.has_focus(terminal)));
    }

    #[test]
    fn local_end_prompt_owns_shortcuts_and_escape_cancels_without_detaching() {
        let mut strip = Strip::new();
        strip.window.preview(Preview::Live, b"$ ", true);
        strip.frame(520., vec![]);
        strip.window.request_end();
        let press = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let local = if cfg!(target_os = "macos") {
            egui::Modifiers::MAC_CMD
        } else {
            egui::Modifiers::CTRL | egui::Modifiers::SHIFT
        };
        strip.frame(520., vec![press(egui::Key::T, local)]);
        assert_eq!(strip.window.tabs.len(), 1);
        assert!(strip.window.end_requested.is_some());
        strip.frame(520., vec![press(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(strip.window.end_requested.is_none());
        assert!(strip.window.tabs[0].view.tab().can_type());
    }
    #[test]
    fn compact_shell_exposes_target_and_keeps_key_margins() {
        for width in [480., 520., 640., 720.] {
            let mut strip = Strip::new();
            strip.window.preview(Preview::Live, b"$ ", true);
            let _ = strip.frame(width, vec![]);
            let out = strip.frame(width, vec![]);
            let texts = out
                .shapes
                .iter()
                .filter_map(|shape| {
                    let egui::Shape::Text(t) = &shape.shape else {
                        return None;
                    };
                    shape
                        .clip_rect
                        .contains_rect(t.visual_bounding_rect())
                        .then_some(t)
                })
                .collect::<Vec<_>>();
            assert!(
                texts
                    .iter()
                    .any(|t| t.galley.text().contains("731 054 268")),
                "missing device at {width}"
            );
            let enter = texts.iter().find(|t| t.galley.text() == "Enter").unwrap();
            assert!(
                enter.visual_bounding_rect().right() <= width - 18.,
                "missing Enter padding at {width}"
            );
            strip.click(width, "Ctrl");
            assert!(strip.window.tabs[0].cache.next_key.ctrl);
            strip.click(width, "→");
            assert!(!strip.window.tabs[0].cache.next_key.ctrl);
        }
    }

    #[test]
    fn active_shell_always_has_direct_desktop_and_file_actions() {
        let mut bar = Strip::new();
        for i in 0..6 {
            bar.window
                .add_tab(&format!("Device-{i}"), Tab::open(), false);
        }
        for width in [480., 520., 680., 960., 1200.] {
            for (glyph, action) in [(icon::FOLDER, "files"), (icon::DESKTOP, "desktop")] {
                bar.click(width, glyph);
                assert_eq!(bar.window.take_switch(), Some(("Device-5".into(), action)));
                assert_eq!(bar.window.tabs.len(), 6);
            }
        }
    }

    #[test]
    fn session_tools_keep_the_active_device_when_switching_to_files() {
        let mut bar = Strip::new();
        bar.window.add_tab("A", Tab::open(), false);
        bar.window.add_tab("B", Tab::open(), false);
        bar.click(520., icon::TERMINAL_WINDOW);
        bar.click(520., icon::FOLDER);
        assert_eq!(bar.window.take_switch(), Some(("B".into(), "files")));
        assert!(bar.window.take_switch().is_none());
        assert_eq!(bar.window.tabs.len(), 2);
        assert!(!bar.window.session_tools);
        bar.window.focus_for("A");
        assert_eq!(bar.window.current_device().as_deref(), Some("A"));
        bar.window.focus_for("unrelated");
        assert_eq!(bar.window.current_device().as_deref(), Some("A"));
    }

    #[test]
    fn end_session_is_confirmed_only_for_the_requested_shell() {
        let mut bar = Strip::new();
        bar.window.preview(Preview::Live, b"$ ", true);
        bar.click(520., icon::TERMINAL_WINDOW);
        bar.click(520., icon::PHONE_DISCONNECT);
        assert!(bar.window.end_requested.is_some());
        bar.click(520., EN.cancel);
        assert!(bar.window.end_requested.is_none());
        assert_eq!(bar.window.tabs.len(), 1);
        bar.window.request_end();
        bar.window.add_tab("other", Tab::open(), false);
        bar.frame(520., vec![]);
        assert!(bar.window.end_requested.is_none());
        assert_eq!(bar.window.tabs.len(), 2);
    }

    #[test]
    fn closing_a_tab_on_the_left_keeps_input_on_the_same_device() {
        let mut bar = Strip::new();
        for device in ["A", "B", "C"] {
            bar.window.add_tab(device, Tab::open(), false);
        }
        bar.window.active = 1;
        bar.click(1100., icon::X);
        assert_eq!(bar.window.tabs.len(), 2);
        assert_eq!(bar.window.current_device().as_deref(), Some("B"));
    }

    #[test]
    fn terminal_color_can_follow_the_app_or_use_a_local_override() {
        let mut bar = Strip::new();
        bar.window.add_tab("A", Tab::open(), false);
        bar.frame(480., vec![]);
        assert!(bar.window.tabs[0].view.scheme().dark);
        bar.click(480., icon::DOTS_THREE);
        bar.click(480., icon::SUN);
        bar.frame(480., vec![]);
        assert!(!bar.window.tabs[0].view.scheme().dark);
        bar.click(480., icon::DOTS_THREE);
        bar.click(480., icon::CIRCLE_HALF);
        assert_eq!(bar.window.canvas_dark, None);
    }

    #[test]
    fn terminal_font_changes_are_scoped_to_the_current_tab() {
        let mut bar = Strip::new();
        bar.window.add_tab("A", Tab::open(), false);
        bar.window.add_tab("B", Tab::open(), false);
        bar.click(800., "+");
        assert_eq!(
            bar.window.tabs[1].cache.points,
            Some(render::FONT_SIZE + 1.)
        );
        assert_eq!(bar.window.tabs[0].cache.points, None);
        bar.click(800., "−");
        assert_eq!(bar.window.tabs[1].cache.points, Some(render::FONT_SIZE));
        assert_eq!(bar.window.current_device().as_deref(), Some("B"));
    }

    #[test]
    fn tools_remain_clickable_when_many_tabs_fill_a_narrow_window() {
        let mut bar = Strip::new();
        for i in 0..8 {
            bar.window
                .add_tab(&format!("Studio workstation {i}"), Tab::open(), false);
        }
        bar.click(520., icon::PLUS);
        assert_eq!(bar.window.tabs.len(), 9);
        assert_eq!(
            bar.window.current_device().as_deref(),
            Some("Studio workstation 7")
        );
        bar.click(520., icon::DOTS_THREE);
        bar.click(520., EN.term_reattach_menu);
        assert_eq!(
            bar.window.picker.as_ref().unwrap().device,
            "Studio workstation 7"
        );
    }

    #[test]
    fn the_smallest_picker_keeps_new_cancel_and_reattach_reachable() {
        for s in [&EN, &crate::gui::i18n::ZH] {
            let mut bar = Strip::new();
            bar.window.set_strings(s);
            bar.window.preview(Preview::Picker, b"", false);
            let list = bar.window.preview_list.as_mut().unwrap();
            let mut session = list.first().unwrap().clone();
            session.title = "a long-running command with a long title ".repeat(12);
            list.clear();
            for id in 2..32 {
                session.id = id;
                list.push(session.clone());
            }
            bar.window.step_picker(&[], false);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(480., 300.));
            let mut frame = |events| bar.frame(480., events);
            frame(vec![]);
            let out = frame(vec![]);
            let rows = out
                .shapes
                .iter()
                .filter(|item| {
                    let egui::Shape::Text(t) = &item.shape else {
                        return false;
                    };
                    t.galley.text() == s.term_pick_reattach
                        && screen
                            .intersect(item.clip_rect)
                            .contains_rect(t.visual_bounding_rect())
                })
                .count();
            assert!(rows >= 2, "only {rows} complete sessions");
            for label in [s.term_pick_reattach, s.term_pick_new, s.term_pick_cancel] {
                assert!(
                    out.shapes.iter().any(|item| {
                        let egui::Shape::Text(t) = &item.shape else {
                            return false;
                        };
                        t.galley.text() == label
                            && screen
                                .intersect(item.clip_rect)
                                .contains_rect(t.visual_bounding_rect())
                    }),
                    "label {label:?} was clipped"
                );
            }
            frame(vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            assert!(bar.window.picker.is_none());
            assert_eq!(bar.window.tabs.len(), 1);
        }
    }

    #[test]
    fn session_picker_buttons_preserve_the_requested_session() {
        for s in [&EN, &crate::gui::i18n::ZH] {
            for label in [s.term_pick_reattach, s.term_pick_cancel, s.term_pick_new] {
                let mut bar = Strip::new();
                bar.window.set_strings(s);
                bar.window.preview(Preview::Picker, b"", false);
                let first = bar
                    .window
                    .preview_list
                    .as_ref()
                    .unwrap()
                    .first()
                    .unwrap()
                    .id;
                bar.window.step_picker(&[], false);
                bar.click(480., label);
                assert!(bar.window.picker.is_none());
                if label == s.term_pick_cancel {
                    assert_eq!(bar.window.tabs.len(), 1);
                } else {
                    assert_eq!(bar.window.tabs.len(), 2);
                    let current = bar.window.tabs.get(bar.window.active).unwrap();
                    assert_eq!(
                        current.view.tab().id(),
                        (label == s.term_pick_reattach).then_some(first)
                    );
                }
            }
        }
    }
}
