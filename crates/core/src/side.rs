//! 旁路流量（剪贴板、以后的文件和终端输出）给画面和输入让路（`docs/research/F4-flow-control.md` 第一步）。
//!
//! 为什么（12-06 用户实测，Win 控 Mac 的 Wi-Fi 会话）：被控端把 5.77 MB 的剪贴板文件放进和画面同一条连接的流里，
//! 这条流不经过画面的节奏器，QUIC 的窗口是安全网（`net::safety`，最大 8 MB），等于整块灌进瓶颈队列：
//! 往返升到 470 ms，接收端的重传请求被当成“刚重传过”压住，最后等关键帧，冻结 978 ms。
//!
//! 做法（业内常规的两层）：
//! - **延迟控制**（LEDBAT，RFC 6817）：比较当前往返和最近 [`BASE_WINDOW_US`] 里的最小往返，
//!   排队低于 [`TARGET_QUEUE_US`] 时每个往返加一个包的窗口，高于目标时按超出的比例收窗（超出一倍时一个往返减半）。
//!   不需要知道链路能力，控制端（没有画面的估计器）也能用。
//! - **给画面让路**（只在同一条路上有画面时，被控端）：
//!   - 画面正在发（节奏器里有包，或者正在编一帧）：降到 [`FLOOR_BPS`]，画面优先，传输也不断。
//!     帧的包串里几乎没有旁路的包夹着，画面量到的链路能力不被摊薄；
//!   - 画面活跃（最近 [`ACTIVE_US`] 里发过）：排队目标降到 [`ACTIVE_TARGET_QUEUE_US`]，
//!     旁路只用帧与帧之间的空闲，不在瓶颈里留下队列，下一帧不用排在它后面；
//!   - 画面静止：排队目标 [`TARGET_QUEUE_US`]，用满链路。
//!
//!   不按画面估计的链路能力 C 封顶（F4 原来的 0.25 C）：会话刚开始 C 还是起步值（1 Mbps），
//!   局域网上 C 又被画面自己的上限（30 Mbps）封住，按它封顶会把旁路无谓地压到很慢；
//!   让路靠的是“画面在发”这个直接的信号和实测的排队，不靠一个可能不准的估计。
//!
//! 发送量用令牌桶控制：桶深 [`DEPTH_US`] 的量（至少两个包），一次交给 QUIC 的字节不超过桶里的令牌，
//! 所以旁路流量在瓶颈里最多多占这么一小段。
//!
//! 只在有数据要发时调用 [`SideRate::update`]：空闲期间窗口不涨（RFC 6817 第 2.4.1 节：没在发就不该加窗口）。

use std::collections::VecDeque;

use crate::time::Time;

/// 排队延迟的目标（微秒）。算法常数：F4 定约 15 ms，比 RFC 6817 的 100 ms 上限小得多，
/// 因为旁路流量和实时画面、输入共用瓶颈。
pub const TARGET_QUEUE_US: u64 = 15_000;
/// 画面活跃时的排队目标（微秒）。算法常数：接近 0 又高于平滑往返的抖动（几毫秒），帧不用排在旁路的队列后面。
pub const ACTIVE_TARGET_QUEUE_US: u64 = 5_000;
/// 画面在发时的速率下限（比特每秒）。护栏：传输不断（F4：约 256 kbps）。
pub const FLOOR_BPS: u64 = 256_000;
/// 画面多久没发就算静止（微秒）。算法常数：滚动、播放时帧间隔在 16–100 ms，一秒内的停顿仍算活跃。
pub const ACTIVE_US: u64 = 1_000_000;
/// 最小往返记多久（微秒）。算法常数：F4 定 10 秒（RFC 6817 记 10 分钟，我们的会话短，路径也会切换）。
pub const BASE_WINDOW_US: u64 = 10_000_000;
/// 最小往返按多长分格（微秒）。
const BASE_BUCKET_US: u64 = 1_000_000;
/// 一个包按多少字节算（窗口每个往返加这么多）。
pub const MSS: u64 = 1_200;
/// 起步窗口（字节）：四个包，和 TCP 的起步窗口一档。
pub const INITIAL_WINDOW: u64 = 4 * MSS;
/// 令牌桶深度（微秒的发送量）。算法常数：一次交给 QUIC 的量最多是 10 ms 的发送量。
pub const DEPTH_US: u64 = 10_000;
/// 往返不足这个值时按它算（微秒）：局域网上往返只有零点几毫秒，速率不能因此无限大。
const MIN_RTT_US: u64 = 1_000;
/// 窗口上限（字节）：和 QUIC 安全网的上限相同。
const MAX_WINDOW: u64 = 8 * 1024 * 1024;

/// 同一条路上画面的状态（只在被控端、画面和旁路走同一个方向时有）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Video {
    /// 画面正在发（节奏器里有包，或者正在编一帧）。
    pub busy: bool,
}

/// 旁路流量的速率控制和令牌桶。
#[derive(Debug, Clone)]
pub struct SideRate {
    /// 延迟控制的窗口（字节）。
    window: u64,
    /// 每格（秒）里的最小往返：（第几格，往返微秒）。
    base: VecDeque<(u64, u64)>,
    /// 上次更新的时刻。
    last: Option<Time>,
    /// 令牌（字节）。
    tokens: u64,
    /// 当前速率（比特每秒）。
    rate_bps: u64,
    /// 最近一次的排队延迟（微秒）。
    queue_us: u64,
    /// 最近一次看到画面在发的时刻。
    video_at: Option<Time>,
}

impl Default for SideRate {
    fn default() -> Self {
        Self::new()
    }
}

