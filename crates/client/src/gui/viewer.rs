//! 观看窗口（eframe 接线）：每个连接一个系统窗口。只画画面和工具栏、转发输入，
//! 逻辑在 `coords`、`input`、`state`、`stats`、`session` 里。

use std::time::{Duration, Instant};

use peerdesk_core::frame::Picture;
use peerdesk_core::proto::{Caps, PeerOs, PowerAction, Purpose};

mod details;
mod menus;

use super::assistant::{os_label, Shortcut};
use super::relay::{self, Extra, Mover, ServerKind, Shown, Suggestion, Width};
use super::theme::{
    font, icon, icon_button, muted, pill, pill_within, primary_button, secondary_button, space,
    text, ControlSize, Palette, Signal, Weight,
};
use peerdesk_core::signal::PunchPlan;
use peerdesk_net::meter::Counts;
use peerdesk_net::rendezvous::{Path as Route, RelayAnswer, RelayQuestion, Rtts};

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, FontId, Frame, Pos2, Rect, RichText, TextureHandle,
    TextureOptions, ViewportBuilder, ViewportId,
};

use super::coords::fit;
use super::i18n::Strings;
use super::input::InputState;
use super::session::ViewHandle;
use super::state::{detail_rows, net_texts, route_name, NetLevel, NetMeter, ViewPhase};
use super::stats::FpsMeter;
use peerdesk_net::diag::Stat;

/// 一次 [`Viewer::show`] 的结果。
#[derive(Debug, Clone)]
pub struct Outcome {
    /// 窗口还开着。
    pub open: bool,
    /// 这一帧里连上了。
    pub connected: bool,
    /// 这一帧里认证通过、握手完成（对方的系统和电脑名到了）。
    pub established: bool,
    /// 被控端的系统和电脑名。
    pub peer: (PeerOs, String),
    /// 被控端的指纹（十六进制）：连上之后才知道，之前为空。设备列表据此订阅它的在线状态。
    pub peer_id: String,
    /// 点了助手上的“文件”：打开文件管理并选中这个会话。
    pub open_files: bool,
    /// 点了工具条上的“终端”：打开这台设备的终端。
    pub open_terminal: bool,
    /// 首次使用剪贴板时，按需建立或复用该设备的文件连接。
    pub need_files: bool,
    /// 关窗口时选了“结束传输并关闭”：主程序结束这台设备上还没传完的任务。
    pub stop_transfers: bool,
    /// 打不通时的弹框里勾了“以后打不通时自动用中继”并选了用中继：主程序把设置改成自动用中继。
    pub relay_auto: bool,
}

/// 一个观看窗口。
pub struct Viewer {
    /// 这个会话的用途：不含画面（只开终端、文件）时没有观看窗口，只有终端、文件窗口在用它的连接。
    purpose: Purpose,
    /// 显示区域大小的防抖（见 [`super::viewsize`]）。
    sizer: super::viewsize::ViewSizer,
    id: ViewportId,
    title: String,
    handle: ViewHandle,
    phase: ViewPhase,
    texture: Option<TextureHandle>,
    /// NV12 画面用显卡转颜色显示（见 [`super::yuv`]）。
    yuv: super::yuv::YuvView,
    /// 现在显示的是 `yuv` 里的画面（不是 `texture`）。
    showing_yuv: bool,
    size: [u16; 2],
    input: InputState,
    overlay: bool,
    fps: FpsMeter,
    frames_seen: u64,
    started: Instant,
    /// 通知弹框里展开了升级说明。
    show_upgrade: bool,
    /// 剪贴板提示和它出现的时刻（显示几秒后消失）。
    clip_toast: Option<(String, Instant)>,
    paste_window: Option<super::clipboard_window::PasteWindow>,
    viewer_focus: Option<bool>,
    keep_files: bool,
    clipboard_channel: Option<peerdesk_net::clipsync::ClipboardChannel>,
    /// 这台设备上还没传完的文件数（主程序每帧告诉它）：关窗口时要问“继续在后台传吗”。
    busy_transfers: usize,
    /// 正在问“继续在后台传吗”。
    closing: bool,
    /// 被控端的系统（握手后得知），助手据此选快捷键。
    peer_os: PeerOs,
    /// 被控端的指纹（十六进制），连上之后才有。
    peer_id: String,
    /// 被控端的电脑名（老版本为空）。
    peer_name: String,
    /// 网络状况（工具条上的提示）。
    net: NetMeter,
    /// 最近一秒的链路质量和对方状态（详情面板）。
    quality: Option<peerdesk_net::controller::LinkQuality>,
    /// 浮动助手是否展开。
    assistant: bool,
    assistant_vertical: bool,
    orientation_set: bool,
    assistant_options: bool,
    assistant_collapsed: Option<Instant>,
    confirm_stop: bool,
    /// 助手的位置（顶边中点）；没拖过时在画面顶部居中。
    assistant_at: Option<Pos2>,
    /// 是否全屏。
    fullscreen: bool,
    /// 按原始大小显示（最清楚）；默认放大铺满窗口。
    original: bool,
    /// 界面这边显示远程画面的耗时（每 5 秒一行日志）。
    display: DisplayLog,
    /// 连谁、密码：工具条上打开终端、文件时另连一条不要画面的连接用。
    origin: Option<super::launch::Origin>,
    /// 重启、关机对方电脑的流程（见 `power.rs`）。
    power: super::power::PowerFlow,
    /// 后台发电源请求的任务交回来的消息。
    power_rx: Option<std::sync::mpsc::Receiver<super::power::Msg>>,
    /// 订阅看到的对方现在的状态（主窗口每帧更新，只在等对方回来时用）。
    peer_state: super::power::Peer,
    /// 等对方回来时：已经看到会话断开了（之后再连上才算“回来了”）。
    power_dropped: bool,
    /// 正在试连（等结论）。
    power_attempt: bool,
    /// 重新连接对方的办法（用原来的目标和保存的密码）；主窗口在发起连接时给。
    reconnect: Option<Box<dyn Fn() -> ViewHandle>>,
    /// 设备簿里这台设备的地址（查在线状态用）。
    book_addr: Option<String>,
    /// 连的是哪种服务器（官方、自建、直接连地址）：决定额度行、能不能换路径。
    kind: ServerKind,
    /// 工具条上换路径的进度（“正在改用中继…”、换不成的提示）。
    mover: Mover,
    /// 打不通时的弹框里勾了“以后打不通时自动用中继”。
    relay_remember: bool,
    /// 截图台：`PEERDESK_GUI_RELAY_DEMO` 摆好中继的各个状态（见 [`RelayDemo`]）。
    demo: Option<RelayDemo>,
    /// 上一帧量到的工具条后半段（菜单、图标按钮、断开、收起）的宽度，随语言变（“断开”和“Disconnect”
    /// 差 40 多像素）；第一帧用估计值。用来算徽标和它后面几项还能占多宽。
    toolbar_rest: f32,
}

/// 截图台：`PEERDESK_GUI_RELAY_DEMO=direct|relay|suggest|back|ask|ask-own`。会话照常连（本机），
/// 工具条、弹框显示的往返、路径、流量换成这里摆的数，好在一台机器上截到各个状态（只给截图用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelayDemo {
    /// 直连 · 58 ms，没有建议。
    Direct,
    /// 中继 · 22 ms，本次中继 120 MB（打不通时同意了中继，直连没通过，没有建议）。
    Relay,
    /// 直连 58 ms、中继 22 ms：“中继更快”的建议弹层打开。
    Suggest,
    /// 用户改用了中继，直连也通：“改回直连”的建议弹层打开。
    Back,
    /// 打不通时的弹框（官方服务器）。
    Ask,
    /// 打不通时的弹框（自建服务器）。
    AskOwn,
}

impl RelayDemo {
    fn from_env() -> Option<Self> {
        match std::env::var("PEERDESK_GUI_RELAY_DEMO").ok()?.as_str() {
            "direct" => Some(Self::Direct),
            "relay" => Some(Self::Relay),
            "suggest" => Some(Self::Suggest),
            "back" => Some(Self::Back),
            "ask" => Some(Self::Ask),
            "ask-own" => Some(Self::AskOwn),
            _ => None,
        }
    }

    const fn kind(self) -> ServerKind {
        match self {
            Self::AskOwn => ServerKind::SelfHosted,
            Self::Direct | Self::Relay | Self::Suggest | Self::Back | Self::Ask => {
                ServerKind::Official
            }
        }
    }

    fn counts(self) -> Counts {
        let rtts = |direct_us, relay_us| Rtts {
            direct_us,
            relay_us,
        };
        let (route, rtt, rtts, relay_bytes) = match self {
            Self::Direct | Self::Ask | Self::AskOwn => {
                (Route::Direct, 58, rtts(Some(58_000), None), 0)
            }
            Self::Relay => (Route::Relay, 22, rtts(None, Some(22_000)), 120 << 20),
            Self::Suggest => (Route::Direct, 58, rtts(Some(58_000), Some(22_000)), 0),
            Self::Back => (Route::Relay, 22, rtts(Some(9_000), Some(22_000)), 36 << 20),
        };
        Counts {
            video_bytes: 0,
            relay_bytes,
            rtt: Some(Duration::from_millis(rtt)),
            route: Some(route),
            rtts,
        }
    }

    fn asked(self) -> Option<relay::Asked> {
        match self {
            Self::Ask | Self::AskOwn => Some(relay::Asked {
                question: RelayQuestion {
                    device: [0; 32],
                    direct_error:
                        "两端的 NAT 都是对称型（换目的地就换端口），打洞几乎不可能成功，直接走中继"
                            .into(),
                    plan: PunchPlan::Skip,
                    relay_rtt_us: Some(22_000),
                    relay_note: String::new(),
                },
                left: Duration::from_secs(47),
            }),
            Self::Direct | Self::Relay | Self::Suggest | Self::Back => None,
        }
    }
}

/// 界面这边显示远程画面的耗时，每 [`DISPLAY_LOG_EVERY`] 写一行日志，和解码线程那边的“解码 ms”、
/// VideoToolbox 分段日志对照（见 `docs/research/M-mac-decode.md`）。
#[derive(Debug)]
struct DisplayLog {
    since: Instant,
    /// 界面换上的新画面数（界面来不及时只取最新的一幅，可能比解码出的少）。
    frames: u64,
    last: Option<Instant>,
    /// 相邻两次换上新画面的间隔（微秒）。
    interval: Stat,
    /// CPU 路径（RGB）：整幅复制并转成 egui 图片（微秒）。
    convert: Stat,
    /// CPU 路径：交给 egui 纹理（只排队；真正上传 RGBA 在绘制时，不在这里）。
    hand: Stat,
}

/// 界面显示耗时多久写一行日志。
const DISPLAY_LOG_EVERY: Duration = Duration::from_secs(5);

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

impl DisplayLog {
    fn new(now: Instant) -> Self {
        Self {
            since: now,
            frames: 0,
            last: None,
            interval: Stat::default(),
            convert: Stat::default(),
            hand: Stat::default(),
        }
    }

    fn frame(&mut self, now: Instant) {
        self.frames = self.frames.saturating_add(1);
        if let Some(last) = self.last.replace(now) {
            self.interval.add(micros(now.duration_since(last)));
        }
    }

    /// 到时间、这段时间有新画面时交出一行（显卡路径的上传耗时从 `yuv` 取走）。
    fn take_line(&mut self, now: Instant, yuv: &super::yuv::YuvView) -> Option<String> {
        let wall = now.duration_since(self.since);
        if wall < DISPLAY_LOG_EVERY {
            return None;
        }
        let (upload, submitted, over_16) = yuv.take_upload();
        let surface = if cfg!(windows) {
            "D3D11 直显"
        } else if cfg!(target_os = "macos") {
            "IOSurface"
        } else {
            "原生表面"
        };
        let line = (self.frames > 0).then(|| {
            format!(
                "界面显示（近 {:.1} s）：换上 {} 帧（{:.1} 帧/秒），相邻间隔 {} ms；CPU 路径（RGB）{} 帧：\
                 整幅复制并转成界面图片 {} ms、交给 egui {} ms（RGBA 上传在绘制时，未计入）；\
                 显卡路径（NV12）导入或上传 {} 次 {} ms；\
                 {surface} 解码开始至首次提交绘制 {} 帧，平均/最长 {} ms，超过 16 ms 共 {over_16} 帧",
                wall.as_secs_f64(),
                self.frames,
                self.frames as f64 / wall.as_secs_f64(),
                self.interval.ms(),
                self.convert.count(),
                self.convert.ms(),
                self.hand.ms(),
                upload.count(),
                upload.ms(),
                submitted.count(),
                submitted.ms(),
            )
        });
        let last = self.last;
        *self = Self::new(now);
        self.last = last;
        line
    }
}

