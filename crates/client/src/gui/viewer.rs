//! 观看窗口（eframe 接线）：每个连接一个系统窗口。只画画面和工具栏、转发输入，
//! 逻辑在 `coords`、`input`、`state`、`stats`、`session` 里。

use std::time::{Duration, Instant};

use peerdesk_core::frame::Picture;
use peerdesk_core::proto::{Caps, PeerOs, PowerAction, Purpose};

mod details;
mod menus;
mod toolbar;

use super::assistant::{os_label, Shortcut};
use super::relay::{self, Mover, ServerKind};
use super::theme::{
    font, icon, icon_button, muted, pill, primary_button, secondary_button, space, text,
    ControlSize, Palette, Signal, Weight,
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
    /// 密码不对、点了“重新输入密码”：窗口关掉，主窗口填好这台设备、把光标放到密码框。
    pub enter_password: bool,
}

/// 结束原因是密码不对（填错了，或者对方中途换了）。
fn needs_password(status: &super::state::Status) -> bool {
    use peerdesk_net::reason::Reason;
    status
        .failure
        .as_ref()
        .is_some_and(|f| matches!(f.reason, Reason::WrongPassword | Reason::PasswordChanged))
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
    /// 本机弹框消失时仍按着的键，后续重复和松键也只属于本机。
    local_keys: std::collections::HashSet<egui::Key>,
    overlay: bool,
    fps: FpsMeter,
    frames_seen: u64,
    started: Instant,
    /// 通知弹框里展开了升级说明。
    show_upgrade: bool,
    /// 剪贴板提示和它出现的时刻（显示几秒后消失）。
    clip_toast: Option<(String, Instant)>,
    /// 上一次写进日志的显示内容。
    shown: String,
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
    dock: toolbar::Dock,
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
    reconnect: Option<Reconnect>,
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
}

/// 截图台：`PEERDESK_GUI_RELAY_DEMO=direct|relay|suggest|back|ask|ask-own`。会话照常连（本机），
/// 工具条、弹框显示的往返、路径、流量换成这里摆的数，好在一台机器上截到各个状态（只给截图用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RelayDemo {
    /// P2P · 58 ms。
    Direct,
    /// 中继 · 22 ms，本次中继 120 MB（打不通时同意了中继，直连没通过）。
    Relay,
    /// 直连 58 ms，同时测得中继 22 ms。
    Suggest,
    /// 用户改用了中继，仍有直连测量值。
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

