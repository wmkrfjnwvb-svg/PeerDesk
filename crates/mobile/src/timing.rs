//! 手机这一段的延迟账：画面从最后一个包到上屏、触点从系统收到到包发出，每 [`WINDOW`] 汇总成几行。
//!
//! 为什么单独一份：会话循环每秒一行的“接收端”是平均和最大值，量不到手机特有的两段：
//! - 系统解码器里真正用了多久，有没有等不来的帧（`phone_codec` 的 `held`、`stuck`）；
//! - 手指动了之后多久进到我们的代码、多久发出去。
//!
//! 交给系统合成之后多久上屏（`render_us`）靠系统的上屏回调，Android 13（API 33）起才有；更老的系统写 `NA`，
//! 看数据时要自己加上一到两个刷新周期。
//!
//! 写哪些行、各回答什么问题见 `docs/HANDOFF.md`。每 10 秒最多 11 行，少见的事（断线、换网络、解码器出错）各一行。
//!
//! 行格式和桌面端的诊断行一样：`名字 v=1 键=值 …`，时间一律微秒，分布写成 `p50/p95/最大`，没有样本写 `NA`。
//! 只记耗时、次数和机型类别，不记坐标、按键和文字。

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::input::InputEvent;
use peerdesk_core::media::DecodeJob;
use peerdesk_core::reaction::Reaction;
use peerdesk_net::controller::{FrameResult, FrameTiming, LinkQuality};
use peerdesk_net::rendezvous::Path as Route;

/// 多久汇总一次。
pub const WINDOW: Duration = Duration::from_secs(10);
/// 一个窗口里每个量最多留多少个样本（10 秒 120 帧是 1200 个）：再多只计数，内存有上限。
const MAX_SAMPLES: usize = 4096;
/// 在解码器里、还没取出来的帧最多记多少个。
const MAX_IN_CODEC: usize = 64;
/// 一次访问里解码器出错最多详细写几次。
const MAX_ERROR_LINES: u64 = 20;
/// 排队等发送的输入最多记多少个（和输入队列一样长）。
const MAX_QUEUED_INPUT: usize = crate::INPUT_QUEUE;

/// 微秒。
fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// 手机的说明，界面在开始访问之前给。没给的写 `NA`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Phone {
    /// 应用版本。
    pub app: String,
    /// 系统接口版本（Android 的 API level，iOS 的系统版本）。
    pub api: String,
    /// 机型类别（例如 `Pixel 8`、`iPhone15,2`）。不能是序列号或用户起的名字。
    pub model: String,
    /// 网络类型：`wifi`、`cellular`、`other`、`none`。不含网络名。
    pub network: String,
}

static PHONE: Mutex<Option<Phone>> = Mutex::new(None);

/// 手机上发生、会影响画面的事的种类。只认这几种，界面传不进别的东西。
const EVENTS: [&str; 5] = ["network", "thermal", "power_save", "doze", "app"];

/// 手机上发生了一件事：换网络、发热档位、省电、打盹、应用前后台。写一行日志；不认识的种类不写。
pub fn event(kind: &str, state: &str) {
    if let Some(line) = event_line(kind, state) {
        if kind == "network" {
            if let Some(phone) = PHONE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
            {
                state.clone_into(&mut phone.network);
            }
        }
        write(&line);
    }
}

fn event_line(kind: &str, state: &str) -> Option<String> {
    EVENTS
        .contains(&kind)
        .then(|| format!("phone_event v=1 kind={kind} state={}", value(state)))
}

/// 界面告诉我们手机的说明。之后开始的访问都用它。
pub fn describe(phone: Phone) {
    *PHONE.lock().unwrap_or_else(PoisonError::into_inner) = Some(phone);
}

fn described() -> Phone {
    PHONE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

/// 放进 `键=值` 的值：只留字母、数字和 `.,_-`，其余换成 `_`，最长 48 个字符。空的写 `NA`。
/// 值里混进空格或等号，整行就没法按键取了。
fn value(text: &str) -> String {
    let out: String = text
        .trim()
        .chars()
        .take(48)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "NA".to_owned()
    } else {
        out
    }
}

/// 一个量在窗口里的样本。
#[derive(Debug, Default)]
struct Samples {
    values: Vec<u64>,
    count: u64,
    max: u64,
}

impl Samples {
    fn add(&mut self, v: u64) {
        self.count = self.count.saturating_add(1);
        self.max = self.max.max(v);
        if self.values.len() < MAX_SAMPLES {
            self.values.push(v);
        }
    }

    /// `p50/p95/最大`（最近秩：第 ⌈p·n⌉ 个）。
    fn text(&self) -> String {
        if self.values.is_empty() {
            return "NA".to_owned();
        }
        let mut sorted = self.values.clone();
        sorted.sort_unstable();
        let at = |percent: usize| {
            let rank = sorted.len().saturating_mul(percent).div_ceil(100);
            sorted
                .get(rank.saturating_sub(1))
                .copied()
                .unwrap_or(self.max)
        };
        format!("{}/{}/{}", at(50), at(95), self.max)
    }
}

/// 输入按种类分开算：点按要等手指抬起才认得出，移动是连续的，打字不经过手势。
const KINDS: [&str; 6] = ["button", "move", "scroll", "key", "text", "release"];

const fn kind_of(event: &InputEvent) -> usize {
    match event {
        InputEvent::MouseButton { .. } => 0,
        InputEvent::MouseMove { .. } | InputEvent::MouseRelative { .. } => 1,
        InputEvent::Wheel { .. } => 2,
        InputEvent::Key { .. } => 3,
        InputEvent::Text(_) => 4,
        InputEvent::ReleaseAll => 5,
    }
}

/// 一种输入在窗口里的账。
#[derive(Debug, Default)]
struct InputKind {
    /// 系统收到到手势认出来（入队）。
    gesture: Samples,
    /// 入队到包发出。
    queue: Samples,
    /// 系统收到到包发出。
    total: Samples,
}