impl Viewer {
    /// 为一个刚开始的、用途是 `purpose` 的会话建窗口。用途不含画面时不开观看窗口（见 [`Viewer::show`]）。
    pub fn with_purpose(serial: u64, title: String, handle: ViewHandle, purpose: Purpose) -> Self {
        Self {
            purpose,
            sizer: super::viewsize::ViewSizer::default(),
            id: ViewportId::from_hash_of(("peerdesk-viewer", serial)),
            title,
            handle,
            phase: ViewPhase::Connecting,
            texture: None,
            yuv: super::yuv::YuvView::default(),
            showing_yuv: false,
            size: [0, 0],
            input: InputState::new(),
            // 截图用：PEERDESK_GUI_DETAILS=1 一打开就显示详情面板
            overlay: std::env::var_os("PEERDESK_GUI_DETAILS").is_some(),
            fps: FpsMeter::default(),
            frames_seen: 0,
            started: Instant::now(),
            show_upgrade: false,
            clip_toast: None,
            paste_window: None,
            viewer_focus: None,
            keep_files: false,
            clipboard_channel: None,
            busy_transfers: 0,
            closing: false,
            peer_os: PeerOs::Unknown,
            peer_id: String::new(),
            peer_name: String::new(),
            net: NetMeter::default(),
            quality: None,
            assistant: true,
            assistant_vertical: false,
            orientation_set: false,
            assistant_options: false,
            assistant_collapsed: None,
            confirm_stop: false,
            assistant_at: None,
            fullscreen: false,
            original: false,
            display: DisplayLog::new(Instant::now()),
            origin: None,
            power: super::power::PowerFlow::new(),
            power_rx: None,
            peer_state: super::power::Peer::Unknown,
            power_dropped: false,
            power_attempt: false,
            reconnect: None,
            book_addr: None,
            kind: ServerKind::None,
            mover: Mover::default(),
            relay_remember: false,
            demo: RelayDemo::from_env(),
            toolbar_rest: TOOLBAR_REST_WIDTH,
        }
    }

    /// 对方的名字：握手后知道电脑名就用它，之前用窗口标题里的（设备码或者设备簿里的名字）。
    fn device_name(&self) -> String {
        if self.demo.is_some() {
            // 截图台连的是本机（标题是 127.0.0.1:端口），换成常见的设备名
            "Mac mini".to_owned()
        } else if self.peer_name.is_empty() {
            self.title.trim_start_matches("PeerDesk — ").to_owned()
        } else {
            self.peer_name.clone()
        }
    }

    /// 连的是哪种服务器（截图台换成摆好的）。
    fn server_kind(&self) -> ServerKind {
        self.demo.map_or(self.kind, RelayDemo::kind)
    }

    /// 这次访问的累计数：当前路径、往返、本次中继流量（截图台换成摆好的）。
    fn counts(&self) -> Counts {
        self.demo
            .map_or_else(|| self.handle.counts(), RelayDemo::counts)
    }

    /// 主窗口状态栏使用的真实中继流量；截图演示会话不对外报用量。
    pub(crate) fn relay_usage_bytes(&self) -> Option<u64> {
        self.demo
            .is_none()
            .then(|| self.handle.counts().relay_bytes)
    }

    /// 新访问不能沿用上一次的纹理或显卡回退画面。
    fn retry(&mut self) {
        if let Some(again) = &self.reconnect {
            self.handle.stop();
            self.handle = again();
            self.texture = None;
            self.yuv = super::yuv::YuvView::default();
            self.showing_yuv = false;
            self.phase = ViewPhase::Connecting;
        }
    }

    /// 告诉窗口怎么重新连接对方、它在设备簿里的地址（重启后自动连回用）。
    pub fn set_reconnect(&mut self, again: Box<dyn Fn() -> ViewHandle>, book_addr: Option<String>) {
        self.reconnect = Some(again);
        self.book_addr = book_addr;
    }

    /// 是否在等对方重启后回来；主窗口据此给它在线状态。
    #[must_use]
    pub const fn power_waiting(&self) -> bool {
        self.power.waiting()
    }

    /// 设备簿里的地址。
    #[must_use]
    pub fn book_addr(&self) -> Option<&str> {
        self.book_addr.as_deref()
    }

    /// 订阅看到的对方状态。
    pub fn set_peer_state(&mut self, state: super::power::Peer) {
        self.peer_state = state;
    }

    /// 重启、关机流程每帧的推进：收后台消息、判断回来了没有、该试连就试连。
    fn power_step(&mut self, ctx: &egui::Context, s: &'static Strings, live: bool) {
        let now = super::home::unix_now();
        if let Some(rx) = &self.power_rx {
            for msg in rx.try_iter() {
                match msg {
                    super::power::Msg::Outcome(outcome) => self.power.on_outcome(outcome, now),
                    super::power::Msg::Error(why) => self.power.on_request_error(why),
                }
            }
        }
        if self.power.waiting() {
            if !live {
                self.power_dropped = true;
            } else if self.power_dropped {
                // 断开之后又连上了：对方回来了（自己的重连或试连）
                self.power_dropped = false;
                self.power_attempt = false;
                if self.power.on_connected() {
                    self.clip_toast = Some((s.power_back.to_owned(), Instant::now()));
                }
            }
            if self.power_attempt && self.phase.is_ended() {
                self.power_attempt = false;
                self.power.on_attempt_failed();
            }
            if self.power.tick(now, self.peer_state) == super::power::Step::Reconnect {
                if self.reconnect.is_some() {
                    self.retry();
                    self.power_attempt = true;
                } else {
                    self.power.on_attempt_failed();
                }
            }
            // 等待中每秒刷新一次（计时、试连）
            ctx.request_repaint_after(Duration::from_secs(1));
        } else {
            self.power_dropped = false;
            self.power_attempt = false;
        }
    }

