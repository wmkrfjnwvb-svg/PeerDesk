//! 被控端的一次会话：握手，按帧率发送画面，接收输入，接收文件。

mod admission;
mod backlog;
mod change_wait;
mod ledger;
mod pending;
mod plan_log;
mod rehearsal;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use peerdesk_core::adaptive::Profile;
use peerdesk_core::auth::{Auth, Limiter};
use peerdesk_core::crypto::Suite;
use peerdesk_core::estimator::EstimatorKind;
use peerdesk_core::file::FileMsg;
use peerdesk_core::frame::Frame;
use peerdesk_core::input::{InputEvent, InputReceiver, KeyState};
use peerdesk_core::media::{encode_job, FrameJob, MediaSender, Outgoing, Rehearsal, SenderConfig};
use peerdesk_core::policy::ContentPolicy;
use peerdesk_core::proto::{Caps, Channel, Control, Purpose, RejectReason};
use peerdesk_core::reaction::{Busy, HostStamper};
use peerdesk_core::session::{Session, SessionConfig, State};
use peerdesk_core::temporal::{Hint, ProofFormat, Source};
use peerdesk_core::time::Time;
use peerdesk_core::trace::{Stage, TraceId, Tracer};
use peerdesk_core::transport::Fec;
use peerdesk_core::video::{
    Codec, EncodeTiming, EncodedFrame, FrameHeader, TileEncoder, VideoEncoder,
};
use peerdesk_media::H264Encoder;
use tokio::sync::mpsc;

use crate::clipsync::ClipboardHandle;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::files::{receive_files, FileResult};
use crate::host_record::{
    encoded_info, end_reason, frame_record, wall_now_us, HostJournal, Params as RecordParams,
};
use crate::power::PowerSetup;
use crate::recorder::RecordSetup;
use crate::stream::{
    control_reader, read_control, read_kind, write_control, write_file_msg, StreamKind,
    HELLO_TIMEOUT,
};
use crate::switches::HostSwitches;
use crate::{Fingerprint, Link, NetError};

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

    /// 输入已注入，允许正在轮询的来源提前询问一次。不能阻塞、生成空帧或绕过限帧。
    fn on_interaction(&self) {}

    /// 已注入的离散操作编号。只用于本次对照的采集计时，不传入键值或坐标。
    fn on_operation(&mut self, _seq: u32) {}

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

/// QUIC 可连续返回缓存报文。输入和反馈先走一次，有操作成品后才让路，
/// 下一轮恢复原优先级。没有挂起任务时不单独唤醒会话。
#[derive(Default)]
struct IngressTurn {
    served: bool,
}

impl IngressTurn {
    fn received<T>(&mut self, item: T) -> T {
        self.served = true;
        item
    }

    fn yield_to_output(&mut self, interactive: bool, ready: impl FnOnce() -> bool) -> bool {
        std::mem::take(&mut self.served) && interactive && ready()
    }
}

fn deadline(now: Time, at: Time) -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_micros(at.since(now))
}

/// 等下一个节拍，或者来源说有新画面了，先到先算。两者都不会丢：节拍错过了按 `Skip` 补一次，
/// `Notify::notify_one` 在没人等时留一张票，下次一等就到。
async fn tick_or_wake(
    ticker: &mut tokio::time::Interval,
    wake: &tokio::sync::Notify,
    retry_at: Option<tokio::time::Instant>,
    poll_at: Option<tokio::time::Instant>,
) -> bool {
    // 仅额外取样返回 true。补清恢复或正常节拍先到时仍要走完整规划。
    let poll = poll_at.is_some_and(|p| retry_at.is_none_or(|r| p < r));
    let timer = if poll { poll_at } else { retry_at };
    tokio::select! {
        _ = ticker.tick() => false,
        () = wake.notified() => false,
        () = async {
            if let Some(at) = timer {
                tokio::time::sleep_until(at).await;
            }
        }, if timer.is_some() => poll,
    }
}

/// 静止也会每秒报告一次。仅在媒体反馈已经建立后计时，避开握手、首屏和无画面会话。
/// 等满八个空闲反馈周期，允许数秒的换网停顿。单独的 QUIC ACK 不代表对端仍在看画面。
#[derive(Default)]
struct FeedbackWatch(Option<Time>);

impl FeedbackWatch {
    fn received(&mut self, now: Time) {
        self.0 = Some(now);
    }

    fn expired(&self, now: Time) -> bool {
        self.0.is_some_and(|at| now.since(at) >= 8_000_000)
    }
}

/// 起始码率（办公策略的值，为什么见 [`ContentPolicy::OFFICE`]）。
pub const DEFAULT_START_BPS: u64 = ContentPolicy::OFFICE.start_bps;
/// 码率上限（办公策略的值）。
pub const DEFAULT_MAX_BPS: u64 = ContentPolicy::OFFICE.max_bps;
/// 码率下限。
const MIN_BPS: u64 = 100_000;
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
    motion: Option<Time>,
}

impl SessionInput {
    fn new(sink: Box<dyn InputSink>) -> Self {
        Self {
            sink,
            keys: KeyState::new(),
            motion: None,
        }
    }

    fn inject(&mut self, event: &InputEvent, now: Time) -> bool {
        self.keys.apply(event);
        self.sink.inject(event);
        // 连续输入只影响调度，不计入两端按键/点击的响应统计。
        let moving = match event {
            InputEvent::Wheel { dx, dy } => *dx != 0 || *dy != 0,
            InputEvent::MouseMove { .. } => self.keys.button_held(),
            InputEvent::MouseRelative { dx, dy } => {
                self.keys.button_held() && (*dx != 0 || *dy != 0)
            }
            InputEvent::ReleaseAll => {
                self.motion = None;
                false
            }
            InputEvent::Key { .. } | InputEvent::Text(_) | InputEvent::MouseButton { .. } => false,
        };
        // 一批拖动或滚轮在下一幅变化前只提前询问一次。丢失反馈时可在超时后重试。
        moving
            && self
                .motion
                .replace(now)
                .is_none_or(|at| now.since(at) > 120_000)
    }

    // 只认输入之后首次观察到的变化，过期就不再为无关动画补唤醒。
    fn take_motion(&mut self, changed_at: Time) -> bool {
        self.motion
            .take()
            .is_some_and(|at| changed_at.since(at) <= 120_000)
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

mod lease;
pub use lease::PeerLease;

/// 被控端会话的参数。
#[derive(Debug, Clone)]
pub struct HostOptions {
    pub peer_lease: Option<PeerLease>,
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
    /// 发送节奏（实验，见 [`peerdesk_core::pacer`]）。默认关，环境变量 `PEERDESK_PACE=1` 打开。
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
            peer_lease: None,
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
            pacing: peerdesk_core::pacer::enabled(),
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
        self.session.caps = self.session.caps.common(VIEW_ONLY_CAPS);
    }
}

/// 只许观看时留下的能力：画面、显示和传输反馈。
const VIEW_ONLY_CAPS: Caps = Caps::H264
    .with(Caps::H264_SAME_SOURCE)
    .with(Caps::OFFICE_REPAIR)
    .with(Caps::OFFICE_RGB)
    .with(Caps::FEC_RS)
    .with(Caps::VIEW_SIZE)
    .with(Caps::TRANSPORT_CC)
    .with(Caps::PROBE_TRAIN)
    .with(Caps::PROBE_ID)
    // 对端报解码耗时，解得慢时留够帧间隔靠它
    .with(Caps::STAGE_TIMING)
    .with(Caps::SHARP_START);

#[derive(Default)]
struct SendWork {
    resyncs: u32,
    strips: u32,
    edits: u32,
    drags: u32,
    refinements: u32,
    probes: u32,
    office: crate::office_session::Probes,
    feedback: crate::diag::WorkTime,
    tick: crate::diag::WorkTime,
    packetize: crate::diag::WorkTime,
    dispatch: crate::diag::WorkTime,
    submit: crate::diag::WorkTime,
}

/// 把发送队列里现在可以发的视频分片（和探测包）发出去。节奏器是唯一出口：发送速率由网络控制器给
/// （老的估计器按 `PEERDESK_PACE` 开关）。每个发出的包记进发送历史，等到达报告对账。
fn send_paced(
    source: &PictureSource,
    link: &Link,
    pacer: &mut peerdesk_core::pacer::Pacer,
    pacing: bool,
    media: &mut MediaSender,
    work: &mut SendWork,
    buffer: &mut backlog::Backlog,
) -> Result<(), NetError> {
    let now = link.now();
    let batch = work
        .dispatch
        .measure(|| media.dispatch_ready(now, pacer, pacing));
    if batch.packets.is_empty() {
        return Ok(());
    }
    work.submit.measure(|| {
        for mut o in batch.packets {
            if o.flags & peerdesk_core::pacer::FLAG_PADDING != 0 {
                work.office.fill(&mut o.body, now, media);
                if matches!(o.body.get(12..16), Some(b"PTS1" | b"PTX2" | b"PTI1")) {
                    work.probes += 1;
                }
            }
            if !source.current() {
                return Err(NetError::Closed(STOPPED_BY_HOST.to_owned()));
            }
            let last = buffer.before(&o, || (link.now(), link.datagram_queue_bytes()));
            let seq = link.send_flags(Channel::Video, o.flags, &o.body)?;
            let submitted = link.now();
            #[cfg(feature = "input-trace")]
            if let Some((id, _)) = o.fragment {
                input_step!("submit", id, seq);
            }
            buffer.trains.submitted(&o, submitted, batch.credit);
            buffer.gaps.submitted(&o, submitted, now);
            buffer.ledger.sent(submitted, &o);
            if last {
                buffer.after(submitted, link.datagram_queue_bytes());
            }
            media.on_packet_dispatched(submitted, seq, &o, Some(batch.rate_bps));
        }
        media.resume_probe_after_send(pacer);
        buffer.gaps.batch_end(pacer.next_due(now, batch.rate_bps));
        Ok(())
    })
}

/// 取走码率控制测完的帧，记进会话记录，往下调的写进日志。
fn keep_measures(
    media: &mut MediaSender,
    ledger: &mut ledger::Ledger,
    journal: Option<&HostJournal>,
) {
    let measures = media.take_measures();
    ledger.measures(&measures);
    if let Some(j) = journal {
        j.measures(&measures);
    }
}

fn rtt_now_us(link: &Link) -> u64 {
    u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX)
}

/// 网络控制器的定时任务间隔（WebRTC GoogCC 的 `kUpdateIntervalMs`）。
const CC_TICK: Duration = Duration::from_millis(25);
const PACE_TICK_US: u64 = 2_000;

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
    /// 发出的帧数。
    pub frames_sent: u32,
    /// 发出的画面字节数（编码后，不含包头和纠错）。
    pub video_bytes: u64,
    /// 被判定丢失而重新发送内容的帧数。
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

/// 一帧任务、画面、是否变化、采集时间、画面所属采集代号、协商单包无损时的操作起点。
type EncodeJob = (FrameJob, Frame, bool, Time, u64, Option<Time>);

