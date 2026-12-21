//! 控制端的一次会话：握手，接收并重组画面，发送输入，发送文件。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::crypto::Suite;
use peerdesk_core::file::FileMeta;
use peerdesk_core::frame::Picture;
use peerdesk_core::input::{InputEvent, InputSender};
use peerdesk_core::media::DecodeJob;
use peerdesk_core::proto::{Caps, Channel, Control, Purpose};
use peerdesk_core::record::ViewResult;
use peerdesk_core::screen::Screen;
use peerdesk_core::session::{Session, SessionConfig, State};
use peerdesk_core::trace::{Stage, TraceId, Tracer};
use peerdesk_core::video::VideoDecoder;
use peerdesk_core::Time;
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

use crate::files::{send_files, FileResult};
use crate::host_record::{end_reason, wall_now_us};
use crate::stream::{
    control_reader, read_control, write_control, write_kind, StreamKind, HELLO_TIMEOUT,
};
use crate::view_record::{view_frame, ViewJournal, ViewParams};
use crate::{Fingerprint, Link, NetError};

#[cfg(not(feature = "webrtc"))]
#[path = "controller/legacy.rs"]
mod video;
#[cfg(feature = "webrtc")]
mod video;

/// 只声明当前构建使用的媒体协议。音频、剪贴板和文件等业务能力保持独立。
pub(crate) fn picture_caps(caps: Caps) -> Caps {
    caps.advertise_rtc(cfg!(feature = "webrtc"))
}

/// 输入包的重发间隔：有未确认的事件时按这个间隔重发。
const INPUT_RESEND: Duration = Duration::from_millis(20);
/// 这么久一个包都没收到就认为网络断了（QUIC 保活每 2 秒一次，正常时不会这么久没包），
/// 不等 10 秒的空闲超时，好让界面尽快显示“网络重连中”并换通道。
const SILENCE_LOST_US: u64 = 3_000_000;

/// 仅首屏使用，在解码线程检查当前码流。放行后丢弃，后续不再检查。
pub type StartupProbe = Box<dyn FnMut(&DecodeJob) -> bool + Send>;

/// 一幅已解码的候选图。received 是原生回调的本地到达时间，尚未上屏。
#[cfg(feature = "webrtc")]
#[derive(Debug, Clone, Copy)]
pub struct RealtimePicture<'a> {
    pub frame_id: u32,
    pub picture: &'a Picture,
    pub source: Option<u64>,
    pub inputs: Option<u32>,
    pub received: std::time::Instant,
    pub burst: bool,
}

/// 画面去向。窗口显示实现这个接口。
pub trait ScreenSink: Send {
    /// 认证后由被控端声明的限制。每条新连接单独通知，独立于本地暂停输入。
    fn host_view_only(&mut self, _restricted: bool) {}

    /// 新的实时播放会话。无须等待旧版首屏质量门槛，先清掉上一代的待显示帧。
    fn begin_realtime(&mut self) {}

    /// 本地刚发起输入。仅用于显示调度，重发和对端确认不重复通知。
    #[cfg(feature = "webrtc")]
    fn local_input(&mut self) {}

    /// 在同一次调用中交出这次刷新可选的两张图。积压到三张时只保留最新图并设置 burst。
    /// 没有刷新时钟的接收端直接使用最新图。
    #[cfg(feature = "webrtc")]
    fn deliver_realtime(
        &mut self,
        _older: Option<RealtimePicture<'_>>,
        latest: RealtimePicture<'_>,
        ready: bool,
    ) {
        self.deliver(latest.frame_id, ready, latest.picture);
    }

    /// 默认直接呈现。需要等待的窗口只缓存最新候选，不阻塞解码和反馈。
    fn startup_probe(&self) -> Option<StartupProbe> {
        None
    }

    /// 同一个帧号贯穿发送记录、解码、输入响应和窗口取图。无需诊断的接收端沿用原接口。
    fn deliver(&mut self, _frame_id: u32, ready: bool, picture: &Picture) {
        if ready {
            self.present(picture);
        } else {
            self.preview(picture);
        }
    }

    /// 还未达到首屏条件的候选。
    fn preview(&mut self, picture: &Picture) {
        self.present(picture);
    }

    /// 画面有更新。`picture` 是解码器给的格式（NV12 或 RGB）：界面把 NV12 交给显卡转颜色。
    fn present(&mut self, picture: &Picture);
}

/// 要上传的文件。
#[derive(Debug, Clone)]
pub struct Upload {
    /// 本地根目录。
    pub root: PathBuf,
    /// 根目录下要发送的文件。
    pub files: Vec<FileMeta>,
}

