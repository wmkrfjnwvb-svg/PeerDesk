//! 控制端的一次会话：握手，接收并重组画面，发送输入，发送文件。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::crypto::Suite;
use peerdesk_core::file::FileMeta;
use peerdesk_core::frame::Picture;
use peerdesk_core::input::{InputEvent, InputSender};
use peerdesk_core::media::reports::{Report, Schedule};
use peerdesk_core::media::{DecodeJob, DecodeWorker, MediaReceiver};
use peerdesk_core::proto::{Caps, Channel, Control, Purpose};
use peerdesk_core::reaction::{FrameStamp, ReactionTracker, ReactionWindow, Shown};
use peerdesk_core::record::ViewResult;
use peerdesk_core::screen::Screen;
use peerdesk_core::session::{Session, SessionConfig, State};
use peerdesk_core::stage_feedback::Identity as FrameIdentity;
use peerdesk_core::trace::{Stage, TraceId, Tracer};
use peerdesk_core::video::{Codec, TileDecoder, VideoDecoder};
use tokio::sync::mpsc;
use tokio::time::MissedTickBehavior;

use crate::files::{send_files, FileResult};
use crate::host_record::{end_reason, wall_now_us};
use crate::stream::{
    control_reader, read_control, write_control, write_kind, StreamKind, HELLO_TIMEOUT,
};
use crate::view_record::{view_frame, ViewJournal, ViewParams};
use crate::{Fingerprint, Link, NetError};

/// 阶段快照的内层只容纳普通网络反馈。单独的送达确认要保留外层标志，
/// 否则发送端会把没有到达记录的补确认误当成新的零丢包、零排队测量。
fn network_feedback(
    report: Option<Report>,
    send: impl FnOnce(u8, &[u8]) -> Result<u32, NetError>,
) -> Result<Option<Vec<u8>>, NetError> {
    let Some(report) = report else {
        return Ok(None);
    };
    let flags = report.control_flags();
    if flags == 0 {
        return Ok(Some(report.body));
    }
    send(flags, &report.body)?;
    Ok(None)
}

// Link 把路径 MTU 缩小造成的 TooLarge 当作丢包，仍返回包号。
// 仅在诊断构建中核对计数。提交给 QUIC 不代表已经发到线上。
#[cfg(feature = "input-trace")]
fn input_submission(
    operation: Option<u32>,
    send: impl FnOnce() -> Result<u32, NetError>,
    too_large: impl Fn() -> u64,
) -> Result<Option<(u32, u32)>, NetError> {
    let before = operation.map(|seq| (seq, too_large()));
    let packet = send()?;
    Ok(before.and_then(|(seq, dropped)| (too_large() == dropped).then_some((seq, packet))))
}

/// 输入包的重发间隔：有未确认的事件时按这个间隔重发。
const INPUT_RESEND: Duration = Duration::from_millis(20);
/// 这么久一个包都没收到就认为网络断了（QUIC 保活每 2 秒一次，正常时不会这么久没包），
/// 不等 10 秒的空闲超时，好让界面尽快显示“网络重连中”并换通道。
const SILENCE_LOST_US: u64 = 3_000_000;

/// 仅首屏使用，在解码线程检查当前码流。放行后丢弃，后续不再检查。
pub type StartupProbe = Box<dyn FnMut(&DecodeJob) -> bool + Send>;

/// 一帧解码的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameResult {
    /// 出了画面。
    Shown,
    /// 没有画面可显示（例如解码器还没吐出来）。
    NoPicture,
    /// 解码失败。
    Failed,
}

/// 一帧在本端各段的耗时（微秒），按先后排。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameTiming {
    /// 解码的结果。
    pub result: FrameResult,
    /// 第一个包到收齐。
    pub assembly_us: u64,
    /// 收齐（最后一个包到）到开始解码，包含下面的排队。
    pub to_decode_us: u64,
    /// 其中在解码队列里等的时间。
    pub queue_us: u64,
    /// 解码调用用了多久。
    pub decode_us: u64,
    /// 解完到会话线程拿到结果。
    pub handoff_us: u64,
    /// 拿到结果时还有几帧在排队等解码。
    pub depth: u64,
}

/// 画面去向。窗口显示实现这个接口。
pub trait ScreenSink: Send {
    /// 握手谈定的能力。每条新连接通知一次。
    fn negotiated(&mut self, _caps: Caps) {}

    /// 解码线程交回了一帧，在显示之前通知。默认不要；只做记录，不能在里面等。
    fn frame_timing(&mut self, _timing: &FrameTiming) {}

    /// 收齐了一帧，还没交给解码线程。默认不要；只做记录，不能在里面等。
    fn frame_ready(&mut self, _job: &DecodeJob) {}

    /// 一次操作等到了第一幅带上它的画面（对方带 [`Caps::INPUT_STAMP`] 时才有）。默认不要；只做记录。
    fn reaction(&mut self, _reaction: &peerdesk_core::reaction::Reaction) {}

    /// 界面自己每十秒汇总收帧、解码、显示和操作到画面，会话循环不再写 `view_10s`、`view_10s_input`：同一件事只写一种行。
    fn keeps_own_totals(&self) -> bool {
        false
    }

    /// 一个输入事件的包已经交给网络。默认不要；只做记录，不能在里面等。
    fn input_sent(&mut self, _event: &InputEvent) {}

    /// 认证后由被控端声明的限制。每条新连接单独通知，独立于本地暂停输入。
    fn host_view_only(&mut self, _restricted: bool) {}

    /// 只通知选了 A/B 的桌面会话。短会话号与录制文件使用同一前缀。
    fn latency_trial(&mut self, _id: u32, _host_accepted: bool) {}