    /// 重启、关机的确认框和进度提示。
    fn power_ui(&mut self, ctx: &egui::Context, s: &'static Strings, p: &Palette) {
        if let Some(action) = self.power.confirming() {
            let name = self.device_name();
            let (body, go) = match action {
                PowerAction::Restart => (s.power_confirm_restart, s.power_do_restart),
                PowerAction::Shutdown => (s.power_confirm_shutdown, s.power_do_shutdown),
            };
            let mut choice = None;
            let title = match action {
                PowerAction::Restart => s.power_restart,
                PowerAction::Shutdown => s.power_shutdown,
            };
            let screen = ctx.screen_rect();
            let _ = egui::Modal::new(egui::Id::new(("power-confirm", self.id)))
                .frame(Frame::window(&ctx.style()).inner_margin(egui::Margin::symmetric(20, 16)))
                .show(ctx, |ui| {
                    ui.set_width((screen.width() - 64.).clamp(180., 404.));
                    ui.label(text(title, font::SUBTITLE, Weight::Semibold).color(p.ink));
                    ui.spacing_mut().scroll = super::theme::menu_scroll();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, true])
                        .max_height((screen.height() - 146.).max(54.))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(body.replace("{name}", &name)).color(p.muted),
                                )
                                .wrap(),
                            );
                        });
                    ui.add_space(space::S6);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if super::theme::danger_button(ui, p, go, ControlSize::Medium).clicked() {
                            choice = Some(true);
                        }
                        let back =
                            secondary_button(ui, p, s.power_cancel, ControlSize::Medium, true);
                        if ui.memory(|m| m.focused().is_none()) {
                            back.request_focus();
                        }
                        if back.clicked() {
                            choice = Some(false);
                        }
                    });
                });
            // Esc 等于取消
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                choice = Some(false);
            }
            match choice {
                Some(true) => self.send_power(ctx, s),
                Some(false) => self.power.cancel(),
                None => {}
            }
        }
        let now = super::home::unix_now();
        if let Some(banner) = self.power.banner(now, s) {
            let colors = p.signal(banner.signal);
            let mut dismiss = false;
            egui::Area::new(egui::Id::new(("power-banner", self.id)))
                .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0))
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(p.surface)
                        .stroke(egui::Stroke::new(1.0_f32, colors.solid))
                        .corner_radius(super::theme::radius::PANEL)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(520.0);
                            ui.horizontal_wrapped(|ui| {
                                if banner.busy {
                                    ui.add(egui::Spinner::new().size(font::SUBTITLE).color(p.ink));
                                }
                                ui.label(RichText::new(&banner.text).color(p.ink));
                                if banner.dismissible && ui.button(s.power_dismiss).clicked() {
                                    dismiss = true;
                                }
                            });
                        });
                });
            if dismiss {
                self.power.dismiss();
            }
        }
    }

    /// 确认之后：在这条连接上向对方发电源请求（后台线程，结果从通道回来）。
    fn send_power(&mut self, ctx: &egui::Context, s: &'static Strings) {
        let Some(action) = self.power.confirm() else {
            return;
        };
        let Some(link) = self.handle.files_link() else {
            self.power.on_request_error(s.link_closed.to_owned());
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.power_rx = Some(rx);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("peerdesk-power".into())
            .spawn(move || {
                let outcome_tx = tx.clone();
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|rt| {
                        rt.block_on(peerdesk_net::power::request(&link, action, |o| {
                            let _ = outcome_tx.send(super::power::Msg::Outcome(o));
                            ctx.request_repaint();
                        }))
                        .map_err(|e| e.to_string())
                    });
                if let Err(why) = result {
                    let _ = tx.send(super::power::Msg::Error(why));
                }
                ctx.request_repaint();
            });
        if let Err(e) = spawned {
            self.power.on_request_error(e.to_string());
        }
    }

    /// 记下这个会话连的是谁、用的密码（见 [`Viewer::origin`]）。
    #[must_use]
    pub fn with_origin(mut self, origin: super::launch::Origin) -> Self {
        self.kind = ServerKind::of(&origin.target);
        self.origin = Some(origin);
        self
    }

    /// 这个会话连的是谁、用的密码：工具条上打开终端、文件时，用它另连一条不要画面的连接。
    #[must_use]
    pub const fn origin(&self) -> Option<&super::launch::Origin> {
        self.origin.as_ref()
    }

    /// 会话的用途。
    #[must_use]
    pub const fn purpose(&self) -> Purpose {
        self.purpose
    }

    /// 没有画面（只开终端、文件）：没有观看窗口。
    #[must_use]
    pub const fn is_quiet(&self) -> bool {
        !self.purpose.picture()
    }

    /// 结束会话（窗口随后关闭）。
    pub fn stop(&mut self) {
        if let Some(event) = self.input.release_all() {
            let _ = self.handle.send(event);
        }
        self.handle.stop();
    }

    /// 窗口标题（文件管理里选会话用）。
    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// 观看窗口的视口编号（设备行点“已打开”的远程控制时把它切到前台）。
    #[must_use]
    pub const fn viewport_id(&self) -> ViewportId {
        self.id
    }

    /// 会话处在哪个阶段（主窗口据此在连接表单下面显示进度和失败原因）。
    #[must_use]
    pub const fn phase(&self) -> &ViewPhase {
        &self.phase
    }

    /// 对方的名字（握手后是电脑名，之前是设备码）：文件管理窗口的标题和换设备的下拉用。
    #[must_use]
    pub fn peer_label(&self) -> String {
        self.device_name()
    }

    /// 文件管理用的连接（见 [`ViewHandle::files_link`]）。
    #[must_use]
    pub fn files_link(&self) -> Option<std::sync::Arc<peerdesk_net::Link>> {
        self.handle.files_link()
    }

    /// 首次用到文件管理后，在同一画面会话存活期间保留连接。
    pub fn keeps_file_session(&self) -> bool {
        self.keep_files && !self.is_quiet() && super::launch::alive(self.phase())
    }

    /// 只接受与画面同设备的文件连接，网络层会再次核对认证指纹。
    pub fn supply_file_link(&self, sessions: &[super::files_window::Session]) {
        let Some(request) = &self.clipboard_channel else {
            return;
        };
        if !request.waiting() || self.handle.view_only() {
            return;
        }
        for link in sessions
            .iter()
            .filter(|s| s.title == self.title)
            .filter_map(|s| s.link.clone())
        {
            if request.attach(link) {
                break;
            }
        }
    }

    /// 这台设备上还没传完的文件数（关窗口时用）。
    pub fn set_busy_transfers(&mut self, n: usize) {
        self.busy_transfers = n;
    }

    /// 画这个窗口。不要画面的会话没有窗口：只收事件、更新状态，连接进度和失败原因由用到它的
    /// 终端、文件管理窗口自己显示。
    pub fn show(&mut self, ctx: &egui::Context, s: &'static Strings) -> Outcome {
        if self.is_quiet() {
            // 没有观看窗口：打不通时的弹框画在主窗口上
            let mut outcome = self.pump(s);
            self.relay_dialog(ctx, s, &mut outcome);
            return outcome;
        }
        let builder = ViewportBuilder::default()
            .with_title(&self.title)
            .with_inner_size([1296.0, 780.0])
            .with_min_inner_size([320.0, 240.0]);
        ctx.show_viewport_immediate(self.id, builder, |ctx, _class| self.ui(ctx, s))
    }

    /// 收会话线程的事件，更新状态。
    fn pump(&mut self, s: &'static Strings) -> Outcome {
        let mut outcome = Outcome {
            open: true,
            connected: false,
            established: false,
            peer: (PeerOs::Unknown, String::new()),
            peer_id: self.peer_id.clone(),
            open_files: false,
            open_terminal: false,
            need_files: false,
            stop_transfers: false,
            relay_auto: false,
        };
        for event in self.handle.poll() {
            if let super::session::ViewEvent::Clipboard(note) = &event {
                use peerdesk_net::clipsync::ClipNote;
                if let ClipNote::Channel(request) = note {
                    if self.handle.view_only() {
                        request.cancel();
                        continue;
                    }
                    if request.waiting() {
                        self.clipboard_channel = Some(request.clone());
                        self.keep_files = true;
                        outcome.need_files = true;
                    }
                }
                if let ClipNote::Transfer(task) = note {
                    if self.handle.view_only() {
                        task.cancel();
                        continue;
                    }
                    self.paste_window =
                        Some(super::clipboard_window::PasteWindow::new(task.clone()));
                }
                if let Some(text) = super::state::clip_message(note, s) {
                    self.clip_toast = Some((text, Instant::now()));
                }
            }
            if let super::session::ViewEvent::Quality(q) = &event {
                self.net.push(q);
                self.quality = Some(q.clone());
            }
            if let super::session::ViewEvent::Connected { peer, route, .. } = &event {
                self.peer_id.clone_from(peer);
                outcome.peer_id.clone_from(peer);
                self.mover.connected(*route);
            }
            if let super::session::ViewEvent::SwitchFailed { to, why, reason } = &event {
                self.mover.failed(*to, *reason, why.clone(), Instant::now());
            }
            if let super::session::ViewEvent::Peer(os, name) = &event {
                self.peer_os = *os;
                self.peer_name.clone_from(name);
                outcome.established = true;
            }
            self.phase = self.phase.apply(&event, s);
            // 打不通时的弹框没人点、按取消处理了：结束原因前面说明
            if let (super::session::ViewEvent::Ended(_), ViewPhase::Ended { status, .. }) =
                (&event, &mut self.phase)
            {
                relay::explain_timeout(status, self.handle.relay_expired(), s);
            }
            outcome.connected |= matches!(self.phase, ViewPhase::Connected { .. });
            outcome.peer = (self.peer_os, self.peer_name.clone());
        }
        outcome
    }

    fn ui(&mut self, ctx: &egui::Context, s: &'static Strings) -> Outcome {
        // 仅记录远程窗口的焦点初值和变化，不记录按键、窗口标题或其他应用。
        let focused = ctx.input(|i| i.focused);
        let previous = self.viewer_focus.replace(focused);
        if previous != Some(focused) {
            log::info!(
                "viewer_focus focused={focused} initial={}",
                previous.is_none()
            );
        }
        let outcome = self.pump(s);
        // 本帧里电源、文件、终端都取同一次连接的能力。
        let caps = self.handle.files_link().map(|link| link.peer_caps());
        self.render(ctx, s, outcome, caps)
    }

    fn render(
        &mut self,
        ctx: &egui::Context,
        s: &'static Strings,
        mut outcome: Outcome,
        caps: Option<Caps>,
    ) -> Outcome {
        let latest = if self.phase.is_ended() {
            None
        } else {
            match self.handle.frames().display(Instant::now()) {
                Ok(frame) => frame,
                Err(wait) => {
                    ctx.request_repaint_after(wait);
                    None
                }
            }
        };
        let new_frame = latest.is_some();
        // 只有新画面或显卡初始化失败留下的画面需要上传；后者不等下一帧。
        if let Some(picture) = self.yuv.next_picture(latest) {
            let started = Instant::now();
            // GL 失败时回退的是已经计数的同一帧，不制造额外的帧率或间隔样本。
            if new_frame {
                if self.display.last.is_none() {
                    let (w, h) = picture.size();
                    log::info!(
                        "观看窗口首次取图 {w}×{h}，距窗口启动 {} ms",
                        started.saturating_duration_since(self.started).as_millis()
                    );
                }
                self.display.frame(started);
            }
            let (w, h) = picture.size();
            self.size = [w, h];
            // NV12 交给显卡转颜色；显卡用不了（OpenGL 太老）时才在 CPU 上转（日志写明原因）
            let image = match picture {
                Picture::Nv12(_) | Picture::Gpu(_) if self.yuv.failed().is_none() => {
                    self.yuv.set(picture);
                    self.showing_yuv = true;
                    None
                }
                // 条带解码的画面与参考帧共享，只借像素生成纹理，避免复制整屏。
                Picture::Rgb(screen) => Some(super::session::to_color_image(&screen)),
                Picture::Gpu(_)
                | Picture::Nv12(_)
                | Picture::Described(_)
                | Picture::Presented { .. } => {
                    if let Picture::Gpu(image) = &picture {
                        peerdesk_media::gl::Nv12Renderer::disable_direct(image.as_ref());
                    }
                    picture
                        .to_screen()
                        .ok()
                        .as_ref()
                        .map(super::session::to_color_image)
                }
            };
            if let Some(image) = image {
                self.showing_yuv = false;
                let converted = Instant::now();
                match &mut self.texture {
                    Some(texture) => texture.set(image, TextureOptions::LINEAR),
                    None => {
                        self.texture =
                            Some(ctx.load_texture("remote-screen", image, TextureOptions::LINEAR))
                    }
                }
                self.display
                    .convert
                    .add(micros(converted.duration_since(started)));
                self.display.hand.add(micros(converted.elapsed()));
            }
        }
        if let Some(line) = self.display.take_line(Instant::now(), &self.yuv) {
            log::info!("{line}");
        }
        let now = self.started.elapsed();
        let frames = self.handle.frames().frames();
        self.fps
            .record(now, frames.saturating_sub(self.frames_seen));
        self.frames_seen = frames;

        let p = Palette::of(ctx);
        let mut picture = None;
        if matches!(self.demo, Some(RelayDemo::Ask | RelayDemo::AskOwn)) {
            // 截图台：弹框是在连接时（还没有画面）出现的
            self.phase = ViewPhase::Connecting;
            self.texture = None;
            self.showing_yuv = false;
        }
        let waiting = !self.showing_yuv && self.texture.is_none();
        let live = matches!(self.phase, ViewPhase::Connected { .. });
        self.power_step(ctx, s, live);
        let counts = self.counts();
        let kind = self.server_kind();
        // 远程画面上的悬浮工具条（助手）：快捷键、声音、全屏、统计、断开。默认靠上，宽屏优先用左侧留白，
        // 按住空白处或左边的把手可以拖到任何位置；收起后是一个小图标，也能拖。
        // 位置自己记：按住左边的把手拖（egui 的可拖动区域会被按钮、文字盖住，拖不动）
        let screen = ctx.screen_rect();
        let mut control = live && !waiting && !self.handle.view_only();
        let picture_visible = !waiting;
        if !self.orientation_set && picture_visible {
            // Use the left pillarbox gutter when the entire strip fits outside the picture.
            let frame = fit(screen, self.size, ctx.pixels_per_point(), self.original);
            self.assistant_vertical = screen.height() >= 400.
                && (screen.width() > 1.9 * screen.height() || frame.left() - screen.left() >= 80.);
        }
        // Preserve the chosen orientation. If a rotation temporarily leaves
        // too little room, two rows keep both tools and disconnect reachable.
        let min_strip_height = if screen.width() < 540. { 500. } else { 400. };
        let vertical =
            self.assistant && self.assistant_vertical && screen.height() >= min_strip_height;
        let hidden = !self.assistant
            && self.assistant_collapsed.is_some_and(|when| {
                if let Some(left) = Duration::from_secs(2).checked_sub(when.elapsed()) {
                    ctx.request_repaint_after(left);
                    false
                } else {
                    true
                }
            });
        // Park automatic layouts in the left gutter. A manually rotated
        // strip stays on the right unless the user has dragged it elsewhere.
        let left = !self.orientation_set && self.assistant_vertical;
        let mut at = self.assistant_at.unwrap_or_else(|| {
            if hidden {
                pos2(
                    if left {
                        screen.left() + 22.
                    } else {
                        screen.right() - 22.
                    },
                    screen.center().y - 38.,
                )
            } else if vertical && !self.assistant_options && !self.confirm_stop {
                pos2(
                    if left {
                        screen.left() + 40.
                    } else {
                        screen.right() - 40.
                    },
                    screen.center().y - 184.,
                )
            } else {
                screen.center_top() + vec2(0., space::S12)
            }
        });
        if hidden {
            at.x = if at.x < screen.center().x {
                screen.left() + 22.
            } else {
                screen.right() - 22.
            };
            at.y =
                at.y.clamp(screen.top(), (screen.bottom() - 76.).max(screen.top()));
        }
        let mut request_disconnect = false;
        let assistant_area = egui::Area::new(egui::Id::new((
            "assistant",
            self.id,
            vertical,
            hidden,
            self.assistant_options,
            self.confirm_stop,
        )))
        .movable(false)
        .pivot(Align2::CENTER_TOP)
        .current_pos(at)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            // 工具条上的字不能被选中（选字会吃掉拖动）
            ui.style_mut().interaction.selectable_labels = false;
            // 紧凑的居中条：最宽 TOOLBAR_MAX_WIDTH，窗口更窄时两边各留一点
            // （减去外框的左右内边距，整条含外框不超过 TOOLBAR_MAX_WIDTH）
            if hidden {
                let glyph = if at.x < screen.center().x {
                    icon::CARET_RIGHT
                } else {
                    icon::CARET_LEFT
                };
                let wake = ui
                    .add_sized(
                        vec2(44., 76.),
                        egui::Button::new(text_color(glyph, font::ICON_LARGE, p.link()))
                            .fill(p.accent.soft)
                            .corner_radius(super::theme::radius::PANEL)
                            .sense(egui::Sense::click_and_drag()),
                    )
                    .on_hover_text(s.expand);
                if wake.dragged() {
                    let moved = at + wake.drag_delta();
                    self.assistant_at = Some(pos2(
                        at.x,
                        moved
                            .y
                            .clamp(screen.top(), (screen.bottom() - 76.).max(screen.top())),
                    ));
                }
                if wake.clicked() {
                    self.assistant = true;
                    self.assistant_collapsed = None;
                }
                return;
            }
            // Area defaults to the previous frame's height, which can strand the
            // last controls inside a scroll viewport after rotating the window.
            if vertical {
                ui.set_max_height((screen.height() - space::S16).max(space::S48));
            }
            ui.set_max_width(
                if vertical && !self.assistant_options && !self.confirm_stop {
                    56.
                } else {
                    toolbar_width(screen.width())
                },
            );
            let frame = Frame::new()
                .fill(p.surface)
                .stroke(egui::Stroke::new(1.0_f32, p.line))
                .corner_radius(super::theme::radius::PANEL)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 2],
                    blur: 8,
                    spread: 0,
                    color: p.shadow,
                });
            frame.show(ui, |ui| {
                // 窄窗把状态和操作分成两行，避免文件、终端、断开藏在横向滚动区外。
                if self.confirm_stop {
                    let device = self.device_name();
                    ui.set_width((screen.width() - 52.).clamp(180., 288.));
                    ui.add(
                        egui::Label::new(text(&device, font::BODY, Weight::Semibold)).truncate(),
                    )
                    .on_hover_text(device);
                    ui.horizontal_wrapped(|ui| {
                        if secondary_button(ui, &p, s.cancel, ControlSize::Small, true).clicked() {
                            self.confirm_stop = false;
                        }
                        if super::theme::danger_button(ui, &p, s.disconnect, ControlSize::Small)
                            .clicked()
                        {
                            self.confirm_stop = false;
                            request_disconnect = true;
                        }
                    });
                    return;
                }
                if self.assistant_options {
                    ui.set_width(260.);
                    if menus::display(ui, &p, s, &mut self.original, &mut self.overlay) {
                        self.assistant_options = false;
                    }
                    // The tall strip has no dedicated audio/fullscreen row.
                    // Use the same picture panel and append just those controls.
                    if !vertical || screen.width() < 540. {
                        return;
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = space::S4;
                        let restricted = self.handle.host_view_only();
                        if let Some(route) = counts.route.or(self.phase.route()) {
                            let title = relay::badge(route, None, s);
                            let badge = ui.add_enabled(
                                live,
                                egui::Button::new(format!("{}  {title}", icon::WIFI_HIGH))
                                    .frame_when_inactive(false),
                            );
                            let mut change = None;
                            let _ = egui::Popup::from_toggle_button_response(&badge)
                                .frame(menus::frame(ctx, &p))
                                .show(|ui| {
                                    change = self.path_panel(ui, &p, s, &counts, kind, route, None);
                                });
                            if let Some(to) = change {
                                self.handle.switch_path(to);
                                self.mover.start(to, Instant::now());
                            }
                        }
                        let sound = self.handle.sound() && !restricted;
                        if toolbar_toggle(
                            ui,
                            &p,
                            if sound {
                                icon::SPEAKER_HIGH
                            } else {
                                icon::SPEAKER_SLASH
                            },
                            if sound { s.mute_sound } else { s.sound },
                            sound,
                            live && !restricted,
                        )
                        .clicked()
                        {
                            self.handle.set_sound(!sound);
                        }
                        if toolbar_toggle(
                            ui,
                            &p,
                            if self.fullscreen {
                                icon::CORNERS_IN
                            } else {
                                icon::CORNERS_OUT
                            },
                            if self.fullscreen {
                                s.exit_fullscreen
                            } else {
                                s.fullscreen
                            },
                            self.fullscreen,
                            true,
                        )
                        .clicked()
                        {
                            self.fullscreen = !self.fullscreen;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                                self.fullscreen,
                            ));
                        }
                    });
                    return;
                }
                let stacked = self.assistant && !vertical && screen.width() < STACKED_TOOLBAR;
                let compact = vertical || screen.width() < 480.;
                let tiny = vertical || screen.width() < TINY_TOOLBAR;
                // toolbar_width 是外框宽度。单行也要扣掉边框、左右内边距和
                // 控件间距，否则临界宽度时英文额度会把末尾的收起按钮挤出视口。
                let rest = space::S28 + if stacked { 0. } else { self.toolbar_rest };
                let drag_handle = |this: &mut Self, ui: &mut egui::Ui| {
                    // 拖动把手：按住拖整个助手（收起时也能拖）
                    let grip = ui
                        .add_sized(
                            if vertical {
                                vec2(32., 22.)
                            } else {
                                vec2(24., 32.)
                            },
                            egui::Label::new(
                                RichText::new(icon::DOTS_SIX_VERTICAL)
                                    .size(font::ICON)
                                    .color(p.muted),
                            )
                            .selectable(false)
                            .sense(egui::Sense::click_and_drag()),
                        )
                        .on_hover_cursor(egui::CursorIcon::Grab)
                        .on_hover_text(if s.lang == super::i18n::Lang::Zh {
                            "拖动以移动助手，单击切换横排或竖排"
                        } else {
                            "Drag to move, click to switch orientation"
                        });
                    if grip.hovered() || grip.has_focus() || grip.dragged() {
                        ui.painter().rect_stroke(
                            grip.rect.expand(1.),
                            super::theme::radius::CONTROL,
                            egui::Stroke::new(
                                1.0_f32,
                                if grip.has_focus() {
                                    p.ring
                                } else {
                                    p.line_strong
                                },
                            ),
                            egui::StrokeKind::Outside,
                        );
                    }
                    if grip.clicked() {
                        this.orientation_set = true;
                        this.assistant_vertical = !this.assistant_vertical;
                        this.assistant = true;
                        this.assistant_collapsed = None;
                    }
                    if grip.dragged() {
                        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                        if !this.assistant {
                            this.assistant_collapsed = Some(Instant::now());
                        }
                        let moved = at + grip.drag_delta();
                        // 不拖出窗口：顶边中点留在画面里
                        this.assistant_at = Some(pos2(
                            moved.x.clamp(screen.left() + 40.0, screen.right() - 40.0),
                            moved.y.clamp(screen.top(), screen.bottom() - 40.0),
                        ));
                    }
                };
                if vertical {
                    ui.vertical_centered(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.;
                        drag_handle(self, ui);
                        if icon_button(ui, &p, icon::CARET_UP, s.collapse, ControlSize::Small)
                            .clicked()
                        {
                            self.assistant = false;
                            self.assistant_collapsed = Some(Instant::now());
                        }
                    });
                    if !self.assistant {
                        return;
                    }
                }
                // Keep the exit and collapse controls outside the scroller even
                // when a vertical strip is dragged into a very short window.
                egui::ScrollArea::new([!vertical, vertical])
                    .max_height(if vertical {
                        (screen.height() - 128.).max(space::S48)
                    } else if stacked {
                        2. * space::S44
                    } else {
                        space::S44
                    })
                    .auto_shrink([true, true])
                    .show(ui, |ui| {
                        let layout = if vertical {
                            ui.set_width(38.);
                            egui::Layout::top_down(egui::Align::Center)
                        } else {
                            egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(stacked)
                        };
                        ui.with_layout(layout, |ui| {
                            ui.spacing_mut().item_spacing =
                                vec2(if stacked { space::S2 } else { space::S4 }, space::S4);
                            if !vertical {
                                ui.set_row_height(space::S36);
                            }
                            if !vertical {
                                drag_handle(self, ui);
                            }
                            let watching = self.handle.view_only();
                            let restricted = self.handle.host_view_only();
                            if !self.assistant {
                                // 收起后仍要看得出模式。点击只展开，不会意外恢复控制。
                                let open = if watching {
                                    egui::Button::new(
                                        RichText::new(format!(
                                            "{}  {}  {}",
                                            icon::EYE,
                                            if restricted {
                                                s.host_view_only_badge
                                            } else {
                                                s.view_only
                                            },
                                            icon::CARET_DOWN
                                        ))
                                        .color(p.accent.text),
                                    )
                                    .fill(p.accent.soft)
                                    .corner_radius(super::theme::radius::PANEL)
                                } else {
                                    egui::Button::new(
                                        RichText::new(format!(
                                            "{}  {}",
                                            icon::MONITOR,
                                            icon::CARET_DOWN
                                        ))
                                        .size(font::ICON)
                                        .color(p.ink),
                                    )
                                    .frame(false)
                                };
                                if ui.add(open).on_hover_text(s.expand).clicked() {
                                    self.assistant = true;
                                    self.assistant_collapsed = None;
                                }
                                return;
                            }
                            let mode = if vertical {
                                let tip = if restricted {
                                    s.host_view_only_remote
                                } else if watching {
                                    s.view_only_resume
                                } else {
                                    s.view_only_hint
                                };
                                toolbar_toggle(ui, &p, icon::EYE, tip, watching, !restricted)
                            } else if restricted {
                                pill(ui, &p, s.host_view_only_badge, Signal::Relay)
                                    .on_hover_text(s.host_view_only_remote)
                            } else {
                                view_only_button(ui, &p, s, watching)
                            };
                            if !restricted && mode.clicked() {
                                self.handle.toggle_view_only();
                                self.power.cancel();
                                self.clip_toast = None;
                                control = false;
                                if self.handle.view_only() {
                                    outcome.need_files = false;
                                    if let Some(request) = self.clipboard_channel.take() {
                                        request.cancel();
                                    }
                                    if let Some(window) = &self.paste_window {
                                        window.task.cancel();
                                    }
                                }
                                ctx.request_repaint();
                            }
                            ui.separator();
                            // 设备名；后面是连接徽标（直连 · 58 ms / 中继 · 22 ms）、建议、本次中继流量、额度
                            let name = if self.demo.is_some() {
                                self.device_name()
                            } else {
                                self.title().trim_start_matches("PeerDesk — ").to_owned()
                            };
                            if !tiny {
                                ui.scope(|ui| {
                                    ui.set_max_width(toolbar_name_width(screen.width()));
                                    ui.add(
                                        egui::Label::new(text(&name, font::BODY, Weight::Semibold))
                                            .truncate()
                                            .selectable(false),
                                    )
                                    .on_hover_text(&name);
                                });
                                ui.add_space(space::S4);
                            }
                            // 连接状态
                            let mut net_hint: Option<String> = None;
                            let (state, color) = match &self.phase {
                                ViewPhase::Connected { .. } if waiting => {
                                    (s.connecting.to_owned(), Signal::Idle)
                                }
                                ViewPhase::Connecting => (s.connecting.to_owned(), Signal::Idle),
                                ViewPhase::Reconnecting { .. } => {
                                    (self.phase.headline(s), Signal::Relay)
                                }
                                ViewPhase::Connected { route, .. } => {
                                    let route = counts.route.unwrap_or(*route);
                                    let base = relay::badge(route, counts.rtt, s);
                                    let calm = match route {
                                        Route::Direct => Signal::Direct,
                                        Route::Relay => Signal::Relay,
                                    };
                                    // 网络差时标签变色，并写上主要原因（例如“丢包 6%”）
                                    match self.net.shown() {
                                        (NetLevel::Good, _) | (_, None) => (base, calm),
                                        (level, Some(cause)) => {
                                            let (short, hint) = net_texts(cause, s);
                                            net_hint = Some(hint);
                                            let color = if level == NetLevel::Poor {
                                                Signal::Problem
                                            } else {
                                                Signal::Relay
                                            };
                                            (format!("{base} · {short}"), color)
                                        }
                                    }
                                }
                                // 工具条只放短状态；完整原因在悬停提示和画面中间
                                ViewPhase::Ended { status, .. } => (
                                    if status.error {
                                        s.view_state_failed.to_owned()
                                    } else {
                                        s.view_state_ended.to_owned()
                                    },
                                    if status.error {
                                        Signal::Problem
                                    } else {
                                        Signal::Idle
                                    },
                                ),
                            };
                            // 状态文字最宽 TOOLBAR_STATE_WIDTH；总宽放不下时先缩状态（设备名优先），全文在悬停提示里
                            let room = if vertical {
                                92.
                            } else {
                                toolbar_width(screen.width()) - ui.min_rect().width() - rest
                            };
                            let route = counts.route.or(self.phase.route());
                            // 超窄窗口只显示完整路径名，延迟和网络提示保留在悬停说明与路径面板。
                            let compact_state = if tiny && live && !waiting {
                                route.map(|r| relay::badge(r, None, s))
                            } else {
                                None
                            };
                            let shown = if vertical {
                                ui.add(
                                    egui::Label::new(text_color(
                                        icon::WIFI_HIGH,
                                        font::ICON,
                                        p.signal(color).text,
                                    ))
                                    .selectable(false),
                                )
                            } else {
                                pill_within(
                                    ui,
                                    &p,
                                    compact_state.as_deref().unwrap_or(&state),
                                    color,
                                    (room - PILL_PADDING).clamp(40.0, TOOLBAR_STATE_WIDTH),
                                )
                            };
                            let mut tip = if let Some(hint) = net_hint {
                                format!("{state}\n{hint}")
                            } else if let ViewPhase::Ended { status, .. } = &self.phase {
                                // 完整原因、办法和核心的原文悬停可见
                                ended_report(status, s)
                            } else {
                                state.clone()
                            };
                            // 徽标后面：建议（或换路径的进度）、本次中继流量、额度。工具条宽度有限，
                            // 放不下的不截断，挪进徽标的悬停提示
                            let now = Instant::now();
                            // 只建议能换过去的路径（设置是“不用中继”时不建议改用中继）
                            let setting = self.handle.relay_setting();
                            let can = route.and_then(|r| relay::switch_to(r, kind, setting));
                            let suggestion = if live {
                                Suggestion::of(&counts, kind, self.mover.moving(now).is_some())
                                    .filter(|g| Some(g.to()) == can)
                            } else {
                                None
                            };
                            let progress = self.mover.progress(now, s);
                            let chip = progress.or(suggestion.map(|g| g.chip(s)));
                            let used = if live {
                                relay::relay_used(&counts, s)
                            } else {
                                None
                            };
                            let quota =
                                (kind == ServerKind::Official).then_some(s.relay_preview_short);
                            let width = |ui: &egui::Ui, t: &str, size: f32| {
                                ui.painter()
                                    .layout_no_wrap(
                                        t.to_owned(),
                                        super::theme::font_id(size, Weight::Medium),
                                        p.ink,
                                    )
                                    .size()
                                    .x
                            };
                            let only = |full| Width {
                                full,
                                compact: None,
                            };
                            let mut items = Vec::new();
                            if let Some(t) = chip {
                                // 放不下时建议只留图标（换路径的进度只留转圈），文字在它自己的悬停提示里
                                let compact = if progress.is_some() {
                                    font::SMALL + space::S4
                                } else {
                                    width(ui, icon::ARROWS_LEFT_RIGHT, font::ICON) + CHIP_PADDING
                                };
                                items.push((
                                    Extra::Suggest,
                                    Width {
                                        full: width(ui, t, font::SMALL) + CHIP_PADDING,
                                        compact: Some(compact),
                                    },
                                ));
                            }
                            if let Some(t) = &used {
                                items.push((Extra::Used, only(width(ui, t, font::SMALL))));
                            }
                            if let Some(t) = quota {
                                items.push((Extra::Quota, only(width(ui, t, font::CAPTION))));
                            }
                            let room = toolbar_width(screen.width()) - ui.min_rect().width() - rest;
                            let (fits, hidden) =
                                relay::fit(if vertical { 0. } else { room }, &items, space::S12);
                            let shown_as = |extra| {
                                fits.iter().find(|&&(e, _)| e == extra).map(|&(_, how)| how)
                            };
                            for extra in hidden {
                                let line = match extra {
                                    Extra::Suggest => suggestion
                                        .map(|g| g.headline(s))
                                        .or(progress.map(str::to_owned)),
                                    Extra::Used => used.clone(),
                                    Extra::Quota => quota.map(str::to_owned),
                                };
                                if let Some(line) = line {
                                    tip = format!("{tip}\n{line}");
                                }
                            }
                            // 连着时点徽标：路径的详情、额度、本次中继流量，换到另一条路径
                            if tiny {
                                tip = format!("{name}\n{tip}");
                            }
                            let badge = if live {
                                shown
                                    .interact(egui::Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                            } else {
                                shown
                            };
                            let badge = badge.on_hover_text(tip);
                            let mut go = None;
                            if live {
                                if let Some(route) = route {
                                    let _ = egui::Popup::from_toggle_button_response(&badge)
                                        .frame(menus::frame(ctx, &p))
                                        .close_behavior(
                                            egui::PopupCloseBehavior::CloseOnClickOutside,
                                        )
                                        .gap(space::S6)
                                        .show(|ui| {
                                            go = self
                                                .path_panel(ui, &p, s, &counts, kind, route, None);
                                        });
                                }
                            }
                            if let Some(how) = shown_as(Extra::Suggest) {
                                ui.add_space(space::S6);
                                if let Some(t) = progress {
                                    let spin = ui
                                        .add(egui::Spinner::new().size(font::SMALL).color(p.muted));
                                    match how {
                                        Shown::Full => {
                                            ui.label(
                                                text(t, font::SMALL, Weight::Medium).color(p.muted),
                                            );
                                        }
                                        Shown::Compact => {
                                            let _ = spin.on_hover_text(t);
                                        }
                                    }
                                    ctx.request_repaint_after(Duration::from_secs(1));
                                } else if let (Some(g), Some(route)) = (suggestion, route) {
                                    let label = match how {
                                        Shown::Full => text(g.chip(s), font::SMALL, Weight::Medium),
                                        Shown::Compact => {
                                            RichText::new(icon::ARROWS_LEFT_RIGHT).size(font::ICON)
                                        }
                                    };
                                    let chip = egui::Button::new(label.color(p.accent.text))
                                        .fill(p.accent.soft)
                                        .stroke(egui::Stroke::NONE)
                                        .corner_radius(super::theme::radius::PANEL)
                                        .min_size(vec2(0.0, 24.0));
                                    let chip = ui.add(chip).on_hover_text(g.headline(s));
                                    let demo_open = matches!(
                                        self.demo,
                                        Some(RelayDemo::Suggest | RelayDemo::Back)
                                    );
                                    let _ = egui::Popup::from_toggle_button_response(&chip)
                                        .frame(menus::frame(ctx, &p))
                                        .open_memory(
                                            demo_open.then_some(egui::SetOpenCommand::Bool(true)),
                                        )
                                        .close_behavior(
                                            egui::PopupCloseBehavior::CloseOnClickOutside,
                                        )
                                        .gap(space::S6)
                                        .show(|ui| {
                                            go = self.path_panel(
                                                ui,
                                                &p,
                                                s,
                                                &counts,
                                                kind,
                                                route,
                                                Some(g),
                                            );
                                        });
                                }
                            }
                            if let (Some(_), Some(t)) = (shown_as(Extra::Used), &used) {
                                ui.add_space(space::S6);
                                ui.label(text(t, font::SMALL, Weight::Medium).color(p.relay.text));
                            }
                            if let (Some(_), Some(t)) = (shown_as(Extra::Quota), quota) {
                                ui.add_space(space::S6);
                                ui.label(text(t, font::CAPTION, Weight::Medium).color(p.muted))
                                    .on_hover_text(s.relay_hint);
                            }
                            if let Some(to) = go {
                                self.handle.switch_path(to);
                                self.mover.start(to, now);
                            }
                            let rest_from = ui.min_rect().max.x;
                            if stacked {
                                ui.end_row();
                                if tiny {
                                    ui.spacing_mut().item_spacing.x = 0.;
                                }
                            } else {
                                ui.separator();
                            }
                            // 快捷键菜单（按被控端系统选键）
                            let keys = toolbar_menu(ui, &p, icon::KEYBOARD, s.shortcuts, control);
                            if let Some(sc) = menus::shortcuts(&keys, &p, s, self.peer_os) {
                                for event in sc.events(self.peer_os) {
                                    let _ = self.handle.send(event);
                                }
                            }
                            // 电源：重启、关闭对方电脑（对方版本支持才能点；只在连着时）
                            let power_ok = caps.is_some_and(|c| c.has(Caps::POWER));
                            let idle = self.power.can_ask();
                            let tip = if live && !power_ok {
                                s.power_unsupported
                            } else {
                                s.power_menu
                            };
                            let power =
                                toolbar_menu(ui, &p, icon::POWER, tip, control && power_ok && idle);
                            if let Some(action) = menus::power(&power, &p, s) {
                                self.power.ask(action);
                            }
                            if !tiny {
                                ui.separator();
                            }
                            // 竖条给结束会话留出空间，线路、声音和全屏可从更多直接切换。
                            if !vertical || screen.width() < 540. {
                                // 声音：默认关
                                let sound = self.handle.sound() && !restricted;
                                let (glyph, tip) = if sound {
                                    (icon::SPEAKER_HIGH, s.mute_sound)
                                } else {
                                    (icon::SPEAKER_SLASH, s.sound)
                                };
                                let b =
                                    toolbar_toggle(ui, &p, glyph, tip, sound, live && !restricted);
                                if b.clicked() {
                                    self.handle.set_sound(!sound);
                                }
                                let glyph = if self.fullscreen {
                                    icon::CORNERS_IN
                                } else {
                                    icon::CORNERS_OUT
                                };
                                if toolbar_toggle(
                                    ui,
                                    &p,
                                    glyph,
                                    if self.fullscreen {
                                        s.exit_fullscreen
                                    } else {
                                        s.fullscreen
                                    },
                                    self.fullscreen,
                                    true,
                                )
                                .clicked()
                                {
                                    self.fullscreen = !self.fullscreen;
                                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                                        self.fullscreen,
                                    ));
                                }
                            }
                            // 原始大小和统计属于低频操作，收进更多菜单，为窄窗口留出空间。
                            let more =
                                toolbar_toggle(ui, &p, icon::DOTS_THREE, s.more_menu, false, true);
                            if more.clicked() {
                                self.assistant_options = true;
                            }
                            if !tiny {
                                ui.separator();
                            }
                            // 文件管理（对方支持时可点）
                            let files_ok = control && caps.is_some();
                            if toolbar_toggle(
                                ui,
                                &p,
                                icon::FOLDER_OPEN,
                                s.fm_toolbar_files,
                                false,
                                files_ok,
                            )
                            .clicked()
                            {
                                self.keep_files = true;
                                outcome.open_files = true;
                            }
                            // 终端（走同一条连接；对方没打开终端权限时，终端窗口里说原因和办法）
                            if toolbar_toggle(
                                ui,
                                &p,
                                icon::TERMINAL_WINDOW,
                                s.row_terminal,
                                false,
                                files_ok,
                            )
                            .clicked()
                            {
                                outcome.open_terminal = true;
                            }
                            if !tiny {
                                ui.separator();
                            }
                            if !vertical
                                && disconnect_button(
                                    ui,
                                    &p,
                                    s,
                                    self.phase.is_ended(),
                                    compact || (!stacked && screen.width() < 930.),
                                )
                            {
                                if self.phase.is_ended() {
                                    request_disconnect = true;
                                } else {
                                    self.confirm_stop = true;
                                }
                            }
                            if !vertical
                                && icon_button(
                                    ui,
                                    &p,
                                    icon::CARET_UP,
                                    s.collapse,
                                    ControlSize::Small,
                                )
                                .clicked()
                            {
                                self.assistant = false;
                                self.assistant_collapsed = Some(Instant::now());
                            }
                            if !vertical && screen.width() >= STACKED_TOOLBAR {
                                self.toolbar_rest = ui.min_rect().max.x - rest_from;
                            }
                        });
                    });
                if vertical {
                    ui.vertical_centered(|ui| {
                        if disconnect_button(ui, &p, s, self.phase.is_ended(), true) {
                            if self.phase.is_ended() {
                                request_disconnect = true;
                            } else {
                                self.confirm_stop = true;
                            }
                        }
                    });
                }
            });
            // 剪贴板提示：工具条下方显示 6 秒
            if let Some((text, at)) = &self.clip_toast {
                if at.elapsed() < Duration::from_secs(6) {
                    ui.add_space(space::S6);
                    Frame::new()
                        .fill(p.relay.soft)
                        .stroke(egui::Stroke::new(1.0_f32, p.relay.solid))
                        .corner_radius(super::theme::radius::CONTROL)
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.label(RichText::new(text).color(p.relay.text));
                        });
                    ctx.request_repaint_after(Duration::from_millis(500));
                } else {
                    self.clip_toast = None;
                }
            }
            // 换路径没换成：说原因，会话留在原来的路径上（原文悬停可见）
            if let Some((line, why)) = self.mover.failure(Instant::now(), s) {
                ui.add_space(space::S6);
                Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0_f32, p.problem.solid))
                    .corner_radius(super::theme::radius::PANEL)
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(line).color(p.ink)).wrap())
                            .on_hover_text(why);
                    });
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        });

        self.power_ui(ctx, s, &p);
        self.relay_dialog(ctx, s, &mut outcome);

        let mut do_retry = false;
        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(if waiting { p.bg } else { Color32::BLACK }))
            .show(ctx, |ui| {
                let avail = ui.max_rect();
                // 告诉被控端显示区域多大（像素），它按这个大小编码；原始大小时不限
                let want = if self.original {
                    (0, 0)
                } else {
                    super::viewsize::pixels(avail.width(), avail.height(), ctx.pixels_per_point())
                };
                if let Some(size) = self.sizer.update(Instant::now(), want) {
                    self.handle.set_view(size);
                }
                if self.sizer.is_pending() {
                    ctx.request_repaint_after(super::viewsize::SETTLE);
                }
                let painter = ui.painter().clone();
                let mut retry = false;
                if self.showing_yuv {
                    let rect = fit(avail, self.size, ctx.pixels_per_point(), self.original);
                    self.yuv.paint(&painter, rect);
                    picture = Some(rect);
                } else if let Some(texture) = &self.texture {
                    let rect = fit(avail, self.size, ctx.pixels_per_point(), self.original);
                    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    painter.image(texture.id(), rect, uv, Color32::WHITE);
                    picture = Some(rect);
                } else {
                    match &self.phase {
                        ViewPhase::Ended { status, .. } => {
                            // 结束了：完整原因（一句原因、一句办法）放在画面中间，下面两个按钮
                            let report = ended_report(status, s);
                            let details = status.details().to_owned();
                            let (text, fix) = (status.text.clone(), status.fix(s));
                            let can_retry = self.reconnect.is_some();
                            let work = status_rect(avail);
                            let width = ENDED_WIDTH.min(work.width() - space::S36);
                            let height = work.height().min(214.);
                            let area = Rect::from_center_size(work.center(), vec2(width, height));
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(area)
                                    .layout(egui::Layout::top_down(egui::Align::Center)),
                                |ui| {
                                    if height >= 180. {
                                        ui.label(text_color(
                                            icon::WARNING,
                                            font::ICON_HERO,
                                            p.problem.text,
                                        ));
                                    }
                                    ui.spacing_mut().scroll = super::theme::menu_scroll();
                                    let room =
                                        (ui.available_height() - space::S48 - space::S12).max(48.);
                                    egui::ScrollArea::vertical()
                                        .auto_shrink([false, true])
                                        .max_height(room)
                                        .show(ui, |ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    super::theme::text(
                                                        &text,
                                                        font::SUBTITLE,
                                                        Weight::Semibold,
                                                    )
                                                    .color(p.ink),
                                                )
                                                .wrap(),
                                            );
                                            if let Some(fix) = fix {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(fix)
                                                            .size(font::BODY)
                                                            .color(p.muted),
                                                    )
                                                    .wrap(),
                                                );
                                            }
                                        });
                                    ui.add_space(space::S4);
                                    ui.horizontal(|ui| {
                                        let control = ControlSize::Medium;
                                        let extent = |label: &str, weight| {
                                            ui.painter()
                                                .layout_no_wrap(
                                                    label.into(),
                                                    super::theme::font_id(control.font(), weight),
                                                    p.ink,
                                                )
                                                .size()
                                                .x
                                                + 2. * control.padding()
                                        };
                                        let used = extent(s.copy_details, Weight::Regular)
                                            + if can_retry {
                                                extent(s.retry, Weight::Semibold)
                                                    + ui.spacing().item_spacing.x
                                            } else {
                                                0.
                                            };
                                        ui.add_space(((area.width() - used) / 2.).max(0.));
                                        if can_retry
                                            && primary_button(ui, &p, s.retry, control, true)
                                                .clicked()
                                        {
                                            retry = true;
                                        }
                                        if secondary_button(ui, &p, s.copy_details, control, true)
                                            .on_hover_text(&report)
                                            .clicked()
                                        {
                                            let copied = if details.is_empty() {
                                                report.clone()
                                            } else {
                                                format!("{text}\n{details}")
                                            };
                                            ctx.copy_text(copied);
                                            self.clip_toast =
                                                Some((s.copied.to_owned(), Instant::now()));
                                        }
                                    });
                                },
                            );
                        }
                        ViewPhase::Reconnecting { .. }
                        | ViewPhase::Connecting
                        | ViewPhase::Connected { .. } => {
                            let message = if matches!(self.phase, ViewPhase::Reconnecting { .. }) {
                                self.phase.headline(s)
                            } else {
                                s.connecting.to_owned()
                            };
                            let area = status_rect(avail);
                            let title = super::theme::middle_ellipsis(
                                ui,
                                &self.device_name(),
                                area.width() - space::S44,
                                super::theme::font_id(font::HEADING, Weight::Semibold),
                            );
                            let at = area.center();
                            let high = area.height() >= 160.;
                            if high {
                                painter.text(
                                    at - vec2(0., 44.),
                                    Align2::CENTER_CENTER,
                                    icon::MONITOR,
                                    FontId::proportional(font::ICON_HERO),
                                    p.accent.text,
                                );
                            }
                            painter.text(
                                at - vec2(0., if high { 0. } else { 24. }),
                                Align2::CENTER_CENTER,
                                title,
                                super::theme::font_id(font::HEADING, Weight::Semibold),
                                p.ink,
                            );
                            status_line(
                                &painter,
                                area,
                                &message,
                                p.muted,
                                None,
                                if high { 32. } else { 12. },
                            );
                        }
                    }
                }

                // 重连时保留最后一帧，用有底色的说明保证任何远端背景上的可读性。
                if matches!(self.phase, ViewPhase::Reconnecting { .. }) && !waiting {
                    status_line(
                        &painter,
                        status_rect(avail),
                        &self.phase.headline(s),
                        p.relay.text,
                        Some(p.relay.soft),
                        0.,
                    );
                }
                if retry {
                    do_retry = true;
                }
            });
        if do_retry {
            self.retry();
        }

        // 服务器通知（免费额度用完）：弹框，附升级会员的入口。
        if let ViewPhase::Ended {
            notice: Some(_),
            status,
            ..
        } = &self.phase
        {
            // 原因和办法按界面语言说；服务器的原文（带要等几分钟）放在下面一行
            let text = format!(
                "{}\n{}\n{}",
                status.text,
                status.fix(s).unwrap_or_default(),
                status.details()
            );
            egui::Window::new(s.busy_title)
                .frame(Frame::window(&ctx.style()).inner_margin(egui::Margin::symmetric(18, 14)))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.label(text);
                    ui.add_space(space::S8);
                    if ui.button(RichText::new(s.upgrade).strong()).clicked() {
                        self.show_upgrade = true;
                    }
                    if self.show_upgrade {
                        ui.label(s.upgrade_hint);
                    }
                });
        }

        // 详情面板：两端的网络、画面、编解码（工具条“详情”按钮或 F12 打开）
        if self.overlay {
            let route = route_name(counts.route.or(self.phase.route()), s);
            let path = match self.phase.detail() {
                "" => route.to_owned(),
                detail => format!("{route} · {detail}"),
            };
            let fps = u32::try_from(self.fps.fps(now)).unwrap_or(u32::MAX);
            let mut rows = detail_rows(self.quality.as_ref(), &self.net, fps, s);
            if let (Some(rows), Some((enabled, ack, state))) =
                (&mut rows, self.handle.trial_status())
            {
                use peerdesk_media::DirectState;
                let value = if enabled {
                    let display = match state {
                        DirectState::Trying => Some(s.trial_trying),
                        DirectState::Active => Some(s.trial_active),
                        DirectState::Fallback => Some(s.trial_fallback),
                        DirectState::Off | DirectState::Unsupported => None,
                    };
                    let host = if ack {
                        s.trial_host
                    } else {
                        s.trial_unconfirmed
                    };
                    display.map_or_else(|| format!("B · {host}"), |d| format!("B · {host} · {d}"))
                } else if ack {
                    s.trial_off.to_owned()
                } else {
                    format!("{} · {}", s.trial_off, s.trial_unconfirmed)
                };
                rows.local.push((s.low_latency_test, value));
            }
            self.overlay = details::show(
                ctx,
                self.id,
                s,
                &p,
                &path,
                rows.as_ref(),
                assistant_area.response.rect,
            );
        }
        if let Some(window) = &mut self.paste_window {
            if !window.show(ctx, s, &self.peer_name) {
                self.paste_window = None;
            }
        }
        // 恢复控制的点击本身、同一帧的触摸和粘贴仍留在本机。
        if self.closing || self.confirm_stop || request_disconnect {
            // A remote key can still be held down when the close prompt opens.
            if let Some(event) = self.input.release_all() {
                let _ = self.handle.send(event);
            }
            control = false;
        }
        control &= matches!(self.phase, ViewPhase::Connected { .. });
        self.forward_input(ctx, picture, control);
        let window_close = ctx.input(|i| i.viewport().close_requested());
        if request_disconnect || window_close {
            if super::paste::ask_on_close(self.busy_transfers) {
                // 这台设备上还有文件在传：先问继续在后台传，还是结束
                if window_close {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                self.closing = true;
            } else {
                self.stop();
                outcome.open = false;
            }
        }
        if self.closing && !super::paste::ask_on_close(self.busy_transfers) {
            self.closing = false;
        }
        if self.closing {
            let p = Palette::of(ctx);
            match super::paste_window::close_dialog(ctx, &p, s, self.busy_transfers) {
                Some(super::paste::CloseChoice::Keep) => {
                    self.stop();
                    outcome.open = false;
                }
                Some(super::paste::CloseChoice::Stop) => {
                    outcome.stop_transfers = true;
                    self.stop();
                    outcome.open = false;
                }
                Some(super::paste::CloseChoice::Back) => self.closing = false,
                None => {}
            }
        }
        outcome
    }

    /// 徽标、建议点开的弹层：路径（或建议）、额度、本次中继流量，下面是换到另一条路径的按钮和说明。
    /// 点了按钮返回要换到的路径。
    #[allow(clippy::too_many_arguments)]
    fn path_panel(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        s: &'static Strings,
        counts: &Counts,
        kind: ServerKind,
        route: Route,
        suggestion: Option<Suggestion>,
    ) -> Option<Route> {
        ui.set_width(PATH_PANEL_WIDTH.min((ui.ctx().screen_rect().width() - 44.).max(160.)));
        ui.spacing_mut().item_spacing.y = space::S4;
        match suggestion {
            Some(g) => {
                ui.add(egui::Label::new(text(g.headline(s), font::BODY, Weight::Semibold)).wrap());
            }
            None => {
                menus::heading(
                    ui,
                    p,
                    icon::WIFI_HIGH,
                    &relay::badge(route, counts.rtt, s),
                    "",
                );
                if !self.phase.detail().is_empty() && self.demo.is_none() {
                    let _ = muted(ui, p, self.phase.detail());
                }
            }
        }
        if let Some(q) = kind.quota(s) {
            let _ = muted(ui, p, q);
        }
        if let Some(u) = relay::relay_used(counts, s) {
            let _ = muted(ui, p, &u);
        }
        let to = relay::switch_to(route, kind, self.handle.relay_setting())?;
        let enabled = self.mover.moving(Instant::now()).is_none();
        ui.add_space(space::S4);
        ui.add(
            egui::Label::new(
                text(
                    relay::switch_note(to, kind, s),
                    font::CAPTION,
                    Weight::Regular,
                )
                .color(p.muted),
            )
            .wrap(),
        );
        let label = relay::switch_label(to, s);
        let button = if suggestion.is_some() {
            primary_button(ui, p, label, ControlSize::Small, enabled)
        } else {
            secondary_button(ui, p, label, ControlSize::Small, enabled)
        };
        if button.clicked() {
            ui.close();
            return Some(to);
        }
        None
    }

    /// 打不通时的弹框（设置是“每次询问”时）：原因、改用中继会怎样、额度，勾选“以后自动用中继”；
    /// “使用中继连接”（主）/“取消”，Esc 等于取消，60 秒没人点按取消处理（倒计时写在弹框里）。
    fn relay_dialog(&mut self, ctx: &egui::Context, s: &'static Strings, outcome: &mut Outcome) {
        let asked = match self.demo.and_then(RelayDemo::asked) {
            Some(asked) => Some(asked),
            None => self.handle.relay_question(),
        };
        let Some(asked) = asked else {
            return;
        };
        let p = Palette::of(ctx);
        let d = relay::dialog(&asked, &self.device_name(), self.server_kind(), s);
        let mut answer = None;
        // Keep both decisions and the timeout outside the scrollable explanation.
        // The remote viewer can be as small as 320 × 240 logical pixels.
        let screen = ctx.screen_rect();
        let compact = screen.width() < RELAY_DIALOG_WIDTH + 64.;
        let padding: i8 = if compact { 12 } else { 20 };
        let room = screen.size() - egui::Vec2::splat(2. * (f32::from(padding) + space::S10));
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(super::theme::size::LINE, p.line))
            .corner_radius(super::theme::radius::PANEL)
            .inner_margin(egui::Margin::same(padding));
        let _ = egui::Modal::new(egui::Id::new(("relay-ask", self.id)))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(RELAY_DIALOG_WIDTH.min(room.x.max(0.)));
                ui.spacing_mut().item_spacing.y = space::S6;
                let footer = if compact { 80. } else { 56. };
                ui.spacing_mut().scroll = super::theme::menu_scroll();
                egui::ScrollArea::vertical()
                    .id_salt(("relay-explanation", self.id))
                    .max_height((room.y - footer).max(48.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(text(&d.title, font::SUBTITLE, Weight::Semibold))
                                .wrap(),
                        );
                        ui.add_space(space::S4);
                        ui.add(
                            egui::Label::new(
                                text(d.reason, font::BODY, Weight::Regular).color(p.muted),
                            )
                            .wrap(),
                        )
                        .on_hover_text(&d.details);
                        ui.add(
                            egui::Label::new(text(&d.relay, font::BODY, Weight::Regular)).wrap(),
                        );
                        if let Some(quota) = d.quota {
                            ui.label(text(quota, font::SMALL, Weight::Medium).color(p.accent.text));
                        }
                        ui.add_space(space::S4);
                        super::theme::checkbox(
                            ui,
                            &p,
                            &mut self.relay_remember,
                            s.relay_remember,
                            true,
                        );
                    });
                ui.add_space(space::S4);
                let countdown = text(&d.countdown, font::CAPTION, Weight::Regular).color(p.muted);
                if compact {
                    ui.label(countdown.clone());
                }
                ui.horizontal(|ui| {
                    if !compact {
                        ui.label(countdown);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, &p, s.relay_use, ControlSize::Medium, true).clicked()
                        {
                            answer = Some(RelayAnswer::Use);
                        }
                        if secondary_button(ui, &p, s.cancel, ControlSize::Medium, true).clicked() {
                            answer = Some(RelayAnswer::Decline);
                        }
                    });
                });
            });
        // Esc 等于取消
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            answer = Some(RelayAnswer::Decline);
        }
        // 倒计时每秒变一次
        ctx.request_repaint_after(Duration::from_millis(500));
        let Some(answer) = answer else {
            return;
        };
        if self.demo.is_some() {
            self.demo = None;
        } else {
            let _ = self.handle.answer_relay(answer);
        }
        let remember = std::mem::take(&mut self.relay_remember);
        outcome.relay_auto |= answer == RelayAnswer::Use && remember;
    }

    fn forward_input(&mut self, ctx: &egui::Context, picture: Option<Rect>, control: bool) {
        let (mut events, modifiers, pointer) =
            ctx.input(|i| (i.events.clone(), i.modifiers, i.pointer.latest_pos()));
        // 指针在助手、菜单、详情窗口上时，移动、按下和滚轮是给它们的，不能再发给远程
        // （否则点助手的按钮，助手下面的远程画面也被点了）。抬起照常发，远程不会卡在按下状态。
        let over_ui = |pos: Pos2| {
            ctx.layer_id_at(pos)
                .is_some_and(|layer| layer.order != egui::Order::Background)
        };
        let wheel_blocked = pointer.is_some_and(over_ui);
        events.retain(|event| {
            let blocked = matches!(event, egui::Event::PointerMoved(pos) if over_ui(*pos))
                || matches!(event, egui::Event::PointerButton { pos, pressed: true, .. } if over_ui(*pos))
                || (wheel_blocked && matches!(event, egui::Event::MouseWheel { .. }));
            !blocked
        });
        // 工具栏的按钮不留键盘焦点，否则空格、回车会同时按下按钮。
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let translated = self.input.for_view(&events, modifiers, picture, control);
        for _ in 0..translated.overlay_toggles {
            self.overlay = !self.overlay;
        }
        if control {
            // 跨系统时 Ctrl 和 Command 对调（Windows 上 Ctrl+C 就是 Mac 上的复制）
            let local = PeerOs::current();
            for event in translated.events {
                let event = super::input::swap_ctrl_and_command(event, local, self.peer_os);
                let _ = self.handle.send(event);
            }
            // 不打开本机输入法：按键原样发给远程，由远程自己的输入法处理（和 ToDesk、Parsec 一样）。
            // 以前打开本机输入法在本机组字再发文字，结果在远程画面上打字会弹出本机的候选窗。
        }
    }
}