/// 控制端会话的参数。
#[derive(Debug, Clone)]
pub struct ControllerOptions {
    /// 握手配置。
    pub session: SessionConfig,
    /// 一帧从首个分片到收齐允许的最长时间（微秒）。
    pub deadline_us: u64,
    /// 会话时长上限；`None` 表示一直运行到对端结束。到时间后仍会等上传完成。
    pub duration: Option<Duration>,
    /// 本机剪贴板；`None` 表示不同步剪贴板。双方都协商出剪贴板能力时才同步。
    pub clipboard: Option<crate::clipsync::ClipboardHandle>,
    /// 握手完成时调用，参数是被控端 Accept 里的能力（含被控端的系统，见 `Caps::os`）
    /// 和被控端的电脑名（老版本为空）。
    pub on_established: Option<EstablishedHook>,
    /// 声音：去向和开关；`None` 表示本机不播放声音。对方不支持声音（老版本）时开关无效。
    pub audio: Option<crate::audio::AudioOut>,
    /// 每秒报告一次链路质量（界面显示网络状况用）。
    pub on_quality: Option<QualityHook>,
    /// 握手完成后交出这条连接（文件管理在上面开浏览流），会话结束时交出 `None`。
    pub on_link: Option<LinkHook>,
    /// 显示画面的区域（像素，0×0 表示不限）：变了就告诉被控端，被控端按这个大小编码。
    /// 对方不支持（老版本）时不发。
    pub view: Option<tokio::sync::watch::Receiver<(u16, u16)>>,
    /// 会话记录（见 [`crate::recorder`]）：`None` 表示不记录。打不开时写日志说明原因，会话照常进行。
    pub record: Option<crate::recorder::ViewRecordSetup>,
    /// H.264 解码器从哪来：`None` 用默认的（桌面：本系统的硬件解码器优先，OpenH264 兜底）；
    /// 手机端传系统的解码器（Android 的 MediaCodec，见 `docs/research/R-android.md`）。
    pub decoder: Option<DecoderFactory>,
}

/// 造 H.264 解码器的函数（见 [`ControllerOptions::decoder`]）。每次会话造一个。
#[derive(Clone)]
pub struct DecoderFactory(
    pub Arc<dyn Fn() -> Result<Box<dyn VideoDecoder>, NetError> + Send + Sync>,
);

impl std::fmt::Debug for DecoderFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DecoderFactory")
    }
}

/// 默认的 H.264 解码器：本系统的硬件解码器优先，出错时改用 OpenH264。
#[cfg(feature = "soft")]
fn default_h264_decoder() -> Result<Box<dyn VideoDecoder>, NetError> {
    Ok(Box::new(peerdesk_media::AutoH264Decoder::new()?))
}

/// 没带 OpenH264 的构建（手机端）没有默认解码器：调用方必须通过 [`ControllerOptions::decoder`] 提供，
/// 没提供就明确报错，不静默换成别的编码。
#[cfg(not(feature = "soft"))]
fn default_h264_decoder() -> Result<Box<dyn VideoDecoder>, NetError> {
    Err(NetError::Connect(
        "这个版本没有自带 H.264 解码器，要由调用方提供（手机端用系统解码器）".to_owned(),
    ))
}

/// 交出连接的回调（见 [`ControllerOptions::on_link`]）。
#[derive(Clone)]
pub struct LinkHook(pub Arc<dyn Fn(Option<Arc<Link>>) + Send + Sync>);

impl std::fmt::Debug for LinkHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LinkHook")
    }
}

/// 会话结束（任何路径）时告诉界面连接没了。
struct LinkGone(Option<LinkHook>);

impl Drop for LinkGone {
    fn drop(&mut self) {
        if let Some(hook) = &self.0 {
            (hook.0)(None);
        }
    }
}

/// 每秒报告一次的链路质量和两端的状态（“详情”面板显示）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinkQuality {
    /// 媒体往返时间（毫秒），不可测时为 u32::MAX。
    pub rtt_ms: u32,
    /// 接收端测得的丢包率（千分比），不可测时为 u16::MAX。
    pub loss_permille: u16,
    /// 排队延迟（毫秒），不可测时为 u32::MAX。
    pub queue_ms: u32,
    /// RTC 为可证实的每秒新源帧数，其他构建为这一秒已提交的帧数。
    pub fps: u32,
    /// 这一秒“操作到画面”的中位数（毫秒）；没有操作时为 `None`。对方支持帧上带输入序号
    /// （[`Caps::INPUT_STAMP`]）时是“发出操作到显示第一幅带上它的画面”，否则是旧算法（见下一项）。
    pub reaction_ms: Option<u32>,
    /// 旧算法：这一秒“按键或点击到下一幅画面”的中位数（毫秒）。画面静止时被控端也在出帧（补清晰），
    /// 下一幅画面多半是操作生效之前采的，所以这个数偏小；留着只为和新算法对照。
    pub reaction_next_frame_ms: Option<u32>,
    /// 这一秒收到的画面码率（kbps）。
    pub recv_kbps: u32,
    /// 这次会话到现在一共收到的画面字节（访问的计数、关窗口时的汇总从这里取）。
    pub video_bytes: u64,
    /// 这一秒最慢的一次解码（毫秒）。
    pub decode_ms: u32,
    /// 显示的画面分辨率。
    pub width: u16,
    /// 显示的画面分辨率。
    pub height: u16,
    /// 本机到路由器的往返（毫秒）；测不出来时为 `None`。
    pub router_ms: Option<u32>,
    /// 本机的解码器。
    pub decoder: String,
    /// 媒体引擎或纠错方式（"WebRTC"、"RS" 或 "XOR"）。
    pub fec: &'static str,
    /// 被控端最近一次发来的状态（老版本不发）。
    pub host: Option<peerdesk_core::stats::HostStats>,
}

impl LinkQuality {
    /// 有确切来源的媒体往返时间。
    #[must_use]
    pub fn measured_rtt_ms(&self) -> Option<u32> {
        (self.rtt_ms != u32::MAX).then_some(self.rtt_ms)
    }

