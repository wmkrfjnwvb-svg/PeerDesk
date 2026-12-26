//! 主窗口（eframe 接线）：顶部导航（首页、设备、传输、设置）和底部状态行；首页是“这台电脑”和
//! “连接远程电脑”双栏工作区与最近连接。
//! 只画控件、把操作交给会话线程；逻辑在同目录的其他模块里。

mod appearance;
mod book_dialog;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod device_flow;
mod device_list;
mod device_menu;
#[cfg(test)]
mod device_tests;
mod recent_cards;
mod removal;

use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, RichText, TextEdit};
use peerdesk_core::proto::PeerOs;
use peerdesk_core::signal::format_code;
use peerdesk_net::identity::to_hex;
use peerdesk_net::netcheck::NetReport;
use peerdesk_net::Identity;
use peerdesk_platform::guide::{guide, mac_settings_names, Action, Guide, Os};

use super::access::{vault_error, Access, Editor, Mode, SavedPasswords};
use super::background::{self, Background, Startup};
use super::book::{Book, Device, Id, Row};
use super::form::{parse_pin, parse_port, ConnectForm, Target, DEFAULT_PORT};
use super::history::{self, Undo};
use super::home::{
    book_error, connect_line, host_badge, server_badge, unix_now, Editing, HostBadge, KnownDevice,
    LineAction, Tab, TransferStart,
};
use super::i18n::{effective_lang, save_lang_choice, saved_lang, strings, LangChoice, Strings};
use super::launch::{Intent, Known, Plan, Quiet, Tool};
use super::netinfo::lan_addresses;
use super::open_state::OpenState;
use super::session::{
    start_host_with, start_view_in_mode, start_watch, HostConfig, HostEvent, HostHandle, Repaint,
};
use super::settings::ServerSettings;
use super::state::{HostPhase, Status};
use super::stats::short_fingerprint;
use super::theme::{
    big_input, brand_mark, danger_button, dot, empty_state, font, icon, icon_button, link_button,
    muted, nav_item, notice, open_button, open_icon_button, pad, panel, pill, primary_button,
    radius, row_primary_button, search_input, secondary_button, section_title, segmented, size,
    space, text, toggle, Appearance, ControlSize, Palette, Signal, Weight,
};
use super::update;
use super::viewer::Viewer;
use super::{guide_art, home_art, theme};
use crate::remote::default_data_dir;
use crate::{EXIT_FAILED, EXIT_OK};

/// 自测模式：启动后自动开启被控、再连接本机。值为 `host` 时只开启被控。CI 用它截图。
const SELFTEST_ENV: &str = "PEERDESK_GUI_SELFTEST";
/// 主窗口两侧留白，给首页的设备码和操作留足宽度。
const MAIN_MARGIN: i8 = 20;
// 品牌、三项导航和窗口按钮放不下时，在标题下另起一行。
const INLINE_NAV_WIDTH: f32 = 680.;

// macOS 的全尺寸内容视图由系统裁角。二次裁角会露出不透明窗口的黑色底层。
const WINDOW_RADIUS: u8 = if cfg!(target_os = "macos") { 0 } else { 12 };

/// 标题和安装包共用同一张位图。每个界面只解码一次。
fn installed_icon(ctx: &egui::Context) -> Option<egui::TextureId> {
    let key = egui::Id::new("peerdesk-install-icon");
    if let Some(tex) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        return Some(tex.id());
    }
    let image =
        eframe::icon_data::from_png_bytes(include_bytes!("../../assets/window-icon.png")).ok()?;
    let size = [
        usize::try_from(image.width).ok()?,
        usize::try_from(image.height).ok()?,
    ];
    let tex = ctx.load_texture(
        "peerdesk-install-icon",
        egui::ColorImage::from_rgba_unmultiplied(size, &image.rgba),
        egui::TextureOptions::LINEAR,
    );
    let id = tex.id();
    ctx.data_mut(|d| d.insert_temp(key, tex));
    Some(id)
}

const GROUP_ROW_HEIGHT: f32 = 40.0;
const MAIN_WINDOW: [f32; 2] = [960.0, 680.0];
const PAGE_MAX_WIDTH: f32 = 1152.0;
/// 内容区至少这么宽，凭据和连接表单才并排。
const HOME_CARDS_WIDE: f32 = 660.;
/// 最近连接搜索框在中英文下共用的最小和首选宽度。
const SEARCH_MIN_WIDTH: f32 = 90.0;
const SEARCH_WIDTH: f32 = 220.0;
/// 当连接错误或权限提醒展开时，列表最少还能看到两行。
const LIST_MIN_HEIGHT: f32 = size::DEVICE_ROW * 2.0;
/// 再矮时，设备页的两行筛选和标签会占满视口，需要连同页头一起滚动。
const SHORT_PANEL: f32 = 360.;
/// 只够放一行模式和一行输入时，先保留操作，再显示标题或插图。
const COMPACT_PANEL: f32 = 168.;
/// 内容区至少这么宽，最近连接的行才显示时间、终端和文件的文字。
const HISTORY_WIDE: f32 = 732.0;
/// 远程窗口标题的开头，后面是设备码或地址。
const TITLE_PREFIX: &str = "PeerDesk — ";
/// 复制等操作的轻提示显示多久。
const TOAST: Duration = Duration::from_millis(1500);
/// 普通的状态信息显示多久（错误一直显示，直到下一条）。
const STATUS_FADE: Duration = Duration::from_secs(6);
/// 启动时打开哪一页（home、devices、settings、permissions），截图用。
const PAGE_ENV: &str = "PEERDESK_GUI_PAGE";
/// 启动时设备列表看哪一栏（recent、favorites、groups、network），截图用。
/// 截图台：`PEERDESK_GUI_PRESENCE_DEMO=1` 不连服务器，把最近连接里的设备摆成在线、在线、离线轮着来。
const PRESENCE_DEMO_ENV: &str = "PEERDESK_GUI_PRESENCE_DEMO";
/// 截图台：`PEERDESK_GUI_CODE_DEMO=482913076` 让“这台电脑”卡片显示这个设备码。
const CODE_DEMO_ENV: &str = "PEERDESK_GUI_CODE_DEMO";
const TAB_ENV: &str = "PEERDESK_GUI_TAB";
/// 启动就打开终端窗口、看某个状态（live、reconnecting、refused、exited、picker），截图用；
/// 终端里显示 `PEERDESK_GUI_TERM_DATA` 指向的录制字节（`crates/term/tests/data/*.raw`）。
const TERM_ENV: &str = "PEERDESK_GUI_TERM";
const TERM_DATA_ENV: &str = "PEERDESK_GUI_TERM_DATA";
/// 预览 macOS 授权引导的环境变量（值是 macOS 主版本号）。
const PREVIEW_MAC_ENV: &str = "PEERDESK_GUI_PREVIEW_MAC";
/// 权限向导多久重新检查一次权限。
const GUIDE_REFRESH: Duration = Duration::from_secs(1);

/// 打开图形界面，直到窗口关闭。返回进程退出码。
pub fn run() -> u8 {
    #[cfg(target_os = "linux")]
    if let Some(why) = crate::libcheck::check() {
        log::error!("{why}");
        let _ = writeln!(std::io::stderr(), "{why}");
        // 缺系统库重试也没用：让进程守护停手，不要每几秒重启一次
        return crate::EXIT_NO_RETRY;
    }
    // 硬件编码用的库是可选的：缺了只提醒，不拦（程序用软件编码）
    #[cfg(target_os = "linux")]
    if let Some(hint) = crate::libcheck::optional_hint() {
        log::warn!("{hint}");
    }
    let lang = effective_lang(&default_data_dir());
    peerdesk_net::rendezvous::set_prefer_ipv6(lang.prefers_ipv6());
    let s = strings(lang);
    // 单实例：已经有一个在跑（多半藏在托盘里）时，叫出它的窗口，自己以退出码 0 退出
    let lock = match background::startup(&default_data_dir()) {
        Startup::Proceed(lock) => lock,
        Startup::AlreadyRunning => {
            let _ = writeln!(
                std::io::stderr(),
                "PeerDesk 已经在运行 / PeerDesk is already running"
            );
            return EXIT_OK;
        }
    };
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(s.app_title)
        .with_app_id("peerdesk")
        .with_inner_size(MAIN_WINDOW)
        .with_min_inner_size(super::chrome::MAIN_MIN_SIZE)
        .with_resizable(true)
        .with_maximize_button(true);
    viewport = super::chrome::configure(viewport);
    // 窗口图标（品牌标志，见 packaging/icons/README.md）。解码失败时不设图标，记日志
    match eframe::icon_data::from_png_bytes(include_bytes!("../../assets/window-icon.png")) {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(e) => log::warn!("窗口图标解码失败，不设图标：{e}"),
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let result = eframe::run_native(
        s.app_title,
        options,
        Box::new(move |cc| {
            // 界面画在哪块显卡上（双显卡的 Mac 上影响远程画面的显示开销，见 docs/research/M-mac-decode.md）
            if let Some(gl) = cc.gl.as_ref() {
                log::info!("界面 OpenGL：{}", peerdesk_media::gl::describe(gl));
            }
            // Windows：登记主窗口句柄，托盘命令才能在窗口隐藏时直接显示窗口、退出
            super::tray::register_window(cc);
            Ok(Box::new(App::new(&cc.egui_ctx, s, lock)))
        }),
    );
    match result {
        Ok(()) => EXIT_OK,
        Err(e) => {
            let _ = writeln!(
                std::io::stderr(),
                "无法打开图形界面 / cannot open the GUI: {e}"
            );
            EXIT_FAILED
        }
    }
}

/// 连上之后要记进最近连接的内容（认证通过、握手完成之后才记）。
struct Remember {
    /// 地址（设备码或 `IP:端口`）。
    addr: String,
    /// 核对过的指纹。
    pin: String,
    /// 要加密保存的密码；`None` 表示不保存（并删掉以前保存的）。
    password: Option<String>,
}

/// 设备列表里的一个操作（点按钮、选菜单项），画完这一帧再统一执行。
enum Act {
    /// 连接这台设备。
    Connect(Id),
    /// 连接后打开文件管理。
    Files(Id),
    /// 连接后打开终端。
    Terminal(Id),
    /// 收藏或取消收藏。
    Favorite(Id, bool),
    /// 把设备移到分组（`None` 是未分组）。
    Move(Id, Option<Id>),
    /// 复制设备码或地址。
    Copy(Id),
    /// 提示用户核对设备或分组，再处理不可撤销的删除。
    AskRemove(removal::Target),
    /// 折叠或展开分组。
    Collapse(Id, bool),
    /// 最近连接里点了离线设备的“查看原因”。
    Reason(Id),
    /// 从最近连接中删除一条（设备留着）。
    RemoveHistory(Id),
    /// 清空最近连接（可撤销）。
    ClearHistory,
    /// 新建分组、改名。
    Edit(Editing),
}

struct App {
    s: &'static Strings,
    data_dir: PathBuf,
    fingerprint: Result<String, String>,
    access: Result<Access, String>,
    editor: Editor,
    port: String,
    server: ServerSettings,
    host_view_only: bool,
    confirm_view_only: bool,
    device_code: Option<u32>,
    /// 这次开启被控时在服务器上登记失败了（连不上服务器）：不再显示“正在获取设备码”，原因在状态栏。
    register_failed: bool,
    net: Option<NetReport>,
    os: Os,
    guide: Guide,
    guide_checked: Instant,
    host: Option<HostHandle>,
    phase: HostPhase,
    addrs: Vec<IpAddr>,
    form: ConnectForm,
    form_password: String,
    /// 连上之后把密码加密保存（见 `crate::vault`）。
    remember_password: bool,
    saved_passwords: SavedPasswords<'static>,
    /// 设备簿：连接过的设备和分组。
    book: Book,
    /// 设备的在线状态（订阅收到的现状，见 `presence.rs`）。
    presence: super::presence::Board,
    /// 在线状态订阅线程，和它订阅的服务器、关注的设备。
    watcher: Option<(
        super::session::WatchHandle,
        peerdesk_net::rendezvous::Server,
    )>,
    watched: Vec<peerdesk_core::signal::DeviceId>,
    /// 设备列表现在看哪一栏。
    tab: Tab,
    /// 当前设备或分组的名称草稿。
    editing: Option<book_dialog::Editor>,
    /// 设备列表上一次操作失败的原因（显示在表格上面）。
    book_error: Option<String>,
    /// 哪一行的“更多操作”菜单开着（鼠标移开后这一行的按钮也要留着）。
    menu_open: Option<Id>,
    removal: Option<removal::Prompt>,
    /// 下一帧把光标放进地址框、密码框。
    focus_addr: bool,
    connect_mode: Intent,
    /// 首页、设备列表和连接弹窗共享。仅新建远程桌面时采样，不持久化。
    low_latency_test: bool,
    focus_password: bool,
    password_prompt: bool,
    views: Vec<(Viewer, Option<Remember>)>,
    /// 文件管理窗口。
    files: super::files_window::FilesWindow,
    /// 在设备列表里点了“文件”或“终端”、等着连上（也可能在等输入密码）：连上时只开对应的窗口，不开远程画面。
    launch: super::launch::Launch,
    /// 终端窗口。
    terminal: super::terminal_window::TerminalWindow,
    /// 点了已经开着的功能：下一帧（拿得到各窗口的时候）把这些窗口切到前台。
    focus_queue: Vec<super::open_state::Target>,
    /// 被控端的终端（“允许远程终端”开关接在它上面）。
    term_host: Arc<peerdesk_net::term::TermHost>,
    serial: u64,
    status: Status,
    selftest: bool,
    selftest_connect: bool,
    repaint: Repaint,
    page: Page,
    settings_group: SettingsGroup,
    password_visible_since: Option<Instant>,
    toast: Option<(String, Instant)>,
    /// 连接表单的错误原位显示在输入框标签处，编辑后消失。
    form_error: Option<String>,
    /// 连接密码缺失时的错误（显示在密码框下面）。
    password_error: Option<String>,
    status_text: String,
    status_since: Instant,
    perms: peerdesk_platform::PermissionStatus,
    /// 预览 macOS 引导（在别的系统上截图用）：权限一律当作没有。
    preview_mac: bool,
    appearance: Appearance,
    /// 打开程序后自动开启被控（默认开；用户手动关过就记住，下次不自动开）。权限齐了才真正开启。
    auto_host: bool,
    /// 诊断记录开关（见 `crate::diag_record`）。
    diag_records: bool,
    /// 上传普通会话日志的开关（见 `crate::sessionlog`，默认开）。
    log_upload: bool,
    /// 无人值守服务的状态（每 2 秒读一次；没装为 `None`）。
    service: Option<crate::unattended::Status>,
    service_checked: Option<Instant>,
    /// 本机电脑名（首页“本机”卡片上显示）。
    name: String,
    /// 没找到兜底用的系统中文字体（生僻字会显示成方框）：设置页里一直提示。
    font_fallback_missing: bool,
    /// 托盘、关闭退到托盘、单实例、开机自启（见 `background.rs`）。
    bg: Background,
    /// 首页最近连接的搜索词和在线筛选（不跟着重启保存）。
    history_query: String,
    history_filter: history::Filter,
    /// 清空、删除最近连接之后的撤销（5 秒内有效）。
    history_undo: Option<Undo>,
    /// 点了“查看原因”的那台离线设备。
    reason_of: Option<Id>,
    /// 下一帧把光标放进最近连接的搜索框。
    focus_search: bool,
    /// 设置页现在看哪一组。
    /// 直连打不通时怎么办（设置·网络）。
    relay_policy: super::settings::RelayPolicy,
    /// 应用内更新：状态、后台线程、什么时候自动查（逻辑都在 `update.rs`）。
    updater: update::Updater,
    /// 语言菜单现在选的（跟随系统 / 简体中文 / English）。
    lang_choice: LangChoice,
    /// 内容区的高度（首页让最近连接的列表占满剩下的高度）。
    panel_height: f32,
    /// 截图台：设备的在线状态不连服务器，直接摆（见 [`PRESENCE_DEMO_ENV`]）。
    presence_demo: bool,
}

/// 用户手动关闭被控后留下的标记文件。
const HOST_OFF_FILE: &str = "host-off";

/// 设置页的分组。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SettingsGroup {
    General,
    ThisPc,
    Network,
    About,
}

impl SettingsGroup {
    const ALL: [Self; 4] = [Self::General, Self::ThisPc, Self::Network, Self::About];

    const fn label(self, s: &Strings) -> &'static str {
        match self {
            Self::General => s.section_general,
            Self::ThisPc => s.this_pc,
            Self::Network => s.section_network,
            Self::About => s.section_about,
        }
    }

    const fn glyph(self) -> &'static str {
        match self {
            Self::General => icon::SLIDERS_HORIZONTAL,
            Self::ThisPc => icon::DESKTOP,
            Self::Network => icon::WIFI_HIGH,
            Self::About => icon::INFO,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    /// 首页（启动默认页）：这台电脑、连接远程电脑、最近连接。
    Home,
    /// 设备：设备簿（最近、收藏、分组、同一网络）。
    Devices,
    /// 传输（文件管理的入口，第 2 步做实传输列表）。
    Transfers,
    Settings,
    Permissions,
}

/// 普通窗口的页面标题高于分段标题，窄窗、短窗则为操作留出空间。
fn page_title_size(width: f32, height: f32) -> f32 {
    if width < 560. || height < SHORT_PANEL {
        font::TITLE
    } else {
        24.
    }
}