    /// 默认直接呈现。需要等待的窗口只缓存最新候选，不阻塞解码和反馈。
    /// `sharp_start`：这一场谈成了清晰起步。首幅画面什么时候显示由它定，窗口不能再加一道门槛
    /// （2027-01-02 真机：它 777 毫秒放行的首帧，又被窗口自己的 QP 门槛留到 1405 毫秒）。
    fn startup_probe(&self, _sharp_start: bool) -> Option<StartupProbe> {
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
    /// 往返时间（毫秒）。
    pub rtt_ms: u32,
    /// 接收端测得的丢包率（千分比）。
    pub loss_permille: u16,
    /// 排队延迟（毫秒）：链路被占满时变大。
    pub queue_ms: u32,
    /// 这一秒显示的帧数。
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
    /// 纠错方式（"RS" 或 "XOR"）。
    pub fec: &'static str,
    /// 被控端最近一次发来的状态（老版本不发）。
    pub host: Option<peerdesk_core::stats::HostStats>,
    /// 这一秒的收包、补包细账（手机端汇总进诊断日志）。
    pub detail: Box<LinkDetail>,
}

/// 这一秒的收包、补包细账。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LinkDetail {
    /// 平滑后的往返时间（微秒）。
    pub rtt_us: u64,
    /// 请求重传了几个分片，分几次请求。
    pub nack_shards: u32,
    /// 见上。
    pub nack_rounds: u32,
    /// 靠校验分片恢复的分片数，和因此收齐的包到达次数（RS 纠错时就是帧数）。
    pub recovered_shards: u64,
    /// 见上。
    pub parity_frames: u32,
    /// 没收齐就作废的帧。
    pub expired: u64,
    /// 重复的分片。
    pub duplicates: u64,
    /// 帧已经交付或作废之后才到的分片。
    pub stale: u64,
    /// 缺参考帧、等关键帧而没解的帧。
    pub skipped: u32,
    /// 解码失败的帧。
    pub bad: u32,
    /// 收齐的帧多过解码队列空位的次数。
    pub overflows: u32,
    /// 本机发出的 UDP 包，和其中判定丢了的。
    pub udp_sent: u64,
    /// 见上。
    pub lost_sent: u64,
    /// 收到的 UDP 包。
    pub udp_received: u64,
    /// 还没被确认的输入事件。
    pub input_unacked: u64,
    /// 等了太久没等到画面的操作。
    pub unanswered: u32,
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

/// 统计日志的一个窗口：上一次写日志时的累计值，以及这一秒里的帧数和最长间隔。
#[derive(Debug, Default)]
struct StatsWindow {
    office_early: u64,
    response_gaps: u32,
    overlays: u32,
    /// 这一秒最慢的一次解码（微秒）。
    decode_us: u64,
    /// 这一秒的操作到画面：新算法（帧上带输入序号）的各次和旧算法（操作后的下一幅画面）的各次。
    reaction: ReactionWindow,
    receive: receive::Details,
    frames: u32,
    max_gap_us: u64,
    bytes: u64,
    expired: u64,
    recovered: u64,
    bad: u32,
    /// 成功出图的入队等待和解码返回后的交接等待，均使用控制端时钟。
    decode_queue: crate::diag::Stat,
    handoff: crate::diag::Stat,
    /// 重组结果超过可用解码槽位的次数，不能由上屏记录反推。
    decode_overflows: u32,
    /// 这一秒的解码耗时（平均 / 最大）。
    decode: crate::diag::Stat,
    /// 这一秒交给界面显示的耗时（转成界面的图片格式等，平均 / 最大）。
    present: crate::diag::Stat,
    /// 上一秒末的累计值（算这一秒的增量）。
    assembled: u32,
    assembly_us: u64,
    nacks: u32,
    skipped: u32,
    duplicates: u64,
    stale: u64,
    /// 这一秒发出过几次重传请求、有几次收包靠校验分片补齐。
    nack_rounds: u32,
    parity_frames: u32,
}

mod ledger;
mod receive;
mod start_frame;
mod trial;

impl StatsWindow {
    fn add_response(
        &mut self,
        history: Option<&receive::History>,
        ledger: &mut ledger::Ledger,
        r: peerdesk_core::reaction::Reaction,
    ) {
        ledger.operation(&r);
        if let Some(history) = history {
            self.receive
                .add(history, self.reaction.totals().len(), r.seq, r.frame_id);
        }
        self.reaction.add(r);
    }
}

/// 按键或点击之后这么久还没有新画面，就不算这一次（多半是操作没有改变画面）。
const REACTION_LIMIT_US: u64 = peerdesk_core::reaction::REACTION_LIMIT_US;

/// 一组操作延迟的中位数和最大值（毫秒）。
fn response_p95(v: &[u64]) -> String {
    let mut sorted = v.to_vec();
    sorted.sort_unstable();
    sorted
        .get(
            sorted
                .len()
                .saturating_mul(95)
                .div_ceil(100)
                .saturating_sub(1),
        )
        .map_or_else(|| "NA".to_owned(), u64::to_string)
}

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
    /// 完整收到的帧数。
    pub frames_delivered: u64,
    /// 超时或被新帧取代而作废的帧数。
    pub frames_expired: u64,
    /// 收到的画面字节数。
    pub video_bytes: u64,
    /// 无法解码的帧数。
    pub bad_frames: u64,
    /// 靠纠错恢复的分片数。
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
    /// 会话结束时的往返延迟估计。
    pub rtt: Duration,
    /// 网络上实际发出和收到的字节数（含一切开销）。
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

/// 解码线程交回的结果：帧号、画面、解码耗时（微秒）、收到这一帧第一个分片的时间。
type Decoded = (
    u32,
    bool,
    bool,
    Result<Option<Picture>, peerdesk_core::Error>,
    u64,
    peerdesk_core::time::Time,
    peerdesk_core::stage_feedback::Record,
    peerdesk_core::time::Time,
);

/// 入线程队列时冻结；不是first_seen到完成的混合延迟。
struct DecodeTask {
    job: DecodeJob,
    enqueued: std::time::Instant,
}

/// 允许一次重组窗口的突发（补齐参考帧时会连续交出多帧），不让慢解码积压整场会话。
const DECODE_QUEUE_CAPACITY: usize = 16;

struct DecodeQueue {
    jobs: mpsc::Sender<DecodeTask>,
    // capacity 只反映排队任务。正在解码或等会话取回的帧也算积压。
    latest: Option<u32>,
    recovering: bool,
    resume_at: Arc<AtomicU32>,
}

impl DecodeQueue {
    /// 还有几帧在排队（不含正在解的）。
    fn waiting(&self) -> u64 {
        u64::try_from(DECODE_QUEUE_CAPACITY - self.jobs.capacity()).unwrap_or(u64::MAX)
    }

    fn completed(&mut self, frame: u32) {
        if self.latest == Some(frame) {
            self.latest = None;
        }
    }

    // 会话循环是唯一生产者，读取容量到入队期间可用槽只会增加。不能在此等解码，键鼠也走本循环。
    fn submit(
        &mut self,
        jobs: Vec<DecodeJob>,
        overflow: bool,
    ) -> Result<Option<FrameIdentity>, ()> {
        // 若当前仅有一个新关键帧且队列尚空，成功入队后可并行处理传输反馈。
        // 批量解阻、补链、溢出与排队中的任务仍由原反馈定时器或解码完成唤醒。
        let delivery = match jobs.as_slice() {
            [job]
                if job.header.key
                    && job.header.codec == Codec::H264
                    && !overflow
                    && !self.recovering
                    && self.latest.is_none() =>
            {
                Some(FrameIdentity {
                    frame: job.frame_id,
                    reference: job.ref_frame,
                    header: job.header,
                })
            }
            _ => None,
        };
        for job in jobs {
            let resume = self.recovering && job.header.codec == Codec::H264 && job.header.key;
            let frame = job.frame_id;
            input_step!("assembled", frame);
            input_step!(
                "decode_submit",
                frame,
                DECODE_QUEUE_CAPACITY - self.jobs.capacity()
            );
            self.jobs
                .try_send(DecodeTask {
                    job,
                    enqueued: std::time::Instant::now(),
                })
                .map_err(|_| ())?;
            self.latest = Some(frame);
            input_step!("decode_enqueued", frame);
            if resume {
                // 直到独立帧确实入队才允许跳过旧链。普通补片、首屏切尺寸均不触发。
                self.resume_at.store(frame, Ordering::Relaxed);
                self.recovering = false;
            }
        }
        self.recovering |= overflow;
        Ok(delivery)
    }
}

/// 一帧的分段账。各段由解码线程量好，这里只相减。
fn frame_timing(
    result: FrameResult,
    now: peerdesk_core::time::Time,
    (took, first_packet, completed): (u64, peerdesk_core::time::Time, peerdesk_core::time::Time),
    stage: peerdesk_core::stage_feedback::Record,
    depth: u64,
) -> FrameTiming {
    use peerdesk_core::stage_feedback::{DurationUs, Record};
    let us = |d: DurationUs| d.get().map_or(0, u64::from);
    let (assembly_us, queue_us) = match stage {
        Record::ReceiveDone {
            assembly, queue, ..
        } => (us(assembly), us(queue)),
        Record::Encoded { .. } => (0, 0),
    };
    FrameTiming {
        result,
        assembly_us,
        to_decode_us: completed
            .since(first_packet)
            .saturating_sub(assembly_us)
            .saturating_sub(took),
        queue_us,
        decode_us: took,
        handoff_us: now.since(completed),
        depth,
    }
}

/// 只有链路质量回调读取解码器名称。没有订阅时，不为每帧生成字符串或加锁。
#[derive(Clone)]
struct DecoderName(Option<Arc<std::sync::Mutex<String>>>);

impl DecoderName {
    fn new(hook: Option<&QualityHook>, read: impl FnOnce() -> String) -> Self {
        Self(hook.map(|_| Arc::new(std::sync::Mutex::new(read()))))
    }