/// 悬浮工具条的最大宽度（居中的紧凑条）。
const TOOLBAR_MAX_WIDTH: f32 = 1160.0;
const STACKED_TOOLBAR: f32 = 860.;
const NAMED_TOOLBAR: f32 = 1080.;
const TINY_TOOLBAR: f32 = 400.;
/// 工具条上设备名、状态文字最宽多少，超出截断（全文在悬停提示里）。
const TOOLBAR_NAME_WIDTH: f32 = 140.0;

// 不动已解码画面与输入映射；等待和错误提示避开默认助手高度。
fn status_rect(screen: Rect) -> Rect {
    let top = if screen.width() < STACKED_TOOLBAR {
        104.
    } else {
        64.
    };
    screen.with_min_y((screen.top() + top).min(screen.bottom()))
}

fn status_line(
    painter: &egui::Painter,
    area: Rect,
    message: &str,
    color: Color32,
    fill: Option<Color32>,
    offset: f32,
) {
    let mut job = egui::text::LayoutJob::simple(
        message.to_owned(),
        super::theme::font_id(font::BODY, Weight::Medium),
        color,
        (area.width() - space::S48).max(100.),
    );
    job.halign = egui::Align::Center;
    let line = painter.layout_job(job);
    let rect = Rect::from_center_size(area.center() + vec2(0., offset), line.size());
    if let Some(bg) = fill {
        painter.rect_filled(
            rect.expand2(vec2(space::S12, space::S10)),
            super::theme::radius::CONTROL,
            bg,
        );
    }
    painter.galley(rect.center_top(), line, color);
}