impl App {
    /// 改语言：立即生效并记住；“自动”跟随系统。英文（海外）同时优先走 IPv6 直连。
    fn set_language(&mut self, ctx: &egui::Context, choice: LangChoice) {
        self.lang_choice = choice;
        if let Err(e) = save_lang_choice(&self.data_dir, choice.lang()) {
            self.status = Status::error(e.to_string());
        }
        let lang = effective_lang(&self.data_dir);
        self.s = strings(lang);
        self.terminal.set_strings(self.s);
        peerdesk_net::rendezvous::set_prefer_ipv6(lang.prefers_ipv6());
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.s.app_title.to_owned()));
    }

    /// 语言下拉：地球图标 + 短名（中文 / English / 自动），菜单里是全名（跟随系统、简体中文、English）。
    fn language_menu(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let current = self.lang_choice;
        let label = format!(
            "{}  {}  {}",
            icon::GLOBE,
            current.short(s),
            icon::CARET_DOWN
        );
        let button = egui::Button::new(text(label, font::SMALL, Weight::Regular).color(p.ink))
            .frame_when_inactive(false)
            .corner_radius(radius::CONTROL);
        let response = ui.add(button.min_size(egui::vec2(0.0, size::SEGMENT)));
        let name = format!("{}: {}", s.language, current.full(s));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name));
        let mut chosen = None;
        let _ = egui::Popup::menu(&response).show(|ui| {
            theme::menu_spacing(ui);
            ui.set_min_width(160.0);
            for choice in LangChoice::ALL {
                let mark = if choice == current { icon::CHECK } else { "  " };
                let item = format!("{mark}  {}", choice.full(s));
                if ui.selectable_label(choice == current, item).clicked() {
                    chosen = Some(choice);
                }
            }
        });
        if let Some(choice) = chosen.filter(|c| *c != current) {
            self.set_language(ui.ctx(), choice);
        }
    }

    /// 外观三段图标：跟随系统 / 浅色 / 深色。改了马上生效、记住。
    fn appearance_switch(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let current = self.appearance;
        let mut chosen = current;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S2;
            ui.spacing_mut().button_padding = egui::vec2(space::S2, space::S2);
            let mut modes = [
                (Appearance::System, icon::CIRCLE_HALF, s.appearance_system),
                (Appearance::Light, icon::SUN, s.appearance_light),
                (Appearance::Dark, icon::MOON, s.appearance_dark),
            ];
            // 放在右对齐的布局里时倒着放，看到的顺序才是 跟随系统、浅色、深色
            if ui.layout().prefer_right_to_left() {
                modes.reverse();
            }
            for (mode, glyph, label) in modes {
                let selected = current == mode;
                let color = if selected { p.link() } else { p.muted };
                let bg = ui.painter().add(egui::Shape::Noop);
                let button =
                    egui::Button::new(text(glyph, font::ICON, Weight::Regular).color(color))
                        .frame_when_inactive(false)
                        .corner_radius(radius::CONTROL)
                        .min_size(egui::Vec2::splat(size::CONTROL_SMALL));
                let response = ui.add(button).on_hover_text(label);
                let level = theme::transition(ui, response.id.with("footer-mode"), selected);
                ui.painter().set(
                    bg,
                    egui::Shape::rect_filled(
                        response.rect,
                        radius::CONTROL,
                        p.accent.soft.gamma_multiply(level),
                    ),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, label)
                });
                if response.clicked() {
                    chosen = mode;
                }
            }
        });
        self.set_appearance(ui.ctx(), chosen);
    }

    fn set_appearance(&mut self, ctx: &egui::Context, chosen: Appearance) {
        if chosen == self.appearance {
            return;
        }
        self.appearance = chosen;
        chosen.apply(ctx);
        if let Err(e) = chosen.save(&self.data_dir) {
            self.status = Status::error(e.to_string());
        }
    }

    /// 宽窗将导航并入标题栏，窄窗另起一行，给系统按钮和拖动区留出空间。
    fn app_header(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let inline = ui.ctx().screen_rect().width() >= INLINE_NAV_WIDTH;
        let s = self.s;
        ui.horizontal(|ui| {
            ui.set_height(size::TITLE_BAR);
            let show_name = ui.available_width() >= 420.;
            ui.spacing_mut().item_spacing.x = space::S4;
            ui.add_space(if cfg!(target_os = "macos") {
                82.0
            } else {
                space::S20
            });
            let brand = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S8;
                    if let Some(id) = installed_icon(ui.ctx()) {
                        let _ = ui.image((id, egui::Vec2::splat(space::S28)));
                    }
                    if show_name {
                        ui.label(text("PeerDesk", font::HEADING, Weight::Semibold).color(p.ink));
                    }
                })
                .response
                .interact(egui::Sense::click());
            let tip = format!(
                "{} (v{} · {})",
                s.open_website_tip,
                env!("CARGO_PKG_VERSION"),
                env!("PEERDESK_COMMIT")
            );
            let brand = brand.on_hover_text(tip);
            brand.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Link, true, s.open_website_tip)
            });
            if brand.clicked() {
                open_url(update::WEBSITE);
            }
            if inline {
                ui.add_space(space::S28);
                self.app_navigation(ui, p);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(space::S8);
                super::chrome::controls(ui, p, s);
                if !cfg!(target_os = "macos") {
                    let (line, _) = ui.allocate_exact_size(
                        egui::vec2(space::S8, space::S16),
                        egui::Sense::hover(),
                    );
                    ui.painter().vline(
                        line.center().x,
                        line.y_range(),
                        egui::Stroke::new(size::LINE, p.line),
                    );
                }
                self.more_menu(ui, p);
                if theme::quiet_icon(ui, p, icon::GEAR_SIX, s.nav_settings).clicked() {
                    self.page = Page::Settings;
                }
                super::chrome::drag_space(ui);
            });
        });
    }

    fn app_navigation(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let active = self.files.active_transfers();
        for (page, label) in [
            (Page::Home, s.nav_start),
            (Page::Devices, s.nav_devices),
            (Page::Transfers, s.nav_transfers),
        ] {
            let selected = self.page == page;
            let response = nav_item(ui, p, "", label, selected);
            if response.clicked() {
                self.page = page;
            }
            if page == Page::Transfers && active > 0 {
                ui.painter().circle_filled(
                    response.rect.right_top() + egui::vec2(-space::S4, space::S6),
                    space::S4,
                    p.accent.solid,
                );
                let _ =
                    response.on_hover_text(s.transfers_count.replace("{n}", &active.to_string()));
            }
        }
    }

    /// 右上角“更多”：检查更新和官网。
    fn more_menu(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let response = theme::quiet_icon(ui, p, icon::DOTS_THREE, s.more_menu);
        if let update::State::Available(_) = self.updater.state {
            ui.painter().circle_filled(
                response.rect.right_top() + egui::vec2(-space::S4, space::S6),
                space::S4,
                p.accent.solid,
            );
        }
        let mut check = None;
        let mut website = false;
        let _ = egui::Popup::menu(&response)
            // 点了“检查更新”菜单不关：结果马上出现在同一个菜单项上
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                theme::menu_spacing(ui);
                ui.set_min_width(260.0);
                let (glyph, color) = match &self.updater.state {
                    update::State::Idle | update::State::Checking => {
                        (icon::ARROWS_CLOCKWISE, p.ink)
                    }
                    update::State::UpToDate(_) | update::State::Opened(_) => {
                        (icon::CHECK_CIRCLE, p.direct.text)
                    }
                    update::State::NoUpdates => (icon::ARROWS_CLOCKWISE, p.ink),
                    update::State::Available(_) | update::State::Downloading { .. } => {
                        (icon::DOWNLOAD_SIMPLE, p.accent.text)
                    }
                    update::State::Failed(_) | update::State::DownloadFailed { .. } => {
                        (icon::WARNING, p.problem.text)
                    }
                };
                let click = self.updater.state.click();
                let label = format!("{glyph}  {}", self.updater.state.label(s));
                let item = egui::Button::new(RichText::new(label).color(color)).wrap();
                if ui
                    .add_enabled(click != update::Click::Nothing, item)
                    .clicked()
                {
                    check = Some(click);
                }
                let item = format!("{}  {}", icon::ARROW_SQUARE_OUT, s.website);
                website = ui.button(item).clicked();
            });
        match check {
            Some(update::Click::Check) => self.start_update_check(true),
            Some(update::Click::Install) => self.start_update_install(),
            Some(update::Click::Nothing) | None => {}
        }
        if website {
            open_url(update::WEBSITE);
        }
    }

    /// 更新用的服务器：和登记、订阅用同一个。设置里的自定义服务器填错时没有。
    fn update_job(&self) -> Option<update::Job> {
        self.server.server(self.s).ok().map(|server| update::Job {
            data_dir: self.data_dir.clone(),
            server,
        })
    }

    /// 后台查一次有没有新版本（`user` 是用户点的；自动检查失败不打扰用户）。
    fn start_update_check(&mut self, user: bool) {
        match self.update_job() {
            Some(job) => {
                self.updater
                    .start_check(Instant::now(), job, user, Arc::clone(&self.repaint));
            }
            None if user => {
                let why = self.server.server(self.s).err().unwrap_or_default();
                self.updater.state = update::State::Failed(why);
            }
            None => {}
        }
    }

    /// 下载新版本、核对、打开安装程序。
    fn start_update_install(&mut self) {
        if let Some(job) = self.update_job() {
            self.updater
                .start_install(job, self.s, Arc::clone(&self.repaint));
        }
    }

    fn in_session(&self) -> bool {
        !self.views.is_empty()
            || matches!(self.phase, HostPhase::Busy { .. })
            || self.files.active_transfers() > 0
    }

    fn update_prompt(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(package) = self.updater.prompt(self.in_session()) else {
            return;
        };
        let s = self.s;
        let title = s
            .update_notice
            .replace("{version}", &update::offer_caption(package));
        let details = format!(
            "{} {} · {}",
            s.update_current,
            update::version_caption(),
            super::files::size_text(package.size)
        );
        let screen = ctx.screen_rect().size();
        let m = theme::DialogMetrics::for_size(screen);
        let modal = egui::Modal::new(egui::Id::new("update-prompt"))
            .frame(m.frame(ctx, p))
            .show(ctx, |ui| {
                ui.set_width(m.content_width(screen, 408.));
                ui.spacing_mut().item_spacing.y = space::S8;
                if m.control_size() != ControlSize::Small {
                    ui.horizontal(|ui| {
                        let mut blue = *p;
                        blue.ink = p.accent.solid;
                        let _ = brand_mark(ui, &blue, space::S28);
                        ui.label(text("PeerDesk", font::SUBTITLE, Weight::Semibold));
                    });
                }
                egui::ScrollArea::vertical()
                    .max_height((screen.y - 184.).max(80.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.label(text(title, m.title, Weight::Semibold));
                        let _ = muted(ui, p, &details);
                        ui.label(text(s.update_prompt_hint, m.body, Weight::Regular));
                    });
                ui.add_space(m.gap);
                m.actions(ui, p, s.update_install, s.update_later)
            });
        if modal.inner || modal.should_close() {
            self.updater.dismiss_prompt();
        }
        if modal.inner {
            self.start_update_install();
        }
    }

    /// 取更新线程的结果，到了时间就自动查（登记之后、之后每 6 小时；有会话时不查）。
    fn poll_update(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if self.updater.poll(now, self.s) {
            ctx.request_repaint();
        }
        let registered = self.device_code.is_some();
        if !self.selftest && self.updater.auto_due(now, registered, self.in_session()) {
            self.start_update_check(false);
        }
        if self.updater.busy() {
            ctx.request_repaint_after(Duration::from_millis(200));
        } else {
            // 睡着时也要在下一次自动检查的时间醒来
            ctx.request_repaint_after(Duration::from_secs(60));
        }
    }

    /// 首页只提示下载和安装状态。用户推迟安装后，入口留在“更多”和“关于”。会话进行中不显示。
    fn update_notice(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        if self.in_session() {
            return;
        }
        let (signal, glyph, line, button) = match &self.updater.state {
            update::State::Available(_) => return,
            update::State::Downloading { .. } => (
                Signal::Direct,
                icon::DOWNLOAD_SIMPLE,
                self.updater.state.label(s),
                None,
            ),
            update::State::DownloadFailed { why, .. } => (
                Signal::Problem,
                icon::WARNING,
                s.update_download_failed.replace("{why}", why),
                Some(s.update_retry),
            ),
            update::State::Opened(_) => (
                Signal::Direct,
                icon::CHECK_CIRCLE,
                s.update_opened.to_owned(),
                Some(s.update_install),
            ),
            update::State::Idle
            | update::State::Checking
            | update::State::UpToDate(_)
            | update::State::NoUpdates
            | update::State::Failed(_) => return,
        };
        let mut clicked = false;
        notice(ui, p, signal, |ui, colors| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(glyph).size(font::ICON).color(colors.text));
                ui.label(text(&line, font::BODY, Weight::Semibold).color(colors.text));
                if let Some(label) = button {
                    clicked = primary_button(ui, p, label, ControlSize::Medium, true).clicked();
                }
            });
        });
        ui.add_space(space::S12);
        if clicked {
            self.start_update_install();
        }
    }

    /// 两列共用底板，由较高一列自然决定高度，不用记住上一帧的尺寸。
    fn home_column(ui: &mut egui::Ui, host: bool, add: impl FnOnce(&mut egui::Ui)) {
        let compact = ui.ctx().screen_rect().height() < 650.;
        let inset = if !host {
            0
        } else if ui.available_width() < 372. {
            16
        } else {
            24
        };
        let vertical = if !host {
            0
        } else if compact {
            12
        } else {
            20
        };
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(inset, vertical))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // 两列无缝衔接，列内图标与文字仍保留独立间距。
                ui.spacing_mut().item_spacing = egui::vec2(space::S8, space::S4);
                add(ui);
            });
    }

    /// 状态那一组下面的说明（现在是什么情况、怎么办）；正在被控时写明是谁，可以断开。
    fn host_status_detail(&mut self, ui: &mut egui::Ui, p: &Palette, badge: &HostBadge) {
        let s = self.s;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = space::S6;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = space::S6;
                ui.label(text(icon::INFO, font::SMALL, Weight::Regular).color(p.muted));
                ui.add(
                    egui::Label::new(text(badge.hint, font::SMALL, Weight::Regular).color(p.muted))
                        .wrap(),
                );
            });
            if self.server.server(s).is_err()
                && self.service.is_none()
                && link_button(ui, p, s.go_settings).clicked()
            {
                self.go_to_settings(SettingsGroup::Network);
            }
            if let HostPhase::Busy { addr, peer, .. } = &self.phase {
                let who = format!("{}  {addr}  {}", s.controller, short_fingerprint(peer));
                ui.horizontal(|ui| {
                    if danger_button(ui, p, s.disconnect, ControlSize::Small).clicked() {
                        if let Some(host) = &self.host {
                            host.kick();
                        }
                    }
                    ui.add(egui::Label::new(text(&who, font::SMALL, Weight::Regular)).truncate())
                        .on_hover_text(&who);
                });
            }
        });
    }

    /// 首页本机栏“这台电脑”：状态、设备码、密码（默认遮住）、允许别人连接的开关。
    fn this_pc_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        // 无人值守服务在跑：设备码是服务的，本程序不自己当被控端，也没有开关和临时密码
        let service = self
            .service
            .as_ref()
            .filter(|st| st.running)
            .map(|st| st.code);
        let mut on = self.phase.is_on();
        // 权限不全时不能开启被控（关闭总是可以）。
        let enabled = self.access.is_ok()
            && !matches!(self.phase, HostPhase::Stopping | HostPhase::Starting)
            && (self.host_ready() || self.phase.is_on());
        let mut toggled = false;
        let badge = match service {
            Some(_) => HostBadge {
                label: s.unattended,
                signal: Signal::Direct,
                hint: s.unattended_hint,
            },
            None if self.host_view_only
                && matches!(
                    self.phase,
                    HostPhase::Busy {
                        established: true,
                        ..
                    }
                ) =>
            {
                HostBadge {
                    label: s.host_view_only_active,
                    signal: Signal::Direct,
                    hint: s.host_view_only_hint,
                }
            }
            None => host_badge(
                &self.phase,
                self.server.server(s).is_ok(),
                self.host_ready(),
                s,
            ),
        };
        let code = service.unwrap_or(self.device_code);
        let waiting = service.is_some()
            || (self.phase.is_on() && self.server.server(s).is_ok() && !self.register_failed);
        Self::home_column(ui, true, |ui| {
            ui.horizontal(|ui| {
                ui.set_height(size::CONTROL_SMALL);
                let _ = dot(ui, p, badge.signal)
                    .on_hover_text(format!("{}  {}\n{}", badge.label, self.name, badge.hint));
                ui.label(text(s.this_pc, font::HEADING, Weight::Semibold));
                if service.is_none() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        toggled = toggle(ui, p, &mut on, s.allow_incoming, enabled)
                            .on_hover_text(s.allow_incoming)
                            .changed();
                        ui.add(
                            egui::Label::new(
                                text(s.allow_incoming, font::SMALL, Weight::Medium).color(p.muted),
                            )
                            .truncate(),
                        )
                        .on_hover_text(s.allow_incoming);
                    });
                }
            });
            if self.host_view_only && self.phase.is_on() {
                let _ =
                    pill(ui, p, s.view_only, Signal::Relay).on_hover_text(s.host_view_only_hint);
            }
            ui.add_space(space::S6);
            let _ = muted(ui, p, s.device_code);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S8;
                ui.set_min_height(size::CONTROL_LARGE);
                match code {
                    Some(code) => {
                        theme::local_code(ui, p, &format_code(code));
                        if theme::quiet_icon(ui, p, icon::COPY, s.copy_address).clicked() {
                            self.copy(ui, &code.to_string());
                        }
                    }
                    None if waiting => {
                        ui.add(egui::Spinner::new().size(font::ICON).color(p.muted));
                        let _ = muted(ui, p, s.code_pending);
                    }
                    None => {
                        ui.label(text("—", font::CODE_COMPACT, Weight::Semibold).color(p.muted));
                    }
                }
            });
            if let Some(password) = self
                .access
                .as_ref()
                .ok()
                .filter(|_| service.is_none())
                .and_then(Access::temporary)
                .map(str::to_owned)
            {
                ui.add_space(space::S6);
                let _ = muted(ui, p, s.temporary);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S4;
                    ui.set_min_height(size::CONTROL);
                    let shown = if self.password_visible_since.is_some() {
                        password.clone()
                    } else {
                        "•".repeat(password.chars().count())
                    };
                    theme::local_secret(ui, p, &shown);
                    let (eye, tip) = if self.password_visible_since.is_some() {
                        (icon::EYE_SLASH, s.hide_password)
                    } else {
                        (icon::EYE, s.show_password)
                    };
                    if theme::quiet_icon(ui, p, eye, tip).clicked() {
                        self.password_visible_since =
                            self.password_visible_since.is_none().then(Instant::now);
                    }
                    if theme::quiet_icon(ui, p, icon::COPY, s.copy_password).clicked() {
                        self.copy(ui, &password);
                    }
                    // 旧密码立即失效，已经连着的会话不受影响（说明写在悬停提示里，不弹窗）
                    let tip = format!("{} — {}", s.new_password, s.home_password_note);
                    if theme::quiet_icon(ui, p, icon::ARROWS_CLOCKWISE, &tip).clicked() {
                        self.renew_password();
                    }
                });
            } else if service.is_none() {
                ui.add_space(space::S12);
                let label = if self.access.is_ok() {
                    s.security_only
                } else {
                    s.access_locked
                };
                ui.label(
                    text(
                        format!("{}  {label}", icon::LOCK_SIMPLE),
                        font::BODY,
                        Weight::Medium,
                    )
                    .color(p.ink),
                );
                if link_button(ui, p, s.go_settings).clicked() {
                    self.go_to_settings(SettingsGroup::ThisPc);
                }
            }
            if !matches!(self.phase, HostPhase::Listening { .. })
                || self.server.server(s).is_err()
                || self.register_failed
            {
                self.host_status_detail(ui, p, &badge);
            }
        });
        if toggled {
            self.set_hosting(on);
        }
    }

    fn address_entry(&mut self, ui: &mut egui::Ui, p: &Palette) -> (bool, bool) {
        let s = self.s;
        let mut entered = false;
        let action = if self.form.addr.is_empty() {
            s.sc_paste
        } else {
            s.recent_clear
        };
        let (edit, clicked) = theme::target_input(ui, p, &mut self.form.addr, s.code_hint, action);
        if edit.changed() || (clicked && self.paste_or_clear_target()) {
            self.target_changed();
        }
        if edit.lost_focus() {
            if let Some(code) = peerdesk_core::signal::parse_code(self.form.addr.trim()) {
                self.form.addr = format_code(code);
            }
            if !clicked && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                entered = true;
            }
        }
        if std::mem::take(&mut self.focus_addr) {
            edit.request_focus();
        }
        (entered, edit.has_focus())
    }

    fn paste_or_clear_target(&mut self) -> bool {
        if !self.form.addr.is_empty() {
            self.form.addr.clear();
            self.focus_addr = true;
            return true;
        }
        let target = peerdesk_platform::read_clipboard_text()
            .ok()
            .flatten()
            .as_deref()
            .and_then(super::form::pasted_target);
        let Some(addr) = target else {
            self.form_error = Some(self.s.paste_no_target.to_owned());
            self.focus_addr = true;
            return false;
        };
        self.form.addr = addr;
        self.focus_addr = true;
        true
    }

    fn target_changed(&mut self) {
        self.form_error = None;
        self.password_error = None;
        self.form_password.clear();
        let known = self
            .book
            .devices()
            .iter()
            .map(|d| (d.addr.as_str(), d.pin.as_str()))
            .collect::<Vec<_>>();
        self.form.pin = super::form::saved_pin(&self.form.addr, &known, self.s).unwrap_or_default();
    }

    fn password_entry(&mut self, ui: &mut egui::Ui, p: &Palette, compact: bool) -> bool {
        let s = self.s;
        theme::field_label(ui, p, s.password, self.password_error.as_deref());
        let height = if compact {
            ControlSize::Medium
        } else {
            ControlSize::Large
        };
        let edit = theme::field(
            ui,
            p,
            &mut self.form_password,
            s.home_password_hint,
            true,
            height,
        );
        if edit.changed() {
            self.password_error = None;
        }
        if std::mem::take(&mut self.focus_password) {
            edit.request_focus();
        }
        edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    }

    /// 连接目标、操作类型和密码。点击和回车使用同一个选中的操作。
    /// 终端、文件各走自己的连接（见 `launch.rs`），不要求先开远程画面。
    fn connect_card(&mut self, ui: &mut egui::Ui, p: &Palette, title_size: f32) {
        let s = self.s;
        let mut submit = false;
        // 表单里填的这台设备上哪些功能已经开着：按钮显示“已打开”，点它是切到那个窗口
        let form_title = super::launch::title_of_device(self.form.addr.trim(), &self.form.pin, s)
            .unwrap_or_default();
        let open = self.open_snapshot().of(&form_title);
        let compact_height = self.panel_height < COMPACT_PANEL;
        Self::home_column(ui, false, |ui| {
            let width = ui.available_width();
            if !compact_height {
                // 窄列英文标题约为字号的 15 倍，随列宽收至 20 点，保持一行。
                let title_size = title_size.min((width / 15.).max(font::TITLE));
                ui.label(text(s.home_connect_title, title_size, Weight::Semibold).color(p.ink));
                ui.add_space(space::S8);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = space::S4;
                let compact = ui.available_width() < 390.;
                for (intent, glyph, label, tip) in [
                    (
                        Intent::Remote,
                        icon::DESKTOP,
                        s.remote_control,
                        s.remote_control,
                    ),
                    (
                        Intent::Files,
                        icon::FOLDER,
                        if width >= 500. {
                            s.fm_toolbar_files
                        } else {
                            s.row_files
                        },
                        s.files_after_connect,
                    ),
                    (
                        Intent::Terminal,
                        icon::TERMINAL_WINDOW,
                        s.row_terminal,
                        s.terminal_after_connect,
                    ),
                ] {
                    let response = nav_item(
                        ui,
                        p,
                        if compact { "" } else { glyph },
                        label,
                        self.connect_mode == intent,
                    );
                    if response.on_hover_text(tip).clicked() {
                        self.connect_mode = intent;
                    }
                }
            });
            ui.add_space(if compact_height {
                space::S4
            } else {
                space::S10
            });
            let (opened, label) = match self.connect_mode {
                Intent::Remote => (open.remote, s.remote_control),
                Intent::Files => (open.files, s.row_files),
                Intent::Terminal => (open.terminal, s.row_terminal),
            };
            let mut focused = false;
            let tall = width >= 380. && ui.ctx().screen_rect().width() > 740.;
            let height = if tall { 62. } else { 54. };
            let stroke = ui.painter().add(egui::Shape::Noop);
            let rect = egui::Frame::new()
                .fill(p.surface)
                .corner_radius(12)
                .inner_margin(if tall { 7 } else { 5 })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.x = 4.;
                    ui.horizontal(|ui| {
                        ui.set_height(height - if tall { 14. } else { 10. });
                        // 按实际按钮文字预留位置，避免英文箭头或已打开标记把右侧凭据推出边距。
                        let arrow = width > 380.;
                        let button = if opened {
                            ui.painter()
                                .layout_no_wrap(
                                    format!("{}  {label}", icon::CHECK),
                                    theme::font_id(ControlSize::Large.font(), Weight::Medium),
                                    p.ink,
                                )
                                .size()
                                .x
                                + 2. * ControlSize::Large.padding()
                        } else if arrow {
                            105.
                        } else {
                            82.
                        };
                        let w = (ui.available_width() - button - 4.).max(60.);
                        let entry = ui.allocate_ui_with_layout(
                            egui::vec2(w, 44.),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.set_width(w);
                                self.address_entry(ui, p)
                            },
                        );
                        submit |= entry.inner.0;
                        focused = entry.inner.1;
                        if opened {
                            submit |= open_button(ui, p, label, ControlSize::Large)
                                .on_hover_text(s.open_tip.replace("{name}", label))
                                .clicked();
                        } else {
                            let title = if arrow {
                                format!("{}  {}", s.connect, icon::ARROW_RIGHT)
                            } else {
                                s.connect.to_owned()
                            };
                            submit |= theme::connect_action(ui, p, &title, button, tall).clicked();
                        }
                    });
                })
                .response
                .rect;
            let border = if self.form_error.is_some() {
                p.problem.text
            } else if focused {
                p.link()
            } else {
                p.line_strong
            };
            ui.painter().set(
                stroke,
                egui::Shape::rect_stroke(
                    rect.expand(1.),
                    12,
                    egui::Stroke::new(
                        if focused { 3.0_f32 } else { 1.0_f32 },
                        border.gamma_multiply(if focused { 0.18 } else { 0.12 }),
                    ),
                    egui::StrokeKind::Outside,
                ),
            );
            ui.painter().rect_stroke(
                rect,
                12,
                egui::Stroke::new(1.0_f32, border),
                egui::StrokeKind::Inside,
            );
            if let Some(error) = self.form_error.as_ref() {
                ui.colored_label(p.problem.text, error);
            }
            // 即便当前选中了文件或终端，下面的最近连接仍可直接启动远程桌面。
            ui.add_space(if compact_height { space::S8 } else { space::S4 });
            // 文件和终端不会使用桌面编码选项，切回远程桌面时保留之前的选择。
            if self.connect_mode == Intent::Remote {
                ui.horizontal(|ui| {
                    latency_choice(ui, p, s, &mut self.low_latency_test, true);
                });
            } else {
                // 切换入口时不挪动下方的连接反馈或最近设备。
                ui.allocate_space(egui::vec2(0., space::S28));
            }
            self.connect_feedback(ui, p);
        });
        // 没填就点：错误显示在输入框标签处，光标放回输入框（按钮一直是能点的，不做“灰色提交”）
        if !submit {
            return;
        }
        if self.form.addr.trim().is_empty() {
            self.form_error = Some(s.err_need_target.to_owned());
            self.focus_addr = true;
            return;
        }
        let intent = self.connect_mode;
        if self.focus_if_open(&form_title, intent) {
            return;
        }
        if intent == Intent::Remote {
            self.launch.clear();
        } else {
            if self.reuse_session(intent) {
                return;
            }
            self.launch.set(&self.form.remembered(), intent);
        }
        if let Err(err) = self.form.target(s, self.server.server(s)) {
            self.form_error = Some(err);
            self.focus_addr = true;
        } else {
            self.focus_password = true;
        }
    }

    fn connection_prompt(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.focus_password {
            self.password_prompt = true;
        }
        if !self.password_prompt {
            return;
        }
        let s = self.s;
        let screen = ctx.screen_rect().size();
        let m = theme::DialogMetrics::for_size(screen);
        let compact = m.control_size() == ControlSize::Small;
        let modal = egui::Modal::new(egui::Id::new("connection-password"))
            .frame(m.frame(ctx, p))
            .show(ctx, |ui| {
                let width = m.content_width(screen, 388.);
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = if compact { space::S6 } else { space::S8 };
                let heading = text(s.home_connect_title, m.title, Weight::Semibold);
                if compact {
                    // 标题与右上角的关闭按钮争用空间，底部仍有取消，Esc 也保留。
                    ui.label(heading);
                } else {
                    ui.horizontal(|ui| {
                        ui.label(heading);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::quiet_icon(ui, p, icon::X, s.cancel).clicked() {
                                ui.close();
                            }
                        });
                    });
                }
                let mode = match self.connect_mode {
                    Intent::Remote => s.remote_control,
                    Intent::Files => s.row_files,
                    Intent::Terminal => s.row_terminal,
                };
                let face = theme::font_id(m.body, Weight::Regular);
                let suffix = format!(" · {mode}");
                let room = width
                    - ui.painter()
                        .layout_no_wrap(suffix.clone(), face.clone(), p.muted)
                        .size()
                        .x;
                let addr = theme::middle_ellipsis(ui, &self.form.addr, room.max(space::S48), face);
                ui.label(text(format!("{addr}{suffix}"), m.body, Weight::Regular).color(p.muted))
                    .on_hover_text(&self.form.addr);
                ui.add_space(space::S4);
                let enter = self.password_entry(ui, p, compact);
                theme::checkbox(
                    ui,
                    p,
                    &mut self.remember_password,
                    s.remember_password,
                    true,
                )
                .on_hover_text(s.remember_password_tip);
                if self.connect_mode == Intent::Remote {
                    ui.horizontal(|ui| {
                        latency_choice(ui, p, s, &mut self.low_latency_test, !compact);
                    });
                }
                ui.add_space(m.gap);
                m.actions(ui, p, s.connect, s.cancel) || enter
            });
        if modal.inner {
            self.connect_from_form();
            self.password_prompt = self.password_error.is_some();
        } else if modal.should_close() {
            self.password_prompt = false;
            self.form_password.clear();
            self.password_error = None;
            self.launch.clear();
            self.focus_addr = true;
        }
    }

    fn history_search(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let width = (ui.available_width() - space::S20).clamp(SEARCH_MIN_WIDTH, SEARCH_WIDTH);
        let search = ui
            .scope(|ui| {
                ui.visuals_mut().extreme_bg_color = p.bg;
                ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
                search_input(ui, p, &mut self.history_query, self.s, width)
            })
            .inner;
        if ui.memory(|m| m.top_modal_layer().is_some()) || egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        let shortcut = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F));
        if shortcut || self.focus_search {
            self.focus_search = false;
            theme::select_all(&search, &self.history_query);
        }
    }

    fn recent_filter_menu(&mut self, ui: &mut egui::Ui, p: &Palette, acts: &mut Vec<Act>) {
        let s = self.s;
        let filter = if self.history_filter == history::Filter::All {
            theme::quiet_icon(
                ui,
                p,
                icon::SLIDERS_HORIZONTAL,
                self.history_filter.label(s),
            )
        } else {
            let label = format!(
                "{}  {}",
                icon::SLIDERS_HORIZONTAL,
                self.history_filter.label(s)
            );
            secondary_button(ui, p, &label, ControlSize::Medium, true)
        };
        let _ = egui::Popup::menu(&filter).show(|ui| {
            ui.set_min_width(176.);
            theme::menu_spacing(ui);
            for option in history::Filter::ALL {
                let mark = if option == self.history_filter {
                    icon::CHECK
                } else {
                    "    "
                };
                let caption = format!("{mark}  {}", option.label(s));
                if ui
                    .selectable_value(&mut self.history_filter, option, caption)
                    .clicked()
                {
                    ui.close();
                }
            }
            ui.separator();
            let clear = format!("{}  {}", icon::TRASH, s.clear_all_recent);
            if ui
                .button(RichText::new(clear).color(p.problem.text))
                .clicked()
            {
                acts.push(Act::ClearHistory);
                ui.close();
            }
        });
    }

    /// 首页按连接时间展示。设备页保留分组与常驻筛选，优先展示在线设备。
    fn recent_section(&mut self, ui: &mut egui::Ui, p: &Palette, devices_tab: Option<Tab>) {
        let s = self.s;
        let now = unix_now();
        let all = match devices_tab {
            None | Some(Tab::Recent | Tab::Groups | Tab::Network) => {
                let all = self.book.recent(usize::MAX);
                if devices_tab.is_some() {
                    self.presence.online_first(all)
                } else {
                    all
                }
            }
            Some(Tab::Favorites) => self.presence.online_first(self.book.favorites()),
        };
        let total = all.len();
        let kept = history::filter_rows(&all, &self.history_query, self.history_filter, |d| {
            self.presence.status(d)
        });
        let shown = kept.len();
        let rows: Vec<history::Row> = kept
            .iter()
            .map(|(d, status)| history::row(d, status, now, s))
            .collect();
        let server_only = kept.iter().all(|(d, _)| d.via_server());
        drop(kept);
        drop(all);
        let mut acts: Vec<Act> = Vec::new();
        if let Some(why) = self.book.read_error() {
            let message = s.recent_read_failed.replace("{why}", why);
            notice(ui, p, Signal::Relay, |ui, colors| {
                ui.add(egui::Label::new(RichText::new(message).color(colors.text)).wrap());
            });
            ui.add_space(space::S8);
        }
        let content = history::content(total, shown);
        let on_devices_page = devices_tab.is_some();
        if total > 0 || !on_devices_page {
            let stacked = ui.available_width() < 600. && total > 0;
            ui.horizontal(|ui| {
                ui.set_min_height(size::CONTROL);
                if on_devices_page {
                    self.device_count(ui, p, &rows, total, server_only);
                } else {
                    ui.label(text(s.recent_title, font::HEADING, Weight::Semibold));
                    if total > 0 {
                        let _ = muted(ui, p, &history::count_text(total, shown, s));
                    }
                }
                if total == 0 || (stacked && !on_devices_page) {
                    return;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = space::S12;
                    if on_devices_page {
                        let options = history::Filter::ALL.map(|f| (f, f.label(s)));
                        let _ = segmented(ui, p, &mut self.history_filter, &options);
                    } else {
                        self.recent_filter_menu(ui, p, &mut acts);
                    }
                    if !stacked {
                        self.history_search(ui, p);
                    }
                });
            });
            if stacked {
                ui.horizontal(|ui| {
                    if !on_devices_page {
                        self.recent_filter_menu(ui, p, &mut acts);
                    }
                    self.history_search(ui, p);
                });
            }
            ui.add_space(space::S6);
        }
        // 点了“查看原因”的离线设备：说明原因和办法
        if let Some(device) = self.reason_of.and_then(|id| self.book.device(id)) {
            let (cause, fix) = super::presence::offline_note(device.last_seen, now, s);
            let message = format!("{}：{cause}{fix}", device.title());
            let mut close = false;
            notice(ui, p, Signal::Idle, |ui, colors| {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(message).color(colors.text)).wrap());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = link_button(ui, p, s.power_dismiss).clicked();
                    });
                });
            });
            ui.add_space(space::S8);
            if close {
                self.reason_of = None;
            }
        }
        match content {
            history::Content::Empty if devices_tab.is_some() => {
                let tab = devices_tab.unwrap_or(Tab::Recent);
                ui.add_space(((self.panel_height - 222.) * 0.4).max(space::S12));
                ui.vertical_centered(|ui| {
                    let favorites = tab == Tab::Favorites;
                    let glyph = if favorites {
                        icon::STAR
                    } else {
                        icon::CLOCK_COUNTER_CLOCKWISE
                    };
                    ui.label(text(glyph, font::ICON_HERO, Weight::Regular).color(p.link()));
                    ui.label(text(tab.label(s), font::SUBTITLE, Weight::Semibold));
                    let _ = muted(ui, p, tab.empty(s));
                    ui.add_space(space::S12);
                    let recent = favorites && !self.book.devices().is_empty();
                    let label = if recent { s.recent_title } else { s.connect };
                    if primary_button(ui, p, label, ControlSize::Medium, true).clicked() {
                        if recent {
                            self.tab = Tab::Recent;
                        } else {
                            self.page = Page::Home;
                            self.connect_mode = Intent::Remote;
                            self.focus_addr = true;
                        }
                    }
                });
            }
            history::Content::Empty => {
                Self::list_frame(ui, p, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(space::S24);
                        let (rect, _) = ui.allocate_exact_size(
                            egui::Vec2::splat(space::S44),
                            egui::Sense::hover(),
                        );
                        ui.painter()
                            .circle_filled(rect.center(), space::S44 / 2., p.accent.soft);
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            icon::CLOCK_COUNTER_CLOCKWISE,
                            theme::font_id(space::S24, Weight::Regular),
                            p.link(),
                        );
                        ui.add_space(space::S6);
                        ui.label(text(s.recent_empty_title, font::BODY, Weight::Semibold));
                        ui.add_space(space::S4);
                        let _ = muted(ui, p, s.recent_empty_body);
                        ui.add_space(space::S24);
                    });
                });
            }
            history::Content::NoMatch => {
                if on_devices_page {
                    ui.add_space(((self.panel_height - 262.) * 0.4).max(space::S8));
                }
                let clear = ui
                    .vertical_centered(|ui| {
                        ui.add_space(space::S12);
                        ui.label(
                            text(icon::MAGNIFYING_GLASS, font::ICON_HERO, Weight::Regular)
                                .color(p.muted),
                        );
                        ui.label(text(s.recent_no_match, font::SUBTITLE, Weight::Medium));
                        link_button(ui, p, s.recent_clear_filters).clicked()
                    })
                    .inner;
                if clear {
                    self.history_query.clear();
                    self.history_filter = history::Filter::All;
                }
            }
            history::Content::List if !on_devices_page && ui.available_width() < 480. => {
                let height = self.panel_height - (ui.cursor().top() - ui.min_rect().top());
                let snapshot = self.open_snapshot();
                recent_cards::grid(
                    ui,
                    p,
                    s,
                    &rows,
                    height,
                    |id| self.open_of(&snapshot, id),
                    &mut acts,
                );
            }
            history::Content::List => {
                // 列表占满页面剩下的高度（至少放得下几行），自己滚动；卡片和标题行不动
                let used = ui.cursor().top() - ui.min_rect().top();
                let wide = ui.available_width() >= HISTORY_WIDE;
                let reserve = if wide { device_list::HEADER } else { 0. };
                let height = super::home::whole_rows(
                    self.panel_height - used - 2.0 * size::LINE - reserve,
                    size::DEVICE_ROW,
                    LIST_MIN_HEIGHT,
                );
                let snapshot = self.open_snapshot();
                // 首页不打开分组菜单，避免每帧复制整个分组树。
                let groups = if on_devices_page {
                    self.book.group_list()
                } else {
                    Vec::new()
                };
                let devices: std::collections::HashMap<_, _> = if on_devices_page {
                    self.book.devices().iter().map(|d| (d.id, d)).collect()
                } else {
                    std::collections::HashMap::new()
                };
                Self::list_frame(ui, p, |ui| {
                    if wide {
                        device_list::header(ui, p, s);
                    }
                    // 滚动条只用右侧预留的 12 点空白。筛选结果变多时列仍与表头对齐。
                    ui.spacing_mut().scroll = egui::style::ScrollStyle {
                        bar_width: space::S8,
                        floating_width: space::S4,
                        floating_allocated_width: 0.,
                        foreground_color: true,
                        dormant_handle_opacity: 0.60,
                        active_handle_opacity: 0.75,
                        interact_handle_opacity: 1.,
                        ..egui::style::ScrollStyle::thin()
                    };
                    egui::ScrollArea::vertical()
                        .id_salt(("device-list", devices_tab))
                        .max_height(height)
                        .auto_shrink([false, true])
                        .show_rows(ui, size::DEVICE_ROW, rows.len(), |ui, range| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for row in rows.iter().skip(range.start).take(range.len()) {
                                ui.push_id(row.id, |ui| {
                                    let menu =
                                        devices.get(&row.id).map(|d| (*d, groups.as_slice()));
                                    let open = self.open_of(&snapshot, row.id);
                                    history_row(ui, p, s, row, (wide, open), menu, &mut acts);
                                });
                            }
                        });
                });
            }
        }
        for act in acts {
            self.apply(ui, act);
        }
    }

    /// 最近连接列表的外框。
    fn list_frame<R>(ui: &mut egui::Ui, p: &Palette, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
        egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(size::LINE, p.line))
            .corner_radius(radius::PANEL)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                add(ui)
            })
            .inner
    }

    /// 清空、删除最近连接之后的提示条（带“撤销”，5 秒内有效）。
    fn show_history_undo(&mut self, ctx: &egui::Context, p: &Palette) {
        let now = Instant::now();
        let Some(undo) = self.history_undo.as_ref().filter(|u| u.live(now)) else {
            self.history_undo = None;
            return;
        };
        let (message, remaining) = (undo.message.clone(), undo.remaining(now));
        // 操作条在页脚中间的空位，长设备名不能把撤销按钮挤出窗口。
        let mut restore = false;
        egui::Area::new(egui::Id::new("history-undo"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0., -space::S4))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                restore = theme::undo_bar(ui, p, &message, self.s.undo).clicked();
            });
        ctx.request_repaint_after(remaining.min(Duration::from_millis(250)));
        if restore {
            if let Some(undo) = self.history_undo.take() {
                if let Err(e) = self.book.restore_history(undo.saved(), unix_now()) {
                    self.book_error = Some(book_error(&e, self.s));
                }
            }
        }
    }

    /// 设备页的页签（最近、收藏、分组、同一网络），分组页右边多一个“新建分组”。
    fn device_tabs(&mut self, ui: &mut egui::Ui, p: &Palette, acts: &mut Vec<Act>) {
        let s = self.s;
        for tab in Tab::ALL {
            if nav_item(ui, p, "", tab.label(s), self.tab == tab).clicked() && self.tab != tab {
                self.tab = tab;
                self.editing = None;
                self.book_error = None;
            }
        }
        if self.tab == Tab::Groups {
            let label = format!("{}  {}", icon::PLUS, s.new_group);
            if secondary_button(ui, p, &label, ControlSize::Small, true).clicked() {
                acts.push(Act::Edit(Editing::NewGroup { parent: None }));
            }
        }
    }

    /// 设备页：设备簿（最近、收藏、分组、同一网络）。
    fn devices_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.set_max_width(ui.available_width().min(PAGE_MAX_WIDTH));
        if ui.available_height() > 0. {
            let stacked = ui.available_width() < 560.;
            let title_size = page_title_size(ui.available_width(), self.panel_height);
            ui.horizontal(|ui| {
                ui.label(text(self.s.devices_title, title_size, Weight::Semibold));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = format!("{}  {}", icon::PLUS, self.s.new_connection);
                    let size = if stacked {
                        ControlSize::Medium
                    } else {
                        ControlSize::Large
                    };
                    if primary_button(ui, p, &label, size, true).clicked() {
                        self.page = Page::Home;
                        self.connect_mode = Intent::Remote;
                        self.focus_addr = true;
                    }
                    if !stacked {
                        ui.add_space(space::S8);
                        latency_choice(ui, p, self.s, &mut self.low_latency_test, false);
                    }
                });
            });
            if stacked {
                ui.horizontal(|ui| {
                    latency_choice(ui, p, self.s, &mut self.low_latency_test, false)
                });
            }
            ui.add_space(space::S12);
        }
        // 短窗已经在外层滚动。常规窗口的分组和同一网络需要独立的滚动区。
        if self.panel_height < SHORT_PANEL || matches!(self.tab, Tab::Recent | Tab::Favorites) {
            self.devices_section(ui, p);
        } else {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| self.devices_section(ui, p));
        }
    }

    /// 传输页：所有传输任务的列表（和粘贴文件的进度窗口、文件管理里是同一份数据），右上角开文件管理。
    fn transfers_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.set_max_width(ui.available_width().min(PAGE_MAX_WIDTH));
        let s = self.s;
        let title_size = page_title_size(ui.available_width(), self.panel_height);
        let compact = self.panel_height < COMPACT_PANEL;
        ui.horizontal_wrapped(|ui| {
            ui.set_min_height(size::NAV_ITEM);
            ui.label(text(s.transfer_history, title_size, Weight::Semibold));
            if self.files.has_transfers() && self.can_open_files() {
                // 英文操作在最窄窗口可能紧贴标题，给完整按钮另起一行。
                let size = ControlSize::Medium;
                let label = ui.painter().layout_no_wrap(
                    s.open_files.to_owned(),
                    theme::font_id(size.font(), Weight::Regular),
                    p.ink,
                );
                if ui.available_rect_before_wrap().width() < label.size().x + 2. * size.padding() {
                    ui.end_row();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if secondary_button(ui, p, s.open_files, size, true).clicked() {
                        self.open_file_manager();
                    }
                });
            }
        });
        if !compact {
            ui.add_space(space::S12);
        }
        if self.files.has_transfers() {
            self.files.transfers_list(ui, p);
            return;
        }
        let start = TransferStart::choose(self.can_open_files(), !self.book.devices().is_empty());
        let (hint, action) = match start {
            TransferStart::Files => (s.xfer_ready, s.open_files),
            TransferStart::Devices => (s.xfer_pick_hint, s.xfer_pick),
            TransferStart::Connect => (s.xfer_connect_hint, s.connect),
        };
        ui.add_space(((ui.available_height() - 206.) * 0.42).max(0.));
        ui.vertical_centered(|ui| {
            if !compact {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(184., 64.), egui::Sense::hover());
                home_art::transfer_path(ui.painter(), rect.min, p);
                ui.add_space(space::S8);
            }
            ui.label(text(s.xfer_none, font::HEADING, Weight::Semibold));
            let _ = muted(ui, p, hint);
            ui.add_space(space::S12);
            if theme::primary_button_width(ui, p, action, ControlSize::Large, true, 162.).clicked()
            {
                match start {
                    TransferStart::Files => self.open_file_manager(),
                    TransferStart::Devices => {
                        self.page = Page::Devices;
                        self.tab = Tab::Recent;
                    }
                    TransferStart::Connect => {
                        self.page = Page::Home;
                        self.focus_addr = true;
                    }
                }
            }
        });
    }

    fn new(ctx: &egui::Context, s: &'static Strings, lock: Option<std::fs::File>) -> Self {
        let fonts = theme::install(ctx);
        let data_dir = default_data_dir();
        let appearance = Appearance::load(&data_dir);
        appearance.apply(ctx);
        theme::restore_motion(ctx, &data_dir);
        let fingerprint = Identity::load_or_create(&data_dir)
            .map(|id| to_hex(&id.fingerprint()))
            .map_err(|e| format!("{}：{e}", s.err_identity));
        let access = Access::load(&data_dir, &crate::keychain::HOST, s);
        let saved_passwords = SavedPasswords::new(&data_dir, &crate::keychain::SAVED);
        let editor = Editor::new(access.as_ref().map_or(Mode::Temporary, |a| a.mode));
        let status = if access.is_ok() {
            Status::info(s.ready)
        } else {
            Status::error(s.access_locked)
        };
        // 上次崩溃了：服务器设置读不出或无效时跳过报告，不能改发给其他服务器。
        let server = ServerSettings::try_load(&data_dir);
        let destination = server
            .as_ref()
            .ok()
            .and_then(|config| config.server(s).ok());
        crate::crashreport::upload_in_background(&data_dir, destination);
        let ctx2 = ctx.clone();
        let ctx3 = ctx.clone();
        let term_host = super::terminal::host::install(&data_dir);
        let host_view_only = super::host_view_only::enabled(&data_dir);
        if host_view_only {
            term_host.set_enabled(false);
        }
        let mut terminal = super::terminal_window::TerminalWindow::new(
            s,
            Arc::new(move || ctx3.request_repaint()),
            fonts.system_cjk.is_none(),
        );
        // PEERDESK_GUI_TERM=live|reconnecting|refused|exited|picker：启动就打开终端（截图用）
        if let Some(scenario) = std::env::var(TERM_ENV)
            .ok()
            .and_then(|v| super::terminal_window::Preview::parse(&v))
        {
            let bytes = std::env::var_os(TERM_DATA_ENV)
                .and_then(|p| std::fs::read(p).ok())
                .unwrap_or_default();
            terminal.preview(scenario, &bytes, ctx.style().visuals.dark_mode);
        }
        let (bg, tray_status) = Background::new(ctx, s, &data_dir, lock);
        let status = tray_status.unwrap_or(status);
        let auto_host = !data_dir.join(HOST_OFF_FILE).exists();
        let diag_records = crate::diag_record::enabled(&data_dir);
        let log_upload = crate::sessionlog::enabled(&data_dir);
        // PEERDESK_GUI_PREVIEW_MAC=15：在任何系统上预览 macOS 15 的授权引导（截图、设计评审用）
        let preview = std::env::var(PREVIEW_MAC_ENV)
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok());
        let preview_mac = preview.is_some();
        let os = preview.map_or_else(peerdesk_platform::current_os, |major| Os::MacOs {
            major,
            minor: 0,
        });
        let perms = if preview_mac {
            peerdesk_platform::PermissionStatus {
                screen_capture: false,
                input_injection: false,
            }
        } else {
            peerdesk_platform::check_permissions()
        };
        let book = Book::load(&data_dir, unix_now());
        // 一条连接记录都没有：光标直接放进设备码输入框
        let focus_addr = book.recent(1).is_empty();
        Self {
            s,
            book,
            presence: super::presence::Board::new(),
            watcher: None,
            watched: Vec::new(),
            tab: match std::env::var(TAB_ENV).as_deref() {
                Ok("favorites") => Tab::Favorites,
                Ok("groups") => Tab::Groups,
                Ok("network") => Tab::Network,
                Ok(_) | Err(_) => Tab::Recent,
            },
            editing: None,
            book_error: None,
            menu_open: None,
            removal: None,
            focus_addr,
            connect_mode: Intent::Remote,
            low_latency_test: false,
            focus_password: false,
            password_prompt: false,
            server: server.unwrap_or_default(),
            host_view_only,
            confirm_view_only: false,
            device_code: std::env::var(CODE_DEMO_ENV)
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            register_failed: false,
            net: None,
            os,
            guide: guide(os, perms),
            guide_checked: Instant::now(),
            data_dir,
            fingerprint,
            access,
            editor,
            port: DEFAULT_PORT.to_string(),
            host: None,
            phase: HostPhase::Off,
            addrs: lan_addresses(),
            form: ConnectForm::default(),
            form_password: String::new(),
            remember_password: true,
            saved_passwords,
            views: Vec::new(),
            files: {
                // PEERDESK_GUI_FILES=1：启动就打开文件管理（截图用）
                let mut w = super::files_window::FilesWindow::new(default_data_dir(), s);
                w.open = std::env::var_os("PEERDESK_GUI_FILES").is_some();
                w
            },
            launch: super::launch::Launch::default(),
            focus_queue: Vec::new(),
            terminal,
            term_host,
            serial: 0,
            status,
            selftest: std::env::var_os(SELFTEST_ENV).is_some(),
            selftest_connect: std::env::var_os(SELFTEST_ENV).is_some_and(|v| v != "host"),
            repaint: Arc::new(move || ctx2.request_repaint()),
            page: match std::env::var(PAGE_ENV).as_deref() {
                Ok("devices") => Page::Devices,
                Ok("transfers" | "files") => Page::Transfers,
                Ok("settings" | "access" | "network-settings" | "about") => Page::Settings,
                Ok("permissions") => Page::Permissions,
                Ok(_) | Err(_) => Page::Home,
            },
            settings_group: match std::env::var(PAGE_ENV).as_deref() {
                Ok("access") => SettingsGroup::ThisPc,
                Ok("network-settings") => SettingsGroup::Network,
                Ok("about") => SettingsGroup::About,
                _ => SettingsGroup::General,
            },
            // 密码默认遮住（1.0 设计），旁边的按钮可以显示
            password_visible_since: None,
            toast: None,
            form_error: None,
            password_error: None,
            status_text: String::new(),
            status_since: Instant::now(),
            perms,
            preview_mac,
            appearance,
            auto_host,
            diag_records,
            log_upload,
            service: None,
            service_checked: None,
            name: crate::local::device_name(),
            font_fallback_missing: fonts.system_cjk.is_none(),
            bg,
            history_query: std::env::var("PEERDESK_GUI_SEARCH").unwrap_or_default(),
            history_filter: history::Filter::All,
            history_undo: None,
            reason_of: None,
            focus_search: false,
            relay_policy: super::settings::RelayPolicy::load(&default_data_dir()),
            updater: update::Updater::new(Instant::now(), update::Ours::current()),
            lang_choice: LangChoice::of(saved_lang(&default_data_dir())),
            panel_height: 600.0,
            presence_demo: std::env::var_os(PRESENCE_DEMO_ENV).is_some(),
        }
    }

    /// 只开了终端、文件的连接，用到它的窗口都关了就断开（不留着没人用的连接）。
    fn close_idle_quiet(&mut self) {
        let quiet: Vec<usize> = self
            .views
            .iter()
            .enumerate()
            .filter(|(_, (v, _))| v.is_quiet())
            .map(|(i, _)| i)
            .collect();
        let list: Vec<Quiet<'_>> = quiet
            .iter()
            .filter_map(|i| self.views.get(*i))
            .map(|(v, _)| Quiet {
                title: v.title(),
                purpose: v.purpose(),
            })
            .collect();
        let mut files = self.files.devices();
        files.extend(
            self.views
                .iter()
                .filter(|(v, _)| v.keeps_file_session())
                .map(|(v, _)| v.title().to_owned()),
        );
        let idle = super::launch::idle(&list, &self.terminal.devices(), &files);
        let gone: Vec<usize> = idle.iter().filter_map(|i| quiet.get(*i).copied()).collect();
        // 从后往前删，下标不乱；丢掉 Viewer 就断开连接
        for i in gone.into_iter().rev() {
            let (mut viewer, _) = self.views.remove(i);
            viewer.stop();
        }
    }

    fn host_ready(&self) -> bool {
        self.guide.ready
            || (self.host_view_only
                && self.perms.screen_capture
                && matches!(self.os, Os::MacOs { .. } | Os::Windows | Os::LinuxX11))
    }

    fn start_hosting(&mut self) {
        let s = self.s;
        let port = match parse_port(&self.port, s) {
            Ok(port) => port,
            Err(e) => return self.status = Status::error(e),
        };
        // 自己的服务器填错了：照常开启（同一网络里能用 IP 连），说清楚没有设备码的原因
        let (server, problem) = match self.server.server(s) {
            Ok(server) => (Some(server), None),
            Err(e) => (None, Some(e)),
        };
        self.device_code = None;
        self.register_failed = false;
        let config = HostConfig {
            port,
            data_dir: self.data_dir.clone(),
            server,
            fps: 60,
        };
        let Ok(access) = &self.access else {
            self.status = Status::error(s.access_locked);
            return;
        };
        self.host = Some(start_host_with(
            config,
            access.auth(),
            self.host_view_only,
            Arc::clone(&self.repaint),
        ));
        self.phase = HostPhase::Starting;
        self.status = problem.map_or_else(|| Status::info(s.host_starting), Status::error);
        self.addrs = lan_addresses();
    }

    fn stop_hosting(&mut self) {
        if let Some(host) = &self.host {
            host.stop();
            self.phase = HostPhase::Stopping;
        }
    }

    fn connect(&mut self, target: Target, remember: Option<Remember>) {
        // 点“终端”“文件”来的：只要这个窗口，连接也不要画面（被控端不采集、不编码）
        let intent = remember
            .as_ref()
            .map_or(Intent::Remote, |r| self.launch.take_for(&r.addr));
        let password = self.form_password.clone();
        self.start_session(target, password, intent, remember, true);
    }

    /// 连一次 `target`，用途按 `intent`。终端、文件的连接替掉同一台设备上已经结束的同一用途的会话
    /// （窗口按标题认会话，留着结束的会认错）。
    fn start_session(
        &mut self,
        target: Target,
        password: String,
        intent: Intent,
        remember: Option<Remember>,
        show: bool,
    ) {
        self.serial += 1;
        let title = super::launch::title_of(&target);
        if let Some(tool) = intent.tool() {
            self.views.retain_mut(|(v, _)| {
                let stale = v.title() == title
                    && tool.serves(v.purpose())
                    && !super::launch::alive(v.phase());
                if stale {
                    v.stop();
                }
                !stale
            });
        }
        // 重启对方电脑后自动连回要用的：原来的目标、用途和连接时用的密码（保存的密码，或者这次填的）
        let again: Box<dyn Fn() -> super::session::ViewHandle> = {
            let (target, password, purpose) = (target.clone(), password.clone(), intent.purpose());
            let (dir, repaint) = (self.data_dir.clone(), Arc::clone(&self.repaint));
            let relay = self.relay_policy;
            // 当前会话和重连固定使用同一选择。已有窗口、终端和文件连接不受影响。
            let mode = match intent {
                Intent::Remote => super::session::ViewMode::with_low_latency(self.low_latency_test),
                Intent::Terminal | Intent::Files => super::session::ViewMode::default(),
            };
            Box::new(move || {
                start_view_in_mode(
                    purpose,
                    target.clone(),
                    &password,
                    dir.clone(),
                    relay,
                    Arc::clone(&repaint),
                    mode.clone(),
                )
            })
        };
        let handle = again();
        // 进度和失败原因显示在连接表单下面（见 `connect_feedback`），不再另外写一条状态；
        // 只开终端、文件的连接没有观看窗口，进度和失败原因由它的窗口自己说
        self.form_error = None;
        self.password_error = None;
        let book_addr = remember.as_ref().map(|r| r.addr.clone());
        let mut viewer = Viewer::with_purpose(self.serial, title.clone(), handle, intent.purpose())
            .with_origin(super::launch::Origin { target, password });
        viewer.set_reconnect(again, book_addr);
        self.views.push((viewer, remember));
        if show {
            self.open_tool(intent, &title);
        }
    }

    /// 打开 `intent` 对应的窗口（远程控制是观看窗口，自己会开，这里什么都不做）。
    fn open_tool(&mut self, intent: Intent, title: &str) {
        match intent.tool() {
            Some(Tool::Terminal) => self.terminal.open_for(title),
            Some(Tool::Files) => self.files.open_for(title),
            None => {}
        }
    }

    /// 已有的会话（给 [`super::launch::plan`] 看）。
    fn known(&self) -> Vec<Known<'_>> {
        self.views
            .iter()
            .map(|(v, _)| Known {
                title: v.title(),
                purpose: v.purpose(),
                alive: super::launch::alive(v.phase()),
            })
            .collect()
    }

    /// 点“终端”“文件”时，这台设备上已经有这个用途的连接就用它（不再连一次），打开窗口。
    /// 用了现成的返回 `true`。
    fn reuse_session(&mut self, intent: Intent) -> bool {
        let Ok(target) = self.form.target(self.s, self.server.server(self.s)) else {
            return false;
        };
        let title = super::launch::title_of(&target);
        if matches!(
            super::launch::plan(intent, &title, &self.known()),
            Plan::Reuse(_)
        ) {
            self.open_tool(intent, &title);
            return true;
        }
        false
    }

    /// 远程画面窗口里点了“终端”“文件”：这台设备已经有这个用途的连接就用它，没有就按画面会话的
    /// 连接信息另连一条不要画面的（各走各的连接，不挤画面的流量）。
    fn open_beside(&mut self, title: &str, origin: Option<super::launch::Origin>, intent: Intent) {
        self.ensure_beside(title, origin, intent, true);
    }

    /// 同 [`Self::open_beside`]，`show` 为假时只保证连接在、不弹窗口（粘贴文件走文件通道，进度在传输窗口里）。
    /// 返回连接是不是已经有（或刚开始连）：没有原画面会话的连接信息、连不了时为假。
    fn ensure_beside(
        &mut self,
        title: &str,
        origin: Option<super::launch::Origin>,
        intent: Intent,
        show: bool,
    ) -> bool {
        let plan = super::launch::plan(intent, title, &self.known());
        match (plan, origin) {
            (Plan::Connect, Some(o)) => {
                self.start_session(o.target, o.password, intent, None, show);
                true
            }
            (Plan::Connect, None) => {
                if show {
                    self.open_tool(intent, title);
                }
                false
            }
            (Plan::Reuse(_), _) => {
                if show {
                    self.open_tool(intent, title);
                }
                true
            }
        }
    }

    fn connect_from_form(&mut self) {
        self.password_error = None;
        match self.form.target(self.s, self.server.server(self.s)) {
            Ok(mut target) => {
                if let Err(e) = super::form::require_password(&self.form_password, self.s) {
                    self.password_error = Some(e);
                    self.focus_password = true;
                    return;
                }

                if let Target::Device { account, .. } = &mut target {
                    account.clone_from(&self.server.account);
                }
                let pin = match target {
                    Target::Addr { .. } => self.form.pin.clone(),
                    Target::Device { .. } => String::new(),
                };
                let remember = Some(Remember {
                    addr: self.form.remembered(),
                    pin,
                    password: self.remember_password.then(|| self.form_password.clone()),
                });
                self.connect(target, remember);
            }
            Err(e) => {
                // 表单的错误就近显示在连接按钮下面
                self.form_error = Some(e.clone());
                self.status = Status::error(e);
            }
        }
    }

    /// 在线状态：服务器或者要关注的设备变了就换订阅，取走订阅的事件，把“最后在线”存进设备簿。
    /// 订阅有自己的连接，不管被控端开没开（见 `session::start_watch`）。
    fn poll_presence(&mut self, ctx: &egui::Context) {
        let now = unix_now();
        // 自测（CI 截图）不连服务器
        if !self.selftest {
            match self.server.server(self.s) {
                Err(why) => {
                    self.watcher = None;
                    self.presence.set_no_server(Some(why));
                }
                Ok(server) => {
                    if self.watcher.as_ref().is_none_or(|(_, on)| *on != server) {
                        self.presence.set_no_server(None);
                        self.presence.restart();
                        let handle =
                            start_watch(self.data_dir.clone(), server, Arc::clone(&self.repaint));
                        // 换了服务器：要关注的设备要重新发给新的订阅
                        self.watched.clear();
                        self.watcher = Some((handle, server));
                    }
                }
            }
        }
        let wanted = self.book.watch_list();
        if wanted != self.watched {
            if let Some((handle, _)) = &self.watcher {
                handle.set(&wanted);
            }
            self.presence.set_watched(&wanted);
            self.watched = wanted;
        }
        if self.presence_demo {
            let states: Vec<_> = self
                .watched
                .iter()
                .enumerate()
                .map(|(i, id)| (*id, i % 3 != 2))
                .collect();
            self.presence.demo(&states);
        }
        let events = self
            .watcher
            .as_ref()
            .map(|(handle, _)| handle.poll())
            .unwrap_or_default();
        let mut seen = Vec::new();
        for event in events {
            seen.extend(self.presence.apply(event, now));
        }
        seen.extend(self.presence.tick(now));
        for (id, at) in seen {
            if let Err(e) = self.book.set_last_seen(&id, at) {
                self.book_error = Some(book_error(&e, self.s));
            }
        }
        // 设备一直在线时每隔一阵把“最后在线”往后推，界面空闲时也要醒来
        ctx.request_repaint_after(Duration::from_secs(60));
    }

    fn poll_host(&mut self) {
        let events = self.host.as_ref().map(HostHandle::poll).unwrap_or_default();
        for event in events {
            if let HostEvent::Registered { code, .. } = event {
                self.device_code = Some(code);
                self.register_failed = false;
            }
            if let HostEvent::RegisterFailed(_) = &event {
                self.register_failed = true;
            }
            if let HostEvent::Network(report) = &event {
                self.net = Some(report.clone());
            }
            // 对方要重启、关闭这台电脑：让电脑前的人看到（窗口里的提示，加系统通知——窗口可能收在托盘里）
            if let HostEvent::PowerRequested { action, peer } = &event {
                let text = match action {
                    peerdesk_core::proto::PowerAction::Restart => self.s.power_notice_restart,
                    peerdesk_core::proto::PowerAction::Shutdown => self.s.power_notice_shutdown,
                }
                .replace("{who}", peer);
                let _ = super::tray::notify("PeerDesk", &text);
                self.toast = Some((text, Instant::now()));
            }
            let (phase, status) = self.phase.apply(&event, self.s);
            self.phase = phase;
            if self.host_view_only && matches!(event, HostEvent::Established) {
                self.status = Status::info(self.s.host_view_only_active);
            } else if let Some(status) = status {
                self.status = status;
            }
            if self.phase == HostPhase::Off {
                self.host = None;
                self.device_code = None;
            }
            if self.selftest {
                if let HostPhase::Listening { port, .. } = self.phase {
                    self.selftest = false;
                    if !self.selftest_connect {
                        continue;
                    }
                    let target = Target::Addr {
                        addr: SocketAddr::from(([127, 0, 0, 1], port)),
                        pin: None,
                    };
                    if let Ok(access) = &self.access {
                        self.start_session(
                            target,
                            access.self_password().to_owned(),
                            Intent::Remote,
                            None,
                            true,
                        );
                    }
                }
            }
        }
    }

    /// 权限向导：每秒重新检查一次权限，用户在系统设置里打开开关后这里立刻变成打勾。
    fn permission_guide(&mut self, ui: &mut egui::Ui, p: &Palette) {
        self.refresh_permissions(ui.ctx());
        if self.guide.steps.is_empty() || self.host_ready() {
            return;
        }
        // macOS：首页只放一条提示，点进专门的引导页（有示意图和分步操作）
        if matches!(self.os, Os::MacOs { .. }) {
            notice(ui, p, Signal::Relay, |ui, _| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(icon::SHIELD_WARNING)
                            .size(font::ICON_LARGE)
                            .color(p.relay.text),
                    );
                    ui.label(text(self.s.perm_banner, font::BODY, Weight::Semibold));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, p, self.s.perm_start, ControlSize::Medium, true)
                            .clicked()
                        {
                            self.page = Page::Permissions;
                        }
                    });
                });
            });
            ui.add_space(space::S12);
            return;
        }
        notice(ui, p, Signal::Relay, |ui, _| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icon::SHIELD_WARNING)
                        .size(font::ICON)
                        .color(p.relay.text),
                );
                ui.label(text(&self.guide.title, font::BODY, Weight::Semibold).color(p.relay.text));
            });
            for step in self.guide.steps.clone() {
                ui.horizontal_wrapped(|ui| {
                    let (mark, color) = if step.done {
                        (icon::CHECK_CIRCLE, p.direct.text)
                    } else {
                        (icon::WARNING, p.relay.text)
                    };
                    ui.label(RichText::new(mark).color(color));
                    ui.label(&step.text);
                    if let Some((label, action)) = step.button {
                        if ui.button(label).clicked() {
                            if let Err(e) = peerdesk_platform::perform(action) {
                                self.status = Status::error(e);
                            }
                            // 授权对话框关掉后马上重新检查。
                            self.guide_checked = Instant::now() - GUIDE_REFRESH;
                        }
                    }
                });
            }
        });
        ui.add_space(space::S12);
    }

    fn copy(&mut self, ui: &egui::Ui, text: &str) {
        ui.ctx().copy_text(text.to_owned());
        self.toast = Some((self.s.copied.to_owned(), Instant::now()));
    }

    /// 轻提示（例如“已复制”）：内容区底部居中，一会儿就消失。
    fn show_toast(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some((text, at)) = &self.toast else {
            return;
        };
        if at.elapsed() > TOAST {
            self.toast = None;
            return;
        }
        let text = text.clone();
        egui::Area::new(egui::Id::new("toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0., -space::S48))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.ink)
                    .corner_radius(radius::PILL)
                    .inner_margin(pad(space::S16, space::S8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("{}  {text}", icon::CHECK_CIRCLE))
                                .color(p.on_ink),
                        );
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    /// 读无人值守服务的状态。服务在跑时本程序不再自己当被控端（端口和设备都让给服务）。
    fn check_service(&mut self) {
        let due = self
            .service_checked
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
        if !due {
            return;
        }
        self.service_checked = Some(Instant::now());
        self.service = crate::unattended::read_status(&crate::unattended::base_dir());
        if self.service.as_ref().is_some_and(|st| st.running) {
            self.auto_host = false;
            if self.phase.is_on() {
                self.stop_hosting();
            }
        }
    }

    /// 用户拨了“允许别人连接”的开关：开启或关闭被控，并记住这个选择（手动关了，下次打开不再自动开启）。
    fn set_hosting(&mut self, on: bool) {
        let marker = self.data_dir.join(HOST_OFF_FILE);
        let saved = if on {
            self.start_hosting();
            std::fs::remove_file(&marker).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            })
        } else {
            self.auto_host = false;
            self.stop_hosting();
            std::fs::write(&marker, b"")
        };
        if let Err(e) = saved {
            log::warn!("记住被控开关失败：{e}");
        }
    }

    /// 更新下一次握手的凭据。已经建立的会话继续保持。
    fn apply_access(&mut self) {
        self.password_visible_since = None;
        if let (Some(host), Ok(access)) = (&self.host, &self.access) {
            host.set_auth(access.auth());
        }
    }

    fn renew_password(&mut self) {
        if let Ok(access) = &mut self.access {
            match access.renew() {
                Ok(()) => self.apply_access(),
                Err(e) => self.status = Status::error(e),
            }
        }
    }

    fn access_settings(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        panel(ui, p, |ui| {
            let Ok(access) = &mut self.access else {
                section_title(ui, s.access_title, |_| {});
                ui.colored_label(p.problem.text, s.access_locked);
                if let Err(why) = &self.access {
                    let _ = muted(ui, p, why);
                }
                if secondary_button(ui, p, s.access_retry, ControlSize::Small, true).clicked() {
                    self.access = Access::load(&self.data_dir, &crate::keychain::HOST, s);
                    if let Ok(access) = &self.access {
                        self.editor = Editor::new(access.mode);
                        self.status = Status::info(s.ready);
                    }
                }
                return;
            };
            let editor = &mut self.editor;
            let modes = [
                (Mode::Temporary, s.temporary),
                (Mode::Security, s.security),
                (Mode::Both, s.either_password),
            ];
            let picker = |ui: &mut egui::Ui| {
                if segmented(ui, p, &mut editor.mode, &modes) {
                    *editor = Editor::new(editor.mode);
                }
            };
            if ui.available_width() >= 610. {
                section_title(ui, s.access_title, picker);
            } else {
                section_title(ui, s.access_title, |_| {});
                if ui.available_width() >= 422. {
                    ui.horizontal(picker);
                } else {
                    for (mode, label) in modes {
                        if theme::radio(ui, p, &mut editor.mode, mode, label).changed() {
                            *editor = Editor::new(editor.mode);
                        }
                    }
                }
            }
            let has_secret = access.mode != Mode::Temporary;
            let hint = match editor.mode {
                Mode::Temporary if has_secret => s.access_remove,
                Mode::Temporary => s.home_password_note,
                Mode::Security => s.security_description,
                Mode::Both => s.either_description,
            };
            let _ = muted(ui, p, hint);
            if editor.mode != Mode::Temporary {
                let hint = if has_secret {
                    s.security_keep
                } else {
                    s.security_length
                };
                ui.columns(2, |cols| {
                    for (i, col) in cols.iter_mut().enumerate() {
                        let (value, hint) = if i == 0 {
                            (&mut editor.secret, hint)
                        } else {
                            (&mut editor.confirm, s.security_confirm)
                        };
                        if big_input(col, p, value, hint, true).changed() {
                            editor.error = None;
                        }
                    }
                });
            }
            let dirty = editor.mode != access.mode
                || !editor.secret.is_empty()
                || !editor.confirm.is_empty();
            if let Some(e) = &editor.error {
                ui.colored_label(p.problem.text, e);
            }
            if dirty {
                ui.horizontal(|ui| {
                    if primary_button(ui, p, s.save, ControlSize::Medium, true).clicked() {
                        let result = editor
                            .validate(has_secret, s)
                            .map_err(str::to_owned)
                            .and_then(|()| {
                                access.save(
                                    &self.data_dir,
                                    &crate::keychain::HOST,
                                    editor.mode,
                                    &editor.secret,
                                    s,
                                )
                            });
                        match result {
                            Ok(()) => {
                                *editor = Editor::new(access.mode);
                                self.password_visible_since = None;
                                if let Some(host) = &self.host {
                                    host.set_auth(access.auth());
                                }
                                self.status = Status::info(s.saved);
                            }
                            Err(e) => editor.error = Some(e),
                        }
                    }
                    if secondary_button(ui, p, s.cancel, ControlSize::Medium, true).clicked() {
                        *editor = Editor::new(access.mode);
                    }
                });
            }
        });
    }

    /// 有人正在用这台电脑的终端：一直显示，被控端的人知道，并且一键就能关掉。
    fn terminal_in_use(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let attached = self.term_host.attached();
        let sessions = self.term_host.list().len();
        if sessions > 0 {
            // 会话的状态在后台变（对方接入、离开）：隔一会儿看一眼
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        if attached == 0 {
            return;
        }
        ui.add_space(space::S8);
        let mut off = false;
        notice(ui, p, Signal::Relay, |ui, colors| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icon::TERMINAL_WINDOW).color(colors.solid));
                ui.label(RichText::new(s.terminal_in_use).color(colors.text));
                off = link_button(ui, p, s.terminal_turn_off).clicked();
            });
        });
        if off {
            self.set_terminal_allowed(false);
        }
    }

    /// 打开、关闭“允许远程终端”：记住，并且马上生效（关掉立刻结束所有终端会话）。
    fn set_terminal_allowed(&mut self, on: bool) {
        match super::terminal::host::set_allowed(&self.data_dir, on) {
            Ok(()) => self.term_host.set_enabled(on),
            Err(e) => self.status = Status::error(e.to_string()),
        }
    }

    fn view_only_settings(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let service = self.service.as_ref().is_some_and(|st| st.running);
        let enabled = !service && !matches!(self.phase, HostPhase::Stopping | HostPhase::Starting);
        let mut on = self.host_view_only;
        theme::settings_section(ui, p, |ui| {
            // 窄窗仍需看清“这台电脑”这一作用范围，开关固定在右边，标题可以折行。
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if toggle(ui, p, &mut on, s.host_view_only, enabled).changed() {
                        self.confirm_view_only = true;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(text(
                                s.host_view_only,
                                font::SUBTITLE,
                                Weight::Semibold,
                            ))
                            .wrap(),
                        );
                    });
                });
            });
            let _ = muted(
                ui,
                p,
                if service {
                    s.host_view_only_service
                } else {
                    s.host_view_only_hint
                },
            );
        });
        if !enabled {
            self.confirm_view_only = false;
        }
        if !self.confirm_view_only {
            return;
        }
        self.confirm_permission_change(ui.ctx(), p);
    }

    fn confirm_permission_change(&mut self, ctx: &egui::Context, p: &Palette) {
        let s = self.s;
        let target = !self.host_view_only;
        let action = if target {
            s.host_view_only_enable
        } else {
            s.host_view_only_disable
        };
        let screen = ctx.screen_rect().size();
        let m = theme::DialogMetrics::for_size(screen);
        let modal = egui::Modal::new(egui::Id::new("host-view-only-confirm"))
            .frame(m.frame(ctx, p))
            .show(ctx, |ui| {
                ui.set_width(m.content_width(screen, 360.));
                ui.spacing_mut().item_spacing.y = space::S8;
                ui.label(text(action, m.title, Weight::Semibold));
                ui.label(text(s.host_view_only_confirm, m.body, Weight::Regular).color(p.muted));
                ui.add_space(m.gap);
                m.actions(ui, p, action, s.cancel)
            });
        if modal.inner || modal.should_close() {
            self.confirm_view_only = false;
        }
        if modal.inner {
            self.apply_view_only(target);
        }
    }

    fn apply_view_only(&mut self, target: bool) {
        if let Err(e) = super::host_view_only::save(&self.data_dir, target) {
            self.status = Status::error(e.to_string());
            return;
        }
        if let Some(host) = &self.host {
            host.stop_for_permission_change();
            self.phase = HostPhase::Stopping;
            // 仅收到旧监听的 Stopped 后，才会用新的权限启动下一轮。
            self.auto_host = true;
        }
        self.host_view_only = target;
        self.term_host
            .set_enabled(!target && super::terminal::host::allowed(&self.data_dir));
    }

    /// 设置页的“远程终端”：开关、风险说明、现在有几个会话。
    fn terminal_settings(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let mut on = self.term_host.enabled();
        let mut changed = false;
        panel(ui, p, |ui| {
            section_title(ui, s.allow_terminal, |ui| {
                changed = toggle(ui, p, &mut on, s.allow_terminal, true).changed();
            });
            let _ = muted(ui, p, s.allow_terminal_hint);
            let sessions = self.term_host.list().len();
            if sessions > 0 {
                ui.add_space(space::S6);
                ui.label(s.terminal_sessions.replace("{n}", &sessions.to_string()));
            }
        });
        if changed {
            self.set_terminal_allowed(on);
        }
    }

    /// 设置页的“远程重启、关机”：一个开关（默认开）和说明。
    fn power_settings(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let mut on =
            super::power_host::switch(&self.data_dir).load(std::sync::atomic::Ordering::Relaxed);
        let mut changed = false;
        panel(ui, p, |ui| {
            section_title(ui, s.allow_power, |ui| {
                changed = toggle(ui, p, &mut on, s.allow_power, true).changed();
            });
            let _ = muted(ui, p, s.allow_power_hint);
        });
        if changed {
            if let Err(e) = super::power_host::set_allowed(&self.data_dir, on) {
                self.status = Status::error(e.to_string());
            }
        }
    }

    /// 连接表单下面那一行：连接进度、没连上的原因（都在原地说，不弹窗）。
    fn connect_feedback(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        // 表单的错误显示在输入框标签处（见 connect_card），这里不重复
        if self.form_error.is_some() || self.password_error.is_some() {
            return;
        }
        // 最近发起的那一次连接
        let Some((index, line)) = self.views.iter().enumerate().rev().find_map(|(i, v)| {
            // 只开终端、文件的连接，进度和失败原因在它自己的窗口里说
            if v.0.is_quiet() {
                return None;
            }
            let target = v.0.title().trim_start_matches(TITLE_PREFIX);
            // 以前连上过的设备：服务器说它不在线时，说明里带上最后在线的时间
            let known =
                v.1.as_ref()
                    .and_then(|r| self.book.device_at(&r.addr))
                    .filter(|d| d.via_server() && d.presence_id().is_some())
                    .map(|d| KnownDevice {
                        last_seen: d.last_seen,
                        now: unix_now(),
                    });
            connect_line(v.0.phase(), target, s, known).map(|line| (i, line))
        }) else {
            return;
        };
        let colors = p.signal(line.signal);
        let mut clicked = None;
        if line.actions.contains(&LineAction::Cancel) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S10;
                ui.add(egui::Spinner::new().size(font::SUBTITLE).color(p.ink));
                let shown = ui.label(RichText::new(&line.text).color(p.ink));
                if !line.details.is_empty() {
                    let _ = shown.on_hover_text(&line.details);
                }
                if link_button(ui, p, s.cancel).clicked() {
                    clicked = Some(LineAction::Cancel);
                }
            });
        } else {
            // 一句原因（红），一句办法（灰），按钮；原文收在“详情”里，可以复制
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S10;
                ui.label(RichText::new(icon::WARNING).color(colors.solid));
                ui.add(egui::Label::new(RichText::new(&line.text).color(colors.text)).wrap());
            });
            if !line.fix.is_empty() {
                ui.add(egui::Label::new(RichText::new(&line.fix).color(p.muted)).wrap());
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S14;
                for action in &line.actions {
                    if link_button(ui, p, action.label(s)).clicked() {
                        clicked = Some(*action);
                    }
                }
            });
            if !line.details.is_empty() {
                egui::CollapsingHeader::new(RichText::new(s.details).color(p.muted))
                    .id_salt("connect-details")
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&line.details).monospace().color(p.muted),
                            )
                            .wrap(),
                        );
                    });
            }
        }
        match clicked {
            Some(LineAction::Cancel) => {
                if let Some(view) = self.views.get_mut(index) {
                    view.0.stop();
                }
            }
            Some(LineAction::Retry) => {
                if let Some(view) = self.views.get_mut(index) {
                    view.0.stop();
                }
                self.views.remove(index);
                self.connect_from_form();
            }
            Some(LineAction::ServerSettings) => self.go_to_settings(SettingsGroup::Network),
            Some(LineAction::CopyDetails) => self.copy(ui, &line.details),
            None => {}
        }
    }

    /// 现在开着的窗口（每帧画设备行、处理点击时用）。
    fn open_snapshot(&self) -> super::open_state::Snapshot {
        super::open_state::Snapshot::new(
            self.views
                .iter()
                .map(|(v, _)| (v.title().to_owned(), v.purpose())),
            self.files.open,
            self.files.devices(),
            self.terminal.devices(),
        )
    }

    /// 设备行上哪些功能开着。
    fn open_of(&self, snapshot: &super::open_state::Snapshot, id: Id) -> OpenState {
        self.book
            .device(id)
            .map_or_else(OpenState::default, |d| snapshot.of(&self.device_title(d)))
    }

    /// 设备在已有会话里的名字（窗口标题）；地址解析不了时为空，什么都对不上。
    fn device_title(&self, device: &Device) -> String {
        super::launch::title_of_device(&device.addr, &device.pin, self.s).unwrap_or_default()
    }

    /// `title` 这台设备上 `intent` 对应的功能已经开着就排队切到它的窗口，返回 `true`（调用方不再另开）。
    fn focus_if_open(&mut self, title: &str, intent: Intent) -> bool {
        use super::open_state::{focus_target, on_click, Click};
        if title.is_empty() {
            return false;
        }
        let snapshot = self.open_snapshot();
        match on_click(snapshot.of(title), intent) {
            Click::Open(_) => false,
            Click::Focus(intent) => {
                // 文件管理窗口是几台设备共用的：切到前台的同时选中这台设备
                if intent == Intent::Files {
                    self.files.open_for(title);
                } else if intent == Intent::Terminal {
                    self.terminal.focus_for(title);
                }
                if let Some(target) = focus_target(intent, title, &snapshot) {
                    self.focus_queue.push(target);
                }
                true
            }
        }
    }

    /// 把排队的窗口切到前台（最小化的先还原）。每帧在窗口都画完之后做。
    fn run_focus_queue(&mut self, ctx: &egui::Context) {
        use super::open_state::{focus_for, Target};
        for target in std::mem::take(&mut self.focus_queue) {
            let id = match target {
                Target::Picture(i) => self.views.get(i).map(|(v, _)| v.viewport_id()),
                Target::Files => Some(self.files.viewport_id()),
                Target::Terminal => Some(self.terminal.viewport_id()),
            };
            let Some(id) = id else { continue };
            let minimized = ctx.input_for(id, |i| i.viewport().minimized.unwrap_or(false));
            for (id, command) in focus_for(id, minimized) {
                ctx.send_viewport_cmd_to(id, command);
            }
            ctx.request_repaint();
        }
    }

    /// 从设备列表发起连接：填好表单（有保存的密码就填上）。有密码就直接连，没有就把光标放到密码框。
    fn connect_device(&mut self, id: Id, intent: Intent) {
        let Some(device) = self.book.device(id).cloned() else {
            return;
        };
        // 这个功能已经开着：切到它的窗口，不另开、不动连接表单
        if self.focus_if_open(&self.device_title(&device), intent) {
            return;
        }
        self.form_password = match self.saved_passwords.get(&device.addr) {
            Ok(password) => password.unwrap_or_default().to_owned(),
            Err(error) => {
                self.status = Status::error(vault_error(&error, self.s));
                String::new()
            }
        };
        self.form.addr = device.code().0;
        self.form.pin = device.pin;
        self.form_error = None;
        self.password_error = None;
        // 终端、文件：已经有能用的会话就直接用它（不用再输密码、再连一次）
        if intent != Intent::Remote && self.reuse_session(intent) {
            return;
        }
        // 要连（或等用户输完密码再连）：记下这次要什么，连的时候据此只开对应的窗口、不要画面
        if intent == Intent::Remote {
            self.launch.clear();
        } else {
            self.launch.set(&device.addr, intent);
        }
        if self.form_password.is_empty() {
            self.connect_mode = intent;
            self.page = Page::Home;
            self.focus_password = true;
        } else {
            self.connect_from_form();
        }
    }

    /// 执行设备列表里的一个操作（点按钮、选菜单项）。失败的原因显示在表格上面。
    fn apply(&mut self, ui: &egui::Ui, act: Act) {
        let now = unix_now();
        let s = self.s;
        let result = match act {
            Act::Connect(id) => {
                self.connect_device(id, Intent::Remote);
                Ok(())
            }
            Act::Files(id) => {
                self.connect_device(id, Intent::Files);
                Ok(())
            }
            Act::Terminal(id) => {
                self.connect_device(id, Intent::Terminal);
                Ok(())
            }
            Act::Reason(id) => {
                self.reason_of = if self.reason_of == Some(id) {
                    None
                } else {
                    Some(id)
                };
                Ok(())
            }
            Act::RemoveHistory(id) => {
                let found = self.book.device(id).map(|d| (d.title(), d.last_used));
                match found {
                    Some((title, last)) => {
                        let result = self.book.forget_history(id, now);
                        if result.is_ok() {
                            self.history_undo = Some(Undo::new(
                                vec![(id, last)],
                                s.recent_removed.replace("{name}", &title),
                                Instant::now(),
                            ));
                        }
                        result
                    }
                    None => Ok(()),
                }
            }
            Act::ClearHistory => self.book.clear_history(now).map(|saved| {
                if !saved.is_empty() {
                    self.history_query.clear();
                    self.history_filter = history::Filter::All;
                    self.reason_of = None;
                    self.history_undo = Some(Undo::new(
                        saved,
                        s.recent_cleared.to_owned(),
                        Instant::now(),
                    ));
                }
            }),
            Act::Favorite(id, on) => self.book.set_favorite(id, on, now),
            Act::Move(id, group) => self.book.move_device(id, group, now),
            Act::Copy(id) => {
                if let Some(addr) = self.book.device(id).map(|d| d.addr.clone()) {
                    self.copy(ui, &addr);
                }
                Ok(())
            }
            Act::AskRemove(target) => {
                self.removal = Some(removal::Prompt {
                    target,
                    fresh: true,
                });
                Ok(())
            }
            Act::Collapse(id, collapsed) => self.book.set_collapsed(id, collapsed),
            Act::Edit(editing) => {
                if matches!(editing, Editing::NewGroup { .. }) {
                    self.tab = Tab::Groups;
                }
                self.editing = Some(book_dialog::Editor::new(editing, &self.book));
                Ok(())
            }
        };
        self.book_error = result.err().map(|e| book_error(&e, s));
    }

    fn book_or_update_prompt(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.removal.is_some() {
            self.removal_prompt(ctx, p);
        } else if let Some(editor) = &mut self.editing {
            if editor.finished(ctx, p, self.s, &mut self.book) {
                self.editing = None;
            }
        } else {
            self.update_prompt(ctx, p);
        }
    }

    /// 分组那一行：折叠箭头、名称、里面有几台；点一下折叠或展开，菜单里新建下级、改名、删除。
    fn group_row(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        group: (Id, usize, &str, usize, bool),
        acts: &mut Vec<Act>,
    ) {
        let s = self.s;
        let (id, depth, name, count, collapsed) = group;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), GROUP_ROW_HEIGHT),
            egui::Sense::click(),
        );
        // 两行交界的那一个像素只算下面那一行
        let active = ui.rect_contains_pointer(rect.with_max_y(rect.bottom() - 1.0))
            || response.has_focus()
            || response.context_menu_opened()
            || self.menu_open == Some(id);
        home_art::row_feedback(ui, p, &response, active);
        ui.painter().hline(
            rect.x_range(),
            rect.bottom(),
            egui::Stroke::new(size::LINE, p.line_soft),
        );
        let menu = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
            device_menu::layout(ui);
            if ui
                .add(device_menu::item(p, icon::FOLDER_PLUS, s.new_subgroup))
                .clicked()
            {
                acts.push(Act::Edit(Editing::NewGroup { parent: Some(id) }));
            }
            if ui
                .add(device_menu::item(p, icon::KEYBOARD, s.rename))
                .clicked()
            {
                acts.push(Act::Edit(Editing::RenameGroup(id)));
            }
            ui.separator();
            if ui.add(device_menu::remove(p, s.delete_group)).clicked() {
                acts.push(Act::AskRemove(removal::Target::Group(id)));
            }
        };
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(space::S16, 0.0)))
                .layout(Layout::right_to_left(Align::Center)),
        );
        {
            let tip = s.more_actions.replace("{name}", name);
            let more = theme::quiet_icon(&mut cell, p, icon::DOTS_THREE, &tip);
            let open = egui::Popup::menu(&more).show(|ui| menu(ui, acts)).is_some();
            self.menu_open = if open {
                Some(id)
            } else {
                self.menu_open.filter(|m| *m != id)
            };
        }
        cell.with_layout(Layout::left_to_right(Align::Center), |ui| {
            // 组名和图标属于整行的点击区；可选文字会截走折叠动作与右键菜单。
            ui.style_mut().interaction.selectable_labels = false;
            ui.add_space(indent_of(depth));
            let caret = if collapsed {
                icon::CARET_RIGHT
            } else {
                icon::CARET_DOWN
            };
            ui.label(text(caret, font::BODY, Weight::Regular).color(p.muted));
            ui.label(text(icon::FOLDER, font::ICON, Weight::Regular).color(p.muted));
            ui.add(egui::Label::new(text(name, font::BODY, Weight::Medium)).truncate())
                .on_hover_text(name);
            let _ = muted(ui, p, &s.device_count.replace("{n}", &count.to_string()));
        });
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, !collapsed, name)
        });
        if response.clicked() {
            acts.push(Act::Collapse(id, !collapsed));
        }
        response.context_menu(|ui| menu(ui, acts));
    }

    /// “设备”：最近、收藏、分组（树）、同一网络。
    fn devices_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let mut acts = Vec::new();
        ui.horizontal_wrapped(|ui| {
            self.device_tabs(ui, p, &mut acts);
        });
        ui.add_space(space::S8);
        if let Some(e) = self.book_error.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon::WARNING).color(p.problem.solid));
                ui.label(RichText::new(e).color(p.problem.text));
            });
        }
        if matches!(self.tab, Tab::Recent | Tab::Favorites) {
            // 和首页“最近连接”同一个列表：搜索、在线筛选、行内常显示的动作
            for act in std::mem::take(&mut acts) {
                self.apply(ui, act);
            }
            self.recent_section(ui, p, Some(self.tab));
            return;
        }
        let rows: Vec<Row> = match self.tab {
            Tab::Groups => self.book.tree(),
            Tab::Recent | Tab::Favorites | Tab::Network => Vec::new(),
        };
        let groups = self.book.group_list();
        let wide = ui.available_width() >= HISTORY_WIDE;
        let snapshot = self.open_snapshot();
        egui::Frame::new()
            .fill(p.surface)
            .corner_radius(radius::PANEL)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                if rows.is_empty() {
                    let glyph = match self.tab {
                        Tab::Recent => icon::CLOCK_COUNTER_CLOCKWISE,
                        Tab::Favorites => icon::STAR,
                        Tab::Groups => icon::FOLDER,
                        Tab::Network => icon::WIFI_HIGH,
                    };
                    empty_state(ui, p, glyph, self.tab.empty(s));
                    return;
                }
                for row in &rows {
                    match row {
                        Row::Group {
                            id,
                            depth,
                            name,
                            count,
                            collapsed,
                        } => {
                            self.group_row(
                                ui,
                                p,
                                (*id, *depth, name, *count, *collapsed),
                                &mut acts,
                            );
                        }
                        Row::Ungrouped { count } => {
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), GROUP_ROW_HEIGHT),
                                egui::Sense::hover(),
                            );
                            ui.painter().text(
                                rect.left_center() + egui::vec2(space::S16, 0.0),
                                egui::Align2::LEFT_CENTER,
                                format!(
                                    "{}  {}",
                                    s.ungrouped,
                                    s.device_count.replace("{n}", &count.to_string())
                                ),
                                theme::font_id(font::SMALL, Weight::Medium),
                                p.muted,
                            );
                            ui.painter().hline(
                                rect.x_range(),
                                rect.bottom(),
                                egui::Stroke::new(size::LINE, p.line_soft),
                            );
                        }
                        Row::Device { id, .. } => {
                            if let Some(device) = self.book.device(*id).cloned() {
                                let status = self.presence.status(&device);
                                let row = history::row(&device, &status, unix_now(), s);
                                let menu = Some((&device, groups.as_slice()));
                                let open = snapshot.of(&self.device_title(&device));
                                ui.push_id(*id, |ui| {
                                    history_row(ui, p, s, &row, (wide, open), menu, &mut acts);
                                });
                            }
                        }
                    }
                }
            });
        for act in acts {
            self.apply(ui, act);
        }
    }

    /// 首页：这台电脑、连接远程电脑，下面是最近连接（列表自己滚动）。
    fn home_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.set_max_width(ui.available_width().min(PAGE_MAX_WIDTH));
        self.update_notice(ui, p);
        self.permission_guide(ui, p);
        let wide = ui.available_width() >= HOME_CARDS_WIDE;
        let title_size = page_title_size(ui.available_width(), self.panel_height);
        let tint = ui.painter().add(egui::Shape::Noop);
        let width = ui.available_width();
        if wide {
            let gap = ((width - 660.) * 0.12 + 24.).min(72.);
            let left = (width * 0.54).round().min(width - 316. - gap);
            let short = self.panel_height < 500.;
            ui.add_space(if short {
                space::S4
            } else if width > 1000. {
                space::S20
            } else {
                space::S12
            });
            let minimum = super::home::card_min_height(self.panel_height).min(200.);
            let rect = ui
                .horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.;
                    for (w, host) in [(left, false), (width - left - gap, true)] {
                        if host {
                            ui.add_space(gap);
                        }
                        ui.allocate_ui_with_layout(
                            egui::vec2(w, 0.),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.set_width(w);
                                ui.set_min_height(minimum);
                                if host {
                                    self.this_pc_card(ui, p);
                                } else {
                                    self.connect_card(ui, p, title_size);
                                }
                            },
                        );
                    }
                })
                .response
                .rect;
            ui.painter()
                .set(tint, home_art::workspace(rect, left + gap, p));
        } else {
            self.connect_card(ui, p, title_size);
            ui.add_space(space::S12);
            let host = egui::Frame::new().show(ui, |ui| self.this_pc_card(ui, p));
            ui.painter()
                .set(tint, home_art::workspace(host.response.rect, 0., p));
        }
        self.terminal_in_use(ui, p);
        ui.add_space(if self.panel_height < 500. {
            space::S10
        } else if width > 1000. {
            32.
        } else {
            space::S20
        });
        self.recent_section(ui, p, None);
    }

    /// 有没有会话可以开文件管理：已经有文件连接，或者有一个活着的远程画面（可以另连一条文件的）。
    fn can_open_files(&self) -> bool {
        self.views.iter().any(|(v, _)| {
            Tool::Files.serves(v.purpose())
                || (v.purpose().picture() && super::launch::alive(v.phase()))
        })
    }

    /// 打开文件管理。文件管理走一个会话的连接（只开文件的，或者按远程画面的信息另连一条）。
    fn open_file_manager(&mut self) {
        let has_files = self
            .views
            .iter()
            .any(|(v, _)| Tool::Files.serves(v.purpose()));
        // 只开着远程画面：点了另连一条文件的连接（不用画面那条）
        let picture = self
            .views
            .iter()
            .find(|(v, _)| v.purpose().picture() && super::launch::alive(v.phase()))
            .map(|(v, _)| (v.title().to_owned(), v.origin().cloned()));
        match picture.filter(|_| !has_files) {
            Some((title, origin)) => self.open_beside(&title, origin, Intent::Files),
            None => self.files.open = true,
        }
    }

    fn go_to_settings(&mut self, group: SettingsGroup) {
        self.page = Page::Settings;
        self.settings_group = group;
    }

    /// 宽窗口保留设置目录，窄窗口用顶部标签给表单留足宽度。
    fn settings_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.available_height() > 450. {
            ui.label(text(
                self.s.nav_settings,
                page_title_size(ui.available_width(), self.panel_height),
                Weight::Semibold,
            ));
            ui.add_space(space::S12);
        }
        if ui.available_width() >= 1120. {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(184.);
                    ui.add_space(space::S12);
                    for group in SettingsGroup::ALL {
                        if theme::settings_item(
                            ui,
                            p,
                            group.glyph(),
                            group.label(self.s),
                            self.settings_group == group,
                        )
                        .clicked()
                        {
                            self.settings_group = group;
                        }
                    }
                });
                ui.add_space(space::S12);
                ui.vertical(|ui| self.settings_body(ui, p));
            });
        } else if ui.available_width() < 480. {
            // 四个带图标的分组会挤成两行，最矮窗口由此看不到任何设置项。
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = space::S2;
                ui.spacing_mut().button_padding.x = space::S6;
                ui.spacing_mut().interact_size.y = size::CONTROL;
                for group in SettingsGroup::ALL {
                    let _ = ui.selectable_value(
                        &mut self.settings_group,
                        group,
                        text(group.label(self.s), font::BODY, Weight::Medium),
                    );
                }
            });
            self.settings_body(ui, p);
        } else {
            ui.horizontal_wrapped(|ui| {
                for group in SettingsGroup::ALL {
                    if nav_item(
                        ui,
                        p,
                        group.glyph(),
                        group.label(self.s),
                        self.settings_group == group,
                    )
                    .clicked()
                    {
                        self.settings_group = group;
                    }
                }
            });
            ui.add_space(space::S12);
            self.settings_body(ui, p);
        }
    }

    fn settings_body(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.spacing_mut().scroll = theme::menu_scroll();
        let group = self.settings_group;
        let short = self.panel_height < SHORT_PANEL;
        let mut body = |ui: &mut egui::Ui| match group {
            SettingsGroup::General => self.settings_general(ui, p),
            SettingsGroup::ThisPc => self.settings_this_pc(ui, p),
            SettingsGroup::Network => self.settings_network(ui, p),
            SettingsGroup::About => self.settings_about(ui, p),
        };
        if short {
            body(ui);
        } else {
            egui::ScrollArea::vertical()
                .id_salt(group)
                .auto_shrink([false, false])
                .show(ui, body);
        }
    }

    /// 设置·通用：开机自启、语言、外观、日志。
    fn settings_general(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        if let Some(status) = self.bg.settings_card(ui, p, s) {
            self.status = status;
        }
        self.view_only_settings(ui, p);
        theme::settings_section(ui, p, |ui| {
            if self.font_fallback_missing {
                notice(ui, p, Signal::Relay, |ui, colors| {
                    ui.add(
                        egui::Label::new(RichText::new(s.font_fallback_missing).color(colors.text))
                            .wrap(),
                    );
                });
                ui.add_space(space::S8);
            }
            if ui.available_width() >= 510. {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width() - 364., 56.),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.label(text(s.appearance, font::SUBTITLE, Weight::Semibold));
                            theme::reduce_motion_option(ui, p, s, &self.data_dir);
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let chosen = appearance::picker(ui, p, s, self.appearance);
                        self.set_appearance(ui.ctx(), chosen);
                    });
                });
            } else {
                ui.label(text(s.appearance, font::SUBTITLE, Weight::Semibold));
                let chosen = appearance::picker(ui, p, s, self.appearance);
                self.set_appearance(ui.ctx(), chosen);
                theme::reduce_motion_option(ui, p, s, &self.data_dir);
            }
            ui.separator();
            section_title(ui, s.language, |ui| self.language_menu(ui, p));
        });
        theme::settings_section(ui, p, |ui| {
            let mut records = self.diag_records;
            section_title(ui, s.diag_records, |ui| {
                let _ = toggle(ui, p, &mut records, s.diag_records, true)
                    .on_hover_text(s.diag_records_hint);
                if link_button(ui, p, s.open_logs).clicked() {
                    self.status = match open_folder(&self.data_dir.join("logs")) {
                        Ok(()) => Status::info(self.data_dir.join("logs").display().to_string()),
                        Err(e) => Status::error(e),
                    };
                }
            });
            if records != self.diag_records {
                match crate::diag_record::set_enabled(&self.data_dir, records) {
                    Ok(()) => self.diag_records = records,
                    Err(e) => self.status = Status::error(e.to_string()),
                }
            }
            ui.separator();
            let mut upload = self.log_upload;
            section_title(ui, s.log_upload, |ui| {
                let _ = toggle(ui, p, &mut upload, s.log_upload, true);
            });
            if upload != self.log_upload {
                match crate::sessionlog::set_enabled(&self.data_dir, upload) {
                    Ok(()) => self.log_upload = upload,
                    Err(e) => self.status = Status::error(e.to_string()),
                }
            }
            // 说明直接写在开关下面（不只在悬停提示里）：用户要看得到传什么、传到哪、怎么关
            let _ = muted(ui, p, s.log_upload_hint);
        });
        ui.add_space(space::S12);
    }

    /// 设置·这台电脑：允许远程终端、远程重启和关机。
    fn settings_this_pc(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        self.refresh_permissions(ui.ctx());
        self.view_only_settings(ui, p);
        self.access_settings(ui, p);
        panel(ui, p, |ui| {
            section_title(ui, s.perm_check_title, |_| {});
            for (what, ok, glyph) in [
                (s.perm_screen_what, self.perms.screen_capture, icon::MONITOR),
                (
                    s.perm_input_what,
                    self.perms.input_injection,
                    icon::CURSOR_CLICK,
                ),
            ] {
                ui.horizontal(|ui| {
                    ui.label(text(glyph, font::ICON, Weight::Regular).color(p.muted));
                    ui.label(text(what, font::BODY, Weight::Regular));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ok {
                            ui.label(
                                text(s.perm_granted, font::SMALL, Weight::Medium)
                                    .color(p.direct.text),
                            );
                            let _ = dot(ui, p, Signal::Direct);
                        } else {
                            if secondary_button(ui, p, s.perm_check_fix, ControlSize::Small, true)
                                .clicked()
                            {
                                self.page = Page::Permissions;
                            }
                            let _ = pill(ui, p, s.perm_missing, Signal::Relay);
                        }
                    });
                });
                ui.add_space(space::S4);
            }
        });
        if !self.host_view_only {
            self.terminal_settings(ui, p);
            self.power_settings(ui, p);
        }
        ui.add_space(space::S12);
    }

    /// 设置·网络：服务器、打不通时、端口和本机地址。
    fn settings_network(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        self.relay_policy_card(ui, p);
        panel(ui, p, |ui| {
            // 现在用的是哪个服务器、连上没有（默认官方服务器，什么都不用填）
            let registered = self.device_code.is_some()
                || self
                    .service
                    .as_ref()
                    .is_some_and(|st| st.running && st.code.is_some());
            let (state, signal) = server_badge(self.server.server(s).is_ok(), registered, s);
            let in_use = if self.server.is_custom() {
                format!("{}  {}", s.server_custom, self.server.addr.trim())
            } else {
                s.server_official.to_owned()
            };
            section_title(ui, s.section_server, |ui| {
                ui.label(text(state, font::SMALL, Weight::Medium).color(p.signal(signal).text));
                let _ = dot(ui, p, signal);
            });
            let _ = muted(ui, p, s.via_server);
            ui.add_space(space::S4);
            ui.horizontal(|ui| {
                ui.label(text(icon::GLOBE, font::ICON, Weight::Regular).color(p.muted));
                ui.add(egui::Label::new(text(&in_use, font::BODY, Weight::Medium)).truncate())
                    .on_hover_text(in_use);
            });
            // 自建服务器、指纹、会员令牌收在“高级”里；填了自己的服务器时默认展开
            let mut save = false;
            let mut official = false;
            egui::CollapsingHeader::new(text(s.section_advanced, font::BODY, Weight::Semibold))
                .id_salt("server-advanced")
                .default_open(self.server.is_custom())
                .show(ui, |ui| {
                    ui.label(text(s.own_server, font::BODY, Weight::Semibold));
                    ui.add(
                        egui::Label::new(
                            text(s.own_server_hint, font::SMALL, Weight::Regular).color(p.muted),
                        )
                        .wrap(),
                    );
                    for (label, value, secret) in [
                        (s.server_addr, &mut self.server.addr, false),
                        (s.server_pin, &mut self.server.pin, false),
                        (s.account_token, &mut self.server.account, true),
                    ] {
                        ui.add_space(space::S4);
                        let _ = muted(ui, p, label);
                        let r = big_input(ui, p, value, "", secret);
                        save |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    }
                    ui.add_space(space::S8);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S10;
                        save |= primary_button(ui, p, s.save, ControlSize::Medium, true).clicked();
                        if self.server.is_custom() {
                            official =
                                secondary_button(ui, p, s.use_official, ControlSize::Medium, true)
                                    .clicked();
                        }
                    });
                });
            if official {
                self.server.use_official();
                save = true;
            }
            if save {
                self.status = match self.server.server(s) {
                    Err(e) => Status::error(e),
                    Ok(_) => match self.server.save(&self.data_dir) {
                        // 本机正在被控：下次开启时用新服务器登记。
                        Ok(()) => {
                            self.toast = Some((s.saved.to_owned(), Instant::now()));
                            Status::info(s.saved)
                        }
                        Err(e) => Status::error(e.to_string()),
                    },
                };
            }
        });
        panel(ui, p, |ui| {
            section_title(ui, s.section_ports, |ui| {
                if icon_button(ui, p, icon::ARROWS_CLOCKWISE, s.refresh, ControlSize::Small)
                    .clicked()
                {
                    self.addrs = lan_addresses();
                }
            });
            let wide = ui.available_width() >= 610.;
            // 短端口和地址并排展示，多条本地地址向下扩展，小窗口保留上下排列。
            let fields = |ui: &mut egui::Ui| {
                ui.vertical(|ui| {
                    if wide {
                        ui.set_width(160.);
                    }
                    let _ = muted(ui, p, s.port);
                    let editable = self.phase == HostPhase::Off;
                    let field = ui.add_enabled(
                        editable,
                        TextEdit::singleline(&mut self.port)
                            .margin(pad(space::S10, space::S8))
                            .desired_width(120.0),
                    );
                    if !editable {
                        let _ = field.on_disabled_hover_text(s.port_locked);
                    }
                });
                ui.vertical(|ui| {
                    let port = self.phase.port();
                    let shown_port = port.map_or_else(
                        || parse_port(&self.port, s).unwrap_or(DEFAULT_PORT),
                        |p| p.0,
                    );
                    let ipv6 = port.is_none_or(|p| p.1);
                    let _ = muted(ui, p, s.lan_addresses);
                    let addrs: Vec<String> = self
                        .addrs
                        .iter()
                        .filter(|ip| ip.is_ipv4() || ipv6)
                        .map(|ip| SocketAddr::new(*ip, shown_port).to_string())
                        .collect();
                    if addrs.is_empty() {
                        let _ = muted(ui, p, s.no_addresses);
                    }
                    for addr in addrs {
                        ui.horizontal(|ui| {
                            ui.monospace(&addr);
                            if icon_button(ui, p, icon::COPY, s.copy, ControlSize::Small).clicked()
                            {
                                self.copy(ui, &addr);
                            }
                        });
                    }
                });
            };
            if wide {
                ui.horizontal_top(fields);
            } else {
                ui.vertical(fields);
            }
            if let Some(report) = self.net.clone() {
                ui.add_space(space::S6);
                egui::CollapsingHeader::new(s.network_check)
                    .id_salt("network-check")
                    .show(ui, |ui| {
                        egui::Grid::new("network-check-grid")
                            .num_columns(2)
                            .spacing([16.0, 6.0])
                            .show(ui, |ui| {
                                for (item, value) in report.lines() {
                                    let _ = muted(ui, p, item);
                                    ui.label(value);
                                    ui.end_row();
                                }
                            });
                    });
            }
        });
        ui.add_space(space::S12);
    }

    /// “打不通时”：每次询问、自动用中继、不用中继。新连接按它决定（见 `relay::plan`）。
    fn relay_policy_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        panel(ui, p, |ui| {
            let mut chosen = self.relay_policy;
            let options = super::settings::RelayPolicy::ALL.map(|policy| (policy, policy.label(s)));
            if ui.available_width() >= 610.0 {
                section_title(ui, s.relay_title, |ui| {
                    segmented(ui, p, &mut chosen, &options);
                });
            } else {
                section_title(ui, s.relay_title, |_| {});
                for (policy, label) in options {
                    theme::radio(ui, p, &mut chosen, policy, label);
                }
            }
            let _ = muted(ui, p, s.relay_hint);
            if chosen != self.relay_policy {
                self.relay_policy = chosen;
                self.status = match chosen.save(&self.data_dir) {
                    Ok(()) => Status::info(s.saved),
                    Err(e) => Status::error(e.to_string()),
                };
            }
        });
    }

    /// 设置·关于：版本、指纹。
    fn settings_about(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        ui.vertical_centered(|ui| {
            let version = update::version_caption();
            if self.panel_height >= COMPACT_PANEL {
                ui.add_space(space::S20);
                if let Some(id) = installed_icon(ui.ctx()) {
                    let _ = ui.image((id, egui::Vec2::splat(64.)));
                } else {
                    let _ = brand_mark(ui, p, space::S48);
                }
                ui.label(text("PeerDesk", font::TITLE, Weight::Semibold));
                let _ = muted(ui, p, &format!("{}  {version}", s.version));
                ui.add_space(space::S8);
            } else {
                ui.label(text(
                    format!("PeerDesk  {version}"),
                    font::SUBTITLE,
                    Weight::Semibold,
                ));
            }
            let click = self.updater.state.click();
            let label = match self.updater.state {
                update::State::Failed(_) => s.check_update.to_owned(),
                update::State::DownloadFailed { .. } => s.update_retry.to_owned(),
                update::State::Opened(_) => s.update_install.to_owned(),
                update::State::Idle
                | update::State::Checking
                | update::State::UpToDate(_)
                | update::State::NoUpdates
                | update::State::Available(_)
                | update::State::Downloading { .. } => self.updater.state.label(s),
            };
            if primary_button(
                ui,
                p,
                &label,
                ControlSize::Medium,
                click != update::Click::Nothing,
            )
            .clicked()
            {
                match click {
                    update::Click::Check => self.start_update_check(true),
                    update::Click::Install => self.start_update_install(),
                    update::Click::Nothing => {}
                }
            }
            if link_button(ui, p, &format!("{}  {}", s.website, icon::ARROW_SQUARE_OUT)).clicked() {
                open_url(update::WEBSITE);
            }
            if matches!(
                self.updater.state,
                update::State::Failed(_)
                    | update::State::DownloadFailed { .. }
                    | update::State::Opened(_)
            ) {
                let _ = muted(ui, p, &self.updater.state.label(s));
            }
        });
        ui.add_space(space::S24);
        panel(ui, p, |ui| {
            match self.fingerprint.clone() {
                Ok(fp) => {
                    section_title(ui, s.fingerprint, |ui| {
                        if theme::quiet_icon(ui, p, icon::COPY, s.copy).clicked() {
                            self.copy(ui, &fp);
                        }
                        ui.monospace(short_fingerprint(&fp));
                    });
                }
                Err(e) => {
                    ui.colored_label(p.problem.text, e);
                }
            }
            if let HostPhase::Listening { port, .. } = self.phase {
                ui.separator();
                if link_button(ui, p, &format!("{}  {}", icon::MONITOR, s.connect_self)).clicked() {
                    let target = Target::Addr {
                        addr: SocketAddr::from(([127, 0, 0, 1], port)),
                        pin: self
                            .fingerprint
                            .as_ref()
                            .ok()
                            .and_then(|fp| parse_pin(fp, s).ok().flatten()),
                    };
                    if let Ok(access) = &self.access {
                        self.start_session(
                            target,
                            access.self_password().to_owned(),
                            Intent::Remote,
                            None,
                            true,
                        );
                    }
                }
            }
        });
    }

    /// 每秒重新检查一次权限：用户在系统设置里打开开关后，这里马上变成打勾。
    fn refresh_permissions(&mut self, ctx: &egui::Context) {
        if self.guide_checked.elapsed() >= GUIDE_REFRESH {
            if !self.preview_mac {
                self.perms = peerdesk_platform::check_permissions();
            }
            self.guide = guide(self.os, self.perms);
            self.guide_checked = Instant::now();
        }
        ctx.request_repaint_after(GUIDE_REFRESH);
    }

    fn perform(&mut self, action: Action) {
        if let Err(e) = peerdesk_platform::perform(action) {
            self.status = Status::error(e);
        }
        // 授权对话框关掉后马上重新检查
        self.guide_checked = Instant::now() - GUIDE_REFRESH;
    }

    /// macOS 授权引导：两项权限的状态，当前这一项的示意图和分步操作。
    fn permissions_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        self.refresh_permissions(ui.ctx());
        let major = match self.os {
            Os::MacOs { major, .. } => major,
            Os::Windows | Os::LinuxX11 | Os::LinuxWayland | Os::Other => 15,
        };
        let english = std::ptr::eq(s, strings(super::i18n::Lang::En));
        let names = mac_settings_names(major, english);
        ui.label(text(s.perm_title, font::TITLE, Weight::Semibold));
        ui.add_space(space::S4);
        let _ = muted(ui, p, s.perm_subtitle);
        ui.add_space(space::S14);

        // 两项权限的状态
        let items = [
            (
                names.screen,
                s.perm_screen_what,
                self.perms.screen_capture,
                icon::MONITOR,
            ),
            (
                names.input,
                s.perm_input_what,
                self.perms.input_injection,
                icon::CURSOR_CLICK,
            ),
        ];
        // 每张卡片里直接放授权按钮：用户不用往下翻就能操作
        let screen_first = !self.perms.screen_capture;
        let mut clicked = None;
        ui.columns(2, |cols| {
            for (i, (col, (name, what, ok, glyph))) in cols.iter_mut().zip(items).enumerate() {
                let screen = i == 0;
                panel(col, p, |ui| {
                    ui.set_min_height(120.0);
                    // 标题一行，状态单独一行：英文标题很长，放同一行会和状态标签重叠
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(glyph).size(font::TITLE).color(p.ink));
                        ui.add(egui::Label::new(text(name, font::BODY, Weight::Semibold)).wrap());
                    });
                    ui.add_space(space::S6);
                    ui.horizontal(|ui| {
                        if ok {
                            ui.label(
                                text(s.perm_granted, font::SMALL, Weight::Medium)
                                    .color(p.direct.text),
                            );
                            let _ = dot(ui, p, Signal::Direct);
                        } else {
                            let _ = pill(ui, p, s.perm_missing, Signal::Relay);
                        }
                    });
                    ui.add_space(space::S6);
                    let _ = muted(ui, p, what);
                    if ok {
                        return;
                    }
                    ui.add_space(space::S10);
                    ui.horizontal(|ui| {
                        // 先做的那一项用主按钮，另一项用普通按钮，引导用户按顺序来
                        let request = if screen {
                            Action::RequestScreen
                        } else {
                            Action::RequestInput
                        };
                        let settings = if screen {
                            Action::OpenScreenSettings
                        } else {
                            Action::OpenInputSettings
                        };
                        let primary = screen == screen_first;
                        let r = if primary {
                            primary_button(ui, p, s.perm_request, ControlSize::Medium, true)
                        } else {
                            ui.add(
                                egui::Button::new(s.perm_request).min_size(egui::vec2(120.0, 40.0)),
                            )
                        };
                        if r.clicked() {
                            clicked = Some(request);
                        }
                        if ui
                            .add(
                                egui::Button::new(s.perm_open_settings)
                                    .min_size(egui::vec2(0.0, 40.0)),
                            )
                            .clicked()
                        {
                            clicked = Some(settings);
                        }
                    });
                });
            }
        });
        if let Some(action) = clicked {
            self.perform(action);
        }
        ui.add_space(space::S14);

        if self.perms.screen_capture && self.perms.input_injection {
            panel(ui, p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(icon::CHECK_CIRCLE)
                            .size(font::ICON_HERO)
                            .color(p.direct.text),
                    );
                    ui.vertical(|ui| {
                        ui.label(text(s.perm_done_title, font::ICON, Weight::Semibold));
                        let _ = muted(ui, p, s.perm_done);
                    });
                });
            });
            return;
        }
        // 先做屏幕录制，再做辅助功能
        let screen = !self.perms.screen_capture;
        let item = if screen { names.screen } else { names.input };
        panel(ui, p, |ui| {
            let step_no = if screen { 1 } else { 2 };
            ui.label(
                RichText::new(format!(
                    "{}  ·  {item}",
                    s.perm_step.replace("{n}", &step_no.to_string())
                ))
                .size(font::SUBTITLE)
                .strong(),
            );
            ui.add_space(space::S10);
            ui.vertical_centered(|ui| {
                guide_art::mac_settings(ui, p, &names, item, false, s.perm_callout, s.perm_unlock);
            });
            ui.add_space(space::S12);
            let mut texts = vec![s.perm_open_hint];
            if names.unlock {
                texts.push(s.perm_unlock_hint);
            }
            texts.push(s.perm_toggle_hint);
            texts.push(s.perm_add_hint);
            if screen {
                texts.push(s.perm_relaunch_hint);
            }
            for (i, text) in texts.into_iter().enumerate() {
                ui.horizontal(|ui| {
                    let n = (i + 1).to_string();
                    egui::Frame::new()
                        .fill(p.ink)
                        .corner_radius(radius::PILL)
                        .inner_margin(pad(space::S8, space::S2))
                        .show(ui, |ui| {
                            ui.label(theme::text(&n, font::BODY, Weight::Semibold).color(p.on_ink));
                        });
                    ui.add(egui::Label::new(text).wrap());
                });
                ui.add_space(space::S4);
            }
            if screen {
                // 屏幕录制授权后要重新打开程序才生效
                ui.add_space(space::S6);
                if ui
                    .add(egui::Button::new(s.perm_relaunch).min_size(egui::vec2(0.0, 40.0)))
                    .clicked()
                {
                    self.perform(Action::Relaunch);
                }
            }
        });
    }

    /// 只显示真实会话的中继字节数，避免误读为账户总余额。
    fn footer(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        ui.horizontal(|ui| {
            ui.set_height(40.);
            ui.spacing_mut().item_spacing.x = space::S8;
            let registered = (self.device_code.is_some() && !self.register_failed)
                || self
                    .service
                    .as_ref()
                    .is_some_and(|st| st.running && st.code.is_some());
            let (label, signal) = server_badge(self.server.server(s).is_ok(), registered, s);
            let available = ui.available_width();
            let relay_bytes = self
                .views
                .iter()
                .filter_map(|(v, _)| v.relay_usage_bytes())
                .fold(0_u64, u64::saturating_add);
            let usage = s
                .relay_sidebar_usage
                .replace("{size}", &super::files::size_text(relay_bytes));
            let _ = dot(ui, p, signal).on_hover_text(format!("{label} · {usage}"));
            if available >= 428. {
                ui.label(text(label, font::SMALL, Weight::Regular).color(p.muted));
            }
            if available >= 626. {
                let (rule, _) = ui
                    .allocate_exact_size(egui::vec2(space::S12, space::S16), egui::Sense::hover());
                ui.painter().vline(
                    rule.center().x,
                    rule.y_range(),
                    egui::Stroke::new(size::LINE, p.line),
                );
                ui.label(
                    text(
                        format!("{}  {usage}", icon::CHART_BAR),
                        font::SMALL,
                        Weight::Regular,
                    )
                    .color(p.muted),
                )
                .on_hover_text(s.relay_sidebar_usage_hint);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.appearance_switch(ui, p);
                self.language_menu(ui, p);
            });
        });
    }

    /// 内容区底部的状态（最近一次操作的结果）。
    fn status_line(&mut self, ui: &mut egui::Ui, p: &Palette) {
        // 新的状态从现在开始计时；普通信息几秒后淡出，错误一直显示
        if self.status_text != self.status.text {
            self.status_text.clone_from(&self.status.text);
            self.status_since = Instant::now();
        }
        let faded = !self.status.error && self.status_since.elapsed() > STATUS_FADE;
        if self.status.text.is_empty() || self.status.text == self.s.ready || faded {
            return;
        }
        ui.ctx().request_repaint_after(STATUS_FADE);
        let (glyph, color) = if self.status.text == self.s.tray_unavailable {
            (icon::INFO, p.muted)
        } else if self.status.error {
            (icon::WARNING, p.problem.text)
        } else {
            (icon::INFO, p.muted)
        };
        let line = self.status.line(self.s);
        let details = self.status.details().to_owned();
        ui.horizontal(|ui| {
            ui.label(RichText::new(glyph).color(color));
            let shown = ui.label(RichText::new(&line).size(font::SMALL).color(color));
            // 原文（常常是英文的系统错误）不直接显示：悬停可见，可以复制给开发者
            if !details.is_empty() {
                let _ = shown.on_hover_text(&details);
                if link_button(ui, p, self.s.copy_details).clicked() {
                    self.copy(ui, &details);
                }
            }
        });
    }
}

