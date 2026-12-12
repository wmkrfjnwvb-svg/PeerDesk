//! 主窗口（eframe 接线）：标题栏导航（首页、设备、传输、设置）和底部状态行；首页是“这台电脑”和
//! “连接远程电脑”两张卡片加最近连接。
//! 只画控件、把操作交给会话线程；逻辑在同目录的其他模块里。

mod recent_cards;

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
use super::i18n::{effective_lang, save_lang_choice, saved_lang, strings, LangChoice, Strings};
use super::launch::{Intent, Known, Plan, Quiet, Tool};
use super::netinfo::lan_addresses;
use super::open_state::OpenState;
use super::session::{
    start_host_with, start_view_for, start_watch, HostConfig, HostEvent, HostHandle, Repaint,
};
use super::settings::ServerSettings;
use super::state::{HostPhase, Status};
use super::stats::short_fingerprint;
use super::theme::{
    big_input, brand_mark, danger_button, dot, empty_state, font, icon, icon_button, link_button,
    muted, nav_item, notice, open_button, open_icon_button, pad, panel, pill, primary_button,
    radius, row_primary_button, search_input, secondary_button, section_title, segmented,
    settings_item, size, space, spaced, text, toggle, Appearance, ControlSize, Palette, Signal,
    Weight,
};
use super::update;
use super::viewer::Viewer;
use super::{guide_art, theme};
use crate::remote::default_data_dir;
use crate::{EXIT_FAILED, EXIT_OK};

/// 自测模式：启动后自动开启被控、再连接本机。值为 `host` 时只开启被控。CI 用它截图。
const SELFTEST_ENV: &str = "PEERDESK_GUI_SELFTEST";
/// 页面内容最宽这么多（再宽，一行字太长不好读）。
/// 内容区左右的留白。960 宽下首页两栏要放得下，所以比以前的 44 小。
const MAIN_MARGIN: i8 = 32;
/// 主窗口的固定大小（宽、高）。
const MAIN_WINDOW: [f32; 2] = [960.0, 680.0];
const PAGE_MAX_WIDTH: f32 = 1060.0;
const SETTINGS_NAV_WIDTH: f32 = 152.;
const GROUP_ROW_HEIGHT: f32 = 40.0;
/// 就地编辑的输入框宽度。
const EDIT_WIDTH: f32 = 260.0;
/// 内容区至少这么宽，两张卡片才并排。
const HOME_CARDS_WIDE: f32 = 640.0;
/// 最近连接的搜索框宽度。
/// 搜索框最窄多少。
const SEARCH_MIN_WIDTH: f32 = 90.0;
/// 标题行里放数量至少要剩多少宽度。
const COUNT_MIN_ROOM: f32 = 90.0;
const SEARCH_WIDTH: f32 = 220.0;
/// 当连接错误或权限提醒展开时，列表最少还能看到两行。
const LIST_MIN_HEIGHT: f32 = size::DEVICE_ROW * 2.0;
/// 内容区至少这么宽，最近连接的行才显示时间、终端和文件的文字。
const HISTORY_WIDE: f32 = 760.0;
/// 最近连接行里“上次连接”一列的宽度。
const HISTORY_TIME_WIDTH: f32 = 84.0;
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
        // 主窗口固定 960×680，不能缩放也不能最大化：所有页面按这个尺寸排版，不再有“宽窗口”“窄窗口”两套
        .with_inner_size(MAIN_WINDOW)
        .with_min_inner_size(MAIN_WINDOW)
        .with_max_inner_size(MAIN_WINDOW)
        .with_resizable(false)
        .with_maximize_button(false);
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
    /// 删除设备记录。
    Forget(Id),
    /// 折叠或展开分组。
    Collapse(Id, bool),
    /// 删除分组。
    DeleteGroup(Id),
    /// 最近连接里点了离线设备的“查看原因”。
    Reason(Id),
    /// 从最近连接中删除一条（设备留着）。
    RemoveHistory(Id),
    /// 清空最近连接（可撤销）。
    ClearHistory,
    /// 开始就地编辑（新建分组、改名）。
    Edit(Editing),
    /// 保存正在编辑的内容。
    Commit,
    /// 放弃正在编辑的内容。
    Cancel,
}