    /// 不用业务 QUIC 的丢包率代替媒体路径。
    #[must_use]
    pub fn measured_loss_permille(&self) -> Option<u16> {
        (self.loss_permille <= 1000).then_some(self.loss_permille)
    }

    /// 不用业务 QUIC 的发送队列代替媒体路径。
    #[must_use]
    pub fn measured_queue_ms(&self) -> Option<u32> {
        (self.queue_ms != u32::MAX).then_some(self.queue_ms)
    }
}

/// 链路质量的回调。
#[derive(Clone)]
pub struct QualityHook(pub Arc<dyn Fn(LinkQuality) + Send + Sync>);

impl std::fmt::Debug for QualityHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QualityHook")
    }
}

/// 握手完成时的回调。
#[derive(Clone)]
pub struct EstablishedHook(pub Arc<OnEstablished>);

/// 握手完成回调的签名：被控端的能力和电脑名。
pub type OnEstablished = dyn Fn(Caps, &str) + Send + Sync;

impl std::fmt::Debug for EstablishedHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EstablishedHook")
    }
}

/// 按键或点击之后这么久还没有新画面，就不算这一次（多半是操作没有改变画面）。
const REACTION_LIMIT_US: u64 = peerdesk_core::reaction::REACTION_LIMIT_US;

/// 一组操作延迟的中位数和最大值（毫秒）。
fn reaction_summary(v: &[u64]) -> (u64, u64) {
    let mut v = v.to_vec();
    v.sort_unstable();
    let median = v.get(v.len() / 2).copied().unwrap_or(0);
    let max = v.last().copied().unwrap_or(0);
    (median / 1000, max / 1000)
}

/// 统计日志的间隔。
const STATS_EVERY: Duration = Duration::from_secs(1);

/// 控制端会话的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerReport {
    /// 阶段观测实际提交的应用协议字节（含20B头，合并时只算新增部分）。
    pub stage_added_wire_bytes: u64,
    /// 对端指纹。
    pub peer: Fingerprint,
    /// 选中的加密套件。
    pub suite: Suite,
    /// 完整收到的帧数。RTC 统计交给界面的输出，包括同源补清。
    pub frames_delivered: u64,
    /// 旧 QUIC 重组中超时或被新帧取代而作废的帧数，RTC 不计。
    pub frames_expired: u64,
    /// 收到的画面字节数。
    pub video_bytes: u64,
    /// 旧解码线程的错误帧数，RTC 不计。
    pub bad_frames: u64,
    /// 旧 QUIC 分片纠错恢复计数，RTC 不计。
    pub recovered: u64,
    /// 会话结束时解码器里的画面；一帧都没收到时为 `None`。
    pub screen: Option<Screen>,
    /// 无法解析而被丢弃的数据报数。
    pub bad_datagrams: u64,
    /// 发出的输入事件数。
    pub input_sent: u64,
    /// 会话结束时还没被确认的输入事件数。
    pub input_unacked: usize,
    /// 上传的文件。
    pub files: Vec<FileResult>,
    /// 上传实际发送的字节数。
    pub file_bytes: u64,
    /// 会话结束时业务 QUIC 的往返延迟估计。
    pub rtt: Duration,
    /// 业务链路的字节数加上最近一次媒体统计值，媒体末尾可能尚未采样。
    pub wire_bytes: (u64, u64),
    /// 会话为什么结束。
    pub end: String,
    /// 业务追踪。
    pub trace: String,
    /// 握手后到首次调用 present 的时间。窗口自行放行的超时预览由窗口单独计时。
    pub first_frame: Option<Duration>,
    /// 显示第一幅画面之后，相邻两次画面更新最长隔了多久（停下时画面不变也算在内，看卡顿要结合场景）。
    pub max_gap: Duration,
}

/// 协议专属的投递证据跟随帧一起传递，避免取到上一次或未来的时间戳。
struct Output {
    id: u32,
    ready: bool,
    result: Result<Option<Picture>, peerdesk_core::Error>,
    decode_us: u64,
    first_packet: Option<Time>,
    receipt: video::Receipt,
}

struct Submission {
    id: u32,
    #[cfg(not(feature = "webrtc"))]
    at: Time,
    submitted: Time,
    decode_us: u64,
    present_us: u64,
    delivered: bool,
    ready: bool,
}

#[derive(Default)]
struct Totals {
    stage_added_wire_bytes: u64,
    frames_delivered: u64,
    frames_expired: u64,
    video_bytes: u64,
    bad_frames: u64,
    recovered: u64,
    reactions: Vec<u64>,
}