/// 账户失效时在打开网络连接前停止重试。
pub(super) type Reconnect = Box<dyn Fn() -> Result<ViewHandle, &'static str>>;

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
            local_keys: Default::default(),
            // 截图用：PEERDESK_GUI_DETAILS=1 一打开就显示详情面板
            overlay: std::env::var_os("PEERDESK_GUI_DETAILS").is_some(),
            fps: FpsMeter::default(),
            frames_seen: 0,
            started: Instant::now(),
            show_upgrade: false,
            clip_toast: None,
            shown: String::new(),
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
            // 默认只留顶边把手，不挡远端画面。
            assistant: false,
            dock: toolbar::Dock::default(),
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
            self.handle = match again() {
                Ok(handle) => handle,
                Err(message) => {
                    self.phase = ViewPhase::Ended {
                        status: super::state::Status::error(message),
                        summary: None,
                        route: None,
                        notice: None,
                    };
                    return;
                }
            };
            self.texture = None;
            self.yuv = super::yuv::YuvView::default();
            self.showing_yuv = false;
            self.phase = ViewPhase::Connecting;
            self.hide_tools();
        }
    }

    /// 告诉窗口怎么重新连接对方、它在设备簿里的地址（重启后自动连回用）。
    pub fn set_reconnect(&mut self, again: Reconnect, book_addr: Option<String>) {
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
            let screen = ctx.screen_rect().size();
            let m = super::theme::DialogMetrics::for_size(screen);
            let _ = egui::Modal::new(egui::Id::new(("power-confirm", self.id)))
                .frame(m.frame(ctx, p))
                .show(ctx, |ui| {
                    ui.set_width(m.content_width(screen, 404.));
                    ui.spacing_mut().item_spacing = vec2(m.gap, space::S8);
                    ui.label(text(title, m.title, Weight::Semibold).color(p.ink));
                    ui.spacing_mut().scroll = super::theme::menu_scroll();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, true])
                        .max_height((screen.y - 140.).max(54.))
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    text(body.replace("{name}", &name), m.body, Weight::Regular)
                                        .color(p.muted),
                                )
                                .wrap(),
                            );
                        });
                    ui.add_space(m.gap);
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width(), m.button_height),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if super::theme::danger_button_width(
                                ui,
                                p,
                                go,
                                m.control_size(),
                                m.button_width,
                            )
                            .clicked()
                            {
                                choice = Some(true);
                            }
                            let back = super::theme::secondary_button_width(
                                ui,
                                p,
                                s.power_cancel,
                                m.control_size(),
                                true,
                                m.button_width,
                            );
                            if ui.memory(|m| m.focused().is_none()) {
                                back.request_focus();
                            }
                            if back.clicked() {
                                choice = Some(false);
                            }
                        },
                    );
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
            enter_password: false,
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
                if matches!(self.phase, ViewPhase::Reconnecting { .. }) {
                    self.hide_tools();
                }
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
        // 会话结束后不再画最后一帧：原来有过画面的窗口停在那一帧上，没有原因也没有按钮，只能关掉
        // （2027-01-02 重连失败）。等对方重启回来时照旧留着画面，那时有自己的提示。
        let ended = self.phase.is_ended() && !self.power.waiting();
        let waiting = ended || (!self.showing_yuv && self.texture.is_none());
        self.log_shown(s, waiting);
        let live = matches!(self.phase, ViewPhase::Connected { .. });
        self.power_step(ctx, s, live);
        let counts = self.counts();
        let kind = self.server_kind();
        let mut control = live && !waiting && !self.handle.view_only();
        // 只有本机菜单或确认占用按键。普通工具条打开时，Esc 仍由远端接收。
        let popup_open = egui::Popup::is_any_open(ctx);
        let (bar, mut request_disconnect) =
            self.toolbar(ctx, s, &counts, caps, &mut control, &mut outcome);

        // 窗口的关闭键和工具条进入同一条确认路径。未连上或已结束时仍可直接关窗。
        let window_close = ctx.input(|i| i.viewport().close_requested());
        let transferring = super::paste::ask_on_close(self.busy_transfers);
        if window_close {
            if live || transferring || self.confirm_stop {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_stop = true;
            } else {
                request_disconnect = true;
            }
        }
        if self.confirm_stop || request_disconnect {
            egui::Popup::close_all(ctx);
            if self.power.confirming().is_some() {
                self.power.cancel();
            }
            if transferring {
                self.closing = true;
                self.confirm_stop = false;
                request_disconnect = false;
            }
        }
        self.closing &= transferring;
        let exit_prompt = self.confirm_stop || self.closing;
        let power_dialog = self.power.confirming().is_some();
        if !exit_prompt {
            self.power_ui(ctx, s, &p);
            self.relay_dialog(ctx, s, &mut outcome);
        }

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
                if self.showing_yuv && !ended {
                    let rect = fit(avail, self.size, ctx.pixels_per_point(), self.original);
                    self.yuv.paint(&painter, rect);
                    picture = Some(rect);
                } else if let Some(texture) = self.texture.as_ref().filter(|_| !ended) {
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
                            // 密码不对时拿同一个密码再试没有用：回主窗口重新输入
                            let ask = needs_password(status);
                            let primary = if ask { s.enter_password } else { s.retry };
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
                                                extent(primary, Weight::Semibold)
                                                    + ui.spacing().item_spacing.x
                                            } else {
                                                0.
                                            };
                                        ui.add_space(((area.width() - used) / 2.).max(0.));
                                        if can_retry
                                            && primary_button(ui, &p, primary, control, true)
                                                .clicked()
                                        {
                                            if ask {
                                                outcome.enter_password = true;
                                                outcome.open = false;
                                            } else {
                                                retry = true;
                                            }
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
            let screen = ctx.screen_rect().size();
            let m = super::theme::DialogMetrics::for_size(screen);
            egui::Window::new(RichText::new(s.busy_title).size(m.title).strong())
                .frame(m.frame(ctx, &p))
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    ui.set_width(m.content_width(screen, 404.));
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, true])
                        .max_height((screen.y - 166.).max(48.))
                        .show(ui, |ui| {
                            ui.label(RichText::new(text).size(m.body));
                            if self.show_upgrade {
                                ui.label(RichText::new(s.upgrade_hint).size(m.body));
                            }
                        });
                    ui.add_space(m.gap);
                    if secondary_button(ui, &p, s.upgrade, m.control_size(), true).clicked() {
                        self.show_upgrade = true;
                    }
                });
        }

        // 详情面板：两端的网络、画面、编解码（工具条“详情”按钮或 F12 打开）
        if self.overlay {
            let route = route_name(counts.route.or(self.phase.route()), kind, s);
            let path = match self.phase.detail() {
                "" => route.to_owned(),
                detail => format!("{route} · {detail}"),
            };
            let fps = u32::try_from(self.fps.fps(now)).unwrap_or(u32::MAX);
            let mut rows = detail_rows(self.quality.as_ref(), &self.net, fps, s);
            if let (Some(rows), Some((enabled, ack, state))) =
                (&mut rows, self.handle.trial_status())
            {
                let value = trial_label(s, enabled, ack, state);
                rows.local.push((s.low_latency, value));
            }
            let mut change = None;
            self.overlay = details::show(ctx, self.id, s, &p, &path, rows.as_ref(), bar, |ui| {
                if let Some(route) = counts.route.or(self.phase.route()).filter(|_| live) {
                    change = self.path_panel(ui, &p, s, &counts, kind, route);
                }
            });
            if let Some(to) = change {
                self.handle.switch_path(to);
                self.mover.start(to, Instant::now());
            }
        }
        if let Some(window) = &mut self.paste_window {
            if !window.show(ctx, s, &self.peer_name) {
                self.paste_window = None;
            }
        }
        // 打开、确认、取消当帧都留在本机。先释放已按住的远端按键。
        if exit_prompt
            || power_dialog
            || request_disconnect
            || popup_open
            || egui::Popup::is_any_open(ctx)
        {
            ctx.input(|i| self.local_keys.clone_from(&i.keys_down));
            if let Some(event) = self.input.release_all() {
                let _ = self.handle.send(event);
            }
        } else {
            control &= matches!(self.phase, ViewPhase::Connected { .. });
            self.forward_input(ctx, picture, control);
        }
        if self.confirm_stop {
            if let Some(disconnect) = self.disconnect_dialog(ctx, &p, s) {
                self.confirm_stop = false;
                request_disconnect = disconnect;
            }
        }
        if request_disconnect {
            self.stop();
            outcome.open = false;
        }
        if self.closing {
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

    /// 仅从网络状态打开。用户确认切换后才返回目标路径。
    fn path_panel(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        s: &'static Strings,
        counts: &Counts,
        kind: ServerKind,
        route: Route,
    ) -> Option<Route> {
        let now = Instant::now();
        let to = relay::switch_to(route, kind, self.handle.relay_setting());
        let moving = self.mover.moving(now);
        let enabled = to.filter(|_| moving.is_none());
        let mut choice = None;
        ui.horizontal(|ui| {
            let line = self.mover.progress(now, s).map_or_else(
                || {
                    let current = relay::badge(route, kind, None, s);
                    if s.lang == crate::gui::i18n::Lang::Zh {
                        format!("当前使用 {current}")
                    } else {
                        format!("Using {current}")
                    }
                },
                str::to_owned,
            );
            let text_width = ui
                .painter()
                .layout_no_wrap(line.clone(), FontId::proportional(font::SMALL), p.muted)
                .size()
                .x;
            ui.allocate_ui_with_layout(
                vec2((ui.available_width() - text_width - 16.).max(46.), 24.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let name = self.device_name();
                    ui.add(egui::Label::new(text(&name, font::BODY, Weight::Medium)).truncate())
                        .on_hover_text(name);
                },
            );
            let _ = muted(ui, p, &line);
        });
        for path in [Route::Direct, Route::Relay] {
            // 手动填地址的会话没有服务器可转发，只列出当前的 IP 直连。
            if path != route && !kind.can_switch() {
                continue;
            }
            if details::option(
                ui,
                p,
                s,
                kind,
                path,
                route == path,
                moving == Some(path),
                enabled == Some(path),
            )
            .clicked()
                && enabled == Some(path)
            {
                choice = Some(path);
            }
        }
        if let Some(to) = to {
            let _ = muted(ui, p, relay::switch_note(to, kind, s));
        }
        if let Some(q) = kind.quota(s) {
            let _ = muted(ui, p, q);
        }
        if let Some(used) = relay::relay_used(counts, s) {
            let _ = muted(ui, p, &used);
        }
        if moving.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(300));
        }
        choice
    }

    /// Keep the confirm and cancel actions outside the scrolling explanation.
    /// 窗口里显示的变了就写一行：哪个面板、什么字、有哪些按钮。用户说“卡住了”时要知道当时看到的是什么。
    fn log_shown(&mut self, s: &Strings, waiting: bool) {
        let (panel, buttons) = if self.handle.relay_question().is_some() {
            ("relay_ask", "use_relay,decline")
        } else {
            match &self.phase {
                ViewPhase::Ended { status, .. } => (
                    if waiting {
                        "ended"
                    } else {
                        "ended_over_picture"
                    },
                    match (self.reconnect.is_some(), needs_password(status)) {
                        (false, _) => "copy_details",
                        (true, true) => "enter_password,copy_details",
                        (true, false) => "retry,copy_details",
                    },
                ),
                ViewPhase::Connecting => ("connecting", "none"),
                ViewPhase::Reconnecting { .. } if waiting => ("reconnecting", "none"),
                ViewPhase::Reconnecting { .. } => ("reconnecting_over_picture", "none"),
                ViewPhase::Connected { .. } if waiting => ("connected_no_picture", "none"),
                ViewPhase::Connected { .. } => ("picture", "none"),
            }
        };
        let now = format!(
            "panel={panel} buttons={buttons} text={}",
            peerdesk_net::connlog::quote(&self.phase.headline(s))
        );
        if self.shown != now {
            peerdesk_net::conn!("ui", "area=viewer window={:?} {now}", self.id);
            self.shown = now;
        }
    }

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
        let screen = ctx.screen_rect().size();
        let m = super::theme::DialogMetrics::for_size(screen);
        let width = m.content_width(screen, RELAY_DIALOG_WIDTH);
        let compact = width < RELAY_DIALOG_WIDTH;
        let _ = egui::Modal::new(egui::Id::new(("relay-ask", self.id)))
            .frame(m.frame(ctx, &p))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.x = m.gap;
                ui.spacing_mut().item_spacing.y = space::S6;
                // 记住选择和两个决定常驻，可滚动区只用于原因、资费和细节。
                let footer = m.button_height + 38. + if compact { 22. } else { 0. };
                ui.spacing_mut().scroll = super::theme::menu_scroll();
                egui::ScrollArea::vertical()
                    .id_salt(("relay-explanation", self.id))
                    .max_height((screen.y - 2. * f32::from(m.padding) - 32. - footer).max(48.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(text(&d.title, m.title, Weight::Semibold)).wrap());
                        // 第一屏优先说明下一步的路径和额度，再提供直连失败的诊断。
                        ui.add(egui::Label::new(text(&d.relay, m.body, Weight::Regular)).wrap());
                        if let Some(quota) = d.quota {
                            ui.label(text(quota, font::SMALL, Weight::Medium).color(p.accent.text));
                        }
                        ui.add(
                            egui::Label::new(
                                text(d.reason, m.body, Weight::Regular).color(p.muted),
                            )
                            .wrap(),
                        )
                        .on_hover_text(&d.details);
                    });
                super::theme::checkbox(ui, &p, &mut self.relay_remember, s.relay_remember, true);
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
                        if super::theme::primary_button_width(
                            ui,
                            &p,
                            s.relay_use,
                            m.control_size(),
                            true,
                            m.button_width,
                        )
                        .clicked()
                        {
                            answer = Some(RelayAnswer::Use);
                        }
                        if super::theme::secondary_button_width(
                            ui,
                            &p,
                            s.cancel,
                            m.control_size(),
                            true,
                            m.button_width,
                        )
                        .clicked()
                        {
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
            if let egui::Event::Key {key, pressed, repeat, ..} = event {
                if self.local_keys.contains(key) {
                    if !*repeat {
                        self.local_keys.remove(key);
                    }
                    return *pressed && !*repeat;
                }
            }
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

// 不动已解码画面与输入映射；等待和错误提示避开默认助手高度。
fn status_rect(screen: Rect) -> Rect {
    let top = 68.;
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

/// 详情面板上“低延迟”一行：本机的总开关、对端有没有确认、直显状态。
fn trial_label(
    s: &Strings,
    enabled: bool,
    ack: bool,
    state: peerdesk_media::DirectState,
) -> String {
    use peerdesk_media::DirectState;
    let mut parts = match (enabled, ack) {
        (true, true) => vec![s.trial_on, s.trial_host],
        (true, false) => vec![s.trial_on, s.trial_unconfirmed],
        (false, true) => vec![s.trial_off],
        (false, false) => vec![s.trial_off, s.trial_unconfirmed],
    };
    parts.extend(match state {
        DirectState::Trying => Some(s.trial_trying),
        DirectState::Active => Some(s.trial_active),
        DirectState::Fallback => Some(s.trial_fallback),
        DirectState::Off | DirectState::Unsupported => None,
    });
    parts.join(" · ")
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
            self.draw_frame(events, false)
        }
        fn draw_frame(
            &mut self,
            events: Vec<egui::Event>,
            close: bool,
        ) -> (egui::FullOutput, bool) {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..Default::default()
            };
            if close {
                input
                    .viewports
                    .entry(input.viewport_id)
                    .or_default()
                    .events
                    .push(egui::ViewportEvent::Close);
            }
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
                .filter_map(|item| {
                    let egui::Shape::Text(t) = &item.shape else {
                        return None;
                    };
                    let area = t.visual_bounding_rect();
                    let visible = item.clip_rect.intersect(screen);
                    (t.galley.text().contains(text) && visible.contains_rect(area))
                        .then_some((t.galley.text() != text, area.center()))
                })
                .min_by_key(|(partial, _)| *partial)
                .map(|(_, pos)| pos)
                .unwrap_or_else(|| panic!("cannot click fully visible {text:?} in {:?}", self.size))
        }
        fn meter(&mut self) {
            let grip = self.position(icon::DOTS_SIX_VERTICAL);
            self.click_pos(grip + vec2(33., 0.));
            self.draw(vec![]);
        }
        fn click(&mut self, text: &str) -> bool {
            let pos = self.position(text);
            self.click_pos(pos)
        }
        fn click_pos(&mut self, pos: Pos2) -> bool {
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
            let mut screen = Self::handshake(s, os);
            screen.click(icon::CARET_DOWN);
            screen
        }
        fn handshake(s: &'static Strings, os: PeerOs) -> Self {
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

    fn escape(pressed: bool, repeat: bool) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: Some(egui::Key::Escape),
            pressed,
            repeat,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn escape_repeat_and_release_stay_on_the_local_side() {
        for action in [
            icon::PHONE_DISCONNECT,
            icon::KEYBOARD,
            icon::SLIDERS_HORIZONTAL,
        ] {
            let mut screen = Screen::connected(&EN, PeerOs::Windows);
            screen.click(action);
            let mut events = screen.viewer.handle.offline_input();
            screen.draw(vec![escape(true, false)]);
            assert!(events.try_recv().is_err());
            screen.draw(vec![escape(true, true)]);
            screen.draw(vec![escape(false, false)]);
            assert!(events.try_recv().is_err());
            for (pressed, repeat) in [(true, false), (true, true), (false, false)] {
                screen.draw(vec![escape(pressed, repeat)]);
                assert!(matches!(
                    events.try_recv(),
                    Ok(peerdesk_core::input::InputEvent::Key { down, .. }) if down == pressed
                ));
            }
        }
    }

    #[test]
    fn cancelling_power_keeps_mouse_press_and_release_in_the_modal() {
        let mut screen = Screen::connected(&EN, PeerOs::Windows);
        screen.click(icon::SLIDERS_HORIZONTAL);
        screen.click(icon::POWER);
        screen.click(EN.power_restart);
        let pos = screen.position(EN.power_cancel);
        let mut events = screen.viewer.handle.offline_input();
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        screen.draw(vec![egui::Event::PointerMoved(pos), pointer(true)]);
        screen.draw(vec![pointer(false)]);
        screen.draw(vec![]);
        assert!(screen.viewer.power.can_ask());
        assert!(events.try_recv().is_err());
    }

    fn key_down(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn local_power_confirmation_never_sends_keystrokes_to_the_desktop() {
        let mut screen = Screen::connected(&ZH, PeerOs::Windows);
        screen.click(icon::SLIDERS_HORIZONTAL);
        screen.click(icon::POWER);
        screen.click(ZH.power_shutdown);
        screen.position(ZH.power_cancel);
        screen.draw(vec![key_down(egui::Key::A)]);
        assert!(!screen.viewer.input.anything_down());
        screen.draw(vec![key_down(egui::Key::Escape)]);
        assert!(screen.viewer.power.can_ask());
        assert!(!screen.viewer.input.anything_down());
    }

    #[test]
    fn local_escape_backs_out_one_level_without_disconnect_or_remote_input() {
        for action in [icon::PHONE_DISCONNECT, icon::SLIDERS_HORIZONTAL] {
            let mut screen = Screen::connected(&EN, PeerOs::Windows);
            screen.click(action);
            assert!(screen.viewer.confirm_stop || egui::Popup::is_any_open(&screen.ctx));
            screen.draw(vec![key_down(egui::Key::Escape)]);
            assert!(!screen.viewer.confirm_stop && !egui::Popup::is_any_open(&screen.ctx));
            assert!(screen.viewer.assistant && screen.last.as_ref().is_some_and(|o| o.open));
            assert!(!screen.viewer.input.anything_down());
            screen.position(icon::KEYBOARD);
        }
    }

    #[test]
    fn escape_in_a_popup_stays_local_but_the_plain_toolbar_forwards_keys() {
        let mut screen = Screen::connected(&ZH, PeerOs::Windows);
        screen.click(icon::KEYBOARD);
        assert!(egui::Popup::is_any_open(&screen.ctx));
        screen.draw(vec![key_down(egui::Key::Escape)]);
        assert!(!egui::Popup::is_any_open(&screen.ctx));
        assert!(!screen.viewer.input.anything_down());
        screen.draw(vec![key_down(egui::Key::A)]);
        assert!(screen.viewer.input.anything_down());
    }

    #[test]
    fn titlebar_close_asks_only_in_a_live_session_and_clicking_outside_is_local() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            let (out, _) = screen.draw_frame(vec![], true);
            assert!(screen.viewer.confirm_stop && screen.last.as_ref().is_some_and(|o| o.open));
            assert!(out
                .viewport_output
                .values()
                .flat_map(|v| &v.commands)
                .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose)));
            screen.position(s.cancel);
            let mut events = screen.viewer.handle.offline_input();
            let pos = pos2(100., 200.);
            let pointer = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            screen.draw(vec![egui::Event::PointerMoved(pos), pointer(true)]);
            screen.draw(vec![pointer(false)]);
            assert!(!screen.viewer.confirm_stop && screen.last.as_ref().is_some_and(|o| o.open));
            assert!(events.try_recv().is_err());
            screen.viewer.set_busy_transfers(3);
            screen.draw_frame(vec![], true);
            assert!(screen.viewer.closing && !screen.viewer.confirm_stop);
            screen.click(s.close_xfer_back);
            assert!(!screen.viewer.closing);
            let mut starting = Screen::new(s, 320., 240.);
            starting.draw_frame(vec![], true);
            assert!(starting.last.as_ref().is_some_and(|o| !o.open));
        }
    }

    #[test]
    fn confirmation_scales_with_the_viewport_and_keeps_usable_actions() {
        for s in [&ZH, &EN] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::PHONE_DISCONNECT);
            for (w, h, title, body, min_width, height) in [
                (320., 240., 15., 13., 68., 32.),
                (1180., 760., 18., 14., 80., 36.),
                (400., 300., 15., 13., 68., 32.),
            ] {
                screen.size = vec2(w, h);
                screen.position(s.disconnect_prompt);
                let (out, _) = screen.draw(vec![]);
                let label = |target: &str| {
                    out.shapes
                        .iter()
                        .rev()
                        .find_map(|item| {
                            let egui::Shape::Text(t) = &item.shape else {
                                return None;
                            };
                            (t.galley.text().contains(target)).then(|| {
                                (
                                    t.visual_bounding_rect(),
                                    t.galley.job.sections[0].format.font_id.size,
                                )
                            })
                        })
                        .unwrap_or_else(|| panic!("missing {target}"))
                };
                let (heading, points) = label(s.disconnect_prompt);
                assert_eq!(points, title, "title at {w}×{h}");
                let (description, points) = label(&screen.viewer.device_name());
                assert_eq!(points, body);
                assert!(description.top() > heading.bottom());
                let (cancel, cancel_pt) = label(s.cancel);
                let (confirm, confirm_pt) = label(s.disconnect);
                assert_eq!((cancel_pt, confirm_pt), (body, body));
                // 带阴影的面板由 egui 打包为一组图形，外层同位置还有整屏遮罩。
                let rect_for = |content| {
                    out.shapes
                        .iter()
                        .flat_map(|shape| {
                            if let egui::Shape::Vec(parts) = &shape.shape {
                                parts.as_slice()
                            } else {
                                std::slice::from_ref(&shape.shape)
                            }
                        })
                        .filter_map(|part| {
                            let egui::Shape::Rect(r) = part else {
                                return None;
                            };
                            // 投影和面板面积相同，投影有偏移，不能用它判断面板边距。
                            (r.blur_width == 0.
                                && r.rect.contains_rect(content)
                                && r.rect.width() >= min_width
                                && r.rect.height() >= height)
                                .then_some(r.rect)
                        })
                        .min_by(|a, b| a.area().total_cmp(&b.area()))
                        .unwrap()
                };
                let panel = rect_for(heading.union(description).union(confirm));
                assert!(
                    panel.left() >= 19. && panel.right() <= w - 19.,
                    "{w}×{h}: {panel:?}, heading {heading:?}"
                );
                assert!(panel.top() >= 12. && panel.bottom() <= h - 12.);
                assert!(panel.center().distance(pos2(w / 2., h / 2.)) < 1.);
                let back = rect_for(cancel);
                let go = rect_for(confirm);
                assert_eq!((back.height(), go.height()), (height, height));
                assert!(back.right() + 7. <= go.left());
                assert!(back.top() >= description.bottom() + 8.);
                assert!(
                    panel.contains_rect(go.expand(10.)),
                    "{w}x{h} {panel:?} go {go:?} back {back:?} title {heading:?}"
                );
            }
        }
    }

    #[test]
    fn disconnect_prompt_handles_long_and_missing_device_names() {
        for s in [&EN, &ZH] {
            for name in ["  ", "Studio\nOffice", &"Workstation".repeat(200)] {
                let mut screen = Screen::connected(s, PeerOs::Windows);
                screen.viewer.demo = None;
                screen.viewer.peer_name = name.into();
                screen.viewer.title.clear();
                screen.size = vec2(320., 240.);
                screen.click(icon::PHONE_DISCONNECT);
                screen.position(s.disconnect_prompt);
                screen.position(if name.trim().is_empty() {
                    s.remote_device
                } else if name.contains('\n') {
                    "Studio Office"
                } else {
                    "…"
                });
                screen.position(s.disconnect);
                screen.click(s.cancel);
                assert!(screen.last.as_ref().is_some_and(|o| o.open));
            }
        }
    }

    #[test]
    fn narrow_disconnect_never_places_the_destructive_choice_under_the_opening_click() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.size = vec2(320., 240.);
            let pos = screen.position(icon::PHONE_DISCONNECT);
            screen.click(icon::PHONE_DISCONNECT);
            screen.position(s.disconnect);
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            screen.draw(vec![
                egui::Event::PointerMoved(pos),
                press(true),
                press(false),
            ]);
            assert!(screen.last.as_ref().is_some_and(|o| o.open));
        }
    }

    #[test]
    fn disconnect_confirmation_identifies_the_device_and_keeps_transfer_choices_visible() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.size = vec2(320., 240.);
            screen.click(icon::PHONE_DISCONNECT);
            let target = screen.viewer.device_name();
            let at = screen.position(&target);
            assert!(at.y > 70.);
            screen.click(s.cancel);
            screen.viewer.set_busy_transfers(1);
            screen.click(icon::PHONE_DISCONNECT);
            assert!(screen.viewer.closing && !screen.viewer.confirm_stop);
            screen.position(&super::super::paste::close_text(1, s).0);
            screen.position(s.close_xfer_keep);
            screen.position(s.close_xfer_stop);
            screen.click(s.close_xfer_back);
            assert!(
                !screen.viewer.closing
                    && screen
                        .last
                        .as_ref()
                        .is_some_and(|o| o.open && !o.stop_transfers)
            );
        }
    }

    /// 实机问题（2027-01-02 05:06）：有过画面的会话重连失败后，窗口停在最后一帧，没有原因也没有按钮。
    #[test]
    fn a_session_that_had_a_picture_ends_with_a_reason_and_a_way_forward() {
        use peerdesk_net::reason::{Failure, Reason};
        for s in [&EN, &ZH] {
            for (reason, button) in [
                (Reason::AccountGrant, s.retry),
                (Reason::NoRoute, s.retry),
                (Reason::WrongPassword, s.enter_password),
                (Reason::PasswordChanged, s.enter_password),
            ] {
                let mut screen = Screen::connected(s, PeerOs::Mac);
                screen.draw(vec![]);
                assert!(
                    screen.viewer.showing_yuv || screen.viewer.texture.is_some(),
                    "先有画面"
                );
                let status = crate::gui::state::Status::failed(
                    Failure {
                        reason,
                        details: "原文".into(),
                    },
                    s,
                );
                let text = status.text.clone();
                screen.viewer.phase = ViewPhase::Ended {
                    status,
                    summary: None,
                    route: None,
                    notice: None,
                };
                screen
                    .viewer
                    .set_reconnect(Box::new(|| Ok(ViewHandle::offline_ui())), None);
                let labels = screen.labels();
                assert!(labels.contains(&text), "{reason:?} {labels:?}");
                screen.click(button);
                let last = screen.last.as_ref().unwrap();
                if button == s.retry {
                    assert!(matches!(screen.viewer.phase, ViewPhase::Connecting));
                } else {
                    assert!(last.enter_password && !last.open);
                }
            }
        }
    }

    #[test]
    fn long_failure_still_allows_retry_in_a_small_window() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::new(s, 320., 240.);
            screen.viewer.phase = ViewPhase::Ended {
                status: crate::gui::state::Status::error("A long connection failure. ".repeat(30)),
                summary: None,
                route: None,
                notice: None,
            };
            screen
                .viewer
                .set_reconnect(Box::new(|| Ok(ViewHandle::offline_ui())), None);
            screen.position(s.copy_details);
            screen.click(s.retry);
            assert!(matches!(screen.viewer.phase, ViewPhase::Connecting));
        }
    }

    #[test]
    fn more_menu_returns_to_the_same_controls_without_changing_the_view() {
        for s in [&EN, &ZH] {
            for w in [320., 540., 1080.] {
                let mut screen = Screen::connected(s, PeerOs::Windows);
                screen.size = vec2(w, 300.);
                screen.click(icon::SLIDERS_HORIZONTAL);
                assert!(egui::Popup::is_any_open(&screen.ctx));
                screen.click(icon::SLIDERS_HORIZONTAL);
                assert!(!egui::Popup::is_any_open(&screen.ctx));
                assert!(!screen.viewer.overlay);
                assert!(!screen.viewer.original);
                screen.position(icon::KEYBOARD);
            }
        }
    }

    #[test]
    fn assistant_display_options_stay_open_and_show_the_current_choice() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::SLIDERS_HORIZONTAL);
            screen.click(s.d_picture);
            assert!(screen.labels().iter().any(|v| v == "1:1"));
            assert!(egui::Popup::is_any_open(&screen.ctx));
            screen.click(s.original_size);
            assert!(screen.viewer.original);
            assert!(screen.labels().iter().any(|v| v == icon::CHECK));
            screen.meter();
            assert!(screen.viewer.overlay);
            assert!(!egui::Popup::is_any_open(&screen.ctx));
            screen.click(icon::SLIDERS_HORIZONTAL);
            screen.click(s.d_picture);
            screen.click(s.original_size);
            assert!(!screen.viewer.original);
        }
    }

    #[test]
    fn display_options_keep_a_single_return_target_across_a_resize() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::SLIDERS_HORIZONTAL);
            screen.click(s.d_picture);
            for (w, h) in [(1440., 900.), (320., 240.), (700., 520.)] {
                screen.size = vec2(w, h);
                for label in [s.d_picture, s.original_size, icon::CARET_LEFT] {
                    screen.position(label);
                }
            }
            screen.click(icon::CARET_LEFT);
            assert!(!screen.labels().iter().any(|v| v == s.d_title));
            screen.click(icon::CARET_LEFT);
            assert!(!egui::Popup::is_any_open(&screen.ctx));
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
            screen.click(icon::CURSOR_CLICK);
            assert!(screen.viewer.handle.view_only());
            for glyph in [icon::FOLDER_OPEN, icon::TERMINAL_WINDOW, icon::KEYBOARD] {
                screen.click(glyph);
                assert!(screen
                    .last
                    .as_ref()
                    .is_some_and(|o| !o.open_files && !o.open_terminal));
                assert!(!egui::Popup::is_any_open(&screen.ctx));
            }
            screen.click(icon::EYE);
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
    fn folded_grip_drags_to_each_edge_without_exposing_controls_or_forwarding_a_click() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.click(icon::CARET_UP);
            let press = |pos, pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            for (from, to, next) in [
                (icon::CARET_DOWN, pos2(1075., 400.), icon::CARET_LEFT),
                (icon::CARET_LEFT, pos2(613., 618.), icon::CARET_UP),
                (icon::CARET_UP, pos2(2., 230.), icon::CARET_RIGHT),
                (icon::CARET_RIGHT, pos2(357., 1.), icon::CARET_DOWN),
            ] {
                let start = screen.position(from);
                screen.draw(vec![egui::Event::PointerMoved(start), press(start, true)]);
                screen.draw(vec![egui::Event::PointerMoved(to)]);
                screen.draw(vec![press(to, false)]);
                assert!(!screen.viewer.assistant);
                assert!(screen.position(next).distance(to) < 14.);
                assert!(screen
                    .last
                    .as_ref()
                    .is_some_and(|o| !o.open_files && !o.open_terminal));
            }
            screen.click(icon::CARET_DOWN);
            screen.click(icon::FOLDER_OPEN);
            assert!(screen.last.as_ref().is_some_and(|o| o.open_files));
        }
    }

    #[test]
    fn wide_picture_keeps_disconnect_visible_in_the_top_strip() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.size = vec2(1160., 410.);
            screen.viewer.size = [1160, 410];
            assert!(screen.position(icon::PHONE_DISCONNECT).y < 68.);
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
            assert!(window.position(icon::FOLDER_OPEN).y < 68.);
            assert!(window.position(icon::TERMINAL_WINDOW).y < 68.);
        }
    }

    #[test]
    fn details_close_never_hits_the_assistant_after_rotation() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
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
            assert!(screen.viewer.assistant);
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
            assert!(!screen.viewer.confirm_stop);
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
            screen.click(icon::SLIDERS_HORIZONTAL);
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
                screen.click(icon::SLIDERS_HORIZONTAL);
                screen.click(icon::POWER);
                screen.click(label);
                assert_eq!(screen.viewer.power.confirming(), Some(action));
                screen.click(s.power_cancel);
                assert!(screen.viewer.power.can_ask());
            }
            screen.caps = None;
            screen.click(icon::SLIDERS_HORIZONTAL);
            screen.click(icon::POWER);
            assert!(!screen.labels().iter().any(|v| v == s.power_restart));
            assert!(screen.viewer.power.can_ask());
        }
    }

    #[test]
    fn network_status_is_the_only_way_to_switch_paths() {
        for s in [&ZH, &EN] {
            for (sample, to) in [
                (RelayDemo::Suggest, Route::Relay),
                (RelayDemo::Back, Route::Direct),
            ] {
                for (w, h) in [(1180., 760.), (320., 240.)] {
                    let mut screen = Screen::connected(s, PeerOs::Windows);
                    screen.size = vec2(w, h);
                    screen.viewer.demo = Some(sample);
                    screen
                        .viewer
                        .net
                        .push(&peerdesk_net::controller::LinkQuality {
                            loss_permille: 60,
                            ..Default::default()
                        });
                    let labels = screen.labels();
                    assert!(
                        labels.iter().all(|t| ![
                            "中继更快",
                            "直连可用",
                            "直连也通",
                            "Direct works",
                            "Relay is faster",
                            s.badge_relay,
                            icon::ARROWS_LEFT_RIGHT
                        ]
                        .iter()
                        .any(|old| t.contains(old))),
                        "{labels:?}"
                    );
                    // 换路径只在信号格打开的连接详情里，打开和关闭都不会切换。
                    screen.meter();
                    assert!(screen.viewer.overlay, "{sample:?}, {w}: {labels:?}");
                    let choice = match to {
                        Route::Relay => s.badge_relay,
                        Route::Direct => s.badge_direct,
                    };
                    let scroll = |screen: &mut Screen| {
                        // 矮窗里的第二条路径要在详情中向下滚。
                        if h < 300. && to == Route::Relay {
                            screen.draw(vec![
                                egui::Event::PointerMoved(pos2(160., 190.)),
                                egui::Event::MouseWheel {
                                    unit: egui::MouseWheelUnit::Point,
                                    delta: vec2(0., -48.),
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ]);
                            for _ in 0..24 {
                                screen.draw(vec![]);
                            }
                        }
                    };
                    scroll(&mut screen);
                    screen.position(choice);
                    screen.meter();
                    assert!(!screen.viewer.overlay);
                    assert!(screen.viewer.mover.moving(Instant::now()).is_none());
                    screen.meter();
                    scroll(&mut screen);
                    screen.click(choice);
                    assert_eq!(screen.viewer.mover.moving(Instant::now()), Some(to));
                }
            }
        }
    }

    #[test]
    fn entering_an_ip_keeps_its_own_network_label_and_has_no_relay_action() {
        for s in [&ZH, &EN] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.viewer.demo = None;
            screen.size = vec2(320., 240.);
            screen.meter();
            assert!(screen.viewer.overlay);
            screen.position(s.ip_direct);
            assert!(!screen
                .labels()
                .iter()
                .any(|text| text.contains(s.badge_relay) || text == s.badge_direct));
        }
    }

    #[test]
    fn assistant_route_and_scrolled_shortcuts_are_reachable() {
        for s in [&ZH, &EN] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            crate::gui::theme::Appearance::Dark.apply(&screen.ctx);
            screen.meter();
            screen.click(s.badge_relay);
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
        assert!(!a.labels().iter().any(|v| v.contains(ZH.badge_direct)));
        a.meter();
        a.position("P2P");
    }

    #[test]
    fn detail_status_and_essential_metrics_remain_visible_beside_the_strip() {
        for s in [&EN, &ZH] {
            let mut a = Screen::connected(s, PeerOs::Windows);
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
            a.meter();
            let waiting = a.labels();
            assert!(waiting.iter().any(|v| v == s.d_waiting), "{waiting:?}");
            assert!(!a.labels().iter().any(|v| v == s.d_good));
            let q = sample_quality();
            a.viewer.net.push(&q);
            a.viewer.quality = Some(q);
            // 夹具放行的第一幅画面已经计入本秒。
            a.viewer.fps.record(a.viewer.started.elapsed(), 47);
            let mut labels = a.labels();
            assert!(!labels.iter().any(|v| v == s.d_local));
            a.click(s.d_parameters);
            let pos = a.position(s.d_rtt);
            // Scroll in overlapping increments so both sections of the compact panel are exercised.
            for _ in 0..3 {
                a.draw(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0., -240.),
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                for _ in 0..22 {
                    a.draw(vec![]);
                }
                labels.extend(a.labels());
            }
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
    fn holding_the_tab_until_release_preserves_view_only() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Linux);
            screen.click(icon::CURSOR_CLICK);
            screen.click(icon::CARET_UP);
            let pos = screen.position(icon::CARET_DOWN);
            let press = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            screen.draw(vec![egui::Event::PointerMoved(pos), press(true)]);
            screen.draw(vec![]);
            screen.draw(vec![press(false)]);
            assert!(screen.viewer.assistant);
            assert!(screen.viewer.handle.view_only());
        }
    }

    #[test]
    fn waking_a_docked_view_only_assistant_keeps_remote_input_disabled() {
        for (s, x) in [(&EN, 4.), (&ZH, 316.)] {
            let mut screen = Screen::connected(s, PeerOs::Windows);
            screen.ctx.set_pixels_per_point(2.);
            screen.size = vec2(320., 240.);
            screen.click(icon::CURSOR_CLICK);
            screen.click(icon::CARET_UP);
            screen.viewer.dock =
                toolbar::Dock::nearest(Rect::from_min_size(Pos2::ZERO, screen.size), pos2(x, 170.));
            screen.draw(vec![egui::Event::PointerGone]);
            let eye = screen.position(icon::EYE);
            assert!((eye.x - x).abs() <= space::S24);
            screen.click(icon::EYE);
            assert!(screen.viewer.assistant);
            assert!(screen.viewer.handle.view_only());
            screen.click(icon::FOLDER_OPEN);
            assert!(screen
                .last
                .as_ref()
                .is_some_and(|outcome| !outcome.open_files));
        }
    }

    #[test]
    fn narrow_host_restriction_stays_visible_when_folded() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::connected(s, PeerOs::Linux);
            screen.size = vec2(320., 240.);
            screen.viewer.handle.offline_restrict_control();
            screen.click(icon::CARET_UP);
            screen.position(icon::LOCK_SIMPLE);
            screen.click(icon::CARET_DOWN);
            screen.position(icon::EYE);
            assert!(screen.viewer.assistant);
            assert!(screen.viewer.handle.host_view_only());
            screen.click(icon::KEYBOARD);
            assert!(!egui::Popup::is_any_open(&screen.ctx));
        }
    }

    #[test]
    fn dragging_the_top_handle_moves_it_horizontally_without_opening_it() {
        let mut screen = Screen::new(&ZH, 1080., 620.);
        let from = screen.position(icon::CARET_DOWN);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        screen.draw(vec![egui::Event::PointerMoved(from), press(from, true)]);
        let to = from + vec2(88., 88.);
        screen.draw(vec![egui::Event::PointerMoved(to)]);
        screen.draw(vec![press(to, false)]);
        let handle = screen.position(icon::CARET_DOWN);
        assert!(handle.x >= from.x + 70. && handle.y < space::S20);
        assert!(!screen.viewer.assistant);
        screen.click(icon::CARET_DOWN);
        assert!(screen.viewer.assistant);
    }

    #[test]
    fn top_handle_stays_put_on_hover_first_picture_and_reopen() {
        for (s, theme) in [(&EN, egui::Theme::Dark), (&ZH, egui::Theme::Light)] {
            for width in [320., 1080., 1600.] {
                let mut screen = Screen::handshake(s, PeerOs::Linux);
                screen.size = vec2(width, 420.);
                screen.ctx.set_theme(theme);
                let pos = screen.position(icon::CARET_DOWN);
                assert!(pos.y <= space::S20 && (pos.x - width / 2.).abs() <= 2.);
                screen.viewer.handle.offline_picture();
                screen.draw(vec![egui::Event::PointerMoved(pos)]);
                assert!(!screen.viewer.assistant);
                assert!(!screen.labels().iter().any(|v| v == icon::KEYBOARD));
                screen.click(icon::CARET_DOWN);
                assert!(screen.position(icon::KEYBOARD).y < 110.);
                screen.click(icon::CARET_UP);
                assert_eq!(screen.position(icon::CARET_DOWN), pos);
            }
        }
    }

    #[test]
    fn hiding_a_menu_closes_its_popup_and_releases_the_desktop() {
        let mut screen = Screen::connected(&EN, PeerOs::Windows);
        let keyboard = screen.position(icon::KEYBOARD);
        screen.click(icon::KEYBOARD);
        assert!(egui::Popup::is_any_open(&screen.ctx));
        screen.click(icon::CARET_UP);
        let tab = screen.position(icon::CARET_DOWN);
        assert!(!screen.viewer.assistant);
        assert!(!egui::Popup::is_any_open(&screen.ctx));
        for pos in [
            keyboard,
            tab + vec2(0., space::S24),
            tab + vec2(2. * space::S36, 0.),
        ] {
            assert!(screen
                .ctx
                .layer_id_at(pos)
                .is_none_or(|layer| layer.order == egui::Order::Background));
        }
        screen.click(icon::CARET_DOWN);
        screen.position(icon::KEYBOARD);
        assert!(!egui::Popup::is_any_open(&screen.ctx));
    }

    #[test]
    fn retry_starts_hidden_and_clears_the_disconnect_confirmation() {
        let mut screen = Screen::connected(&ZH, PeerOs::Windows);
        screen.click(icon::PHONE_DISCONNECT);
        assert!(screen.viewer.confirm_stop);
        screen
            .viewer
            .set_reconnect(Box::new(|| Ok(ViewHandle::offline_ui())), None);
        screen.viewer.retry();
        assert!(!screen.viewer.assistant);
        assert!(!screen.viewer.confirm_stop);
        screen.click(icon::CARET_DOWN);
        screen.position(icon::KEYBOARD);
    }

    #[test]
    fn collapse_and_reopen_the_viewer_controls() {
        for s in [&EN, &ZH] {
            let mut screen = Screen::new(s, 1080., 640.);
            screen.click(icon::CARET_DOWN);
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

#[cfg(test)]
mod trial_label_tests {
    use super::super::i18n::ZH;
    use super::trial_label;
    use peerdesk_media::DirectState;

    #[test]
    fn the_panel_shows_the_switch_the_host_and_direct_display() {
        for (enabled, ack, state, want) in [
            (false, true, DirectState::Active, "已关闭 · 显卡直显"),
            (false, true, DirectState::Off, "已关闭"),
            (
                false,
                false,
                DirectState::Fallback,
                "已关闭 · 对端未确认 · 已回退读回",
            ),
            (
                true,
                true,
                DirectState::Trying,
                "已开启 · 对端已确认 · 正在校验直显",
            ),
            (true, false, DirectState::Unsupported, "已开启 · 对端未确认"),
        ] {
            assert_eq!(trial_label(&ZH, enabled, ack, state), want);
        }
    }
}