fn toolbar_width(screen_width: f32) -> f32 {
    let max = if screen_width < STACKED_TOOLBAR {
        440.
    } else {
        TOOLBAR_MAX_WIDTH - 22.
    };
    max.min((screen_width - 2. * space::S12).max(180.))
}

fn toolbar_name_width(screen_width: f32) -> f32 {
    if screen_width < TINY_TOOLBAR {
        return (screen_width - 260.).clamp(48., TOOLBAR_NAME_WIDTH);
    }
    if screen_width < 480. {
        return (screen_width - 340.).clamp(56., TOOLBAR_NAME_WIDTH);
    }
    if screen_width < STACKED_TOOLBAR {
        return TOOLBAR_NAME_WIDTH;
    }
    // 单行时给整组操作预留空间，包括工具名称。长设备名先折叠，保证最右侧始终可点。
    let reserved = if screen_width >= NAMED_TOOLBAR {
        992.
    } else {
        824.
    };
    (screen_width - reserved).clamp(72., TOOLBAR_NAME_WIDTH)
}
const TOOLBAR_STATE_WIDTH: f32 = 130.0;
/// 状态标签后面那些控件（菜单、图标按钮、断开、收起、分隔线）占的宽度，用来算状态还能占多少。
/// 这是第一帧的估计值，之后用上一帧量到的（见 `toolbar_rest`）。
const TOOLBAR_REST_WIDTH: f32 = 430.0;
/// 状态标签文字两边的圆点和内边距。
const PILL_PADDING: f32 = 40.0;
/// 工具条上建议按钮文字两边的内边距。
const CHIP_PADDING: f32 = 16.0;
/// 徽标、建议点开的弹层的宽度。
const PATH_PANEL_WIDTH: f32 = 360.0;
/// 打不通时的弹框的内容宽度。
const RELAY_DIALOG_WIDTH: f32 = 440.0;
/// 画面中间“出错了”那块的最大宽度。
const ENDED_WIDTH: f32 = 560.0;