/// 控制端的握手：开控制流、发 Hello、（密码交换）、等 Accept 或 Reject。
async fn handshake(
    link: &Arc<Link>,
    session: &mut Session,
    tracer: &mut Tracer,
) -> Result<(quinn::SendStream, quinn::RecvStream, Suite, Caps), NetError> {
    // 握手阶段对端拒绝时（例如屏幕暂时打不开）会带着原因关闭连接；流上的错误只有“连接断了”，
    // 换成对端给的原因（也不算网络断开，不用重连）。
    let refused = |e: NetError| match link.refused_reason() {
        Some(why) => NetError::Connect(format!("对方拒绝了连接：{why}")),
        None => e,
    };
    let (mut ctrl_send, mut ctrl_recv) = link.open_stream().await.map_err(refused)?;
    write_kind(&mut ctrl_send, StreamKind::Control)
        .await
        .map_err(refused)?;
    let hello = session.hello(link.now(), tracer)?;
    write_control(&mut ctrl_send, &hello)
        .await
        .map_err(refused)?;
    let (suite, caps) = loop {
        let msg = tokio::time::timeout(HELLO_TIMEOUT, read_control(&mut ctrl_recv))
            .await
            .map_err(|_| NetError::Timeout("等待握手应答"))?
            .map_err(refused)?;
        let replies = match session.on_control(link.now(), &msg, tracer) {
            Ok(replies) => replies,
            Err(e) => {
                link.close("protocol");
                return Err(e.into());
            }
        };
        for reply in &replies {
            write_control(&mut ctrl_send, reply).await?;
        }
        match session.state() {
            State::Established { suite, caps, .. } => break (*suite, *caps),
            State::HelloSent | State::AwaitAuth => {}
            State::Rejected(reason) => {
                link.close("rejected");
                return Err(NetError::Connect(
                    crate::reason::reject_text(*reason).to_owned(),
                ));
            }
            State::Idle | State::Closed => {
                link.close("protocol");
                return Err(NetError::Protocol("握手应答不是 Accept 或 Reject"));
            }
        }
    };
    Ok((ctrl_send, ctrl_recv, suite, caps))
}