/// 操作到画面的账，各段见 [`Reaction`]。
#[derive(Debug, Default)]
struct React {
    total: Samples,
    first_packet: Samples,
    /// 其中被控端自己报的那一段：注入到发现画面变了、等编码、编码。
    host: Samples,
    decoded: Samples,
    shown: Samples,
}

/// 每秒的网络账在窗口里的合计。
#[derive(Debug, Default)]
struct Net {
    rtt: Samples,
    loss: Samples,
    queue: Samples,
    kbps: Samples,
    fps: Samples,
    unacked: Samples,
    nack_shards: u64,
    nack_rounds: u64,
    recovered: u64,
    parity_frames: u64,
    expired: u64,
    duplicates: u64,
    stale: u64,
    skipped: u64,
    bad: u64,
    overflows: u64,
    sent: u64,
    lost_sent: u64,
    received: u64,
    unanswered: u64,
}

/// 一个窗口的账。
#[derive(Debug, Default)]
struct Window {
    shown: u64,
    no_picture: u64,
    failed: u64,
    assembly: Samples,
    to_decode: Samples,
    queue: Samples,
    decode: Samples,
    handoff: Samples,
    total: Samples,
    /// 两次交给系统显示之间隔多久，和桌面端 `view_10s` 的 `shown_gap_us` 一样。
    gap: Samples,
    last_shown: Option<Instant>,
    depth: Samples,
    received: u64,
    keys: u64,
    bytes: Samples,
    codec: Samples,
    held: Samples,
    render: Samples,
    released: u64,
    opens: u64,
    errors: u64,
    touch: Samples,
    tap_hold: Samples,
    batch: Samples,
    inputs: [InputKind; 6],
    react: React,
    net: Net,
}

/// 连上之前到第一幅画面，各个节点。顺序就是日志里的顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// 会话线程开始跑（前面是界面切页面、建显示层）。
    Launched,
    /// 查完服务器地址。
    Resolved,
    /// 网络连接建好（信令、打洞、中继的细分见 `conn … ev=dial`）。
    Connected,
    /// 两端握手完成。
    Handshake,
    /// 第一帧的第一个包到了。
    FirstPacket,
    /// 第一帧收齐。
    FirstFrame,
    /// 解码器打开了。
    Decoder,
    /// 第一幅解完，交给系统合成。
    Decoded,
    /// 第一幅真的上屏（系统报的时间）。
    Rendered,
}

const MARKS: [(Mark, &str); 9] = [
    (Mark::Launched, "launched_ms"),
    (Mark::Resolved, "resolved_ms"),
    (Mark::Connected, "connected_ms"),
    (Mark::Handshake, "handshake_ms"),
    (Mark::FirstPacket, "first_packet_ms"),
    (Mark::FirstFrame, "first_frame_ms"),
    (Mark::Decoder, "decoder_ms"),
    (Mark::Decoded, "decoded_ms"),
    (Mark::Rendered, "rendered_ms"),
];

/// 一次连接从开始到第一幅画面的时间线。断线重连、换线路各算新的一次。
#[derive(Debug)]
struct Startup {
    /// 从哪一刻算起：用户点连接、断线、换线路。
    base: Instant,
    cause: &'static str,
    marks: Vec<(Mark, Instant)>,
    path: &'static str,
    family: &'static str,
    configure_ms: Option<u128>,
    first_size: (u16, u16),
    first_bytes: usize,
    host_size: Option<(u16, u16)>,
    /// 出了画面（或连上了但一直没有画面）以后过了几秒。
    waited: u32,
    written: bool,
}

/// 出了画面之后再等几秒才写：被控端报的采集尺寸、上屏回调都晚一点到。
const AFTER_PICTURE: u32 = 2;
/// 连上这么多秒还没有画面也写，免得一直黑屏时没有这一行。
const WITHOUT_PICTURE: u32 = 10;

impl Startup {
    fn new(base: Instant, cause: &'static str) -> Self {
        Self {
            base,
            cause,
            marks: Vec::new(),
            path: "NA",
            family: "NA",
            configure_ms: None,
            first_size: (0, 0),
            first_bytes: 0,
            host_size: None,
            waited: 0,
            written: false,
        }
    }

    fn at(&self, mark: Mark) -> Option<Instant> {
        self.marks.iter().find(|(m, _)| *m == mark).map(|(_, t)| *t)
    }

    fn mark(&mut self, mark: Mark, now: Instant) {
        if self.at(mark).is_none() {
            self.marks.push((mark, now));
        }
    }

    /// 过了一秒。到时候了就交出这一行。
    fn second(&mut self, view: (u16, u16)) -> Option<String> {
        self.waited = self.waited.saturating_add(1);
        let enough = if self.at(Mark::Decoded).is_some() {
            AFTER_PICTURE
        } else {
            WITHOUT_PICTURE
        };
        (self.waited >= enough).then(|| self.line(view)).flatten()
    }

    fn line(&mut self, view: (u16, u16)) -> Option<String> {
        if std::mem::replace(&mut self.written, true) {
            return None;
        }
        let mut out = format!(
            "phone_start v=1 cause={} path={} family={}",
            self.cause, self.path, self.family
        );
        for (mark, name) in MARKS {
            out.push_str(&format!(
                " {name}={}",
                na(self
                    .at(mark)
                    .map(|t| t.saturating_duration_since(self.base).as_millis()))
            ));
        }
        let scale = self
            .host_size
            .map(|(w, _)| u32::from(w))
            .filter(|w| *w > 0 && self.first_size.0 > 0)
            .map(|w| u32::from(self.first_size.0) * 100 / w);
        out.push_str(&format!(
            " configure_ms={} first_bytes={} first_size={} host_size={} view_size={} scale_pct={}",
            na(self.configure_ms),
            self.first_bytes,
            size_text(self.first_size),
            size_text(self.host_size.unwrap_or_default()),
            size_text(view),
            na(scale),
        ));
        Some(out)
    }
}

fn na(v: Option<impl fmt::Display>) -> String {
    v.map_or_else(|| "NA".to_owned(), |v| v.to_string())
}

fn size_text(size: (u16, u16)) -> String {
    format!("{}x{}", size.0, size.1)
}

