//! 采集线程、最新帧槽位和变化计数。与系统无关，各系统只需实现 [`Grabber`]。
//!
//! * 采集在自己的线程上进行，等画面变化（系统告诉我们变了才读），读到的画面放进**一个**槽位：
//!   不排队，新的直接替换旧的。会话循环随时来取，拿到的总是最新的一帧，取的动作只是交换一个指针；
//! * 槽位每换一次内容，变化计数加一。系统报告了变化、读出来的内容却和上一帧一模一样（例如窗口用同样的内容重画）
//!   时不算变化：计数只在内容真的变了时增加；
//! * 按系统能力控制读取间隔。ScreenCaptureKit 已按设置的帧率回调，收到完整画面立即交给会话；
//! * 画面缓冲区循环使用：会话换下来的旧画面还给采集线程，下一次读取直接写进去，不用每帧重新分配；
//! * 出错时（例如 Windows 切换到安全桌面、分辨率改变）关掉重新打开，间隔逐渐拉长。
//!   第一帧之前出错则直接报告给打开者，不重试；
//! * 能在显卡上缩放、转颜色的系统（macOS 的 ScreenCaptureKit）按会话要的编码尺寸直接交 NV12 显卡画面
//!   （[`Frame::Gpu`]），CPU 不碰像素；内容比较不了，系统交来新画面就算变了（它只在画面变了时交）。

mod operation;
mod response;
#[cfg(target_os = "macos")]
pub(crate) use operation::Activity;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod sck;

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use peerdesk_core::frame::Frame;
use peerdesk_core::screen::Screen;
use peerdesk_net::host::ScreenSource;

use crate::{CaptureOptions, FineTimer, PlatformError};

/// 等待第一帧画面的时间上限。macOS 要容得下先试 ScreenCaptureKit、不行再换 CGDisplayStream
/// （见 `mac_capture.rs`），每一步有自己更短的上限：这里先到的话，真正的原因就被盖掉了。
pub const FIRST_FRAME_TIMEOUT: Duration = if cfg!(target_os = "macos") {
    Duration::from_secs(18)
} else {
    Duration::from_secs(5)
};
/// 采集线程每次最多等这么久的画面变化，然后检查是否该退出。
const POLL: Duration = Duration::from_millis(100);
/// 出错后重新打开的最短、最长间隔。
const RETRY_MIN: Duration = Duration::from_millis(100);
const RETRY_MAX: Duration = Duration::from_secs(2);

/// 等画面变化时，每隔这么久问系统一次（问的那一下不等）。
///
/// 为什么不让系统自己等：Windows 桌面复制的 `AcquireNextFrame` 在等的整段时间里都拿着显卡设备的锁，而且这把锁不公平
/// （Sunshine `src/platform/windows/display_base.cpp` 的注释：“held the entire time that AcquireNextFrame() is running…
/// we can monopolize it while the encoding thread is starved”）。画面静止时采集线程几乎一直在等，编码线程读回显卡画面
/// 的每一步都要排在它后面：2026-11-27 两台 Intel 核显的日志里，读回一帧 200–390 ms（画面一直在变时只要 20–50 ms），
/// 软件编码因此只有每秒 4–5 帧（`docs/research/P-fps-bitrate.md` W2）。
/// 做法和 WebRTC 的桌面采集一样（`AcquireNextFrame` 超时给 0），等待放在锁外面；Sunshine 在帧间隔里也是不带超时地问。
/// 平时每 2 ms 询问一次。输入后的短窗口最多增加 8 次无阻塞查询，不提高抓图帧率。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const ASK_EVERY: Duration = Duration::from_millis(2);

/// 会话线程只发提示。采集线程沿用锁外等待，限帧、重开和尺寸控制各走原路径。
/// 以注入时刻为准，避免在重开或半帧冷却结束后兑现陈旧的提示。
#[cfg(any(windows, test))]
#[derive(Debug)]
pub(crate) struct InputQueries {
    origin: Instant,
    until_us: std::sync::atomic::AtomicU64,
}

