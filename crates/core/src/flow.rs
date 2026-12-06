//! 画面、终端、文件三条连接之间的限速（F4，`docs/research/F4-flow-control.md`）。
//!
//! 文件的发送端按“瓶颈里现在排了多久”控速（类似 LEDBAT，RFC 6817）。QUIC 没有单向时间戳，用往返：
//! - **基准**（[`BaseHistory`]）：每分钟一个最小值，留最近 [`BASE_MINUTES`] 个，取其中最小（RFC 6817 §2.4.2、§2.5
//!   的 BASE_HISTORY = 10）。不用“最近 10 秒”：文件把队列顶住超过 10 秒时，最小值会把自己的排队算进去，
//!   基准往上漂、排队越来越长。同一对端、同一路径的几条连接共用一个（画面、终端连接大部分时间空闲，往返最干净）；
//!   路径不同不能合（RFC 8699 §5.1）。
//! - **当前**（[`RecentFilter`]）：最近一个过滤窗口里的最小值（RFC 6817 的 CURRENT_FILTER），滤掉对方推迟确认、
//!   本机调度带来的单个偏大的样本。窗口是一个基准往返，夹在 [`FILTER_MIN_US`] 和 [`FILTER_MAX_US`] 之间。
//! - **排队** = 当前 − 基准。
//!
//! 速率由显式状态机 [`RateControl`] 定，按令牌桶 [`TokenBucket`] 放行；QUIC 里写进去、还没确认的数据不超过
//! [`send_window`]（速率 × (基准 + 目标)），速率高了多出来的也只能排到这么多，降速马上生效。

use std::collections::VecDeque;

use crate::Time;

/// 基准留几个一分钟的最小值（RFC 6817 的 BASE_HISTORY）。
pub const BASE_MINUTES: u64 = 10;

/// 一分钟（微秒）。
const MINUTE_US: u64 = 60_000_000;

/// 过滤窗口的下限（微秒）：往返很短时也至少看这么久，确认延迟（对方攒两个包再确认）在里面能被滤掉。
pub const FILTER_MIN_US: u64 = 20_000;

/// 过滤窗口的上限（微秒）：往返很长时不等那么久，排队上升要及时看到。
pub const FILTER_MAX_US: u64 = 100_000;

/// 样本离基准这么近（微秒）算“量到了基准”：60 秒都没有这样的样本，基准可能已经把排队算进去了，要重测。
pub const NEAR_BASE_US: u64 = 10_000;

/// 只有文件时的排队目标（微秒）。门槛是排队 p95 ≤ 60 ms：估计比真实排队低 4–6 ms，加上控制器的摆动，留 20 ms。
pub const TARGET_ALONE_US: u64 = 40_000;

/// 终端最近 1 秒有输出（以后加上：开着画面）时的排队目标（微秒）。回显的门槛是比空闲时高不超过 30 ms；
/// 干净链路上排队估计的误差 p95 ≤ 4.6 ms，10 ms 是它的两倍多。
pub const TARGET_LOW_US: u64 = 10_000;

/// 速率下限（比特每秒）：再挤也保证传输不断。
pub const FLOOR_BPS: u64 = 256_000;

/// 起步速率（比特每秒）。
pub const START_BPS: u64 = 1_000_000;

/// 速率上限（比特每秒）：只防溢出，实际由排队和送达限住。
pub const MAX_BPS: u64 = 10_000_000_000;

/// 起步最多这么久（微秒）：一直应用受限（读盘慢、没在传）时不翻倍，到时转稳态。
const START_LIMIT_US: u64 = 3_000_000;

/// 基准多久没量到就重测（微秒）。
pub const REMEASURE_AFTER_US: u64 = 60_000_000;

/// 重测时降到下限保持多久（微秒）：排空 40 ms 的队列，再等几个确认（下限时约 75 ms 一个）。
/// 一分钟最多一次，成本 ≤ 0.5%。
pub const REMEASURE_HOLD_US: u64 = 300_000;

/// 看“送达跟不上放行”用最近几个间隔的合计（确认比发送晚一个往返，单个间隔对不齐）。
const SHORTFALL_TICKS: usize = 3;

/// 送达不到发出的这个比例（‰）算“送达跟不上”：瓶颈满了或者被限速器丢包。随机丢 1% 时约 990‰，不会触发。
pub const SHORTFALL_PERMILLE: u64 = 800;

/// 至少发出这么多字节才判断送达比例（太少时一两个丢包就能过线）。
const SHORTFALL_MIN_BYTES: u64 = 12_000;

/// 封顶状态里，链路能送达多少取最近几个间隔的最大值（含一次往上探）。
const CEILING_TICKS: usize = 16;

/// 封顶状态里每隔几个间隔往上探一次。
const PROBE_EVERY: u64 = 8;

/// 往上探时放到封顶值的多少（‰）：链路变宽了能测出来（BBR 的 1.25 倍）。
const PROBE_PERMILLE: u64 = 1_250;

/// 这么久（微秒）没再“送达跟不上”，撤掉封顶回到稳态。
pub const CAPPED_HOLD_US: u64 = 10_000_000;

/// 稳态每个间隔向“排队正好是目标”的窗口走多远（1/`STEP_DIVISOR`，FAST TCP 的 γ）。排队估计比真实的晚约两个间隔
/// （一个往返加一个过滤窗口）：x(k+1) = x(k) − γ·x(k−2) 在 γ = 1/4 时特征根的模 0.77，收得快、不来回摆；
/// γ = 1/2 时 0.94，要摆好几次。
const STEP_DIVISOR: u64 = 4;