impl SideRate {
    /// 新建：窗口从 [`INITIAL_WINDOW`] 开始，桶是空的。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            window: INITIAL_WINDOW,
            base: VecDeque::new(),
            last: None,
            tokens: 0,
            rate_bps: FLOOR_BPS,
            queue_us: 0,
            video_at: None,
        }
    }

    /// 有数据要发时调用：按这段时间更新窗口、速率，往桶里加令牌。
    /// `rtt_us` 是这条连接当前的往返（QUIC 的平滑往返，含排队）。
    pub fn update(&mut self, now: Time, rtt_us: u64, video: Option<Video>) {
        let rtt = rtt_us.max(MIN_RTT_US);
        let base = self.note_rtt(now, rtt);
        self.queue_us = rtt.saturating_sub(base);
        // 两次更新之间最多按一个往返算：中间空闲（没数据要发）的时间不让窗口和令牌一下涨很多
        let dt = self.last.map_or(0, |last| now.since(last).min(rtt));
        self.last = Some(now);
        let busy = video.is_some_and(|v| v.busy);
        if busy {
            self.video_at = Some(now);
        }
        let active = self.video_at.is_some_and(|at| now.since(at) < ACTIVE_US);
        let target = if active {
            ACTIVE_TARGET_QUEUE_US
        } else {
            TARGET_QUEUE_US
        };
        self.window = next_window(self.window, self.queue_us, dt, rtt, target);
        let by_delay = per_second(self.window.saturating_mul(8), rtt);
        self.rate_bps = if busy {
            FLOOR_BPS
        } else {
            by_delay.max(FLOOR_BPS)
        };
        let depth = self.depth();
        let add = bytes_in(self.rate_bps, dt);
        self.tokens = self.tokens.saturating_add(add).min(depth);
    }

    /// 从桶里取最多 `want` 字节的额度：令牌够一个包（或者剩下不到一个包的全部）才给，否则给 0。
    pub fn take(&mut self, want: usize) -> usize {
        let want64 = u64::try_from(want).unwrap_or(u64::MAX);
        if self.tokens < want64.min(MSS) {
            return 0;
        }
        let grant = want64.min(self.tokens);
        self.tokens -= grant;
        usize::try_from(grant).unwrap_or(want)
    }

    /// 再等多久（微秒）桶里才够发 `want` 字节里的第一段（一个包，或者不到一个包的全部）。
    #[must_use]
    pub fn wait_us(&self, want: usize) -> u64 {
        let need = u64::try_from(want).unwrap_or(u64::MAX).min(MSS);
        let short = need.saturating_sub(self.tokens);
        // 速率不会低于 FLOOR_BPS，不会除以 0
        short
            .saturating_mul(8_000_000)
            .div_ceil(self.rate_bps.max(1))
    }

    /// 当前速率（比特每秒）。
    #[must_use]
    pub const fn rate_bps(&self) -> u64 {
        self.rate_bps
    }

    /// 最近一次的排队延迟（微秒）。
    #[must_use]
    pub const fn queue_us(&self) -> u64 {
        self.queue_us
    }

    /// 延迟控制的窗口（字节）。
    #[must_use]
    pub const fn window(&self) -> u64 {
        self.window
    }

    /// 桶深（字节）：[`DEPTH_US`] 的发送量，至少两个包。
    fn depth(&self) -> u64 {
        bytes_in(self.rate_bps, DEPTH_US).max(2 * MSS)
    }

    /// 记下这次的往返，返回最近 [`BASE_WINDOW_US`] 里的最小往返。
    fn note_rtt(&mut self, now: Time, rtt: u64) -> u64 {
        let bucket = now.micros() / BASE_BUCKET_US;
        match self.base.back_mut() {
            Some((b, min)) if *b == bucket => *min = (*min).min(rtt),
            _ => self.base.push_back((bucket, rtt)),
        }
        let keep = BASE_WINDOW_US / BASE_BUCKET_US;
        while self
            .base
            .front()
            .is_some_and(|(b, _)| b.saturating_add(keep) <= bucket)
        {
            self.base.pop_front();
        }
        self.base.iter().map(|(_, min)| *min).min().unwrap_or(rtt)
    }
}

/// LEDBAT 的窗口更新，按经过的时间 `dt`（微秒）折算成几分之几个往返。
/// 排队低于目标 `target`：每个往返最多加一个包；高于目标：每个往返减掉 `窗口 × 超出比例 / 2`（超出一倍时减半），不低于两个包。
fn next_window(window: u64, queue_us: u64, dt: u64, rtt: u64, target: u64) -> u64 {
    let next = if queue_us <= target {
        // 加：MSS × (目标 - 排队) / 目标 × dt / 往返
        let room = target - queue_us;
        let add = mul_div(mul_div(MSS, room, target), dt, rtt);
        window.saturating_add(add)
    } else {
        // 超出比例按千分比，最多算 1（超出一倍及以上时一个往返减半）
        let over = mul_div(queue_us - target, 1000, target).min(1000);
        let cut = mul_div(mul_div(window, over, 2000), dt, rtt);
        window.saturating_sub(cut)
    };
    next.clamp(2 * MSS, MAX_WINDOW)
}

/// `a × b / c`，中间用 128 位，结果超出 64 位时饱和；`c` 为 0 时按 1 算。
fn mul_div(a: u64, b: u64, c: u64) -> u64 {
    let wide = u128::from(a) * u128::from(b) / u128::from(c.max(1));
    u64::try_from(wide).unwrap_or(u64::MAX)
}

/// `units` 在 `us` 微秒里的量换算成每秒的量。
fn per_second(units: u64, us: u64) -> u64 {
    mul_div(units, 1_000_000, us)
}

/// 速率 `bps` 在 `us` 微秒里能发多少字节。
fn bytes_in(bps: u64, us: u64) -> u64 {
    mul_div(bps, us, 8_000_000)
}

#[cfg(test)]
mod tests;