#[cfg(any(windows, test))]
impl Default for InputQueries {
    fn default() -> Self {
        Self {
            origin: Instant::now(),
            until_us: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

#[cfg(any(windows, test))]
impl InputQueries {
    const WINDOW_US: u64 = 16_000;

    fn elapsed(&self, now: Instant) -> u64 {
        u64::try_from(now.duration_since(self.origin).as_micros()).unwrap_or(u64::MAX)
    }

    // 只有会话线程写。连发按键不能续期，最少留一个等长的普通查询窗口。
    fn input(&self, now: Instant) {
        use std::sync::atomic::Ordering::Relaxed;
        let at = self.elapsed(now);
        let until = self.until_us.load(Relaxed);
        if until == 0 || at >= until.saturating_add(Self::WINDOW_US) {
            self.until_us
                .store(at.saturating_add(Self::WINDOW_US), Relaxed);
        }
    }

    pub(crate) fn gap(&self, now: Instant) -> Duration {
        if self.elapsed(now) < self.until_us.load(std::sync::atomic::Ordering::Relaxed) {
            ASK_EVERY / 2
        } else {
            ASK_EVERY
        }
    }
}

/// 不让系统拿着锁等：反复“问一次（不等）→ 没有就睡 `every`”，直到问到了或过了 `timeout`。
/// `ask` 返回 `Some` 表示有结果（新画面，或者出错），`None` 表示现在还没有。至少问一次。
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn ask_until<T>(
    timeout: Duration,
    every: impl Fn() -> Duration,
    mut ask: impl FnMut() -> Option<T>,
) -> Option<T> {
    let started = Instant::now();
    loop {
        if let Some(got) = ask() {
            return Some(got);
        }
        let left = timeout.saturating_sub(started.elapsed());
        if left.is_zero() {
            return None;
        }
        // 只在 DXGI 两次无阻塞查询之间等待。输入可提前唤醒，未变化时重新读取间隔。
        std::thread::park_timeout(every().min(left));
    }
}

/// 仅用于诊断，随同一画面一起替换，不进入网络协议。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Presentation {
    composed: Option<Instant>,
    acquired: Instant,
}

#[cfg(any(windows, target_os = "macos", test))]
impl Presentation {
    /// SCK 未提供可用的系统显示时间时，只保留回调到达时刻。
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn callback(acquired: Instant) -> Self {
        Self {
            composed: None,
            acquired,
        }
    }

    /// QPC 或 Mach 只计算时长，不把其绝对值当作 Instant。两次单调钟读数夹住采样的时刻。
    /// 调度抢占使区间过宽时不记录。用较早端估计，避免将输入前的旧桌面算作响应。
    pub(crate) fn sample(acquired: Instant, sampled: Instant, age: Duration) -> Option<Self> {
        if sampled.checked_duration_since(acquired)? > Duration::from_micros(100) {
            return None;
        }
        Some(Self {
            composed: Some(acquired.checked_sub(age)?),
            acquired,
        })
    }
}

/// 各系统的画面读取器。只在采集线程上创建和使用，不需要 `Send`。
pub(crate) trait Grabber {
    /// 等待画面变化，最多 `timeout`。返回 `true` 表示画面（可能）变了，接着会调用 [`Grabber::grab`]。
    /// 第一次调用时应当返回 `true`，让第一帧尽快到手。
    fn wait(&mut self, timeout: Duration) -> Result<bool, PlatformError>;

    /// 读出当前画面。`spare` 是可以复用的旧缓冲区（尺寸可能不对；交显卡画面的系统用不上）。
    fn grab(&mut self, spare: Option<Screen>) -> Result<Frame, PlatformError>;

    /// 改采集尺寸（会话要的编码尺寸，偶数）。能在显卡上缩放的系统照做，之后交的画面就是这个尺寸；
    /// 其他系统忽略（交原尺寸的 CPU 画面，由编码器缩放）。
    fn set_target(&mut self, _size: (u16, u16)) -> Result<(), PlatformError> {
        Ok(())
    }

    /// 升分辨率时桌面仍静止。用保存的原始桌面准备一次 grab，不能放大旧的小图。
    fn refresh_static(&mut self) -> Result<bool, PlatformError> {
        Ok(false)
    }

    /// 原始画面尺寸（像素，例如 Retina 屏 2880×1800）；不知道时为 `None`。
    fn native_size(&self) -> Option<(u16, u16)> {
        None
    }

    /// 取走上次以来系统那一层的计数（见 [`SysCounts`]）；系统不告诉我们这些时为 `None`。
    fn take_counts(&mut self) -> Option<SysCounts> {
        None
    }

    /// 取走同一次成功读取的系统合成时间。无系统时戳、静态重采均不报告。
    fn take_presentation(&mut self) -> Option<Presentation> {
        None
    }

    /// 在采集线程上登记一次。仅改尺寸或关停时调用，打断没有新画面时的系统等待。
    fn control_wake(&self) -> Option<Wake> {
        None
    }

    #[cfg(windows)]
    fn set_input_queries(&mut self, _queries: Arc<InputQueries>) {}

    fn pacing(&self) -> Pacing {
        Pacing::Poll
    }
}

pub(crate) enum Pacing {
    Poll,
    #[cfg(any(windows, test))]
    Display,
    #[cfg(any(target_os = "macos", test))]
    Callback,
}

impl Pacing {
    fn read_gap(self, interval: Duration) -> Duration {
        match self {
            // X11 要自己读整屏。
            Self::Poll => interval,
            // DXGI 每次刷新最多一帧，仍限制突发读取。整间隔会导致多等 15–16 ms。
            #[cfg(any(windows, test))]
            Self::Display => interval / 2,
            // ScreenCaptureKit 已用 minimumFrameInterval 限帧，没回调时 wait 会阻塞。
            #[cfg(any(target_os = "macos", test))]
            Self::Callback => Duration::ZERO,
        }
    }
}

/// 系统那一层的计数，用来分清画面来得慢是因为程序没重画（系统没合成新画面），
/// 还是系统合成了、我们拿晚了或者漏拿了。Windows 用桌面合成时间，Mac 只计回调到采集线程的等待。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SysCounts {
    /// 问了系统几次有没有新画面。
    pub asks: u64,
    /// 系统交来几次（包括只动了鼠标的）。
    pub hits: u64,
    /// 其中只动了鼠标、画面没变的次数。
    pub pointer_only: u64,
    /// 系统一共合成了几帧（两次交来之间合成的都算）。比交来的次数多，说明我们问得不够勤、漏了中间的帧。
    pub composed: u64,
    /// 系统合成好到我们拿到，最长隔了多久。
    pub max_late: Duration,
    /// 两次问之间最长隔了多久。超过帧间隔很多，说明采集线程在别处耽搁了。
    pub max_gap: Duration,
    full_pixels: u64,
    copied_pixels: u64,
    move_pixels: u64,
    partial: u64,
    nv12_outputs: u64,
    nv12_reused: u64,
    sck_frames: u32,
    sck_wait: Duration,
}

impl SysCounts {
    #[cfg(any(windows, test))]
    pub(crate) fn copied(&mut self, all: u64, copied: u64, moved: u64) {
        self.full_pixels = self.full_pixels.saturating_add(all);
        self.copied_pixels = self.copied_pixels.saturating_add(copied);
        self.move_pixels = self.move_pixels.saturating_add(moved);
        self.partial = self.partial.saturating_add(u64::from(copied < all));
    }

    #[cfg(any(windows, test))]
    pub(crate) fn converted(&mut self, reused: bool) {
        self.nv12_outputs = self.nv12_outputs.saturating_add(1);
        self.nv12_reused = self.nv12_reused.saturating_add(u64::from(reused));
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn callback(&mut self, waited: Duration) {
        self.sck_frames = self.sck_frames.saturating_add(1);
        self.sck_wait = self.sck_wait.saturating_add(waited);
        self.max_late = self.max_late.max(waited);
    }

    fn merge(&mut self, o: Self) {
        self.sck_frames = self.sck_frames.saturating_add(o.sck_frames);
        self.sck_wait = self.sck_wait.saturating_add(o.sck_wait);
        self.nv12_outputs = self.nv12_outputs.saturating_add(o.nv12_outputs);
        self.nv12_reused = self.nv12_reused.saturating_add(o.nv12_reused);
        self.full_pixels = self.full_pixels.saturating_add(o.full_pixels);
        self.copied_pixels = self.copied_pixels.saturating_add(o.copied_pixels);
        self.move_pixels = self.move_pixels.saturating_add(o.move_pixels);
        self.partial = self.partial.saturating_add(o.partial);
        self.asks = self.asks.saturating_add(o.asks);
        self.hits = self.hits.saturating_add(o.hits);
        self.pointer_only = self.pointer_only.saturating_add(o.pointer_only);
        self.composed = self.composed.saturating_add(o.composed);
        self.max_late = self.max_late.max(o.max_late);
        self.max_gap = self.max_gap.max(o.max_gap);
    }

    /// 写进采集那一行诊断日志的部分。
    fn describe(&self) -> String {
        if self.sck_frames > 0 {
            return format!(
                "；sck_frames={} sck_wait_avg_ms={:.2} sck_wait_max_ms={:.2}",
                self.sck_frames,
                (self.sck_wait / self.sck_frames).as_secs_f64() * 1000.0,
                self.max_late.as_secs_f64() * 1000.0,
            );
        }
        let mut line = format!(
            "；系统 问 {} 次、交来 {} 次（只动鼠标 {} 次）、合成 {} 帧，合成到拿到最长 {:.1} ms，两次问最长隔 {:.1} ms",
            self.asks,
            self.hits,
            self.pointer_only,
            self.composed,
            self.max_late.as_secs_f64() * 1000.0,
            self.max_gap.as_secs_f64() * 1000.0,
        );
        if self.full_pixels != 0 {
            use std::fmt::Write;
            let _ = write!(
                line,
                " dxgi_partial={} copied_pixels={}/{} move_pixels={}",
                self.partial, self.copied_pixels, self.full_pixels, self.move_pixels
            );
        }
        if self.nv12_outputs != 0 {
            use std::fmt::Write;
            let _ = write!(
                line,
                " nv12_reused={}/{}",
                self.nv12_reused, self.nv12_outputs
            );
        }
        line
    }
}

/// 在采集线程上打开读取器；出错重开时会再次调用。
pub(crate) type Opener = Box<dyn FnMut() -> Result<Box<dyn Grabber>, PlatformError> + Send>;

/// 采集的统计数据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureStats {
    /// 放进槽位的帧数，包含每次重开后拿到的第一帧（等于当前的变化计数）。
    pub frames: u64,
    /// 读取次数（包括读出来和上一帧一样的）。
    pub grabs: u64,
    /// 最近一次读取花的时间（从系统读出画面并转换格式，不含等待变化的时间）。
    pub last_grab: Duration,
    /// 所有读取花的时间之和。
    pub total_grab: Duration,
    /// 出错后重新打开的次数。
    pub reopens: u64,
    /// 最近一次错误。
    pub last_error: Option<PlatformError>,
}

impl CaptureStats {
    /// 平均每次读取花的时间。
    #[must_use]
    pub fn mean_grab(&self) -> Duration {
        u32::try_from(self.grabs)
            .ok()
            .filter(|n| *n > 0)
            .map_or(Duration::ZERO, |n| self.total_grab / n)
    }
}

#[derive(Debug, Default)]
struct State {
    /// 最新的一帧。
    latest: Option<Frame>,
    /// 和最新画面一起替换，跳帧时不得把前一帧的耗时算到新帧上。
    read: Option<response::Read>,
    /// 最近一次发布首帧时的变化计数，同帧一起在锁内切换。
    generation: u64,
    /// 变化计数：`latest` 每换一次加一，第一帧是 1。
    seq: u64,
    /// 会话换下来的旧画面，采集线程拿去复用。
    returned: Option<Frame>,
    /// 会话要的采集尺寸（编码尺寸）。
    target: Option<(u16, u16)>,
    /// 原始画面尺寸。
    native: Option<(u16, u16)>,
    /// 要求采集线程退出。
    stop: bool,
    /// 第一帧之前出的错：打开失败。
    failed: Option<PlatformError>,
    stats: CaptureStats,
    /// 上次写诊断日志以来最慢的一次读取。
    window_max: Duration,
    /// 上次写诊断日志以来系统那一层的计数（系统不告诉我们时为 `None`）。
    sys: Option<SysCounts>,
    /// 有新画面时通知会话（见 [`ScreenSource::on_new_frame`]）。
    notify_session: Option<Wake>,
    control_wake: Option<Wake>,
}

/// 采集线程与会话之间的唤醒通知，均在状态锁之外调用。
#[derive(Clone)]
pub(crate) struct Wake(pub(crate) Arc<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for Wake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Wake")
    }
}

