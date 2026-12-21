//! 被控端的一次会话：握手，按帧率发送画面，接收输入，接收文件。

#[cfg(not(feature = "webrtc"))]
mod legacy;
#[cfg(feature = "webrtc")]
mod native;
mod picture_io;

use picture_io::{PictureIo, Update};

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use peerdesk_core::auth::{Auth, Limiter};
use peerdesk_core::crypto::Suite;
use peerdesk_core::file::FileMsg;
use peerdesk_core::frame::Frame;
use peerdesk_core::input::{InputEvent, InputReceiver, KeyState};
use peerdesk_core::policy::ContentPolicy;
use peerdesk_core::proto::{Caps, Channel, Control, Purpose, RejectReason};
use peerdesk_core::session::{Session, SessionConfig, State};
use peerdesk_core::trace::{TraceId, Tracer};
use tokio::sync::mpsc;

use crate::clipsync::ClipboardHandle;
use crate::files::{receive_files, FileResult};
use crate::power::PowerSetup;
use crate::recorder::RecordSetup;
use crate::stream::{
    control_reader, read_control, read_kind, write_control, write_file_msg, StreamKind,
    HELLO_TIMEOUT,
};
use crate::{Fingerprint, Link, NetError};
use tokio::task::JoinHandle;

/// 会话结束时等待进行中的文件传输收尾的时间上限。
const FILE_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);
/// 统计日志的间隔。
const STATS_EVERY: Duration = Duration::from_secs(1);

/// 画面来源。屏幕采集实现这个接口；测试和演示用合成桌面。
pub trait ScreenSource: Send {
    /// 取当前画面。返回 `None` 表示没有更多画面，会话结束。
    ///
    /// 真实采集应当在自己的线程里进行，这里只交出最新的一幅，不能阻塞：
    /// 会话循环同时在处理输入，阻塞会让操作变卡。能在显卡上缩放、转颜色的来源交 [`Frame::Gpu`]
    /// （按 [`Self::set_target_size`] 的尺寸），其他交 [`Frame::Rgb`]。
    fn frame(&mut self) -> Option<Frame>;

    /// 当前授权和屏幕的代号。默认仅供会话内固定单屏、固定授权的来源。
    /// 换屏或授权变化后不得复用旧号，撤权或无法确认归属时返回 `None`。
    fn picture_epoch(&self) -> Option<u64> {
        Some(0)
    }

    /// 最近一次 `frame()` 交出画面的采集代号。同一授权、同一屏幕下重开采集时递增。
    fn capture_generation(&self) -> u64 {
        0
    }

    /// 原始画面的尺寸（像素，例如 Retina 屏 2880×1800）；不知道时为 `None`（按交来的画面尺寸算）。
    fn native_size(&self) -> Option<(u16, u16)> {
        None
    }

    /// 要按多大采：编码尺寸（发送端按网络和控制端窗口定，见 `peerdesk_core::scale::encode_size`）。
    /// 能在采集时缩放的来源（显卡）照做，之后交来的画面就是这个尺寸；不能的忽略，由编码器缩放。
    fn set_target_size(&mut self, _size: (u16, u16)) {}

    /// 画面内容的变化计数：内容每变一次加一。没变时会话直接跳过编码，省下整屏比较的 CPU。
    /// 计数必须对应最近一次 frame 交给会话的画面。采集线程再有新画面时，取走后才更新。
    /// 返回 `None` 表示来源不知道（合成画面、测试），会话每次都自己比较。
    fn change_seq(&self) -> Option<u64> {
        None
    }

    /// 采集这一秒的情况（帧数、读取耗时、尺寸、格式），诊断日志用；不知道时为 `None`。
    fn stats_line(&mut self) -> Option<String> {
        None
    }

    /// 登记“有新画面了”的通知：来源每交出一幅新画面就调一次 `wake`（可以在别的线程上调，不能阻塞），
    /// 会话马上去取、去编，不等下一个节拍。WebRTC 的桌面采集也是交来就编（采集回调直接进编码队列）。
    /// 不支持的来源不用管：会话照旧按节拍取。
    fn on_new_frame(&mut self, _wake: Arc<dyn Fn() + Send + Sync>) {}
}

/// 编码器、已排队的分片及补发缓存只属于同一屏幕和授权代。换代时一起结束。
struct PictureSource {
    inner: Box<dyn ScreenSource>,
    epoch: Option<u64>,
}

impl PictureSource {
    fn new(inner: Box<dyn ScreenSource>) -> Self {
        Self {
            epoch: inner.picture_epoch(),
            inner,
        }
    }

    fn current(&self) -> bool {
        self.epoch.is_some() && self.inner.picture_epoch() == self.epoch
    }

    fn frame(&mut self) -> Result<(Option<Frame>, Option<u64>), &'static str> {
        if !self.current() {
            return Err(STOPPED_BY_HOST);
        }
        let frame = self.inner.frame();
        // 桌面采集器在 frame 中换入新内容。先读计数会让静止后的首次唤醒晚一拍。
        let seq = self.inner.change_seq();
        self.current()
            .then_some((frame, seq))
            .ok_or(STOPPED_BY_HOST)
    }
}