/// 放行的不到速率的这么多（‰）算“没用满”，不加速（RFC 7661：窗口没用满就不放大）。卡住的可能是读盘、文件发完了，
/// 也可能是 QUIC 自己的拥塞窗口（接收端来不及收、丢了包，它会减半）：这时排队变短不是链路空了，
/// 照样加速，等 QUIC 恢复过来窗口已经大了一截，排队冲到 75 ms（2026-12-06 量尺，200M/50ms）。
const USED_PERMILLE: u64 = 750;

/// 放行速率是窗口速率的多少（‰）：比窗口能送的稍快，让窗口来定排队（放行只是把包摊开，免得一下子涌进瓶颈）。
const PACE_PERMILLE: u64 = 1_250;

/// 发送窗口的下限（字节）：至少能有十来个包在路上，同一连接上的控制消息不用等。
pub const MIN_SEND_WINDOW: u64 = 16 * 1024;

/// 文件连接的发送窗口（字节）：QUIC 里写进去、还没被确认的数据最多这么多。
///
/// 速率 × (基准往返 + 目标排队 + 一个放行粒度)。速率对了，排队不超过目标；速率偏高时多出来的也只能排到这么多。
/// 没有这个上限，写进 QUIC 的数据按 QUIC 自己的拥塞窗口发，限速降下来以后还要发好几秒
/// （2026-12-06 量尺：10M 上 5 MB 的流窗口里积压的数据把瓶颈队列顶在 200 ms 整整 4 秒）。和 BBR 的“速率 + 窗口”一样。
#[must_use]
pub fn send_window(rate_bps: u64, base_us: u64, target_us: u64) -> u64 {
    let span = base_us.saturating_add(target_us).saturating_add(BUCKET_US);
    mul_div(rate_bps, span, 8_000_000).max(MIN_SEND_WINDOW)
}

/// `a × b ÷ c`，中间用 128 位，结果饱和到 `u64`；`c` 为 0 时按 1 算。
fn mul_div(a: u64, b: u64, c: u64) -> u64 {
    u64::try_from(u128::from(a).saturating_mul(u128::from(b)) / u128::from(c.max(1)))
        .unwrap_or(u64::MAX)
}

/// 基准往返的历史：每分钟一个最小值。同一对端、同一路径的连接共用一个。
#[derive(Debug, Clone, Default)]
pub struct BaseHistory {
    /// （第几分钟，这一分钟里最小的往返微秒），按时间先后，最多 [`BASE_MINUTES`] 个。
    minutes: VecDeque<(u64, u64)>,
    /// 最近一次量到离基准不超过 [`NEAR_BASE_US`] 的样本的时刻。
    near_at: Option<Time>,
}

impl BaseHistory {
    /// 新的历史（还没有样本）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 在 `now` 量到一个往返 `rtt_us`。
    pub fn add(&mut self, now: Time, rtt_us: u64) {
        let minute = now.micros() / MINUTE_US;
        match self.minutes.back_mut() {
            Some((m, min)) if *m == minute => *min = (*min).min(rtt_us),
            Some(_) | None => {
                self.minutes.push_back((minute, rtt_us));
                // 只留最近 BASE_MINUTES 分钟（中间没有样本的分钟也算过去了）
                let oldest = minute.saturating_sub(BASE_MINUTES - 1);
                while self.minutes.front().is_some_and(|(m, _)| *m < oldest) {
                    self.minutes.pop_front();
                }
            }
        }
        if self
            .base_us()
            .is_some_and(|base| rtt_us <= base.saturating_add(NEAR_BASE_US))
        {
            self.near_at = Some(now);
        }
    }

    /// 基准往返（微秒）：最近 [`BASE_MINUTES`] 分钟里最小的往返；没有样本时为 `None`。
    #[must_use]
    pub fn base_us(&self) -> Option<u64> {
        self.minutes.iter().map(|(_, min)| *min).min()
    }

    /// 过滤窗口和调速间隔（微秒）：一个基准往返，夹在 [`FILTER_MIN_US`] 和 [`FILTER_MAX_US`] 之间。
    #[must_use]
    pub fn window_us(&self) -> u64 {
        self.base_us()
            .unwrap_or(FILTER_MAX_US)
            .clamp(FILTER_MIN_US, FILTER_MAX_US)
    }

    /// 最近一次量到基准附近（不超过 [`NEAR_BASE_US`]）的样本的时刻。
    #[must_use]
    pub const fn near_at(&self) -> Option<Time> {
        self.near_at
    }
}

/// 一条连接最近一个过滤窗口里的往返样本。
#[derive(Debug, Clone, Default)]
pub struct RecentFilter {
    /// （时刻，往返微秒），按时间先后。
    recent: VecDeque<(Time, u64)>,
}

impl RecentFilter {
    /// 新的过滤（还没有样本）。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 在 `now` 量到一个往返 `rtt_us`；只留最近 `window_us` 里的。
    pub fn add(&mut self, now: Time, rtt_us: u64, window_us: u64) {
        self.recent.push_back((now, rtt_us));
        while self
            .recent
            .front()
            .is_some_and(|(at, _)| now.since(*at) > window_us)
        {
            self.recent.pop_front();
        }
    }

    /// 当前往返（微秒）：窗口里的最小值；没有样本时为 `None`。
    #[must_use]
    pub fn current_us(&self) -> Option<u64> {
        self.recent.iter().map(|(_, rtt)| *rtt).min()
    }