/// 在一条已建立的连接上运行控制端会话。
#[allow(clippy::too_many_lines)]
pub async fn run(
    link: Link,
    opts: ControllerOptions,
    mut sink: Box<dyn ScreenSink>,
    mut input: mpsc::Receiver<InputEvent>,
    upload: Option<Upload>,
) -> Result<ControllerReport, NetError> {
    let link = Arc::new(link);
    let trace = TraceId(opts.session.device_id);
    let mut tracer = Tracer::new(4096);
    // 测量用的逐帧时间日志（PEERDESK_FRAME_LOG，默认关）
    let mut frame_log = crate::framelog::FrameLog::from_env();
    let mut config = opts.session.clone();
    config.caps = picture_caps(config.caps);
    config.binding = link.channel_binding()?;
    let mut session = Session::controller(config, trace);
    let (mut ctrl_send, ctrl_recv, suite, caps) =
        handshake(&link, &mut session, &mut tracer).await?;
    let view_only = session.peer_purpose() == Purpose::VIEW_ONLY;
    sink.host_view_only(view_only);
    if view_only && upload.is_some() {
        return Err(NetError::Protocol("被控端仅允许观看画面"));
    }
    let mut ctrl_rx = control_reader(ctrl_recv);
    // 文件传输的流不带能力：记在连接上，文件管理、上传按它决定用哪种线上格式
    link.set_peer_caps(caps);
    let session_start = link.now();
    // 信令绑定发生在业务并发流开放之前。桌面版缺少任一能力都拒绝，
    // 不创建旧解码器、反馈线程或旧传输统计。
    #[cfg(feature = "webrtc")]
    if !caps.rtc_h264() {
        link.close(crate::host::PEER_TOO_OLD);
        return Err(NetError::Connect(crate::host::PEER_TOO_OLD.into()));
    }
    let h264 = || match &opts.decoder {
        Some(make) => (make.0)(),
        None => default_h264_decoder(),
    };
    #[cfg(feature = "webrtc")]
    let opened = {
        sink.begin_realtime();
        video::Video::open(&link, caps, h264()?).await
    };
    #[cfg(not(feature = "webrtc"))]
    let opened = {
        let decoder: Box<dyn VideoDecoder> = if caps.has(Caps::H264) {
            h264()?
        } else {
            Box::new(peerdesk_core::video::TileDecoder::new())
        };
        video::Video::open(&link, caps, opts.deadline_us, decoder, sink.startup_probe())
    };
    let mut media = match opened {
        Ok(media) => media,
        Err(e) => {
            #[cfg(feature = "webrtc")]
            if matches!(e, NetError::Closed(_))
                && link.refused_reason().as_deref() == Some(crate::rtc::MEDIA_LOST)
            {
                return Err(NetError::Closed(crate::rtc::MEDIA_LOST.into()));
            }
            link.close("video-start");
            return Err(e);
        }
    };

    if let Some(hook) = &opts.on_established {
        (hook.0)(caps, session.peer_name());
    }
    // 对方支持文件管理时交出连接；会话结束时收回
    let _link_gone = LinkGone(
        opts.on_link
            .clone()
            .filter(|_| !view_only && caps.has(Caps::FILE_BROWSE)),
    );
    if let Some(hook) = &_link_gone.0 {
        (hook.0)(Some(Arc::clone(&link)));
    }

    // 这里只建唤醒流。首次复制时再按需绑定同一设备的 FILES 会话。
    // 画面任务被取消（切路、重连、窗口关闭）时同步撤销绑定，不能留下后台轮询器。
    let mut clip_tasks = tokio::task::JoinSet::new();
    if let Some(clipboard) = opts
        .clipboard
        .clone()
        .filter(|_| !view_only && caps.has(Caps::CLIPBOARD))
    {
        let picture = Arc::clone(&link);
        clip_tasks.spawn(async move {
            if let Err(e) = crate::clipsync::channel::controller(picture, clipboard.0, caps).await {
                crate::note!(warn, "剪贴板通道已结束：{e}");
            }
        });
    }

    // 画面区域：变了就写给被控端（第一次写时开流）。一开始就发一次当前值。
    let mut view_rx = opts.view.clone().filter(|_| caps.has(Caps::VIEW_SIZE));
    let mut view_stream: Option<quinn::SendStream> = None;
    let mut view_pending = view_rx.is_some();

    // 声音：开关打开时开一条声音流（开着被控端就发），关掉时关流。
    let mut audio_switch = opts
        .audio
        .clone()
        .filter(|_| !view_only && caps.has(Caps::AUDIO));
    let mut audio_stream: Option<quinn::SendStream> = None;
    let mut audio_rx: Option<crate::audio::Receiver> = None;
    let mut audio_tick = tokio::time::interval(Duration::from_millis(10));
    audio_tick.set_missed_tick_behavior(MissedTickBehavior::Burst);
    let mut audio_changed = audio_switch.is_some();
    let mut audio_ticks = 0u64;

    let mut upload_task = upload.map(|u| {
        let link = Arc::clone(&link);
        tokio::spawn(async move { send_files(&link, &u.root, u.files).await })
    });
    let mut upload_result: Option<Result<(Vec<FileResult>, u64), NetError>> = None;

    let (mut last_received, mut last_heard) = (link.received_packets(), link.now());
    let mut resend = tokio::time::interval(INPUT_RESEND);
    resend.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let time_limit = tokio::time::sleep(opts.duration.unwrap_or(Duration::MAX / 4));
    tokio::pin!(time_limit);
    let mut time_up = false;
    let mut input_open = true;

    let mut sender = InputSender::new();
    let (mut bad_datagrams, mut input_sent) = (0u64, 0u64);
    // 详情面板：本机到路由器的往返在后台测；被控端的状态和画面尺寸随时更新
    let router_ms = Arc::new(AtomicU32::new(u32::MAX));
    let router_task = opts
        .on_quality
        .as_ref()
        .map(|_| tokio::spawn(crate::gateway::watch_router(Arc::clone(&router_ms))));
    let mut host_stats: Option<peerdesk_core::stats::HostStats> = None;
    // 这一秒收到了新的被控端状态（没收到就不写日志，免得把上一秒的数当成这一秒的）
    let mut host_fresh = false;
    let mut shown_size = (0u16, 0u16);
    // 最后一幅画面（会话结束时转成 RGB 交给报告，测试据此核对内容）
    let mut last_picture: Option<Picture> = None;

    // 每秒一行统计：收到几帧、码率、两帧之间最长隔了多久（卡顿）、作废和纠错。
    let mut stats_tick =
        tokio::time::interval_at(tokio::time::Instant::now() + STATS_EVERY, STATS_EVERY);
    stats_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_quic = link.quic_stats();
    let mut last_shown = link.now();
    let mut first_frame: Option<u64> = None;
    let mut max_gap_us = 0u64;
    // 会话记录：握手完成、循环开始时打开（见 crate::view_record）。`failed` 是本端自己出的错，
    // `silent` 是对端太久没有任何数据（还没等到连接层报断开），一起决定结束原因。
    let mut journal = opts.record.as_ref().and_then(|setup| {
        let params = ViewParams {
            session_id: link.session_id().ok(),
            caps: caps.0,
            codec: if caps.common(Caps::H264) == Caps::H264 {
                "h264"
            } else {
                "tile"
            },
            wall_start_us: wall_now_us(),
        };
        ViewJournal::open(setup, &params, link.now(), last_quic)
    });
    let (mut failed, mut silent) = (false, false);

    let end = loop {
        if time_up && upload_task.is_none() {
            break "到达时长上限".to_owned();
        }
        tokio::select! {
            () = &mut time_limit, if !time_up => time_up = true,
            output = media.recv() => {
                let Output { id, ready, result, decode_us, first_packet, receipt } = match output {
                    Ok(output) => output,
                    Err(e) => {
                        failed = true;
                        break e.to_string();
                    }
                };
                let now = link.now();
                let outcome = match &result {
                    Ok(Some(_)) => ViewResult::Shown,
                    Ok(None) => ViewResult::NoPicture,
                    Err(_) => ViewResult::DecodeFailed,
                };
                let mut present_us = 0;
                if let Ok(Some(picture)) = &result {
                    if let Some(first_packet) = first_packet.filter(|_| frame_log.enabled()) {
                        let unix = crate::framelog::unix_us();
                        frame_log.decoded(id, unix, decode_us, unix.saturating_sub(now.since(first_packet)));
                    }
                    if id != 0 || first_packet.is_some() {
                        tracer.record(now, trace, Stage::FrameDelivered, u64::from(id));
                    }
                    let presenting = std::time::Instant::now();
                    #[cfg(feature = "webrtc")]
                    receipt.deliver(&mut *sink, id, ready, picture);
                    #[cfg(not(feature = "webrtc"))]
                    sink.deliver(id, ready, picture);
                    present_us = u64::try_from(presenting.elapsed().as_micros()).unwrap_or(u64::MAX);
                }
                let submitted = link.now();
                media.submitted(receipt, Submission {
                    id,
                    #[cfg(not(feature = "webrtc"))]
                    at: now,
                    submitted, decode_us, present_us,
                    delivered: matches!(result, Ok(Some(_))), ready,
                });
                if let Some(j) = &journal {
                    let mut event = view_frame(id, outcome, decode_us, present_us, 0);
                    event.first_packet_ago_us = first_packet.map(|at| now.since(at));
                    j.frame(now, event);
                }
                let Ok(Some(picture)) = result else { continue };
                if !ready {
                    continue;
                }
                shown_size = picture.size();
                if first_frame.is_some() {
                    max_gap_us = max_gap_us.max(submitted.since(last_shown));
                } else {
                    first_frame = Some(submitted.since(session_start));
                }
                last_shown = submitted;
                if id != 0 || first_packet.is_some() {
                    frame_log.shown(id, crate::framelog::unix_us());
                }
                last_picture = Some(picture);
            }
            result = async {
                match upload_task.as_mut() {
                    Some(task) => task.await,
                    None => std::future::pending().await,
                }
            } => {
                upload_task = None;
                upload_result = Some(result.unwrap_or_else(|e| Err(NetError::Io(e.to_string()))));
            }
            ok = async {
                match view_rx.as_mut() {
                    Some(_) if view_pending => true,
                    Some(rx) => rx.changed().await.is_ok(),
                    None => std::future::pending().await,
                }
            } => {
                view_pending = false;
                let Some(rx) = view_rx.as_ref().filter(|_| ok) else {
                    view_rx = None;
                    continue;
                };
                let (w, h) = *rx.borrow();
                if view_stream.is_none() {
                    let (mut send, _recv) = link.open_stream().await?;
                    write_kind(&mut send, StreamKind::View).await?;
                    view_stream = Some(send);
                }
                if let Some(send) = view_stream.as_mut() {
                    let packed = (u32::from(w) << 16) | u32::from(h);
                    send.write_all(&packed.to_be_bytes())
                        .await
                        .map_err(|e| NetError::Closed(e.to_string()))?;
                    crate::note!(info, "画面区域 {w}×{h}（0×0 表示不限）");
                }
            }
            changed = async {
                match audio_switch.as_mut() {
                    Some(sw) if !audio_changed => sw.on.changed().await.is_ok(),
                    Some(_) => true,
                    None => std::future::pending().await,
                }
            } => {
                audio_changed = false;
                let Some(sw) = audio_switch.as_ref().filter(|_| changed) else {
                    audio_switch = None;
                    continue;
                };
                let on = *sw.on.borrow();
                if on && audio_stream.is_none() {
                    let (mut send, _recv) = link.open_stream().await?;
                    write_kind(&mut send, StreamKind::Audio).await?;
                    audio_stream = Some(send);
                    audio_rx = Some(crate::audio::Receiver::new(sw.playback.clone())?);
                    // 关着的时候积下的节拍作废：否则一打开就连播几十帧静音，凭空多出几百毫秒延迟
                    audio_tick.reset();
                    crate::note!(info, "声音：打开");
                } else if !on {
                    if let Some(mut send) = audio_stream.take() {
                        let _ = send.finish();
                        crate::note!(info, "声音：关闭");
                    }
                    audio_rx = None;
                }
            }
            _ = audio_tick.tick(), if audio_rx.is_some() => {
                if let Some(rx) = audio_rx.as_mut() {
                    rx.tick();
                    // 每 500 ms 把丢包率报告给被控端（它据此决定带不带冗余）
                    audio_ticks = audio_ticks.wrapping_add(1);
                    if audio_ticks.is_multiple_of(crate::audio::REPORT_MS / 10) {
                        let loss = rx.loss_report();
                        if let Some(send) = audio_stream.as_mut() {
                            let _ = send.write_all(&loss.to_be_bytes()).await;
                        }
                    }
                }
            }
            datagram = link.recv() => match datagram {
                Ok((header, payload)) => match header.channel {
                    Channel::Audio => {
                        if let Some(rx) = audio_rx.as_mut() {
                            rx.on_datagram(link.now().micros(), &payload);
                        }
                    }
                    #[cfg(feature = "webrtc")]
                    Channel::Video => bad_datagrams = bad_datagrams.saturating_add(1),
                    #[cfg(not(feature = "webrtc"))]
                    Channel::Video => match media.datagram(&link, &header, &payload) {
                        Ok(true) => {}
                        Ok(false) => bad_datagrams = bad_datagrams.saturating_add(1),
                        Err(()) => {
                            failed = true;
                            break "解码线程结束".to_owned();
                        }
                    },
                    Channel::Input => match <[u8; 4]>::try_from(&payload[..]) {
                        Ok(ack) => sender.ack(u32::from_be_bytes(ack)),
                        Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                    },
                    #[cfg(not(feature = "webrtc"))]
                    Channel::Control if media.expects_stamp(&payload) => {
                        if !media.stamp(&payload) {
                            bad_datagrams = bad_datagrams.saturating_add(1);
                        }
                    }
                    // 被控端每秒的状态（详情面板）
                    Channel::Control => match peerdesk_core::stats::HostStats::decode(&payload) {
                        Ok(stats) => {
                            host_stats = Some(stats);
                            host_fresh = true;
                        }
                        Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                    },
                    Channel::Cursor | Channel::Clipboard | Channel::File => {
                        bad_datagrams = bad_datagrams.saturating_add(1);
                    }
                },
                Err(NetError::Closed(why)) => break why,
                Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
            },
            event = input.recv(), if input_open => match event {
                Some(_) if view_only => continue,
                Some(event) => {
                    #[cfg(feature = "webrtc")]
                    sink.local_input();
                    // 只计按下和文本等事件。可合并的鼠标移动从不进入输入延迟样本。
                    media.input(link.now(), sender.next_seq(), &event);
                    sender.push(event);
                    input_sent = input_sent.saturating_add(1);
                    let failed = sender.packet()?.and_then(|p| link.send(Channel::Input, &p).err());
                    if let Some(e) = failed { break e.to_string(); }
                }
                None => input_open = false,
            },
            _ = stats_tick.tick() => {
                let now = link.now();
                let (mut quality, reactions) = media.snapshot(now, &link, sender.pending());
                let quic = link.quic_stats();
                crate::note!(info, target: "peerdesk::stats", "{}", crate::diag::quic_line(&last_quic, &quic));
                last_quic = quic;
                if let Some(host) = host_stats.as_ref().filter(|_| std::mem::take(&mut host_fresh)) {
                    crate::note!(info, target: "peerdesk::stats", "{}", host.line());
                }
                if let Some(hook) = &opts.on_quality {
                    quality.width = shown_size.0;
                    quality.height = shown_size.1;
                    quality.router_ms = Some(router_ms.load(Ordering::Relaxed)).filter(|v| *v != u32::MAX);
                    quality.host = host_stats.clone();
                    (hook.0)(quality);
                }
                if let Some(j) = journal.as_mut() {
                    j.second(now, quic, input_sent, &reactions);
                }
            }
            _ = resend.tick() => {
                let now = link.now();
                let received = link.received_packets();
                if received != last_received {
                    last_received = received;
                    last_heard = now;
                } else if now.since(last_heard) >= SILENCE_LOST_US {
                    silent = true;
                    break format!("connection lost：{} 秒没有收到对端的数据", SILENCE_LOST_US / 1_000_000);
                }
                #[cfg(not(feature = "webrtc"))]
                if let Err(e) = media.feedback(now, &link, &mut tracer, trace) {
                    break e.to_string();
                }
                if sender.pending() > 0 {
                    let failed = sender.packet()?.and_then(|p| link.send(Channel::Input, &p).err());
                    if let Some(e) = failed { break e.to_string(); }
                }
            }
            msg = ctrl_rx.recv() => match msg {
                Some(Control::Bye) => break crate::reason::PEER_ENDED.to_owned(),
                // 控制流断了：网络断开时报网络原因（控制端据此换通道重连），否则是对端结束。
                None => break link.lost_reason().unwrap_or_else(|| crate::reason::PEER_ENDED.to_owned()),
                Some(
                    Control::Hello { .. }
                    | Control::Accept { .. }
                    | Control::Reject { .. }
                    | Control::Ping { .. }
                    | Control::Pong { .. }
                    | Control::AuthStart { .. }
                    | Control::AuthProof { .. }
                    | Control::PowerRequest { .. }
                    | Control::PowerReply { .. },
                ) => {}
            },
        }
    };
    let totals = media.finish(link.now());
    // 对端是因为退出程序而关闭的连接：说清楚，界面显示“对方退出了”，而不是网络错误
    let end = if link.peer_quit() {
        crate::node::END_PEER_QUIT.to_owned()
    } else {
        end
    };
    if let Some(t) = &router_task {
        t.abort();
    }
    frame_log.flush();
    // 会话记录收尾：最后不足一秒的汇总和结束记录；不等记录线程写完（它自己收尾、改名、清理）
    if let Some(j) = journal.take() {
        let reason = end_reason(
            failed,
            link.peer_quit(),
            silent || link.lost_reason().is_some(),
        );
        drop(j.finish(
            link.now(),
            link.quic_stats(),
            input_sent,
            &totals.reactions,
            reason,
        ));
    }

    let bye = session.close(link.now(), &mut tracer);
    let _ = write_control(&mut ctrl_send, &bye).await;
    let _ = ctrl_send.finish();
    if let Some(task) = upload_task {
        task.abort();
    }
    clip_tasks.shutdown().await;
    let rtt = link.rtt();
    let wire_bytes = link.wire_bytes();
    // 给对端一点时间读到 Bye，再关闭连接。
    let _ = tokio::time::timeout(Duration::from_millis(500), link.closed()).await;
    link.close("bye");

    let (files, file_bytes) = match upload_result {
        Some(Ok(done)) => done,
        Some(Err(e)) => return Err(e),
        None => (Vec::new(), 0),
    };
    Ok(ControllerReport {
        stage_added_wire_bytes: totals.stage_added_wire_bytes,
        peer: *link.peer_fingerprint(),
        suite,
        frames_delivered: totals.frames_delivered,
        frames_expired: totals.frames_expired,
        video_bytes: totals.video_bytes,
        bad_frames: totals.bad_frames,
        recovered: totals.recovered,
        screen: last_picture.and_then(|p| p.to_screen().ok()),
        bad_datagrams,
        input_sent,
        input_unacked: sender.pending(),
        files,
        file_bytes,
        rtt,
        wire_bytes,
        end,
        trace: tracer.dump(),
        first_frame: first_frame.map(Duration::from_micros),
        max_gap: Duration::from_micros(max_gap_us),
    })
}