/// 等下一个节拍，或者来源说有新画面了，先到先算。两者都不会丢：节拍错过了按 `Skip` 补一次，
/// `Notify::notify_one` 在没人等时留一张票，下次一等就到。
async fn tick_or_wake(
    ticker: &mut tokio::time::Interval,
    wake: &tokio::sync::Notify,
    scheduled: Option<Duration>,
) {
    let scheduled = async {
        match scheduled {
            Some(Duration::ZERO) => (),
            Some(delay) => tokio::time::sleep(delay).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = ticker.tick() => {}
        () = wake.notified() => {}
        () = scheduled => {}
    }
}

/// 起始码率（办公策略的值，为什么见 [`ContentPolicy::OFFICE`]）。
pub const DEFAULT_START_BPS: u64 = ContentPolicy::OFFICE.start_bps;
/// 码率上限（办公策略的值）。
pub const DEFAULT_MAX_BPS: u64 = ContentPolicy::OFFICE.max_bps;
/// 桌面仅支持独立 H.264 媒体轨，禁止运行时回退。
#[cfg(feature = "webrtc")]
pub const PEER_TOO_OLD: &str = "两端都需要支持 WebRTC H.264 的 PeerDesk 版本，请升级后重新连接";
#[cfg(not(feature = "webrtc"))]
/// 对方不支持到达报告时结束会话的原因（会话报告、日志里的原文；界面认“版本”这个词，见 `reason.rs`）。
pub const PEER_TOO_OLD: &str =
    "对方的 PeerDesk 版本太旧，不能连接：它不支持到达报告（TRANSPORT_CC），\
本机的码率控制必须靠它。请先把对方升级到最新版再连接";
pub use crate::stream::FRAME_DEADLINE_US;

/// 输入去向。M1 的系统输入注入实现这个接口。
pub trait InputSink: Send {
    /// 注入一个输入事件。
    fn inject(&mut self, event: &InputEvent);
}

// 画面任务在等待时也可能被取消。输入去向和按下记录一起归本次会话所有。
struct SessionInput {
    sink: Box<dyn InputSink>,
    keys: KeyState,
}

impl SessionInput {
    fn new(sink: Box<dyn InputSink>) -> Self {
        Self {
            sink,
            keys: KeyState::new(),
        }
    }

    fn inject(&mut self, event: &InputEvent) {
        self.keys.apply(event);
        self.sink.inject(event);
    }
}

impl Drop for SessionInput {
    fn drop(&mut self) {
        for event in self.keys.release_all() {
            self.sink.inject(&event);
        }
    }
}

/// 控制端被允许做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    /// 是否允许键鼠输入。关闭时只能看。
    pub input: bool,
    /// 是否允许向本机传文件。
    pub files: bool,
    /// 是否同步剪贴板。
    pub clipboard: bool,
    /// 是否允许控制端听本机的声音。
    pub audio: bool,
    /// 是否允许控制端使用终端（在本机起 shell）。默认关。
    pub terminal: bool,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            input: true,
            files: true,
            clipboard: true,
            audio: true,
            terminal: false,
        }
    }
}

fn visible_scale(view: (u16, u16), encoded: (u16, u16)) -> u16 {
    let ratio = |(w, h): (u16, u16)| u32::from(w.max(h));
    u16::try_from((ratio(encoded) * 1000 / ratio(view).max(1)).min(1000)).unwrap_or(1000)
}

/// 每秒观察实际发出的编码比例。由桌面端选择是否接收，独立于会话录制。
#[derive(Clone)]
pub struct PictureHook(pub Arc<dyn Fn(u16, u32, u32, u32) + Send + Sync>);

impl std::fmt::Debug for PictureHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PictureHook")
    }
}

/// 被控端会话的参数。
#[derive(Debug, Clone)]
pub struct HostOptions {
    /// 本机强制仅观看。优先于所有分项授权，普通控制端也只能接收画面。
    pub view_only: bool,
    /// 握手配置。其中的 `auth` 是要求的密码；`binding` 会被替换成这条连接的通道绑定。
    pub session: SessionConfig,
    /// 这些指纹的设备不需要密码。
    pub trusted: Vec<Fingerprint>,
    /// 权限。
    pub permissions: Permissions,
    /// 认证失败限制，跨会话共享。
    pub limiter: Arc<Mutex<Limiter>>,
    /// 起始码率（比特每秒）。
    pub start_bps: u64,
    /// 码率上限（比特每秒）。
    pub max_bps: u64,
    /// 帧率。
    pub fps: u32,
    /// 收到的文件放在哪个目录。
    pub recv_root: PathBuf,
    /// 本机剪贴板；`None` 表示不同步剪贴板。
    pub clipboard: Option<ClipboardHandle>,
    /// 本机声音来源；`None` 表示不提供声音。
    pub audio: Option<crate::audio::CaptureHandle>,
    /// 本机电脑名：握手时告诉控制端，显示在对方的设备列表里。空表示不发。
    pub name: String,
    /// 仅非 WebRTC 构建使用的发送节奏（实验，见 [`peerdesk_core::pacer`]）。默认关，环境变量 `PEERDESK_PACE=1` 打开。
    pub pacing: bool,
    /// 内容策略（帧率档位、QP 上限、大帧时限等，见 [`peerdesk_core::policy`]）。现在只有办公。
    pub policy: ContentPolicy,
    /// 会话记录（见 [`crate::recorder`]）：`None` 表示不记录。打不开时写日志说明原因，会话照常进行。
    pub record: Option<RecordSetup>,
    /// 可见分辨率比例、这一秒的新帧数、往返毫秒和码率 kbps。
    pub on_picture: Option<PictureHook>,
    /// 远程重启、关机（见 [`crate::power`]）：`None` 表示这个被控端做不了（命令行被控、测试），
    /// 握手时不声明 `Caps::POWER`。默认 `None`：只有随发布的客户端启动被控端的代码才会放进真的执行器。
    pub power: Option<PowerSetup>,
}