/// 整次访问的合计，写在结束那一行。
#[derive(Debug, Default)]
struct Totals {
    frames: u64,
    shown: u64,
    failed: u64,
    inputs: u64,
    opens: u64,
    errors: u64,
    connects: u64,
    reconnects: u64,
    video_bytes: u64,
}

/// 一帧在系统解码器里。
struct InCodec {
    pts: u64,
    at: Instant,
    /// 等了太久没出来，已经不再专门等它。
    held: bool,
}

/// 一个输入排着队等发送。
struct Queued {
    event: InputEvent,
    at: Instant,
    /// 系统收到它的时间（界面给了才有）。
    touched: Option<Instant>,
}

struct State {
    started: Instant,
    window: Window,
    in_codec: VecDeque<InCodec>,
    inputs: VecDeque<Queued>,
    touched: Option<Instant>,
    /// 第一根手指按下的时间。
    pressed: Option<Instant>,
    /// 交给系统合成、还没听到上屏的帧。
    released: VecDeque<(u64, Instant)>,
    begun: Instant,
    startup: Startup,
    view: (u16, u16),
    path: &'static str,
    totals: Totals,
    backend: &'static str,
}

/// 打开了一个什么样的解码器。
#[derive(Debug, Clone, Copy)]
pub struct DecoderInfo<'a> {
    /// 系统给的名字。
    pub name: &'a str,
    /// `hardware`、`software` 或 `avfoundation`。
    pub kind: &'a str,
    /// 低延迟设置的第几档。
    pub attempt: u32,
    /// 画面尺寸。
    pub size: (u16, u16),
    /// 创建、配置、启动一共用了多久，平台量不到就不给。
    pub configure: Option<Duration>,
    /// 走哪条路径（见 [`crate::backend`]）。
    pub backend: &'a str,
    /// 为什么走这条：`default`、`manual`、`fallback:原因`。
    pub why: &'a str,
}

/// 换了解码路径：为什么，到换的时候各过了多久。
#[derive(Debug, Clone, Copy)]
pub struct Fallback<'a> {
    /// 从哪条。
    pub from: &'a str,
    /// 到哪条。
    pub to: &'a str,
    /// 原因代号。
    pub reason: &'a str,
    /// 从开始打开算起。
    pub open_ms: u128,
    /// 从送进第一帧算起，没送过就没有。
    pub fed_ms: Option<u128>,
    /// 出过几幅画面。
    pub shown: u32,
    /// 系统给的原因。
    pub detail: &'a str,
}

/// 一次访问的延迟账。解码线程、会话线程、界面线程都往里记，各记一笔就走，不在锁里写日志。
#[derive(Clone)]
pub struct PhoneTimer(Arc<Mutex<State>>);

// 手写：排队的输入里可能有用户打的字，不能跟着调试输出出去。
impl fmt::Debug for PhoneTimer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PhoneTimer").finish_non_exhaustive()
    }
}

impl Default for PhoneTimer {
    fn default() -> Self {
        Self::new()
    }
}

/// 写一行。和会话循环的统计同一个目标，日志里带 `stats`，抽取脚本按它找。
fn write(line: &str) {
    peerdesk_net::note!(info, target: "peerdesk::stats", "{line}");
}

impl PhoneTimer {
    /// 新的一次访问，从现在算起。
    #[must_use]
    pub fn new() -> Self {
        Self::since(Duration::ZERO)
    }