    /// 排队延迟（微秒）= 当前 − 基准；缺一个就是 `None`。
    #[must_use]
    pub fn queue_us(&self, base: &BaseHistory) -> Option<u64> {
        Some(self.current_us()?.saturating_sub(base.base_us()?))
    }
}

/// 令牌桶：按速率放行字节。桶深是 5 ms 的量（至少一个包），放行粒度也按它定（[`TokenBucket::chunk`]）：
/// 10 Mbps 链路上文件只有 2.5 Mbps 时一次放 64 KB，会在瓶颈里排 52 ms，正好压在画面、回显前面。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenBucket {
    rate_bps: u64,
    /// 桶里的字节；负数是欠的（已经放行、还没到时间的）。
    tokens: i64,
    at: Time,
}

/// 桶深和放行粒度（微秒）。
const BUCKET_US: u64 = 5_000;
/// 放行粒度的下限（字节）：大约一个包。
pub const MIN_CHUNK: usize = 1_200;

impl TokenBucket {
    /// 从 `now` 起按 `rate_bps` 放行，桶是满的。
    #[must_use]
    pub fn new(now: Time, rate_bps: u64) -> Self {
        let mut bucket = Self {
            rate_bps: rate_bps.max(1),
            tokens: 0,
            at: now,
        };
        bucket.tokens = bucket.depth();
        bucket
    }

    /// 当前速率（比特每秒）。
    #[must_use]
    pub const fn rate_bps(&self) -> u64 {
        self.rate_bps
    }

    fn depth(&self) -> i64 {
        i64::try_from(mul_div(self.rate_bps, BUCKET_US, 8_000_000).max(1_500)).unwrap_or(i64::MAX)
    }

    fn refill(&mut self, now: Time) {
        let earned = i64::try_from(mul_div(self.rate_bps, now.since(self.at), 8_000_000))
            .unwrap_or(i64::MAX);
        self.tokens = self.tokens.saturating_add(earned).min(self.depth());
        self.at = self.at.max(now);
    }

    /// 改速率：之前的时间按旧速率结算。
    pub fn set_rate(&mut self, now: Time, rate_bps: u64) {
        self.refill(now);
        self.rate_bps = rate_bps.max(1);
        self.tokens = self.tokens.min(self.depth());
    }

    /// 放行 `bytes` 字节：返回还要等多久（微秒）才能发；0 表示马上可以发。
    pub fn take(&mut self, now: Time, bytes: usize) -> u64 {
        self.refill(now);
        self.tokens = self
            .tokens
            .saturating_sub(i64::try_from(bytes).unwrap_or(i64::MAX));
        let owed = u64::try_from(self.tokens.saturating_neg()).unwrap_or(0);
        mul_div(owed, 8_000_000, self.rate_bps)
    }

    /// 一次放行多少字节：5 ms 的量，至少 [`MIN_CHUNK`]，最多 `max`。
    #[must_use]
    pub fn chunk(&self, max: usize) -> usize {
        usize::try_from(mul_div(self.rate_bps, BUCKET_US, 8_000_000))
            .unwrap_or(usize::MAX)
            .clamp(MIN_CHUNK, max.max(MIN_CHUNK))
    }
}

/// 一个调速间隔里量到的东西。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tick {
    /// 现在。
    pub now: Time,
    /// 距上一个间隔过了多久（微秒）。
    pub elapsed_us: u64,
    /// 排队估计（微秒）；还没有样本时为 `None`。
    pub queue_us: Option<u64>,
    /// 排队目标（微秒）：[`TARGET_ALONE_US`] 或 [`TARGET_LOW_US`]。
    pub target_us: u64,
    /// 基准往返（微秒）。
    pub base_us: u64,
    /// 这个间隔里放行了多少字节（应用层）。
    pub released: u64,
    /// 这个间隔里这条连接发到网上的字节（含重传和包头）。
    pub wire_sent: u64,
    /// 这个间隔里判定丢失的字节。
    pub wire_lost: u64,
    /// 同一对端、同一路径上最近一次量到基准附近的时刻（见 [`BaseHistory::near_at`]）。
    pub near_base_at: Option<Time>,
}

/// 速率状态机所处的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 起步：每个间隔翻倍，直到排队到目标的 1/4、送达跟不上或者到时。
    Start,
    /// 稳态：每个间隔把窗口往“排队正好是目标”挪一步（FAST TCP 式，见 `follow_queue`）。
    Steady,
    /// 封顶：送达跟不上放行（瓶颈很浅或者被限速器丢包，排队起不来），速率不超过链路实际送达的量，
    /// 每 [`PROBE_EVERY`] 个间隔往上探一次。[`CAPPED_HOLD_US`] 没再跟不上就回到稳态。
    Capped,
    /// 重测基准：降到下限保持 [`REMEASURE_HOLD_US`]，让队列排空、量一次基准，再回到原来的速率。
    Remeasure,
}

impl Phase {
    /// 写日志用的名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Start => "起步",
            Self::Steady => "稳态",
            Self::Capped => "封顶",
            Self::Remeasure => "重测基准",
        }
    }
}

/// 为什么换了状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// 起步时排队到了目标的 1/4。
    QueueReached {
        /// 排队（微秒）。
        queue_us: u64,
    },
    /// 起步到时（一直应用受限，没翻上去）。
    StartLimit,
    /// 最近几个间隔送达不到发出的 [`SHORTFALL_PERMILLE`]‰。
    Shortfall {
        /// 发出（字节）。
        sent: u64,
        /// 丢失（字节）。
        lost: u64,
        /// 封顶值（比特每秒）。
        ceiling_bps: u64,
    },
    /// 封顶后 [`CAPPED_HOLD_US`] 没再跟不上。
    NoShortfall,
    /// 基准 [`REMEASURE_AFTER_US`] 没量到了。
    BaseStale,
    /// 重测保持完了。
    Remeasured,
}