impl HostOptions {
    /// 常用默认值：没有免密码的设备，允许输入和文件，新的失败计数。
    #[must_use]
    pub fn new(session: SessionConfig, fps: u32, recv_root: PathBuf) -> Self {
        Self {
            view_only: false,
            session,
            trusted: Vec::new(),
            permissions: Permissions::default(),
            limiter: Arc::new(Mutex::new(Limiter::default())),
            start_bps: DEFAULT_START_BPS,
            max_bps: DEFAULT_MAX_BPS,
            fps,
            recv_root,
            clipboard: None,
            audio: None,
            name: String::new(),
            #[cfg(not(feature = "webrtc"))]
            pacing: peerdesk_core::pacer::enabled(),
            #[cfg(feature = "webrtc")]
            pacing: false,
            policy: ContentPolicy::OFFICE,
            record: None,
            on_picture: None,
            power: None,
        }
    }

    /// 只保留采集、显示和传输反馈。权限检查仍在接收路径执行，不依赖对端认出标记。
    fn restrict_to_picture(&mut self) {
        self.permissions = Permissions {
            input: false,
            files: false,
            clipboard: false,
            audio: false,
            terminal: false,
        };
        self.clipboard = None;
        self.audio = None;
        self.power = None;
        self.session.caps = self.session.caps.common(
            Caps::H264
                .with(Caps::RTC_H264)
                .with(Caps::H264_SAME_SOURCE)
                .with(Caps::FEC_RS)
                .with(Caps::VIEW_SIZE)
                .with(Caps::TRANSPORT_CC)
                .with(Caps::PROBE_TRAIN)
                .with(Caps::PROBE_ID),
        );
    }
}

/// 被控端会话的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReport {
    /// 本单元接入后最后真实远端完成快照；不是解码/显示的独立证明。
    pub peer_stage: Option<peerdesk_core::stage_feedback::Observation>,
    /// 媒体循环结束时最后发布帧的解码声明；不推断控制端是否已经呈现。
    pub last_decode: peerdesk_core::stage_feedback::receipt::LastDecode,
    /// 对端指纹。
    pub peer: Fingerprint,
    /// 选中的加密套件。
    pub suite: Option<Suite>,
    /// 发出的帧数。RTC 为最近一次原生采样的下界，首个样本前为 0。
    pub frames_sent: u32,
    /// 交给传输层的画面字节数（编码后，不含包头和纠错）。
    pub video_bytes: u64,
    /// 仅旧 QUIC 视频统计整帧重发，RTC 由 RTP 引擎逐包处理。
    pub frames_repaired: u32,
    /// 会话结束时的码率（比特每秒）。
    pub final_rate_bps: u64,
    /// 使用的码率控制参数名。
    pub profile: &'static str,
    /// 注入的输入事件数。
    pub input_events: u64,
    /// 因为没有权限而被丢弃的输入事件数。
    pub input_denied: u64,
    /// 无法解析而被丢弃的数据报数。
    pub bad_datagrams: u64,
    /// 收到的文件。
    pub files: Vec<FileResult>,
    /// 会话为什么结束。
    pub end: String,
    /// 业务追踪。
    pub trace: String,
}

/// 握手完成的会话：认证通过、用途已知，还没开始干活。
///
/// 被控端先握手（[`admit`]）、再按控制端这次要什么（[`Accepted::purpose`]）决定起什么：
/// 要画面就开屏幕采集、编码、声音、剪贴板、接收输入（[`Accepted::serve_picture`]）；
/// 只要终端或文件就什么都不开，只服务对应的流（[`Accepted::serve_quiet`]）。
pub struct Accepted {
    link: Arc<Link>,
    opts: HostOptions,
    session: Session,
    ctrl_send: quinn::SendStream,
    ctrl_rx: mpsc::Receiver<Control>,
    suite: Suite,
    caps: Caps,
    purpose: Purpose,
    tracer: Tracer,
    #[cfg(not(feature = "webrtc"))]
    trace: TraceId,
}

impl std::fmt::Debug for Accepted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Accepted")
            .field("purpose", &self.purpose)
            .field("caps", &self.caps)
            .finish_non_exhaustive()
    }
}