    /// 新的一次访问。用户在 `ago` 之前点的连接。
    #[must_use]
    pub fn since(ago: Duration) -> Self {
        let now = Instant::now();
        let base = now.checked_sub(ago).unwrap_or(now);
        Self(Arc::new(Mutex::new(State {
            started: now,
            pressed: None,
            released: VecDeque::new(),
            begun: base,
            startup: Startup::new(base, "tap"),
            view: (0, 0),
            path: "NA",
            totals: Totals::default(),
            backend: "NA",
            window: Window::default(),
            in_codec: VecDeque::new(),
            inputs: VecDeque::new(),
            touched: None,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 访问开始：写机器说明。没连上的访问也有这一行。
    pub(crate) fn session(&self) {
        write(&session_line(&described()));
    }

    /// 走到了时间线上的一个节点。同一次连接里只记第一次。
    pub(crate) fn mark(&self, mark: Mark) {
        self.lock().startup.mark(mark, Instant::now());
    }

    /// 连上了。已经有画面时再连上，是换了线路。
    pub(crate) fn connected(&self, route: Route, v6: bool) {
        let now = Instant::now();
        let mut s = self.lock();
        if s.startup.at(Mark::Connected).is_some() {
            s.startup = Startup::new(now, "switch");
        }
        let (path, family) = match route {
            // 走中继时连的是本机的转发器，看不出中继那一段用的是哪种地址
            Route::Relay => ("relay", "NA"),
            Route::Direct => ("direct", if v6 { "v6" } else { "v4" }),
        };
        (s.path, s.startup.path, s.startup.family) = (path, path, family);
        s.startup.mark(Mark::Connected, now);
        s.totals.connects = s.totals.connects.saturating_add(1);
        s.inputs.clear();
    }

    /// 断了，要重连。上一次连接的时间线还没写就先写。断线的原因和次数在核心的 `conn … ev=state` 行里。
    pub(crate) fn reconnecting(&self) {
        let line = {
            let mut s = self.lock();
            s.inputs.clear();
            s.totals.reconnects = s.totals.reconnects.saturating_add(1);
            let view = s.view;
            // 一次断线里连着重试几次，都从断线那一刻算起
            if s.startup.cause == "reconnect" && s.startup.at(Mark::Connected).is_none() {
                None
            } else {
                let mut old =
                    std::mem::replace(&mut s.startup, Startup::new(Instant::now(), "reconnect"));
                old.line(view)
            }
        };
        if let Some(line) = line {
            write(&line);
        }
    }

    /// 显示画面的区域变了。
    pub(crate) fn viewport(&self, size: (u16, u16)) {
        self.lock().view = size;
    }

    /// 每秒一次的网络账。满一个窗口就写日志。
    pub(crate) fn second(&self, q: &LinkQuality) {
        let line = {
            let mut s = self.lock();
            let d = &q.detail;
            let n = &mut s.window.net;
            n.rtt.add(d.rtt_us);
            n.loss.add(u64::from(q.loss_permille));
            n.queue.add(u64::from(q.queue_ms));
            n.kbps.add(u64::from(q.recv_kbps));
            n.fps.add(u64::from(q.fps));
            n.unacked.add(d.input_unacked);
            for (sum, v) in [
                (&mut n.nack_shards, u64::from(d.nack_shards)),
                (&mut n.nack_rounds, u64::from(d.nack_rounds)),
                (&mut n.recovered, d.recovered_shards),
                (&mut n.parity_frames, u64::from(d.parity_frames)),
                (&mut n.expired, d.expired),
                (&mut n.duplicates, d.duplicates),
                (&mut n.stale, d.stale),
                (&mut n.skipped, u64::from(d.skipped)),
                (&mut n.bad, u64::from(d.bad)),
                (&mut n.overflows, u64::from(d.overflows)),
                (&mut n.sent, d.udp_sent),
                (&mut n.lost_sent, d.lost_sent),
                (&mut n.received, d.udp_received),
                (&mut n.unanswered, u64::from(d.unanswered)),
            ] {
                *sum = sum.saturating_add(v);
            }
            s.totals.video_bytes = q.video_bytes;
            if let Some(host) = &q.host {
                s.startup.host_size = Some((host.width, host.height));
            }
            let view = s.view;
            s.startup.second(view)
        };
        if let Some(line) = line {
            write(&line);
        }
        self.tick();
    }

    /// 收齐了一帧。`age` 是它的第一个包到了多久。
    pub(crate) fn frame_ready(&self, job: &DecodeJob) {
        let now = Instant::now();
        let took = Duration::from_micros(job.assembled_at.since(job.first_seen));
        let mut s = self.lock();
        let w = &mut s.window;
        w.received = w.received.saturating_add(1);
        w.keys = w.keys.saturating_add(u64::from(job.header.key));
        w.bytes
            .add(u64::try_from(job.data.len()).unwrap_or(u64::MAX));
        if s.startup.at(Mark::FirstFrame).is_none() {
            s.startup
                .mark(Mark::FirstPacket, now.checked_sub(took).unwrap_or(now));
            s.startup.mark(Mark::FirstFrame, now);
            s.startup.first_size = (job.header.width, job.header.height);
            s.startup.first_bytes = job.data.len();
        }
    }

    /// 一次操作等到了画面。
    pub(crate) fn reaction(&self, r: &Reaction) {
        let w = &mut self.lock().window.react;
        w.total.add(r.total_us);
        w.first_packet.add(r.to_first_packet_us);
        w.host.add(
            u64::from(r.host.inject_to_change_us)
                .saturating_add(u64::from(r.host.wait_us))
                .saturating_add(u64::from(r.host.encode_us)),
        );
        w.decoded.add(r.to_decoded_us);
        w.shown.add(r.to_shown_us);
    }

    /// 访问结束：把没写的都写完，最后一行是原因和合计。
    pub(crate) fn ended(&self, ok: bool, reason: &str) {
        let (start, end) = {
            let mut s = self.lock();
            let view = s.view;
            let t = &s.totals;
            let end = format!(
                "phone_end v=1 ok={ok} reason={} span_ms={} connects={} reconnects={} frames={} shown={} \
                 failed={} inputs={} decoder_opens={} decoder_errors={} video_kb={} backend={}",
                value(reason),
                s.begun.elapsed().as_millis(),
                t.connects,
                t.reconnects,
                t.frames,
                t.shown,
                t.failed,
                t.inputs,
                t.opens,
                t.errors,
                t.video_bytes / 1024,
                s.backend,
            );
            (s.startup.line(view), end)
        };
        if let Some(line) = start {
            write(&line);
        }
        self.flush();
        write(&end);
    }

    /// 握手谈定了能力。谈成了什么看会话循环写的 `session v=1 role=controller`，断线重连会再写一行。
    pub(crate) fn negotiated(&self) {
        self.mark(Mark::Handshake);
    }

    /// 打开了一个解码器。旧解码器里的帧不会再出来了。
    pub fn decoder_opened(&self, info: &DecoderInfo<'_>) {
        let configure = info.configure.map(|d| d.as_millis());
        {
            let mut s = self.lock();
            s.in_codec.clear();
            s.released.clear();
            s.window.opens = s.window.opens.saturating_add(1);
            s.totals.opens = s.totals.opens.saturating_add(1);
            s.startup.mark(Mark::Decoder, Instant::now());
            if s.startup.configure_ms.is_none() {
                s.startup.configure_ms = configure;
            }
        }
        write(&decoder_line(info));
    }

    /// 现在走哪条解码路径（写在结束那一行）。
    pub(crate) fn backend(&self, name: &'static str) {
        self.lock().backend = name;
    }

    /// 换了解码路径。一次访问最多一次。
    pub(crate) fn decoder_fallback(&self, f: &Fallback<'_>) {
        write(&fallback_line(f));
    }

    /// 换了路径以后把送过的帧重放了一遍：几帧、出了几幅、用了多久、为什么不行。
    pub(crate) fn decoder_replayed(
        &self,
        frames: usize,
        shown: u32,
        took: Duration,
        why: Option<&str>,
    ) {
        write(&format!(
            "phone_decoder_replay v=1 ok={} frames={frames} shown={shown} ms={} detail={}",
            why.is_none(),
            took.as_millis(),
            why.unwrap_or("NA").replace(['\r', '\n'], " "),
        ));
    }

    /// 解码器出错、关掉了。`why` 是系统给的原因。一次访问里只详细写前几次，次数都记。
    pub fn decoder_failed(&self, why: &str) {
        let count = {
            let mut s = self.lock();
            s.window.errors = s.window.errors.saturating_add(1);
            s.totals.errors = s.totals.errors.saturating_add(1);
            s.totals.errors
        };
        if count <= MAX_ERROR_LINES {
            write(&format!(
                "phone_decoder_error v=1 count={count} why={}",
                why.replace(['\r', '\n'], " ")
            ));
        }
    }

    /// 系统说这一帧上屏了。`at` 是上屏的时间。
    pub fn codec_rendered(&self, pts: u64, at: Instant) {
        let mut s = self.lock();
        // 比它早还没报的是系统合成时跳过的
        while let Some((first, released)) = s.released.front().copied() {
            if first > pts {
                break;
            }
            s.released.pop_front();
            if first == pts {
                s.window
                    .render
                    .add(micros(at.saturating_duration_since(released)));
                s.startup.mark(Mark::Rendered, at);
            }
        }
    }

    /// 会话循环交来一帧的账。
    pub(crate) fn frame(&self, t: &FrameTiming) {
        let mut s = self.lock();
        s.totals.frames = s.totals.frames.saturating_add(1);
        match t.result {
            FrameResult::Shown => {
                s.totals.shown = s.totals.shown.saturating_add(1);
                // 系统解码器取出时已经记过，这里给没有那一步的解码器
                s.startup.mark(Mark::Decoded, Instant::now());
            }
            FrameResult::NoPicture => {}
            FrameResult::Failed => s.totals.failed = s.totals.failed.saturating_add(1),
        }
        let w = &mut s.window;
        match t.result {
            FrameResult::Shown => {
                w.shown = w.shown.saturating_add(1);
                let now = Instant::now();
                if let Some(last) = w.last_shown.replace(now) {
                    w.gap.add(micros(now.saturating_duration_since(last)));
                }
            }
            FrameResult::NoPicture => w.no_picture = w.no_picture.saturating_add(1),
            FrameResult::Failed => w.failed = w.failed.saturating_add(1),
        }
        w.assembly.add(t.assembly_us);
        w.to_decode.add(t.to_decode_us);
        w.queue.add(t.queue_us);
        w.decode.add(t.decode_us);
        w.handoff.add(t.handoff_us);
        w.total.add(
            t.assembly_us
                .saturating_add(t.to_decode_us)
                .saturating_add(t.decode_us)
                .saturating_add(t.handoff_us),
        );
        w.depth.add(t.depth);
    }

    /// 一帧送进了系统解码器。`pts` 是它的时间戳，在一个解码器里唯一。
    pub fn codec_submitted(&self, pts: u64, now: Instant) {
        let mut s = self.lock();
        if s.in_codec.len() >= MAX_IN_CODEC {
            s.in_codec.pop_front();
        }
        s.in_codec.push_back(InCodec {
            pts,
            at: now,
            held: false,
        });
    }

    /// 从系统解码器取出一帧、交给系统合成。
    pub fn codec_output(&self, pts: u64, now: Instant) {
        let mut s = self.lock();
        s.startup.mark(Mark::Decoded, now);
        s.window.released = s.window.released.saturating_add(1);
        if s.released.len() >= MAX_IN_CODEC {
            s.released.pop_front();
        }
        s.released.push_back((pts, now));
        if let Some(i) = s.in_codec.iter().position(|f| f.pts == pts) {
            if let Some(f) = s.in_codec.remove(i) {
                let us = micros(now.saturating_duration_since(f.at));
                if f.held {
                    s.window.held.add(us);
                } else {
                    s.window.codec.add(us);
                }
            }
        }
    }

    /// 里面的帧等不来，不再专门等：它们要到下一帧送进去时才取得出来。
    pub(crate) fn codec_gave_up(&self) {
        for f in &mut self.lock().in_codec {
            f.held = true;
        }
    }

    /// 界面转来一个触摸或按键事件，系统在 `delay` 之前收到它。到 [`Self::touch_done`] 为止入队的输入都算它的。
    pub fn touched(&self, delay: Duration) {
        let mut s = self.lock();
        s.window.touch.add(micros(delay));
        s.touched = Instant::now().checked_sub(delay);
    }

    /// 键盘或输入法送来一次输入。系统没给它的时间，从进到核心算起。
    pub fn typed(&self) {
        self.lock().touched = Some(Instant::now());
    }

    /// 第一根手指按下（在 [`Self::touched`] 之后调）：点按要等手指抬起才发得出去，量一量手指按了多久。
    pub fn pressed(&self) {
        let mut s = self.lock();
        s.pressed = s.touched;
    }

    /// 系统把几次移动攒成一次交给界面：最早的那次等了 `span`。
    pub fn batched(&self, span: Duration) {
        self.lock().window.batch.add(micros(span));
    }

    /// 这个界面事件处理完了。
    pub fn touch_done(&self) {
        self.lock().touched = None;
    }

    /// 一个输入要进发送队列了（在入队之前调：会话线程可能马上就取走）。
    pub(crate) fn input_queued(&self, event: &InputEvent) {
        let mut s = self.lock();
        if s.inputs.len() >= MAX_QUEUED_INPUT {
            s.inputs.pop_front();
        }
        let (now, touched) = (Instant::now(), s.touched);
        if let Some(t) = touched {
            if let Some(k) = s.window.inputs.get_mut(kind_of(event)) {
                k.gesture.add(micros(now.saturating_duration_since(t)));
            }
        }
        if matches!(event, InputEvent::MouseButton { down: true, .. }) {
            if let Some(p) = s.pressed.take().filter(|_| touched.is_some()) {
                s.window
                    .tap_hold
                    .add(micros(now.saturating_duration_since(p)));
            }
        }
        s.inputs.push_back(Queued {
            event: event.clone(),
            at: now,
            touched,
        });
    }

    /// 刚才那个输入没能进队列。
    pub(crate) fn input_refused(&self) {
        self.lock().inputs.pop_back();
    }

    /// 一个输入的包发出去了。排在它前面、没发的（断线时丢掉的）不算。
    pub(crate) fn input_sent(&self, event: &InputEvent) {
        let now = Instant::now();
        let mut s = self.lock();
        let Some(i) = s.inputs.iter().position(|q| q.event == *event) else {
            return;
        };
        let Some(sent) = s.inputs.drain(..=i).next_back() else {
            return;
        };
        s.totals.inputs = s.totals.inputs.saturating_add(1);
        if let Some(k) = s.window.inputs.get_mut(kind_of(event)) {
            k.queue.add(micros(now.saturating_duration_since(sent.at)));
            if let Some(touched) = sent.touched {
                k.total.add(micros(now.saturating_duration_since(touched)));
            }
        }
    }

    /// 满一个窗口就写日志。每秒调一次。
    fn tick(&self) {
        if self.lock().started.elapsed() >= WINDOW {
            self.flush();
        }
    }

    /// 写出这个窗口的账，开始下一个。会话结束时也调，最后不满一个窗口的不丢。
    pub(crate) fn flush(&self) {
        for line in self.take() {
            write(&line);
        }
    }

    /// 取走这个窗口的账。没有样本的行不写。
    pub(crate) fn take(&self) -> Vec<String> {
        let (w, span, stuck, path) = {
            let mut s = self.lock();
            let span = s.started.elapsed().as_millis();
            s.started = Instant::now();
            let stuck = s.in_codec.iter().filter(|f| f.held).count();
            {
                let next = Window {
                    // 跨过汇总时刻的间隔算在下一段里
                    last_shown: s.window.last_shown,
                    ..Window::default()
                };
                (std::mem::replace(&mut s.window, next), span, stuck, s.path)
            }
        };
        let mut out = Vec::new();
        out.extend(w.frames_line(span));
        out.extend(w.codec_line(span, stuck));
        out.extend(w.input_lines(span));
        out.extend(w.react_line(span));
        out.extend(w.net_line(span, path, &described().network));
        out
    }
}

impl Window {
    fn frames_line(&self, span: u128) -> Option<String> {
        (self.decode.count > 0 || self.received > 0).then(|| {
            format!(
                "phone_frames v=1 span_ms={span} received={} keys={} bytes={} frames={} shown={} \
                 no_picture={} failed={} assembly_us={} to_decode_us={} queue_us={} decode_us={} \
                 handoff_us={} total_us={} shown_gap_us={} depth={}",
                self.received,
                self.keys,
                self.bytes.text(),
                self.decode.count,
                self.shown,
                self.no_picture,
                self.failed,
                self.assembly.text(),
                self.to_decode.text(),
                self.queue.text(),
                self.decode.text(),
                self.handoff.text(),
                self.total.text(),
                self.gap.text(),
                self.depth.text(),
            )
        })
    }

    fn codec_line(&self, span: u128, stuck: usize) -> Option<String> {
        (self.released > 0 || stuck > 0 || self.opens > 0 || self.errors > 0).then(|| {
            format!(
                "phone_codec v=1 span_ms={span} on_time={} codec_us={} held={} held_us={} \
                 stuck={stuck} released={} rendered={} render_us={} opens={} errors={}",
                self.codec.count,
                self.codec.text(),
                self.held.count,
                self.held.text(),
                self.released,
                self.render.count,
                self.render.text(),
                self.opens,
                self.errors,
            )
        })
    }

    fn input_lines(&self, span: u128) -> Vec<String> {
        let mut out = Vec::new();
        let sent: u64 = self.inputs.iter().map(|k| k.queue.count).sum();
        if self.touch.count > 0 || sent > 0 {
            out.push(format!(
                "phone_touch v=1 span_ms={span} touches={} touch_us={} tap_hold_us={} batched={} \
                 batch_us={} sent={sent} sent_per_s={}",
                self.touch.count,
                self.touch.text(),
                self.tap_hold.text(),
                self.batch.count,
                self.batch.text(),
                u128::from(sent) * 1000 / span.max(1),
            ));
        }
        for (name, k) in KINDS.iter().zip(&self.inputs) {
            if k.queue.count > 0 {
                out.push(format!(
                    "phone_input v=1 span_ms={span} kind={name} sent={} gesture_us={} queue_us={} total_us={}",
                    k.queue.count,
                    k.gesture.text(),
                    k.queue.text(),
                    k.total.text(),
                ));
            }
        }
        out
    }

    fn react_line(&self, span: u128) -> Option<String> {
        let r = &self.react;
        (r.total.count > 0 || self.net.unanswered > 0).then(|| {
            format!(
                "phone_react v=1 span_ms={span} count={} unanswered={} total_us={} first_packet_us={} \
                 host_us={} decoded_us={} shown_us={} rtt_us={}",
                r.total.count,
                self.net.unanswered,
                r.total.text(),
                r.first_packet.text(),
                r.host.text(),
                r.decoded.text(),
                r.shown.text(),
                self.net.rtt.text(),
            )
        })
    }

    fn net_line(&self, span: u128, path: &str, network: &str) -> Option<String> {
        let n = &self.net;
        (n.rtt.count > 0).then(|| {
            format!(
                "phone_net v=1 span_ms={span} net={} path={path} rtt_us={} down_loss_permille={} \
                 down_queue_ms={} up_sent={} up_lost={} received={} kbps={} fps={} nack_rounds={} \
                 nack_shards={} recovered_shards={} parity_frames={} expired={} duplicates={} stale={} \
                 skipped={} bad={} overflows={} input_unacked={}",
                value(network),
                n.rtt.text(),
                n.loss.text(),
                n.queue.text(),
                n.sent,
                n.lost_sent,
                n.received,
                n.kbps.text(),
                n.fps.text(),
                n.nack_rounds,
                n.nack_shards,
                n.recovered,
                n.parity_frames,
                n.expired,
                n.duplicates,
                n.stale,
                n.skipped,
                n.bad,
                n.overflows,
                n.unacked.text(),
            )
        })
    }
}

fn session_line(phone: &Phone) -> String {
    format!(
        "phone_session v=1 app={} core={} commit={} os={} api={} model={} net={}",
        value(&phone.app),
        env!("CARGO_PKG_VERSION"),
        value(crate::upload::COMMIT),
        std::env::consts::OS,
        value(&phone.api),
        value(&phone.model),
        value(&phone.network),
    )
}

fn decoder_line(info: &DecoderInfo<'_>) -> String {
    format!(
        "phone_decoder v=1 name={} kind={} surface=direct attempt={} size={} configure_ms={} \
         backend={} why={}",
        value(info.name),
        value(info.kind),
        info.attempt,
        size_text(info.size),
        na(info.configure.map(|d| d.as_millis())),
        info.backend,
        info.why,
    )
}

fn fallback_line(f: &Fallback<'_>) -> String {
    format!(
        "phone_decoder_fallback v=1 from={} to={} reason={} since_open_ms={} \
         since_first_frame_ms={} shown={} detail={}",
        f.from,
        f.to,
        f.reason,
        f.open_ms,
        na(f.fed_ms),
        f.shown,
        f.detail.replace(['\r', '\n'], " "),
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn field<'a>(line: &'a str, key: &str) -> &'a str {
        line.split(' ')
            .find_map(|p| p.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
            .unwrap_or_else(|| std::panic::panic_any(format!("{key} 不在 {line}")))
    }

    fn info(name: &str, size: (u16, u16), configure: Option<Duration>) -> DecoderInfo<'_> {
        DecoderInfo {
            name,
            kind: "hardware",
            attempt: 0,
            size,
            configure,
            backend: "raw",
            why: "default",
        }
    }

    #[test]
    fn a_fallback_is_one_line() {
        let line = fallback_line(&Fallback {
            from: "raw",
            to: "compat",
            reason: "no_output",
            open_ms: 530,
            fed_ms: None,
            shown: 0,
            detail: "坏了\n第二行",
        });
        assert_eq!(
            line,
            "phone_decoder_fallback v=1 from=raw to=compat reason=no_output since_open_ms=530 \
             since_first_frame_ms=NA shown=0 detail=坏了 第二行"
        );
    }

    fn timing(result: FrameResult, us: u64) -> FrameTiming {
        FrameTiming {
            result,
            assembly_us: us,
            to_decode_us: us * 2,
            queue_us: us * 3,
            decode_us: us * 4,
            handoff_us: us * 5,
            depth: 1,
        }
    }

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let mut s = Samples::default();
        assert_eq!(s.text(), "NA");
        s.add(7);
        assert_eq!(s.text(), "7/7/7");
        let mut s = Samples::default();
        for v in (1..=100).rev() {
            s.add(v);
        }
        assert_eq!(s.text(), "50/95/100");
        // 超出上限的样本只计数和取最大，不再占内存
        for _ in 0..MAX_SAMPLES {
            s.add(1);
        }
        s.add(9_000);
        assert_eq!(s.values.len(), MAX_SAMPLES);
        assert!(s.text().ends_with("/9000"));
    }

    #[test]
    fn frame_stages_become_one_line_per_window() {
        let t = PhoneTimer::new();
        assert!(t.take().is_empty(), "没有样本就不写");
        t.frame(&timing(FrameResult::Shown, 100));
        t.frame(&timing(FrameResult::Shown, 300));
        t.frame(&timing(FrameResult::NoPicture, 200));
        t.frame(&timing(FrameResult::Failed, 200));
        let lines = t.take();
        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert!(line.starts_with("phone_frames v=1 span_ms="), "{line}");
        for (key, want) in [
            ("frames", "4"),
            ("shown", "2"),
            ("no_picture", "1"),
            ("failed", "1"),
            ("assembly_us", "200/300/300"),
            ("to_decode_us", "400/600/600"),
            ("queue_us", "600/900/900"),
            ("decode_us", "800/1200/1200"),
            ("handoff_us", "1000/1500/1500"),
            ("depth", "1/1/1"),
        ] {
            assert_eq!(field(line, key), want, "{key}");
        }
        assert!(t.take().is_empty(), "取走之后重新开始");
    }

    #[test]
    fn a_frame_nobody_waited_for_is_counted_as_held() {
        let t = PhoneTimer::new();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // 第一帧 6 毫秒出来
        t.codec_submitted(0, at(0));
        t.codec_output(0, at(6));
        // 第二帧等不来，一秒后来了第三帧才取到它；第三帧也等不来
        t.codec_submitted(1, at(20));
        t.codec_gave_up();
        t.codec_submitted(2, at(1_020));
        t.codec_output(1, at(1_021));
        t.codec_gave_up();
        let lines = t.take();
        let line = &lines[0];
        for (key, want) in [
            ("on_time", "1"),
            ("codec_us", "6000/6000/6000"),
            ("held", "1"),
            ("held_us", "1001000/1001000/1001000"),
            ("stuck", "1"),
        ] {
            assert_eq!(field(line, key), want, "{key}");
        }
        // 重开解码器：旧的那些不会再出来
        t.decoder_opened(&info("c2.test", (1, 1), None));
        assert!(t.take()[0].contains(" stuck=0 released=0 "));
    }

    #[test]
    fn inputs_are_paired_with_their_own_packet() {
        let t = PhoneTimer::new();
        let (a, b) = (
            InputEvent::MouseMove { x: 1, y: 1 },
            InputEvent::MouseMove { x: 2, y: 2 },
        );
        t.touched(Duration::from_millis(5));
        t.input_queued(&a);
        t.input_queued(&b);
        t.touch_done();
        // a 在断线时丢了，只有 b 发了出去；a 之后再出现不能算
        t.input_sent(&b);
        t.input_sent(&a);
        // 没进队列的也不算
        t.input_queued(&a);
        t.input_refused();
        t.input_sent(&a);
        // 不是从界面事件来的：只有排队时间
        t.input_queued(&InputEvent::ReleaseAll);
        t.input_sent(&InputEvent::ReleaseAll);
        t.input_queued(&a);
        t.reconnecting();
        t.input_sent(&a);
        let lines = t.take();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].starts_with("phone_touch v=1 "), "{lines:?}");
        assert_eq!(field(&lines[0], "touches"), "1");
        assert_eq!(field(&lines[0], "touch_us"), "5000/5000/5000");
        assert_eq!(field(&lines[0], "sent"), "2");
        let line = lines[1].clone();
        assert_eq!(field(&line, "kind"), "move");
        assert_eq!(field(&lines[2], "kind"), "release");
        assert_eq!(field(&lines[2], "total_us"), "NA");
        let total: u64 = field(&line, "total_us")
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(total >= 5_000, "{line}");
    }

    #[test]
    fn the_time_line_is_written_once_per_connection() {
        let t = PhoneTimer::since(Duration::from_millis(500));
        t.viewport((1080, 608));
        t.mark(Mark::Launched);
        t.connected(Route::Direct, true);
        t.decoder_opened(&info(
            "c2.test",
            (640, 360),
            Some(Duration::from_millis(31)),
        ));
        let now = Instant::now();
        t.codec_output(0, now);
        t.codec_rendered(0, now + Duration::from_millis(20));
        {
            let mut s = t.lock();
            s.startup.first_size = (640, 360);
            s.startup.host_size = Some((1280, 720));
            assert!(
                s.startup.second((1080, 608)).is_none(),
                "等采集尺寸和上屏回调"
            );
            let line = s.startup.second((1080, 608)).unwrap();
            assert!(line.starts_with("phone_start v=1 cause=tap path=direct family=v6 "));
            for (key, want) in [
                ("resolved_ms", "NA"),
                ("configure_ms", "31"),
                ("first_size", "640x360"),
                ("host_size", "1280x720"),
                ("view_size", "1080x608"),
                ("scale_pct", "50"),
            ] {
                assert_eq!(field(&line, key), want, "{key}");
            }
            let ms = |key| field(&line, key).parse::<u64>().unwrap();
            assert!(ms("launched_ms") >= 500, "从点连接算起：{line}");
            assert!(ms("rendered_ms") >= ms("decoded_ms") + 19, "{line}");
            assert!(s.startup.second((1, 1)).is_none(), "只写一次");
        }
        // 断线：连着两次重试都从断线那一刻算起；连上之后再连是换线路
        t.reconnecting();
        let base = t.lock().startup.base;
        t.reconnecting();
        assert!(t.lock().startup.cause == "reconnect" && t.lock().startup.base == base);
        t.connected(Route::Relay, false);
        assert_eq!(t.lock().startup.path, "relay");
        t.connected(Route::Direct, false);
        let mut s = t.lock();
        assert_eq!((s.startup.cause, s.totals.reconnects), ("switch", 2));
        // 一直没有画面也要写
        let late = (0..WITHOUT_PICTURE)
            .filter_map(|_| s.startup.second((0, 0)))
            .count();
        assert_eq!(late, 1);
    }

    #[test]
    fn rendering_is_measured_from_release_and_dropped_frames_are_not_counted() {
        let t = PhoneTimer::new();
        let now = Instant::now();
        for pts in 0..3 {
            t.codec_output(pts, now);
        }
        // 第二帧被系统合成跳过，没有上屏回调
        t.codec_rendered(0, now + Duration::from_millis(12));
        t.codec_rendered(2, now + Duration::from_millis(30));
        t.decoder_failed("坏了\n第二行");
        let line = t.take().pop().unwrap();
        for (key, want) in [
            ("released", "3"),
            ("rendered", "2"),
            ("render_us", "12000/30000/30000"),
            ("errors", "1"),
        ] {
            assert_eq!(field(&line, key), want, "{key}");
        }
    }

    #[test]
    fn a_tap_reports_how_long_the_finger_was_down() {
        let t = PhoneTimer::new();
        t.touched(Duration::from_millis(80));
        t.pressed();
        t.touch_done();
        t.touched(Duration::ZERO);
        t.input_queued(&InputEvent::MouseButton {
            button: 0,
            down: true,
        });
        t.touch_done();
        t.batched(Duration::from_millis(8));
        let line = t.take().remove(0);
        let held: u64 = field(&line, "tap_hold_us")
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(held >= 80_000, "{line}");
        assert_eq!(field(&line, "batch_us"), "8000/8000/8000");
    }

    #[test]
    fn only_known_events_are_written() {
        assert_eq!(
            event_line("thermal", "severe").as_deref(),
            Some("phone_event v=1 kind=thermal state=severe")
        );
        assert!(event_line("ssid", "home").is_none());
        assert_eq!(
            event_line("network", "a b=c").as_deref(),
            Some("phone_event v=1 kind=network state=a_b_c")
        );
    }

    #[test]
    fn what_is_waiting_has_a_bound() {
        let t = PhoneTimer::new();
        let now = Instant::now();
        for pts in 0..1000 {
            t.codec_submitted(pts, now);
            t.codec_output(pts + 5000, now);
        }
        for _ in 0..MAX_QUEUED_INPUT + 5 {
            t.input_queued(&InputEvent::ReleaseAll);
        }
        let s = t.lock();
        assert_eq!(s.in_codec.len(), MAX_IN_CODEC);
        assert_eq!(s.inputs.len(), MAX_QUEUED_INPUT);
    }

    #[test]
    fn descriptions_stay_one_word_and_survive_redaction() {
        let line = session_line(&Phone {
            app: "0.1.0".into(),
            api: "34".into(),
            model: "Pixel 8 Pro=x\n".into(),
            network: "cellular".into(),
        });
        assert!(
            line.contains(" api=34 model=Pixel_8_Pro_x net=cellular"),
            "{line}"
        );
        assert_eq!(field(&session_line(&Phone::default()), "model"), "NA");
        let decoder = decoder_line(&info(
            "c2.qti.avc.decoder.low_latency",
            (1080, 608),
            Some(Duration::from_millis(31)),
        ));
        assert_eq!(
            decoder,
            "phone_decoder v=1 name=c2.qti.avc.decoder.low_latency kind=hardware surface=direct attempt=0 size=1080x608 configure_ms=31 backend=raw why=default"
        );
        // 上传前的脱敏不能把这些行改坏
        let mut redactor = peerdesk_net::redact::Redactor::new();
        for text in [line, decoder] {
            assert_eq!(redactor.line(&text), text);
        }
    }

    #[test]
    fn debug_output_has_no_typed_text() {
        let t = PhoneTimer::new();
        t.input_queued(&InputEvent::Text("秘密".into()));
        assert!(!format!("{t:?}").contains("秘密"));
    }
}