/// 结束时的完整说明：原因、办法、核心的原文（悬停提示和“复制详情”用）。
fn ended_report(status: &super::state::Status, s: &Strings) -> String {
    let mut lines = vec![status.text.clone()];
    lines.extend(status.fix(s).map(str::to_owned));
    if !status.details().is_empty() {
        lines.push(status.details().to_owned());
    }
    lines.join("\n")
}

fn text_color(glyph: &str, size: f32, color: Color32) -> RichText {
    RichText::new(glyph).size(size).color(color)
}

fn disconnect_button(
    ui: &mut egui::Ui,
    p: &Palette,
    s: &Strings,
    ended: bool,
    compact: bool,
) -> bool {
    let (label, glyph) = if ended {
        (s.close, icon::X_CIRCLE)
    } else {
        (s.disconnect, icon::PHONE_DISCONNECT)
    };
    let stop = if compact {
        ui.spacing_mut().button_padding.x = space::S4;
        let button = egui::Button::new(text_color(glyph, font::ICON, p.problem.text))
            .fill(p.surface)
            .corner_radius(super::theme::radius::CONTROL)
            .min_size(egui::Vec2::splat(ControlSize::Small.height()));
        let stop = ui.add(button);
        stop.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
        stop.on_hover_text(label)
    } else {
        ui.add(
            egui::Button::new(RichText::new(format!("{glyph}  {label}")).color(p.problem.text))
                .min_size(vec2(0., ControlSize::Small.height()))
                .frame_when_inactive(false),
        )
    };
    stop.clicked()
}