    fn update(&self, read: impl FnOnce() -> String) {
        let Some(shared) = &self.0 else { return };
        let name = read();
        if let Ok(mut old) = shared.lock() {
            if *old != name {
                *old = name;
            }
        }
    }

    fn current(&self) -> String {
        self.0
            .as_ref()
            .and_then(|shared| shared.lock().ok())
            .map(|name| name.clone())
            .unwrap_or_default()
    }
}

/// 等异步解码器的输出时每段多久：每段之间看一眼有没有新任务，新帧最多因此晚这么久。
const OUTPUT_SLICE: Duration = Duration::from_millis(2);

/// 异步的系统解码器：这一帧还没出来、又没有新的帧要解时接着等，一解完就显示，不拖到下一帧。
/// 有新任务、会话结束、解码器说不用等了（它自己有时限）就停。
fn finish_output(
    worker: &mut DecodeWorker,
    jobs: &mpsc::Receiver<DecodeTask>,
    mut result: Result<Option<Picture>, peerdesk_core::Error>,
) -> Result<Option<Picture>, peerdesk_core::Error> {
    while result.is_ok() && worker.awaiting_output() && jobs.is_empty() && !jobs.is_closed() {
        match worker.wait_output(OUTPUT_SLICE) {
            Ok(None) => {}
            done => result = done,
        }
    }
    result
}

fn totals(media: &MediaReceiver) -> ledger::Totals {
    let (stats, reassembly) = (media.stats(), media.reassembly());
    ledger::Totals {
        expired: reassembly.expired,
        recovered: reassembly.recovered,
        skipped: u64::from(stats.skipped),
        nacks: u64::from(stats.nacks_sent),
        overflows: 0,
    }
}

fn rtt_now_us(link: &Link) -> u64 {
    u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX)
}