/// 一次状态转移（写日志用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    /// 原来的状态。
    pub from: Phase,
    /// 新的状态。
    pub to: Phase,
    /// 原因。
    pub why: Why,
    /// 转移后的速率（比特每秒）。
    pub rate_bps: u64,
}

/// 一个间隔的记录（判断送达用）。
#[derive(Debug, Clone, Copy)]
struct Record {
    elapsed_us: u64,
    released: u64,
    wire_sent: u64,
    wire_lost: u64,
    /// 到这个间隔为止 [`SHORTFALL_TICKS`] 个间隔里，送达的应用层速率（比特每秒）。
    delivered_bps: u64,
}

/// 文件的发送速率：显式状态机（每个状态都有出口和时限，每次转移交出 [`Change`] 写日志）。
#[derive(Debug, Clone)]
pub struct RateControl {
    phase: Phase,
    /// 按排队调出来的速率（比特每秒）。
    rate_bps: u64,
    /// 进入当前状态的时刻。
    since: Time,
    records: VecDeque<Record>,
    /// 封顶值（比特每秒）：最近 [`CEILING_TICKS`] 个间隔里送达的最大值。
    ceiling_bps: u64,
    /// 最近一次送达跟不上的时刻。
    short_at: Time,
    /// 重测前的状态（重测完回去）。
    resume: Phase,
    /// 建立的时刻（一个基准样本都没有时从这里算多久没量到）。
    created: Time,
    /// 上一次重测的时刻：两次重测至少隔 [`REMEASURE_AFTER_US`]（重测也没量到基准时不连着重测）。
    remeasured_at: Time,
    /// 间隔计数（封顶时定往上探的间隔）。
    ticks: u64,
}

impl RateControl {
    /// 从 `now` 起步。
    #[must_use]
    pub fn new(now: Time) -> Self {
        Self {
            phase: Phase::Start,
            rate_bps: START_BPS,
            since: now,
            records: VecDeque::new(),
            ceiling_bps: MAX_BPS,
            short_at: now,
            resume: Phase::Start,
            created: now,
            remeasured_at: now,
            ticks: 0,
        }
    }

    /// 当前状态。
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// 放行速率（比特每秒）：重测时是下限，封顶时不超过封顶值（往上探的间隔放到 1.25 倍）。
    #[must_use]
    pub fn rate_bps(&self) -> u64 {
        match self.phase {
            Phase::Remeasure => FLOOR_BPS,
            Phase::Capped => self.rate_bps.min(self.cap_bps()).max(FLOOR_BPS),
            Phase::Start | Phase::Steady => self.rate_bps,
        }
    }

    fn cap_bps(&self) -> u64 {
        if self.ticks.is_multiple_of(PROBE_EVERY) {
            mul_div(self.ceiling_bps, PROBE_PERMILLE, 1000)
        } else {
            self.ceiling_bps
        }
    }

    fn enter(&mut self, to: Phase, now: Time, why: Why) -> Option<Change> {
        let from = self.phase;
        self.phase = to;
        self.since = now;
        Some(Change {
            from,
            to,
            why,
            rate_bps: self.rate_bps(),
        })
    }

    /// 记下这个间隔，算出最近 [`SHORTFALL_TICKS`] 个间隔的合计：（发出，丢失，送达的应用层速率）。
    fn record(&mut self, t: &Tick) -> (u64, u64) {
        let mut rec = Record {
            elapsed_us: t.elapsed_us,
            released: t.released,
            wire_sent: t.wire_sent,
            wire_lost: t.wire_lost,
            delivered_bps: 0,
        };
        let (mut us, mut released, mut sent, mut lost) =
            (rec.elapsed_us, rec.released, rec.wire_sent, rec.wire_lost);
        for r in self.records.iter().rev().take(SHORTFALL_TICKS - 1) {
            us = us.saturating_add(r.elapsed_us);
            released = released.saturating_add(r.released);
            sent = sent.saturating_add(r.wire_sent);
            lost = lost.saturating_add(r.wire_lost);
        }
        // 送达的应用层字节 ≈ 放行的 × 网上送达的比例（重传、包头按同样比例扣）
        let delivered = if sent == 0 {
            released
        } else {
            mul_div(released, sent.saturating_sub(lost.min(sent)), sent)
        };
        rec.delivered_bps = mul_div(delivered, 8_000_000, us);
        self.records.push_back(rec);
        while self.records.len() > CEILING_TICKS {
            self.records.pop_front();
        }
        (sent, lost)
    }

    /// 这条连接的发送窗口（字节，见 [`send_window`]）：速率 × (基准 + 目标)。
    #[must_use]
    pub fn send_window(&self, base_us: u64, target_us: u64) -> u64 {
        send_window(self.rate_bps(), base_us, target_us)
    }

    /// 放行速率（比特每秒）：窗口速率的 [`PACE_PERMILLE`]‰，让窗口来定排队。
    #[must_use]
    pub fn pace_bps(&self) -> u64 {
        mul_div(self.rate_bps(), PACE_PERMILLE, 1000)
    }

    fn ceiling_now(&self) -> u64 {
        self.records
            .iter()
            .map(|r| r.delivered_bps)
            .max()
            .unwrap_or(FLOOR_BPS)
            .max(FLOOR_BPS)
    }