#[derive(Debug, Default)]
struct Shared {
    #[cfg(windows)]
    queries: Option<Arc<InputQueries>>,
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn notify_control(&self, wake: Option<Wake>) {
        self.wake.notify_all();
        if let Some(Wake(wake)) = wake {
            wake();
        }
    }

    fn stopping(&self) -> bool {
        self.lock().stop
    }

    /// 睡 `d`，要求退出时提前醒来。
    fn sleep(&self, d: Duration) {
        let guard = self.lock();
        let _ = self
            .wake
            .wait_timeout_while(guard, d, |s| !s.stop)
            .unwrap_or_else(PoisonError::into_inner);
    }

    /// 记录一个错误。返回是否应当继续（第一帧之前出错时不继续，交给打开者）。
    fn on_error(&self, e: PlatformError) -> bool {
        let mut st = self.lock();
        if st.seq == 0 {
            st.failed = Some(e);
            drop(st);
            self.wake.notify_all();
            return false;
        }
        st.stats.reopens = st.stats.reopens.saturating_add(1);
        st.stats.last_error = Some(e);
        true
    }

    /// 同一读取器内去重。读取器重开后即使桌面没变，第一帧也要唤醒会话。
    fn publish(
        &self,
        frame: Frame,
        waiting: Instant,
        ready: Instant,
        presentation: Option<Presentation>,
        resumed: bool,
    ) -> Option<Screen> {
        let took = ready.elapsed();
        let previous = {
            let mut st = self.lock();
            st.stats.grabs = st.stats.grabs.saturating_add(1);
            st.stats.last_grab = took;
            st.stats.total_grab = st.stats.total_grab.saturating_add(took);
            st.window_max = st.window_max.max(took);
            if resumed {
                None
            } else {
                st.latest.clone()
            }
        };
        // 比较在锁外进行：只有采集线程会改 `latest`，会话取画面不会被整屏比较挡住。
        // 显卡画面比较不了：系统交来就算变了。
        if previous.as_ref().is_some_and(|p| p.same_content(&frame)) {
            return reusable(frame);
        }
        drop(previous);
        let (old, returned, wake) = {
            let mut st = self.lock();
            let old = st.latest.replace(frame);
            st.read = Some(response::Read {
                waiting,
                ready,
                published: Instant::now(),
                presentation,
            });
            st.seq = st.seq.saturating_add(1);
            st.stats.frames = st.seq;
            if resumed {
                st.generation = st.seq;
            }
            (old, st.returned.take(), st.notify_session.clone())
        };
        self.wake.notify_all();
        // 在锁外通知会话：它会马上来取（取的时候要拿这把锁）
        if let Some(Wake(wake)) = wake {
            wake();
        }
        // 会话还拿着的画面不能复用；会话还回来的、或者会话根本没取过的旧画面可以。
        [returned, old].into_iter().flatten().find_map(reusable)
    }
}

/// 没人再用的 CPU 画面可以复用它的缓冲区；显卡画面由系统回收。
fn reusable(frame: Frame) -> Option<Screen> {
    match frame {
        Frame::Rgb(a) => Arc::try_unwrap(a).ok(),
        Frame::Gpu(_) => None,
    }
}

/// 第 `failures` 次连续出错后，等多久再重新打开。
fn retry_delay(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(5);
    RETRY_MIN.saturating_mul(1 << shift).min(RETRY_MAX)
}

/// 升档时优先取新桌面。系统只在重画时才出帧，静止时改用缓存的原图。
/// 只在目标尺寸改变时调用一次，普通轮询和 CPU 采集不额外出帧。
fn wait_for_frame(
    g: &mut dyn Grabber,
    shared: &Shared,
    target: Option<(u16, u16)>,
) -> Result<bool, PlatformError> {
    if let Some(size) = target {
        g.set_target(size)?;
        let upgrade = matches!(shared.lock().latest.as_ref(), Some(Frame::Gpu(f))
            if size.0 > f.size().0 || size.1 > f.size().1);
        if upgrade {
            return if g.wait(Duration::ZERO)? {
                Ok(true)
            } else {
                g.refresh_static()
            };
        }
    }
    g.wait(POLL)
}