/// [`admit`] 的结果。
#[derive(Debug)]
pub enum Admission<T> {
    /// 握手完成。
    Accepted(Box<Accepted>, T),
    /// 本机现在做不了这次要的事（例如屏幕打不开），连接已经带着原因关闭，对方会看到“对方拒绝了连接：原因”。
    Refused(String),
}

impl Accepted {
    /// 控制端这次要什么。
    #[must_use]
    pub const fn purpose(&self) -> Purpose {
        self.purpose
    }
}

/// 握手并认证，不开屏幕、编码、声音、剪贴板（见 [`Accepted`]）。
///
/// `open` 在读到控制端的 Hello、回应之前调用，参数是它这次要什么：本机要为这次会话准备的东西
/// （要画面时打开屏幕和键鼠，返回 `Err(原因)` 就拒绝，和以前“屏幕打不开就在握手时拒绝”一样；
/// 不要画面时什么都不用开）放在返回的 `T` 里。
///
/// `open` 是异步的：被控端可以先结束同一控制端占着同一位置的旧连接、等它放开屏幕，再打开新的
/// （见 `gui/host_slots.rs`）。`link` 可以是共享的：被控端留一份，好在被替换时关掉它。
pub async fn admit<T, F>(
    link: impl Into<Arc<Link>>,
    mut opts: HostOptions,
    open: impl FnOnce(Purpose) -> F,
) -> Result<Admission<T>, NetError>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    if opts.fps == 0 {
        return Err(NetError::Protocol("帧率不能为 0"));
    }
    if opts.view_only {
        opts.restrict_to_picture();
    }
    let mut open = Some(open);
    let mut opened = None;
    let link: Arc<Link> = link.into();
    let trace = TraceId(opts.session.device_id);
    let mut tracer = Tracer::new(4096);
    let mut config = opts.session.clone();
    config.caps = crate::controller::picture_caps(config.caps);
    // 旧协议码率控制只有 frame-v1。环境变量 PEERDESK_ESTIMATOR 现在只剩一个用处：别的名字（尤其是已经删掉的
    // legacy、v1、gcc）要明确报错，不能悄悄当成 frame-v1 跑、让做对照实验的人拿到假结果。
    #[cfg(not(feature = "webrtc"))]
    if let Ok(name) = std::env::var("PEERDESK_ESTIMATOR") {
        peerdesk_core::estimator::EstimatorKind::parse(&name).map_err(NetError::Connect)?;
    }
    #[cfg(feature = "webrtc")]
    let local_caps = config.caps;
    config.binding = link.channel_binding()?;
    // 远程电源只在有执行器时才声明（没有执行器却声明了，控制端会显示一个永远被拒绝的按钮）
    config.caps = if opts.power.is_some() {
        config.caps.with(Caps::POWER)
    } else {
        Caps(config.caps.0 & !Caps::POWER.0)
    };
    if opts.trusted.contains(link.peer_fingerprint()) {
        config.auth = Auth::Open;
    }
    let needs_password = !matches!(config.auth, Auth::Open);
    let mut session = Session::host(config, trace);
    session.set_name(&opts.name);

    // 应用层握手：对端先打开控制流并发 Hello。
    let (mut ctrl_send, mut ctrl_recv) = tokio::time::timeout(HELLO_TIMEOUT, link.accept_stream())
        .await
        .map_err(|_| NetError::Timeout("等待控制流"))??;
    if read_kind(&mut ctrl_recv).await? != StreamKind::Control {
        link.close("protocol");
        return Err(NetError::Protocol("第一条流必须是控制流"));
    }
    let locked = !opts
        .limiter
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .allowed(link.now_wall());
    if needs_password && locked {
        // 失败次数过多：不进入密码交换，直接拒绝。
        let reject = Control::Reject {
            reason: RejectReason::Locked,
        };
        let _ = write_control(&mut ctrl_send, &reject).await;
        let _ = ctrl_send.finish();
        let _ = tokio::time::timeout(Duration::from_secs(1), link.closed()).await;
        link.close("locked");
        return Err(NetError::Connect("认证失败次数过多，暂时锁定".into()));
    }
    let (suite, caps) = loop {
        let mut msg = tokio::time::timeout(HELLO_TIMEOUT, read_control(&mut ctrl_recv))
            .await
            .map_err(|_| NetError::Timeout("等待握手消息"))??;
        // 不兼容的画面请求不能占用桌面、替换已有的会话或打开输入设备。
        #[cfg(feature = "webrtc")]
        if let Control::Hello { purpose, caps, .. } = &msg {
            if open.is_some() && purpose.picture() && !local_caps.common(*caps).rtc_h264() {
                link.close(PEER_TOO_OLD);
                return Err(NetError::Connect(PEER_TOO_OLD.into()));
            }
        }
        // 第一条 Hello：先看这次要什么、本机做不做得了，再回应
        if let (Control::Hello { purpose, .. }, Some(open)) = (&mut msg, open.take()) {
            // VIEW_ONLY 是被控端的决定，不能由 Hello 指定。拒绝混合用途和独立工具连接，
            // 不让它们占用现有会话的位置，也不打开输入或文件资源。
            if *purpose == Purpose::VIEW_ONLY || (opts.view_only && *purpose != Purpose::PICTURE) {
                let why = "被控端仅允许观看画面";
                link.close(why);
                return Ok(Admission::Refused(why.into()));
            }
            if opts.view_only {
                *purpose = Purpose::VIEW_ONLY;
            }
            match open(*purpose).await {
                Ok(ready) => opened = Some(ready),
                Err(why) => {
                    crate::note!(warn, "被控：拒绝 {}：{why}", link.remote_addr());
                    link.close(&why);
                    return Ok(Admission::Refused(why));
                }
            }
        }
        for reply in session.on_control(link.now(), &msg, &mut tracer)? {
            write_control(&mut ctrl_send, &reply).await?;
        }
        match session.state() {
            State::Established { suite, caps, .. } => break (*suite, *caps),
            State::Idle | State::HelloSent | State::AwaitAuth => {}
            State::Rejected(reason) => {
                if needs_password && *reason == RejectReason::Unauthorized {
                    let mut limiter = opts.limiter.lock().unwrap_or_else(PoisonError::into_inner);
                    limiter.failure(link.now_wall());
                }
                let _ = ctrl_send.finish();
                // 让拒绝消息送达后再关闭。
                let _ = tokio::time::timeout(Duration::from_secs(1), link.closed()).await;
                link.close("rejected");
                return Err(NetError::Connect(format!(
                    "会话未建立：{}",
                    crate::reason::reject_text(*reason)
                )));
            }
            State::Closed => {
                link.close("closed");
                return Err(NetError::Connect("对端在握手阶段结束了会话".into()));
            }
        }
    };
    // 仅画面会话要求相应的媒体协议，文件和终端不受影响。
    let purpose = session.peer_purpose();
    #[cfg(feature = "webrtc")]
    let video_supported = caps.rtc_h264();
    #[cfg(not(feature = "webrtc"))]
    let video_supported = caps.has(Caps::TRANSPORT_CC);
    if purpose.picture() && !video_supported {
        let reject = Control::Reject {
            reason: RejectReason::Version,
        };
        let _ = write_control(&mut ctrl_send, &reject).await;
        let _ = ctrl_send.finish();
        let _ = tokio::time::timeout(Duration::from_secs(1), link.closed()).await;
        link.close("peer-too-old");
        return Err(NetError::Connect(PEER_TOO_OLD.into()));
    }
    link.set_peer_caps(caps);
    if needs_password {
        opts.limiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .success();
    }
    let ctrl_rx = control_reader(ctrl_recv);
    // 到这里一定读到过 Hello（否则握不成手），`open` 一定调用过
    let ready = opened.ok_or(NetError::Protocol("握手完成了但没有读到 Hello"))?;
    Ok(Admission::Accepted(
        Box::new(Accepted {
            link,
            opts,
            session,
            ctrl_send,
            ctrl_rx,
            suite,
            caps,
            purpose,
            tracer,
            #[cfg(not(feature = "webrtc"))]
            trace,
        }),
        ready,
    ))
}