/// 常驻文字和选中标记，触屏不需要悬停就能找到开关。
fn view_only_button(ui: &mut egui::Ui, p: &Palette, s: &Strings, watching: bool) -> egui::Response {
    let (glyph, fill, ink, tip) = if watching {
        (icon::CHECK, p.accent.solid, p.on_accent, s.view_only_resume)
    } else {
        (icon::EYE, p.row_hover, p.muted, s.view_only_hint)
    };
    let button = egui::Button::new(
        text(
            format!("{glyph}  {}", s.view_only),
            font::SMALL,
            Weight::Semibold,
        )
        .color(ink),
    )
    .min_size(vec2(0.0, ControlSize::Small.height()))
    .fill(fill)
    .stroke(egui::Stroke::NONE)
    .corner_radius(super::theme::radius::CONTROL);
    let response = ui.add(button);
    let hover = super::theme::transition(ui, response.id.with("watch-hover"), response.hovered());
    ui.painter().rect_filled(
        response.rect,
        super::theme::radius::CONTROL,
        ink.gamma_multiply(hover * 0.08),
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            super::theme::radius::CONTROL,
            egui::Stroke::new(2.0_f32, p.ring),
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_text(tip)
}

/// 点开是菜单的图标按钮：尺寸、样式和别的图标按钮一样，右下角多一个小下拉角标。
fn toolbar_menu(
    ui: &mut egui::Ui,
    p: &Palette,
    glyph: &str,
    tip: &str,
    enabled: bool,
) -> egui::Response {
    let response = toolbar_toggle(ui, p, glyph, tip, false, enabled);
    let color = if enabled { p.muted } else { p.disabled };
    ui.painter().text(
        response.rect.right_bottom() - vec2(6.0, 6.0),
        Align2::CENTER_CENTER,
        icon::CARET_DOWN,
        FontId::proportional(8.0),
        color,
    );
    response
}

fn toolbar_toggle(
    ui: &mut egui::Ui,
    p: &Palette,
    glyph: &str,
    tip: &str,
    on: bool,
    enabled: bool,
) -> egui::Response {
    let width = ui.ctx().screen_rect().width();
    let named = ui.layout().main_dir() == egui::Direction::LeftToRight
        && width >= NAMED_TOOLBAR
        && matches!(glyph, icon::FOLDER_OPEN | icon::TERMINAL_WINDOW);
    let title = named.then(|| {
        ui.painter().layout_no_wrap(
            tip.into(),
            super::theme::font_id(font::SMALL, Weight::Medium),
            p.ink,
        )
    });
    let w = if let Some(title) = &title {
        42. + title.size().x
    } else if width < TINY_TOOLBAR {
        space::S28
    } else if width >= STACKED_TOOLBAR {
        space::S36
    } else {
        ControlSize::Small.height()
    };
    let (rect, response) = ui
        .add_enabled_ui(enabled, |ui| {
            ui.allocate_exact_size(vec2(w, ControlSize::Small.height()), egui::Sense::click())
        })
        .inner;
    let selected =
        on || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    let active = enabled && (response.hovered() || response.has_focus());
    let b = super::theme::transition(ui, response.id.with("tool-over"), active || selected);
    let resting = if named { p.row_hover } else { p.surface };
    let fill = super::theme::lerp(resting, if selected { p.accent.soft } else { p.hover }, b);
    ui.painter()
        .rect_filled(rect, super::theme::radius::CONTROL, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            8.,
            egui::Stroke::new(1.5_f32, p.accent.solid),
            egui::StrokeKind::Inside,
        );
    }
    let color = if !enabled {
        p.disabled
    } else if selected || active {
        p.accent.text
    } else {
        p.ink
    };
    if let Some(title) = title {
        let at = rect.left_center() + vec2(32., -title.size().y / 2.);
        ui.painter()
            .galley_with_override_text_color(at, title, color);
    }
    ui.painter().text(
        if named {
            rect.left_center() + vec2(16., 0.)
        } else {
            rect.center()
        },
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(if width >= STACKED_TOOLBAR {
            space::S20
        } else {
            font::ICON
        }),
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tip));
    if enabled {
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip)
    } else {
        response.on_disabled_hover_text(tip)
    }
}

#[cfg(test)]
mod toolbar_layout_tests {
    use super::{toolbar_name_width, toolbar_width, TOOLBAR_MAX_WIDTH};

    #[test]
    fn assistant_toolbar_reserves_screen_gutters_and_shrinks_the_name_first() {
        assert!(toolbar_width(320.0) <= 320.0 - 2.0 * super::space::S12);
        assert!(toolbar_width(1200.0) <= TOOLBAR_MAX_WIDTH - 22.0);
        assert_eq!(toolbar_name_width(320.0), 60.0);
        assert_eq!(toolbar_name_width(1200.0), super::TOOLBAR_NAME_WIDTH);
    }
}