/// 用系统的文件管理器打开文件夹（不存在时先建好）。
pub(super) fn open_folder(dir: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}：{e}", dir.display()))?;
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(program)
        .arg(dir)
        .spawn()
        .map(drop)
        .map_err(|e| format!("{}：{e}", dir.display()))
}

impl eframe::App for App {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if cfg!(target_os = "macos") {
            visuals.window_fill.to_normalized_gamma_f32()
        } else {
            egui::Color32::TRANSPARENT.to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        super::chrome::update_limits(ctx);
        let connected = matches!(
            self.phase,
            HostPhase::Busy {
                established: true,
                ..
            }
        );
        if let Some(start) = self.password_visible_since {
            let left = Duration::from_secs(12).saturating_sub(start.elapsed());
            if left.is_zero() || self.page != Page::Home || !ctx.input(|i| i.focused) {
                self.password_visible_since = None;
            } else {
                ctx.request_repaint_after(left);
            }
        }
        let host = self.host.as_ref();
        if let Some(status) = self.bg.update(ctx, self.s, connected, || {
            if let Some(host) = host {
                host.kick();
            }
        }) {
            self.status = status;
        }
        if self.selftest && self.host.is_none() && self.phase == HostPhase::Off {
            self.start_hosting();
        }
        if !self.selftest {
            self.check_service();
        }
        // 默认本机可以被控制：权限齐了就自动开启（只自动开一次，之后听用户的）
        if self.auto_host && !self.preview_mac && self.host_ready() && self.phase == HostPhase::Off
        {
            self.auto_host = false;
            self.start_hosting();
        }
        self.poll_host();
        // 截图台：设备码固定显示（被控端启动时会清掉它）
        if let Some(code) = std::env::var(CODE_DEMO_ENV)
            .ok()
            .and_then(|v| v.trim().parse().ok())
        {
            self.device_code = Some(code);
        }
        self.poll_presence(ctx);
        self.poll_update(ctx);

        let p = Palette::of(ctx);
        egui::TopBottomPanel::top("app-header")
            .resizable(false)
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .corner_radius(egui::CornerRadius {
                        nw: WINDOW_RADIUS,
                        ne: WINDOW_RADIUS,
                        ..Default::default()
                    }),
            )
            .show(ctx, |ui| self.app_header(ui, &p));
        egui::TopBottomPanel::bottom("app-footer")
            .resizable(false)
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .corner_radius(egui::CornerRadius {
                        sw: WINDOW_RADIUS,
                        se: WINDOW_RADIUS,
                        ..Default::default()
                    })
                    .inner_margin(pad(space::S24, 0.0)),
            )
            .show(ctx, |ui| self.footer(ui, &p));
        if ctx.screen_rect().width() < INLINE_NAV_WIDTH {
            egui::TopBottomPanel::top("compact-navigation")
                .resizable(false)
                .frame(egui::Frame::new().fill(p.surface).inner_margin(pad(8., 4.)))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S4;
                        ui.add_space(((ui.available_width() - 270.) / 2.).max(0.));
                        self.app_navigation(ui, &p);
                    });
                });
        }
        let body = ctx.available_rect();
        let gutter = ((body.width() - PAGE_MAX_WIDTH) * 0.5).max(f32::from(MAIN_MARGIN));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin {
                left: MAIN_MARGIN,
                right: MAIN_MARGIN,
                top: 16,
                bottom: 28,
            }))
            .show(ctx, |ui| {
                let area = ui.available_rect_before_wrap();
                let mut centered = ui.new_child(egui::UiBuilder::new().max_rect(
                    egui::Rect::from_center_size(
                        area.center(),
                        egui::vec2(area.width().min(PAGE_MAX_WIDTH), area.height()),
                    ),
                ));
                let ui = &mut centered;
                self.panel_height = ui.available_height();
                let page = self.page;
                let scroll_page = self.panel_height < SHORT_PANEL
                    || matches!(page, Page::Home | Page::Permissions);
                let group = (page == Page::Settings).then_some(self.settings_group);
                let mut draw = |ui: &mut egui::Ui| match page {
                    Page::Home => self.home_page(ui, &p),
                    Page::Devices => self.devices_page(ui, &p),
                    Page::Transfers => self.transfers_page(ui, &p),
                    Page::Settings => self.settings_page(ui, &p),
                    Page::Permissions => self.permissions_page(ui, &p),
                };
                if scroll_page {
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical()
                        .id_salt(("page", page, group))
                        .show(ui, draw);
                } else {
                    draw(ui);
                }
            });

        if !cfg!(target_os = "macos") {
            // 无原生装饰时，描边放在客户区之内，保证浅、深色桌面都能分清窗口边界。
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("window-outline"),
            ))
            .rect_stroke(
                ctx.screen_rect(),
                WINDOW_RADIUS,
                egui::Stroke::new(size::LINE, p.line_strong),
                egui::StrokeKind::Inside,
            );
        }
        super::chrome::resize_edges(ctx);
        // 状态行：中央区域底部的留白里（没有状态时什么都不画）
        egui::Area::new(egui::Id::new("status-line"))
            .fixed_pos(egui::pos2(body.left() + gutter, body.bottom() - 26.0))
            .order(egui::Order::Middle)
            .show(ctx, |ui| self.status_line(ui, &p));
        self.show_toast(ctx, &p);
        self.show_history_undo(ctx, &p);
        let s = self.s;
        let mut remembered = Vec::new();
        let mut open_files = None;
        let mut open_terminal = None;
        let mut file_requests = Vec::new();
        let mut stopped: Vec<String> = Vec::new();
        let mut relay_auto = false;
        // 重启对方电脑后在等它回来的窗口：把订阅看到的对方状态交给它
        for (viewer, _) in &mut self.views {
            // 关画面窗口时要问“还有文件在传，继续在后台吗”：告诉它这台设备上还有几个没传完
            viewer.set_busy_transfers(self.files.active_on(viewer.title()));
            if viewer.power_waiting() {
                let state = viewer
                    .book_addr()
                    .and_then(|addr| self.book.device_at(addr))
                    .map_or(super::power::Peer::Unknown, |d| {
                        super::power::peer_of(&self.presence.status(d))
                    });
                viewer.set_peer_state(state);
            }
        }
        self.views.retain_mut(|(viewer, remember)| {
            let outcome = viewer.show(ctx, s);
            if outcome.open_files {
                open_files = Some((viewer.title().to_owned(), viewer.origin().cloned()));
            }
            if outcome.open_terminal {
                open_terminal = Some((viewer.title().to_owned(), viewer.origin().cloned()));
            }
            if outcome.need_files {
                file_requests.push((viewer.title().to_owned(), viewer.origin().cloned()));
            }
            if outcome.stop_transfers {
                stopped.push(viewer.title().to_owned());
            }
            relay_auto |= outcome.relay_auto;
            // 认证通过、握手完成（对方的系统和电脑名到了）才记进最近连接：以前链路一通就记，
            // 那时名字还没到，记录里一直没有电脑名；密码输错的连接也被记了进去
            if outcome.established {
                if let Some(r) = remember.take() {
                    remembered.push((r, outcome.peer.0, outcome.peer.1, outcome.peer_id));
                }
            }
            outcome.open
        });
        super::yuv::collect_on_paint(ctx);
        for title in stopped {
            self.files.stop_device(&title);
        }
        // 弹框里勾了“以后打不通时自动用中继”：设置跟着改（设置页的“打不通时”也变成自动）
        if relay_auto && self.relay_policy != super::settings::RelayPolicy::Auto {
            self.relay_policy = super::settings::RelayPolicy::Auto;
            if let Err(e) = self.relay_policy.save(&self.data_dir) {
                self.status = Status::error(e.to_string());
            }
        }
        for (title, origin) in file_requests {
            let _ = self.ensure_beside(&title, origin, Intent::Files, false);
        }
        // 文件管理：走这台设备自己的文件连接（不用画面、终端那条）
        if let Some((title, origin)) = open_files {
            self.open_beside(&title, origin, Intent::Files);
        }
        let sessions: Vec<super::files_window::Session> = self
            .views
            .iter()
            .filter(|(viewer, _)| Tool::Files.serves(viewer.purpose()))
            .map(|(viewer, _)| super::files_window::Session {
                title: viewer.title().to_owned(),
                link: viewer.files_link(),
                name: viewer.peer_label(),
                phase: viewer.phase().clone(),
            })
            .collect();
        for (viewer, _) in &self.views {
            viewer.supply_file_link(&sessions);
        }
        self.files.show(ctx, &sessions);
        // 终端：走这台设备自己的终端连接（所有标签共用一条）
        if let Some((title, origin)) = open_terminal {
            self.open_beside(&title, origin, Intent::Terminal);
        }
        let remotes: Vec<super::terminal_window::Remote> = self
            .views
            .iter()
            .filter(|(viewer, _)| Tool::Terminal.serves(viewer.purpose()))
            .map(|(viewer, _)| super::terminal_window::Remote {
                title: viewer.title().to_owned(),
                link: viewer.files_link(),
                phase: viewer.phase().clone(),
            })
            .collect();
        self.terminal.show(ctx, &remotes);
        for (request, source) in [
            (self.files.take_switch(), Tool::Files),
            (self.terminal.take_switch(), Tool::Terminal),
        ] {
            let Some((title, action)) = request else {
                continue;
            };
            let intent = match action {
                "files" => Intent::Files,
                "terminal" => Intent::Terminal,
                "desktop" => Intent::Remote,
                _ => continue,
            };
            if self.focus_if_open(&title, intent) {
                continue;
            }
            // Only use the originating live tool connection, never an unrelated remembered host.
            let origin = self
                .views
                .iter()
                .find(|(v, _)| {
                    v.title() == title
                        && source.serves(v.purpose())
                        && matches!(v.phase(), super::state::ViewPhase::Connected { .. })
                        && v.files_link().is_some()
                })
                .and_then(|(v, _)| v.origin())
                .cloned();
            if let Some(origin) = origin {
                self.open_beside(&title, Some(origin), intent);
            } else {
                self.page = Page::Devices;
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        self.connection_prompt(ctx, &p);
        self.book_or_update_prompt(ctx, &p);
        self.run_focus_queue(ctx);
        self.close_idle_quiet();
        for (r, os, name, peer_id) in remembered {
            if let Err(e) = self.book.remember(&r.addr, &r.pin, os, &name, unix_now()) {
                self.status = Status::error(book_error(&e, s));
            }
            // 记下它的指纹：在线状态按指纹向服务器订阅（设备码连接的设备，设备簿里原来没有指纹）
            if let Err(e) = self.book.learn_fingerprint(&r.addr, &peer_id) {
                self.status = Status::error(book_error(&e, s));
            }
            // 记住密码：加密保存；没勾时删掉以前保存的
            if let Err(e) = self.saved_passwords.set(&r.addr, r.password.as_deref()) {
                self.status = Status::error(vault_error(&e, s));
            }
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        for (viewer, _) in &mut self.views {
            viewer.stop();
        }
        self.views.clear();
        if let Some(gl) = gl {
            super::yuv::collect(gl);
        }
        self.stop_hosting();
    }
}

/// 用系统浏览器打开网址。
fn open_url(url: &str) {
    let program = if cfg!(target_os = "windows") {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(program).arg(url).spawn() {
        log::warn!("打开网址失败 {url}：{e}");
    }
}

/// 状态点：在线绿色实心、离线灰色空心、状态未知灰圈带问号、检查中灰色实心。旁边一定有字。
fn status_dot(painter: &egui::Painter, center: egui::Pos2, p: &Palette, dot: history::Dot) {
    match dot {
        history::Dot::Online => theme::paint_dot(painter, center, p, Signal::Direct),
        history::Dot::Offline => theme::paint_dot(painter, center, p, Signal::Idle),
        history::Dot::Checking => {
            painter.circle_filled(center, size::DOT / 2.0, p.line_strong);
        }
        history::Dot::Unknown => {
            painter.circle_filled(center, size::DOT / 2., p.line_strong);
        }
    }
}

/// 设备行上的“文件”“终端”文字按钮：开着时是“已打开”样子（带对勾、说明是切到前台），
/// 没开时是普通次要按钮（对方离线不能点）。`label` 是（图标，文字）。
fn side_button(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    label: (&str, &str),
    open: bool,
    row: &history::Row,
) -> egui::Response {
    if open {
        let tip = s.open_tip.replace("{name}", label.1);
        open_button(ui, p, label.1, ControlSize::Small).on_hover_text(tip)
    } else {
        let color = if row.side_enabled {
            p.muted
        } else {
            p.disabled
        };
        let caption = format!("{}  {}", label.0, label.1);
        ui.add_enabled(
            row.side_enabled,
            egui::Button::new(text(caption, font::SMALL, Weight::Regular).color(color))
                .min_size(egui::vec2(space::S48 + space::S12, size::CONTROL_SMALL))
                .frame_when_inactive(false),
        )
    }
}

/// 表单和口令弹窗展示说明，设备页的连接工具栏只放名称和开关。
fn latency_choice(ui: &mut egui::Ui, p: &Palette, s: &Strings, enabled: &mut bool, hint: bool) {
    let switch = toggle(ui, p, enabled, s.low_latency_test, true);
    let label = ui
        .add(
            egui::Label::new(text(s.low_latency_test, font::BODY, Weight::Medium).color(p.ink))
                .sense(egui::Sense::click()),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if label.clicked() {
        *enabled = !*enabled;
    }
    let mut row = switch.union(label);
    if hint {
        row = row.union(
            ui.add(
                egui::Label::new(
                    text(s.low_latency_scope, font::SMALL, Weight::Regular).color(p.muted),
                )
                .truncate(),
            ),
        );
    }
    row.on_hover_text(s.low_latency_tip);
}

/// 窄的设备行上只有图标的“文件”“终端”按钮，开着时是“已打开”样子。
fn side_icon_button(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    label: (&str, &str),
    open: bool,
) -> egui::Response {
    if open {
        let tip = s.open_tip.replace("{name}", label.1);
        open_icon_button(ui, p, label.0, &tip, ControlSize::Small)
    } else {
        theme::quiet_icon(ui, p, label.0, label.1)
    }
}

/// 最近连接的一行：状态点、系统图标、名称和第二行、上次连接，右边 远程控制 / 终端 / 文件 / ×。
/// 离线的行主按钮是“查看原因”，终端、文件不能点。窄的时候不显示时间，终端、文件只剩图标。
fn history_row(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    row: &history::Row,
    (wide, open): (bool, OpenState),
    menu: Option<RowMenu<'_>>,
    acts: &mut Vec<Act>,
) {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), size::DEVICE_ROW),
        egui::Sense::click(),
    );
    let hot = ui.rect_contains_pointer(rect.with_max_y(rect.bottom() - 1.0))
        || response.has_focus()
        || response.context_menu_opened();
    home_art::row_feedback(ui, p, &response, hot);
    ui.painter().hline(
        rect.shrink(space::S16).x_range(),
        rect.bottom(),
        egui::Stroke::new(size::LINE, p.line_soft),
    );
    let mid = rect.center().y;
    let tile = egui::Rect::from_center_size(
        egui::pos2(rect.left() + space::S36, mid),
        egui::Vec2::splat(space::S36),
    );
    ui.painter().rect_filled(tile, radius::CONTROL, p.row_hover);
    let ink = p.ink;
    ui.painter().text(
        tile.center(),
        egui::Align2::CENTER_CENTER,
        os_icon(row.os),
        theme::font_id(font::ICON_LARGE, Weight::Regular),
        ink,
    );
    if !wide {
        let dot_center = tile.right_bottom() - egui::vec2(space::S2, space::S2);
        ui.painter().circle_filled(dot_center, space::S6, p.surface);
        status_dot(ui.painter(), dot_center, p, row.dot);
    }
    // 右边的动作先排（从右往左），名称用剩下的宽度
    let actions = egui::Rect::from_min_max(
        egui::pos2(tile.right() + space::S12, rect.top()),
        egui::pos2(rect.right() - space::S12, rect.bottom()),
    );
    let mut cell = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(actions)
            .layout(Layout::right_to_left(Align::Center)),
    );
    cell.spacing_mut().item_spacing.x = space::S6;
    if let Some((device, groups)) = menu {
        // 设备页：“…”菜单（改名、移到分组、复制设备码、删除），右键同一份
        let tip = s.more_actions.replace("{name}", &row.title);
        let more = theme::quiet_icon(&mut cell, p, icon::DOTS_THREE, &tip);
        let menu = device_menu::DeviceMenu {
            device,
            groups,
            row,
            open,
        };
        let _ = egui::Popup::menu(&more).show(|ui| menu.show(ui, p, s, acts));
        response.context_menu(|ui| menu.show(ui, p, s, acts));
    } else {
        let tip = s.more_actions.replace("{name}", &row.title);
        let more = theme::quiet_icon(&mut cell, p, icon::DOTS_THREE, &tip);
        let _ = egui::Popup::menu(&more).show(|ui| device_menu::recent(ui, p, s, row.id, acts));
        response.context_menu(|ui| device_menu::recent(ui, p, s, row.id, acts));
    }
    if open.remote {
        let tip = s.open_tip.replace("{name}", s.remote_control);
        if open_button(&mut cell, p, s.remote_control, ControlSize::Small)
            .on_hover_text(tip)
            .clicked()
        {
            acts.push(Act::Connect(row.id));
        }
    } else {
        // 在线和离线切换时为主操作保留同宽位置，避免文件和终端跟着左右移动。
        let size = ControlSize::Small;
        let width = [s.connect, s.view_reason]
            .into_iter()
            .map(|label| {
                cell.painter()
                    .layout_no_wrap(
                        label.to_owned(),
                        theme::font_id(size.font(), Weight::Semibold),
                        p.ink,
                    )
                    .size()
                    .x
                    + 2. * size.padding()
            })
            .fold(76., f32::max);
        match row.primary {
            history::Primary::Connect => {
                // 悬停的那一行是实心主按钮，其余行描边；尺寸一样，悬停不跳
                if row_primary_button(&mut cell, p, s.connect, size, hot, width).clicked() {
                    acts.push(Act::Connect(row.id));
                }
            }
            history::Primary::ViewReason => {
                if theme::secondary_button_width(&mut cell, p, s.view_reason, size, true, width)
                    .clicked()
                {
                    acts.push(Act::Reason(row.id));
                }
            }
        }
    }
    if wide || menu.is_none() {
        let compact = !wide || device_list::Columns::new(rect, s.lang).compact;
        // 只降低不可用操作的明度，不让二次淡化抹去图标。
        cell.visuals_mut().disabled_alpha = 0.76;
        let mut side = |label, opened: bool, action| {
            let enabled = row.side_enabled || opened;
            let response = if compact {
                cell.add_enabled_ui(enabled, |ui| side_icon_button(ui, p, s, label, opened))
                    .inner
            } else {
                side_button(&mut cell, p, s, label, opened, row)
            };
            if response.clicked() && enabled {
                acts.push(action);
            }
            if !enabled {
                response.on_disabled_hover_text(s.offline_cause_unknown);
            }
        };
        side(
            (icon::TERMINAL_WINDOW, s.row_terminal),
            open.terminal,
            Act::Terminal(row.id),
        );
        side((icon::FOLDER, s.row_files), open.files, Act::Files(row.id));
    }
    let actions_left = cell.min_rect().left();
    let right = if wide {
        device_list::details(ui, p, s, rect, row, actions_left)
    } else {
        actions_left - space::S12
    };
    let left = tile.right() + space::S12;
    let names = egui::Rect::from_min_max(
        egui::pos2(left, mid - space::S20),
        egui::pos2(right.max(left), mid + space::S20),
    );
    let mut text_cell = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(names)
            .layout(Layout::top_down(Align::LEFT)),
    );
    text_cell.style_mut().interaction.selectable_labels = false;
    text_cell.spacing_mut().item_spacing.y = space::S4;
    // 办公设备常用相同的前缀和不同的编号，长名称保留首尾。
    let title = theme::middle_ellipsis(
        &text_cell,
        &row.title,
        names.width(),
        theme::font_id(font::SUBTITLE, Weight::Semibold),
    );
    text_cell
        .add(egui::Label::new(text(title, font::SUBTITLE, Weight::Semibold)).truncate())
        .on_hover_text(&row.title);
    // 短行优先保留可核对的设备码，避免只看见「设备码 9…」。
    let caption = if wide {
        &row.identity
    } else if names.width() < 190. && !row.address.is_empty() {
        &row.address
    } else {
        &row.second
    };
    text_cell
        .add(
            egui::Label::new(text(caption, font::SMALL, Weight::Regular).color(p.muted)).truncate(),
        )
        .on_hover_text(format!("{}\n{}", row.identity, row.status_detail));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &row.title));
    activate_device(&response, row, open, acts);
}