    /// 按排队调速（FAST TCP 式，Jin、Wei、Low 2004）。速率 × (基准 + 目标) 是发送窗口（[`send_window`]），
    /// 窗口定死了排队：排队 = 窗口 ÷ 链路 − 基准。所以每个间隔把窗口往“排队正好是目标”的那个窗口
    /// （窗口 × (基准 + 目标) ÷ (基准 + 排队)）挪 1/[`STEP_DIVISOR`]。一次最多加一半。
    ///
    /// 不按“排队比目标低就加、高就减”调速率：只按速率放行时，速率一超过链路排队就一直涨（排队是速率差的积分），
    /// 估计又晚两个间隔，每秒一个锯齿，排队 p95 66–85 ms，降速时冲过头链路空着（2026-12-06 量尺，见 F4 文档）。
    ///
    /// 没用满（放行的不到速率的 [`USED_PERMILLE`]‰）时不加速：没被验证过的速率不往上涨。
    fn follow_queue(&mut self, t: &Tick) {
        let Some(queue) = t.queue_us else {
            return;
        };
        let want = t.base_us.saturating_add(t.target_us).max(1);
        let now = t.base_us.saturating_add(queue).max(1);
        let used_bps = mul_div(t.released, 8_000_000, t.elapsed_us);
        let limited = used_bps.saturating_mul(1000) < self.rate_bps.saturating_mul(USED_PERMILLE);
        if now < want {
            if !limited {
                let up = mul_div(self.rate_bps, want - now, now.saturating_mul(STEP_DIVISOR));
                self.rate_bps = self.rate_bps.saturating_add(up.min(self.rate_bps / 2));
            }
        } else {
            let down = mul_div(self.rate_bps, now - want, now.saturating_mul(STEP_DIVISOR));
            self.rate_bps = self.rate_bps.saturating_sub(down);
        }
        self.rate_bps = self.rate_bps.clamp(FLOOR_BPS, MAX_BPS);
    }