#[cfg(test)]
mod control_flow_tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};

    struct Screen {
        ctx: egui::Context,
        caps: Option<Caps>,
        last: Option<Outcome>,
        viewer: Viewer,
        size: egui::Vec2,
        s: &'static Strings,
    }
    impl Screen {
        fn new(s: &'static Strings, width: f32, height: f32) -> Self {
            let ctx = egui::Context::default();
            let _ = crate::gui::theme::install(&ctx);
            let mut viewer = Viewer::with_purpose(
                1,
                "Studio Desktop".into(),
                ViewHandle::offline_ui(),
                Purpose::PICTURE,
            );
            viewer.demo = Some(RelayDemo::Direct);
            Self {
                ctx,
                caps: None,
                last: None,
                viewer,
                size: vec2(width, height),
                s,
            }
        }
        fn draw(&mut self, events: Vec<egui::Event>) -> (egui::FullOutput, bool) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            };
            let mut remember = false;
            let output = self.ctx.run(input, |ctx| {
                let outcome = self.viewer.pump(self.s);
                let outcome = self.viewer.render(ctx, self.s, outcome, self.caps);
                remember |= outcome.relay_auto;
                self.last = Some(outcome);
            });
            (output, remember)
        }
        fn position(&mut self, text: &str) -> Pos2 {
            self.draw(vec![]);
            self.draw(vec![]);
            let (out, _) = self.draw(vec![]);
            let screen = Rect::from_min_size(Pos2::ZERO, self.size);
            out.shapes
                .iter()
                .rev()
                .find_map(|item| {
                    let egui::Shape::Text(t) = &item.shape else {
                        return None;
                    };
                    let area = t.visual_bounding_rect();
                    let visible = item.clip_rect.intersect(screen);
                    (t.galley.text().contains(text) && visible.contains_rect(area))
                        .then_some(area.center())
                })
                .unwrap_or_else(|| panic!("cannot click fully visible {text:?} in {:?}", self.size))
        }
        fn click(&mut self, text: &str) -> bool {
            let pos = self.position(text);
            let pointer = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.draw(vec![
                egui::Event::PointerMoved(pos),
                pointer(true),
                pointer(false),
            ])
            .1
        }
    }

    impl Screen {
        fn connected(s: &'static Strings, os: PeerOs) -> Self {
            let screen = Self::waiting_for_picture(s, os);
            screen.viewer.handle.offline_picture();
            screen
        }
        fn waiting_for_picture(s: &'static Strings, os: PeerOs) -> Self {
            let mut screen = Self::new(s, 1080., 620.);
            screen.caps = Some(Caps::POWER);
            screen.viewer.peer_os = os;
            screen.viewer.phase = ViewPhase::Connected {
                remote: ([127, 0, 0, 1], 1).into(),
                route: Route::Direct,
                peer: String::new(),
                detail: String::new(),
            };
            screen
        }
        fn labels(&mut self) -> Vec<String> {
            self.draw(vec![]);
            self.draw(vec![]);
            self.draw(vec![])
                .0
                .shapes
                .into_iter()
                .filter_map(|item| {
                    let egui::Shape::Text(t) = item.shape else {
                        return None;
                    };
                    let visible = item
                        .clip_rect
                        .intersect(Rect::from_min_size(Pos2::ZERO, self.size));
                    visible
                        .contains_rect(t.visual_bounding_rect())
                        .then(|| t.galley.text().to_owned())
                })
                .collect()
        }
    }

    #[test]
    fn assistant_display_options_stay_open_and_show_the_current_choice() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::DOTS_THREE);
            assert!(screen.labels().iter().any(|v| v == "1:1"));
            assert!(!egui::Popup::is_any_open(&screen.ctx));
            screen.click(s.original_size);
            assert!(screen.viewer.original);
            assert!(screen.labels().iter().any(|v| v == icon::CHECK));
            screen.click(s.details);
            assert!(screen.viewer.overlay);
            assert!(!egui::Popup::is_any_open(&screen.ctx));
            screen.click(icon::DOTS_THREE);
            screen.click(s.original_size);
            assert!(!screen.viewer.original);
        }
    }

    #[test]
    fn display_options_keep_a_single_return_target_across_a_resize() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::DOTS_THREE);
            for (w, h) in [(1440., 900.), (320., 240.), (700., 520.)] {
                screen.size = vec2(w, h);
                for label in [s.d_picture, s.original_size, s.details, icon::CARET_LEFT] {
                    screen.position(label);
                }
            }
            screen.click(icon::CARET_LEFT);
            assert!(!screen.viewer.assistant_options);
            screen.click(icon::FOLDER_OPEN);
            assert!(screen.last.as_ref().is_some_and(|o| o.open_files));
        }
    }

    #[test]
    fn assistant_shortcuts_identify_the_target_and_dismiss_after_sending() {
        for s in [&ZH, &EN] {
            for os in [PeerOs::Windows, PeerOs::Mac, PeerOs::Linux] {
                let mut screen = Screen::connected(s, os);
                screen.click(icon::KEYBOARD);
                let labels = screen.labels();
                assert!(labels.iter().any(|v| v == s.shortcuts), "{labels:?}");
                assert!(labels.iter().any(|v| v == os_label(os, s)));
                for sc in Shortcut::available(os) {
                    assert!(labels.iter().any(|v| v == sc.label_on(os, s)), "{labels:?}");
                }
                for sc in Shortcut::available(os) {
                    let name = sc.label_on(os, s);
                    screen.click(name);
                    assert!(!screen.labels().iter().any(|v| v == name));
                    screen.click(icon::KEYBOARD);
                }
            }
        }
    }

    #[test]
    fn assistant_buttons_route_only_the_intended_actions() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            let sound = screen.viewer.handle.offline_sound();
            screen.click(icon::SPEAKER_SLASH);
            assert!(*sound.borrow());
            screen.click(icon::SPEAKER_HIGH);
            assert!(!*sound.borrow());
            screen.click(icon::CORNERS_OUT);
            assert!(screen.viewer.fullscreen);
            screen.click(icon::CORNERS_IN);
            assert!(!screen.viewer.fullscreen);
            screen.click(icon::FOLDER_OPEN);
            assert!(screen
                .last
                .as_ref()
                .is_some_and(|o| o.open_files && !o.open_terminal));
            screen.click(icon::TERMINAL_WINDOW);
            assert!(screen
                .last
                .as_ref()
                .is_some_and(|o| o.open_terminal && !o.open_files));
            screen.click(s.view_only);
            assert!(screen.viewer.handle.view_only());
            for glyph in [
                icon::FOLDER_OPEN,
                icon::TERMINAL_WINDOW,
                icon::KEYBOARD,
                icon::POWER,
            ] {
                screen.click(glyph);
                assert!(screen
                    .last
                    .as_ref()
                    .is_some_and(|o| !o.open_files && !o.open_terminal));
                assert!(!egui::Popup::is_any_open(&screen.ctx));
            }
            screen.click(s.view_only);
            assert!(!screen.viewer.handle.view_only());
            screen.click(icon::PHONE_DISCONNECT);
            assert!(screen.viewer.confirm_stop);
            screen.click(s.cancel);
            assert!(screen.last.as_ref().is_some_and(|o| o.open));
            screen.click(icon::PHONE_DISCONNECT);
            screen.click(s.disconnect);
            assert!(screen.last.as_ref().is_some_and(|o| !o.open));
        }
    }

    #[test]
    fn vertical_toolbar_rotates_and_wakes_at_the_edge_without_losing_controls() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::DOTS_SIX_VERTICAL);
            assert!(screen.viewer.assistant_vertical);
            screen.size = vec2(640., 960.);
            assert!(screen.position(icon::KEYBOARD).y < screen.position(icon::FOLDER_OPEN).y);
            screen.click(icon::TERMINAL_WINDOW);
            assert!(screen.last.as_ref().is_some_and(|o| o.open_terminal));
            screen.click(icon::CARET_UP);
            screen.viewer.assistant_collapsed = Some(Instant::now() - Duration::from_secs(3));
            screen.size = vec2(960., 640.);
            let grip = screen.position(icon::CARET_LEFT);
            assert!(grip.x >= screen.size.x - 45.);
            screen.click(icon::CARET_LEFT);
            assert!(screen.viewer.assistant);
            assert!(screen.viewer.assistant_vertical);
            screen.click(icon::DOTS_SIX_VERTICAL);
            assert!(!screen.viewer.assistant_vertical);
            screen.click(icon::FOLDER_OPEN);
            assert!(screen.last.as_ref().is_some_and(|o| o.open_files));
        }
    }

    #[test]
    fn wide_picture_keeps_disconnect_visible_in_the_side_strip() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.size = vec2(1160., 410.);
            screen.viewer.size = [1160, 410];
            assert!(screen.position(icon::PHONE_DISCONNECT).x < 80.);
            screen.click(icon::DOTS_THREE);
            screen.position(icon::CORNERS_OUT);
            screen.position(icon::SPEAKER_SLASH);
        }
    }

    #[test]
    fn automatic_toolbar_keeps_the_remote_taskbar_clear() {
        for s in [&EN, &ZH] {
            let mut window = Screen::connected(s, PeerOs::Windows);
            for (width, height) in [(480., 300.), (320., 240.), (860., 600.), (1440., 900.)] {
                window.size = vec2(width, height);
                let files = window.position(icon::FOLDER_OPEN);
                let term = window.position(icon::TERMINAL_WINDOW);
                assert!(
                    files.y < 104. && term.y < 104.,
                    "tools covered taskbar at {width}×{height}: {files:?} {term:?}"
                );
            }
            window.size = vec2(1520., 700.);
            assert!(window.position(icon::FOLDER_OPEN).x < 80.);
            assert!(window.position(icon::TERMINAL_WINDOW).x < 80.);
        }
    }

    #[test]
    fn details_close_never_hits_the_assistant_after_rotation() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.viewer.orientation_set = true;
            screen.viewer.assistant_vertical = true;
            for (w, h) in [
                (360., 640.),
                (320., 520.),
                (480., 300.),
                (720., 480.),
                (320., 240.),
            ] {
                screen.size = vec2(w, h);
                screen.viewer.overlay = true;
                screen.viewer.assistant_at = Some(pos2(w - 36., 60.));
                screen.click(icon::X);
                assert!(!screen.viewer.overlay, "details close blocked at {w}×{h}");
                assert!(
                    screen.viewer.assistant,
                    "details click collapsed toolbar at {w}×{h}"
                );
                screen.click(icon::TERMINAL_WINDOW);
                assert!(screen.last.as_ref().is_some_and(|o| o.open_terminal));
            }
        }
    }

    #[test]
    fn assistant_tools_survive_a_portrait_to_landscape_resize() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::DOTS_SIX_VERTICAL);
            for (w, h) in [
                (540., 850.),
                (390., 844.),
                (844., 390.),
                (480., 300.),
                (320., 240.),
                (1024., 360.),
                (540., 850.),
            ] {
                screen.size = vec2(w, h);
                screen.position(icon::PHONE_DISCONNECT);
                screen.position(icon::CARET_UP);
                screen.click(icon::FOLDER_OPEN);
                assert!(screen.last.as_ref().is_some_and(|o| o.open_files));
                screen.click(icon::TERMINAL_WINDOW);
                assert!(screen.last.as_ref().is_some_and(|o| o.open_terminal));
            }
            assert!(screen.viewer.assistant_vertical);
        }
    }

    #[test]
    fn vertical_short_window_keeps_disconnect_and_transfer_guard() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::DOTS_SIX_VERTICAL);
            screen.size = vec2(320., 240.);
            screen.position(icon::CARET_UP);
            screen.viewer.set_busy_transfers(1);
            screen.click(icon::PHONE_DISCONNECT);
            assert!(screen.viewer.confirm_stop);
            screen.click(s.disconnect);
            assert!(screen.viewer.closing);
            assert!(screen
                .last
                .as_ref()
                .is_some_and(|out| out.open && !out.stop_transfers));
        }
    }

    #[test]
    fn moving_the_assistant_keeps_controls_attached_and_usable() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Linux);
            let from = screen.position(icon::DOTS_SIX_VERTICAL);
            let to = from + vec2(4., 82.);
            let press = |pos, pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            screen.draw(vec![egui::Event::PointerMoved(from), press(from, true)]);
            screen.draw(vec![egui::Event::PointerMoved(to)]);
            screen.draw(vec![press(to, false)]);
            let after = screen.position(icon::DOTS_SIX_VERTICAL);
            assert!(after.y >= from.y + 72.);
            screen.click(icon::CARET_UP);
            assert!(!screen.viewer.assistant);
            screen.click(icon::CARET_DOWN);
            screen.click(icon::FOLDER_OPEN);
            assert!(screen.last.as_ref().is_some_and(|o| o.open_files));
        }
    }

    #[test]
    fn narrow_power_confirmation_keeps_cancel_visible() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.size = vec2(320., 240.);
            screen.click(icon::POWER);
            screen.click(s.power_shutdown);
            assert_eq!(
                screen.viewer.power.confirming(),
                Some(PowerAction::Shutdown)
            );
            screen.position(s.power_do_shutdown);
            screen.click(s.power_cancel);
            assert!(screen.viewer.power.can_ask());
        }
    }

    #[test]
    fn assistant_power_actions_require_confirmation_and_allow_cancel() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            for (label, action) in [
                (s.power_restart, PowerAction::Restart),
                (s.power_shutdown, PowerAction::Shutdown),
            ] {
                screen.click(icon::POWER);
                screen.click(label);
                assert_eq!(screen.viewer.power.confirming(), Some(action));
                screen.click(s.power_cancel);
                assert!(screen.viewer.power.can_ask());
            }
            screen.caps = None;
            screen.click(icon::POWER);
            assert!(!egui::Popup::is_any_open(&screen.ctx));
        }
    }

    #[test]
    fn assistant_route_and_scrolled_shortcuts_are_reachable() {
        for s in [&ZH, &EN] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            crate::gui::theme::Appearance::Dark.apply(&screen.ctx);
            screen.click(s.badge_direct);
            screen.click(s.switch_to_relay);
            assert!(screen.viewer.mover.moving(Instant::now()).is_some());
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.size = vec2(820., 300.);
            screen.click(icon::KEYBOARD);
            let pos = screen.position(s.sc_start);
            screen.draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -600.),
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            for _ in 0..24 {
                screen.draw(vec![]);
            }
            screen.click(s.sc_undo);
            assert!(!egui::Popup::is_any_open(&screen.ctx));
        }
    }

    fn sample_quality() -> peerdesk_net::controller::LinkQuality {
        peerdesk_net::controller::LinkQuality {
            rtt_ms: 38,
            loss_permille: 3,
            queue_ms: 4,
            router_ms: Some(2),
            recv_kbps: 6420,
            width: 2560,
            height: 1440,
            decoder: "VideoToolbox".into(),
            decode_ms: 6,
            reaction_ms: Some(72),
            fec: "RS",
            host: Some(peerdesk_core::stats::HostStats {
                encoder: "NVIDIA NVENC".into(),
                width: 2560,
                height: 1440,
                fps: 59,
                fps_cap: 60,
                encode_ms: 5,
                sent_kbps: 6430,
                target_kbps: 8000,
                fec_permille: 50,
                profile: "stable".into(),
                router_ms: 3,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn remote_actions_wait_for_picture_after_handshake() {
        let mut a = Screen::waiting_for_picture(&ZH, PeerOs::Windows);
        for button in [icon::FOLDER_OPEN, icon::TERMINAL_WINDOW] {
            a.click(button);
            assert!(a
                .last
                .as_ref()
                .is_some_and(|o| !o.open_files && !o.open_terminal));
        }
        assert!(!a.labels().iter().any(|v| v.contains(ZH.badge_direct)));
        a.viewer.handle.offline_picture();
        a.click(icon::FOLDER_OPEN);
        assert!(a.last.as_ref().is_some_and(|o| o.open_files));
        assert!(a.labels().iter().any(|v| v.contains(ZH.badge_direct)));
    }

    #[test]
    fn detail_status_and_essential_metrics_remain_visible_beside_the_strip() {
        for s in [&EN, &ZH] {
            let mut a = Screen::connected(s, PeerOs::Windows);
            a.viewer.orientation_set = true;
            a.viewer.assistant_vertical = true;
            let q = sample_quality();
            a.viewer.net.push(&q);
            a.viewer.quality = Some(q);
            a.viewer.overlay = true;
            for width in [320., 360., 375., 390., 430., 480.] {
                a.size = vec2(width, 680.);
                for item in [s.d_title, s.d_good, s.d_rtt, s.d_loss, "38 ms", "0.3%"] {
                    a.position(item);
                }
            }
        }
    }

    #[test]
    fn assistant_details_show_measured_values_and_close_without_changing_view() {
        for s in [&ZH, &EN] {
            let mut a = Screen::connected(s, PeerOs::Windows);
            a.size = vec2(1152., 800.);
            a.click(icon::DOTS_THREE);
            a.click(s.details);
            let waiting = a.labels();
            assert!(waiting.iter().any(|v| v == s.d_waiting), "{waiting:?}");
            assert!(!a.labels().iter().any(|v| v == s.d_good));
            let q = sample_quality();
            a.viewer.net.push(&q);
            a.viewer.quality = Some(q);
            // 夹具放行的第一幅画面已经计入本秒。
            a.viewer.fps.record(a.viewer.started.elapsed(), 47);
            let labels = a.labels();
            for label in [
                s.d_title,
                s.d_local,
                s.d_remote,
                "38 ms",
                "48 fps",
                "0.3%",
                "2560×1440",
                "NVIDIA NVENC",
                "59 / 60",
            ] {
                assert!(
                    labels.iter().any(|v| v == label),
                    "missing {label:?}: {labels:?}"
                );
            }
            a.size = vec2(320., 240.);
            a.click(icon::X);
            assert!(!a.viewer.overlay);
            assert!(!a.viewer.original);
            assert!(a.last.as_ref().is_some_and(|o| o.open));
        }
    }

    #[test]
    fn collapse_and_reopen_the_viewer_controls() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::new(s, 1080., 640.);
            screen.click(icon::CARET_UP);
            assert!(!screen.viewer.assistant);
            screen.click(icon::CARET_DOWN);
            assert!(screen.viewer.assistant);
        }
    }

    #[test]
    fn narrow_relay_prompt_keeps_both_decisions_reachable_and_cancel_never_remembers() {
        for s in [&EN, &ZH] {
            for (width, height) in [(960., 560.), (420., 300.), (320., 240.)] {
                let mut screen = Screen::new(s, width, height);
                screen.viewer.demo = Some(RelayDemo::Ask);
                assert!(!screen.click(s.cancel));
                assert!(screen.viewer.demo.is_none());
                screen.viewer.demo = Some(RelayDemo::AskOwn);
                assert!(!screen.click(s.relay_use));
                assert!(screen.viewer.demo.is_none());
                if width >= 420. {
                    screen.viewer.demo = Some(RelayDemo::Ask);
                    screen.click(s.relay_remember);
                    assert!(screen.viewer.relay_remember);
                    assert!(!screen.click(s.cancel));
                    assert!(screen.viewer.demo.is_none());
                    assert!(!screen.viewer.relay_remember);
                    screen.viewer.demo = Some(RelayDemo::Ask);
                    screen.click(s.relay_remember);
                    assert!(screen.click(s.relay_use));
                }
            }
        }
    }

    #[test]
    fn compact_assistant_keeps_the_tools_in_sight_without_scrolling() {
        for s in [&ZH, &EN] {
            for width in [
                320., 360., 380., 420., 480., 520., 680., 760., 800., 820., 859., 860., 890., 930.,
                980., 989., 990., 991., 1000., 1024., 1079., 1080., 1081., 1200., 1440.,
            ] {
                let mut screen = Screen::connected(s, PeerOs::Windows);
                screen.size = vec2(width, if width == 990. { 640. } else { 340. });
                let grip = screen.position(icon::DOTS_SIX_VERTICAL);
                for glyph in [
                    icon::KEYBOARD,
                    icon::FOLDER_OPEN,
                    icon::TERMINAL_WINDOW,
                    icon::PHONE_DISCONNECT,
                    icon::CARET_UP,
                ] {
                    assert!(
                        (screen.position(glyph).y - grip.y).abs() < 56.,
                        "third row at {width} for {glyph} in {}",
                        s.view_only
                    );
                }
                screen.click(icon::FOLDER_OPEN);
                assert!(screen.last.as_ref().is_some_and(|o| o.open_files));
                screen.click(icon::TERMINAL_WINDOW);
                assert!(screen.last.as_ref().is_some_and(|o| o.open_terminal));
                screen.click(icon::CARET_UP);
                assert!(!screen.viewer.assistant);
                screen.click(icon::CARET_DOWN);
                assert!(screen.viewer.assistant);
            }
        }
    }
}