/// 在一条已建立的连接上运行被控端会话，直到任一方结束。
///
/// 控制端这次要画面（默认）时用 `source` 和 `sink` 出画面、收输入；只要终端或文件时它们不会被用到
/// （不会向 `source` 要一帧，也不会向 `sink` 注入任何事件）。
pub async fn serve(
    link: Link,
    opts: HostOptions,
    source: Box<dyn ScreenSource>,
    sink: Box<dyn InputSink>,
) -> Result<HostReport, NetError> {
    match admit(link, opts, |_| std::future::ready(Ok::<(), String>(()))).await? {
        Admission::Accepted(accepted, ()) if accepted.purpose().picture() => {
            accepted.serve_picture(source, sink).await
        }
        Admission::Accepted(accepted, ()) => accepted.serve_quiet().await,
        Admission::Refused(why) => Err(NetError::Connect(why)),
    }
}

impl Accepted {
    /// 提供画面、收键鼠输入、收文件，直到任一方结束。
    pub async fn serve_picture(
        self,
        source: Box<dyn ScreenSource>,
        sink: Box<dyn InputSink>,
    ) -> Result<HostReport, NetError> {
        if !self.purpose.picture() {
            return Err(NetError::Protocol("这次会话没有申请画面"));
        }
        #[cfg(feature = "webrtc")]
        {
            native::serve(self, source, sink).await
        }
        #[cfg(not(feature = "webrtc"))]
        {
            legacy::serve(self, source, sink).await
        }
    }
}

/// 文件、文件管理、终端、电源这几种流的服务所需：都不依赖画面，画面会话和不要画面的会话共用。
struct ToolContext {
    remote: Fingerprint,
    /// 收到的文件放哪。
    root: PathBuf,
    /// 是否允许文件传输和文件管理（两者共用一个开关）。
    files: bool,
    /// 是否允许终端。
    #[cfg(feature = "terminal")]
    terminal: bool,
    /// 对端设备（终端会话按设备记）。
    #[cfg(feature = "terminal")]
    device: String,
    caps: Caps,
    /// 远程重启、关机的执行器和开关（没有就拒绝）。
    power: Option<PowerSetup>,
    /// 是否允许对方操作键鼠：重启、关机要求有这个权限。
    input: bool,
    /// 对端指纹的前 8 位（电源操作写日志用）。
    peer: String,
}

