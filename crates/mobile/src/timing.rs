//! 手机这一段的延迟账：画面从最后一个包到上屏、触点从系统收到到包发出，每 [`WINDOW`] 汇总成几行。
//!
//! 为什么单独一份：会话循环每秒一行的“接收端”是平均和最大值，量不到手机特有的两段：
//! - 系统解码器里真正用了多久，有没有等不来的帧（`phone_codec` 的 `held`、`stuck`）；
//! - 手指动了之后多久进到我们的代码、多久发出去。
//!
//! 交给系统合成之后多久上屏量不到：要 `AMediaCodec_setOnFrameRenderedCallback`（API 33），`ndk` 0.9 没有包装，
//! 也不给裸指针。从解码器取出来到上屏一般还有一到两个刷新周期，看数据时要加上。
//!
//! 行格式和桌面端的诊断行一样：`名字 v=1 键=值 …`，时间一律微秒，分布写成 `p50/p95/最大`，没有样本写 `NA`。
//! 只记耗时、次数和机型类别，不记坐标、按键和文字。

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use peerdesk_core::input::InputEvent;
use peerdesk_core::proto::Caps;
use peerdesk_net::controller::{FrameResult, FrameTiming};

/// 多久汇总一次。
pub const WINDOW: Duration = Duration::from_secs(10);
/// 一个窗口里每个量最多留多少个样本（10 秒 120 帧是 1200 个）：再多只计数，内存有上限。
const MAX_SAMPLES: usize = 4096;
/// 在解码器里、还没取出来的帧最多记多少个。
const MAX_IN_CODEC: usize = 64;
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
    depth: Samples,
    codec: Samples,
    held: Samples,
    touch: Samples,
    input_queue: Samples,
    input_total: Samples,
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
    /// 新的一次访问。
    #[must_use]
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(State {
            started: Instant::now(),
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

    /// 握手谈定了能力。断线重连会再写一行。
    pub(crate) fn negotiated(&self, caps: Caps) {
        write(&caps_line(caps));
    }

    /// 打开了一个解码器。旧解码器里的帧不会再出来了。`kind` 是 `hardware`、`software` 或 `avfoundation`。
    pub fn decoder_opened(&self, name: &str, kind: &str, attempt: u32, size: (u16, u16)) {
        self.lock().in_codec.clear();
        write(&decoder_line(name, kind, attempt, size));
    }

    /// 会话循环交来一帧的账。
    pub(crate) fn frame(&self, t: &FrameTiming) {
        let w = &mut self.lock().window;
        match t.result {
            FrameResult::Shown => w.shown = w.shown.saturating_add(1),
            FrameResult::NoPicture => w.no_picture = w.no_picture.saturating_add(1),
            FrameResult::Failed => w.failed = w.failed.saturating_add(1),
        }
        w.assembly.add(t.assembly_us);
        w.to_decode.add(t.to_decode_us);
        w.queue.add(t.queue_us);
        w.decode.add(t.decode_us);
        w.handoff.add(t.handoff_us);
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
        let touched = s.touched;
        s.inputs.push_back(Queued {
            event: event.clone(),
            at: Instant::now(),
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
        s.window
            .input_queue
            .add(micros(now.saturating_duration_since(sent.at)));
        if let Some(touched) = sent.touched {
            s.window
                .input_total
                .add(micros(now.saturating_duration_since(touched)));
        }
    }

    /// 连上了新的一条连接或断了：没发出去的输入不会再发。
    pub(crate) fn reconnected(&self) {
        self.lock().inputs.clear();
    }

    /// 满一个窗口就写日志。每秒调一次。
    pub(crate) fn tick(&self) {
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
        let (w, span, stuck) = {
            let mut s = self.lock();
            let span = s.started.elapsed().as_millis();
            s.started = Instant::now();
            let stuck = s.in_codec.iter().filter(|f| f.held).count();
            (std::mem::take(&mut s.window), span, stuck)
        };
        let mut out = Vec::new();
        if w.decode.count > 0 {
            out.push(format!(
                "phone_frames v=1 span_ms={span} frames={} shown={} no_picture={} failed={} \
                 assembly_us={} to_decode_us={} queue_us={} decode_us={} handoff_us={} depth={}",
                w.decode.count,
                w.shown,
                w.no_picture,
                w.failed,
                w.assembly.text(),
                w.to_decode.text(),
                w.queue.text(),
                w.decode.text(),
                w.handoff.text(),
                w.depth.text(),
            ));
        }
        if w.codec.count > 0 || w.held.count > 0 || stuck > 0 {
            out.push(format!(
                "phone_codec v=1 span_ms={span} on_time={} codec_us={} held={} held_us={} \
                 stuck={stuck}",
                w.codec.count,
                w.codec.text(),
                w.held.count,
                w.held.text(),
            ));
        }
        if w.touch.count > 0 || w.input_queue.count > 0 {
            out.push(format!(
                "phone_input v=1 span_ms={span} touches={} touch_us={} sent={} queue_us={} total_us={}",
                w.touch.count,
                w.touch.text(),
                w.input_queue.count,
                w.input_queue.text(),
                w.input_total.text(),
            ));
        }
        out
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

fn caps_line(caps: Caps) -> String {
    format!("phone_caps v=1 caps={}", value_list(&caps.names()))
}

fn value_list(names: &[&str]) -> String {
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(",")
    }
}

fn decoder_line(name: &str, kind: &str, attempt: u32, size: (u16, u16)) -> String {
    format!(
        "phone_decoder v=1 name={} kind={} surface=direct attempt={attempt} size={}x{}",
        value(name),
        value(kind),
        size.0,
        size.1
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
        t.decoder_opened("c2.test", "hardware", 0, (1, 1));
        assert!(t.take().is_empty());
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
        t.reconnected();
        t.input_sent(&a);
        let line = t.take().pop().unwrap();
        assert!(line.starts_with("phone_input v=1 "), "{line}");
        assert_eq!(field(&line, "touches"), "1");
        assert_eq!(field(&line, "touch_us"), "5000/5000/5000");
        assert_eq!(field(&line, "sent"), "2");
        let total: u64 = field(&line, "total_us")
            .split('/')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!(total >= 5_000, "{line}");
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
        let decoder = decoder_line("c2.qti.avc.decoder.low_latency", "hardware", 0, (1080, 608));
        assert_eq!(
            decoder,
            "phone_decoder v=1 name=c2.qti.avc.decoder.low_latency kind=hardware surface=direct attempt=0 size=1080x608"
        );
        let caps = caps_line(Caps::H264.with(Caps::FEC_RS));
        assert_eq!(caps, "phone_caps v=1 caps=H264,FEC_RS");
        // 上传前的脱敏不能把这些行改坏
        let mut redactor = peerdesk_net::redact::Redactor::new();
        for text in [line, decoder, caps] {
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