struct App {
    s: &'static Strings,
    data_dir: PathBuf,
    fingerprint: Result<String, String>,
    access: Result<Access, String>,
    editor: Editor,
    port: String,
    server: ServerSettings,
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
    /// 保存的密码：用到时才打开（打开要读系统钥匙串，有的系统会弹授权框），打不开时记着原因。
    vault: Option<Result<crate::vault::Vault, crate::vault::VaultError>>,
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
    /// 正在就地编辑的东西、输入框里的字、要不要把光标放进去。
    editing: Option<(Editing, String, bool)>,
    /// 设备列表上一次操作失败的原因（显示在表格上面）。
    book_error: Option<String>,
    /// 哪一行的“更多操作”菜单开着（鼠标移开后这一行的按钮也要留着）。
    menu_open: Option<Id>,
    /// 下一帧把光标放进地址框、密码框。
    focus_addr: bool,
    focus_password: bool,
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
    /// 会话结束后上传诊断日志的开关（见 `crate::sessionlog`，默认开）。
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
            .fill(egui::Color32::TRANSPARENT)
            .stroke(egui::Stroke::NONE)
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
        egui::Frame::new()
            .fill(p.track)
            .corner_radius(radius::TRACK)
            .inner_margin(pad(size::TRACK_INSET, size::TRACK_INSET))
            .show(ui, |ui| {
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
                        let (fill, color) = if selected {
                            (p.accent.soft, p.accent.text)
                        } else {
                            (egui::Color32::TRANSPARENT, p.muted)
                        };
                        let button = egui::Button::new(
                            text(glyph, font::ICON, Weight::Regular).color(color),
                        )
                        .fill(fill)
                        .stroke(egui::Stroke::NONE)
                        .corner_radius(radius::CONTROL)
                        .min_size(egui::vec2(space::S24, space::S24));
                        let response = ui.add(button).on_hover_text(label);
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::RadioButton,
                                true,
                                selected,
                                label,
                            )
                        });
                        if response.clicked() {
                            chosen = mode;
                        }
                    }
                });
            });
        if chosen != current {
            self.appearance = chosen;
            chosen.apply(ui.ctx());
            if let Err(e) = chosen.save(&self.data_dir) {
                self.status = Status::error(e.to_string());
            }
        }
    }

    /// 标题、页面切换、更多和窗口按钮始终在同一行。
    fn app_header(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        ui.horizontal(|ui| {
            ui.set_height(size::TITLE_BAR);
            ui.spacing_mut().item_spacing.x = space::S4;
            ui.add_space(if cfg!(target_os = "macos") {
                82.0
            } else {
                space::S20
            });
            let mut blue = *p;
            blue.ink = p.accent.solid;
            let brand = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S8;
                    let _ = brand_mark(ui, &blue, space::S28);
                    ui.label(text("PeerDesk", font::TITLE, Weight::Semibold).color(p.ink));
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
            ui.add_space(space::S28);
            let active = self.files.active_transfers();
            for (page, glyph, label) in [
                (Page::Home, icon::HOUSE, s.nav_start),
                (Page::Devices, icon::DESKTOP, s.nav_devices),
                (Page::Transfers, icon::ARROWS_LEFT_RIGHT, s.nav_transfers),
                (Page::Settings, icon::GEAR_SIX, s.nav_settings),
            ] {
                let response = nav_item(ui, p, glyph, label, self.page == page);
                if response.clicked() {
                    self.page = page;
                }
                if page == Page::Transfers && active > 0 {
                    ui.painter().circle_filled(
                        response.rect.right_top() + egui::vec2(-space::S4, space::S6),
                        space::S4,
                        p.accent.solid,
                    );
                    let _ = response
                        .on_hover_text(s.transfers_count.replace("{n}", &active.to_string()));
                }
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
                match self.page {
                    Page::Devices => {
                        let label = format!("{}  {}", icon::PLUS, s.connect);
                        if primary_button(ui, p, &label, ControlSize::Small, true).clicked() {
                            self.page = Page::Home;
                            self.focus_addr = true;
                        }
                    }
                    Page::Transfers if self.files.has_transfers() && self.can_open_files() => {
                        if secondary_button(ui, p, s.open_files, ControlSize::Small, true).clicked()
                        {
                            self.open_file_manager();
                        }
                    }
                    Page::Home | Page::Transfers | Page::Settings | Page::Permissions => {}
                }
                super::chrome::drag_space(ui);
            });
        });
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
            "{}  {}    ·    {}",
            s.update_current,
            update::version_caption(),
            super::files::size_text(package.size)
        );
        let modal = egui::Modal::new(egui::Id::new("update-prompt"))
            .frame(egui::Frame::window(&ctx.style()).inner_margin(pad(space::S28, space::S24)))
            .show(ctx, |ui| {
                ui.set_width(408.);
                ui.horizontal(|ui| {
                    let mut blue = *p;
                    blue.ink = p.accent.solid;
                    let _ = brand_mark(ui, &blue, space::S28);
                    ui.label(text("PeerDesk", font::SUBTITLE, Weight::Semibold));
                });
                ui.add_space(space::S12);
                ui.label(text(title, font::HEADING, Weight::Semibold));
                let _ = muted(ui, p, &details);
                ui.add_space(space::S8);
                ui.label(text(s.update_prompt_hint, font::BODY, Weight::Regular));
                ui.add_space(space::S20);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let install =
                        primary_button(ui, p, s.update_install, ControlSize::Large, true).clicked();
                    if secondary_button(ui, p, s.update_later, ControlSize::Large, true).clicked() {
                        ui.close();
                    }
                    install
                })
                .inner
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

    /// 首页的卡片：面色底、细边框、圆角 10。`min_height` 让并排的两张一样高。
    fn card<R>(
        ui: &mut egui::Ui,
        p: &Palette,
        min_height: f32,
        add: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        // 两张卡片并排时一样高：把这一张实际用掉的高度记下来，下一帧两张都至少这么高
        // （内容比最小高度多的那张撑高，另一张跟上；不会截断）
        let (cur, want) = (
            egui::Id::new("home-card-cur"),
            egui::Id::new("home-card-want"),
        );
        let wanted = ui.data(|d| d.get_temp::<f32>(want)).unwrap_or(0.0);
        let min_height = min_height.max(wanted);
        let result = egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(size::LINE, p.line))
            .corner_radius(radius::PANEL)
            .inner_margin(pad(space::S20, space::S16))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(min_height);
                // 卡片里行与行靠得紧一点（首页上下 3:2 分，卡片不能太高）
                ui.spacing_mut().item_spacing.y = space::S4;
                let top = ui.cursor().top();
                let out = add(ui);
                let used = ui.cursor().top() - top;
                let seen = ui.data(|d| d.get_temp::<f32>(cur)).unwrap_or(0.0);
                ui.data_mut(|d| d.insert_temp(cur, seen.max(used)));
                if used > min_height + 0.5 {
                    ui.ctx().request_repaint();
                }
                out
            })
            .inner;
        result
    }

    /// 状态那一组下面的说明（现在是什么情况、怎么办）；正在被控时写明是谁，可以断开。
    fn host_status_detail(&mut self, ui: &mut egui::Ui, p: &Palette, badge: &HostBadge) {
        let s = self.s;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = space::S6;
            ui.add(
                egui::Label::new(
                    text(
                        format!("{}  {}", icon::INFO, badge.hint),
                        font::SMALL,
                        Weight::Regular,
                    )
                    .color(p.muted),
                )
                .wrap(),
            );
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

    /// 首页左卡“这台电脑”：状态、设备码、密码（默认遮住）、允许别人连接的开关。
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
            && (self.guide.ready || self.phase.is_on());
        let mut toggled = false;
        let badge = match service {
            Some(_) => HostBadge {
                label: s.unattended,
                signal: Signal::Direct,
                hint: s.unattended_hint,
            },
            None => host_badge(
                &self.phase,
                self.server.server(s).is_ok(),
                self.guide.ready,
                s,
            ),
        };
        let code = service.unwrap_or(self.device_code);
        let waiting = service.is_some()
            || (self.phase.is_on() && self.server.server(s).is_ok() && !self.register_failed);
        let mut local = *p;
        local.surface = theme::lerp(p.surface, p.accent.solid, if p.dark { 0.09 } else { 0.045 });
        local.line = theme::lerp(p.surface, p.accent.solid, if p.dark { 0.3 } else { 0.15 });
        Self::card(
            ui,
            &local,
            super::home::card_min_height(self.panel_height),
            |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(space::S28);
                    ui.spacing_mut().item_spacing.x = space::S10;
                    ui.label(text(s.this_pc, font::SUBTITLE, Weight::Semibold));
                    let _ = pill(ui, p, badge.label, badge.signal);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if service.is_none() {
                            toggled = toggle(ui, p, &mut on, s.allow_incoming, enabled)
                                .on_hover_text(s.allow_incoming)
                                .changed();
                            let width = ui
                                .painter()
                                .layout_no_wrap(
                                    s.allow_incoming.to_owned(),
                                    theme::font_id(font::SMALL, Weight::Regular),
                                    p.muted,
                                )
                                .size()
                                .x;
                            if ui.available_width() >= width + space::S8 {
                                let _ = muted(ui, p, s.allow_incoming);
                            }
                        }
                    });
                });
                if !self.name.is_empty() {
                    ui.add(
                        egui::Label::new(
                            text(&self.name, font::SMALL, Weight::Regular).color(p.muted),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&self.name);
                }
                ui.add_space(space::S12);
                if ui.available_width() >= 380.0 {
                    let origin = ui.cursor().right_top();
                    super::home_art::devices(
                        ui.painter(),
                        egui::pos2(ui.max_rect().right(), origin.y + space::S6),
                        &local,
                    );
                }
                let _ = muted(ui, p, s.device_code);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S8;
                    ui.set_min_height(size::CONTROL_LARGE);
                    match code {
                        Some(code) => {
                            ui.label(spaced(
                                &format_code(code),
                                font::CODE_COMPACT + space::S4,
                                Weight::Semibold,
                                font::CODE_TRACKING,
                                p.ink,
                            ));
                            if theme::quiet_icon(ui, p, icon::COPY, s.copy_address).clicked() {
                                self.copy(ui, &code.to_string());
                            }
                        }
                        None if waiting => {
                            ui.add(egui::Spinner::new().size(font::ICON).color(p.muted));
                            let _ = muted(ui, p, s.code_pending);
                        }
                        None => {
                            ui.label(
                                text("—", font::CODE_COMPACT, Weight::Semibold).color(p.idle.solid),
                            );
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
                    ui.add_space(space::S4);
                    let _ = muted(ui, p, s.temporary);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S8;
                        ui.set_min_height(size::CONTROL);
                        let shown = if self.password_visible_since.is_some() {
                            password.clone()
                        } else {
                            "•".repeat(password.chars().count())
                        };
                        ui.label(spaced(
                            &shown,
                            font::SECRET,
                            Weight::Medium,
                            font::SECRET_TRACKING,
                            p.ink,
                        ));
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
                ui.add_space(space::S8);
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    ui.cursor().top(),
                    egui::Stroke::new(size::LINE, local.line),
                );
                ui.add_space(space::S12);
                self.host_status_detail(ui, p, &badge);
            },
        );
        if toggled {
            self.set_hosting(on);
        }
    }

    fn address_entry(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        theme::field_label(ui, p, s.home_code_or_addr, self.form_error.as_deref());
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
                self.focus_password = true;
            }
        }
        if std::mem::take(&mut self.focus_addr) {
            edit.request_focus();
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
        self.focus_password = true;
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

    fn password_entry(&mut self, ui: &mut egui::Ui, p: &Palette) -> bool {
        let s = self.s;
        theme::field_label(ui, p, s.password, self.password_error.as_deref());
        let edit = big_input(ui, p, &mut self.form_password, s.home_password_hint, true);
        if edit.changed() {
            self.password_error = None;
        }
        if std::mem::take(&mut self.focus_password) {
            edit.request_focus();
        }
        edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
    }

    /// 首页右卡“连接远程电脑”：设备码或地址、密码、远程控制 / 终端 / 文件三个按钮。
    /// 终端、文件各走自己的连接（见 `launch.rs`），不要求先开远程画面。
    fn connect_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let (mut remote, mut terminal, mut files) = (false, false, false);
        // 表单里填的这台设备上哪些功能已经开着：按钮显示“已打开”，点它是切到那个窗口
        let form_title = super::launch::title_of_device(self.form.addr.trim(), &self.form.pin, s)
            .unwrap_or_default();
        let open = self.open_snapshot().of(&form_title);
        Self::card(
            ui,
            p,
            super::home::card_min_height(self.panel_height),
            |ui| {
                ui.horizontal(|ui| {
                    ui.set_height(space::S28);
                    ui.label(text(s.home_connect_title, font::SUBTITLE, Weight::Semibold));
                });
                ui.add_space(space::S4);
                self.address_entry(ui, p);
                ui.add_space(space::S4);
                remote = self.password_entry(ui, p);
                ui.add_space(space::S2);
                // 记住密码：加密保存在本机（系统钥匙串用不了时不能勾，悬停说明原因）
                ui.horizontal(|ui| {
                    let blocked = match &self.vault {
                        Some(Err(e)) => Some(e.to_string()),
                        Some(Ok(_)) | None => None,
                    };
                    let r = theme::checkbox(
                        ui,
                        p,
                        &mut self.remember_password,
                        s.remember_password,
                        blocked.is_none(),
                    );
                    match blocked {
                        Some(why) => {
                            let _ = r.on_disabled_hover_text(why);
                        }
                        None => {
                            let _ = r.on_hover_text(s.remember_password_tip);
                        }
                    }
                });
                ui.add_space(space::S2);
                // 远程控制是主按钮；终端、文件是图标按钮（和下面列表行里一样），悬停有说明。三个一行
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S8;
                    let label = format!("{}  {}", icon::DESKTOP, s.remote_control);
                    remote |= if open.remote {
                        let tip = s.open_tip.replace("{name}", s.remote_control);
                        open_button(ui, p, s.remote_control, ControlSize::Large)
                            .on_hover_text(tip)
                            .clicked()
                    } else {
                        theme::primary_button_width(
                            ui,
                            p,
                            &label,
                            ControlSize::Large,
                            true,
                            ui.available_width() - 2. * (size::CONTROL_LARGE + space::S8),
                        )
                        .clicked()
                    };
                    terminal = if open.terminal {
                        let tip = s.open_tip.replace("{name}", s.row_terminal);
                        open_icon_button(ui, p, icon::TERMINAL_WINDOW, &tip, ControlSize::Large)
                            .clicked()
                    } else {
                        icon_button(
                            ui,
                            p,
                            icon::TERMINAL_WINDOW,
                            s.terminal_after_connect,
                            ControlSize::Large,
                        )
                        .clicked()
                    };
                    files = if open.files {
                        let tip = s.open_tip.replace("{name}", s.row_files);
                        open_icon_button(ui, p, icon::FOLDER, &tip, ControlSize::Large).clicked()
                    } else {
                        icon_button(
                            ui,
                            p,
                            icon::FOLDER,
                            s.files_after_connect,
                            ControlSize::Large,
                        )
                        .clicked()
                    };
                });
                self.connect_feedback(ui, p);
            },
        );
        // 没填就点：错误显示在输入框标签处，光标放回输入框（按钮一直是能点的，不做“灰色提交”）
        if (remote || terminal || files) && self.form.addr.trim().is_empty() {
            self.form_error = Some(s.err_need_target.to_owned());
            self.focus_addr = true;
            return;
        }
        for (clicked, intent) in [(terminal, Intent::Terminal), (files, Intent::Files)] {
            if clicked {
                if self.focus_if_open(&form_title, intent) {
                    return;
                }
                if !self.reuse_session(intent) {
                    self.launch.set(&self.form.remembered(), intent);
                    self.connect_from_form();
                }
                return;
            }
        }
        if remote {
            if self.focus_if_open(&form_title, Intent::Remote) {
                return;
            }
            self.launch.clear();
            self.connect_from_form();
        }
    }

    fn history_search(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let width = (ui.available_width() - space::S12).clamp(SEARCH_MIN_WIDTH, SEARCH_WIDTH);
        let search = search_input(
            ui,
            p,
            &mut self.history_query,
            self.s.recent_search_hint,
            width,
        );
        search.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, self.s.recent_search_label)
        });
        let shortcut = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F));
        if shortcut || self.focus_search {
            self.focus_search = false;
            search.request_focus();
        }
    }

    fn recent_filter_menu(&mut self, ui: &mut egui::Ui, p: &Palette, acts: &mut Vec<Act>) {
        let s = self.s;
        let label = format!(
            "{}  {}  {}",
            icon::SLIDERS_HORIZONTAL,
            self.history_filter.label(s),
            icon::CARET_DOWN
        );
        let filter = secondary_button(ui, p, &label, ControlSize::Medium, true);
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
        let menu_devices: Vec<Device> = if devices_tab.is_some() {
            all.iter().map(|d| (*d).clone()).collect()
        } else {
            Vec::new()
        };
        let groups = self.book.group_list();
        let total = all.len();
        let kept = history::filter_rows(&all, &self.history_query, self.history_filter, |d| {
            self.presence.status(d)
        });
        let shown = kept.len();
        let rows: Vec<history::Row> = kept
            .iter()
            .map(|(d, status)| history::row(d, status, now, s))
            .collect();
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
        ui.horizontal(|ui| {
            ui.set_min_height(size::CONTROL);
            if on_devices_page {
                self.device_tabs(ui, p, &mut acts);
            } else {
                ui.label(text(s.recent_title, font::SUBTITLE, Weight::Semibold));
                if total > 0 {
                    let _ = muted(ui, p, &history::count_text(total, shown, s));
                }
            }
            if total == 0 {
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
                self.history_search(ui, p);
                if on_devices_page && ui.available_width() >= COUNT_MIN_ROOM {
                    let _ = muted(ui, p, &history::count_text(total, shown, s));
                }
            });
        });
        ui.add_space(space::S6);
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
        if devices_tab.is_some() {
            self.rename_bar(ui, p, &mut acts);
        }
        match content {
            history::Content::Empty if devices_tab.is_some() => {
                let tab = devices_tab.unwrap_or(Tab::Recent);
                Self::list_frame(ui, p, |ui| {
                    empty_state(
                        ui,
                        p,
                        if tab == Tab::Favorites {
                            icon::STAR
                        } else {
                            icon::CLOCK_COUNTER_CLOCKWISE
                        },
                        tab.empty(s),
                    );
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
                let mut clear = false;
                Self::list_frame(ui, p, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(space::S16);
                        let _ = muted(ui, p, s.recent_no_match);
                        clear = link_button(ui, p, s.recent_clear_filters).clicked();
                        ui.add_space(space::S16);
                    });
                });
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
            history::Content::List => {
                // 列表占满页面剩下的高度（至少放得下几行），自己滚动；卡片和标题行不动
                let used = ui.cursor().top() - ui.min_rect().top();
                // 设备页列表下面还有一行状态条，要留出来
                let reserve = STATUS_LINE_HEIGHT;
                let height = super::home::whole_rows(
                    self.panel_height - used - 2.0 * size::LINE - reserve,
                    size::DEVICE_ROW,
                    LIST_MIN_HEIGHT,
                );
                let wide = ui.available_width() >= HISTORY_WIDE;
                let snapshot = self.open_snapshot();
                let this = &*self;
                Self::list_frame(ui, p, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .auto_shrink([false, true])
                        .show_rows(ui, size::DEVICE_ROW, rows.len(), |ui, range| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for row in rows.iter().skip(range.start).take(range.len()) {
                                ui.push_id(row.id, |ui| {
                                    let menu = menu_devices
                                        .iter()
                                        .find(|d| d.id == row.id)
                                        .map(|d| (d, groups.as_slice()));
                                    let open = this.open_of(&snapshot, row.id);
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
        let mut restore = false;
        egui::Area::new(egui::Id::new("history-undo"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(100.0, -96.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.ink)
                    .corner_radius(radius::PILL)
                    .inner_margin(pad(space::S16, space::S6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&message).color(p.on_ink));
                            // 深色底上的“撤销”用反色里的蓝（对比度够）
                            let tint = if p.dark {
                                p.accent.text
                            } else {
                                p.accent.solid
                            };
                            let undo = egui::Button::new(
                                text(self.s.undo, font::BODY, Weight::Semibold).color(tint),
                            )
                            .frame(false);
                            restore = ui.add(undo).clicked();
                        });
                    });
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
        let options = Tab::ALL.map(|tab| (tab, tab.label(s)));
        if segmented(ui, p, &mut self.tab, &options) {
            self.editing = None;
            self.book_error = None;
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
        // 最近、收藏的列表自己滚；分组、同一网络没有内层滚动，这里整块滚（始终只有一个滚动区域）
        if matches!(self.tab, Tab::Recent | Tab::Favorites) {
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
        if self.files.has_transfers() {
            self.files.transfers_list(ui, p);
            return;
        }
        let s = self.s;
        let start = TransferStart::choose(self.can_open_files(), !self.book.devices().is_empty());
        let (hint, action) = match start {
            TransferStart::Files => (s.xfer_ready, s.open_files),
            TransferStart::Devices => (s.xfer_pick_hint, s.xfer_pick),
            TransferStart::Connect => (s.xfer_connect_hint, s.connect),
        };
        ui.add_space(((ui.available_height() - 260.) * 0.42).max(0.));
        ui.vertical_centered(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(152., 132.), egui::Sense::hover());
            super::home_art::folder(ui.painter(), rect.min, p);
            ui.add_space(space::S8);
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
        let appearance = Appearance::load(&default_data_dir());
        appearance.apply(ctx);
        let data_dir = default_data_dir();
        let fingerprint = Identity::load_or_create(&data_dir)
            .map(|id| to_hex(&id.fingerprint()))
            .map_err(|e| format!("{}：{e}", s.err_identity));
        let access = Access::load(&data_dir, &crate::keychain::HOST);
        let editor = Editor::new(access.as_ref().map_or(Mode::Temporary, |a| a.mode));
        let status = if access.is_ok() {
            Status::info(s.ready)
        } else {
            Status::error(s.access_locked)
        };
        // 上次崩溃了：后台把日志传给服务器（填了自己的服务器就传给它，否则传给官方服务器）
        let server = ServerSettings::load(&data_dir);
        crate::crashreport::upload_in_background(&data_dir, server.server(s).ok());
        let ctx2 = ctx.clone();
        let ctx3 = ctx.clone();
        let term_host = super::terminal::host::install(&data_dir);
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
            focus_addr,
            focus_password: false,
            server: ServerSettings::load(&data_dir),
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
            vault: None,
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

    /// 保存的密码（打开一次，之后复用；打不开时返回原因）。
    fn vault(&mut self) -> Result<&mut crate::vault::Vault, crate::vault::VaultError> {
        let data_dir = self.data_dir.clone();
        self.vault
            .get_or_insert_with(|| crate::vault::Vault::open(&data_dir, &crate::keychain::SAVED))
            .as_mut()
            .map_err(|e| e.clone())
    }

    /// `addr` 保存的密码；没有或打不开时为空。
    fn saved_password(&mut self, addr: &str) -> String {
        match self.vault() {
            Ok(v) => v.get(addr).unwrap_or_default().to_owned(),
            Err(e) => {
                log::warn!("{e}");
                String::new()
            }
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
            Box::new(move || {
                start_view_for(
                    purpose,
                    target.clone(),
                    &password,
                    dir.clone(),
                    relay,
                    Arc::clone(&repaint),
                )
            })
        };
        let handle = start_view_for(
            intent.purpose(),
            target.clone(),
            &password,
            self.data_dir.clone(),
            self.relay_policy,
            Arc::clone(&self.repaint),
        );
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

    /// 在远程画面里按了粘贴：剪贴板里是文件、而且超过剪贴板同步能带的大小（20 MB / 1000 个）时，
    /// 走这台设备的文件通道（没有就连，不弹文件管理窗口），弹传输窗口显示进度。
    /// 带得动的由剪贴板同步推到对方剪贴板，对方自己粘贴，这里不管（不传两遍）。
    fn on_paste(&mut self, title: &str, origin: Option<super::launch::Origin>, name: &str) {
        use peerdesk_core::clipboard::{FILES_LIMIT, MAX_FILES};
        let paths = match peerdesk_platform::read_clipboard_files() {
            Ok(paths) => paths,
            Err(e) => {
                log::warn!("粘贴：{e}");
                return;
            }
        };
        if paths.is_empty() {
            return;
        }
        let scan = super::paste::scan(&paths, FILES_LIMIT, MAX_FILES);
        if !super::paste::needs_channel(scan, FILES_LIMIT, MAX_FILES) {
            return;
        }
        // 没有连接时连（不弹文件管理窗口）；连不了的原因由粘贴窗口自己说
        let _ = self.ensure_beside(title, origin, Intent::Files, false);
        let count = paths.len();
        self.files.paste_files(title, name, paths, count);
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
            if let Some(status) = status {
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
        if self.guide.steps.is_empty() || self.guide.ready {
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
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(100.0, -48.0))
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
            section_title(ui, s.access_title, |_| {});
            let Ok(access) = &mut self.access else {
                ui.colored_label(p.problem.text, s.access_locked);
                if let Err(why) = &self.access {
                    let _ = muted(ui, p, why);
                }
                if secondary_button(ui, p, s.access_retry, ControlSize::Small, true).clicked() {
                    self.access = Access::load(&self.data_dir, &crate::keychain::HOST);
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
            ui.horizontal(|ui| {
                if segmented(ui, p, &mut editor.mode, &modes) {
                    *editor = Editor::new(editor.mode);
                }
            });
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

    /// 设置页的“远程终端”：开关、风险说明、现在有几个会话。
    fn terminal_settings(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let mut on = self.term_host.enabled();
        let mut changed = false;
        panel(ui, p, |ui| {
            section_title(ui, s.section_terminal, |_| {});
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S10;
                changed = toggle(ui, p, &mut on, s.allow_terminal, true).changed();
                ui.label(text(s.allow_terminal, font::BODY, Weight::Semibold));
            });
            ui.add(egui::Label::new(RichText::new(s.allow_terminal_hint).color(p.muted)).wrap());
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
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S10;
                changed = toggle(ui, p, &mut on, s.allow_power, true).changed();
                ui.label(text(s.allow_power, font::BODY, Weight::Semibold));
            });
            ui.add(egui::Label::new(RichText::new(s.allow_power_hint).color(p.muted)).wrap());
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
        self.form_password = self.saved_password(&device.addr);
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
            Act::Forget(id) => {
                let addr = self.book.device(id).map(|d| d.addr.clone());
                let result = self.book.forget(id, now);
                // 删掉记录时一起删掉保存的密码
                if let (Ok(()), Some(addr), Ok(v)) = (&result, addr, self.vault()) {
                    if let Err(e) = v.remove(&addr) {
                        self.status = Status::error(e.to_string());
                    }
                }
                result
            }
            Act::Collapse(id, collapsed) => self.book.set_collapsed(id, collapsed),
            Act::DeleteGroup(id) => {
                let result = self.book.delete_group(id, now);
                if result.is_ok() {
                    self.toast = Some((s.group_deleted.to_owned(), Instant::now()));
                }
                result
            }
            Act::Edit(editing) => {
                let current = match &editing {
                    Editing::NewGroup { .. } => String::new(),
                    Editing::RenameGroup(id) => self
                        .book
                        .group(*id)
                        .map(|g| g.name.clone())
                        .unwrap_or_default(),
                    Editing::RenameDevice(id) => {
                        self.book.device(*id).map(Device::title).unwrap_or_default()
                    }
                };
                // 新建分组只在“分组”那一栏看得见
                if matches!(editing, Editing::NewGroup { .. }) {
                    self.tab = Tab::Groups;
                }
                self.editing = Some((editing, current, true));
                Ok(())
            }
            Act::Commit => match self.editing.take() {
                Some((editing, value, _)) => {
                    let result = match &editing {
                        Editing::NewGroup { parent } => {
                            self.book.add_group(*parent, &value, now).map(drop)
                        }
                        Editing::RenameGroup(id) => self.book.rename_group(*id, &value, now),
                        Editing::RenameDevice(id) => self.book.rename_device(*id, &value, now),
                    };
                    // 没存上：留在编辑状态，让用户改了再试
                    if result.is_err() {
                        self.editing = Some((editing, value, true));
                    }
                    result
                }
                None => Ok(()),
            },
            Act::Cancel => {
                self.editing = None;
                Ok(())
            }
        };
        self.book_error = result.err().map(|e| book_error(&e, s));
    }

    /// 就地编辑的输入框（新建分组、改名）：回车保存，Esc 或点到别处取消。
    fn edit_field(&mut self, ui: &mut egui::Ui, p: &Palette, hint: &str, acts: &mut Vec<Act>) {
        let Some((_, value, focus)) = &mut self.editing else {
            return;
        };
        let r = ui.add(
            TextEdit::singleline(value)
                .hint_text(RichText::new(hint).color(p.muted))
                .margin(pad(space::S10, space::S6))
                .desired_width(EDIT_WIDTH),
        );
        if std::mem::take(focus) {
            r.request_focus();
        }
        if r.lost_focus() {
            acts.push(if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                Act::Commit
            } else {
                Act::Cancel
            });
        }
    }

    /// 改名：设备行的菜单点了“改名”，列表上方出现输入框（回车确定，失焦取消）。
    fn rename_bar(&mut self, ui: &mut egui::Ui, p: &Palette, acts: &mut Vec<Act>) {
        let s = self.s;
        let Some(Editing::RenameDevice(id)) = self.editing.as_ref().map(|(e, ..)| e.clone()) else {
            return;
        };
        let title = self.book.device(id).map(Device::title).unwrap_or_default();
        notice(ui, p, Signal::Idle, |ui, colors| {
            ui.horizontal(|ui| {
                ui.label(
                    text(format!("{}  {title}", s.rename), font::BODY, Weight::Medium)
                        .color(colors.text),
                );
                self.edit_field(ui, p, s.device_name_hint, acts);
            });
        });
        ui.add_space(space::S8);
    }

    /// 设备页底部的状态条：在线数；服务器没连上时说在线状态不可用。
    fn devices_status_line(&self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let devices = self.book.devices();
        let known: Vec<_> = devices.iter().filter(|d| d.via_server()).collect();
        let online = known
            .iter()
            .filter(|d| self.presence.status(d) == super::presence::Presence::Online)
            .count();
        let registered = self.device_code.is_some()
            || self
                .service
                .as_ref()
                .is_some_and(|st| st.running && st.code.is_some());
        let (state, _) = server_badge(self.server.server(s).is_ok(), registered, s);
        let line = if registered {
            format!(
                "{state} · {}",
                s.devices_online_count
                    .replace("{on}", &online.to_string())
                    .replace("{total}", &known.len().to_string())
            )
        } else {
            format!("{state} · {}", s.devices_status_unknown)
        };
        ui.add_space(space::S8);
        let _ = muted(ui, p, &line);
    }
}

/// 设备菜单的内容（设备行的“…”和右键用；`groups` 是现有分组：编号、深度、名字）。
fn device_menu_ui(
    ui: &mut egui::Ui,
    s: &Strings,
    device: &Device,
    groups: &[(Id, usize, String)],
    open: OpenState,
    acts: &mut Vec<Act>,
) {
    theme::menu_spacing(ui);
    {
        let id = device.id;
        let favorite = if device.favorite {
            s.remove_favorite
        } else {
            s.add_favorite
        };
        if ui.button(favorite).clicked() {
            acts.push(Act::Favorite(id, !device.favorite));
        }
        // 已打开的功能：前面是对勾，说明是切到前台
        let (glyph, tip) = if open.terminal {
            (icon::CHECK, s.open_tip.replace("{name}", s.row_terminal))
        } else {
            (icon::TERMINAL_WINDOW, s.terminal_after_connect.to_owned())
        };
        if ui
            .button(format!("{glyph}  {}", s.row_terminal))
            .on_hover_text(tip)
            .clicked()
        {
            acts.push(Act::Terminal(id));
        }
        let glyph = if open.files {
            icon::CHECK
        } else {
            icon::FOLDER
        };
        let files = ui.button(format!("{glyph}  {}", s.row_files));
        if open.files {
            let _ = files
                .clone()
                .on_hover_text(s.open_tip.replace("{name}", s.row_files));
        }
        if files.clicked() {
            acts.push(Act::Files(id));
        }
        if ui.button(s.rename).clicked() {
            acts.push(Act::Edit(Editing::RenameDevice(id)));
        }
        // 下级菜单的箭头用自己的图标：egui 默认的箭头字符我们的字体里没有
        let button = egui::Button::new(s.move_to_group).right_text(icon::CARET_RIGHT);
        egui::containers::menu::SubMenuButton::from_button(button).ui(ui, |ui| {
            let here = |on: bool, label: String| {
                if on {
                    format!("{}  {label}", icon::CHECK)
                } else {
                    label
                }
            };
            if ui
                .button(here(device.group.is_none(), s.ungrouped.to_owned()))
                .clicked()
            {
                acts.push(Act::Move(id, None));
            }
            for (group, depth, name) in groups {
                let label = format!("{}{name}", "    ".repeat(*depth));
                if ui
                    .button(here(device.group == Some(*group), label))
                    .clicked()
                {
                    acts.push(Act::Move(id, Some(*group)));
                }
            }
            ui.separator();
            if ui.button(s.new_group).clicked() {
                acts.push(Act::Edit(Editing::NewGroup { parent: None }));
            }
        });
        if ui.button(s.copy_address).clicked() {
            acts.push(Act::Copy(id));
        }
        ui.separator();
        if ui.button(s.forget_device).clicked() {
            acts.push(Act::Forget(id));
        }
    }
}

impl App {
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
        let editing = matches!(&self.editing, Some((Editing::RenameGroup(e), ..)) if *e == id);
        // 两行交界的那一个像素只算下面那一行
        let active = ui.rect_contains_pointer(rect.with_max_y(rect.bottom() - 1.0))
            || response.has_focus()
            || response.context_menu_opened()
            || self.menu_open == Some(id);
        if active {
            ui.painter().rect_filled(rect, 0.0, p.row_hover);
        }
        ui.painter().hline(
            rect.x_range(),
            rect.bottom(),
            egui::Stroke::new(size::LINE, p.line_soft),
        );
        let menu = |ui: &mut egui::Ui, acts: &mut Vec<Act>| {
            if ui.button(s.new_subgroup).clicked() {
                acts.push(Act::Edit(Editing::NewGroup { parent: Some(id) }));
            }
            if ui.button(s.rename).clicked() {
                acts.push(Act::Edit(Editing::RenameGroup(id)));
            }
            ui.separator();
            if ui.button(s.delete_group).clicked() {
                acts.push(Act::DeleteGroup(id));
            }
        };
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(space::S16, 0.0)))
                .layout(Layout::right_to_left(Align::Center)),
        );
        if active && !editing {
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
            ui.add_space(indent_of(depth));
            let caret = if collapsed {
                icon::CARET_RIGHT
            } else {
                icon::CARET_DOWN
            };
            ui.label(text(caret, font::BODY, Weight::Regular).color(p.muted));
            ui.label(text(icon::FOLDER, font::ICON, Weight::Regular).color(p.muted));
            if editing {
                self.edit_field(ui, p, s.group_name_hint, acts);
            } else {
                ui.add(egui::Label::new(text(name, font::BODY, Weight::Medium)).truncate());
                let _ = muted(ui, p, &s.device_count.replace("{n}", &count.to_string()));
            }
        });
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::CollapsingHeader, true, !collapsed, name)
        });
        if response.clicked() && !editing {
            acts.push(Act::Collapse(id, !collapsed));
        }
        response.context_menu(|ui| menu(ui, acts));
    }

    /// 新建分组时的那一行输入框（出现在上级分组下面；顶层的出现在最上面）。
    fn new_group_row(&mut self, ui: &mut egui::Ui, p: &Palette, depth: usize, acts: &mut Vec<Act>) {
        let hint = self.s.group_name_hint;
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), GROUP_ROW_HEIGHT),
            egui::Sense::hover(),
        );
        ui.painter().rect_filled(rect, 0.0, p.row_hover);
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(space::S16, 0.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        cell.add_space(indent_of(depth) + space::S20);
        cell.label(text(icon::FOLDER_PLUS, font::ICON, Weight::Regular).color(p.muted));
        self.edit_field(&mut cell, p, hint, acts);
    }

    /// “设备”：最近、收藏、分组（树）、同一网络。
    fn devices_section(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        let mut acts = Vec::new();
        // “最近”“收藏”的页签在列表标题行里（和搜索、筛选同一行）；其余页签自己放一行，靠左
        if !matches!(self.tab, Tab::Recent | Tab::Favorites) {
            ui.horizontal(|ui| {
                self.device_tabs(ui, p, &mut acts);
            });
            ui.add_space(space::S8);
        }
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
            self.devices_status_line(ui, p);
            return;
        }
        let rows: Vec<Row> = match self.tab {
            Tab::Groups => self.book.tree(),
            Tab::Recent | Tab::Favorites | Tab::Network => Vec::new(),
        };
        let groups = self.book.group_list();
        let wide = ui.available_width() >= HISTORY_WIDE;
        let snapshot = self.open_snapshot();
        let new_group = match &self.editing {
            Some((Editing::NewGroup { parent }, ..)) if self.tab == Tab::Groups => Some(*parent),
            Some(_) | None => None,
        };
        self.rename_bar(ui, p, &mut acts);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(size::LINE, p.line))
            .corner_radius(radius::PANEL)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                if rows.is_empty() && new_group.is_none() {
                    let glyph = match self.tab {
                        Tab::Recent => icon::CLOCK_COUNTER_CLOCKWISE,
                        Tab::Favorites => icon::STAR,
                        Tab::Groups => icon::FOLDER,
                        Tab::Network => icon::WIFI_HIGH,
                    };
                    empty_state(ui, p, glyph, self.tab.empty(s));
                    return;
                }
                if new_group == Some(None) {
                    self.new_group_row(ui, p, 0, &mut acts);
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
                            if new_group == Some(Some(*id)) {
                                self.new_group_row(ui, p, depth + 1, &mut acts);
                            }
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
        self.devices_status_line(ui, p);
    }

    /// 首页：这台电脑、连接远程电脑，下面是最近连接（列表自己滚动）。
    fn home_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.set_max_width(ui.available_width().min(PAGE_MAX_WIDTH));
        self.update_notice(ui, p);
        self.permission_guide(ui, p);
        // 新的一帧：上一帧两张卡片里较高的那个，是这一帧的最小高度（见 `card`）
        ui.data_mut(|d| {
            let seen = d
                .get_temp::<f32>(egui::Id::new("home-card-cur"))
                .unwrap_or(0.0);
            d.insert_temp(egui::Id::new("home-card-want"), seen);
            d.insert_temp(egui::Id::new("home-card-cur"), 0.0_f32);
        });
        if ui.available_width() >= HOME_CARDS_WIDE {
            // 两栏同一个比例（中英文一样）：两边宽度相同
            let gap = space::S20;
            let right_w = (ui.available_width() - gap) * 0.50;
            let left_w = ui.available_width() - gap - right_w;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(left_w);
                        self.this_pc_card(ui, p);
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(right_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(right_w);
                        self.connect_card(ui, p);
                    },
                );
            });
        } else {
            self.this_pc_card(ui, p);
            ui.add_space(space::S12);
            self.connect_card(ui, p);
        }
        self.terminal_in_use(ui, p);
        ui.add_space(space::S12);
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

    /// 分组固定在左边，每一组分别记住滚动位置。
    fn settings_page(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(SETTINGS_NAV_WIDTH);
                ui.spacing_mut().item_spacing.y = space::S4;
                for group in SettingsGroup::ALL {
                    if settings_item(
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
            ui.vertical(|ui| {
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .id_salt(self.settings_group)
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.settings_group {
                        SettingsGroup::General => self.settings_general(ui, p),
                        SettingsGroup::ThisPc => self.settings_this_pc(ui, p),
                        SettingsGroup::Network => self.settings_network(ui, p),
                        SettingsGroup::About => self.settings_about(ui, p),
                    });
            });
        });
    }

    /// 设置·通用：开机自启、语言、外观、日志。
    fn settings_general(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        if let Some(status) = self.bg.settings_card(ui, p, s) {
            self.status = status;
        }
        ui.add_space(space::S12);
        panel(ui, p, |ui| {
            if self.font_fallback_missing {
                notice(ui, p, Signal::Relay, |ui, colors| {
                    ui.add(
                        egui::Label::new(RichText::new(s.font_fallback_missing).color(colors.text))
                            .wrap(),
                    );
                });
                ui.add_space(space::S8);
            }
            section_title(ui, s.language, |ui| self.language_menu(ui, p));
            section_title(ui, s.appearance, |ui| {
                let mut chosen = self.appearance;
                if segmented(
                    ui,
                    p,
                    &mut chosen,
                    &[
                        (Appearance::System, s.appearance_system),
                        (Appearance::Light, s.appearance_light),
                        (Appearance::Dark, s.appearance_dark),
                    ],
                ) {
                    self.appearance = chosen;
                    chosen.apply(ui.ctx());
                    if let Err(e) = chosen.save(&self.data_dir) {
                        self.status = Status::error(e.to_string());
                    }
                }
            });
        });
        ui.add_space(space::S12);
        panel(ui, p, |ui| {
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
        self.access_settings(ui, p);
        ui.add_space(space::S12);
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
                            let _ = pill(ui, p, s.perm_granted, Signal::Direct);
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
        ui.add_space(space::S12);
        self.terminal_settings(ui, p);
        ui.add_space(space::S12);
        self.power_settings(ui, p);
        ui.add_space(space::S12);
    }

    /// 设置·网络：服务器、打不通时、端口和本机地址。
    fn settings_network(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let s = self.s;
        self.relay_policy_card(ui, p);
        ui.add_space(space::S12);
        panel(ui, p, |ui| {
            section_title(ui, s.section_server, |_| {});
            let _ = muted(ui, p, s.via_server);
            ui.add_space(space::S8);
            // 现在用的是哪个服务器、连上没有（默认官方服务器，什么都不用填）
            let registered = self.device_code.is_some()
                || self
                    .service
                    .as_ref()
                    .is_some_and(|st| st.running && st.code.is_some());
            let (state, signal) = server_badge(self.server.server(s).is_ok(), registered, s);
            let in_use = if self.server.is_custom() {
                format!("{}：{}", s.server_custom, self.server.addr.trim())
            } else {
                s.server_official.to_owned()
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S8;
                let _ = dot(ui, p, signal);
                ui.label(text(&in_use, font::BODY, Weight::Semibold));
                ui.label(text(state, font::SMALL, Weight::Regular).color(p.muted));
            });
            ui.add_space(space::S10);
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
        ui.add_space(space::S12);
        panel(ui, p, |ui| {
            section_title(ui, s.section_ports, |ui| {
                if icon_button(ui, p, icon::ARROWS_CLOCKWISE, s.refresh, ControlSize::Small)
                    .clicked()
                {
                    self.addrs = lan_addresses();
                }
            });
            // 和其他输入框同一种样式：小字标签在上，输入框在下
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
            ui.add_space(space::S6);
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
                    if icon_button(ui, p, icon::COPY, s.copy, ControlSize::Small).clicked() {
                        self.copy(ui, &addr);
                    }
                });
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
            section_title(ui, s.relay_title, |_| {});
            let _ = muted(ui, p, s.relay_hint);
            ui.add_space(space::S8);
            let mut chosen = self.relay_policy;
            let options = super::settings::RelayPolicy::ALL.map(|policy| (policy, policy.label(s)));
            if ui.available_width() >= 410.0 {
                segmented(ui, p, &mut chosen, &options);
            } else {
                for (policy, label) in options {
                    theme::radio(ui, p, &mut chosen, policy, label);
                }
            }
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
        panel(ui, p, |ui| {
            ui.horizontal(|ui| {
                let mut blue = *p;
                blue.ink = p.accent.solid;
                let _ = brand_mark(ui, &blue, space::S44);
                ui.vertical(|ui| {
                    ui.label(text("PeerDesk", font::TITLE, Weight::Semibold));
                    let _ = muted(
                        ui,
                        p,
                        &format!("{}  {}", s.version, update::version_caption()),
                    );
                });
            });
            ui.add_space(space::S12);
            ui.horizontal_wrapped(|ui| {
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
                if link_button(ui, p, &format!("{}  {}", s.website, icon::ARROW_SQUARE_OUT))
                    .clicked()
                {
                    open_url(update::WEBSITE);
                }
            });
            if matches!(
                self.updater.state,
                update::State::Failed(_)
                    | update::State::DownloadFailed { .. }
                    | update::State::Opened(_)
            ) {
                let _ = muted(ui, p, &self.updater.state.label(s));
            }
            ui.add_space(space::S16);
            ui.separator();
            ui.add_space(space::S8);
            match self.fingerprint.clone() {
                Ok(fp) => {
                    ui.horizontal(|ui| {
                        let _ = muted(ui, p, s.fingerprint);
                        ui.monospace(short_fingerprint(&fp));
                        if icon_button(ui, p, icon::COPY, s.copy, ControlSize::Small).clicked() {
                            self.copy(ui, &fp);
                        }
                    });
                }
                Err(e) => {
                    ui.colored_label(p.problem.text, e);
                }
            }
            if let HostPhase::Listening { port, .. } = self.phase {
                if ui.button(s.connect_self).clicked() {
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
            ui.set_height(space::S44);
            ui.spacing_mut().item_spacing.x = space::S8;
            let registered = (self.device_code.is_some() && !self.register_failed)
                || self
                    .service
                    .as_ref()
                    .is_some_and(|st| st.running && st.code.is_some());
            let (label, signal) = server_badge(self.server.server(s).is_ok(), registered, s);
            let _ = dot(ui, p, signal);
            ui.label(text(label, font::SMALL, Weight::Regular).color(p.muted));
            let relay_bytes = self
                .views
                .iter()
                .filter_map(|(v, _)| v.relay_usage_bytes())
                .fold(0_u64, u64::saturating_add);
            ui.add_space(space::S8);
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
        if self.auto_host && !self.preview_mac && self.guide.ready && self.phase == HostPhase::Off {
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
            .frame(egui::Frame::new().fill(p.surface))
            .show(ctx, |ui| self.app_header(ui, &p));
        egui::TopBottomPanel::bottom("app-footer")
            .resizable(false)
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(p.row_hover)
                    .inner_margin(pad(space::S24, 0.0)),
            )
            .show(ctx, |ui| self.footer(ui, &p));
        let body = ctx.available_rect();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg).inner_margin(egui::Margin {
                left: MAIN_MARGIN,
                right: MAIN_MARGIN,
                top: 16,
                bottom: 28,
            }))
            .show(ctx, |ui| {
                self.panel_height = ui.available_height();
                match self.page {
                    Page::Devices => self.devices_page(ui, &p),
                    Page::Transfers => self.transfers_page(ui, &p),
                    Page::Settings => self.settings_page(ui, &p),
                    Page::Home | Page::Permissions => {
                        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            if self.page == Page::Home {
                                self.home_page(ui, &p);
                            } else {
                                self.permissions_page(ui, &p);
                            }
                        });
                    }
                }
            });

        // 状态行：中央区域底部的留白里（没有状态时什么都不画）
        egui::Area::new(egui::Id::new("status-line"))
            .fixed_pos(egui::pos2(
                body.left() + f32::from(MAIN_MARGIN),
                body.bottom() - 26.0,
            ))
            .order(egui::Order::Middle)
            .show(ctx, |ui| self.status_line(ui, &p));
        self.show_toast(ctx, &p);
        self.show_history_undo(ctx, &p);
        let s = self.s;
        let mut remembered = Vec::new();
        let mut open_files = None;
        let mut open_terminal = None;
        let mut pasted = None;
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
            if outcome.pasted {
                pasted = Some((
                    viewer.title().to_owned(),
                    viewer.origin().cloned(),
                    outcome.peer.1.clone(),
                ));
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
        if let Some((title, origin, name)) = pasted {
            self.on_paste(&title, origin, &name);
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
        self.update_prompt(ctx, &p);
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
            let saved = self.vault().and_then(|v| match &r.password {
                Some(pw) => v.put(&r.addr, pw),
                None => v.remove(&r.addr),
            });
            if let Err(e) = saved {
                self.status = Status::error(e.to_string());
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        for (viewer, _) in &mut self.views {
            viewer.stop();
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
        icon_button(ui, p, label.0, label.1, ControlSize::Small)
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
    let hot = ui.rect_contains_pointer(rect.with_max_y(rect.bottom() - 1.0));
    if hot {
        ui.painter().rect_filled(rect, 0.0, p.row_hover);
    }
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        egui::Stroke::new(size::LINE, p.line_soft),
    );
    let mid = rect.center().y;
    let tile = egui::Rect::from_center_size(
        egui::pos2(rect.left() + space::S36, mid),
        egui::Vec2::splat(space::S36),
    );
    let (base, ink) = match row.os {
        PeerOs::Windows => (p.accent.soft, p.accent.text),
        PeerOs::Mac => (p.hover, p.ink),
        PeerOs::Linux => (p.relay.soft, p.relay.text),
        PeerOs::Unknown => (p.track, p.muted),
    };
    ui.painter().rect_filled(tile, radius::PANEL, base);
    ui.painter().text(
        tile.center(),
        egui::Align2::CENTER_CENTER,
        os_icon(row.os),
        theme::font_id(font::ICON_LARGE, Weight::Regular),
        ink,
    );
    let dot_center = tile.right_bottom() - egui::vec2(space::S2, space::S2);
    ui.painter().circle_filled(dot_center, space::S6, p.surface);
    status_dot(ui.painter(), dot_center, p, row.dot);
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
        let _ =
            egui::Popup::menu(&more).show(|ui| device_menu_ui(ui, s, device, groups, open, acts));
    } else if theme::quiet_icon(&mut cell, p, icon::X, s.recent_remove_tip).clicked() {
        acts.push(Act::RemoveHistory(row.id));
    }
    let off_tip = s.offline_cause_unknown;
    if wide {
        // 已打开的功能：按钮是“已打开”样子，点它切到那个窗口（对方离线也能点，窗口是本机的）
        let f = side_button(
            &mut cell,
            p,
            s,
            (icon::FOLDER, s.row_files),
            open.files,
            row,
        );
        let t = side_button(
            &mut cell,
            p,
            s,
            (icon::TERMINAL_WINDOW, s.row_terminal),
            open.terminal,
            row,
        );
        if f.clicked() && (row.side_enabled || open.files) {
            acts.push(Act::Files(row.id));
        }
        if t.clicked() && (row.side_enabled || open.terminal) {
            acts.push(Act::Terminal(row.id));
        }
        if !row.side_enabled {
            if !open.files {
                let _ = f.on_disabled_hover_text(off_tip);
            }
            if !open.terminal {
                let _ = t.on_disabled_hover_text(off_tip);
            }
        }
    } else if menu.is_none() {
        let f = side_icon_button(&mut cell, p, s, (icon::FOLDER, s.row_files), open.files);
        let t = side_icon_button(
            &mut cell,
            p,
            s,
            (icon::TERMINAL_WINDOW, s.row_terminal),
            open.terminal,
        );
        if f.clicked() && (row.side_enabled || open.files) {
            acts.push(Act::Files(row.id));
        }
        if t.clicked() && (row.side_enabled || open.terminal) {
            acts.push(Act::Terminal(row.id));
        }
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
        match row.primary {
            history::Primary::Connect => {
                // 悬停的那一行是实心主按钮，其余行描边；尺寸一样，悬停不跳
                if row_primary_button(&mut cell, p, s.remote_control, ControlSize::Small, hot)
                    .clicked()
                {
                    acts.push(Act::Connect(row.id));
                }
            }
            history::Primary::ViewReason => {
                if secondary_button(&mut cell, p, s.view_reason, ControlSize::Small, true).clicked()
                {
                    acts.push(Act::Reason(row.id));
                }
            }
        }
    }
    if wide {
        cell.add_space(space::S12);
        let time = egui::Label::new(text(&row.last, font::SMALL, Weight::Regular).color(p.muted));
        cell.allocate_ui_with_layout(
            egui::vec2(HISTORY_TIME_WIDTH, size::CONTROL_SMALL),
            Layout::right_to_left(Align::Center),
            |ui| {
                let _ = ui.add(time).on_hover_text(&row.last_tip);
            },
        );
    }
    let names = egui::Rect::from_min_max(
        egui::pos2(tile.right() + space::S12, rect.top() + space::S6),
        egui::pos2(
            (cell.min_rect().left() - space::S12).max(tile.right() + space::S12),
            rect.bottom() - space::S6,
        ),
    );
    let mut text_cell = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(names)
            .layout(Layout::top_down(Align::LEFT)),
    );
    text_cell.spacing_mut().item_spacing.y = 0.0;
    text_cell.add(egui::Label::new(text(&row.title, font::BODY, Weight::Medium)).truncate());
    text_cell
        .add(
            egui::Label::new(text(&row.second, font::SMALL, Weight::Regular).color(p.muted))
                .truncate(),
        )
        .on_hover_text(&row.status_detail);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &row.title));
    if response.double_clicked() && row.primary == history::Primary::Connect {
        acts.push(Act::Connect(row.id));
    }
}

/// 设备页列表下面那行状态条占的高度（含上面的间距）。
const STATUS_LINE_HEIGHT: f32 = 28.0;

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