    /// 一个调速间隔：记下量到的，必要时换状态。返回状态转移（写日志）。
    pub fn on_tick(&mut self, t: &Tick) -> Option<Change> {
        self.ticks = self.ticks.wrapping_add(1);
        let (sent, lost) = self.record(t);
        if self.phase == Phase::Remeasure {
            if t.now.since(self.since) >= REMEASURE_HOLD_US {
                let back = self.resume;
                return self.enter(back, t.now, Why::Remeasured);
            }
            return None;
        }
        // 基准太久没量到：可能已经把自己的排队算进去了，降下来重测
        let stale = t.now.since(t.near_base_at.unwrap_or(self.created));
        if stale >= REMEASURE_AFTER_US && t.now.since(self.remeasured_at) >= REMEASURE_AFTER_US {
            self.resume = self.phase;
            self.remeasured_at = t.now;
            return self.enter(Phase::Remeasure, t.now, Why::BaseStale);
        }
        // 送达跟不上放行：瓶颈满了（浅缓冲）或者被限速器丢包，排队起不来，只看排队看不出
        let short = sent >= SHORTFALL_MIN_BYTES
            && sent.saturating_sub(lost).saturating_mul(1000)
                < sent.saturating_mul(SHORTFALL_PERMILLE);
        if short {
            self.short_at = t.now;
            self.ceiling_bps = self.ceiling_now();
            self.rate_bps = self.rate_bps.min(self.ceiling_bps).max(FLOOR_BPS);
            if self.phase != Phase::Capped {
                self.ticks = 1;
                let ceiling_bps = self.ceiling_bps;
                return self.enter(
                    Phase::Capped,
                    t.now,
                    Why::Shortfall {
                        sent,
                        lost,
                        ceiling_bps,
                    },
                );
            }
            return None;
        }
        match self.phase {
            Phase::Start => {
                // 排队到了目标的 1/4 就转稳态：估计比真实排队晚一到两个间隔，每个间隔翻倍，
                // 等到 3/4（LEDBAT++ 的做法）时速率已经是链路的好几倍（2026-12-06 量尺：10M 上翻到 256 Mbps）
                if let Some(queue) = t.queue_us.filter(|q| q.saturating_mul(4) >= t.target_us) {
                    return self.enter(Phase::Steady, t.now, Why::QueueReached { queue_us: queue });
                }
                if t.now.since(self.since) >= START_LIMIT_US {
                    return self.enter(Phase::Steady, t.now, Why::StartLimit);
                }
                let used_bps = mul_div(t.released, 8_000_000, t.elapsed_us);
                let used =
                    used_bps.saturating_mul(1000) >= self.rate_bps.saturating_mul(USED_PERMILLE);
                if t.queue_us.is_some() && used {
                    self.rate_bps = self.rate_bps.saturating_mul(2).min(MAX_BPS);
                }
                None
            }
            Phase::Steady => {
                self.follow_queue(t);
                None
            }
            Phase::Capped => {
                self.ceiling_bps = self.ceiling_now();
                self.follow_queue(t);
                // 按排队调出来的速率不远超封顶值：封顶撤掉时从这里接着走
                self.rate_bps = self
                    .rate_bps
                    .min(mul_div(self.ceiling_bps, PROBE_PERMILLE, 1000))
                    .max(FLOOR_BPS);
                if t.now.since(self.short_at) >= CAPPED_HOLD_US {
                    self.ceiling_bps = MAX_BPS;
                    return self.enter(Phase::Steady, t.now, Why::NoShortfall);
                }
                None
            }
            Phase::Remeasure => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1000;

    #[test]
    fn nothing_is_known_before_the_first_sample() {
        let (base, recent) = (BaseHistory::new(), RecentFilter::new());
        assert_eq!(
            (base.base_us(), recent.current_us(), recent.queue_us(&base)),
            (None, None, None)
        );
        assert_eq!(base.window_us(), FILTER_MAX_US);
        assert_eq!(base.near_at(), None);
    }

    #[test]
    fn queue_is_the_filtered_current_minus_the_base() {
        let (mut base, mut recent) = (BaseHistory::new(), RecentFilter::new());
        let mut add = |t: u64, rtt: u64| {
            base.add(Time::from_millis(t), rtt);
            recent.add(Time::from_millis(t), rtt, base.window_us());
        };
        add(0, 50 * MS);
        // 排队涨上去：窗口（50 ms）过了以后当前值是新的最小
        for t in (10..=70).step_by(10) {
            add(t, 80 * MS);
        }
        // 单个偏大的样本（对方推迟确认）被窗口里更小的盖住
        add(75, 105 * MS);
        assert_eq!(base.window_us(), 50 * MS);
        assert_eq!(recent.current_us(), Some(80 * MS));
        assert_eq!(recent.queue_us(&base), Some(30 * MS));
    }

    #[test]
    fn the_filter_window_is_one_base_rtt_within_limits() {
        let mut short = BaseHistory::new();
        short.add(Time::ZERO, 2 * MS);
        assert_eq!(short.window_us(), FILTER_MIN_US);
        let mut long = BaseHistory::new();
        long.add(Time::ZERO, 600 * MS);
        assert_eq!(long.window_us(), FILTER_MAX_US);
    }

    #[test]
    fn the_base_keeps_ten_minute_minima_and_forgets_older_ones() {
        let mut q = BaseHistory::new();
        q.add(Time::from_millis(1_000), 40 * MS);
        // 之后 9 分钟一直排着队（往返 90 ms）：基准还是 40，不会漂上去
        for minute in 1..10u64 {
            q.add(Time(minute * MINUTE_US), 90 * MS);
        }
        assert_eq!(q.base_us(), Some(40 * MS));
        // 第 11 分钟：最早那一分钟出了历史，基准换成剩下的最小
        q.add(Time(10 * MINUTE_US), 90 * MS);
        assert_eq!(q.base_us(), Some(90 * MS));
        // 同一分钟里只留最小
        q.add(Time(10 * MINUTE_US + 1), 70 * MS);
        q.add(Time(10 * MINUTE_US + 2), 95 * MS);
        assert_eq!(q.base_us(), Some(70 * MS));
        // 中间空了很久：旧的分钟全部过期
        q.add(Time(100 * MINUTE_US), 30 * MS);
        assert_eq!(q.base_us(), Some(30 * MS));
        assert_eq!(q.minutes.len(), 1);
    }

    #[test]
    fn samples_near_the_base_are_remembered() {
        let mut q = BaseHistory::new();
        q.add(Time::from_millis(1), 50 * MS);
        assert_eq!(q.near_at(), Some(Time::from_millis(1)));
        // 排着队的样本不算
        q.add(Time::from_millis(2), 50 * MS + NEAR_BASE_US + 1);
        assert_eq!(q.near_at(), Some(Time::from_millis(1)));
        q.add(Time::from_millis(3), 50 * MS + NEAR_BASE_US);
        assert_eq!(q.near_at(), Some(Time::from_millis(3)));
    }

    #[test]
    fn the_bucket_paces_and_owes_at_most_what_was_taken() {
        // 8 Mbps = 1 字节每微秒；桶深 5 ms = 5000 字节
        let mut b = TokenBucket::new(Time::ZERO, 8_000_000);
        assert_eq!(b.rate_bps(), 8_000_000);
        assert_eq!(b.take(Time::ZERO, 5_000), 0);
        assert_eq!(b.take(Time::ZERO, 1_000), 1_000);
        // 等够了再放
        assert_eq!(b.take(Time(1_000), 2_000), 2_000);
        // 闲了很久也只攒满一个桶
        assert_eq!(b.take(Time(1_000_000), 6_000), 1_000);
        // 改速率：之前的按旧速率结算，之后按新的
        let mut c = TokenBucket::new(Time::ZERO, 8_000_000);
        c.take(Time::ZERO, 5_000);
        c.set_rate(Time(2_000), 16_000_000);
        assert_eq!(c.take(Time(2_000), 4_000), 1_000);
        // 速率很低时桶至少一个包深
        let slow = TokenBucket::new(Time::ZERO, 0);
        assert_eq!(slow.rate_bps(), 1);
        let mut floor = TokenBucket::new(Time::ZERO, FLOOR_BPS);
        assert_eq!(floor.take(Time::ZERO, 1_500), 0);
    }

    #[test]
    fn the_chunk_is_five_ms_of_rate_within_limits() {
        let at = |bps| TokenBucket::new(Time::ZERO, bps).chunk(65_536);
        assert_eq!(at(8_000_000), 5_000);
        assert_eq!(at(FLOOR_BPS), MIN_CHUNK);
        assert_eq!(at(1_000_000_000), 65_536);
        assert_eq!(
            TokenBucket::new(Time::ZERO, 8_000_000).chunk(100),
            MIN_CHUNK
        );
    }

    #[test]
    fn the_send_window_holds_one_base_rtt_plus_the_target() {
        // 50 Mbps、基准 50 ms、目标 40 ms：(50 + 40 + 5) ms 的量
        assert_eq!(send_window(50_000_000, 50 * MS, TARGET_ALONE_US), 593_750);
        // 很慢时也留下限
        assert_eq!(
            send_window(FLOOR_BPS, 20 * MS, TARGET_LOW_US),
            MIN_SEND_WINDOW
        );
        assert_eq!(send_window(u64::MAX, u64::MAX, 1), u64::MAX);
    }

    /// 一个按速率放行、没有丢包的间隔。
    fn tick(now: u64, queue: Option<u64>, rate_bps: u64) -> Tick {
        let released = mul_div(rate_bps, 50 * MS, 8_000_000);
        Tick {
            now: Time::from_millis(now),
            elapsed_us: 50 * MS,
            queue_us: queue,
            target_us: TARGET_ALONE_US,
            base_us: 50 * MS,
            released,
            wire_sent: released,
            wire_lost: 0,
            near_base_at: Some(Time::from_millis(now)),
        }
    }

    #[test]
    fn start_doubles_until_the_queue_nears_the_target() {
        let mut c = RateControl::new(Time::ZERO);
        assert_eq!((c.phase(), c.rate_bps()), (Phase::Start, START_BPS));
        // 还没有往返样本：不翻倍
        assert_eq!(c.on_tick(&tick(50, None, START_BPS)), None);
        assert_eq!(c.rate_bps(), START_BPS);
        assert_eq!(c.on_tick(&tick(100, Some(0), START_BPS)), None);
        assert_eq!(c.rate_bps(), 2 * START_BPS);
        // 应用受限（只放行了一点）：不翻倍
        let mut idle = tick(150, Some(0), START_BPS / 4);
        idle.wire_sent = 0;
        assert_eq!(c.on_tick(&idle), None);
        assert_eq!(c.rate_bps(), 2 * START_BPS);
        // 排队还不到目标的 1/4：接着翻倍
        let below = TARGET_ALONE_US / 4 - 1;
        assert_eq!(c.on_tick(&tick(200, Some(below), 2 * START_BPS)), None);
        assert_eq!(c.rate_bps(), 4 * START_BPS);
        let change = c.on_tick(&tick(250, Some(TARGET_ALONE_US / 4), 4 * START_BPS));
        assert_eq!(
            change,
            Some(Change {
                from: Phase::Start,
                to: Phase::Steady,
                why: Why::QueueReached {
                    queue_us: TARGET_ALONE_US / 4
                },
                rate_bps: 4 * START_BPS,
            })
        );
        assert_eq!(Phase::Steady.name(), "稳态");
    }

    #[test]
    fn start_gives_up_after_its_time_limit() {
        let mut c = RateControl::new(Time::ZERO);
        let mut idle = tick(START_LIMIT_US / MS, Some(0), 0);
        idle.wire_sent = 0;
        let change = c.on_tick(&idle);
        assert_eq!(
            change.map(|c| (c.to, c.why)),
            Some((Phase::Steady, Why::StartLimit))
        );
    }

    /// 走到稳态，速率 `bps`。
    fn steady(bps: u64) -> RateControl {
        let mut c = RateControl::new(Time::ZERO);
        c.on_tick(&tick(50, Some(TARGET_ALONE_US), START_BPS));
        c.rate_bps = bps;
        assert_eq!(c.phase(), Phase::Steady);
        c
    }

    #[test]
    fn steady_follows_the_queue_towards_the_target() {
        let mut c = steady(80_000_000);
        // 基准 50 ms、目标 40 ms：窗口往 (50 + 40) ÷ (50 + 排队) 挪 1/4
        // 队列空：90/50，挪 1/4 是加 20%
        c.on_tick(&tick(100, Some(0), 80_000_000));
        assert_eq!(c.rate_bps(), 96_000_000);
        // 低一半：90/70
        c.on_tick(&tick(150, Some(TARGET_ALONE_US / 2), 96_000_000));
        assert_eq!(c.rate_bps(), 102_857_142);
        // 正好在目标：不动
        c.on_tick(&tick(200, Some(TARGET_ALONE_US), 102_857_142));
        assert_eq!(c.rate_bps(), 102_857_142);
        // 超出目标一半：90/110
        c.on_tick(&tick(250, Some(TARGET_ALONE_US * 3 / 2), 102_857_142));
        assert_eq!(c.rate_bps(), 98_181_818);
        // 超出很多：90/250，挪 1/4
        c.on_tick(&tick(300, Some(TARGET_ALONE_US * 5), 98_181_818));
        assert_eq!(c.rate_bps(), 82_472_728);
        // 没有估计：不动
        c.on_tick(&tick(350, None, 82_472_728));
        assert_eq!(c.rate_bps(), 82_472_728);
        // 应用受限：不加速
        c.on_tick(&tick(400, Some(0), 1_000_000));
        assert_eq!(c.rate_bps(), 82_472_728);
        // 只用了六成（QUIC 自己的拥塞窗口卡住了）：也不加速
        c.on_tick(&tick(425, Some(0), 82_472_728 * 6 / 10));
        assert_eq!(c.rate_bps(), 82_472_728);
        // 基准很短（局域网）：一次最多加一半
        let mut lan = tick(450, Some(0), 82_472_728);
        lan.base_us = MS;
        c.on_tick(&lan);
        assert_eq!(c.rate_bps(), 123_709_092);
        // 再低也不低于下限
        let mut low = steady(FLOOR_BPS);
        low.on_tick(&tick(100, Some(TARGET_ALONE_US * 3), FLOOR_BPS));
        assert_eq!(low.rate_bps(), FLOOR_BPS);
    }

    /// 发出 `sent`、丢了 `lost` 字节的间隔（放行同样多）。
    fn lossy(now: u64, sent: u64, lost: u64) -> Tick {
        Tick {
            wire_sent: sent,
            wire_lost: lost,
            released: sent,
            ..tick(now, Some(5 * MS), 0)
        }
    }

    #[test]
    fn the_window_and_the_pace_follow_the_rate() {
        let mut c = RateControl::new(Time::ZERO);
        assert_eq!(
            c.send_window(50 * MS, TARGET_ALONE_US),
            send_window(START_BPS, 50 * MS, TARGET_ALONE_US)
        );
        assert_eq!(c.pace_bps(), START_BPS * 5 / 4);
        c.rate_bps = 40_000_000;
        assert_eq!(
            c.send_window(50 * MS, TARGET_ALONE_US),
            send_window(40_000_000, 50 * MS, TARGET_ALONE_US)
        );
        assert_eq!(c.pace_bps(), 50_000_000);
    }

    #[test]
    fn random_loss_does_not_slow_the_file_down() {
        let mut c = steady(40_000_000);
        // 40 Mbps、50 ms 一个间隔 = 250 KB，丢 1%
        for i in 1..=40 {
            assert_eq!(c.on_tick(&lossy(50 + i * 50, 250_000, 2_500)), None);
        }
        assert_eq!(c.phase(), Phase::Steady);
        assert!(c.rate_bps() > 40_000_000, "{}", c.rate_bps());
    }

    #[test]
    fn a_shortfall_caps_the_rate_at_what_gets_through_and_probes_above_it() {
        let mut c = steady(40_000_000);
        // 链路只能送一半：放行 250 KB、丢 125 KB。合计三个间隔（含走到稳态时那个没丢的小间隔）已经过线
        let change = c.on_tick(&lossy(100, 250_000, 125_000));
        let first = tick(50, None, START_BPS).wire_sent;
        assert_eq!(
            change.map(|c| (c.from, c.to, c.why)),
            Some((
                Phase::Steady,
                Phase::Capped,
                Why::Shortfall {
                    sent: 250_000 + first,
                    lost: 125_000,
                    ceiling_bps: c.ceiling_bps,
                }
            ))
        );
        // 封顶值是送达的量：（放行 × 送达比例）÷ 时长
        let delivered = mul_div(250_000 + first, 125_000 + first, 250_000 + first);
        assert_eq!(c.ceiling_bps, mul_div(delivered, 8_000_000, 100 * MS));
        assert_eq!(c.rate_bps(), c.ceiling_bps);
        // 封顶以后又跟不上：只更新，不再转移
        assert_eq!(c.on_tick(&lossy(150, 250_000, 200_000)), None);
        // 不丢了：每 8 个间隔往上探一次（1.25 倍），其余不超过封顶值
        let mut probed = 0;
        for i in 1..=16 {
            let rate = c.rate_bps();
            assert_eq!(
                c.on_tick(&lossy(150 + i * 50, mul_div(rate, 50 * MS, 8_000_000), 0)),
                None
            );
            assert!(c.rate_bps() <= c.ceiling_bps * 5 / 4);
            if c.rate_bps() > c.ceiling_bps {
                probed += 1;
            }
        }
        assert_eq!(probed, 2);
        // 10 秒没再跟不上：回到稳态，封顶撤掉
        let mut last = None;
        for i in 1..=200 {
            last = c.on_tick(&lossy(1_000 + i * 50, 100_000, 0)).or(last);
        }
        assert_eq!(
            last.map(|c| (c.to, c.why)),
            Some((Phase::Steady, Why::NoShortfall))
        );
        assert_eq!(c.ceiling_bps, MAX_BPS);
    }

    #[test]
    fn a_stale_base_is_remeasured_at_the_floor_then_the_rate_comes_back() {
        let mut c = steady(40_000_000);
        let mut t = tick(
            REMEASURE_AFTER_US / MS + 100,
            Some(TARGET_ALONE_US),
            40_000_000,
        );
        t.near_base_at = Some(Time::from_millis(100));
        let change = c.on_tick(&t);
        assert_eq!(
            change.map(|c| (c.to, c.why, c.rate_bps)),
            Some((Phase::Remeasure, Why::BaseStale, FLOOR_BPS))
        );
        assert_eq!(c.phase().name(), "重测基准");
        // 保持期间不动
        t.now = t.now.plus(REMEASURE_HOLD_US / 2);
        assert_eq!(c.on_tick(&t), None);
        assert_eq!(c.rate_bps(), FLOOR_BPS);
        t.now = t.now.plus(REMEASURE_HOLD_US);
        let back = c.on_tick(&t);
        assert_eq!(
            back.map(|c| (c.to, c.why, c.rate_bps)),
            Some((Phase::Steady, Why::Remeasured, 40_000_000))
        );
        // 重测也没量到基准：不马上再测，隔一分钟
        t.now = t.now.plus(REMEASURE_HOLD_US);
        assert_eq!(c.on_tick(&t), None);
        t.now = t.now.plus(REMEASURE_AFTER_US);
        assert_eq!(c.on_tick(&t).map(|c| c.why), Some(Why::BaseStale));
        // 一直没有任何样本：从建立时起算
        let mut fresh = steady(40_000_000);
        let mut never = tick(REMEASURE_AFTER_US / MS, Some(0), 40_000_000);
        never.near_base_at = None;
        assert_eq!(fresh.on_tick(&never).map(|c| c.why), Some(Why::BaseStale));
    }
}