/// 不要画面的会话（点“终端”或“文件”）的参数。
#[derive(Debug, Clone)]
pub struct QuietOptions {
    /// 握手配置。
    pub session: SessionConfig,
    /// 这次要什么（不含画面的用途，例如 [`Purpose::TERMINAL`]）。
    pub purpose: Purpose,
    /// 握手完成时调用，参数同 [`ControllerOptions::on_established`]。
    pub on_established: Option<EstablishedHook>,
    /// 握手完成后交出这条连接（终端、文件管理在上面开流），会话结束时交出 `None`。
    pub on_link: Option<LinkHook>,
}

/// 不要画面的会话的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuietReport {
    /// 对端指纹。
    pub peer: Fingerprint,
    /// 选中的加密套件。
    pub suite: Suite,
    /// 被控端认下了“不要画面”。`false` 说明被控端是不认这个字段的老版本：它照常发画面，
    /// 本机把画面丢掉（不解码、不显示），在日志里说明；升级被控端后才能省下这部分流量。
    pub honored: bool,
    /// 收到并丢掉的视频数据报数（被控端认下时应当是 0）。
    pub video_dropped: u64,
    /// 会话结束时业务 QUIC 的往返延迟估计。
    pub rtt: Duration,
    /// 业务链路的字节数加上最近一次媒体统计值，媒体末尾可能尚未采样。
    pub wire_bytes: (u64, u64),
    /// 会话为什么结束。
    pub end: String,
    /// 业务追踪。
    pub trace: String,
}