impl ToolContext {
    fn new(opts: &HostOptions, link: &Link, caps: Caps) -> Self {
        // 没有终端功能的构建里这个参数没有用到
        Self {
            remote: *link.peer_fingerprint(),
            root: opts.recv_root.clone(),
            files: opts.permissions.files,
            #[cfg(feature = "terminal")]
            terminal: opts.permissions.terminal,
            #[cfg(feature = "terminal")]
            device: crate::identity::to_hex(link.peer_fingerprint()),
            caps,
            power: opts.power.clone(),
            input: opts.permissions.input,
            peer: crate::identity::to_hex(link.peer_fingerprint())
                .get(..8)
                .unwrap_or_default()
                .to_owned(),
        }
    }
}

/// 服务一条文件、文件管理、终端或电源的流（权限在这里检查）。
async fn serve_tool_stream(
    kind: StreamKind,
    mut send: quinn::SendStream,
    recv: quinn::RecvStream,
    tools: &ToolContext,
) -> Result<Vec<FileResult>, NetError> {
    match kind {
        StreamKind::File if !tools.files => {
            let abort = FileMsg::Abort {
                reason: "file transfer not permitted".into(),
            };
            let _ = write_file_msg(&mut send, &abort).await;
            let _ = send.finish();
            Err(NetError::Protocol("没有文件传输权限"))
        }
        StreamKind::File => receive_files(send, recv, &tools.root, tools.caps).await,
        // 文件管理：和文件传输用同一个权限开关
        StreamKind::Browse => {
            crate::browse::serve_for(
                send,
                recv,
                tools.files,
                &crate::files::Progress::default(),
                tools.caps,
                Some(tools.remote),
            )
            .await
        }
        #[cfg(feature = "terminal")]
        StreamKind::Terminal => {
            crate::term::serve(send, recv, tools.terminal, &tools.device).await?;
            Ok(Vec::new())
        }
        #[cfg(not(feature = "terminal"))]
        StreamKind::Terminal => Err(NetError::Protocol("这个构建没有终端功能")),
        // 远程重启、关机：权限、开关、等待、执行都在 `power::serve`
        StreamKind::Power => {
            crate::power::serve(
                send,
                recv,
                tools.power.as_ref(),
                tools.caps.has(Caps::POWER),
                tools.input,
                &tools.peer,
            )
            .await?;
            Ok(Vec::new())
        }
        StreamKind::Control
        | StreamKind::Signal
        | StreamKind::Crash
        | StreamKind::Update
        | StreamKind::SessionLog
        | StreamKind::QualityLog
        | StreamKind::Clipboard
        | StreamKind::Audio
        | StreamKind::View => Err(NetError::Protocol("这条流不是文件或终端")),
    }
}

/// 等进行中的文件传输收尾，收集结果。
async fn drain_file_tasks(
    tasks: Vec<JoinHandle<Result<Vec<FileResult>, NetError>>>,
) -> Vec<FileResult> {
    let mut files = Vec::new();
    for task in tasks {
        if let Ok(Ok(Ok(results))) = tokio::time::timeout(FILE_DRAIN_TIMEOUT, task).await {
            files.extend(results);
        }
    }
    files
}

impl Accepted {
    /// 不要画面的会话（只要终端或文件）：什么都不开——没有屏幕采集、编码、声音、剪贴板、码率控制，
    /// 不发一个视频数据报，不收键鼠输入（最小权限：只开终端的会话动不了鼠标）；
    /// 只服务文件、文件管理、终端的流，权限照常检查，而且只服务这次要的那几样。
    ///
    /// 省的不只是被控端的 CPU 和显卡：走中继时，每路画面都是中继带宽的成本，这样的会话几乎不花流量。
    pub async fn serve_quiet(self) -> Result<HostReport, NetError> {
        self.serve_quiet_until(std::future::pending()).await
    }