/// 指针双击打开连接。键盘和读屏软件触发当前主操作，离线时可查看原因。
fn activate_device(hit: &egui::Response, row: &history::Row, open: OpenState, acts: &mut Vec<Act>) {
    let keyboard = hit.clicked() && !hit.clicked_by(egui::PointerButton::Primary);
    if !keyboard && !hit.double_clicked() {
        return;
    }
    if open.remote || row.primary == history::Primary::Connect {
        acts.push(Act::Connect(row.id));
    } else if keyboard {
        acts.push(Act::Reason(row.id));
    }
}

/// 设备行“…”菜单要的东西：设备和现有分组（编号、深度、名字）。
type RowMenu<'a> = (&'a Device, &'a [(Id, usize, String)]);

/// 系统的图标：设备列表里一眼分出 Windows、Mac、Linux。
const fn os_icon(os: PeerOs) -> &'static str {
    match os {
        PeerOs::Windows => icon::WINDOWS_LOGO,
        PeerOs::Mac => icon::APPLE_LOGO,
        PeerOs::Linux => icon::LINUX_LOGO,
        PeerOs::Unknown => icon::DESKTOP_TOWER,
    }
}

/// 树里第 `depth` 层往右缩进多少。
fn indent_of(depth: usize) -> f32 {
    space::S24 * f32::from(u8::try_from(depth).unwrap_or(u8::MAX))
}