/// 启动解码线程。解码一帧要好几毫秒到几十毫秒，放在会话循环里会让本地的键鼠输入排队等它。
/// 任务通道关闭（会话结束）时线程退出。
fn spawn_decoder(
    decoder: Box<dyn VideoDecoder>,
    backend: DecoderName,
    clock: Arc<Link>,
    mut probe: Option<StartupProbe>,
    foreground: bool,
    #[cfg(feature = "soft")] mut office: Option<crate::office_session::Receive>,
) -> (DecodeQueue, mpsc::UnboundedReceiver<Decoded>) {
    let (jobs, mut job_rx) = mpsc::channel::<DecodeTask>(DECODE_QUEUE_CAPACITY);
    let resume_at = Arc::new(AtomicU32::new(0));
    let queue = DecodeQueue {
        jobs,
        latest: None,
        recovering: false,
        resume_at: Arc::clone(&resume_at),
    };
    let (done_tx, done_rx) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        if foreground {
            crate::note!(
                info,
                "codec_worker role=decoder qos={}",
                peerdesk_media::foreground_worker()
            );
        }
        let mut worker = DecodeWorker::new(decoder);
        let prepare = std::env::var_os("PEERDESK_PREPARE_NV12").is_some_and(|v| v == "1");
        while let Some(task) = job_rx.blocking_recv() {
            input_step!("decode_dequeued", task.job.frame_id);
            if task.job.frame_id < resume_at.load(Ordering::Relaxed) {
                continue;
            }
            input_step!("decode_start", task.job.frame_id);
            let dequeued = std::time::Instant::now();
            let queued = u64::try_from(dequeued.duration_since(task.enqueued).as_micros())
                .unwrap_or(u64::MAX);
            let job = task.job;
            let started = std::time::Instant::now();
            #[cfg(feature = "soft")]
            if let Some(state) = office.as_mut() {
                state.before_decode(&job);
            }
            let result = worker.decode(&job);
            let result = finish_output(&mut worker, &job_rx, result);
            #[cfg(feature = "soft")]
            let result = if let Some(state) = office.as_mut() {
                state.present(&job, result)
            } else {
                result
            };
            let took = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let completed = clock.now();
            input_step!("decode_end", job.frame_id);
            use peerdesk_core::stage_feedback::{DecodeResult, Identity, Record};
            let outcome = match &result {
                Ok(Some(_)) => DecodeResult::Picture,
                Ok(None) => DecodeResult::NoPicture,
                Err(_) => DecodeResult::Failed,
            };
            let snapshot = Record::receive_done(
                Identity {
                    frame: job.frame_id,
                    reference: job.ref_frame,
                    header: job.header,
                },
                outcome,
                Some(job.assembled_at.since(job.first_seen)),
                Some(queued),
                Some(took),
            );
            // 解码器可能在本帧从硬件换成软件。
            backend.update(|| worker.backend());
            // 参数集可能在没有出图的任务里，仍然按解码顺序读取。
            if probe.as_mut().is_some_and(|check| check(&job)) && matches!(result, Ok(Some(_))) {
                probe = None;
            }
            #[cfg(feature = "soft")]
            let overlay = office.as_ref().is_some_and(|state| state.overlay);
            #[cfg(not(feature = "soft"))]
            let overlay = false;
            // 收尾和首屏检查已结束。到 handoff 仍含发送结果和会话线程调度。
            input_step!("decode_ready", job.frame_id);
            if done_tx
                .send((
                    job.frame_id,
                    overlay,
                    probe.is_none(),
                    result,
                    took,
                    job.first_seen,
                    snapshot,
                    completed,
                ))
                .is_err()
            {
                break;
            }
            if (prepare || (job.header.codec == Codec::Tile && job.data.starts_with(b"P4R1")))
                && matches!(outcome, DecodeResult::Picture)
                && job_rx.is_empty()
                && !job_rx.is_closed()
            {
                worker.prepare_output();
            }
        }
    });
    (queue, done_rx)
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
    config.binding = link.channel_binding()?;
    if std::env::var_os("PEERDESK_DISABLE_OFFICE").is_some() {
        config.caps.0 &= !(Caps::OFFICE_RGB.0 | Caps::OFFICE_REPAIR.0);
    }
    #[cfg(not(feature = "soft"))]
    {
        config.caps.0 &= !(Caps::OFFICE_RGB.0 | Caps::YUV444.0);
    }
    #[cfg(feature = "soft")]
    {
        config.caps =
            crate::flat::advertise(config.caps, config.caps.hello_latency_trial() == Some(true));
    }
    config.caps = crate::latency::advertise(config.caps);
    let mut prepared = None;
    if config.caps.has(Caps::OFFICE_RGB) && config.caps.h264_proof().is_some() {
        let decoder = match &opts.decoder {
            Some(make) => (make.0)()?,
            None => default_h264_decoder()?,
        };
        if !decoder.synchronous_pixels() {
            config.caps.0 &= !Caps::OFFICE_RGB.0;
        }
        prepared = Some(decoder);
    }
    let mut session = Session::controller(config, trace);
    let (mut ctrl_send, ctrl_recv, suite, caps) =
        handshake(&link, &mut session, &mut tracer).await?;
    let view_only = session.peer_purpose() == Purpose::VIEW_ONLY;
    sink.host_view_only(view_only);
    let trial = opts.session.caps.hello_latency_trial().map(|enabled| {
        let sid = link
            .session_id()
            .map_or(0, |[a, b, c, d, ..]| u32::from_be_bytes([a, b, c, d]));
        let accepted = caps.has(Caps::LATENCY_TRIAL);
        sink.latency_trial(sid, accepted);
        crate::note!(
            info,
            "latency_ab v=1 role=controller id={sid:08x} group={} host_ack={} host_os={:?}",
            if enabled { "B" } else { "A" },
            u8::from(accepted),
            caps.os()
        );
        trial::Summary::new(sid, enabled, accepted)
    });
    if view_only && upload.is_some() {
        return Err(NetError::Protocol("被控端仅允许观看画面"));
    }
    let mut ctrl_rx = control_reader(ctrl_recv);
    // 文件传输的流不带能力：记在连接上，文件管理、上传按它决定用哪种线上格式
    link.set_peer_caps(caps);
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
    // 两端都支持 H.264 就用它，否则用块编码。
    let decoder: Box<dyn VideoDecoder> = if caps.common(Caps::H264) == Caps::H264 {
        match (prepared, &opts.decoder) {
            (Some(d), _) => d,
            (_, Some(make)) => (make.0)()?,
            _ => default_h264_decoder()?,
        }
    } else {
        Box::new(TileDecoder::new())
    };
    let decoder_name = DecoderName::new(opts.on_quality.as_ref(), || decoder.backend());
    let fec_name = if caps.has(Caps::FEC_RS) { "RS" } else { "XOR" };
    let mut media = MediaReceiver::detached(link.now(), opts.deadline_us);
    media.set_keyframe_grace(caps.common(Caps::H264) == Caps::H264);
    if let Some(format) = caps.h264_proof() {
        media.enable_rgb_format(format);
    }
    // 双方都支持时在反馈里带到达报告（发送端的网络控制器用）
    media.set_reports(caps.has(Caps::TRANSPORT_CC));
    // 只看 PROBE_ID：控制端拿到的能力里第 24–26 位是被控端的系统，PROBE_TRAIN（第 24 位）在这边读不准
    // （被控端是 Mac 时是 0）。被控端只在自己也支持 PROBE_TRAIN 时才用新格式，见 host.rs
    media.set_probe_ids(caps.has(Caps::PROBE_ID));
    let sharp = crate::switches::sharp_start(&crate::switches::env, opts.session.caps, caps);
    media.set_sharp_start(sharp.is_ok());
    // 这一端实际开了什么。被控端那一行也叫 low_latency，两边对着看
    crate::note!(
        info,
        "low_latency v=1 role=controller enabled={} foreground={} sharp_start={} reports={} probe_ids={} stage_timing={}",
        u8::from(crate::latency::enabled()),
        u8::from(crate::latency::foreground()),
        crate::switches::Shown(sharp),
        u8::from(caps.has(Caps::TRANSPORT_CC)),
        u8::from(caps.has(Caps::PROBE_ID)),
        u8::from(caps.has(Caps::STAGE_TIMING)),
    );
    let mut start = start_frame::StartFrame::default();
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
    media.set_fec(if caps.has(Caps::FEC_RS) {
        peerdesk_core::transport::Fec::Rs
    } else {
        peerdesk_core::transport::Fec::Xor
    });
    if caps.h264_proof().is_some() && caps.has(Caps::OFFICE_REPAIR.with(Caps::FEC_RS)) {
        media.enable_recovery_preview();
    }
    #[cfg(feature = "soft")]
    let (decoder, office, tiles) = crate::office_session::receiver(decoder, caps, link.now());
    #[cfg(feature = "soft")]
    let decoder = if crate::flat::enabled(caps) {
        crate::flat::Decoder::wrap(decoder)
    } else {
        decoder
    };
    // 只管本端的解码线程和回报时机，不改线上格式，不用对端同意
    let foreground = crate::latency::foreground();
    let (mut decode_jobs, mut decoded_rx) = spawn_decoder(
        decoder,
        decoder_name.clone(),
        Arc::clone(&link),
        sink.startup_probe(sharp.is_ok()),
        foreground,
        #[cfg(feature = "soft")]
        office,
    );
    sink.negotiated(caps);
    let stage_on = caps.has(Caps::STAGE_TIMING);
    let mut stage_outbox = peerdesk_core::stage_feedback::Outbox::default();
    let mut stage_added_wire_bytes = 0u64;
    // 最后一幅画面（会话结束时转成 RGB 交给报告，测试据此核对内容）
    let mut last_picture: Option<Picture> = None;
    // 反馈只在有新情况时发；什么都没发生时每秒一次，证明自己还在。
    let mut feedback_schedule = Schedule::new(link.now());
    let mut report_key = None;
    let mut startup_history = (caps.has(Caps::TRANSPORT_CC)
        && caps.common(Caps::H264) == Caps::H264)
        .then(peerdesk_core::media::reports::StartupHistory::default);

    // 每秒一行统计：收到几帧、码率、两帧之间最长隔了多久（卡顿）、作废和纠错。
    let mut stats_tick = tokio::time::interval(STATS_EVERY);
    stats_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut receive_work = crate::diag::WorkTime::default();
    let mut single_ready = crate::diag::WorkTime::default();
    let mut large_ready = crate::diag::WorkTime::default();
    let mut report_work = crate::diag::WorkTime::default();
    let mut last_quic = link.quic_stats();
    let mut waiting_input: Option<peerdesk_core::time::Time> = None;
    // 操作到画面的新算法（见 peerdesk_core::reaction）：对方随帧发“包含到第几个输入”时才有
    let stamped = caps.has(Caps::INPUT_STAMP);
    let mut last_shown = link.now();
    let session_start = link.now();
    let mut first_overlay = None;
    let mut first_frame: Option<u64> = None;
    let mut counters = trial::Session::new(trial, stamped, &link);
    let mut receive = (stamped && counters.summary.is_some()).then(receive::History::default);
    let tracker = &mut counters.tracker;
    let window = &mut counters.window;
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
    let sid = crate::ledger::sid_of(&link);
    let mut ledger = ledger::Ledger::new(session_start, sid.clone());
    ledger.summed_elsewhere(sink.keeps_own_totals());
    let build = opts.record.as_ref().map(|r| &r.setup);
    crate::note!(
        info,
        "session v=1 role=controller sid={sid} version={} commit={} codec={} decoder={:?} host_os={:?} rtt_us={} view_only={} caps={} caps_hex={:#x} local_caps_hex={:#x}",
        crate::ledger::Na(build.and_then(|b| b.program_version.as_deref())),
        crate::ledger::Na(build.and_then(|b| b.commit.as_deref())),
        if caps.common(Caps::H264) == Caps::H264 { "H264" } else { "Tile" },
        decoder_name.current(),
        caps.os(),
        link.rtt().as_micros(),
        u8::from(view_only),
        crate::ledger::caps_names(caps),
        caps.0,
        opts.session.caps.0
    );
    crate::ledger::log_machine();

    let end = loop {
        if time_up && upload_task.is_none() {
            break "到达时长上限".to_owned();
        }
        let release_in = start.poll(&mut media, link.now());
        tokio::select! {
            () = &mut time_limit, if !time_up => time_up = true,
            // 清晰帧没按时来：回到循环开头，显示留着的那一帧
            () = async {
                match release_in {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => std::future::pending().await,
                }
            } => {}
            // 解码线程交回一帧：显示。清晰起步留着的首帧到点后也从这里走，解码的账收到时已经记过。
            (kept, done) = start.next(&mut decoded_rx) => match done {
                Some((frame_id, overlay, ready, Ok(Some(picture)), took, first_packet, stage, completed)) => {
                    let now = link.now();
                    if !kept {
                        input_step!("decoded_rx", frame_id);
                        decode_jobs.completed(frame_id);
                        if stage_on {
                            stage_outbox.offer(stage, completed);
                        }
                        window.decode_us = window.decode_us.max(took);
                        window.decode.add(took);
                        media.decode_succeeded();
                        if let peerdesk_core::stage_feedback::Record::ReceiveDone { queue, .. } = stage {
                            if let Some(us) = queue.get() {
                                window.decode_queue.add(u64::from(us));
                            }
                        }
                        window.handoff.add(now.since(completed));
                        sink.frame_timing(&frame_timing(FrameResult::Shown, now, (took, first_packet, completed), stage, decode_jobs.waiting()));
                        ledger.decoded(now, frame_id, &stage, took, completed, true);
                        if frame_log.enabled() {
                            let unix = crate::framelog::unix_us();
                            frame_log.decoded(frame_id, unix, took, unix.saturating_sub(now.since(first_packet)));
                        }
                        if start.holds(&mut media, now, frame_id, &picture) {
                            ledger.held(frame_id);
                            start.keep((frame_id, overlay, ready, Ok(Some(picture)), took, first_packet, stage, completed));
                            continue;
                        }
                    }
                    // 先把画面交给 sink。前台调度打开时唤醒同一个反馈出口。
                    // 首屏和没有等候操作的连续视频继续合并到常规定时器。
                    if foreground && ready && first_frame.is_some() && tracker.waiting() > 0
                        && feedback_schedule.delivered_key_ready(&media, stage.identity()) {
                        report_key = Some(stage.identity());
                    }
                    tracer.record(link.now(), trace, Stage::FrameDelivered, u64::from(frame_id));
                    let presenting = std::time::Instant::now();
                    input_step!("handoff", frame_id);
                    sink.deliver(frame_id, ready, &picture);
                    let present_us = u64::try_from(presenting.elapsed().as_micros()).unwrap_or(u64::MAX);
                    // 旧版 PDSR 的 Shown 记录解码交回（含预览），保持历史对照口径。
                    if let Some(j) = &journal {
                        j.frame(now, view_frame(frame_id, ViewResult::Shown, took, present_us, now.since(first_packet)), stage, completed);
                    }
                    if !ready {
                        continue;
                    }
                    if overlay {
                        window.overlays+=1;
                        first_overlay.get_or_insert(now.since(session_start));
                    }
                    shown_size = picture.size();
                    ledger.shown(now, frame_id, first_packet, present_us);
                    if first_frame.is_some() && waiting_input.is_some() && now.since(last_shown)>200_000 {
                        window.response_gaps=window.response_gaps.saturating_add(1);
                    }
                    window.frames = window.frames.saturating_add(1);
                    window.max_gap_us = window.max_gap_us.max(now.since(last_shown));
                    if first_frame.is_some() {
                        counters.max_gap_us = counters.max_gap_us.max(now.since(last_shown));
                    } else {
                        first_frame = Some(now.since(session_start));
                    }
                    last_shown = now;
                    if let Some(at) = waiting_input.take() {
                        let took = now.since(at);
                        if took <= REACTION_LIMIT_US {
                            window.reaction.add_next_frame(took);
                        }
                    }
                    frame_log.shown(frame_id, crate::framelog::unix_us());
                    window.present.add(present_us);
                    let shown = Shown { frame_id, first_packet, decoded: now, shown: link.now() };
                    if let Some(history) = &mut receive {
                        history.shown(frame_id, stage, now.since(completed));
                    }
                    for r in tracker.shown(shown) {
                        sink.reaction(&r);
                        window.add_response(receive.as_ref(), &mut ledger, r);
                    }
                    last_picture = Some(picture);
                }
                Some((frame_id, _, _, Ok(None), took, first_packet, stage, completed)) => {
                    decode_jobs.completed(frame_id);
                    sink.frame_timing(&frame_timing(FrameResult::NoPicture, link.now(), (took, first_packet, completed), stage, decode_jobs.waiting()));
                    ledger.decoded(link.now(), frame_id, &stage, took, completed, false);
                    if stage_on {
                        stage_outbox.offer(stage, completed);
                    }
                    if let Some(j) = &journal {
                        let now = link.now();
                        j.frame(now, view_frame(frame_id, ViewResult::NoPicture, took, 0, now.since(first_packet)), stage, completed);
                    }
                }
                Some((frame_id, _, _, Err(_), took, first_packet, stage, completed)) => {
                    decode_jobs.completed(frame_id);
                    sink.frame_timing(&frame_timing(FrameResult::Failed, link.now(), (took, first_packet, completed), stage, decode_jobs.waiting()));
                    ledger.decoded(link.now(), frame_id, &stage, took, completed, false);
                    if stage_on {
                        stage_outbox.offer(stage, completed);
                    }
                    media.decode_failed();
                    if let Some(j) = &journal {
                        let now = link.now();
                        j.frame(now, view_frame(frame_id, ViewResult::DecodeFailed, took, 0, now.since(first_packet)), stage, completed);
                    }
                }
                None => {
                    failed = true;
                    break "解码线程结束".to_owned();
                }
            },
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
                    Channel::Video => {
                        input_step!("receive", 0, header.seq);
                        let now = link.now();
                        #[cfg(feature="soft")]
                        if let Some(tx)=&tiles {
                            if header.flags & peerdesk_core::pacer::FLAG_PADDING!=0 && now.since(session_start)<=3_000_000{
                                let _=tx.try_send((now,payload.to_vec()));
                            }
                        }
                        feedback_schedule.received();
                        let recovered = media.reassembly().recovered;
                        let (result, elapsed_ns) = receive_work.measure_timed(|| media.on_datagram_deferred_bounded(
                            now, header.send_time, header.seq, header.flags, &payload, decode_jobs.jobs.capacity(),
                        ));
                        if media.reassembly().recovered != recovered {
                            window.parity_frames = window.parity_frames.saturating_add(1);
                        }
                        match result {
                            Ok((jobs, overflow)) => {
                                for job in &jobs {
                                    sink.frame_ready(job);
                                }
                                // 排除多帧同时放行和因容量截断的批次，不能把整批耗时算到某一帧。
                                if let ([job], false) = (jobs.as_slice(), overflow) {
                                    single_ready.record_ns(elapsed_ns);
                                    if job.data.len() >= 100_000 {
                                        large_ready.record_ns(elapsed_ns);
                                    }
                                }
                                if overflow {
                                    window.decode_overflows = window.decode_overflows.saturating_add(1);
                                }
                                ledger.assembled(&jobs, overflow);
                                let Ok(delivery) = decode_jobs.submit(jobs, overflow) else {
                                    failed = true;
                                    break "解码线程结束".to_owned();
                                };
                                // 戳确认当前帧已响应前一笔、后一笔仍待出图，才把
                                // 传输反馈与解码并行。缺戳或戳晚到沿用原来的唤醒。
                                if foreground && first_frame.is_some() {
                                    if let Some(id) = delivery.filter(|&id| {
                                        tracker.has_waiting_successor(id.frame)
                                            && feedback_schedule.delivered_key_ready(&media, id)
                                    }) {
                                        input_step!("key_queued", id.frame);
                                        report_key = Some(id);
                                    }
                                }
                            }
                            Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                        }
                    }
                    Channel::Input => match <[u8; 4]>::try_from(&payload[..]) {
                        Ok(ack) => sender.ack(u32::from_be_bytes(ack)),
                        Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
                    },
                    // 被控端随帧发的“包含到第几个输入”（操作到画面用）
                    Channel::Control if payload.first() == Some(&peerdesk_core::reaction::TAG) => {
                        match FrameStamp::decode(&payload) {
                            Ok(stamp) => {
                                for r in tracker.stamp(stamp) {
                                    sink.reaction(&r);
                                    window.add_response(receive.as_ref(), &mut ledger, r);
                                }
                            }
                            Err(_) => bad_datagrams = bad_datagrams.saturating_add(1),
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
                    // 按下键或鼠标键：记下时间，等下一幅画面
                    let press = matches!(
                        event,
                        InputEvent::Key { down: true, .. } | InputEvent::MouseButton { down: true, .. }
                    );
                    // 两种算法从同一次入队前采样开始，排队耗时也属于操作。
                    // 取两次时钟会令同一帧的旧读数反而更大，尤其在毫秒边界。
                    let at = peerdesk_core::reaction::counts(&event).then(|| link.now());
                    // 只有离散操作才取号，连续移动可能合并。后续包携带的未确认旧操作不再打点。
                    #[cfg(feature = "input-trace")]
                    let operation = at.map(|_| {
                        let seq = sender.next_seq();
                        input_step!("input_dequeued", seq);
                        seq
                    });
                    if let Some(at) = at {
                        media.note_start_operation(at);
                    }
                    if press && waiting_input.is_none() {
                        waiting_input = at;
                    }
                    // 新算法：每次按键、点击、打的字都记序号，等第一幅带上它的画面
                    sender.push(event.clone());
                    if let Some(at) = at.filter(|_| stamped) {
                        tracker.sent(at, sender.next_seq().wrapping_sub(1));
                    }
                    input_sent = input_sent.saturating_add(1);
                    #[cfg(not(feature = "input-trace"))]
                    let failed = sender.packet()?.and_then(|p| link.send(Channel::Input, &p).err());
                    #[cfg(feature = "input-trace")]
                    let failed = sender.packet()?.and_then(|p| {
                        let result = input_submission(
                            operation,
                            || link.send_flags(Channel::Input, 0, &p),
                            || link.oversized_datagrams(),
                        );
                        if let Ok(Some((seq, packet))) = result {
                            input_step!("input_submitted", seq, packet);
                        }
                        result.err()
                    });
                    if let Some(e) = failed { break e.to_string(); }
                    sink.input_sent(&event);
                }
                None => input_open = false,
            },
            _ = stats_tick.tick() => {
                let now = link.now();
                // 这一秒一帧都没显示：从上一帧到现在都算等待。
                let gap = window.max_gap_us.max(now.since(last_shown));
                let reassembly = media.reassembly();
                let stats = media.stats();
                window.reaction.add_unanswered(tracker.expire(now));
                // 对方随帧发输入序号时用新算法；老版本的对方只能用旧算法，日志里写明
                if let Some(ab) = &mut counters.summary {
                    ab.add(window);
                }
                let ab_label = counters.summary.as_ref().map_or("",|ab|ab.label.as_str());
                let (reactions, reaction_label) = if stamped {
                    (window.reaction.totals(), "操作到画面")
                } else {
                    (window.reaction.next_frame(), "操作到画面（旧算法：操作后的下一幅画面，对方版本不带输入序号）")
                };
                let (middle,worst)=reaction_summary(reactions);
                crate::note!(info, target: "peerdesk::stats",
                    "接收 帧 {} 画面 {} kbps 最长间隔 {} ms 作废 {} 纠错恢复 {} 坏帧 {} RTT {} ms 输入未确认 {} {} {} 次 中位 {} ms 最大 {} ms office_rx rgb={} repair={} early_jobs={} stamped={} responses={} response_p95_us={} input_gap_gt200={} decode_overflows={} overlays={} first_overlay_us={}{ab_label}",
                    window.frames,
                    stats.video_bytes.saturating_sub(window.bytes) * 8 / 1000,
                    gap / 1000,
                    reassembly.expired.saturating_sub(window.expired),
                    reassembly.recovered.saturating_sub(window.recovered),
                    stats.bad.saturating_sub(window.bad),
                    link.rtt().as_millis(),
                    sender.pending(),
                    reaction_label,
                    reactions.len(),
                    middle,worst,caps.has(Caps::OFFICE_RGB),caps.has(Caps::OFFICE_REPAIR),stats.office_early.saturating_sub(window.office_early),
                    stamped,reactions.len(),response_p95(reactions),window.response_gaps,window.decode_overflows,window.overlays,
                    first_overlay.map_or_else(||"NA".to_owned(),|n|n.to_string()),
                );
                // 新算法的分段，和旧算法的数放在一起对照
                if let Some(line) = window.reaction.line().filter(|_| stamped) {
                    crate::note!(info, target: "peerdesk::stats", "{line}{}{ab_label}", window.receive.line());
                }
                // 接收端各步骤（见 crate::diag）：收齐一帧用了多久、请求了多少重传、解码和显示各花多少
                let assembled = stats.assembled.saturating_sub(window.assembled);
                crate::note!(info, target: "peerdesk::stats",
                    "接收端 收齐 {} 帧，收齐用时 平均 {} ms、最长 {} ms；发出重传请求 {} 片；重复分片 {}，过期分片 {}；\
                     等关键帧跳过 {} 帧；解码 {} ms（{} 次）；交给界面显示 {} ms；\
                     解码排队 {} ms、交回等待 {} ms（平均/最长），队列溢出 {} 次{ab_label}",
                    assembled,
                    crate::diag::tenth_ms(stats.assembly_us_sum.saturating_sub(window.assembly_us).checked_div(u64::from(assembled)).unwrap_or(0)),
                    crate::diag::tenth_ms(media.take_assembly_max()),
                    stats.nacks_sent.saturating_sub(window.nacks),
                    reassembly.duplicates.saturating_sub(window.duplicates),
                    reassembly.stale.saturating_sub(window.stale),
                    stats.skipped.saturating_sub(window.skipped),
                    window.decode.ms(),
                    window.decode.count(),
                    window.present.ms(),
                    window.decode_queue.ms(),
                    window.handoff.ms(),
                    window.decode_overflows,
                );
                let rx = std::mem::take(&mut receive_work);
                let single = std::mem::take(&mut single_ready);
                let large = std::mem::take(&mut large_ready);
                let report = std::mem::take(&mut report_work);
                crate::note!(info, target: "peerdesk::stats",
                    "接收同步耗时 次数/均值ns/最大ns receive_datagram={} feedback_poll={} quic_rtt_us={} receive_single_ready={} receive_large_ready={}{ab_label}",
                    rx, report, link.rtt().as_micros(), single, large);
                let quic = link.quic_stats();
                let detail = LinkDetail {
                    rtt_us: u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX),
                    nack_shards: stats.nacks_sent.saturating_sub(window.nacks),
                    nack_rounds: window.nack_rounds,
                    recovered_shards: reassembly.recovered.saturating_sub(window.recovered),
                    parity_frames: window.parity_frames,
                    expired: reassembly.expired.saturating_sub(window.expired),
                    duplicates: reassembly.duplicates.saturating_sub(window.duplicates),
                    stale: reassembly.stale.saturating_sub(window.stale),
                    skipped: stats.skipped.saturating_sub(window.skipped),
                    bad: stats.bad.saturating_sub(window.bad),
                    overflows: window.decode_overflows,
                    udp_sent: quic.udp_sent.saturating_sub(last_quic.udp_sent),
                    lost_sent: quic.lost_packets.saturating_sub(last_quic.lost_packets),
                    udp_received: quic.udp_received.saturating_sub(last_quic.udp_received),
                    input_unacked: u64::try_from(sender.pending()).unwrap_or(u64::MAX),
                    unanswered: window.reaction.unanswered(),
                };
                crate::note!(info, target: "peerdesk::stats", "{}{ab_label}", crate::diag::quic_line(&last_quic, &quic));
                last_quic = quic;
                if let Some(line) = crate::quicevents::take_line() {
                    crate::note!(info, target: "peerdesk::stats", "{line}{ab_label}");
                }
                if let Some(host) = host_stats.as_ref().filter(|_| std::mem::take(&mut host_fresh)) {
                    crate::note!(info, target: "peerdesk::stats", "{}{ab_label}", host.line());
                }
                if let Some(hook) = &opts.on_quality {
                    let fb = media.last_feedback().unwrap_or_default();
                    (hook.0)(LinkQuality {
                        rtt_ms: u32::try_from(link.rtt().as_millis()).unwrap_or(u32::MAX),
                        loss_permille: fb.loss_permille,
                        queue_ms: fb.queue_delay_us / 1000,
                        fps: window.frames,
                        reaction_ms: (!reactions.is_empty())
                            .then(|| u32::try_from(reaction_summary(reactions).0).unwrap_or(u32::MAX)),
                        reaction_next_frame_ms: (!window.reaction.next_frame().is_empty())
                            .then(|| u32::try_from(reaction_summary(window.reaction.next_frame()).0).unwrap_or(u32::MAX)),
                        recv_kbps: u32::try_from(stats.video_bytes.saturating_sub(window.bytes) * 8 / 1000).unwrap_or(u32::MAX),
                        video_bytes: stats.video_bytes,
                        decode_ms: u32::try_from(window.decode_us / 1000).unwrap_or(u32::MAX),
                        width: shown_size.0,
                        height: shown_size.1,
                        router_ms: Some(router_ms.load(Ordering::Relaxed)).filter(|v| *v != u32::MAX),
                        decoder: decoder_name.current(),
                        fec: fec_name,
                        host: host_stats.clone(),
                        detail: Box::new(detail),
                    });
                }
                if let Some(j) = journal.as_mut() {
                    j.second(now, quic, input_sent, reactions);
                }
                ledger.tick(now, totals(&media), media.start_outcome(), &decoder_name.current(), rtt_now_us(&link));
                *window = StatsWindow {
                    office_early:stats.office_early,
                    bytes: stats.video_bytes,
                    expired: reassembly.expired,
                    recovered: reassembly.recovered,
                    bad: stats.bad,
                    assembled: stats.assembled,
                    assembly_us: stats.assembly_us_sum,
                    nacks: stats.nacks_sent,
                    skipped: stats.skipped,
                    duplicates: reassembly.duplicates,
                    stale: reassembly.stale,
                    ..StatsWindow::default()
                };
            }
            periodic = async {
                if report_key.is_some() {
                    false
                } else {
                    resend.tick().await;
                    true
                }
            } => {
                // 上次唤醒到实际执行之间可能已收到新帧、解码失败或完成常规反馈。
                // 不允许用旧关键帧的信号提前上报后继。
                if !periodic && !report_key.take().is_some_and(|id| feedback_schedule.delivered_key_ready(&media, id)) {
                    continue;
                }
                let now = link.now();
                let received = link.received_packets();
                if received != last_received {
                    last_received = received;
                    last_heard = now;
                } else if now.since(last_heard) >= SILENCE_LOST_US {
                    silent = true;
                    break format!("connection lost：{} 秒没有收到对端的数据", SILENCE_LOST_US / 1_000_000);
                }
                // 反馈：哪些帧到了、排队延迟、丢包率、接收速率。
                let asked = media.stats().nacks_sent;
                let check = report_work.measure(|| feedback_schedule.poll(&mut media, now));
                if media.stats().nacks_sent != asked {
                    window.nack_rounds = window.nack_rounds.saturating_add(1);
                }
                #[cfg(feature="input-trace")]
                if check.report.is_some() {
                    input_step!("feedback_ready", media.last_feedback().map_or(0, |f| f.floor), u8::from(periodic));
                }
                for frame_id in check.expired {
                    tracer.record(now, trace, Stage::FrameExpired, u64::from(frame_id));
                }
                let mut feedback = match network_feedback(check.report, |flags, body| {
                    link.send_flags(Channel::Control, flags, body)
                }) {
                    Ok(body) => body,
                    Err(e) => break e.to_string(),
                };
                if let (Some(history), Some(body)) = (startup_history.as_mut(), feedback.as_mut()) {
                    history.protect(body, link.max_payload());
                    if media.last_feedback().is_some_and(|fb| fb.floor != 0) {
                        startup_history = None;
                    }
                }
                if stage_on && stage_outbox.dirty() {
                    let limit = link.max_payload();
                    let combined = stage_outbox.envelope(now, feedback.clone())
                        .and_then(|envelope| envelope.encode(limit));
                    if let Some(bytes) = combined {
                        let prior = feedback.as_ref()
                            .map_or(0, |body| body.len() + peerdesk_core::proto::HEADER_LEN);
                        if let Err(e) = link.send_flags(Channel::Control, peerdesk_core::stage_feedback::CONTROL_FLAG, &bytes) {
                            break e.to_string();
                        }
                        let added = u64::try_from(bytes.len() + peerdesk_core::proto::HEADER_LEN - prior)
                            .unwrap_or(u64::MAX);
                        stage_added_wire_bytes = stage_added_wire_bytes.saturating_add(added);
                        stage_outbox.submitted();
                    } else {
                        // 原反馈/到达报告完整先发；不为阶段快照截短网络证据。
                        if let Some(bytes) = feedback {
                            if let Err(e) = link.send(Channel::Control, &bytes) { break e.to_string(); }
                        }
                        if let Some(bytes) = stage_outbox.envelope(now, None).and_then(|envelope| envelope.encode(limit)) {
                            if let Err(e) = link.send_flags(Channel::Control, peerdesk_core::stage_feedback::CONTROL_FLAG, &bytes) {
                                break e.to_string();
                            }
                            let added = u64::try_from(bytes.len() + peerdesk_core::proto::HEADER_LEN)
                                .unwrap_or(u64::MAX);
                            stage_added_wire_bytes = stage_added_wire_bytes.saturating_add(added);
                            stage_outbox.submitted();
                        }
                    }
                } else if let Some(bytes) = feedback {
                    if let Err(e) = link.send(Channel::Control, &bytes) { break e.to_string(); }
                }
                // 提前报告不能提前重发输入，也不移动常规重发时钟。
                if periodic && sender.pending() > 0 {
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
    let reason = end_reason(
        failed,
        link.peer_quit(),
        silent || link.lost_reason().is_some(),
    );
    ledger.finish(
        link.now(),
        totals(&media),
        media.start_outcome(),
        &decoder_name.current(),
        rtt_now_us(&link),
    );
    let (got, reassembly) = (media.stats(), media.reassembly());
    let quic = link.quic_stats();
    crate::note!(
        info,
        "session_end v=1 role=controller sid={sid} duration_us={} decoder={:?} frames={} decoded={} expired={} recovered={} skipped={} nack_parts={} video_bytes={} quic_lost_packets={} input_events={input_sent} input_unacked={} bad_datagrams={bad_datagrams} first_shown_us={} longest_gap_us={}",
        link.now().micros(),
        decoder_name.current(),
        got.assembled,
        got.decoded,
        reassembly.expired,
        reassembly.recovered,
        got.skipped,
        got.nacks_sent,
        got.video_bytes,
        quic.lost_packets,
        sender.pending(),
        crate::ledger::Na(first_frame),
        counters.max_gap_us,
    );
    // 会话记录收尾：最后不足一秒的汇总和结束记录；不等记录线程写完（它自己收尾、改名、清理）
    if let Some(j) = journal.take() {
        drop(j.finish(
            link.now(),
            link.quic_stats(),
            input_sent,
            if stamped {
                window.reaction.totals()
            } else {
                window.reaction.next_frame()
            },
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

    let stats = media.reassembly();
    let (files, file_bytes) = match upload_result {
        Some(Ok(done)) => done,
        Some(Err(e)) => return Err(e),
        None => (Vec::new(), 0),
    };
    Ok(ControllerReport {
        stage_added_wire_bytes,
        peer: *link.peer_fingerprint(),
        suite,
        frames_delivered: u64::from(media.stats().decoded),
        frames_expired: stats.expired,
        video_bytes: media.stats().video_bytes,
        bad_frames: u64::from(media.stats().bad),
        recovered: stats.recovered,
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
        max_gap: Duration::from_micros(counters.max_gap_us),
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
    /// 会话结束时的往返延迟估计。
    pub rtt: Duration,
    /// 网络上实际发出和收到的字节数（含一切开销）。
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
    use super::{reaction_summary, Codec, DecodeJob, DecodeTask};

    #[test]
    fn early_delivery_requires_an_idle_chain_and_successful_submission() {
        use super::{DecodeQueue, DECODE_QUEUE_CAPACITY};
        let job = |frame_id, key| DecodeJob {
            frame_id,
            header: peerdesk_core::video::FrameHeader {
                codec: Codec::H264,
                key,
                width: 320,
                height: 192,
            },
            hint: None,
            ref_frame: 0,
            assembled_at: peerdesk_core::Time::ZERO,
            first_seen: peerdesk_core::Time::ZERO,
            data: vec![1],
        };
        let (jobs, mut worker) = tokio::sync::mpsc::channel(DECODE_QUEUE_CAPACITY);
        let mut queue = DecodeQueue {
            jobs,
            latest: None,
            recovering: false,
            resume_at: std::sync::Arc::default(),
        };
        let first = queue.submit(vec![job(1, true)], false).unwrap().unwrap();
        assert_eq!(first.frame, 1);
        assert_eq!(worker.try_recv().unwrap().job.frame_id, first.frame);
        // 队列已空，第一幅仍在解码。也不能用上一幅的完成信号放开下一幅。
        assert!(queue.submit(vec![job(2, true)], false).unwrap().is_none());
        queue.completed(1);
        assert_eq!(queue.latest, Some(2));
        assert_eq!(worker.try_recv().unwrap().job.frame_id, 2);
        queue.completed(2);
        for (jobs, overflow) in [
            (vec![job(3, false)], false),
            (vec![job(4, true), job(5, true)], false),
            (vec![job(6, true)], true),
            (vec![job(7, true)], false),
        ] {
            assert!(queue.submit(jobs, overflow).unwrap().is_none());
            while let Ok(task) = worker.try_recv() {
                queue.completed(task.job.frame_id);
            }
            assert!(queue.latest.is_none());
        }
        assert!(!queue.recovering);
        assert_eq!(
            queue
                .submit(vec![job(8, true)], false)
                .unwrap()
                .unwrap()
                .frame,
            8
        );
        queue.completed(8);
        drop(worker);
        assert!(queue.submit(vec![job(9, true)], false).is_err());
        assert!(queue.latest.is_none());
    }

    /// 异步解码器：第 `after` 次等才有输出，`error` 时等到的是错误。
    struct Late {
        after: u32,
        waits: std::sync::Arc<std::sync::atomic::AtomicU32>,
        error: bool,
    }

    impl peerdesk_core::video::VideoDecoder for Late {
        fn decode(
            &mut self,
            _: &peerdesk_core::video::FrameHeader,
            _: &[u8],
        ) -> Result<Option<&peerdesk_core::screen::Screen>, peerdesk_core::Error> {
            Ok(None)
        }
        fn screen(&self) -> Option<&peerdesk_core::screen::Screen> {
            None
        }
        fn awaiting_output(&self) -> bool {
            self.after > 0
        }
        fn wait_output(
            &mut self,
            wait: std::time::Duration,
        ) -> Result<Option<super::Picture>, peerdesk_core::Error> {
            std::thread::sleep(wait);
            self.waits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.after -= 1;
            match (self.after, self.error) {
                (0, true) => Err(peerdesk_core::Error::Inconsistent("坏了")),
                (0, false) => Ok(Some(super::Picture::Presented {
                    width: 1,
                    height: 1,
                })),
                _ => Ok(None),
            }
        }
    }

    #[test]
    fn pending_output_is_awaited_only_while_nothing_else_needs_the_decoder() {
        use super::{finish_output, DecodeWorker, Ordering, Picture};
        let run = |after, error, queued: bool, open: bool| {
            let waits = std::sync::Arc::default();
            let mut worker = DecodeWorker::new(Box::new(Late {
                after,
                waits: std::sync::Arc::clone(&waits),
                error,
            }));
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            if queued {
                let job = DecodeJob {
                    frame_id: 2,
                    header: peerdesk_core::video::FrameHeader {
                        codec: Codec::H264,
                        key: false,
                        width: 1,
                        height: 1,
                    },
                    hint: None,
                    ref_frame: 1,
                    assembled_at: peerdesk_core::Time::ZERO,
                    first_seen: peerdesk_core::Time::ZERO,
                    data: vec![1],
                };
                let enqueued = std::time::Instant::now();
                assert!(tx.try_send(DecodeTask { job, enqueued }).is_ok());
            }
            let keep = open.then_some(tx);
            let result = finish_output(&mut worker, &rx, Ok(None));
            drop(keep);
            (
                result,
                waits.load(Ordering::Relaxed),
                worker.awaiting_output(),
            )
        };
        // 没有下一帧：一直等到它出来
        let (result, waits, more) = run(5, false, false, true);
        assert!(matches!(result, Ok(Some(Picture::Presented { .. }))));
        assert!(waits == 5 && !more);
        // 有新任务、会话结束：马上让开
        assert!(matches!(run(5, false, true, true), (Ok(None), 0, true)));
        assert!(matches!(run(5, false, false, false), (Ok(None), 0, true)));
        // 等的时候出错：算这一帧失败
        assert!(run(2, true, false, true).0.is_err());
        // 同步的解码器没什么可等
        assert!(matches!(run(0, false, false, true), (Ok(None), 0, false)));
    }

    #[test]
    fn decoder_name_is_lazy_without_quality_and_tracks_fallback_when_subscribed() {
        let reads = std::cell::Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            "硬件".to_owned()
        };
        let absent = super::DecoderName::new(None, read);
        absent.update(read);
        assert_eq!(reads.get(), 0);
        assert!(absent.current().is_empty());

        let hook = super::QualityHook(std::sync::Arc::new(|_| {}));
        let session = super::DecoderName::new(Some(&hook), read);
        let worker = session.clone();
        assert_eq!(session.current(), "硬件");
        worker.update(read);
        assert_eq!(reads.get(), 2);
        worker.update(|| "软件".to_owned());
        assert_eq!(session.current(), "软件");
    }

    #[cfg(feature = "input-trace")]
    #[test]
    fn input_submission_only_pairs_new_operations_with_accepted_datagrams() {
        use std::cell::Cell;

        let dropped = Cell::new(3);
        let count = || dropped.get();
        let accepted = || Ok(0);
        assert_eq!(
            super::input_submission(Some(u32::MAX), accepted, count).unwrap(),
            Some((u32::MAX, 0))
        );
        assert_eq!(
            super::input_submission(None, accepted, count).unwrap(),
            None
        );
        let oversized = || {
            dropped.set(4);
            Ok(1)
        };
        assert_eq!(
            super::input_submission(Some(0), oversized, count).unwrap(),
            None
        );
        let closed = || Err(super::NetError::Closed("stopped".to_owned()));
        assert!(super::input_submission(Some(1), closed, count).is_err());
    }

    #[test]
    fn confirmations_keep_their_flag_and_cannot_become_stage_feedback() {
        use peerdesk_core::media::reports::{Reason, Report, DELIVERY_ONLY};

        let report = |reason| {
            Some(Report {
                reason,
                body: vec![17, 3],
            })
        };
        let mut sent = Vec::new();
        for reason in [
            Reason::Missing,
            Reason::Received,
            Reason::Settled,
            Reason::Idle,
        ] {
            let body = super::network_feedback(report(reason), |flags, data| {
                sent.push((flags, data.to_vec()));
                Ok(0)
            })
            .unwrap();
            assert_eq!(body, Some(vec![17, 3]));
        }
        assert!(sent.is_empty());
        let body = super::network_feedback(report(Reason::Confirmation), |flags, data| {
            sent.push((flags, data.to_vec()));
            Ok(1)
        })
        .unwrap();
        assert!(body.is_none());
        assert_eq!(sent, [(DELIVERY_ONLY, vec![17, 3])]);
        let error = super::network_feedback(report(Reason::Confirmation), |_, _| {
            Err(super::NetError::Closed("stopped".to_owned()))
        });
        assert!(error.is_err());
    }

    #[test]
    fn reaction_summary_is_median_and_max_in_ms() {
        assert_eq!(super::response_p95(&[]), "NA");
        assert_eq!(
            super::response_p95(&(1..=20).rev().collect::<Vec<_>>()),
            "19"
        );
        assert_eq!(reaction_summary(&[]), (0, 0));
        assert_eq!(reaction_summary(&[90_000, 30_000, 250_000]), (90, 250));
        let hook = super::QualityHook(std::sync::Arc::new(|_| {}));
        assert_eq!(format!("{hook:?}"), "QualityHook");
    }
}