    /// 同 [`Accepted::serve_quiet`]，`stop` 完成时（例如本机用户要断开这个控制端）带着 Bye 干净地结束。
    pub async fn serve_quiet_until(
        self,
        stop: impl std::future::Future<Output = ()>,
    ) -> Result<HostReport, NetError> {
        tokio::pin!(stop);
        let Accepted {
            link,
            opts,
            mut session,
            mut ctrl_send,
            mut ctrl_rx,
            suite,
            caps,
            mut tracer,
            purpose,
            #[cfg(not(feature = "webrtc"))]
                trace: _,
        } = self;
        crate::note!(
            info,
            "被控：这次会话没有画面（{}），不开屏幕采集和编码",
            purpose_text(purpose)
        );
        let tools = Arc::new(ToolContext::new(&opts, &link, caps));
        let mut receiver = InputReceiver::new();
        let (mut input_denied, mut bad_datagrams) = (0u64, 0u64);
        let mut file_tasks: Vec<JoinHandle<Result<Vec<FileResult>, NetError>>> = Vec::new();
        let end = loop {
            tokio::select! {
                biased;
                datagram = link.recv() => match datagram {
                    Ok((header, payload)) => match header.channel {
                        // 输入：数一数，不注入、不确认。正常的控制端在这种会话里不会发。
                        Channel::Input => match receiver.on_packet(&payload) {
                            Ok(events) => {
                                input_denied = input_denied
                                    .saturating_add(u64::try_from(events.len()).unwrap_or(u64::MAX));
                            }
                            Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                        },
                        // 画面的反馈、状态：没有画面，不用理会
                        Channel::Control => {}
                        Channel::Cursor | Channel::Video | Channel::Clipboard | Channel::File | Channel::Audio => {
                            bad_datagrams = bad_datagrams.saturating_add(1);
                        }
                    },
                    Err(NetError::Closed(why)) => break why,
                    Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                },
                stream = link.accept_stream() => match stream {
                    Ok((send, mut recv)) => {
                        let tools = Arc::clone(&tools);
                        let data_link = Arc::clone(&link);
                        let allow_clip = purpose.has(Purpose::FILES) && opts.permissions.clipboard
                            && !opts.view_only && caps.has(Caps::CLIPBOARD);
                        let allow_files = opts.permissions.files && caps.has(Caps::FILE_BROWSE);
                        file_tasks.push(tokio::spawn(async move {
                            let kind = read_kind(&mut recv).await?;
                            if kind == StreamKind::Clipboard && allow_clip {
                                crate::clipsync::channel::accept_data(data_link,send,recv,allow_files).await?;
                                return Ok(Vec::new());
                            }
                            let wanted = match kind {
                                StreamKind::File | StreamKind::Browse => Some(Purpose::FILES),
                                StreamKind::Terminal => Some(Purpose::TERMINAL),
                                StreamKind::Control
                                | StreamKind::Signal
                                | StreamKind::Crash
                                | StreamKind::Update
                                | StreamKind::SessionLog | StreamKind::QualityLog
                                | StreamKind::Clipboard
                                | StreamKind::Audio
                                | StreamKind::View
                                // 重启、关机要有键鼠权限，只在远程画面里提供（设备列表上直接重启以后再做）
                                | StreamKind::Power => None,
                            };
                            match wanted {
                                Some(need) if purpose.has(need) => {
                                    serve_tool_stream(kind, send, recv, &tools).await
                                }
                                Some(_) => Err(NetError::Protocol("这次会话没有要这项功能")),
                                None => Err(NetError::Protocol("这次会话没有画面，不提供画面、声音、剪贴板、重启和关机")),
                            }
                        }));
                    }
                    Err(e) => break e.to_string(),
                },
                msg = ctrl_rx.recv() => match msg {
                    Some(Control::Ping { nonce }) => {
                        if let Err(e) = write_control(&mut ctrl_send, &Control::Pong { nonce }).await {
                            break e.to_string();
                        }
                    }
                    Some(Control::Bye) => break crate::reason::PEER_ENDED.to_owned(),
                    None => break link.lost_reason().unwrap_or_else(|| crate::reason::PEER_ENDED.to_owned()),
                    Some(
                        Control::Hello { .. }
                        | Control::Accept { .. }
                        | Control::Reject { .. }
                        | Control::Pong { .. }
                        | Control::AuthStart { .. }
                        | Control::AuthProof { .. }
                        | Control::PowerRequest { .. }
                        | Control::PowerReply { .. },
                    ) => {}
                },
                () = &mut stop => break STOPPED_BY_HOST.to_owned(),
            }
        };
        let end = if link.peer_quit() {
            crate::node::END_PEER_QUIT.to_owned()
        } else {
            end
        };
        let bye = session.close(link.now(), &mut tracer);
        let _ = write_control(&mut ctrl_send, &bye).await;
        let _ = ctrl_send.finish();
        let files = drain_file_tasks(file_tasks).await;
        link.close("bye");
        Ok(HostReport {
            peer_stage: None,
            last_decode: peerdesk_core::stage_feedback::receipt::LastDecode::NoFrame,
            peer: *link.peer_fingerprint(),
            suite: Some(suite),
            frames_sent: 0,
            video_bytes: 0,
            frames_repaired: 0,
            final_rate_bps: 0,
            profile: "无画面",
            input_events: 0,
            input_denied,
            bad_datagrams,
            files,
            end,
            trace: tracer.dump(),
        })
    }
}

/// 不要画面的会话被本机主动断开时的结束原因。
pub const STOPPED_BY_HOST: &str = "本机断开了这次连接";