/// 采集线程的主循环。
fn run(shared: &Shared, mut opener: Opener, interval: Duration) {
    let mut grabber: Option<Box<dyn Grabber>> = None;
    let mut spare: Option<Screen> = None;
    let mut next = Instant::now();
    let mut failures = 0u32;
    // 已经交给这个读取器的采集尺寸（重新打开后要再交一次）
    let mut applied: Option<(u16, u16)> = None;
    while !shared.stopping() {
        let g = match &mut grabber {
            Some(g) => g,
            None => match opener() {
                Ok(g) => {
                    applied = None;
                    #[cfg(windows)]
                    let g = {
                        let mut g = g;
                        if let Some(queries) = &shared.queries {
                            g.set_input_queries(queries.clone());
                        }
                        g
                    };
                    let wake = g.control_wake();
                    let mut st = shared.lock();
                    st.native = g.native_size();
                    st.control_wake = wake;
                    grabber.insert(g)
                }
                Err(e) => {
                    if !shared.on_error(e) {
                        return;
                    }
                    failures = failures.saturating_add(1);
                    shared.sleep(retry_delay(failures));
                    continue;
                }
            },
        };
        let now = Instant::now();
        if now < next {
            shared.sleep(next - now);
            continue;
        }
        // 会话要的采集尺寸变了：先交给系统（失败按读取出错处理：重新打开、之后再交）
        let wanted = shared.lock().target;
        let retarget = wanted.filter(|_| wanted != applied);
        applied = wanted;
        let result = wait_for_frame(g.as_mut(), shared, retarget).and_then(|changed| {
            if !changed {
                return Ok(None);
            }
            let started = Instant::now();
            g.grab(spare.take()).map(|s| Some((s, started)))
        });
        if let Some(c) = g.take_counts() {
            shared.lock().sys.get_or_insert_default().merge(c);
        }
        match result {
            Ok(Some((frame, started))) => {
                next = started + g.pacing().read_gap(interval);
                spare = shared.publish(frame, now, started, g.take_presentation(), failures != 0);
                failures = 0;
            }
            Ok(None) => {}
            Err(e) => {
                shared.lock().control_wake = None;
                grabber = None;
                if !shared.on_error(e) {
                    return;
                }
                failures = failures.saturating_add(1);
                shared.sleep(retry_delay(failures));
            }
        }
    }
}

/// 一个正在采集的显示器。实现 [`ScreenSource`]：`capture()` 取最新的一帧，从不阻塞。
///
/// 丢弃时停止采集线程（最多等一个轮询周期）。
#[derive(Debug)]
pub struct ScreenCapture {
    shared: Arc<Shared>,
    current: Option<Frame>,
    current_seq: u64,
    current_generation: u64,
    thread: Option<JoinHandle<()>>,
    /// 上次写诊断日志时的统计（算这一秒的增量）。
    reported: CaptureStats,
    response: response::Response,
    operations: operation::Operations,
    /// 整个会话期间系统定时器精度 1 ms（见 [`crate::timer`]）：跟着这个对象，不跟着里面会重开的读取器。
    /// 放在最后：采集线程停了才放开。
    _timer: FineTimer,
}

impl ScreenCapture {
    /// 开始采集，等到第一帧画面到手才返回（最多 [`FIRST_FRAME_TIMEOUT`]）。
    pub fn open(opts: CaptureOptions) -> Result<Self, PlatformError> {
        Self::open_session(opts, None)
    }

    pub(crate) fn open_session(
        opts: CaptureOptions,
        low_latency: Option<bool>,
    ) -> Result<Self, PlatformError> {
        opts.validate()?;
        #[cfg(target_os = "macos")]
        let activity = Arc::new(Activity::default());
        #[cfg(target_os = "macos")]
        let opener: Opener = {
            let activity = Arc::clone(&activity);
            // 只在建立会话时选一次。采集线程重试、切换尺寸时不重新读取其他连接的选项。
            let settings = low_latency.map_or_else(sck::Settings::from_env, sck::Settings::session);
            Box::new(move || crate::sys::open_grabber(&opts, settings, Arc::clone(&activity)))
        };
        #[cfg(not(target_os = "macos"))]
        let opener: Opener = {
            let _ = low_latency;
            Box::new(move || crate::sys::open_grabber(&opts))
        };
        let capture = Self::start_with_timer(
            opts.max_fps,
            opener,
            FIRST_FRAME_TIMEOUT,
            FineTimer::hold(),
            low_latency.unwrap_or_else(peerdesk_net::host::foreground_enabled),
        )?;
        #[cfg(target_os = "macos")]
        let capture = {
            let mut capture = capture;
            capture.operations.activity = Some(activity);
            capture
        };
        Ok(capture)
    }

    /// 不调定时器精度的 [`Self::start_with_timer`]（测试用假读取器，不碰系统设置）。
    #[cfg(test)]
    pub(crate) fn start(
        max_fps: u32,
        opener: Opener,
        first_frame: Duration,
    ) -> Result<Self, PlatformError> {
        Self::start_with_timer(max_fps, opener, first_frame, FineTimer::none(), false)
    }