/// 在一条已建立的连接上运行不要画面的控制端会话：握手时说明这次只要终端或文件，
/// 之后不解码、不显示、不发输入，不反馈，只把连接交给界面（终端、文件管理在上面开流），并盯着连接是否还在。
///
/// 和 [`run`] 是两条独立的路径，不是 `run` 里到处加判断：画面会话要解码线程、码率反馈、输入重发、剪贴板、
/// 声音，这里一样都不要。
pub async fn run_quiet(link: Link, opts: QuietOptions) -> Result<QuietReport, NetError> {
    let link = Arc::new(link);
    let trace = TraceId(opts.session.device_id);
    let mut tracer = Tracer::new(256);
    let mut config = opts.session.clone();
    config.binding = link.channel_binding()?;
    let mut session = Session::controller(config, trace);
    session.set_purpose(opts.purpose);
    let (mut ctrl_send, ctrl_recv, suite, caps) =
        handshake(&link, &mut session, &mut tracer).await?;
    if session.peer_purpose() == Purpose::VIEW_ONLY {
        return Err(NetError::Protocol("被控端仅允许观看画面"));
    }
    let mut ctrl_rx = control_reader(ctrl_recv);
    link.set_peer_caps(caps);
    if let Some(hook) = &opts.on_established {
        (hook.0)(caps, session.peer_name());
    }
    let honored = session.peer_purpose() == opts.purpose;
    if !honored {
        crate::note!(
            warn,
            "被控端的版本太旧，不认“只要终端或文件”：它仍会发画面，本机丢掉不解码；\
             升级被控端后这种会话才不花画面的流量"
        );
    }
    let _link_gone = LinkGone(
        opts.on_link
            .clone()
            .filter(|_| caps.has(Caps::FILE_BROWSE) || caps.has(Caps::TERMINAL)),
    );
    if let Some(hook) = &_link_gone.0 {
        (hook.0)(Some(Arc::clone(&link)));
    }
    let mut video_dropped = 0u64;
    let (mut last_received, mut last_heard) = (link.received_packets(), link.now());
    let mut watch = tokio::time::interval(Duration::from_millis(250));
    watch.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let end = loop {
        tokio::select! {
            datagram = link.recv() => match datagram {
                // 没有画面可看：被控端认下时一个都不会来；老被控端会来，丢掉
                Ok((header, _)) => {
                    if header.channel == Channel::Video {
                        video_dropped = video_dropped.saturating_add(1);
                    }
                }
                Err(NetError::Closed(why)) => break why,
                Err(_) => {}
            },
            msg = ctrl_rx.recv() => match msg {
                Some(Control::Bye) => break crate::reason::PEER_ENDED.to_owned(),
                None => break link.lost_reason().unwrap_or_else(|| crate::reason::PEER_ENDED.to_owned()),
                Some(Control::Ping { nonce }) => {
                    if let Err(e) = write_control(&mut ctrl_send, &Control::Pong { nonce }).await {
                        break e.to_string();
                    }
                }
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
            _ = watch.tick() => {
                // 和画面会话一样的断网判断：QUIC 保活每 2 秒一次，正常时不会这么久一个包都没有
                let now = link.now();
                let received = link.received_packets();
                if received != last_received {
                    last_received = received;
                    last_heard = now;
                } else if now.since(last_heard) >= SILENCE_LOST_US {
                    break format!("connection lost：{} 秒没有收到对端的数据", SILENCE_LOST_US / 1_000_000);
                }
            }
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
    let rtt = link.rtt();
    let wire_bytes = link.wire_bytes();
    // 给对端一点时间读到 Bye，再关闭连接。
    let _ = tokio::time::timeout(Duration::from_millis(500), link.closed()).await;
    link.close("bye");
    Ok(QuietReport {
        peer: *link.peer_fingerprint(),
        suite,
        honored,
        video_dropped,
        rtt,
        wire_bytes,
        end,
        trace: tracer.dump(),
    })
}

#[cfg(test)]
mod tests {
    use super::reaction_summary;

    #[test]
    fn reaction_summary_is_median_and_max_in_ms() {
        assert_eq!(reaction_summary(&[]), (0, 0));
        assert_eq!(reaction_summary(&[90_000, 30_000, 250_000]), (90, 250));
        let hook = super::QualityHook(std::sync::Arc::new(|_| {}));
        assert_eq!(format!("{hook:?}"), "QualityHook");
    }
}
