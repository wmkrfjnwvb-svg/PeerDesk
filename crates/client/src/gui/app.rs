//! 主窗口的左栏、连接表单、最近设备和底部本机访问区。
//! 只画控件、把操作交给会话线程；逻辑在同目录的其他模块里。

mod appearance;
mod book_dialog;
mod cloud;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod device_flow;
mod device_list;
mod device_menu;
#[cfg(test)]
mod device_tests;
mod recent_cards;
mod removal;
mod signin;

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

use super::access::{Access, Editor, Mode};
use super::background::{self, Background, Startup};
use super::book::{Book, Device, Id, Row};
use super::form::{parse_pin, parse_port, ConnectForm, Target, DEFAULT_PORT};
use super::history::{self, Undo};
use super::home::{
    book_error, connect_line, host_badge, server_badge, unix_now, Editing, HostBadge, KnownDevice,
    LineAction, Tab, TransferStart,
};
use super::i18n::{
    effective_lang, save_lang_choice, saved_lang, strings, Lang, LangChoice, Strings,
};
use super::launch::{Intent, Known, Origin, Plan, Quiet, Tool};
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
use super::session_nav;

fn workspace_background(p: &Palette) -> egui::Color32 {
    p.surface
}

/// 侧栏和安装包共用同一张位图。每个界面只解码一次。
pub(super) fn installed_icon(ctx: &egui::Context) -> Option<egui::TextureId> {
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

/// 界面放大到 200% 时的矮窗：本机访问区随首页滚动，侧栏收掉标志和外观入口，
/// 页面先保留操作，再显示标题或插图。
fn short_window(ctx: &egui::Context) -> bool {
    ctx.screen_rect().height() < 460.
}

const GROUP_ROW_HEIGHT: f32 = 40.0;
const MAIN_WINDOW: [f32; 2] = [1120.0, 720.0];
const PAGE_MAX_WIDTH: f32 = 1152.0;
const HOME_WIDTH: f32 = 812.;
const SETTINGS_WIDTH: f32 = 912.;
/// 最近连接搜索框在中英文下共用的最小和首选宽度。
const SEARCH_MIN_WIDTH: f32 = 90.0;
const SEARCH_WIDTH: f32 = 220.0;
/// 当连接错误或权限提醒展开时，列表最少还能看到两行。
const LIST_MIN_HEIGHT: f32 = size::DEVICE_ROW * 2.0;
/// 再矮时，设备页的两行筛选和标签会占满视口，需要连同页头一起滚动。
const SHORT_PANEL: f32 = 360.;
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
    crate::startup_log::write();
    peerdesk_net::connlog::start_status();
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
    /// 握手成功后才可保存到原登录账号。未登录时不新增任何本地密码。
    change: Option<(super::account::Scope, String)>,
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
    server_draft: ServerSettings,
    host_view_only: bool,
    confirm_view_only: bool,
    device_code: Option<u32>,
    /// 这次开启被控时在服务器上登记失败了（连不上服务器）：不再显示“正在获取设备码”，原因在状态栏。
    register_failed: bool,
    /// 有权限但现在采集不到本机屏幕（原因）：已登记、能控制别人，只是不能被控制。
    capture_problem: Option<String>,
    /// 已经记下“停在登录页”。
    locked_noted: bool,
    /// 上一次写进日志的主窗口状态。
    shown: String,
    net: Option<NetReport>,
    os: Os,
    guide: Guide,
    guide_checked: Instant,
    host: Option<HostHandle>,
    phase: HostPhase,
    addrs: Vec<IpAddr>,
    form: ConnectForm,
    form_password: String,
    /// 成功连接后交给当前账号服务加密保存。
    remember_password: bool,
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
    device_grid: bool,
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
    account: super::account::Account,
    signin: signin::Editor,
    entry: signin::Entry,
    cloud: cloud::Controller,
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
            Self::ThisPc => {
                if matches!(s.lang, Lang::Zh) {
                    "本机权限"
                } else {
                    "Permissions"
                }
            }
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

    fn app_chrome(&mut self, ctx: &egui::Context, p: &Palette) {
        let short = short_window(ctx);
        egui::SidePanel::left("navigation")
            .resizable(false)
            .exact_width(session_nav::RAIL)
            .frame(
                egui::Frame::new()
                    .fill(p.nav)
                    .inner_margin(pad(11., if short { 6. } else { 20. })),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = if short { space::S2 } else { space::S6 };
                if !short {
                    self.app_logo(ui);
                } else if cfg!(target_os = "macos") {
                    ui.add_space(space::S24);
                }
                self.app_navigation(ui, p);
            });
        egui::TopBottomPanel::top("app-header")
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(workspace_background(p)))
            .show(ctx, |ui| self.app_header(ui, p));
    }

    /// macOS 左上角的三个原生窗口按钮覆盖在导航栏上方。
    fn app_logo(&self, ui: &mut egui::Ui) {
        if cfg!(target_os = "macos") {
            ui.add_space(space::S16);
        }
        if let Some(logo) = session_nav::logo(ui) {
            let tip = format!(
                "{} (v{} · {})",
                self.s.open_website_tip,
                env!("CARGO_PKG_VERSION"),
                env!("PEERDESK_COMMIT")
            );
            let link = logo
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tip);
            link.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Link, true, self.s.open_website_tip)
            });
            if link.clicked() {
                open_url(update::WEBSITE);
            }
        }
    }

    /// 空白标题栏可拖动，右侧保留“更多”和窗口控制。
    fn app_header(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        ui.horizontal(|ui| {
            ui.set_height(size::TITLE_BAR);
            ui.spacing_mut().item_spacing.x = space::S4;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(space::S12);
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
                super::chrome::drag_space(ui);
            });
        });
    }

    fn app_navigation(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let active = self.files.active_transfers();
        for (page, glyph, label) in [
            (Page::Home, icon::MONITOR, s.nav_start),
            (Page::Devices, icon::DESKTOP_TOWER, s.nav_devices),
            (Page::Transfers, icon::DOWNLOAD_SIMPLE, s.nav_transfers),
        ] {
            let response = theme::destination(ui, p, glyph, label, self.page == page, true);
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
        ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
            self.server_status(ui, p);
            // 矮窗里先保证四个目的地不重叠，外观仍可在常规设置里改。
            if !short_window(ui.ctx()) {
                let button = theme::quiet_icon(ui, p, icon::SLIDERS_HORIZONTAL, s.appearance);
                egui::Popup::menu(&button)
                    .width(264.)
                    .show(|ui| self.preferences_menu(ui, p));
            }
            if theme::destination(
                ui,
                p,
                icon::GEAR_SIX,
                s.nav_settings,
                self.page == Page::Settings,
                true,
            )
            .clicked()
            {
                self.page = Page::Settings;
            }
        });
    }

    /// 窄侧栏只显示短状态，悬停或读屏可获得完整说明，点击进入网络设置。
    fn server_status(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let (state, signal) = self.connection_badge();
        let label = match (signal, self.s.lang) {
            (Signal::Direct, Lang::Zh) => self.s.connected,
            (Signal::Direct, Lang::En) => self.s.presence_online,
            (Signal::Relay, Lang::Zh) => "未连接",
            (Signal::Relay, Lang::En) => self.s.presence_offline,
            (_, Lang::Zh) => "需设置",
            (_, Lang::En) => "Invalid",
        };
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), size::CONTROL_SMALL),
            egui::Sense::click(),
        );
        let hint = format!(
            "{state}\n{} › {}",
            self.s.nav_settings, self.s.section_network
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &hint));
        let hover = theme::transition(ui, response.id.with("over"), response.hovered());
        let painter = ui.painter();
        painter.rect_filled(rect, radius::CONTROL, p.hover.gamma_multiply(hover));
        if response.has_focus() {
            painter.rect_stroke(
                rect,
                radius::CONTROL,
                egui::Stroke::new(size::LINE_STRONG, p.ring),
                egui::StrokeKind::Inside,
            );
        }
        let title = painter.layout_no_wrap(
            label.to_owned(),
            theme::font_id(font::CAPTION, Weight::Medium),
            p.muted,
        );
        let gap = size::DOT + space::S4;
        let start = rect.center() - egui::vec2((title.size().x + gap) * 0.5, 0.);
        theme::paint_dot(painter, start + egui::vec2(size::DOT * 0.5, 0.), p, signal);
        painter.galley(
            start + egui::vec2(gap, -title.size().y * 0.5),
            title,
            p.muted,
        );
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(hint)
            .clicked()
        {
            self.go_to_settings(SettingsGroup::Network);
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
        egui::Frame::new()
            .inner_margin(egui::Margin {
                left: if host { 16 } else { 0 },
                right: if host { 16 } else { 0 },
                top: if host { 20 } else { 0 },
                bottom: if host { 20 } else { 0 },
            })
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
            if let Some(why) = &self.capture_problem {
                ui.add(
                    egui::Label::new(text(why, font::SMALL, Weight::Regular).color(p.muted)).wrap(),
                );
            }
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
                self.capture_problem.is_some(),
                s,
            ),
        };
        let code = service.unwrap_or(self.device_code);
        let waiting = service.is_some()
            || (self.phase.is_on() && self.server.server(s).is_ok() && !self.register_failed);
        let width = ui.available_width();
        let wide = width >= 830.;
        let pad_x = if wide { 38. } else { 12. };
        let divider = |ui: &mut egui::Ui| {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(if wide { 44. } else { 12. }, 43.),
                egui::Sense::hover(),
            );
            ui.painter().vline(
                rect.center().x,
                rect.y_range(),
                egui::Stroke::new(1.0_f32, p.line_strong),
            );
        };
        egui::Frame::new()
            .inner_margin(pad(pad_x, if wide { 20. } else { 12. }))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = egui::vec2(0., 2.);
                ui.horizontal(|ui| {
                    ui.set_min_height(58.);
                    let state_width = if wide { 166. } else { 136. };
                    ui.allocate_ui_with_layout(
                        egui::vec2(state_width, 58.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(state_width);
                            ui.horizontal(|ui| {
                                ui.set_height(28.);
                                ui.label(text(
                                    if s.lang == Lang::Zh {
                                        "本机访问"
                                    } else {
                                        "Access"
                                    },
                                    font::BODY,
                                    Weight::Semibold,
                                ));
                                if service.is_none() {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        toggled = toggle(ui, p, &mut on, s.allow_incoming, enabled)
                                            .on_hover_text(s.allow_incoming)
                                            .changed();
                                    });
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.;
                                let _ = dot(ui, p, badge.signal);
                                let status = if self.host_view_only && on {
                                    s.view_only
                                } else {
                                    badge.label
                                };
                                ui.add(
                                    egui::Label::new(
                                        text(status, font::SMALL, Weight::Regular).color(p.muted),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(format!(
                                    "{}  {}\n{}",
                                    badge.label, self.name, badge.hint
                                ));
                            });
                        },
                    );
                    divider(ui);
                    ui.allocate_ui_with_layout(
                        egui::vec2(184., 58.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(184.);
                            let _ = muted(ui, p, s.device_code);
                            ui.horizontal(|ui| {
                                ui.set_height(size::CONTROL);
                                match code {
                                    Some(code) => {
                                        theme::local_code(ui, p, &format_code(code));
                                        if theme::quiet_icon(ui, p, icon::COPY, s.copy_address)
                                            .clicked()
                                        {
                                            self.copy(ui, &code.to_string());
                                        }
                                    }
                                    None if waiting => {
                                        ui.add(
                                            egui::Spinner::new().size(font::ICON).color(p.muted),
                                        );
                                        let _ = muted(ui, p, s.code_pending);
                                    }
                                    None => {
                                        ui.label(
                                            text("—", font::TITLE, Weight::Semibold).color(p.muted),
                                        );
                                    }
                                }
                            });
                        },
                    );
                    divider(ui);
                    ui.allocate_ui_with_layout(
                        egui::vec2(254., 58.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(254.);
                            if let Some(password) = self
                                .access
                                .as_ref()
                                .ok()
                                .filter(|_| service.is_none())
                                .and_then(Access::temporary)
                                .map(str::to_owned)
                            {
                                let _ = muted(ui, p, s.temporary);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 1.;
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
                                    // Keep all three targets anchored even if a revealed password
                                    // has a different measured width from the bullets.
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let renew = format!(
                                            "{} — {}",
                                            s.new_password, s.home_password_note
                                        );
                                        if theme::quiet_icon(ui, p, icon::ARROWS_CLOCKWISE, &renew)
                                            .clicked()
                                        {
                                            self.renew_password();
                                        }
                                        if theme::quiet_icon(ui, p, icon::COPY, s.copy_password)
                                            .clicked()
                                        {
                                            self.copy(ui, &password);
                                        }
                                        if theme::quiet_icon(ui, p, eye, tip).clicked() {
                                            self.password_visible_since = self
                                                .password_visible_since
                                                .is_none()
                                                .then(Instant::now);
                                        }
                                    });
                                });
                            } else if service.is_none() {
                                let label = match &self.access {
                                    Ok(_) => s.security_only,
                                    Err(_) if self.cloud.access_pending() => s.access_syncing,
                                    Err(why) if !why.is_empty() => why.as_str(),
                                    Err(_) => s.access_locked,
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
                        },
                    );
                    if ui.available_width() >= 104. {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let caption = if s.lang == Lang::Zh {
                                "访问设置"
                            } else {
                                "Access"
                            };
                            if link_button(
                                ui,
                                p,
                                &format!("{}  {caption}", icon::SLIDERS_HORIZONTAL),
                            )
                            .clicked()
                            {
                                self.go_to_settings(SettingsGroup::ThisPc);
                            }
                        });
                    }
                });
                // Diagnostics and an active controller must stay visible without opening settings.
                if matches!(self.phase, HostPhase::Busy { .. })
                    || self.server.server(s).is_err()
                    || self.register_failed
                    || self.capture_problem.is_some()
                    || self.access.is_err()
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
        if !self.password_prompt
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        {
            theme::select_all(&edit, &self.form.addr);
        }
        self.address_matches(&edit, p);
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

    /// Selecting a name only fills the address. A duplicate name must never pick a peer implicitly.
    fn address_matches(&mut self, edit: &egui::Response, p: &Palette) {
        let id = edit.id.with("address-matches");
        let typing = edit.changed() || edit.clicked();
        let query = self.form.addr.trim();
        if query.is_empty()
            || self.password_prompt
            || edit.ctx.input(|i| i.key_pressed(egui::Key::Enter))
        {
            egui::Popup::close_id(&edit.ctx, id);
            return;
        }
        if !typing && !egui::Popup::is_id_open(&edit.ctx, id) {
            return;
        }
        let matches: Vec<_> = self
            .book
            .devices()
            .iter()
            .filter(|d| history::matches_query(d, query) && d.code().0 != query && d.addr != query)
            .collect();
        if matches.is_empty() {
            egui::Popup::close_id(&edit.ctx, id);
            return;
        }
        let mut selected = None;
        let _ = egui::Popup::from_response(edit)
            .id(id)
            .open_memory(typing.then_some(true.into()))
            .width(edit.rect.width())
            .gap(14.)
            .show(|ui| {
                theme::menu_spacing(ui);
                egui::ScrollArea::vertical()
                    .max_height(218.)
                    .show(ui, |ui| {
                        for device in matches {
                            let (code, _) = device.code();
                            let title = device.title();
                            let width = ui.available_width();
                            let name = theme::middle_ellipsis(
                                ui,
                                &title,
                                (width * 0.48).max(32.),
                                theme::font_id(font::BODY, Weight::Medium),
                            );
                            let caption = if title == code {
                                code.clone()
                            } else {
                                format!("{name}    {code}")
                            };
                            if ui
                                .add_sized(
                                    [width, 36.],
                                    egui::Button::new(
                                        text(caption, font::BODY, Weight::Medium).color(p.ink),
                                    )
                                    .truncate()
                                    .frame_when_inactive(false),
                                )
                                .on_hover_text(format!("{title}\n{code}"))
                                .clicked()
                            {
                                selected = Some(code);
                                ui.close();
                            }
                        }
                    });
            });
        if let Some(addr) = selected {
            self.form.addr = addr;
            self.target_changed();
            self.focus_addr = true;
        }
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
        self.remember_password = false;
        self.cloud.lookup = None;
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
    fn connect_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let mut submit = false;
        // 表单里填的这台设备上哪些功能已经开着：按钮显示“已打开”，点它是切到那个窗口
        let form_title = super::launch::title_of_device(self.form.addr.trim(), &self.form.pin, s)
            .unwrap_or_default();
        let open = self.open_snapshot().of(&form_title);
        let compact_height = short_window(ui.ctx());
        Self::home_column(ui, false, |ui| {
            let width = ui.available_width();
            if !compact_height {
                // 窄列英文标题约为字号的 15 倍，随列宽收至 20 点，保持一行。
                let title_size = 30_f32.min((width / 15.).max(font::TITLE));
                ui.label(text(s.home_connect_title, title_size, Weight::Semibold).color(p.ink));
                ui.add_space(space::S12);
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
                        s.row_files,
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
            let height = if tall { 70. } else { 54. };
            let stroke = ui.painter().add(egui::Shape::Noop);
            let rect = egui::Frame::new()
                .fill(p.surface)
                .corner_radius(radius::PANEL)
                .inner_margin(if tall { 7 } else { 5 })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.x = 4.;
                    ui.horizontal(|ui| {
                        ui.set_height(height - if tall { 14. } else { 10. });
                        let button = if opened {
                            // Include the check mark, translated label and button padding
                            // in the reserved width before allocating the address editor.
                            let size = ControlSize::Large;
                            let title = ui.painter().layout_no_wrap(
                                format!("{}  {label}", icon::CHECK),
                                theme::font_id(size.font(), Weight::Medium),
                                p.direct.text,
                            );
                            title.size().x + 2. * size.padding() + 2.
                        } else {
                            105.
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
                            let action = match self.connect_mode {
                                Intent::Remote => s.connect,
                                Intent::Files => s.row_files,
                                Intent::Terminal => s.row_terminal,
                            };
                            let title = if width > 480. {
                                format!("{action}  {}", icon::ARROW_RIGHT)
                            } else {
                                action.to_owned()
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
                    radius::PANEL,
                    egui::Stroke::new(
                        if focused { 3.0_f32 } else { 1.0_f32 },
                        border.gamma_multiply(if focused { 0.18 } else { 0.12 }),
                    ),
                    egui::StrokeKind::Outside,
                ),
            );
            ui.painter().rect_stroke(
                rect,
                radius::PANEL,
                egui::Stroke::new(1.0_f32, border),
                egui::StrokeKind::Inside,
            );
            if let Some(error) = self.form_error.as_ref() {
                ui.colored_label(p.problem.text, error);
            }
            // 即便当前选中了文件或终端，下面的最近连接仍可直接启动远程桌面。
            ui.add_space(if compact_height { space::S8 } else { space::S4 });
            ui.horizontal(|ui| {
                // 切换入口时不挪动下方的连接反馈或最近设备。
                ui.set_min_height(space::S28);
                if ui.available_width() > 165. {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let secure = if s.lang == Lang::Zh {
                            "连接已加密"
                        } else {
                            "Encrypted connection"
                        };
                        ui.label(
                            text(
                                format!("{}  {secure}", icon::LOCK_SIMPLE),
                                font::SMALL,
                                Weight::Regular,
                            )
                            .color(p.muted),
                        )
                        .on_hover_text("QUIC · TLS 1.3");
                    });
                }
            });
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
        if self.signin_prompt(ctx, p) || !self.password_prompt || self.poll_password() {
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
                if self.checking_peer() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(if s.lang == Lang::Zh {
                            "正在验证同账号设备…"
                        } else {
                            "Verifying your device…"
                        });
                    });
                    return false;
                }
                let enter = self.password_entry(ui, p, compact);
                self.cloud_remember(ui, p);
                ui.add_space(m.gap);
                m.actions(ui, p, s.connect, s.cancel) || enter
            });
        if modal.inner {
            self.connect_from_form();
            self.password_prompt = self.password_error.is_some();
        } else if modal.should_close() {
            self.password_prompt = false;
            self.focus_password = false;
            self.form_password.clear();
            self.remember_password = false;
            self.cloud.lookup = None;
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
        let mut all = match devices_tab {
            None => self.book.recent(usize::MAX),
            Some(Tab::Recent | Tab::Groups | Tab::Network) => {
                // Clearing home history must not hide a saved device in the address book.
                let mut all: Vec<_> = self.book.devices().iter().collect();
                all.sort_by_key(|d| std::cmp::Reverse(d.last_used));
                all
            }
            Some(Tab::Favorites) => self.book.favorites(),
        };
        if devices_tab.is_some() {
            all.sort_by_key(|d| self.list_status(d, now) != super::presence::Presence::Online);
        }
        let total = all.len();
        let (query, filter) = if devices_tab.is_some() {
            (self.history_query.as_str(), self.history_filter)
        } else {
            ("", history::Filter::All)
        };
        let kept = history::filter_rows(&all, query, filter, |d| self.list_status(d, now));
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
            let stacked = on_devices_page && ui.available_width() < 600. && total > 0;
            ui.horizontal(|ui| {
                ui.set_min_height(size::CONTROL);
                if on_devices_page {
                    self.device_count(ui, p, &rows, total, server_only);
                } else {
                    ui.label(text(s.recent_title, font::HEADING, Weight::Semibold));
                    if shown < total {
                        let _ = muted(ui, p, &history::count_text(total, shown, s));
                    }
                }
                if total == 0 {
                    return;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = space::S12;
                    if on_devices_page {
                        ui.spacing_mut().item_spacing.x = 4.;
                        device_list::view_switch(ui, p, s.lang, &mut self.device_grid);
                        self.recent_filter_menu(ui, p, &mut acts);
                        if !stacked {
                            self.history_search(ui, p);
                        }
                    } else {
                        let all = if s.lang == Lang::Zh {
                            "所有设备"
                        } else {
                            "All devices"
                        };
                        if link_button(ui, p, &format!("{all}  {}", icon::ARROW_RIGHT)).clicked() {
                            self.page = Page::Devices;
                            self.tab = Tab::Recent;
                        }
                    }
                });
            });
            if stacked {
                ui.horizontal(|ui| self.history_search(ui, p));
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
            history::Content::List if !on_devices_page => {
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
            history::Content::List if self.device_grid => {
                let height = self.panel_height - (ui.cursor().top() - ui.min_rect().top());
                let snapshot = self.open_snapshot();
                let groups = self.book.group_list();
                recent_cards::cards(
                    ui,
                    p,
                    s,
                    &rows,
                    height,
                    |id| self.open_of(&snapshot, id),
                    &mut acts,
                    |ui, row, open, acts| {
                        if let Some(device) = self.book.device(row.id) {
                            device_menu::DeviceMenu {
                                device,
                                groups: &groups,
                                row,
                                open,
                            }
                            .show(ui, p, s, acts);
                        }
                    },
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
                let groups = self.book.group_list();
                let devices: std::collections::HashMap<_, _> =
                    self.book.devices().iter().map(|d| (d.id, d)).collect();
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
            .fill(workspace_background(p))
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
                });
            });
            ui.add_space(space::S12);
        }
        if self.account.snapshot().0.directory_failed {
            ui.colored_label(
                p.problem.text,
                if self.s.lang == Lang::Zh {
                    "设备同步失败，稍后会重试。"
                } else {
                    "Device sync failed. Retrying automatically."
                },
            );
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
        let compact = short_window(ui.ctx());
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
        // 启动阶段不读取旧密码库。真实会话必须先得到当前账号服务的明确答复。
        let access = if cfg!(test)
            || std::env::var_os(SELFTEST_ENV).is_some()
            || std::env::var_os(PREVIEW_MAC_ENV).is_some()
        {
            Access::from_server(None)
        } else {
            Err(String::new())
        };
        let editor = Editor::new(Mode::Temporary);
        let status = Status::info(s.ready);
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
        let cloud = cloud::Controller::load(&data_dir);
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
        let book = if preview_mac || std::env::var_os(SELFTEST_ENV).is_some() {
            Book::load(&data_dir, unix_now())
        } else {
            Book::empty()
        };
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
            device_grid: false,
            editing: None,
            book_error: None,
            menu_open: None,
            removal: None,
            focus_addr: true,
            connect_mode: Intent::Remote,
            focus_password: false,
            password_prompt: false,
            server_draft: server.as_ref().cloned().unwrap_or_default(),
            server: server.unwrap_or_default(),
            host_view_only,
            confirm_view_only: false,
            device_code: std::env::var(CODE_DEMO_ENV)
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            register_failed: false,
            capture_problem: None,
            locked_noted: false,
            shown: String::new(),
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
            remember_password: false,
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
            account: {
                let ctx = ctx.clone();
                super::account::Account::new(
                    Arc::new(move || ctx.request_repaint()),
                    std::env::var_os(SELFTEST_ENV).is_some(),
                    destination,
                )
            },
            signin: signin::Editor::default(),
            entry: signin::Entry::new(destination),
            cloud,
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
        self.cloud.host_server = server;
        self.register_failed = false;
        self.capture_problem = None;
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

    fn connect(&mut self, origin: Origin, remember: Option<Remember>) {
        // 点“终端”“文件”来的：只要这个窗口，连接也不要画面（被控端不采集、不编码）
        let intent = remember
            .as_ref()
            .map_or(Intent::Remote, |r| self.launch.take_for(&r.addr));
        self.start_session(origin, intent, remember, true);
    }

    /// 连一次 `target`，用途按 `intent`。终端、文件的连接替掉同一台设备上已经结束的同一用途的会话
    /// （窗口按标题认会话，留着结束的会认错）。
    fn start_session(
        &mut self,
        origin: Origin,
        intent: Intent,
        remember: Option<Remember>,
        show: bool,
    ) {
        self.serial += 1;
        let title = super::launch::title_of(&origin.target);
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
        let again: super::viewer::Reconnect = {
            let tickets = self.account.tickets.clone();
            let sign_in = signin::login_required(self.s.lang == Lang::Zh);
            let untrusted = signin::signal_warning(self.s.lang == Lang::Zh);
            let (target, password, purpose) = (
                origin.target.clone(),
                origin.password.clone(),
                intent.purpose(),
            );
            let binding = origin.binding.clone();
            let login = super::session::Login {
                issued: origin.issued,
                renewer: self.account.renewer(&origin),
            };
            let (dir, repaint) = (self.data_dir.clone(), Arc::clone(&self.repaint));
            let relay = self.relay_policy;
            // 当前会话和重连固定使用同一选择。已有窗口、终端和文件连接不受影响。
            let mode = match intent {
                Intent::Remote => {
                    super::session::ViewMode::with_low_latency(peerdesk_net::latency::enabled())
                }
                Intent::Terminal | Intent::Files => super::session::ViewMode::default(),
            };
            Box::new(move || {
                // 每次新建或重连都重新读取凭证，绝不写进 Origin 或设备簿。
                let mut current = target.clone();
                if !tickets.prepare(&mut current, binding.as_ref()) {
                    return Err(if tickets.untrusted_signal(&target) {
                        untrusted
                    } else {
                        sign_in
                    });
                }
                Ok(start_view_in_mode(
                    purpose,
                    current,
                    &password,
                    dir.clone(),
                    relay,
                    Arc::clone(&repaint),
                    mode.clone(),
                    login.clone(),
                ))
            })
        };
        let handle = match again() {
            Ok(handle) => handle,
            Err(message) => {
                self.status = Status::error(message);
                self.toast = Some((message.into(), Instant::now()));
                if self.needs_login(&origin.target) {
                    self.signin.open_cloud();
                }
                return;
            }
        };
        // 进度和失败原因显示在连接表单下面（见 `connect_feedback`），不再另外写一条状态；
        // 只开终端、文件的连接没有观看窗口，进度和失败原因由它的窗口自己说
        self.form_error = None;
        self.password_error = None;
        let book_addr = remember.as_ref().map(|r| r.addr.clone());
        let mut viewer = Viewer::with_purpose(self.serial, title.clone(), handle, intent.purpose())
            .with_origin(origin);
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
    fn open_beside(&mut self, title: &str, origin: Option<Origin>, intent: Intent) {
        self.ensure_beside(title, origin, intent, true);
    }

    /// 同 [`Self::open_beside`]，`show` 为假时只保证连接在、不弹窗口（粘贴文件走文件通道，进度在传输窗口里）。
    /// 返回连接是不是已经有（或刚开始连）：没有原画面会话的连接信息、连不了时为假。
    fn ensure_beside(
        &mut self,
        title: &str,
        origin: Option<Origin>,
        intent: Intent,
        show: bool,
    ) -> bool {
        let plan = super::launch::plan(intent, title, &self.known());
        match (plan, origin) {
            (Plan::Connect, Some(o)) => {
                self.start_session(o, intent, None, show);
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
            Ok(target) => {
                if self.needs_login(&target) {
                    self.focus_password = true;
                    self.signin.open_cloud();
                    return;
                }
                if let Err(e) = super::form::require_password(&self.form_password, self.s) {
                    self.password_error = Some(e);
                    self.focus_password = true;
                    return;
                }

                let pin = match target {
                    Target::Addr { .. } => self.form.pin.clone(),
                    Target::Device { .. } => String::new(),
                };
                let password = std::mem::take(&mut self.form_password);
                let change = self.cloud_change(&target, &password);
                self.remember_password = false;
                let remember = Some(Remember {
                    addr: self.form.remembered(),
                    pin,
                    change,
                });
                self.cloud.lookup = None;
                self.connect(
                    Origin {
                        target,
                        password,
                        binding: None,
                        issued: Instant::now(),
                    },
                    remember,
                );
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

    /// 主窗口上“能不能被控制、连没连服务器”显示的变了就写一行。
    fn log_shown(&mut self, locked: bool) {
        // 停在登录页时不登记、也不能被控制：每分钟的状态行要说得出这个原因
        if locked && self.host.is_none() && !self.locked_noted {
            self.locked_noted = true;
            peerdesk_net::connlog::set_hosting(Err("停在登录页，还没登录账号".to_owned()));
        } else if !locked && self.locked_noted {
            self.locked_noted = false;
            if self.host.is_none() {
                peerdesk_net::connlog::set_hosting(Err("允许被控制没有开".to_owned()));
            }
        }
        let s = self.s;
        let badge = host_badge(
            &self.phase,
            self.server.server(s).is_ok(),
            self.host_ready(),
            self.capture_problem.is_some(),
            s,
        );
        let quote = peerdesk_net::connlog::quote;
        let now = format!(
            "signin_page={} host={} server={} register_failed={} status={} capture_note={}",
            u8::from(locked),
            quote(badge.label),
            quote(self.connection_badge().0),
            u8::from(self.register_failed),
            if self.status.error {
                quote(&self.status.line(s))
            } else {
                "none".to_owned()
            },
            self.capture_problem
                .as_deref()
                .map_or_else(|| "none".to_owned(), quote),
        );
        if self.shown != now {
            peerdesk_net::conn!("ui", "area=home {now}");
            self.shown = now;
        }
    }

    fn poll_host(&mut self) {
        let events = self.host.as_ref().map(HostHandle::poll).unwrap_or_default();
        for event in events {
            if let HostEvent::Registered { code, .. } = event {
                self.device_code = Some(code);
                self.cloud.registered(&self.data_dir, code);
                self.register_failed = false;
            }
            if let HostEvent::RegisterFailed(_) = &event {
                self.register_failed = true;
            }
            if let HostEvent::CaptureProblem(why) = &event {
                self.capture_problem.clone_from(why);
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
                self.capture_problem = None;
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
                            Origin {
                                target,
                                password: access.self_password().to_owned(),
                                binding: None,
                                issued: Instant::now(),
                            },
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
        let mut save = None;
        theme::settings_section(ui, p, |ui| {
            if self.cloud.access_pending() {
                section_title(ui, s.access_title, |_| {});
                ui.horizontal(|ui| {
                    ui.spinner();
                    let _ = muted(ui, p, s.access_syncing);
                });
                return;
            }
            let Ok(access) = &mut self.access else {
                section_title(ui, s.access_title, |_| {});
                if let Err(why) = &self.access {
                    ui.colored_label(
                        p.problem.text,
                        if why.is_empty() {
                            s.access_locked
                        } else {
                            why.as_str()
                        },
                    );
                }
                if secondary_button(ui, p, s.access_retry, ControlSize::Small, true).clicked() {
                    self.request_access(None);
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
                        match access.record(editor, s) {
                            Ok(record) => save = Some(record),
                            Err(why) => editor.error = Some(why.into()),
                        }
                    }
                    if secondary_button(ui, p, s.cancel, ControlSize::Medium, true).clicked() {
                        *editor = Editor::new(access.mode);
                    }
                });
            }
        });
        if let Some(record) = save {
            self.request_access(Some(record));
        }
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
        theme::settings_section(ui, p, |ui| {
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
        theme::settings_section(ui, p, |ui| {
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

    /// 会话因为密码不对结束了：填好这台设备，等用户重新输入密码。
    fn ask_password(&mut self, addr: String) {
        if let Some(id) = self.book.device_at(&addr).map(|d| d.id) {
            return self.connect_device(id, Intent::Remote);
        }
        self.cloud.lookup = None;
        self.remember_password = false;
        self.form_password.clear();
        self.form.addr = addr;
        self.form.pin.clear();
        self.form_error = None;
        self.launch.clear();
        self.connect_mode = Intent::Remote;
        self.page = Page::Home;
        self.focus_password = true;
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
        self.cloud.lookup = None;
        self.remember_password = false;
        self.form_password.clear();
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
            Act::Favorite(id, on) => {
                if on
                    && self.book.device(id).is_some_and(|d| {
                        super::account::valid_code9(&d.addr)
                            && self.account.snapshot().0.directory.full_for(&d.addr)
                    })
                {
                    self.book_error = Some(
                        signin::error_text(super::account::Failure::BookFull, s.lang == Lang::Zh)
                            .into(),
                    );
                    return;
                }
                self.book
                    .set_favorite(id, on, now)
                    .map(|()| self.sync_contact(id))
            }
            Act::Move(id, group) => self
                .book
                .move_device(id, group, now)
                .map(|()| self.sync_contact(id)),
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
            let previous = if let Editing::RenameDevice(id) = editor.target {
                self.book.device(id).map(|d| (id, d.title()))
            } else {
                None
            };
            let renamed_group = matches!(editor.target, Editing::RenameGroup(_));
            if editor.finished(ctx, p, self.s, &mut self.book) {
                if renamed_group {
                    self.sync_group_changes();
                }
                self.editing = None;
                if let Some((id, name)) = previous {
                    if self.book.device(id).is_some_and(|d| d.title() != name) {
                        self.sync_contact(id);
                    }
                }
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
            .fill(workspace_background(p))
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
                                let status = self.list_status(&device, unix_now());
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
    /// 本机访问区放不下一行时横向滚动，设备码和临时密码始终够得着。
    fn local_access(&mut self, ui: &mut egui::Ui, p: &Palette) {
        const MIN_WIDTH: f32 = 636.;
        if ui.available_width() >= MIN_WIDTH {
            self.this_pc_card(ui, p);
            return;
        }
        egui::ScrollArea::horizontal()
            .id_salt("local-access-row")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(MIN_WIDTH);
                self.this_pc_card(ui, p);
            });
    }

    fn home_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.set_max_width(ui.available_width().min(PAGE_MAX_WIDTH));
        self.update_notice(ui, p);
        self.permission_guide(ui, p);
        ui.add_space(((self.panel_height - 420.) * 0.33).clamp(6., 104.));
        self.connect_card(ui, p);
        self.terminal_in_use(ui, p);
        ui.add_space(((self.panel_height - 400.) * 0.23).clamp(12., 58.));
        self.recent_section(ui, p, None);
        if short_window(ui.ctx()) {
            ui.add_space(space::S12);
            egui::Frame::new()
                .fill(home_art::host_fill(p))
                .show(ui, |ui| self.local_access(ui, p));
        }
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

    /// 内页始终使用同一排顶部标签，避免与左侧主导航混淆。
    fn settings_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if ui.available_height() > 450. {
            ui.add_space(space::S12);
            ui.label(text(self.s.nav_settings, 27., Weight::Semibold));
            ui.add_space(space::S16);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::S12;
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
        ui.separator();
        self.settings_body(ui, p);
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

    /// 常规设置。权限单独归入本机权限标签。
    fn settings_general(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let zh = s.lang == Lang::Zh;
        let row = |ui: &mut egui::Ui,
                   title: &str,
                   description: &str,
                   action: &mut dyn FnMut(&mut egui::Ui)| {
            theme::settings_section(ui, p, |ui| {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2((ui.available_width() - 260.).max(150.), 48.),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 5.;
                            ui.label(text(title, font::BODY, Weight::Semibold));
                            let _ = muted(ui, p, description);
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), action);
                });
            });
        };
        if self.font_fallback_missing {
            notice(ui, p, Signal::Relay, |ui, colors| {
                ui.label(RichText::new(s.font_fallback_missing).color(colors.text))
            });
        }
        self.account_card(ui, p);
        row(
            ui,
            s.language,
            if zh {
                "界面显示语言"
            } else {
                "App language"
            },
            &mut |ui| self.language_menu(ui, p),
        );
        row(
            ui,
            s.appearance,
            if zh {
                "选择应用的配色"
            } else {
                "Choose the app color scheme"
            },
            &mut |ui| {
                let chosen = appearance::picker(ui, p, s, self.appearance);
                self.set_appearance(ui.ctx(), chosen);
            },
        );
        row(
            ui,
            s.reduce_motion,
            if zh {
                "减少工具栏和页面切换时的动画"
            } else {
                "Reduce transitions in the app"
            },
            &mut |ui| theme::reduce_motion_option(ui, p, s, &self.data_dir),
        );
        if let Some(status) = self.bg.settings_card(ui, p, s) {
            self.status = status;
        }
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
        theme::settings_section(ui, p, |ui| {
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
        theme::settings_section(ui, p, |ui| {
            // 现在用的是哪个服务器、连上没有（默认官方服务器，什么都不用填）
            let (state, signal) = self.connection_badge();
            let in_use = if self.server.is_custom() {
                format!("{}  {}", s.server_custom, self.server.address())
            } else {
                format!(
                    "{}  {}",
                    s.server_official,
                    peerdesk_net::rendezvous::OFFICIAL_HOST
                )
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
            // 自建服务器和指纹收在“高级”里；填了自己的服务器时默认展开
            let mut save = false;
            let mut official = false;
            let enabled = !self.account.snapshot().1;
            let jump = std::mem::take(&mut self.signin.jump_to_server);
            if jump {
                ui.scroll_to_cursor(Some(Align::Min));
            }
            egui::CollapsingHeader::new(text(s.section_advanced, font::BODY, Weight::Semibold))
                .id_salt("server-advanced")
                .open(jump.then_some(true))
                .default_open(self.server_draft.is_custom())
                .show(ui, |ui| {
                    ui.label(text(s.own_server, font::BODY, Weight::Semibold));
                    ui.add(
                        egui::Label::new(
                            text(s.own_server_hint, font::SMALL, Weight::Regular).color(p.muted),
                        )
                        .wrap(),
                    );
                    for (label, value, secret) in [
                        (
                            s.server_addr,
                            self.server_draft.addr.get_or_insert_default(),
                            false,
                        ),
                        (s.server_pin, &mut self.server_draft.pin, false),
                    ] {
                        ui.add_space(space::S4);
                        let _ = muted(ui, p, label);
                        let r = big_input(ui, p, value, "", secret);

                        save |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    }
                    ui.add_space(space::S8);
                    let _ = muted(
                        ui,
                        p,
                        if s.lang == Lang::Zh {
                            "切换服务器会退出本机当前账号。"
                        } else {
                            "Switching servers signs you out on this device."
                        },
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S10;
                        save |=
                            primary_button(ui, p, s.save, ControlSize::Medium, enabled).clicked();
                        if !self.server_draft.address().is_empty() {
                            official = secondary_button(
                                ui,
                                p,
                                s.use_official,
                                ControlSize::Medium,
                                enabled,
                            )
                            .clicked();
                        }
                    });
                });
            if official || (save && self.server_draft.address().is_empty()) {
                self.server_draft.use_official();
                save = true;
            }
            if save && enabled {
                self.status = match self.server_draft.server(s) {
                    Err(e) => Status::error(e),
                    Ok(server) => match self.server_draft.save(&self.data_dir) {
                        // 本机正在被控：下次开启时用新服务器登记。
                        Ok(()) => {
                            self.apply_server(self.server_draft.clone(), server);
                            self.toast = Some((s.saved.to_owned(), Instant::now()));
                            Status::info(s.saved)
                        }
                        Err(e) => Status::error(e.to_string()),
                    },
                };
            }
        });
        theme::settings_section(ui, p, |ui| {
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
        theme::settings_section(ui, p, |ui| {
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
            if !short_window(ui.ctx()) {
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
        theme::settings_section(ui, p, |ui| {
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
                            Origin {
                                target,
                                password: access.self_password().to_owned(),
                                binding: None,
                                issued: Instant::now(),
                            },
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
        let english = std::ptr::eq(s, strings(Lang::En));
        let names = mac_settings_names(major, english);
        ui.label(text(s.perm_title, font::TITLE, Weight::Semibold));
        ui.add_space(space::S4);
        let _ = muted(ui, p, s.perm_subtitle);
        ui.add_space(space::S14);

        let clicked = permission_controls(
            ui,
            p,
            s,
            &names,
            self.perms.screen_capture,
            self.perms.input_injection,
        );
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

    /// 已缓存设备号不代表当前注册仍有效，页脚与网络设置共用状态。
    fn connection_badge(&self) -> (&'static str, Signal) {
        let registered = (self.device_code.is_some() && !self.register_failed)
            || self
                .service
                .as_ref()
                .is_some_and(|st| st.running && st.code.is_some());
        server_badge(
            self.server.server(self.s).is_ok(),
            registered,
            self.presence.live(),
            self.register_failed,
            self.s,
        )
    }

    /// 只显示真实会话的中继字节数，避免误读为账户总余额。
    fn preferences_menu(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        ui.spacing_mut().item_spacing.y = space::S8;
        let relay_bytes = self
            .views
            .iter()
            .filter_map(|(v, _)| v.relay_usage_bytes())
            .fold(0_u64, u64::saturating_add);
        let (rule, _) =
            ui.allocate_exact_size(egui::vec2(space::S12, space::S16), egui::Sense::hover());
        ui.painter().vline(
            rule.center().x,
            rule.y_range(),
            egui::Stroke::new(size::LINE, p.line),
        );
        ui.label(
            text(
                format!(
                    "{}  {}",
                    icon::CHART_BAR,
                    s.relay_sidebar_usage
                        .replace("{size}", &super::files::size_text(relay_bytes))
                ),
                font::SMALL,
                Weight::Regular,
            )
            .color(p.muted),
        )
        .on_hover_text(s.relay_sidebar_usage_hint);
        ui.separator();
        ui.horizontal(|ui| {
            self.language_menu(ui, p);
            self.appearance_switch(ui, p);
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
        // Glow may render to an opaque swapchain. Paint every pixel even when
        // the system compositor does not support a per-pixel alpha channel.
        visuals.panel_fill.to_opaque().to_normalized_gamma_f32()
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
        let p = Palette::of(ctx);
        let locked = !self.selftest && !self.preview_mac && self.show_entry(ctx, &p);
        if !self.selftest && !self.preview_mac {
            self.sync_access(locked);
        }
        if locked && self.host.is_some() && self.phase != HostPhase::Stopping {
            self.auto_host = true;
            self.stop_hosting();
        }
        // 两种模式都要等当前账号通过验证后再登记。
        if !locked
            && self.auto_host
            && self.access.is_ok()
            && !self.preview_mac
            && self.host_ready()
            && self.phase == HostPhase::Off
        {
            self.auto_host = false;
            self.start_hosting();
        }
        self.poll_host();
        self.log_shown(locked);
        // 截图台：设备码固定显示（被控端启动时会清掉它）
        if let Some(code) = std::env::var(CODE_DEMO_ENV)
            .ok()
            .and_then(|v| v.trim().parse().ok())
        {
            self.device_code = Some(code);
        }
        self.poll_cloud();
        if !locked {
            self.poll_presence(ctx);
            self.poll_update(ctx);
            self.workspace(ctx, p);
        }
        self.session_windows(ctx, locked);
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

impl App {
    fn workspace(&mut self, ctx: &egui::Context, p: Palette) {
        if session_nav::take_settings(ctx) {
            self.page = Page::Settings;
        }
        self.app_chrome(ctx, &p);
        if self.page == Page::Home && !short_window(ctx) {
            egui::TopBottomPanel::bottom("local-access")
                .resizable(false)
                .show_separator_line(true)
                .frame(egui::Frame::new().fill(home_art::host_fill(&p)))
                .show(ctx, |ui| self.local_access(ui, &p));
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
                let page_width = match self.page {
                    Page::Home => HOME_WIDTH,
                    Page::Settings => SETTINGS_WIDTH,
                    Page::Devices | Page::Transfers | Page::Permissions => PAGE_MAX_WIDTH,
                };
                let mut centered = ui.new_child(egui::UiBuilder::new().max_rect(
                    egui::Rect::from_center_size(
                        area.center(),
                        egui::vec2(area.width().min(page_width), area.height()),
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
                egui::CornerRadius::ZERO,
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
    }

    // 正在传输的文件和已打开的会话仍然需要处理关闭、进度与清理事件。
    fn session_windows(&mut self, ctx: &egui::Context, locked: bool) {
        let p = Palette::of(ctx);
        let s = self.s;
        let mut remembered = Vec::new();
        let mut open_files = None;
        let mut open_terminal = None;
        let mut file_requests = Vec::new();
        let mut stopped: Vec<String> = Vec::new();
        let mut relay_auto = false;
        let mut enter_password = None;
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
            if outcome.enter_password {
                enter_password = Some(viewer.book_addr().map_or_else(
                    || viewer.title().trim_start_matches(TITLE_PREFIX).to_owned(),
                    str::to_owned,
                ));
            }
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
        if let Some(addr) = enter_password {
            self.ask_password(addr);
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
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
        if !locked {
            self.connection_prompt(ctx, &p);
            self.book_or_update_prompt(ctx, &p);
            self.run_focus_queue(ctx);
        }
        self.close_idle_quiet();
        for (r, os, name, peer_id) in remembered {
            if let Err(e) = self.book.remember(&r.addr, &r.pin, os, &name, unix_now()) {
                self.status = Status::error(book_error(&e, s));
            }
            // 记下它的指纹：在线状态按指纹向服务器订阅（设备码连接的设备，设备簿里原来没有指纹）
            if let Err(e) = self.book.learn_fingerprint(&r.addr, &peer_id) {
                self.status = Status::error(book_error(&e, s));
            }
            if let Some((scope, secret)) = r.change {
                self.queue_cloud(super::account::Job::Write {
                    scope,
                    code: r.addr,
                    secret: Some((secret, peer_id)),
                });
            }
        }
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
            egui::Button::new(text(&caption, font::SMALL, Weight::Regular).color(color))
                .min_size(egui::vec2(space::S48 + space::S12, size::CONTROL_SMALL))
                .frame_when_inactive(false),
        )
    }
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
    recent_cards::device(ui, row, tile.center(), 50.);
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
    if rect.width() >= 480. || menu.is_none() {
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
    text_cell.spacing_mut().item_spacing.y = space::S2;
    // 办公设备常用相同的前缀和不同的编号，长名称保留首尾。
    let title = theme::middle_ellipsis(
        &text_cell,
        &row.title,
        names.width(),
        theme::font_id(font::BODY, Weight::Semibold),
    );
    text_cell
        .add(egui::Label::new(text(title, font::BODY, Weight::Semibold)).truncate())
        .on_hover_text(&row.title);
    let caption = if wide {
        row.identity.clone()
    } else {
        format!("{} · {}", row.identity, row.status)
    };
    text_cell
        .add(
            egui::Label::new(text(&caption, font::SMALL, Weight::Regular).color(p.muted))
                .truncate(),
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

fn permission_controls(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    names: &peerdesk_platform::guide::MacSettingsNames,
    capture: bool,
    input: bool,
) -> Option<Action> {
    // 两项权限的状态
    let items = [
        (names.screen, s.perm_screen_what, capture, icon::MONITOR),
        (names.input, s.perm_input_what, input, icon::CURSOR_CLICK),
    ];
    let mut clicked = None;
    let [recording, accessibility] = items;
    let mut show = |ui: &mut egui::Ui, screen: bool| {
        let (name, what, ok, glyph) = if screen { recording } else { accessibility };
        panel(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(glyph).size(font::TITLE).color(p.ink));
                ui.label(text(name, font::BODY, Weight::Semibold));
                if ok {
                    let _ = pill(ui, p, s.perm_granted, Signal::Direct);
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
            ui.horizontal_wrapped(|ui| {
                let (request, settings) = if screen {
                    (Action::RequestScreen, Action::OpenScreenSettings)
                } else {
                    (Action::RequestInput, Action::OpenInputSettings)
                };
                // 只强调下一项待授权的操作。
                let button = if screen != capture {
                    primary_button
                } else {
                    secondary_button
                };
                if button(ui, p, s.perm_request, ControlSize::Medium, true).clicked() {
                    clicked = Some(request);
                }
                if secondary_button(ui, p, s.perm_open_settings, ControlSize::Medium, true)
                    .clicked()
                {
                    clicked = Some(settings);
                }
            });
        });
    };
    // 两列时每栏需容纳完整的英文系统设置名称、状态和按钮。
    if ui.available_width() >= 920. {
        ui.columns(2, |cols| {
            for (col, screen) in cols.iter_mut().zip([true, false]) {
                show(col, screen);
            }
        });
    } else {
        show(ui, true);
        ui.add_space(space::S6);
        show(ui, false);
    }
    clicked
}

#[cfg(test)]
mod permission_tests {
    use super::*;
    use crate::gui::i18n::Lang;
    #[test]
    fn guide_actions_fit_the_available_content_area() {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        for lang in [Lang::En, Lang::Zh] {
            let s = strings(lang);
            let names = mac_settings_names(15, lang == Lang::En);
            for w in [500., 580., 700., 840., 940., 1020.] {
                let frame = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(w, 800.),
                    )),
                    ..Default::default()
                };
                let out = ctx.run(frame, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            assert!(permission_controls(
                                ui,
                                &Palette::LIGHT,
                                s,
                                &names,
                                false,
                                false
                            )
                            .is_none());
                            assert!(
                                ui.min_rect().width() <= w + 1.,
                                "{} > {w}",
                                ui.min_rect().width()
                            );
                        });
                });
                let mut actions = 0;
                for item in out.shapes {
                    if let egui::Shape::Text(t) = item.shape {
                        if [s.perm_request, s.perm_open_settings].contains(&t.galley.text()) {
                            actions += 1;
                            assert!(t.visual_bounding_rect().right() <= w);
                        }
                    }
                }
                assert_eq!(actions, 4);
            }
        }
    }
}