/// 证明和编码结果始终随原任务一起交回，不能拿已经更新的采集画面补算。
struct EncodeDone {
    office_resync: bool,
    job: FrameJob,
    result:
        Result<(Option<EncodedFrame>, peerdesk_core::video::RefineStatus), peerdesk_core::Error>,
    took: u64,
    convert: u64,
    timing: EncodeTiming,
    changed: bool,
    captured_at: Time,
    hint: Option<Hint>,
}

impl EncodeDone {
    /// 正常交付和自然结束的尾帧必须按同一证明和分片规则发送。
    fn finish(
        self,
        media: &mut MediaSender,
        now: Time,
        journal: Option<&HostJournal>,
    ) -> Result<Vec<Outgoing>, peerdesk_core::Error> {
        media.set_encode_time(self.timing.busy_us(self.took), self.timing.hardware);
        media.set_open_time(self.timing.open_us);
        media.set_sharp_rehearsal(self.timing.rehearses);
        media.note_stream_qp(self.timing.qp);
        if self.timing.dropped {
            media.encoder_dropped(now);
        }
        if let Some(j) = journal {
            j.frame(
                now,
                frame_record(
                    &self.job,
                    self.took,
                    &self.timing,
                    encoded_info(&self.result),
                    self.changed,
                    now.since(self.captured_at),
                ),
            );
        }
        let (encoded, refine) = self.result?;
        media.finish_capture(now, &self.job, encoded, refine, self.hint, self.changed)
    }
}

/// 只在本次会话的编码线程上保留上一幅源图，避免像素核对阻塞反馈和输入。
struct RgbProof {
    format: ProofFormat,
    history: Option<((u16, u16), Source)>,
}

impl RgbProof {
    fn new(format: ProofFormat) -> Self {
        Self {
            format,
            history: None,
        }
    }

    fn hint(
        &mut self,
        job: &FrameJob,
        frame: &Frame,
        timing: &EncodeTiming,
        encoded: Option<&EncodedFrame>,
    ) -> Option<Hint> {
        // 硬件出队可能是前次任务，不能用码流读出的片 QP 替当前源图背书。
        let Frame::Rgb(rgb) = frame else {
            self.history = None;
            return None;
        };
        if timing.hardware || timing.dropped {
            self.history = None;
            return None;
        }
        // 软件静止等待没有发布新帧，下一次仍可与上次实际发布的画面比较。
        let encoded = encoded?;
        let previous = self.history.take();
        let size = peerdesk_core::scale::encode_size(frame.size(), job.scale_permille, job.view);
        let header = FrameHeader {
            codec: Codec::H264,
            key: encoded.key,
            width: size.0,
            height: size.1,
        };
        if timing.qp != encoded.qp
            || (timing.width, timing.height) != size
            || !FrameHeader::parse(&encoded.payload)
                .is_ok_and(|(h, data)| h == header && !data.is_empty())
        {
            return None;
        }
        let mut source = previous
            .filter(|(last, _)| *last == size)
            .map_or_else(|| Source::with_format(self.format), |(_, source)| source);
        let hint = source.for_frame(job.frame_id, rgb, Some(encoded))?;
        self.history = Some((size, source));
        Some(hint)
    }
}

/// 启动编码线程。编码要好几毫秒到几十毫秒，放在会话循环里会让输入和反馈排队等它。
/// 任务通道关闭（会话结束）时线程退出。
#[cfg(test)]
fn spawn_encoder(
    encoder: Box<dyn VideoEncoder>,
    backend: Arc<Mutex<String>>,
    format: Option<ProofFormat>,
) -> (rehearsal::Jobs, mpsc::UnboundedReceiver<EncodeDone>) {
    spawn_office_encoder(encoder, backend, format, None, false)
}
fn spawn_office_encoder(
    mut encoder: Box<dyn VideoEncoder>,
    backend: Arc<Mutex<String>>,
    format: Option<ProofFormat>,
    mut office: Option<crate::office_session::Encode>,
    foreground: bool,
) -> (rehearsal::Jobs, mpsc::UnboundedReceiver<EncodeDone>) {
    let (jobs, job_rx) = std::sync::mpsc::channel::<rehearsal::Task>();
    let (done_tx, done_rx) = mpsc::unbounded_channel();
    let complete = move |done: EncodeDone| {
        #[cfg(feature = "input-trace")]
        let id = done.job.frame_id;
        input_step!("encode_ready", id);
        let sent = done_tx.send(done).map_err(|_| ());
        input_step!("encode_notified", id);
        sent
    };
    std::thread::spawn(move || {
        if foreground {
            crate::note!(
                info,
                "codec_worker role=encoder qos={}",
                peerdesk_media::foreground_worker()
            );
        }
        let mut proof = None;
        let mut last_generation = None;
        let mut resync = false;
        let mut compact_active = None;
        // Explicit software testing also covers GPU capture hosts. Never
        // force a readback on the default hardware path.
        let readback = office.is_some() && std::env::var("PEERDESK_HW").is_ok_and(|s| s == "0");
        while let Ok(task) = job_rx.recv() {
            let mut rehearsed = None;
            let (job, frame, changed, captured_at, generation, operation) = match task {
                rehearsal::Task::Frame(input) => input,
                rehearsal::Task::Rehearse(rehearse) => {
                    rehearse.start(encoder.as_ref());
                    continue;
                }
                rehearsal::Task::Adopt(ready) => {
                    rehearsal::retire(std::mem::replace(&mut encoder, ready.encoder));
                    proof = format.map(RgbProof::new);
                    resync = false;
                    compact_active = None;
                    rehearsed = Some((ready.result, ready.took));
                    ready.input
                }
            };
            if last_generation.replace(generation) != Some(generation) {
                proof = format.map(RgbProof::new);
            }
            input_step!("encode_start", job.frame_id);
            let started = std::time::Instant::now();
            let frame = if readback && matches!(frame, Frame::Gpu(_)) {
                frame.to_screen().map(Frame::rgb).unwrap_or(frame)
            } else {
                frame
            };
            // 已经提交的硬编和必要恢复优先。无损整帧自引用，不能让下一幅
            // H.264 增量跨过整帧继续引用旧解码器。
            let last = encoder.timing();
            // 数次按键可能共用首个输入戳，实际重绘却分两次。只允许同一代号在原
            // 操作剩余时间内沿用表示，既不续期，也不再发输入戳或放宽网络准入。
            let eligible = operation.is_some()
                || crate::flat::continuation(compact_active, generation, captured_at);
            if eligible
                && rehearsed.is_none()
                && changed
                && !resync
                && !last.hardware
                && !last.awaiting_output
            {
                if let Some(image) = crate::flat::encode(&job, &frame) {
                    let (width, height) = frame.size();
                    proof = format.map(RgbProof::new);
                    if let Some(since) = operation {
                        compact_active = Some((generation, since));
                    }
                    let timing = EncodeTiming {
                        width,
                        height,
                        key_reason: "4:4:4 lossless",
                        budget_bytes: u32::try_from(job.budget).unwrap_or(u32::MAX),
                        ..Default::default()
                    };
                    let took = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
                    if let Ok(mut b) = backend.lock() {
                        if *b != "4:4:4 无损" {
                            *b = "4:4:4 无损".into();
                        }
                    }
                    #[cfg(feature = "input-trace")]
                    {
                        use std::hash::{DefaultHasher, Hash, Hasher};
                        let mut hash = DefaultHasher::new();
                        image.payload.hash(&mut hash);
                        input_step!("encode_end", job.frame_id, hash.finish());
                    }
                    if complete(EncodeDone {
                        office_resync: false,
                        job,
                        result: Ok((Some(image), peerdesk_core::video::RefineStatus::Idle)),
                        took,
                        convert: 0,
                        timing,
                        changed,
                        captured_at,
                        hint: None,
                    })
                    .is_err()
                    {
                        break;
                    }
                    continue;
                }
            }
            if compact_active.take().is_some() {
                resync = true;
            }
            if resync {
                encoder.on_lost(job.frame_id);
            }
            let (mut result, earlier) = rehearsed.unwrap_or_else(|| {
                let result = encode_job(encoder.as_mut(), &job, &frame, changed || resync);
                (result, 0)
            });
            let timing = encoder.timing();
            let mut hint = proof.as_mut().and_then(|history| {
                let (encoded, _) = result.as_ref().ok()?;
                history.hint(&job, &frame, &timing, encoded.as_ref())
            });
            let mut office_resync = false;
            if let (Some(state), Ok((Some(output), _))) = (&mut office, &mut result) {
                if !state.apply(&job, &frame, output, hint.is_some(), generation) {
                    encoder.on_lost(job.frame_id);
                    result = encode_job(encoder.as_mut(), &job, &frame, true);
                    resync = true;
                    proof = format.map(RgbProof::new);
                    hint = None;
                    office_resync = true;
                }
            }
            // A delayed encoder can produce nothing (or an older delta) on
            // the first retry. Do not publish that reference or end the session.
            if resync {
                if let Ok((output, refine)) = &mut result {
                    if output.as_ref().is_some_and(|f| f.key) {
                        resync = false;
                    } else {
                        *output = None;
                        *refine = peerdesk_core::video::RefineStatus::Deferred;
                        proof = format.map(RgbProof::new);
                        hint = None;
                    }
                }
            }
            let timing = encoder.timing();
            let took = u64::try_from(started.elapsed().as_micros())
                .unwrap_or(u64::MAX)
                .saturating_add(earlier);
            // 编码器可能中途从硬件换成软件：每帧记下现在用的是哪个
            let name = encoder.backend();
            if let Ok(mut b) = backend.lock() {
                if *b != name {
                    *b = name;
                }
            }
            #[cfg(feature = "input-trace")]
            {
                // 只比较回环的压缩输出，不记录像素或原始视频。
                use std::hash::{DefaultHasher, Hash, Hasher};
                let mut hash = DefaultHasher::new();
                if let Ok((Some(output), _)) = &result {
                    output.payload.hash(&mut hash);
                }
                input_step!("encode_end", job.frame_id, hash.finish());
            }
            let convert = encoder.convert_micros();
            if complete(EncodeDone {
                office_resync,
                job,
                result,
                took,
                convert,
                timing,
                changed,
                captured_at,
                hint,
            })
            .is_err()
            {
                break;
            }
        }
    });
    (rehearsal::Jobs(jobs), done_rx)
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
    trial: Option<bool>,
    purpose: Purpose,
    tracer: Tracer,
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
    opts: HostOptions,
    open: impl FnOnce(Purpose) -> F,
) -> Result<Admission<T>, NetError>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    admit_inner(link, opts, false, |purpose, _| open(purpose)).await
}

/// 桌面被控端按连接选择采集、输入和编码策略。旧控制端没有试验选择。
///
/// # Errors
/// 握手和本地资源错误同 [`admit`]。
pub async fn admit_with_latency<T, F>(
    link: impl Into<Arc<Link>>,
    opts: HostOptions,
    open: impl FnOnce(Purpose, Option<bool>) -> F,
) -> Result<Admission<T>, NetError>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    admit_inner(link, opts, true, open).await
}

