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
    empty_state, font, icon, icon_button, notice, primary_button, radius, secondary_button, space,
    text, ControlSize, Palette, Signal, Weight,
};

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

/// 一个标签。
struct Entry {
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
    id: ViewportId,
    tabs: Vec<Entry>,
    active: usize,
    connector: Result<Connector, String>,
    picker: Option<Picker>,
    watch: HashMap<String, RemoteWatch>,
    focus_terminal: bool,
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

impl TerminalWindow {
    /// 创建（不打开）。`no_cjk_font` 是字体装好后的结果。
    #[must_use]
    pub fn new(s: &'static Strings, repaint: Repaint, no_cjk_font: bool) -> Self {
        Self {
            open: false,
            id: ViewportId::from_hash_of("peerdesk-terminal"),
            tabs: Vec::new(),
            active: 0,
            connector: Connector::new(repaint).map_err(|e| e.to_string()),
            picker: None,
            watch: HashMap::new(),
            focus_terminal: false,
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

    /// 打开这台设备的终端：先列出它上面的会话，有就让用户选接回哪个，没有就新开一个。
    pub fn open_for(&mut self, device: &str) {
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
                    status: super::state::Status::error("密码不对"),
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
        let dark = ctx.style().visuals.dark_mode;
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
        let dark = ctx.style().visuals.dark_mode;
        self.shortcuts(ctx, dark);
        egui::TopBottomPanel::top("term-tabs")
            .exact_height(36.0)
            .show(ctx, |ui| self.tab_bar(ui, &p, dark));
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
            .frame(egui::Frame::new().fill(Scheme::for_dark(dark).bg))
            .show(ctx, |ui| {
                if self.picker.is_some() {
                    self.picker_ui(ui, &p, dark);
                } else if self.tabs.is_empty() {
                    empty_state(ui, &p, icon::TERMINAL_WINDOW, s.term_no_tabs);
                } else {
                    self.terminal_ui(ui, &p, now);
                }
            });
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui, p: &Palette, dark: bool) {
        let s = self.s;
        ui.horizontal_centered(|ui| {
            // Only the tab strip scrolls. Reserve both controls even when titles are long.
            let reserved = (ControlSize::Small.height() + ui.spacing().item_spacing.x) * 2.;
            let available = (ui.available_width() - reserved).max(0.);
            egui::ScrollArea::horizontal()
                .id_salt("terminal-tabs")
                .max_width(available)
                .auto_shrink([true, true])
                .show(ui, |ui| {
                    ui.horizontal_centered(|ui| self.tabs_ui(ui, p));
                });
            if let Some(device) = self.current_device() {
                if icon_button(ui, p, icon::PLUS, s.term_new_tab, ControlSize::Small).clicked() {
                    self.add_tab(&device, Tab::open(), dark);
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let more = icon_button(ui, p, icon::DOTS_THREE, s.term_more, ControlSize::Small);
                egui::Popup::menu(&more).show(|ui| {
                    let live = self
                        .tabs
                        .get(self.active)
                        .is_some_and(|e| e.view.tab().can_type());
                    if ui
                        .add_enabled(live, egui::Button::new(s.term_end_session))
                        .on_hover_text(s.term_end_hint)
                        .clicked()
                    {
                        if let Some(e) = self.tabs.get_mut(self.active) {
                            if e.view.end_session() {
                                self.detach(self.active);
                            }
                        }
                    }
                    if let Some(device) = self.current_device() {
                        if ui.button(s.term_reattach_menu).clicked() {
                            self.open_for(&device);
                        }
                    }
                });
                if let Some((note, at)) = &self.note {
                    if at.elapsed() < Duration::from_millis(1500) {
                        ui.label(RichText::new(note).color(p.muted));
                    }
                }
            });
        });
    }

    fn tabs_ui(&mut self, ui: &mut egui::Ui, p: &Palette) {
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
                    (Some(id), _) => s.term_session_n.replace("{id}", &id.to_string()),
                    (None, Phase::Connecting) => s.term_connecting.to_owned(),
                    (None, _) => s.row_terminal.to_owned(),
                };
            }
            if several_devices {
                label = format!("{label} · {}", e.view.device);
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
            let width = galley.size().x + space::S12 + space::S16 + space::S8 + 26.0;
            let (rect, tab) =
                ui.allocate_exact_size(egui::vec2(width.min(260.0), 28.0), egui::Sense::click());
            tab.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Button, true, i == self.active, &label)
            });
            if tab.has_focus() || (i == self.active && self.focus_terminal) {
                tab.scroll_to_me(None);
            }
            let close_rect = egui::Rect::from_center_size(
                egui::pos2(rect.right() - 16.0, rect.center().y),
                egui::Vec2::splat(20.0),
            );
            let close_hit = ui.interact(close_rect, tab.id.with("close"), egui::Sense::click());
            close_hit.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, s.term_close_tab)
            });
            let fill = if i == self.active {
                p.accent.soft
            } else if tab.hovered() {
                p.hover
            } else {
                egui::Color32::TRANSPARENT
            };
            ui.painter().rect_filled(rect, radius::CONTROL, fill);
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
            ui.painter()
                .with_clip_rect(ui.clip_rect().intersect(rect.with_max_x(close_rect.left())))
                .text(
                    egui::pos2(rect.left() + space::S12 + space::S12, rect.center().y),
                    egui::Align2::LEFT_CENTER,
                    &label,
                    font,
                    color,
                );
            if tab.has_focus() {
                ui.painter().rect_stroke(
                    rect,
                    radius::CONTROL,
                    egui::Stroke::new(super::theme::size::LINE_STRONG, p.ring),
                    egui::StrokeKind::Inside,
                );
            }
            if close_hit.hovered() || close_hit.has_focus() {
                ui.painter()
                    .rect_filled(close_rect, radius::CONTROL, p.hover);
            }
            ui.painter().text(
                close_rect.center(),
                egui::Align2::CENTER_CENTER,
                icon::X,
                super::theme::font_id(font::SMALL, Weight::Regular),
                p.muted,
            );
            let _ = close_hit.clone().on_hover_text(s.term_close_tab);
            let hint = if several_devices {
                label
            } else {
                format!("{label} · {}", e.view.device)
            };
            let _ = tab.clone().on_hover_text(hint);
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
        let mut cancel = false;
        let mut retry = false;
        ui.add_space(space::S36);
        ui.vertical_centered(|ui| {
            ui.set_max_width(560.0);
            egui::Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.line))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(24, 20))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    match &picker.listing {
                        Listing::Waiting => {
                            // 连接的进度、没连上的原因（密码不对、对方不在线……）：这个窗口就是连接的界面，
                            // 没有远程画面窗口替它说
                            let shown = picker
                                .phase
                                .as_ref()
                                .is_some_and(|ph| super::launch::banner(ph, &device, s).is_some());
                            if shown {
                                if let Some(phase) = &picker.phase {
                                    if super::tool_banner::show(ui, p, s, phase, &device).is_some()
                                    {
                                        cancel = true;
                                    }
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
                            ui.label(RichText::new(why).small().color(p.muted))
                                .on_hover_text(why);
                            ui.add_space(space::S8);
                            ui.horizontal(|ui| {
                                retry =
                                    primary_button(ui, p, s.term_retry, ControlSize::Medium, true)
                                        .clicked();
                                cancel = secondary_button(
                                    ui,
                                    p,
                                    s.term_pick_cancel,
                                    ControlSize::Medium,
                                    true,
                                )
                                .clicked();
                            });
                        }
                        Listing::Ready(list) => {
                            ui.label(text(
                                s.term_pick_title
                                    .replace("{device}", &device)
                                    .replace("{n}", &list.len().to_string()),
                                font::SUBTITLE,
                                Weight::Semibold,
                            ));
                            ui.label(RichText::new(s.term_pick_hint).color(p.muted));
                            ui.add_space(space::S12);
                            let now = unix_now();
                            for info in list {
                                ui.horizontal(|ui| {
                                    ui.label(icon::TERMINAL_WINDOW);
                                    ui.vertical(|ui| {
                                        ui.label(text(
                                            session_label(info, s),
                                            font::BODY,
                                            Weight::Semibold,
                                        ));
                                        ui.label(
                                            RichText::new(session_meta(info, now, s))
                                                .small()
                                                .color(p.muted),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if secondary_button(
                                                ui,
                                                p,
                                                s.term_pick_reattach,
                                                ControlSize::Medium,
                                                true,
                                            )
                                            .clicked()
                                            {
                                                action = Some(Some(info.id));
                                            }
                                        },
                                    );
                                });
                                ui.separator();
                            }
                            ui.add_space(space::S8);
                            ui.horizontal(|ui| {
                                if primary_button(ui, p, s.term_pick_new, ControlSize::Medium, true)
                                    .clicked()
                                {
                                    action = Some(None);
                                }
                                cancel = secondary_button(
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
        let focus = std::mem::take(&mut self.focus_terminal);
        let Some(entry) = self.tabs.get_mut(self.active) else {
            return;
        };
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
                        ui.horizontal_wrapped(|ui| {
                            if t.severity == Severity::Progress || t.severity == Severity::Warning {
                                ui.add(egui::Spinner::new().size(14.0));
                            }
                            ui.label(RichText::new(&t.cause).color(colors.text));
                            if let Some(fix) = &t.fix {
                                ui.label(RichText::new(fix).color(colors.text));
                            }
                            if let Some(a) = t.action {
                                if ui.button(action_label(a, s)).clicked() {
                                    action = Some(a);
                                }
                            }
                            if let Some(details) = &t.details {
                                if ui
                                    .small_button(icon::COPY)
                                    .on_hover_text(details.as_str())
                                    .clicked()
                                {
                                    copy_note = Some(clip::copy(&mut SystemTermClip, details));
                                }
                            }
                        });
                    });
                });
        }
        if let Some(a) = action {
            entry.view.restart(a == StateAction::NewSession);
            entry.pending = None;
        }
        let area = ui.available_rect_before_wrap();
        let opts = render::Options {
            mac_shortcuts: cfg!(target_os = "macos"),
            take_focus: focus,
            now,
        };
        let shown = render::show(ui, area, &mut entry.view, &mut entry.cache, s, opts);
        let mut refocus = false;
        if let Some(response) = &shown.response {
            response.context_menu(|ui| {
                let selected = entry.view.selection_text();
                let hint =
                    clip::copy_hint(s, selected.is_some(), entry.view.mouse_modes().reporting());
                let copy = ui.add_enabled(selected.is_some(), egui::Button::new(s.term_copy));
                if let Some(hint) = hint {
                    // 点不了时直接写在菜单里说为什么、怎么选（悬停才出的说明容易看不到）
                    ui.label(RichText::new(hint).small().weak());
                }
                if copy.clicked() {
                    // 和键盘复制、粘贴同一个系统剪贴板，当场写、读回核对（见 terminal/clip.rs）
                    if let Some(result) = clip::copy_selection(&entry.view, &mut SystemTermClip) {
                        copy_note = Some(result);
                    }
                    ui.close();
                }
                if ui
                    .add_enabled(entry.view.tab().can_type(), egui::Button::new(s.term_paste))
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
                    egui::vec2(width, 100.),
                )),
                events,
                ..Default::default()
            };
            self.ctx.run(input, |ctx| {
                egui::TopBottomPanel::top("term-tabs")
                    .exact_height(36.)
                    .show(ctx, |ui| {
                        self.window.tab_bar(ui, &Palette::of(ctx), false);
                    });
            })
        }

        fn click(&mut self, width: f32, glyph: &str) {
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
            );
        }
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
}