/// 这次会话要什么，给日志和被控端界面看。
#[must_use]
pub fn purpose_text(purpose: Purpose) -> &'static str {
    if purpose == Purpose::VIEW_ONLY {
        return "仅观看";
    }
    match (
        purpose.picture(),
        purpose.has(Purpose::TERMINAL),
        purpose.has(Purpose::FILES),
    ) {
        (true, _, _) => "远程控制",
        (false, true, true) => "终端和文件",
        (false, true, false) => "终端",
        (false, false, _) => "文件",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_diagnostics_measure_the_visible_size_including_portrait_and_small_windows() {
        use peerdesk_core::scale::fit;
        let fit_size = fit((2560, 1440), Some((1280, 720)));
        assert_eq!(visible_scale(fit_size, (1280, 720)), 1000);
        assert_eq!(visible_scale(fit_size, (640, 360)), 500);
        assert_eq!(visible_scale((900, 1600), (450, 800)), 500);
        assert_eq!(visible_scale((640, 360), (1280, 720)), 1000);
    }

    #[test]
    fn first_capture_after_idle_carries_the_new_sequence() {
        // 与 ScreenCapture 一致，只有 frame 取得新内容时才更新已取序号。
        struct Desktop {
            latest: Arc<std::sync::atomic::AtomicU64>,
            sampled: u64,
        }
        impl ScreenSource for Desktop {
            fn frame(&mut self) -> Option<Frame> {
                self.sampled = self.latest.load(std::sync::atomic::Ordering::Relaxed);
                Some(Frame::rgb(peerdesk_core::screen::Screen::new(16, 16, 0)))
            }
            fn change_seq(&self) -> Option<u64> {
                Some(self.sampled)
            }
        }
        let latest = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let mut source = PictureSource::new(Box::new(Desktop {
            latest: latest.clone(),
            sampled: 1,
        }));
        assert_eq!(source.frame().map(|(_, seq)| seq), Ok(Some(1)));
        latest.store(2, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            source.frame().map(|(_, seq)| seq),
            Ok(Some(2)),
            "点击唤醒这一轮即应看到变化"
        );
        assert_eq!(
            source.frame().map(|(_, seq)| seq),
            Ok(Some(2)),
            "下一拍不应再报一次"
        );
    }

    #[test]
    fn capture_rejects_a_new_screen_or_revocation_even_at_end_of_input() {
        struct Switching(Option<u64>);
        impl ScreenSource for Switching {
            fn frame(&mut self) -> Option<Frame> {
                self.0 = self.0.and_then(|n| n.checked_add(1));
                None
            }

            fn picture_epoch(&self) -> Option<u64> {
                self.0
            }
        }
        for epoch in [Some(0), Some(u64::MAX), None] {
            let mut source = PictureSource::new(Box::new(Switching(epoch)));
            assert_eq!(source.current(), epoch.is_some());
            assert!(source.frame().is_err());
            assert!(!source.current());
        }
    }

    #[test]
    fn picture_only_keeps_h264_without_granting_audio() {
        let cfg = SessionConfig {
            device_id: 1,
            region: String::new(),
            caps: Caps::H264
                .with(Caps::H264_SAME_SOURCE)
                .with(Caps::AUDIO)
                .with(Caps::RTC_H264),
            policy: peerdesk_core::crypto::Policy::recommended(),
            auth: Auth::Open,
            binding: Vec::new(),
        };
        let mut opts = HostOptions::new(cfg, 30, PathBuf::new());
        opts.restrict_to_picture();
        assert_eq!(
            opts.session.caps.h264_proof(),
            Some(peerdesk_core::temporal::ProofFormat::StationaryBand)
        );
        assert!(opts.session.caps.rtc_h264());
        assert!(!opts.session.caps.has(Caps::AUDIO));
        assert!(!opts.permissions.audio);
    }

    #[test]
    fn restricted_sessions_are_labeled_separately_from_control() {
        assert_eq!(purpose_text(Purpose::VIEW_ONLY), "仅观看");
        assert_eq!(purpose_text(Purpose::PICTURE), "远程控制");
    }

    #[test]
    fn cancelling_a_picture_releases_only_its_still_held_inputs() {
        use std::future::Future;
        use std::sync::mpsc;
        use std::task::{Context, Waker};

        struct RecordingInput(mpsc::Sender<InputEvent>);
        impl InputSink for RecordingInput {
            fn inject(&mut self, event: &InputEvent) {
                let _ = self.0.send(event.clone());
            }
        }

        let run = |events: Vec<InputEvent>, cancel: bool| {
            let (tx, rx) = mpsc::channel();
            let sink = RecordingInput(tx);
            let mut task = Box::pin(async move {
                let mut input = SessionInput::new(Box::new(sink));
                for event in &events {
                    input.inject(event);
                }
                if cancel {
                    std::future::pending::<()>().await;
                }
                drop(input);
            });
            let mut cx = Context::from_waker(Waker::noop());
            assert_eq!(task.as_mut().poll(&mut cx).is_pending(), cancel);
            drop(task);
            rx.try_iter().collect::<Vec<_>>()
        };
        let key = |down| InputEvent::Key { code: 0xe0, down };
        let button = |down| InputEvent::MouseButton { button: 0, down };
        for cancel in [true, false] {
            let pressed = vec![key(true), key(true), button(true)];
            let mut expected = pressed.clone();
            expected.extend([key(false), button(false)]);
            assert_eq!(run(pressed, cancel), expected);

            let released = vec![key(true), button(true), InputEvent::ReleaseAll];
            assert_eq!(run(released.clone(), cancel), released);
            assert!(run(Vec::new(), cancel).is_empty());
        }
    }
}