async fn admit_inner<T, F>(
    link: impl Into<Arc<Link>>,
    opts: HostOptions,
    allow_trial: bool,
    open: impl FnOnce(Purpose, Option<bool>) -> F,
) -> Result<Admission<T>, NetError>
where
    F: std::future::Future<Output = Result<T, String>>,
{
    let link: Arc<Link> = link.into();
    let started = std::time::Instant::now();
    let mut seen = admission::Seen::new(&opts, link.peer_fingerprint());
    let result = admit_steps(Arc::clone(&link), opts, allow_trial, open, &mut seen).await;
    let outcome = match &result {
        Ok(Admission::Accepted(..)) => Ok(()),
        Ok(Admission::Refused(why)) => Err(why.clone()),
        Err(e) => Err(e.to_string()),
    };
    seen.log(&link, started.elapsed(), &outcome);
    result
}

async fn admit_steps<T, F>(
    link: Arc<Link>,
    mut opts: HostOptions,
    allow_trial: bool,
    open: impl FnOnce(Purpose, Option<bool>) -> F,
    seen: &mut admission::Seen,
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
    let trace = TraceId(opts.session.device_id);
    let mut tracer = Tracer::new(4096);
    let mut config = opts.session.clone();
    // 码率控制只有 frame-v1。环境变量 PEERDESK_ESTIMATOR 现在只剩一个用处：别的名字（尤其是已经删掉的
    // legacy、v1、gcc）要明确报错，不能悄悄当成 frame-v1 跑、让做对照实验的人拿到假结果。
    if let Ok(name) = std::env::var("PEERDESK_ESTIMATOR") {
        EstimatorKind::parse(&name).map_err(NetError::Connect)?;
    }
    config.binding = link.channel_binding()?;
    if std::env::var_os("PEERDESK_DISABLE_OFFICE").is_some() {
        config.caps.0 &= !(Caps::OFFICE_RGB.0 | Caps::OFFICE_REPAIR.0);
    }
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
    let mut trial = None;
    if allow_trial {
        config.caps = config.caps.with(Caps::LATENCY_TRIAL);
    }
    config.caps = crate::flat::advertise(config.caps, allow_trial);
    config.caps = crate::latency::advertise(config.caps);
    let mut session = Session::host(config, trace);
    session.set_name(&opts.name);
    if let Some(lease) = &opts.peer_lease {
        session.set_peer_tickets(lease.live());
    }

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
        seen.reject = Some(RejectReason::Locked);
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
        // 第一条 Hello：先看这次要什么、本机做不做得了，再回应
        if let (
            Control::Hello {
                purpose,
                caps: hello,
                ..
            },
            Some(open),
        ) = (&mut msg, open.take())
        {
            seen.hello = Some((*hello, *purpose));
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
            if purpose.picture() && allow_trial {
                trial = hello.hello_latency_trial();
            }
            match open(*purpose, trial).await {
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
                seen.reject = Some(*reason);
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
    // 码率控制（frame-v1）靠到达报告（TRANSPORT_CC）：对方不支持就不能连，老实说清楚原因和办法，
    // 不悄悄换一种码率控制（旧的已经删了；没有到达报告的链路上，码率只能停在起步值）。
    // 只要终端或文件的会话没有视频，不需要码率控制，也就不要求这一项。
    let purpose = session.peer_purpose();
    if purpose.picture() && !caps.has(Caps::TRANSPORT_CC) {
        seen.reject = Some(RejectReason::Version);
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
            trial,
            purpose,
            tracer,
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
    #[allow(clippy::too_many_lines)]
    pub async fn serve_picture(
        self,
        source: Box<dyn ScreenSource>,
        sink: Box<dyn InputSink>,
    ) -> Result<HostReport, NetError> {
        let Accepted {
            link,
            opts,
            mut session,
            mut ctrl_send,
            mut ctrl_rx,
            suite,
            caps,
            mut tracer,
            trace,
            purpose: _,
            trial,
        } = self;
        let mut source = PictureSource::new(source);
        // 测量用的逐帧时间日志（PEERDESK_FRAME_LOG，默认关）
        let mut frame_log = crate::framelog::FrameLog::from_env();

        let mut ticker =
            tokio::time::interval(Duration::from_micros(1_000_000 / u64::from(opts.fps)));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        // 画面一变就取、就编，不等节拍（节拍平均多等半个间隔，60 Hz 时约 8 ms、最多 16.7 ms：
        // 2026-11-29 Windows 被控实测，“注入→画面变了”里就含着这一段）。节拍还在：补清晰、检查超时照旧按它走。
        let frame_wake = Arc::new(tokio::sync::Notify::new());
        // 看到真实回调后就停止备用取样，不让会话轮询与系统通知长期并行。
        let foreground = crate::latency::foreground();
        let compact = trial == Some(true) && crate::flat::enabled(caps);
        // 1 保留原有逐笔试编对照。auto 只在双方已协商该无损格式时按本次规划选择。
        let adaptive_compact =
            compact && std::env::var_os("PEERDESK_LOSSLESS_INPUT").is_some_and(|v| v == "auto");
        let notified = Arc::new(AtomicBool::new(false));
        {
            let wake = Arc::clone(&frame_wake);
            let seen = notified.clone();
            source.inner.on_new_frame(Arc::new(move || {
                if foreground {
                    seen.store(true, Ordering::Relaxed);
                }
                wake.notify_one();
            }));
        }
        let mut receiver = InputReceiver::new();
        let mut input = SessionInput::new(sink);
        let mut file_tasks: Vec<JoinHandle<Result<Vec<FileResult>, NetError>>> = Vec::new();
        // 会话结束时通知剪贴板同步停下（它的流要等连接关闭才会断）。
        let (stop_clip, clip_stopped) = tokio::sync::watch::channel(false);
        // 剪贴板：双方都支持、本机允许并且有剪贴板时才同步。
        let clipboard = opts
            .clipboard
            .clone()
            .filter(|_| opts.permissions.clipboard && caps.has(Caps::CLIPBOARD));
        // 控制端显示画面的区域（宽 << 16 | 高；0 表示不限），由“画面区域”流更新（见 StreamKind::View）
        let view = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let view_ok = caps.has(Caps::VIEW_SIZE);
        let audio = opts
            .audio
            .clone()
            .filter(|_| opts.permissions.audio && caps.has(Caps::AUDIO));
        let (mut input_events, mut bad_datagrams) = (0u64, 0u64);
        let mut input_denied = 0u64;
        let rtt_us = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
        // 两端都支持 H.264 就用它，否则用块编码。
        let mut pressure = None;
        let encoder: Box<dyn VideoEncoder> = if caps.common(Caps::H264) == Caps::H264 {
            let mut h264 =
                H264Encoder::with_max_bps(opts.fps, opts.max_bps).with_policy(&opts.policy);
            let wake = Arc::clone(&frame_wake);
            if trial == Some(true)
                && !compact
                && std::env::var_os("PEERDESK_STATIC_RESTORE").is_some_and(|v| v == "1")
            {
                h264.enable_static_restore();
            }
            #[cfg(target_os = "macos")]
            if crate::latency::vt_zero_delay() {
                h264 = h264.with_hardware(peerdesk_media::open_foreground_vt);
            }
            pressure = h264
                .live_capture_pressure(crate::latency::vt_callback(), move || wake.notify_one());
            Box::new(h264)
        } else {
            Box::new(TileEncoder::new())
        };
        let codec = encoder.codec();
        let ab_label = trial.map_or_else(String::new, |enabled| {
            let sid = link
                .session_id()
                .map_or(0, |[a, b, c, d, ..]| u32::from_be_bytes([a, b, c, d]));
            crate::note!(
                info,
                "latency_ab v=1 role=host id={sid:08x} group={}",
                if enabled { "B" } else { "A" }
            );
            format!(
                " ab_id={sid:08x} ab_group={}",
                if enabled { "B" } else { "A" }
            )
        });
        let switches = HostSwitches::new(&crate::switches::env, opts.session.caps, caps);
        // group 只是控制端发来的选择，实际开了什么看这一行（Android 和不带选择的旧控制端也有）
        crate::note!(
            info,
            "low_latency v=1 role=host codec={codec:?} enabled={} foreground={} vt_requested={} vt_zero_delay={} {switches}",
            u8::from(crate::latency::enabled()),
            u8::from(foreground),
            u8::from(pressure.is_some()),
            u8::from(cfg!(target_os = "macos") && crate::latency::vt_zero_delay())
        );
        let backend = Arc::new(Mutex::new(String::new()));
        let (office, probes) = crate::office_session::sender(caps, link.now());
        let (jobs, encoded_rx) = spawn_office_encoder(
            encoder,
            Arc::clone(&backend),
            caps.h264_proof(),
            office,
            foreground,
        );
        // 详情面板：对方支持时每秒发一次本机状态；本机到路由器的往返在后台测
        let send_stats = caps.has(Caps::HOST_STATS);
        let router_ms = Arc::new(std::sync::atomic::AtomicU32::new(u32::MAX));
        let router_task =
            send_stats.then(|| tokio::spawn(crate::gateway::watch_router(Arc::clone(&router_ms))));
        let mut screen_size = (0u16, 0u16);
        let mut media = MediaSender::detached(
            SenderConfig {
                fps: opts.fps,
                start_bps: opts.start_bps,
                min_bps: MIN_BPS,
                max_bps: opts.max_bps,
                profile: Profile::select(rtt_us, false, false),
                deadline_us: FRAME_DEADLINE_US,
                max_payload: link.max_payload(),
                estimator: EstimatorKind::PRODUCT,
                policy: opts.policy,
            },
            codec,
        );
        crate::note!(info, "内容策略：{}", opts.policy.name);
        media.set_reports(true);
        let spacing = std::env::var_os("PEERDESK_PARITY_SPACING").is_some_and(|v| v == "1");
        let defer_probe = std::env::var_os("PEERDESK_DEFER_PROBE").is_some_and(|v| v == "1");
        let burst_tail = std::env::var_os("PEERDESK_BURST_TAIL").is_some_and(|v| v == "1");
        let probe_detail = std::env::var_os("PEERDESK_PROBE_DETAIL").is_some_and(|v| v == "1");
        if spacing || defer_probe || burst_tail || probe_detail {
            media.set_planner_policy(peerdesk_core::media::planner::Policy {
                spacing,
                defer_probe,
                burst_tail,
                probe_detail,
                ..Default::default()
            });
            crate::note!(
                info,
                "调度试验 spacing={spacing} defer_probe={defer_probe} burst_tail={burst_tail} probe_detail={probe_detail}"
            );
        }
        let stage_on = caps.has(Caps::STAGE_TIMING);
        if stage_on {
            media.enable_stage_timing();
        }
        let mut peer_stage = peerdesk_core::stage_feedback::Latest::default();
        // 画面静止时定期探测链路，会话开始先探测再出第一幅画面（对端能测填充包的包串速率时）
        media.set_idle_probe(caps.has(Caps::PROBE_TRAIN));
        // 起步探测、延迟阶段 1 和 2 的改动、清晰起步：每项是什么、为什么没开，见 crate::switches
        switches.apply(&mut media);
        // 双方都支持 RS 纠错时用它（老版本只认异或）
        let fec = if caps.has(Caps::FEC_RS) {
            Fec::Rs
        } else {
            Fec::Xor
        };
        media.set_fec(fec);
        if caps.h264_proof().is_some() && caps.has(Caps::OFFICE_REPAIR.with(Caps::FEC_RS)) {
            media.enable_recovery_preview();
        }
        let mut encoded_rx = encoded_rx;
        // 清晰起步提前编的清晰帧。首帧的画面留到它发布，提前编用同一幅
        let (rehearsed_tx, mut rehearsed_rx) =
            mpsc::unbounded_channel::<Option<Box<rehearsal::Ready>>>();
        let mut rehearsed: Option<Box<rehearsal::Ready>> = None;
        let mut first_input: Option<(Frame, Time, u64)> = None;
        // 判断画面变没变：来源会报告变化计数时用它；否则和上一幅比较。
        let mut last_seq: Option<u64> = None;
        let mut last_screen: Option<Frame> = None;
        // 告诉采集端的编码尺寸（变了才再告诉）
        let mut target_size: Option<(u16, u16)> = None;
        // 编码线程只接收一个任务。操作首图与后续最新变化在准入前分开保存。
        let mut encoding = false;
        let mut encoding_input = false;
        let mut ingress = IngressTurn::default();
        let mut pending_change = false;
        let mut pending = pending::Pending::default();
        let mut change_wait = change_wait::ChangeWait::default();
        let mut planning = plan_log::PlanLog::default();
        let mut retry_at = None;
        let mut poll_at = None;
        let mut blocked_change = false;
        let mut motion_change = false;
        let mut feedback_watch = FeedbackWatch::default();
        let mut feedback_lost = false;
        // 操作到画面（见 peerdesk_core::reaction）：帧包含到第几个输入、本端各段的时间。本端的统计行总是有；
        // 戳只在对方也支持时发。`encoding_changed` 是正在编的那一帧画面变没变（没变的是补清晰等）。
        let send_stamps = caps.has(Caps::INPUT_STAMP);
        let mut stamper = HostStamper::new();
        let mut encoding_changed = false;
        // 最近一次交给硬编的变化画面。成品晚到且又有新变化在等时，凭它单独取回成品。
        let mut submitted: Option<(Frame, Time, u64)> = None;

        // 每秒一行统计写进日志，用户发日志就能看到真实效果。
        let mut stats_tick = tokio::time::interval(STATS_EVERY);
        // 发送节奏（实验，默认关闭：关闭时队列每次一下发空，和原来一样）。见 peerdesk_core::pacer。
        let pacing = opts.pacing;
        let mut pacer = peerdesk_core::pacer::Pacer::new(link.now());
        let mut pace_tick = tokio::time::interval(Duration::from_micros(PACE_TICK_US));
        let mut cc_tick = tokio::time::interval(CC_TICK);
        cc_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        pace_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        stats_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut last_stats = media.stats();
        let mut last_encode_us = 0u64;
        let mut encode_window = crate::diag::EncodeWindow::default();
        let mut send_work = SendWork {
            office: probes,
            ..Default::default()
        };
        let sid = crate::ledger::sid_of(&link);
        let mut buffer = backlog::Backlog::default();
        buffer.ledger = ledger::Ledger::new(link.now(), sid.clone());
        let peer = link.remote_addr();
        let build = opts.record.as_ref();
        crate::note!(
            info,
            "session v=1 role=host sid={sid} version={} commit={} codec={codec:?} address_family={} rtt_us={} fps_cap={} start_kbps={} max_kbps={} view_only={} caps={} caps_hex={:#x} local_caps_hex={:#x}",
            crate::ledger::Na(build.and_then(|b| b.program_version.as_deref())),
            crate::ledger::Na(build.and_then(|b| b.commit.as_deref())),
            if peer.is_ipv6() { "v6" } else { "v4" },
            link.rtt().as_micros(),
            opts.fps,
            opts.start_bps / 1000,
            opts.max_bps / 1000,
            u8::from(opts.view_only),
            crate::ledger::caps_names(caps),
            caps.0,
            opts.session.caps.0
        );
        crate::ledger::log_machine();
        let mut last_budget = 0usize;
        let mut picture_scale = None;
        let mut last_quic = link.quic_stats();
        // 这一秒里编码和准备画面的总耗时、帧数（统计行用平均值，单帧的值跳得厉害）
        let mut window = (0u64, 0u64, 0u64);
        // 会话记录：握手完成、循环开始时打开（见 crate::host_record）。本端自己出的错记在 `failed` 里，决定结束原因。
        let mut journal = opts.record.as_ref().and_then(|setup| {
            let params = RecordParams {
                session_id: link.session_id().ok(),
                caps: caps.0,
                codec: if codec == Codec::H264 { "h264" } else { "tile" },
                estimator: media.estimator(),
                policy: opts.policy.name,
                fps: opts.fps,
                start_bps: opts.start_bps,
                max_bps: opts.max_bps,
                wall_start_us: wall_now_us(),
            };
            HostJournal::open(setup, &params, link.now(), last_quic)
        });
        let mut failed = false;
        // 文件连接仍可能与画面共用物理出口，图片同步保留让路机制。
        let video_share = Arc::new(crate::side::VideoShare::default());

        let end = loop {
            // 反馈释放了在途窗口或者大帧末片离队。只为已被网络挡下的变化或就绪成品
            // 补一次唤醒，仍从采集器取最新内容，再按正常准入和帧率处理。
            if blocked_change && media.transport_ready(link.now(), &pacer, pacing) {
                blocked_change = false;
                frame_wake.notify_one();
            }
            match media.sharp_rehearsal() {
                Rehearsal::Wait => {}
                Rehearsal::Discard => {
                    if let Some(ready) = rehearsed.take() {
                        rehearsal::retire(ready.encoder);
                    }
                }
                Rehearsal::Publish if encoding => {}
                Rehearsal::Publish => {
                    if let Some(mut ready) = rehearsed.take() {
                        ready.input.0.frame_id = media.next_frame_id();
                        if jobs.task(rehearsal::Task::Adopt(ready)).is_err() {
                            failed = true;
                            break "编码线程结束".to_owned();
                        }
                        encoding = true;
                        encoding_changed = false;
                        encoding_input = false;
                    }
                }
            }
            video_share.set(encoding || !pacer.is_empty());
            // 仅暂停接收新的数据报和流。已有控制流的关闭消息始终先于成品。
            let service_output = ingress.yield_to_output(
                foreground && encoding && (encoding_input || stamper.pending_change()),
                || !encoded_rx.is_empty() && !link.is_closed(),
            );
            tokio::select! {
                // 按顺序检查：先处理收到的数据报（输入、反馈）和控制消息，最后才采集、编码下一帧。
                // 编码可能要好几毫秒；不这样排，编码期间到达的输入要排在后面。
                biased;
                datagram = link.recv(), if !service_output => match ingress.received(datagram) {
                    Ok((header, payload)) => match header.channel {
                        Channel::Input => match receiver.on_packet(&payload) {
                            Ok(events) => {
                                let count = u64::try_from(events.len()).unwrap_or(u64::MAX);
                                if opts.permissions.input {
                                    if !events.is_empty() {
                                        media.end_startup_refinement();
                                    }
                                    // 只记录该包真正补齐的操作。重传可能由另一包先送达，
                                    // 合成的 ReleaseAll 只会在批首，不改变从批尾倒推的编号。
                                    #[cfg(feature = "input-trace")]
                                    for (event, left) in events.iter().zip((1..=events.len()).rev()) {
                                        if peerdesk_core::reaction::counts(event) {
                                            let seq = receiver.next_expected().wrapping_sub(u32::try_from(left).unwrap_or_default());
                                            input_step!("input_received", seq, header.seq);
                                        }
                                    }
                                    let inject_start = link.now();
                                    let mut motion = false;
                                    for event in &events {
                                        motion |= input.inject(event, link.now());
                                    }
                                    if !events.is_empty() {
                                        let took = link.now().since(inject_start);
                                        buffer.gaps.input(took);
                                        buffer.ledger.injected(took);
                                    }
                                    let discrete = events.iter().any(peerdesk_core::reaction::counts);
                                    let injected = discrete.then(|| link.now());
                                    if let Some(at) = injected {
                                        let next = receiver.next_expected();
                                        stamper.injected(at, next);
                                        if foreground {
                                            // 从尾部还原线上编号。丢包补出的 ReleaseAll 只可能在开头。
                                            for (event, remaining) in events.iter().zip((1..=events.len()).rev()) {
                                                if peerdesk_core::reaction::counts(event) {
                                                    source.inner.on_operation(next.wrapping_sub(u32::try_from(remaining).unwrap_or_default()));
                                                }
                                            }
                                        }
                                    }
                                    if discrete || motion {
                                        source.inner.on_interaction();
                                        if foreground && last_seq.is_some() && !pending_change {
                                            let now = link.now();
                                            if let Some(at) = injected {
                                                media.note_operation(at);
                                            } else {
                                                media.note_interaction(now);
                                            }
                                            if poll_at.is_none() && !notified.load(Ordering::Relaxed) {
                                                poll_at = media.input_poll_at(now).map(|at| deadline(now, at));
                                            }
                                        }
                                    }
                                    input_events = input_events.saturating_add(count);
                                } else {
                                    // 没有输入权限：丢弃，但照常确认，免得对端一直重发。
                                    input_denied = input_denied.saturating_add(count);
                                }
                                let ack = receiver.next_expected().to_be_bytes();
                                if let Err(e) = link.send(Channel::Input, &ack) { break e.to_string(); }
                            }
                            Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                        },
                        // 控制通道的数据报是观看端的反馈：哪些帧到了、链路有没有积压。
                        Channel::Control => {
                            match send_work.feedback.measure(|| media.on_control_feedback(link.now(), header.flags, &payload, &mut peer_stage)) {
                                Ok(result) => {
                                    if result.stage == peerdesk_core::media::StageDisposition::Rejected {
                                        bad_datagrams = bad_datagrams.saturating_add(1);
                                    }
                                    let network = result.effect.network().is_some();
                                    if network {
                                        feedback_watch.received(link.now());
                                        if let Some(j) = &journal {
                                            j.feedback(link.now(), &media);
                                        }
                                        if let Some(seen) = media.last_observation() {
                                            buffer.ledger.feedback(link.now(), &seen.feedback);
                                        }
                                        keep_measures(&mut media, &mut buffer.ledger, journal.as_ref());
                                    }
                                    result.effect.apply(&mut media, &mut pacer);
                                    if network {
                                        if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media, &mut send_work, &mut buffer) {
                                            break e.to_string();
                                        }
                                    }
                                }
                                Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                            }
                        },
                        Channel::Cursor | Channel::Video | Channel::Clipboard | Channel::File | Channel::Audio => {
                            bad_datagrams = bad_datagrams.saturating_add(1);
                        }
                    },
                    Err(NetError::Closed(why)) => break why,
                    Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                },
                stream = link.accept_stream(), if !service_output => match ingress.received(stream) {
                    Ok((send, mut recv)) => {
                        let tools = ToolContext::new(&opts, &link, caps);
                        let view_only = opts.view_only;
                        let clipboard = clipboard.clone();
                        let file_permission=opts.permissions.files;
                        let audio = audio.clone();
                        let view = Arc::clone(&view);
                        let link = Arc::clone(&link);
                        let video_share = Arc::clone(&video_share);
                        let mut clip_stopped = clip_stopped.clone();
                        file_tasks.push(tokio::spawn(async move {
                            let kind = read_kind(&mut recv).await?;
                            if view_only && kind != StreamKind::View {
                                return Err(NetError::Protocol("被控端仅允许观看画面"));
                            }
                            match kind {
                                kind @ (StreamKind::File | StreamKind::Browse | StreamKind::Terminal | StreamKind::Power) => {
                                    serve_tool_stream(kind, send, recv, &tools).await
                                }
                                StreamKind::Clipboard => {
                                    let Some(clipboard) = clipboard else {
                                        return Err(NetError::Protocol("没有协商剪贴板，或者本机不允许"));
                                    };
                                    tokio::select! {
                                        r = crate::clipsync::channel::host(
                                            send, recv, clipboard.0, link, caps, file_permission, video_share,
                                        ) => r?,
                                        _ = clip_stopped.wait_for(|stop| *stop) => {}
                                    }
                                    Ok(Vec::new())
                                }
                                StreamKind::Audio => {
                                    let Some(audio) = audio else {
                                        return Err(NetError::Protocol("没有协商声音，或者本机不允许"));
                                    };
                                    // 声音流开着就一直发：控制端关掉声音（流结束）或会话结束时停
                                    let stopped = async move {
                                        let _ = clip_stopped.wait_for(|stop| *stop).await;
                                    };
                                    crate::audio::send(&link, audio.0.as_ref(), recv, stopped).await?;
                                    drop(send);
                                    Ok(Vec::new())
                                }
                                StreamKind::View if !view_ok => {
                                    Err(NetError::Protocol("没有协商画面区域"))
                                }
                                // 控制端窗口大小：每次 4 字节，流结束（控制端走了）就停
                                StreamKind::View => {
                                    let mut buf = [0u8; 4];
                                    while recv.read_exact(&mut buf).await.is_ok() {
                                        view.store(u32::from_be_bytes(buf), Ordering::Relaxed);
                                    }
                                    drop(send);
                                    Ok(Vec::new())
                                }
                                StreamKind::Control
                                | StreamKind::Signal
                                | StreamKind::Crash
                                | StreamKind::SessionLog | StreamKind::QualityLog
                                | StreamKind::Update => {
                                    Err(NetError::Protocol("会话里不该出现这种流"))
                                }
                            }
                        }));
                    }
                    Err(e) => break e.to_string(),
                },
                msg = ctrl_rx.recv() => match msg {
                    Some(Control::Ping { nonce }) => {
                        let pong = write_control(&mut ctrl_send, &Control::Pong { nonce }).await;
                 if let Err(e) = pong { break e.to_string(); }
                    }
                    Some(Control::Bye) => break crate::reason::PEER_ENDED.to_owned(),
                    // 控制流断了：网络断开时报网络原因（控制端据此换通道重连），否则是对端结束。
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
                // 提前编的清晰帧好了（或者编不了）。结论来之前先留着，回到循环开头按结论办
                Some(ready) = rehearsed_rx.recv() => {
                    if ready.is_none() {
                        media.cancel_sharp_rehearsal();
                    }
                    rehearsed = ready;
                }
                // 编码线程交回一帧：切片发出。
                done = encoded_rx.recv() => {
                    input_step!("encode_received", done.as_ref().map_or(0, |d| d.job.frame_id), u8::from(service_output));
                    encoding = false;
                    // 编码期间有待派发的画面，立即重新准入，不等采集节拍
                    if pending_change {
                        frame_wake.notify_one();
                    }
                    if !source.current() {
                        break STOPPED_BY_HOST.to_owned();
                    }
                    let Some(done) = done else {
                        failed = true;
                        break "编码线程结束".to_owned();
                    };
                    input_step!("encoded_rx", done.job.frame_id);
                    send_work.resyncs+=u32::from(done.office_resync);
                    last_encode_us = done.took;
                    window = (window.0.saturating_add(done.took), window.1.saturating_add(done.convert), window.2 + 1);
                    let encoded_bytes = encoded_info(&done.result).map(|info| info.0);
                    let timing = done.timing;
                    media.set_output_pending(timing.awaiting_output);
                    if timing.awaiting_output {
                        if let Some(p) = &pressure {
                            p.watch_late_output();
                        }
                    }
                    encode_window.add(done.took, &done.timing, encoded_bytes);
                    if let Ok((Some(encoded),_))=&done.result {
                        if let Ok((_,data))=FrameHeader::parse(&encoded.payload){
                            if let Some(body)=data.strip_prefix(crate::office::delta::TAG) {
                                match body {
                                    [0,0,..]=>send_work.refinements+=1,
                                    [_,_,1,..]=>send_work.strips+=1,
                                    [_,_,2,..]=>send_work.edits+=1,
                                    [_,_,3,..]=>send_work.drags+=1,
                                    _=>{}
                                }
                            }
                        }
                    }
                    last_budget = done.job.budget;
                    let frame_id = done.job.frame_id;
                    let scale = done.job.scale_permille;
                    let view = done.job.view;
                    media.set_max_payload(link.max_payload());
                    let output_path = media.output_deadline(link.now());
                    let seen = ledger::Encoded::of(&done);
                    buffer.ledger.encoded(link.now(), &seen);
                    let (finished, finish_ns) = send_work.packetize.measure_timed(|| done.finish(&mut media, link.now(), journal.as_ref()));
                    let out = match finished {
                        Ok(out) => out,
                        Err(e) => {
                            failed = true;
                            break e.to_string();
                        }
                    };
                    input_step!("packed", frame_id);
                    if frame_log.enabled() {
                        let bytes = out.iter().map(|o| o.body.len()).sum::<usize>();
                        frame_log.compressed(frame_id, crate::framelog::unix_us(), u64::try_from(bytes).unwrap_or(u64::MAX));
                    }
                    // 这一帧第一次带上新输入（或者是它后面重复的几帧）：戳先于画面的分片发出
                    let stamp = stamper.encoded_output(link.now(), frame_id, &timing, !out.is_empty());
                    if let Some(stamp) = stamp.filter(|_| send_stamps) {
                        let _ = link.send(Channel::Control, &stamp.encode());
                    }
                    if out.is_empty() {
                        continue;
                    }
                    let operation = stamp.filter(|s| s.frame_id == frame_id);
                    if let Some(stamp) = &operation {
                        buffer.ledger.operation(stamp);
                    }
                    buffer.ledger.published(link.now(), frame_id, &seen, &out, operation.is_some(), || {
                        let quic = link.quic_stats();
                        ledger::Wire {
                            pace_bps: media.pacing_bps(pacing),
                            target_bps: media.rate_bps(),
                            cwnd: quic.cwnd,
                            quic_queued: quic.queued_bytes,
                            pacer_queued: u64::try_from(pacer.queued_bytes()).unwrap_or(u64::MAX),
                            in_flight: media.in_flight(),
                        }
                    });
                    if opts.on_picture.is_some() {
                        // 小窗口本来就看不到的像素不作为低清凭据。
                        let visible = peerdesk_core::scale::fit(screen_size, view);
                        let actual = peerdesk_core::scale::encode_size(screen_size, scale, view);
                        picture_scale = Some(visible_scale(visible, actual));
                    }
                    if let Some(bytes) = encoded_bytes.filter(|&n| n >= backlog::LARGE) {
                        buffer.queued(bytes, link.now(), &out, finish_ns, fec);
                    }
                    buffer.trains.ready(frame_id, || link.now());
                    media.enqueue_frame(link.now(), &mut pacer, out);
                    // 戳会跨帧重发，只给真实出帧记一次账。
                    if let Some(first) = operation {
                        let queue_us = media.send_budget(&pacer).occupancy_us(media.pacing_bps(pacing));
                        planning.output(output_path.queued(&first, queue_us));
                    }
                    if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media, &mut send_work, &mut buffer) { break e.to_string(); }
                    tracer.record(link.now(), trace, Stage::FrameSent, u64::from(media.stats().frames));
                    if let Some((frame, captured_at, generation)) = first_input.take() {
                        if let Some(job) = media.take_sharp_rehearsal(link.now()) {
                            let done = rehearsed_tx.clone();
                            let task = rehearsal::Rehearse { job, frame, captured_at, generation, done };
                            if jobs.task(rehearsal::Task::Rehearse(task)).is_err() {
                                failed = true;
                                break "编码线程结束".to_owned();
                            }
                        }
                    }
                }
                _ = cc_tick.tick() => {
                    if feedback_watch.expired(link.now()) {
                        feedback_lost = true;
                        break crate::node::FEEDBACK_LOST.to_owned();
                    }
                    // 网络控制器的定时任务：应用受限的预算、定期探测；要探测时交给节奏器发
                    send_work.tick.measure(|| media.on_tick(link.now()));
                    keep_measures(&mut media, &mut buffer.ledger, journal.as_ref());
                    for cluster in media.take_probes_for(&pacer) {
                        buffer.trains.enqueue(cluster);
                        pacer.push_probe(cluster);
                    }
                    if !encoding && !pending_change {
                        if let Some(packet) = media.take_burst_tail(link.now(), &pacer) {
                            pacer.push(vec![packet]);
                        }
                        if let Some(packet) = media.take_tail_probe(link.now(), &pacer) {
                            pacer.push(vec![packet]);
                        }
                    }
                    // 不管有没有新画面在等：它们等的可能就是关键帧的确认
                    if let Some(packet) = media.take_ack_probe(link.now(), &pacer) {
                        pacer.push(vec![packet]);
                    }
                    if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media, &mut send_work, &mut buffer) { break e.to_string(); }
                }
                _ = pace_tick.tick(), if !pacer.is_empty() => {
                    if let Err(e) = send_paced(&source, &link, &mut pacer, pacing, &mut media, &mut send_work, &mut buffer) { break e.to_string(); }
                }
                _ = stats_tick.tick() => {
                    buffer.flush(link.now(), false);
                    buffer.ledger.tick(link.now(), &media, media.pacing_bps(pacing), rtt_now_us(&link));
                    let mut work = std::mem::take(&mut send_work);
                    send_work.office=std::mem::take(&mut work.office);
                    crate::note!(info, target: "peerdesk::stats",
                        "发送同步耗时 次数/均值ns/最大ns feedback={} cc_tick={} finish_frame={} dispatch={} submit_batch={} office_tx rgb={} repair={} probes={} strips={} edits={} drags={} refine_frames={} protection={} resyncs={}{ab_label}",
                        work.feedback, work.tick, work.packetize, work.dispatch, work.submit,
                        caps.has(Caps::OFFICE_RGB),caps.has(Caps::OFFICE_REPAIR),work.probes,work.strips,work.edits,work.drags,work.refinements,
                        media.stats().office_protection.saturating_sub(last_stats.office_protection),work.resyncs);
                    let now = media.stats();
                    // 这一秒的平均编码耗时；这一秒没编码（画面静止）时沿用上一帧的
                    let (encode_us, convert_us) = match window {
                        (sum, conv, n) if n > 0 => (sum / n, conv / n),
                        _ => (last_encode_us, 0),
                    };
                    window = (0, 0, 0);
                    crate::note!(info, target: "peerdesk::stats",
                        "发送 帧 {} 关键帧 {} 画面 {} kbps 线上 {} kbps 目标 {} kbps 帧率上限 {} 编码 {} ms（其中准备画面 {} ms） 在途 {} KB 丢失 {} 重传 {} RTT {} ms 估计器 {} 纠错 {}‰ 画像 {}{ab_label}",
                        now.frames.saturating_sub(last_stats.frames),
                        now.keyframes.saturating_sub(last_stats.keyframes),
                        now.video_bytes.saturating_sub(last_stats.video_bytes) * 8 / 1000,
                        now.wire_bytes.saturating_sub(last_stats.wire_bytes) * 8 / 1000,
                        media.rate_bps() / 1000,
                        media.fps(),
                        encode_us / 1000,
                        convert_us / 1000,
                        media.in_flight() / 1024,
                        now.lost.saturating_sub(last_stats.lost),
                        now.retransmitted.saturating_sub(last_stats.retransmitted),
                        link.rtt().as_millis(),
                        media.estimator(),
                        media.fec_permille(),
                        media.profile_name(),
                    );
                    // 各模块这一秒的细节（见 crate::diag）：采集、编码、发送端、码率估计、QUIC，加上各模块的决定
                    if let Some(line) = source.inner.stats_line() {
                        crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
                    }
                    if let Some(line) = encode_window.take_line() {
                        crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
                    }
                    if let Some(line) = planning.take_line() {
                        crate::note!(info, target: "peerdesk::stats", "{line}");
                    }
                    if let Some(line) = change_wait.take_line() {
                        crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
                    }
                    if let Some(line) = stamper.take_line() {
                        crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
                    }
                    crate::note!(info, target: "peerdesk::stats",
                        "发送端 每帧预算 {} KB，在途 {} KB，排队待发 {} KB；收到重传请求 {} 片，重传 {} 片，\
                         没重传（刚重传过、可能还在路上）{} 片，没重传（这轮额度用完）{} 片；判定丢帧 {}{ab_label}",
                        last_budget / 1024,
                        media.in_flight() / 1024,
                        pacer.queued_bytes() / 1024,
                        now.nack_requests.saturating_sub(last_stats.nack_requests),
                        now.retransmitted.saturating_sub(last_stats.retransmitted),
                        now.resend_skipped.saturating_sub(last_stats.resend_skipped),
                        now.resend_capped.saturating_sub(last_stats.resend_capped),
                        now.lost.saturating_sub(last_stats.lost),
                    );
                    if let Some(line) = media.controller_line() {
                        crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
                    } else if let Some(o) = media.last_observation() {
                        crate::note!(info, target: "peerdesk::stats",
                            "码率估计 最近反馈：排队 {} ms，延迟趋势 {} ms，丢包 {}‰，送达 {} kbps，包串测速 {} kbps{ab_label}",
                            o.feedback.queue_delay_us / 1000,
                            crate::diag::signed_tenths(o.ext.trend_tenth_ms),
                            o.feedback.loss_permille,
                            u64::from(o.feedback.recv_bytes_per_s) * 8 / 1000,
                            u64::from(o.ext.train_bytes_per_s) * 8 / 1000,
                        );
                    }
                    let quic = link.quic_stats();
                    crate::note!(info, target: "peerdesk::stats", "{}{ab_label}", crate::diag::quic_line(&last_quic, &quic));
                    last_quic = quic;
                    if let Some(line) = crate::quicevents::take_line() {
                        crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
                    }
                    if let Some(j) = journal.as_mut() {
                        j.second(link.now(), now, quic, input_events.saturating_add(input_denied));
                    }
                    let events = media.take_timed_events();
                    if let Some(j) = &journal {
                        j.decisions(&events);
                    }
                    for (_, event) in events {
                        crate::note!(info, target: "peerdesk::stats", "决定 {event}{ab_label}");
                    }
                    if let (Some(hook), Some(scale)) = (&opts.on_picture, picture_scale) {
                        (hook.0)(scale,
                            now.frames.saturating_sub(last_stats.frames),
                            u32::try_from(link.rtt().as_millis()).unwrap_or(u32::MAX),
                            u32::try_from(media.rate_bps() / 1_000).unwrap_or(u32::MAX));
                    }
                    if send_stats {
                        let stats = peerdesk_core::stats::HostStats {
                            encoder: backend.lock().map(|b| b.clone()).unwrap_or_default(),
                            width: screen_size.0,
                            height: screen_size.1,
                            fps: u16::try_from(now.frames.saturating_sub(last_stats.frames)).unwrap_or(u16::MAX),
                            fps_cap: u16::try_from(media.fps()).unwrap_or(u16::MAX),
                            encode_ms: u16::try_from(encode_us / 1000).unwrap_or(u16::MAX),
                            target_kbps: u32::try_from(media.rate_bps() / 1000).unwrap_or(u32::MAX),
                            sent_kbps: u32::try_from(now.video_bytes.saturating_sub(last_stats.video_bytes) * 8 / 1000).unwrap_or(u32::MAX),
                            fec_permille: media.fec_permille(),
                            profile: media.profile_name().to_owned(),
                            router_ms: u16::try_from(router_ms.load(Ordering::Relaxed)).unwrap_or(peerdesk_core::stats::UNKNOWN),
                        };
                        if let Ok(bytes) = stats.encode() {
                            let _ = link.send(Channel::Control, &bytes);
                        }
                    }
                    last_stats = now;
                }
                poll_only = tick_or_wake(&mut ticker, &frame_wake, retry_at, poll_at) => {
                    poll_at = None;
                    let pickup_start = link.now();
                    let (frame, seq) = match source.frame() {
                        Ok(frame) => frame,
                        Err(reason) => break reason.to_owned(),
                    };
                    buffer.gaps.pickup(link.now().since(pickup_start));
                    let Some(frame) = frame else {
                        // 来源自然结束时发完最后一帧。等待编码期间撤权则连尾帧也不能发。
                        let last = if encoding { encoded_rx.recv().await } else { None };
                        if let Some(done) = last {
                            if !source.current() {
                                break STOPPED_BY_HOST.to_owned();
                            }
                            media.set_max_payload(link.max_payload());
                            let out = done.finish(&mut media, link.now(), journal.as_ref()).unwrap_or_default();
                            for o in out {
                                if !source.current() {
                                    break;
                                }
                                drop(link.send_flags(Channel::Video, o.flags, &o.body));
                            }
                        }
                        break "画面来源结束".to_owned();
                    };
                    let generation = source.inner.capture_generation();
                    screen_size = frame.size();
                    let captured = crate::framelog::unix_us();
                    let captured_at = link.now();
                    let changed = match seq {
                        Some(seq) => last_seq.replace(seq) != Some(seq),
                        None => {
                            let changed = !last_screen.as_ref().is_some_and(|l| l.same_content(&frame));
                            if changed {
                                last_screen = Some(frame.clone());
                            }
                            changed
                        }
                    };
                    if poll_only {
                        planning.polled(changed);
                    }
                    // 额外查槽未命中时不启动后台工作，不改已约好的节拍、反馈和超时。
                    if foreground && !changed && !pending_change && seq.is_some() && !notified.load(Ordering::Relaxed) {
                        poll_at = media.input_poll_at(captured_at).map(|at| deadline(captured_at, at));
                    }
                    if poll_only && !changed && !pending_change {
                        continue;
                    }
                    retry_at = None;
                    blocked_change = false;
                    if changed && media.stats().frames>0 {send_work.office.cancel();}
                    let sample = pending::Sample {
                        frame, generation, time: pending::SampleTime { at: captured_at, unix_us: captured },
                    };
                    pending.observe(&sample, changed, &mut stamper, &mut change_wait);
                    change_wait.pickup(captured_at, generation, changed);
                    pending_change |= changed;
                    if changed {
                        buffer.ledger.captured(captured_at);
                        motion_change |= input.take_motion(captured_at);
                        media.screen_changed(link.now());
                        frame_log.changed(captured);
                        stamper.changed(captured_at, Busy::of(encoding, encoding_changed));
                    }
                    // 每一轮都检查迟迟没有确认的帧（不能只在编帧时查：关键帧没确认时根本不编帧）
                    media.expire_unacked(link.now());
                    // 控制端窗口大小（变了的话画面不动也要按新尺寸编一帧）
                    let packed = view.load(Ordering::Relaxed);
                    media.set_view(Some((
                        u16::try_from(packed >> 16).unwrap_or(0),
                        u16::try_from(packed & 0xffff).unwrap_or(0),
                    )));
                    // 编码尺寸告诉采集端：能在显卡上缩放的来源之后就按它采（变了才告诉）
                    let native = source.inner.native_size();
                    if target_size.is_none() {
                        media.align_first_capture(&sample.frame, native);
                    }
                    let target = peerdesk_core::scale::even_size(
                        media.encode_size(native.unwrap_or(screen_size)),
                    );
                    if target_size.replace(target) != Some(target) {
                        source.inner.set_target_size(target);
                    }
                    use peerdesk_core::media::{admission::Decision, planner::{Capture, Recheck}};
                    let now = link.now();
                    let age = stamper.pending_age_us(now);
                    let capture = if !pending_change {
                        if !encoding && pressure.as_ref().is_some_and(|p| p.output_ready()) {
                            Capture::OutputReady
                        } else {
                            Capture::Idle
                        }
                    } else if (seq.is_some() || (foreground && matches!(&sample.frame, Frame::Rgb(_))))
                        && (age.is_some() || motion_change) {
                        match age {
                            Some(age_us) if pending.has_pair() => Capture::RetainedPair { age_us },
                            Some(age_us) => Capture::Operation { age_us },
                            None => Capture::Interactive,
                        }
                    } else {
                        Capture::Changed
                    };
                    if encoding && changed {
                        if let Some(p) = &pressure {
                            p.set_newer(true);
                        }
                    }
                    let plan = media.plan_frame(now, &pacer, pacing, capture, encoding);
                    // 成品被帧率挡下时也会定时复查，不能记成静止补清向输入让位。
                    if capture != Capture::OutputReady {
                        planning.observe(&plan);
                    }
                    if plan.opportunity().decision() == Decision::Start {
                        if let Some(age) = age {
                            planning.operation(plan.resources().deadline, age);
                        }
                    }
                    let decision = plan.opportunity().decision();
                    if age.is_some() && matches!(decision, Decision::Network(_)) {
                        planning.blocked(now, &plan, media.pending_frames());
                    }
                    let recheck = plan.recheck();
                    let try_compact = compact && (!adaptive_compact || plan.prefer_independent());
                    let retain = foreground && changed && plan.retain_operation();
                    let Some(start) = plan.into_start() else {
                        if retain {
                            pending.remember(sample);
                        }
                        match decision {
                            Decision::Encoding => change_wait.gate(captured_at, change_wait::Gate::Encoder),
                            Decision::Network(block) => {
                                change_wait.gate(now, block.into());
                                blocked_change = recheck == Recheck::Transport;
                                stamper.gated();
                            }
                            Decision::Cadence if pending_change => {
                                let gate = if matches!(recheck, Recheck::Decoder(_)) {
                                    change_wait::Gate::Decoder
                                } else {
                                    change_wait::Gate::Cadence
                                };
                                change_wait.gate(now, gate);
                            }
                            Decision::Unchanged | Decision::Cadence | Decision::Start => {}
                        }
                        if let Recheck::Decoder(at) | Recheck::Cadence(at) = recheck {
                            retry_at = Some(deadline(link.now(), at));
                        }
                        // 新变化这一刻开不了编时，已编好的成品不陪它等。输入戳和等待记账都不动，
                        // 取回后由 encoded_rx 分支立即为它重新准入。能开编时成品随新任务取回，
                        // 先单独取走反而让新任务空等自己的输出（仿真 60 帧场景少 5% 的帧）。
                        if foreground && pending_change && !encoding
                            && pressure.as_ref().is_some_and(|p| p.output_ready())
                        {
                            if let Some((held, held_at, held_generation)) = submitted.clone() {
                                let pickup = media
                                    .plan_frame(now, &pacer, pacing, Capture::OutputReady, false)
                                    .into_start();
                                if let Some(start) = pickup {
                                    let rtt = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
                                    let job = media.start_frame(start, rtt);
                                    input_step!("dispatched", job.frame_id);
                                    if let Some(p) = &pressure {
                                        p.set_newer(false);
                                        p.set_newer(true);
                                    }
                                    encoding_changed = false;
                                    encoding_input = false;
                                    if jobs.send((job, held, false, held_at, held_generation, None)).is_err() {
                                        failed = true;
                                        break "编码线程结束".to_owned();
                                    }
                                    encoding = true;
                                    continue;
                                }
                            }
                        }
                        continue;
                    };
                    let rtt = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
                    let (chosen, start, more) = pending.dispatch(sample, start);
                    let pending::Sample { frame, generation, time } = chosen;
                    let captured_at = time.at;
                    let job = media.start_frame(start, rtt);
                    frame_log.encoded(job.frame_id, time.unix_us);
                    let dispatched = link.now();
                    stamper.dispatched(dispatched, job.frame_id);
                    buffer.ledger.submitted(dispatched, job.frame_id, captured_at, pending_change);
                    change_wait.dispatched(dispatched, job.frame_id);
                    motion_change = false;
                    encoding_changed = std::mem::replace(&mut pending_change, more);
                    encoding_input = age.is_some();
                    if foreground && encoding_changed {
                        submitted = Some((frame.clone(), captured_at, generation));
                    }
                    if media.stats().frames == 0 {
                        first_input = Some((frame.clone(), captured_at, generation));
                    }
                    input_step!("dispatched", job.frame_id);
                    if let Some(p) = &pressure {
                        p.set_newer(false);
                        if more {
                            // 后继已到达，硬编等待也要看到这份压力。
                            p.set_newer(true);
                        }
                    }
                    let operation = age.filter(|_| try_compact).map(|us| Time(now.micros().saturating_sub(us)));
                    if jobs.send((job, frame, encoding_changed, captured_at, generation, operation)).is_err() {
                        failed = true;
                        break "编码线程结束".to_owned();
                    }
                    encoding = true;
                }
            }
        };

        // 先关闭编码线程的任务通道，避免在等待文件排空期间持有旧画面。
        drop(jobs);
        drop(encoded_rx);
        drop(pending);
        drop(last_screen);
        // 后面的文件排空、关流可能耗时，不能把它们计入媒体循环的观测年龄。
        let last_decode = media.last_decode(link.now());
        buffer.flush(link.now(), true);
        buffer.ledger.finish(link.now(), &media, rtt_now_us(&link));
        if let Some(line) = planning.take_line() {
            crate::note!(info, target: "peerdesk::stats", "{line}");
        }
        if let Some(line) = change_wait.take_line() {
            crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
        }
        // 对端是因为退出程序而关闭的连接：说清楚，界面显示“对方退出了”，而不是网络错误
        let end = if link.peer_quit() {
            crate::node::END_PEER_QUIT.to_owned()
        } else {
            end
        };
        let reason = end_reason(
            failed,
            link.peer_quit(),
            feedback_lost || link.lost_reason().is_some(),
        );
        let (sent, quic) = (media.stats(), link.quic_stats());
        crate::note!(
            info,
            "session_end v=1 role=host sid={sid} reason={reason:?} why={end:?} duration_us={} frames={} key_frames={} lost_frames={} video_bytes={} wire_bytes={} resent_parts={} rc_dropped={} probe_bytes={} quic_lost_packets={} quic_congestion_events={} input_events={input_events} input_denied={input_denied} bad_datagrams={bad_datagrams}",
            link.now().micros(),
            sent.frames,
            sent.keyframes,
            sent.lost,
            sent.video_bytes,
            sent.wire_bytes,
            sent.retransmitted,
            buffer.ledger.dropped(),
            sent.probes.bytes(),
            quic.lost_packets,
            quic.congestion_events,
        );
        // 会话记录收尾：最后不足一秒的汇总和结束记录；不等记录线程写完（它自己收尾、改名、清理）。
        if let Some(j) = journal.take() {
            // 最后不足一秒的测量和决定
            j.measures(&media.take_measures());
            j.decisions(&media.take_timed_events());
            drop(j.finish(
                link.now(),
                media.stats(),
                link.quic_stats(),
                input_events.saturating_add(input_denied),
                reason,
            ));
        }
        // 正常退出也要在等待网络收尾之前放开键鼠。
        drop(input);
        frame_log.flush();
        let bye = session.close(link.now(), &mut tracer);
        if feedback_lost {
            // Bye 表示主动结束，会禁止自动重连。超时时直接关闭旧连接并释放输入。
            link.close(crate::node::FEEDBACK_LOST);
        } else {
            let _ = write_control(&mut ctrl_send, &bye).await;
            let _ = ctrl_send.finish();
        }

        let _ = stop_clip.send(true);
        // 停采集可能要等待线程退出，先放开按键、通知对端和剪贴板。
        drop(source);
        if let Some(t) = &router_task {
            t.abort();
        }
        let mut files = Vec::new();
        for task in file_tasks {
            if let Ok(Ok(Ok(results))) = tokio::time::timeout(FILE_DRAIN_TIMEOUT, task).await {
                files.extend(results);
            }
        }
        link.close("bye");
        Ok(HostReport {
            peer_stage: peer_stage.get(),
            last_decode,
            peer: *link.peer_fingerprint(),
            suite: Some(suite),
            frames_sent: media.stats().frames,
            video_bytes: media.stats().video_bytes,
            frames_repaired: media.stats().lost,
            final_rate_bps: media.rate_bps(),
            profile: media.profile().name,
            input_events,
            input_denied,
            bad_datagrams,
            files,
            end,
            trace: tracer.dump(),
        })
    }
}

/// 文件、文件管理、终端、电源这几种流的服务所需：都不依赖画面，画面会话和不要画面的会话共用。
struct ToolContext {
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
            crate::browse::serve_with(
                send,
                recv,
                tools.files,
                &crate::files::Progress::default(),
                tools.caps,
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
            trace: _,
            trial: _,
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
    fn a_view_only_host_keeps_every_default_on_switch() {
        let caps = Caps::ALL.common(VIEW_ONLY_CAPS);
        let got = HostSwitches::new(&|_| None, VIEW_ONLY_CAPS, caps);
        assert_eq!(got.off().collect::<Vec<_>>(), []);
    }

    #[tokio::test]
    async fn cached_datagrams_cannot_starve_a_completed_operation() {
        let mut ingress = IngressTurn::default();
        let (input, mut network) = mpsc::unbounded_channel();
        let (worker, mut completed) = mpsc::unbounded_channel();
        for n in 1..=4 {
            input.send(n).unwrap();
        }
        worker.send(9).unwrap();
        let mut served = Vec::new();
        for _ in 0..3 {
            let deliver = ingress.yield_to_output(true, || !completed.is_empty());
            tokio::select! {
                biased;
                Some(n) = network.recv(), if !deliver => served.push(ingress.received(n)),
                Some(frame) = completed.recv() => served.push(frame),
            }
        }
        assert_eq!(served, [1, 9, 2]);
        assert!(!ingress.yield_to_output(true, || !completed.is_empty()));
        ingress.received(());
        assert!(!ingress.yield_to_output(false, || true));
        assert!(!ingress.yield_to_output(true, || true));
    }

    #[test]
    fn motion_priority_requires_a_recent_scroll_or_drag_and_one_new_picture() {
        struct Sink;
        impl InputSink for Sink {
            fn inject(&mut self, _event: &InputEvent) {}
        }
        let mut input = SessionInput::new(Box::new(Sink));
        let pointer = InputEvent::MouseMove { x: 5, y: 12 };
        let scroll = InputEvent::Wheel { dx: 0, dy: -120 };
        let start = Time::from_millis(1);
        let next = Time::from_millis(40);
        assert!(!input.inject(&pointer, start));
        assert!(!input.inject(&InputEvent::Wheel { dx: 0, dy: 0 }, start));
        assert!(!input.take_motion(next));
        assert!(input.inject(&scroll, start));
        assert!(!input.inject(&scroll, start));
        assert!(input.take_motion(next));
        assert!(!input.take_motion(next));
        input.inject(&scroll, start);
        assert!(!input.take_motion(Time::from_millis(122)));
        for button in [0, 2] {
            input.inject(&InputEvent::MouseButton { button, down: true }, start);
        }
        input.inject(
            &InputEvent::MouseButton {
                button: 0,
                down: false,
            },
            start,
        );
        input.inject(&pointer, start);
        assert!(input.take_motion(next));
        input.inject(&InputEvent::MouseRelative { dx: -1, dy: 0 }, start);
        assert!(input.take_motion(next));
        input.inject(&pointer, start);
        input.inject(&InputEvent::ReleaseAll, start);
        input.inject(&pointer, start);
        assert!(!input.take_motion(next));
        assert!(!peerdesk_core::reaction::counts(&scroll));
    }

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
    fn feedback_watch_allows_temporary_outages_but_not_a_stale_transport() {
        let mut watch = FeedbackWatch::default();
        assert!(!watch.expired(Time(30_000_000)));
        watch.received(Time(30_000_000));
        assert!(!watch.expired(Time(36_440_242)));
        watch.received(Time(36_440_242));
        assert!(!watch.expired(Time(44_440_241)));
        assert!(watch.expired(Time(44_440_242)));
        assert!(crate::reason::network_lost(crate::node::FEEDBACK_LOST));
        assert!(!crate::reason::network_lost(crate::reason::PEER_ENDED));
    }

    #[tokio::test(start_paused = true)]
    async fn pending_input_can_wake_between_ticks_without_moving_the_next_tick() {
        let start = tokio::time::Instant::now();
        let mut ticker = tokio::time::interval(Duration::from_millis(33));
        ticker.tick().await;
        let wake = tokio::sync::Notify::new();
        let at = start + Duration::from_millis(11);
        wake.notify_one();
        assert!(!tick_or_wake(&mut ticker, &wake, Some(at), None).await);
        assert_eq!(tokio::time::Instant::now(), start);
        assert!(!tick_or_wake(&mut ticker, &wake, Some(at), None).await);
        assert_eq!(tokio::time::Instant::now(), at);
        assert!(!tick_or_wake(&mut ticker, &wake, None, None).await);
        assert_eq!(
            tokio::time::Instant::now(),
            start + Duration::from_millis(33)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn missed_polls_keep_the_original_static_deadline_and_tick() {
        let start = tokio::time::Instant::now();
        let mut ticker = tokio::time::interval(Duration::from_millis(17));
        ticker.tick().await;
        let wake = tokio::sync::Notify::new();
        let resume = Some(start + Duration::from_millis(16));
        for ms in [4, 8, 12, 16] {
            let at = start + Duration::from_millis(ms);
            assert_eq!(
                tick_or_wake(&mut ticker, &wake, resume, Some(at)).await,
                ms < 16
            );
            assert_eq!(tokio::time::Instant::now(), at);
        }
        assert!(!tick_or_wake(&mut ticker, &wake, None, None).await);
        assert_eq!(
            tokio::time::Instant::now(),
            start + Duration::from_millis(17)
        );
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
                self.sampled = self.latest.load(Ordering::Relaxed);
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
        latest.store(2, Ordering::Relaxed);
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
    fn picture_only_keeps_negotiated_h264_proof_without_granting_audio() {
        let cfg = SessionConfig {
            device_id: 1,
            region: String::new(),
            caps: Caps::H264.with(Caps::H264_SAME_SOURCE).with(Caps::AUDIO),
            policy: peerdesk_core::crypto::Policy::recommended(),
            auth: Auth::Open,
            binding: Vec::new(),
        };
        let mut opts = HostOptions::new(cfg, 30, PathBuf::new());
        opts.restrict_to_picture();
        assert_eq!(
            opts.session.caps.h264_proof(),
            Some(ProofFormat::StationaryBand)
        );
        assert!(!opts.session.caps.has(Caps::AUDIO));
        assert!(!opts.permissions.audio);
    }

    fn software_encoder() -> Box<dyn VideoEncoder> {
        Box::new(H264Encoder::new(30).with_hardware(|_, _, _, _| Err("只用软件".into())))
    }

    #[test]
    fn independent_rgb_survives_loss_and_restarts_software_video() {
        use peerdesk_core::screen::Screen;

        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let (jobs, mut done) = spawn_encoder(
            software_encoder(),
            Arc::new(Mutex::new(String::new())),
            Some(ProofFormat::StationaryBand),
        );
        let mut decoder =
            crate::flat::Decoder::wrap(Box::new(peerdesk_media::H264Decoder::new().unwrap()));
        // 第一帧强制走视频。丢弃第一幅独立图，第二幅必须能单独解码。
        // 第四帧纹理装不下一个包，两个解码器都要能从这一帧开始。
        for id in 1..=4u32 {
            let mut rgb = Screen::new(320, 192, 0x123456);
            rgb.fill(8, 10, 120, 13, id * 0x234521);
            if id == 4 {
                for (i, p) in rgb.row_mut(0, 0, 320).iter_mut().enumerate() {
                    *p = u32::try_from(i).unwrap();
                }
            }
            let at = Time::from_millis(u64::from(id) * 50);
            let mut job = tx.start_frame(at, 40_000);
            job.frame_id = id;
            job.scale_permille = peerdesk_core::scale::FULL_PERMILLE;
            job.budget = 20_000;
            if id == 3 {
                job.lost.push(id - 1);
            }
            jobs.send((
                job,
                Frame::rgb(rgb.clone()),
                true,
                at,
                0,
                (id != 3).then_some(at),
            ))
            .unwrap();
            let output = done.blocking_recv().unwrap();
            let encoded = output.result.unwrap().0.unwrap();
            let (h, body) = FrameHeader::parse(&encoded.payload).unwrap();
            assert!(h.key && encoded.key);
            if matches!(id, 2 | 3) {
                assert_eq!(h.codec, Codec::Tile);
                assert!(output.hint.is_none());
                if id == 2 {
                    continue;
                }
            } else {
                assert_eq!(h.codec, Codec::H264);
            }
            let picture = decoder.decode(&h, body).unwrap().unwrap();
            assert_eq!((picture.width(), picture.height()), (320, 192));
            if id == 3 {
                assert_eq!(picture, &rgb);
            }
            if id == 4 {
                use peerdesk_core::video::VideoDecoder;
                let mut fresh = peerdesk_media::H264Decoder::new().unwrap();
                assert_eq!(fresh.decode(&h, body).unwrap(), Some(picture));
            }
        }
    }

    #[test]
    fn h264_worker_proves_only_negotiated_software_rgb() {
        use peerdesk_core::screen::Screen;

        for caps in [Caps::H264, Caps::H264.with(Caps::H264_SAME_SOURCE)] {
            let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
            let (jobs, mut done) = spawn_encoder(
                software_encoder(),
                Arc::new(Mutex::new(String::new())),
                caps.h264_proof(),
            );
            let frame = Frame::rgb(Screen::new(320, 192, 0x123456));
            let job = tx.start_frame(Time::ZERO, 1000);
            jobs.send((job, frame, true, Time::ZERO, 0, None)).unwrap();
            drop(jobs);
            let output = done.blocking_recv().unwrap();
            let packets = output.finish(&mut tx, Time::ZERO, None).unwrap();
            let mut rx =
                peerdesk_core::media::MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
            if let Some(format) = caps.h264_proof() {
                rx.enable_rgb_format(format);
            }
            let mut received = Vec::new();
            for (seq, p) in (1..).zip(packets) {
                received.extend(
                    rx.on_datagram_deferred(Time::ZERO, Time::ZERO, seq, p.flags, &p.body)
                        .unwrap(),
                );
            }
            assert_eq!(received.len(), 1);
            assert_eq!(received[0].hint.is_some(), caps.has(Caps::H264_SAME_SOURCE));
        }
    }

    #[test]
    fn capture_restart_severs_proof_without_stopping_software_encoding() {
        use peerdesk_core::screen::Screen;

        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let format = ProofFormat::StationaryBand;
        let (jobs, mut done) = spawn_encoder(
            software_encoder(),
            Arc::new(Mutex::new(String::new())),
            Some(format),
        );
        let rgb = Arc::new(Screen::new(320, 192, 0x123456));
        for (id, generation) in [(1, 7), (2, 7), (3, 8)] {
            let mut job = tx.start_frame(Time::ZERO, 1000);
            job.frame_id = id;
            if id > 1 {
                job.lost.push(id - 1);
            }
            jobs.send((
                job,
                Frame::Rgb(rgb.clone()),
                true,
                Time::ZERO,
                generation,
                None,
            ))
            .unwrap();
            let output = done.blocking_recv().unwrap();
            let encoded = output.result.unwrap().0.unwrap();
            let fresh = Source::with_format(format)
                .for_frame(id, &rgb, Some(&encoded))
                .unwrap();
            if id == 2 {
                assert_ne!(output.hint.unwrap(), fresh);
            } else {
                assert_eq!(output.hint, Some(fresh));
            }
        }
    }

    #[test]
    fn h264_proof_does_not_bridge_a_resolution_change() {
        use peerdesk_core::screen::Screen;

        let rgb = Arc::new(Screen::new(320, 192, 0));
        let frame = Frame::Rgb(rgb.clone());
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let mut encoder = software_encoder();
        let mut history = RgbProof::new(ProofFormat::StationaryBand);
        for (id, scale) in [(1, 500), (2, 1000), (3, 500)] {
            let mut job = tx.start_frame(Time::ZERO, 1000);
            job.frame_id = id;
            job.scale_permille = scale;
            let (encoded, _) = encode_job(encoder.as_mut(), &job, &frame, true).unwrap();
            let encoded = encoded.as_ref().unwrap();
            let fresh = Source::with_format(ProofFormat::StationaryBand)
                .for_frame(id, &rgb, Some(encoded))
                .unwrap();
            assert_eq!(
                history.hint(&job, &frame, &encoder.timing(), Some(encoded)),
                Some(fresh)
            );
        }
    }

    #[test]
    fn h264_proof_restarts_after_invalid_evidence() {
        use peerdesk_core::frame::{Nv12, TestGpuFrame};
        use peerdesk_core::screen::Screen;

        let rgb = Frame::rgb(Screen::new(16, 16, 0));
        let gpu = Arc::new(TestGpuFrame::new(Nv12::new(16, 16, vec![0; 384]).unwrap()));
        let timing = EncodeTiming {
            width: 16,
            height: 16,
            qp: Some(25),
            ..EncodeTiming::default()
        };
        let encoded = EncodedFrame {
            key: true,
            qp: timing.qp,
            payload: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 16,
                height: 16,
            }
            .frame(&[1]),
        };
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let mut job = tx.start_frame(Time::ZERO, 1000);
        job.scale_permille = 1000;
        for (frame, sample, output) in [
            (Frame::Gpu(gpu.clone()), timing, encoded.clone()),
            (
                rgb.clone(),
                EncodeTiming {
                    hardware: true,
                    ..timing
                },
                encoded.clone(),
            ),
            (
                rgb.clone(),
                EncodeTiming {
                    dropped: true,
                    ..timing
                },
                encoded.clone(),
            ),
            (
                rgb.clone(),
                EncodeTiming {
                    qp: Some(26),
                    ..timing
                },
                encoded.clone(),
            ),
            (
                rgb.clone(),
                timing,
                EncodedFrame {
                    qp: None,
                    ..encoded.clone()
                },
            ),
            (
                rgb.clone(),
                timing,
                EncodedFrame {
                    payload: vec![],
                    ..encoded.clone()
                },
            ),
            (Frame::rgb(Screen::new(32, 32, 0)), timing, encoded.clone()),
        ] {
            let mut history = RgbProof::new(ProofFormat::StationaryBand);
            job.frame_id = 1;
            let first = history.hint(&job, &rgb, &timing, Some(&encoded)).unwrap();
            job.frame_id = 2;
            assert_eq!(history.hint(&job, &rgb, &timing, None), None);
            let repeated = history.hint(&job, &rgb, &timing, Some(&encoded)).unwrap();
            assert_ne!(first, repeated);
            job.frame_id = 3;
            assert_eq!(history.hint(&job, &frame, &sample, Some(&output)), None);
            assert_eq!(
                history.hint(&job, &rgb, &timing, Some(&encoded)),
                Some(first)
            );
        }
        assert_eq!(gpu.reads(), 0);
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
                    input.inject(event, Time::ZERO);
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