    /// `timer` 从这里起一直持有到这个对象被丢弃；第一帧没拿到（返回错误）时马上放开。
    pub(crate) fn start_with_timer(
        max_fps: u32,
        opener: Opener,
        first_frame: Duration,
        timer: FineTimer,
        foreground: bool,
    ) -> Result<Self, PlatformError> {
        let interval = Duration::from_secs(1) / max_fps.max(1);
        #[cfg(not(windows))]
        let _ = foreground;
        let shared = Arc::new(Shared {
            #[cfg(windows)]
            queries: foreground.then(Arc::default),
            ..Shared::default()
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("peerdesk-capture".into())
            .spawn(move || run(&worker, opener, interval))
            .map_err(|e| PlatformError::Os(format!("启动采集线程失败：{e}")))?;
        let mut me = Self {
            shared,
            current: None,
            current_seq: 0,
            current_generation: 0,
            thread: Some(thread),
            reported: CaptureStats::default(),
            response: response::Response::default(),
            operations: operation::Operations::default(),
            _timer: timer,
        };
        let failed = {
            let guard = me.shared.lock();
            let (mut st, _) = me
                .shared
                .wake
                .wait_timeout_while(guard, first_frame, |s| s.seq == 0 && s.failed.is_none())
                .unwrap_or_else(PoisonError::into_inner);
            me.current = st.latest.clone();
            me.current_seq = st.seq;
            me.current_generation = st.generation;
            st.failed.take()
        };
        // 出错或超时时 `me` 在这里被丢弃，采集线程随之停止。
        match (failed, me.current.is_some()) {
            (Some(e), _) => Err(e),
            (None, true) => Ok(me),
            (None, false) => Err(PlatformError::Timeout(format!(
                "{} 秒内没有采集到第一帧画面",
                first_frame.as_secs_f32()
            ))),
        }
    }

    /// 统计数据。
    #[must_use]
    pub fn stats(&self) -> CaptureStats {
        self.shared.lock().stats.clone()
    }

    /// 换上最新的一帧（有新的话）。
    fn refresh(&mut self) {
        let mut st = self.shared.lock();
        let fresh = st.latest.clone().filter(|_| st.seq != self.current_seq);
        if let Some(latest) = fresh {
            let old = self.current.replace(latest);
            if let Some(read) = st.read {
                let at = Instant::now();
                let reopened = st.generation != self.current_generation;
                self.response.pickup(read, at, reopened);
                self.operations.pickup(read, at, reopened);
            }
            self.current_seq = st.seq;
            self.current_generation = st.generation;
            if st.returned.is_none() && matches!(old, Some(Frame::Rgb(_))) {
                st.returned = old;
            } else {
                // GPU 不能当作 CPU 缓冲复用。静止时也要及时归还系统表面，且不持有状态锁。
                drop(st);
                drop(old);
            }
        }
    }

    /// 最新的一帧读成 RGB 画面。显卡画面会读回内存、在 CPU 上转颜色：只给截图检查、体检和测试用，
    /// 会话用 [`ScreenSource::frame`]。
    pub fn snapshot(&mut self) -> Option<Screen> {
        self.refresh();
        self.current.as_ref().and_then(|f| f.to_screen().ok())
    }
}

impl ScreenSource for ScreenCapture {
    fn on_operation(&mut self, seq: u32) {
        self.operations.input(seq, Instant::now());
    }

    fn on_interaction(&self) {
        let now = Instant::now();
        self.response.input(now);
        #[cfg(windows)]
        if let Some(worker) = &self.thread {
            if let Some(queries) = &self.shared.queries {
                queries.input(now);
            }
            worker.thread().unpark();
        }
    }

    fn capture_generation(&self) -> u64 {
        self.current_generation
    }

    fn frame(&mut self) -> Option<Frame> {
        self.refresh();
        self.current.clone()
    }

    fn change_seq(&self) -> Option<u64> {
        Some(self.current_seq)
    }

    fn native_size(&self) -> Option<(u16, u16)> {
        self.shared.lock().native
    }

    fn set_target_size(&mut self, size: (u16, u16)) {
        let wake = {
            let mut st = self.shared.lock();
            if st.target == Some(size) {
                return;
            }
            st.target = Some(size);
            st.control_wake.clone()
        };
        self.shared.notify_control(wake);
    }

    fn on_new_frame(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.shared.lock().notify_session = Some(Wake(wake));
    }

    fn stats_line(&mut self) -> Option<String> {
        let (now, max, sys) = {
            let mut st = self.shared.lock();
            (
                st.stats.clone(),
                std::mem::take(&mut st.window_max),
                st.sys.take(),
            )
        };
        let grabs = now.grabs.saturating_sub(self.reported.grabs);
        let spent = now.total_grab.saturating_sub(self.reported.total_grab);
        let avg = spent
            .checked_div(u32::try_from(grabs).unwrap_or(u32::MAX))
            .unwrap_or_default();
        let mut line = format!(
            "采集 新画面 {} 帧，读取 {} 次，读取耗时 {:.1}/{:.1} ms；{}；出错重开 {} 次{}{}",
            now.frames.saturating_sub(self.reported.frames),
            grabs,
            avg.as_secs_f64() * 1000.0,
            max.as_secs_f64() * 1000.0,
            self.current
                .as_ref()
                .map(|f| {
                    let (w, h) = f.size();
                    let kind = match f {
                        Frame::Gpu(_) => "系统在显卡上缩放、转好的 NV12，CPU 不碰像素",
                        Frame::Rgb(_) => "从系统读出并在 CPU 上转成 RGB",
                    };
                    format!("画面 {w}×{h}（{kind}）")
                })
                .unwrap_or_default(),
            now.reopens.saturating_sub(self.reported.reopens),
            now.last_error
                .as_ref()
                .filter(|_| now.reopens != self.reported.reopens)
                .map_or_else(String::new, |e| format!("（{e}）")),
            sys.map_or_else(String::new, |c| c.describe()),
        );
        line.push_str(&self.response.take_line());
        self.operations.append(&mut line, Instant::now());
        self.reported = now;
        Some(line)
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        let wake = {
            let mut st = self.shared.lock();
            st.stop = true;
            st.control_wake.take()
        };
        self.shared.notify_control(wake);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::frame::{Nv12, TestGpuFrame};
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// 脚本里的一步。
    #[derive(Debug, Clone)]
    enum Step {
        /// 画面变成这个颜色。
        Color(u32),
        /// 没有变化。
        Idle,
        /// 等待时出错。
        WaitFails,
        /// 读取时出错。
        GrabFails,
    }

    #[derive(Debug, Default)]
    struct Script {
        steps: Mutex<VecDeque<Step>>,
        color: Mutex<u32>,
        reused: AtomicU32,
        control: AtomicU32,
        opened: AtomicU32,
        /// 交显卡画面（按要的尺寸），不交 CPU 画面。
        gpu: bool,
        /// 要过的采集尺寸。
        targets: Mutex<Vec<(u16, u16)>>,
        /// 改尺寸失败一次。
        target_fails: std::sync::atomic::AtomicBool,
        /// 每次等待后交一份系统那一层的计数（像 Windows 的桌面复制）。
        sys: bool,
    }

    struct Fake(Arc<Script>);

    impl Grabber for Fake {
        fn control_wake(&self) -> Option<Wake> {
            let s = Arc::clone(&self.0);
            Some(Wake(Arc::new(move || {
                s.control.fetch_add(1, Ordering::Relaxed);
            })))
        }

        fn wait(&mut self, timeout: Duration) -> Result<bool, PlatformError> {
            let step = self.0.steps.lock().unwrap().pop_front();
            match step {
                Some(Step::Color(c)) => {
                    *self.0.color.lock().unwrap() = c;
                    Ok(true)
                }
                Some(Step::GrabFails) => {
                    *self.0.color.lock().unwrap() = u32::MAX;
                    Ok(true)
                }
                Some(Step::WaitFails) => Err(PlatformError::Lost("测试".into())),
                Some(Step::Idle) => Ok(false),
                None => {
                    std::thread::sleep(timeout.min(Duration::from_millis(5)));
                    Ok(false)
                }
            }
        }

        fn grab(&mut self, spare: Option<Screen>) -> Result<Frame, PlatformError> {
            let color = *self.0.color.lock().unwrap();
            if color == u32::MAX {
                return Err(PlatformError::Os("读取失败".into()));
            }
            if spare.is_some() {
                self.0.reused.fetch_add(1, Ordering::Relaxed);
            }
            if self.0.gpu {
                let (w, h) = self
                    .0
                    .targets
                    .lock()
                    .unwrap()
                    .last()
                    .copied()
                    .unwrap_or((8, 4));
                let (wu, hu) = (usize::from(w), usize::from(h));
                let mut data = vec![u8::try_from(color % 200 + 16).unwrap(); wu * hu];
                data.extend(std::iter::repeat_n(128u8, wu * hu / 2));
                let nv12 = Nv12::new(w, h, data).unwrap();
                return Ok(Frame::Gpu(Arc::new(TestGpuFrame::new(nv12))));
            }
            Ok(Frame::rgb(Screen::new(4, 2, color)))
        }

        fn set_target(&mut self, size: (u16, u16)) -> Result<(), PlatformError> {
            if self.0.target_fails.swap(false, Ordering::Relaxed) {
                return Err(PlatformError::Os("改尺寸失败".into()));
            }
            self.0.targets.lock().unwrap().push(size);
            Ok(())
        }

        fn refresh_static(&mut self) -> Result<bool, PlatformError> {
            Ok(self.0.gpu)
        }

        fn native_size(&self) -> Option<(u16, u16)> {
            Some((16, 8))
        }

        fn take_counts(&mut self) -> Option<SysCounts> {
            self.0.sys.then_some(SysCounts {
                asks: 3,
                hits: 1,
                pointer_only: 1,
                composed: 2,
                max_late: Duration::from_millis(3),
                max_gap: Duration::from_millis(4),
                ..SysCounts::default()
            })
        }
    }

    fn fake(s: &Arc<Script>) -> Box<dyn Grabber> {
        Box::new(Fake(Arc::clone(s)))
    }

    fn script(steps: &[Step]) -> Arc<Script> {
        let s = Arc::new(Script::default());
        s.steps.lock().unwrap().extend(steps.iter().cloned());
        s
    }

    fn opener(s: &Arc<Script>) -> Opener {
        let s = Arc::clone(s);
        Box::new(move || {
            s.opened.fetch_add(1, Ordering::Relaxed);
            Ok(fake(&s))
        })
    }

    fn push(s: &Script, steps: &[Step]) {
        s.steps.lock().unwrap().extend(steps.iter().cloned());
    }

    /// 等脚本走完，再多等一会儿让最后一步处理完。
    fn drain(s: &Script) {
        let started = Instant::now();
        while !s.steps.lock().unwrap().is_empty() {
            assert!(started.elapsed() < Duration::from_secs(5), "脚本没有走完");
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(30));
    }

    fn color(cap: &mut ScreenCapture) -> u32 {
        cap.snapshot().unwrap().pixels()[0]
    }

    #[test]
    fn interaction_timing_follows_the_picture_the_session_actually_picks_up() {
        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        cap.on_interaction();
        cap.on_operation(17);
        push(&s, &[Step::Color(1)]);
        drain(&s);
        assert_eq!(color(&mut cap), 1);
        assert!(!cap.stats_line().unwrap().contains("输入后采集"));
        push(&s, &[Step::Color(2), Step::Color(3)]);
        drain(&s);
        assert_eq!(color(&mut cap), 3);
        let stats = cap.stats_line().unwrap();
        assert!(stats.contains("合计us=1/"));
        assert!(stats.contains("capture_input_us=17/"));
        assert!(!cap.stats_line().unwrap().contains("输入后采集"));
    }

    #[test]
    fn counts_only_real_changes() {
        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        assert_eq!(color(&mut cap), 1);
        assert_eq!(cap.change_seq(), Some(1));
        // 什么都没发生、系统报告变化但内容一样：计数不变
        push(&s, &[Step::Idle, Step::Color(1), Step::Idle]);
        drain(&s);
        assert_eq!(color(&mut cap), 1);
        assert_eq!(cap.change_seq(), Some(1));
        // 真的变了
        push(&s, &[Step::Color(2)]);
        drain(&s);
        assert_eq!(color(&mut cap), 2);
        assert_eq!(cap.change_seq(), Some(2));
        // 连着变了几次：只拿到最新的一帧，计数跟着加
        push(&s, &[Step::Color(3), Step::Color(4), Step::Color(5)]);
        drain(&s);
        assert_eq!(color(&mut cap), 5);
        assert_eq!(cap.change_seq(), Some(5));
        // 计数只在取画面时更新：两次取之间的 change_seq 与拿到的画面对应
        push(&s, &[Step::Color(6)]);
        drain(&s);
        assert_eq!(cap.change_seq(), Some(5));
        assert_eq!(color(&mut cap), 6);
        let stats = cap.stats();
        assert_eq!(stats.frames, 6);
        assert_eq!(stats.grabs, 7);
        assert!(stats.mean_grab() <= stats.total_grab);
        assert_eq!(stats.reopens, 0);
        // 诊断日志：这一秒的增量，取完从零算
        let line = cap.stats_line().unwrap();
        assert!(
            line.contains("新画面 6 帧，读取 7 次") && line.contains("出错重开 0 次"),
            "{line}"
        );
        let line = cap.stats_line().unwrap();
        assert!(line.contains("新画面 0 帧，读取 0 次"), "{line}");
        assert!(!line.contains("；系统 问"), "{line}");
        // 旧缓冲区被还回来复用
        assert!(s.reused.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn copy_counters_show_fallback_and_incremental_pixels() {
        let mut a = SysCounts::default();
        a.copied(100, 100, 0);
        let mut b = SysCounts::default();
        b.copied(100, 12, 80);
        a.merge(b);
        assert!(a
            .describe()
            .ends_with("dxgi_partial=1 copied_pixels=112/200 move_pixels=80"));
    }

    #[test]
    fn system_counts_are_summed_per_line() {
        let mut a = SysCounts {
            asks: 1,
            hits: 1,
            pointer_only: 0,
            composed: 1,
            max_late: Duration::from_millis(9),
            max_gap: Duration::from_millis(1),
            ..SysCounts::default()
        };
        a.merge(SysCounts {
            asks: 2,
            hits: 2,
            pointer_only: 1,
            composed: 5,
            max_late: Duration::from_millis(2),
            max_gap: Duration::from_millis(30),
            ..SysCounts::default()
        });
        assert_eq!(
            a.describe(),
            "；系统 问 3 次、交来 3 次（只动鼠标 1 次）、合成 6 帧，合成到拿到最长 9.0 ms，两次问最长隔 30.0 ms"
        );
        // 读取器交计数时，采集那一行带上这一秒的合计；不交的读取器（其他测试）不带
        let s = Arc::new(Script {
            sys: true,
            ..Script::default()
        });
        push(&s, &[Step::Color(1), Step::Idle, Step::Idle]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        drain(&s);
        let line = cap.stats_line().unwrap();
        assert!(line.contains("；系统 问 "), "{line}");
        assert!(
            line.ends_with("合成到拿到最长 3.0 ms，两次问最长隔 4.0 ms"),
            "{line}"
        );
    }

    #[test]
    fn a_reopened_reader_publishes_one_frame_even_if_the_desktop_is_unchanged() {
        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        cap.on_new_frame(Arc::new(move || {
            let _ = tx.send(());
        }));
        let previous = cap.capture_generation();
        push(&s, &[Step::WaitFails, Step::Idle]);
        drain(&s);
        assert!(rx.try_recv().is_err(), "还没有读到画面，不能通知会话");
        push(&s, &[Step::Color(1), Step::Color(1)]);
        drain(&s);
        assert_eq!(rx.try_iter().count(), 1);
        assert_eq!(cap.capture_generation(), previous);
        assert_eq!(color(&mut cap), 1);
        assert_ne!(cap.capture_generation(), previous);
        assert_eq!(cap.change_seq(), Some(2));
        assert_eq!(cap.stats().reopens, 1);
    }

    #[test]
    fn tells_the_session_about_each_new_frame() {
        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        let woken = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&woken);
        cap.on_new_frame(Arc::new(move || {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        // 内容一样的不算新画面，不通知；两次真的变化各通知一次
        push(
            &s,
            &[Step::Color(1), Step::Color(2), Step::Idle, Step::Color(3)],
        );
        drain(&s);
        assert_eq!(woken.load(Ordering::Relaxed), 2);
        assert_eq!(color(&mut cap), 3);
    }

    /// 定时器精度跟着会话的画面来源走：读取器出错重开时不放开，这个对象丢了才放开；第一帧都没拿到就马上放开。
    #[test]
    fn the_fine_timer_is_held_for_the_whole_session_not_per_reader() {
        static BEGUN: AtomicU32 = AtomicU32::new(0);
        static ENDED: AtomicU32 = AtomicU32::new(0);
        fn begin() -> bool {
            BEGUN.fetch_add(1, Ordering::Relaxed);
            true
        }
        fn end() {
            ENDED.fetch_add(1, Ordering::Relaxed);
        }
        let held = || (BEGUN.load(Ordering::Relaxed), ENDED.load(Ordering::Relaxed));

        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start_with_timer(
            1000,
            opener(&s),
            Duration::from_secs(5),
            FineTimer::with(begin, end),
            false,
        )
        .unwrap();
        assert_eq!(held(), (1, 0));
        // 读取器坏了两次、重开两次：精度一直持有着，没有放开又重新打开
        push(&s, &[Step::WaitFails, Step::Color(2)]);
        drain(&s);
        push(&s, &[Step::GrabFails, Step::Color(3)]);
        drain(&s);
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(color(&mut cap), 3);
        assert_eq!(s.opened.load(Ordering::Relaxed), 3);
        assert_eq!(held(), (1, 0));
        // 会话结束（画面来源被丢弃）：放开，正好一次
        drop(cap);
        assert_eq!(held(), (1, 1));

        // 打不开（会话没开始）：不留着
        let failing: Opener = Box::new(|| Err(PlatformError::Lost("显示器不见了".into())));
        let err = ScreenCapture::start_with_timer(
            30,
            failing,
            Duration::from_secs(5),
            FineTimer::with(begin, end),
            false,
        );
        assert!(err.is_err());
        assert_eq!(held(), (2, 2));
    }

    #[test]
    fn reopens_after_errors() {
        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        push(&s, &[Step::WaitFails, Step::Color(2)]);
        drain(&s);
        assert_eq!(color(&mut cap), 2);
        push(&s, &[Step::GrabFails, Step::Color(3)]);
        drain(&s);
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(color(&mut cap), 3);
        assert_eq!(s.opened.load(Ordering::Relaxed), 3);
        let stats = cap.stats();
        assert_eq!(stats.reopens, 2);
        assert_eq!(stats.last_error, Some(PlatformError::Os("读取失败".into())));
    }

    #[test]
    fn keeps_retrying_when_reopening_fails() {
        let s = script(&[Step::Color(1), Step::WaitFails]);
        let attempts = Arc::new(AtomicU32::new(0));
        let (s2, a2) = (Arc::clone(&s), Arc::clone(&attempts));
        let opener: Opener = Box::new(move || {
            // 第一次成功，接下来两次失败，之后又成功
            match a2.fetch_add(1, Ordering::Relaxed) {
                1 | 2 => Err(PlatformError::Lost("显示器不见了".into())),
                _ => Ok(fake(&s2)),
            }
        });
        let mut cap = ScreenCapture::start(1000, opener, Duration::from_secs(5)).unwrap();
        let started = Instant::now();
        while attempts.load(Ordering::Relaxed) < 4 {
            assert!(started.elapsed() < Duration::from_secs(5), "没有重试");
            std::thread::sleep(Duration::from_millis(10));
        }
        push(&s, &[Step::Color(7)]);
        drain(&s);
        assert_eq!(color(&mut cap), 7);
        assert_eq!(cap.stats().reopens, 3);
    }

    #[test]
    fn errors_before_the_first_frame_are_reported() {
        let failing: Opener = Box::new(|| Err(PlatformError::Unsupported("没有桌面".into())));
        let err = ScreenCapture::start(30, failing, Duration::from_secs(5)).unwrap_err();
        assert_eq!(err, PlatformError::Unsupported("没有桌面".into()));
        let s = script(&[Step::GrabFails]);
        let err = ScreenCapture::start(30, opener(&s), Duration::from_secs(5)).unwrap_err();
        assert_eq!(err, PlatformError::Os("读取失败".into()));
        let s = script(&[Step::WaitFails]);
        let err = ScreenCapture::start(30, opener(&s), Duration::from_secs(5)).unwrap_err();
        assert!(matches!(err, PlatformError::Lost(_)));
    }

    #[test]
    fn times_out_without_a_first_frame() {
        let s = script(&[]);
        let err = ScreenCapture::start(30, opener(&s), Duration::from_millis(50)).unwrap_err();
        assert!(matches!(err, PlatformError::Timeout(_)), "{err}");
        assert!(err.to_string().contains("第一帧"));
    }

    #[test]
    fn frame_rate_is_capped() {
        let s = script(&[Step::Color(0)]);
        let mut cap = ScreenCapture::start(20, opener(&s), Duration::from_secs(5)).unwrap();
        // 画面一直在变：20 fps 的上限下，200 ms 里最多再采集 4 到 5 帧
        push(&s, &(1..200).map(Step::Color).collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(200));
        let seq = {
            cap.frame();
            cap.change_seq().unwrap()
        };
        assert!((2..=7).contains(&seq), "{seq}");
    }

    #[test]
    fn resize_and_close_interrupt_the_wait_once_each() {
        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start(30, opener(&s), Duration::from_secs(5)).unwrap();
        cap.set_target_size((32, 16));
        cap.set_target_size((32, 16));
        assert_eq!(s.control.load(Ordering::Relaxed), 1);
        drop(cap);
        assert_eq!(s.control.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn callback_wait_is_not_reported_as_desktop_composition_time() {
        let mut totals = SysCounts::default();
        totals.callback(Duration::from_millis(3));
        let mut next = SysCounts::default();
        next.callback(Duration::from_millis(1));
        totals.merge(next);
        assert_eq!(
            totals.describe(),
            "；sck_frames=2 sck_wait_avg_ms=2.00 sck_wait_max_ms=3.00"
        );
    }

    #[test]
    fn nv12_reuse_counts_are_merged_per_window() {
        let mut totals = SysCounts::default();
        assert!(!totals.describe().contains("nv12_reused"));
        totals.converted(false);
        let mut next = SysCounts::default();
        next.converted(true);
        totals.merge(next);
        assert!(totals.describe().contains("nv12_reused=1/2"));
    }

    #[test]
    fn callback_has_no_second_frame_timer_and_polling_keeps_its_limit() {
        // 以前按真实时间数 200 ms 里读到几帧（要 6–12 帧）：macOS 的 CI 虚拟机上 25 ms 的睡眠常拖到 60 ms 以上，
        // 只读到 3 帧，量的是机器忙不忙，不是这条规则。规则本身是确定的，直接测间隔。
        let interval = Duration::from_millis(50);
        assert_eq!(
            Pacing::Display.read_gap(interval),
            Duration::from_millis(25)
        );
        assert_eq!(Pacing::Poll.read_gap(interval), interval);
        assert_eq!(Pacing::Callback.read_gap(interval), Duration::ZERO);
    }

    #[test]
    fn dropping_stops_the_thread() {
        let s = script(&[Step::Color(1)]);
        let cap = ScreenCapture::start(1, opener(&s), Duration::from_secs(5)).unwrap();
        // 1 fps：线程正在睡到下一次读取，丢弃时要能马上醒来退出
        let started = Instant::now();
        drop(cap);
        assert!(started.elapsed() < Duration::from_millis(500));
        // 线程退出后 opener 闭包也被释放，只剩这里的一个引用
        assert_eq!(Arc::strong_count(&s), 1);
    }

    /// 直连会话的第 33 帧已要求原尺寸，交来的仍是半宽半高。
    /// DXGI 静止时不会再给一帧，升档不能依赖下一次鼠标操作或桌面重画。
    #[test]
    fn static_gpu_restores_native_size_without_a_desktop_update() {
        let s = Arc::new(Script {
            gpu: true,
            ..Script::default()
        });
        push(&s, &[Step::Color(100)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        assert_eq!(cap.frame().unwrap().size(), (8, 4));
        let old = cap.snapshot().unwrap().pixels()[0];
        cap.set_target_size((16, 8));
        let until = Instant::now() + Duration::from_secs(1);
        while cap.frame().unwrap().size() != (16, 8) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cap.frame().unwrap().size(), (16, 8));
        assert_eq!(cap.snapshot().unwrap().pixels()[0], old);
        cap.set_target_size((16, 8));
        drain(&s);
        assert_eq!(cap.stats().frames, 2, "只重新转换一次");
    }

    /// 显卡画面：会话要的尺寸交给系统（重新打开后再交一次），交来的画面就是这个尺寸；
    /// 内容比较不了，系统交来就算变了；诊断日志写明 CPU 不碰像素。
    #[test]
    fn gpu_frames_follow_the_target_size() {
        let s = Arc::new(Script {
            gpu: true,
            ..Script::default()
        });
        push(&s, &[Step::Color(1)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        assert_eq!(cap.native_size(), Some((16, 8)));
        assert_eq!(
            cap.frame().unwrap().size(),
            (8, 4),
            "还没要尺寸：系统默认的"
        );
        let Frame::Gpu(old) = cap.frame().unwrap() else {
            panic!("应是 GPU 画面")
        };
        let previous = Arc::downgrade(&old);
        drop(old);
        cap.set_target_size((6, 2));
        push(&s, &[Step::Idle, Step::Color(1)]);
        drain(&s);
        let frame = cap.frame().unwrap();
        assert!(matches!(frame, Frame::Gpu(_)));
        assert_eq!(frame.size(), (6, 2));
        assert!(previous.upgrade().is_none(), "不留旧显卡画面等下一帧");
        assert_eq!(cap.change_seq(), Some(2), "同样的内容也算变了");
        assert_eq!(*s.targets.lock().unwrap(), vec![(6, 2)]);
        // 读成 RGB 给检查用
        assert_eq!(cap.snapshot().unwrap().width(), 6);
        let line = cap.stats_line().unwrap();
        assert!(line.contains("画面 6×2（系统在显卡上缩放"), "{line}");
        // 改尺寸失败：重新打开，再交一次
        s.target_fails.store(true, Ordering::Relaxed);
        cap.set_target_size((4, 2));
        push(&s, &[Step::Idle, Step::Idle, Step::Color(2)]);
        drain(&s);
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(*s.targets.lock().unwrap(), vec![(6, 2), (4, 2)]);
        assert_eq!(s.opened.load(Ordering::Relaxed), 2);
        assert_eq!(cap.frame().unwrap().size(), (4, 2));
    }

    /// 不能在采集时缩放的系统（例如 X11）：改尺寸什么都不做，不知道原始尺寸。
    #[test]
    fn grabbers_ignore_the_target_by_default() {
        struct Plain;
        impl Grabber for Plain {
            fn wait(&mut self, _timeout: Duration) -> Result<bool, PlatformError> {
                Ok(true)
            }
            fn grab(&mut self, _spare: Option<Screen>) -> Result<Frame, PlatformError> {
                Ok(Frame::rgb(Screen::new(2, 2, 0)))
            }
        }
        let mut g = Plain;
        assert!(g.wait(Duration::ZERO).unwrap());
        assert_eq!(g.grab(None).unwrap().size(), (2, 2));
        assert!(g.set_target((2, 2)).is_ok());
        assert_eq!(g.native_size(), None);
        assert!(!g.refresh_static().unwrap());
        assert!(g.take_counts().is_none());
    }

    #[test]
    fn cpu_frames_say_so_in_the_log() {
        let s = script(&[Step::Color(1)]);
        let mut cap = ScreenCapture::start(1000, opener(&s), Duration::from_secs(5)).unwrap();
        let line = cap.stats_line().unwrap();
        assert!(
            line.contains("画面 4×2（从系统读出并在 CPU 上转成 RGB）"),
            "{line}"
        );
    }

    #[test]
    fn retry_delays_grow_and_are_capped() {
        assert_eq!(retry_delay(0), RETRY_MIN);
        assert_eq!(retry_delay(1), RETRY_MIN);
        assert_eq!(retry_delay(2), RETRY_MIN * 2);
        assert_eq!(retry_delay(100), RETRY_MAX);
        assert_eq!(CaptureStats::default().mean_grab(), Duration::ZERO);
    }

    #[test]
    fn input_sampling_expires_even_under_repeated_input() {
        let q = InputQueries::default();
        let at = |ms| q.origin + Duration::from_millis(ms);
        assert_eq!(q.gap(at(0)), ASK_EVERY);
        q.input(at(0));
        for ms in 1..32 {
            q.input(at(ms));
            assert_eq!(
                q.gap(at(ms)),
                if ms < 16 { ASK_EVERY / 2 } else { ASK_EVERY }
            );
        }
        q.input(at(32));
        assert_eq!(q.gap(at(33)), ASK_EVERY / 2);
        assert_eq!(q.gap(at(200)), ASK_EVERY);
    }

    #[test]
    fn interaction_can_wake_the_next_nonblocking_query() {
        let mut n = 0;
        let start = Instant::now();
        let result = ask_until(
            Duration::from_secs(2),
            || Duration::from_secs(2),
            || {
                n += 1;
                if n == 1 {
                    std::thread::current().unpark();
                    None
                } else {
                    Some(n)
                }
            },
        );
        assert_eq!(result, Some(2));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    /// 回归（2026-11-27 Windows 局域网日志）：等画面变化时不拿着锁等，而是隔一会儿问一次；
    /// 画面一来马上返回，一直没有就到时间为止，时间给 0 也问一次。
    #[test]
    fn waiting_for_a_change_asks_repeatedly_instead_of_blocking() {
        // 第 3 次问到了
        let mut asked = 0;
        let got = ask_until(
            Duration::from_secs(5),
            || Duration::from_millis(1),
            || {
                asked += 1;
                (asked == 3).then_some("新画面")
            },
        );
        assert_eq!((got, asked), (Some("新画面"), 3));
        // 一直没有：到时间返回，中间问了不止一次，也没有死等
        let mut asked = 0;
        let started = Instant::now();
        let got: Option<()> = ask_until(
            Duration::from_millis(30),
            || Duration::from_millis(2),
            || {
                asked += 1;
                None
            },
        );
        assert!(got.is_none() && asked >= 2, "{asked}");
        let took = started.elapsed();
        assert!(
            took >= Duration::from_millis(30) && took < Duration::from_secs(2),
            "{took:?}"
        );
        // 时间给 0：只问一次
        let mut asked = 0;
        let got: Option<()> = ask_until(
            Duration::ZERO,
            || ASK_EVERY,
            || {
                asked += 1;
                None
            },
        );
        assert!(got.is_none());
        assert_eq!(asked, 1);
    }
}
