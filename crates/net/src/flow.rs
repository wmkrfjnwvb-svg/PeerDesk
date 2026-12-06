//! 画面、终端、文件三条连接之间的限速（F4，`docs/research/F4-flow-control.md`）：被控端这一侧。
//!
//! - [`Budget`]：每个进程一个，按（对端指纹，对端 IP）分出 [`PeerPath`]：同一对端、同一路径的连接共用基准往返
//!   （[`BaseHistory`]）和“终端最近有没有输出”（[`Activity`]）。
//! - 文件连接（[`control_files`]）：每 [`POLL`] 读一次往返，每个调速间隔按 [`RateControl`] 定速率，
//!   交给 [`Pacer`]；文件的发送端（`files::send_checked`）每条消息先向它要令牌。QUIC 的发送窗口同时设成
//!   [`RateControl::send_window`]：写进 QUIC 还没确认的不超过送达的量 × (基准 + 目标)，速率冲过了链路也排不长，
//!   降速马上生效。
//! - 终端连接（[`watch_terminal`]）：只喂基准，不限速（量小，自己有确认流控）。
//!
//! 往返样本：quinn 只给平滑往返（RFC 9002 §5.3：每个样本 smoothed = 7/8 smoothed + 1/8 adjusted，adjusted 已经
//! 减掉对方报告的确认延迟）。两次读之间只收到一个确认时，由前后两个平滑值反推出这个样本（[`Sampler`]）；
//! 收到好几个时用平滑值本身（这时确认很密，平滑值的滞后只有几毫秒）。平滑值滞后约 8 个样本，
//! 速率低时（下限 256 kbps 约 13 个确认每秒）会滞后半秒以上，重测基准就量不到真实的最小值。

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use peerdesk_core::flow::{
    BaseHistory, Change, RateControl, RecentFilter, Tick, TokenBucket, Why, START_BPS,
    TARGET_ALONE_US, TARGET_LOW_US,
};
use peerdesk_core::Time;

use crate::identity::Fingerprint;
use crate::node::{process_now, FlowStats, Link};

/// 多久读一次往返。
pub const POLL: Duration = Duration::from_millis(5);

/// 多久写一行测量日志（这一秒有流量时才写）。
const REPORT_EVERY_US: u64 = 1_000_000;

/// 终端多久之内有输出算“在用”（文件的排队目标降到 [`TARGET_LOW_US`]）。
pub const TERMINAL_ACTIVE_US: u64 = 1_000_000;

/// 最近一次活动的时刻（进程时间）。终端写输出时记一下，文件的控制器据此降低排队目标。
#[derive(Debug, Clone, Default)]
pub struct Activity(Arc<AtomicU64>);

impl Activity {
    /// 在 `now` 有活动。
    pub fn touch(&self, now: Time) {
        // 存 +1：0 表示从来没有
        self.0
            .store(now.micros().saturating_add(1), Ordering::Relaxed);
    }

    /// `now` 往前 `us` 微秒之内有过活动。
    #[must_use]
    pub fn within(&self, now: Time, us: u64) -> bool {
        match self.0.load(Ordering::Relaxed) {
            0 => false,
            at => now.since(Time(at - 1)) <= us,
        }
    }
}

/// 同一对端、同一路径上的连接共用的状态。
#[derive(Debug, Default)]
pub struct PeerPath {
    base: Mutex<BaseHistory>,
    terminal: Activity,
}

impl PeerPath {
    /// 在 `now` 量到一个往返样本（任何一条连接的都算）。
    pub fn add_sample(&self, now: Time, rtt_us: u64) {
        self.base
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add(now, rtt_us);
    }

    /// 基准往返的历史（拷贝，最多 10 个数）。
    #[must_use]
    pub fn base(&self) -> BaseHistory {
        self.base
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 终端的活动（终端服务写输出时记）。
    #[must_use]
    pub const fn terminal(&self) -> &Activity {
        &self.terminal
    }

    /// 文件现在的排队目标：终端最近 1 秒有输出时低，否则高。
    #[must_use]
    pub fn target_us(&self, now: Time) -> u64 {
        if self.terminal.within(now, TERMINAL_ACTIVE_US) {
            TARGET_LOW_US
        } else {
            TARGET_ALONE_US
        }
    }
}

/// 每个进程一个：按（对端指纹，对端 IP）分出 [`PeerPath`]。所有连接都断了，那一项自动消失。
///
/// 按 IP 不按端口：控制端的画面、终端、文件各用一个端口，路上是同一个瓶颈（RFC 8699 §5.1 只把同一个五元组当成
/// 已知的共享瓶颈；端口不同、地址相同的走不同瓶颈的情况很少，代价也只是基准偏低一点、多让一点）。
#[derive(Debug, Default)]
pub struct Budget {
    paths: Mutex<Vec<(Fingerprint, IpAddr, Weak<PeerPath>)>>,
}

impl Budget {
    /// 这个对端、这个 IP 的共用状态（没有就建一个）。
    #[must_use]
    pub fn path(&self, peer: &Fingerprint, ip: IpAddr) -> Arc<PeerPath> {
        let mut paths = self.paths.lock().unwrap_or_else(PoisonError::into_inner);
        paths.retain(|(_, _, p)| p.strong_count() > 0);
        if let Some(found) = paths
            .iter()
            .filter(|(f, i, _)| f == peer && *i == ip)
            .find_map(|(_, _, p)| p.upgrade())
        {
            return found;
        }
        let path = Arc::new(PeerPath::default());
        paths.push((*peer, ip, Arc::downgrade(&path)));
        path
    }
}

/// 文件发送端的放行（令牌桶，速率由 [`control_files`] 定）。同一条连接上的几个传输共用一个。
#[derive(Debug)]
pub struct Pacer {
    bucket: Mutex<TokenBucket>,
    released: AtomicU64,
}

impl Default for Pacer {
    fn default() -> Self {
        Self::new(START_BPS)
    }
}

impl Pacer {
    /// 从 `rate_bps` 开始。
    #[must_use]
    pub fn new(rate_bps: u64) -> Self {
        Self {
            bucket: Mutex::new(TokenBucket::new(process_now(), rate_bps)),
            released: AtomicU64::new(0),
        }
    }

    fn bucket(&self) -> std::sync::MutexGuard<'_, TokenBucket> {
        self.bucket.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 一条消息最多带多少字节的数据（5 ms 的量，见 [`TokenBucket::chunk`]）。
    #[must_use]
    pub fn chunk(&self) -> usize {
        self.bucket().chunk(peerdesk_core::file::MAX_CHUNK)
    }

    /// 要发 `bytes` 字节：等到令牌够了再返回。
    pub async fn wait_for(&self, bytes: usize) {
        let wait = self.bucket().take(process_now(), bytes);
        self.released
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
        if wait > 0 {
            tokio::time::sleep(Duration::from_micros(wait)).await;
        }
    }

    /// 一共放行了多少字节。
    #[must_use]
    pub fn released(&self) -> u64 {
        self.released.load(Ordering::Relaxed)
    }

    /// 改速率。
    pub fn set_rate(&self, rate_bps: u64) {
        self.bucket().set_rate(process_now(), rate_bps);
    }

    /// 当前速率（比特每秒）。
    #[must_use]
    pub fn rate_bps(&self) -> u64 {
        self.bucket().rate_bps()
    }
}

/// 从 quinn 的平滑往返里取样本（见模块说明）。
#[derive(Debug, Clone, Copy, Default)]
struct Sampler {
    acks: u64,
    srtt_ns: u64,
}

impl Sampler {
    fn new(stats: &FlowStats) -> Self {
        Self {
            acks: stats.acks_received,
            srtt_ns: duration_ns(stats.srtt),
        }
    }

    /// 读一次：这次读之间有确认就交出一个样本（微秒）。
    fn poll(&mut self, stats: &FlowStats) -> Option<u64> {
        let acks = stats.acks_received.saturating_sub(self.acks);
        let (before, now) = (self.srtt_ns, duration_ns(stats.srtt));
        self.acks = stats.acks_received;
        self.srtt_ns = now;
        let sample_ns = match acks {
            0 => return None,
            // 只有一个确认：smoothed' = (7 × smoothed + 样本) ÷ 8，反推出样本
            1 => now
                .saturating_mul(8)
                .saturating_sub(before.saturating_mul(7)),
            _ => now,
        };
        Some(sample_ns / 1000)
    }
}

fn duration_ns(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// 一秒的样本（微秒）的汇总：中位、p95、最大。
fn spread(values: &mut [u64]) -> (u64, u64, u64) {
    values.sort_unstable();
    let at = |pct: usize| {
        let rank = values.len().saturating_mul(pct).div_ceil(100);
        values.get(rank.saturating_sub(1)).copied().unwrap_or(0)
    };
    (at(50), at(95), values.last().copied().unwrap_or(0))
}

/// 微秒写成带一位小数的毫秒。
fn ms(us: u64) -> String {
    format!("{}.{}", us / 1000, us % 1000 / 100)
}

/// 一秒的测量写成一行：哪条连接（`what`），原始的“往返 − 基准”和过滤后的排队估计，各自的中位、p95、最大（毫秒）。
fn report_line(what: &str, base_us: u64, raw: &mut [u64], filtered: &mut [u64]) -> String {
    let n = raw.len();
    let (r50, r95, rmax) = spread(raw);
    let (f50, f95, fmax) = spread(filtered);
    format!(
        "流控测量（{what}）：往返样本 {n} 个，基准 {} ms；往返−基准 中位 {} p95 {} 最大 {} ms；\
         排队估计 中位 {} p95 {} 最大 {} ms",
        ms(base_us),
        ms(r50),
        ms(r95),
        ms(rmax),
        ms(f50),
        ms(f95),
        ms(fmax)
    )
}

/// 一次状态转移写成一行日志。
fn change_line(change: &Change) -> String {
    let why = match change.why {
        Why::QueueReached { queue_us } => format!("排队到了 {} ms", ms(queue_us)),
        Why::StartLimit => "起步到时（一直没用满）".to_owned(),
        Why::Shortfall {
            sent,
            lost,
            ceiling_bps,
        } => format!(
            "送达跟不上放行：最近发出 {sent} 字节丢了 {lost}，链路能送 {} Mbps",
            mbps(ceiling_bps)
        ),
        Why::NoShortfall => "10 秒没再跟不上，撤掉封顶".to_owned(),
        Why::BaseStale => "一分钟没量到基准，降到下限重测".to_owned(),
        Why::Remeasured => "重测完".to_owned(),
    };
    format!(
        "流控（文件）：{} → {}，{why}，速率 {} Mbps",
        change.from.name(),
        change.to.name(),
        mbps(change.rate_bps)
    )
}

/// 比特每秒写成带一位小数的 Mbps。
fn mbps(bps: u64) -> String {
    format!("{}.{}", bps / 1_000_000, bps % 1_000_000 / 100_000)
}

/// 一秒的测量（写日志用）。
#[derive(Debug, Default)]
struct Second {
    raw: Vec<u64>,
    filtered: Vec<u64>,
}

impl Second {
    fn add(&mut self, rtt_us: u64, base: &BaseHistory, recent: &RecentFilter) {
        if let (Some(b), Some(q)) = (base.base_us(), recent.queue_us(base)) {
            self.raw.push(rtt_us.saturating_sub(b));
            self.filtered.push(q);
        }
    }

    /// 写一行（有流量时）并清空。
    fn flush(&mut self, what: &str, base: &BaseHistory, busy: bool, tail: &str) {
        if let (true, Some(b)) = (busy, base.base_us()) {
            crate::note!(
                info,
                "{}{tail}",
                report_line(what, b, &mut self.raw, &mut self.filtered)
            );
        }
        self.raw.clear();
        self.filtered.clear();
    }
}

/// 文件连接的速率控制：一直跑到连接结束（由调用方中止任务）。
pub async fn control_files(link: Arc<Link>, path: Arc<PeerPath>, pacer: Arc<Pacer>) {
    let start = process_now();
    let mut ctl = RateControl::new(start);
    // 基准往返：还没有样本时用握手量到的往返
    let base_of = |base: &BaseHistory, stats: &FlowStats| {
        base.base_us()
            .unwrap_or_else(|| u64::try_from(stats.srtt.as_micros()).unwrap_or(u64::MAX))
    };
    // 速率定发送窗口（窗口定排队），放行比窗口稍快，只是把包摊开
    let apply = |ctl: &RateControl, base_us: u64, now: Time| {
        pacer.set_rate(ctl.pace_bps());
        link.set_send_window(ctl.send_window(base_us, path.target_us(now)));
    };
    let mut recent = RecentFilter::new();
    let mut last = link.flow_stats();
    apply(&ctl, base_of(&path.base(), &last), start);
    let mut sampler = Sampler::new(&last);
    let (mut step_at, mut released) = (start, pacer.released());
    let mut next_report = start.plus(REPORT_EVERY_US);
    let mut second = Second::default();
    let mut released_this_second = released;
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let now = process_now();
        let stats = link.flow_stats();
        if let Some(rtt) = sampler.poll(&stats) {
            path.add_sample(now, rtt);
            let base = path.base();
            recent.add(now, rtt, base.window_us());
            second.add(rtt, &base, &recent);
        }
        let base = path.base();
        if now.since(step_at) >= base.window_us() {
            let total = pacer.released();
            let base_us = base_of(&base, &stats);
            let t = Tick {
                now,
                elapsed_us: now.since(step_at),
                queue_us: recent.queue_us(&base),
                target_us: path.target_us(now),
                base_us,
                released: total.saturating_sub(released),
                wire_sent: stats.wire_sent.saturating_sub(last.wire_sent),
                wire_lost: stats.lost_bytes.saturating_sub(last.lost_bytes),
                near_base_at: base.near_at(),
            };
            if let Some(change) = ctl.on_tick(&t) {
                crate::note!(info, "{}", change_line(&change));
            }
            apply(&ctl, base_us, now);
            (step_at, released, last) = (now, total, stats);
        }
        if now >= next_report {
            next_report = next_report.plus(REPORT_EVERY_US);
            let total = pacer.released();
            let tail = format!(
                "；速率 {} Mbps（{}）",
                mbps(ctl.rate_bps()),
                ctl.phase().name()
            );
            second.flush("文件", &base, total != released_this_second, &tail);
            released_this_second = total;
        }
    }
}

/// 终端连接：往返样本喂给共用的基准（不限速），终端在用的那一秒写一行测量。
pub async fn watch_terminal(link: Arc<Link>, path: Arc<PeerPath>) {
    let mut recent = RecentFilter::new();
    let mut sampler = Sampler::new(&link.flow_stats());
    let mut next_report = process_now().plus(REPORT_EVERY_US);
    let mut second = Second::default();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let now = process_now();
        if let Some(rtt) = sampler.poll(&link.flow_stats()) {
            path.add_sample(now, rtt);
            let base = path.base();
            recent.add(now, rtt, base.window_us());
            second.add(rtt, &base, &recent);
        }
        if now >= next_report {
            next_report = next_report.plus(REPORT_EVERY_US);
            let busy = path.terminal().within(now, REPORT_EVERY_US);
            second.flush("终端", &path.base(), busy, "");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::flow::Phase;

    #[test]
    fn a_second_is_summarised_in_tenths_of_ms() {
        let mut raw = vec![3_000, 1_000, 25_000, 2_000];
        let mut filtered = vec![1_000, 1_000, 1_500, 900];
        assert_eq!(
            report_line("文件", 40_250, &mut raw, &mut filtered),
            "流控测量（文件）：往返样本 4 个，基准 40.2 ms；往返−基准 中位 2.0 p95 25.0 最大 25.0 ms；\
             排队估计 中位 1.0 p95 1.5 最大 1.5 ms"
        );
        assert_eq!(spread(&mut []), (0, 0, 0));
    }

    fn stats(acks: u64, srtt_us: u64) -> FlowStats {
        FlowStats {
            srtt: Duration::from_micros(srtt_us),
            acks_received: acks,
            ..FlowStats::default()
        }
    }

    #[test]
    fn one_ack_between_reads_gives_back_the_exact_sample() {
        let mut s = Sampler::new(&stats(10, 40_000));
        // 没有新确认：没有样本
        assert_eq!(s.poll(&stats(10, 40_000)), None);
        // 一个确认，样本 80 ms：平滑值 = (7 × 40 + 80) ÷ 8 = 45 ms
        assert_eq!(s.poll(&stats(11, 45_000)), Some(80_000));
        // 样本比平滑值小也反推得出
        assert_eq!(s.poll(&stats(12, 40_000)), Some(5_000));
        // 好几个确认：用平滑值
        assert_eq!(s.poll(&stats(20, 42_000)), Some(42_000));
    }

    #[test]
    fn activity_is_remembered_for_a_while() {
        let a = Activity::default();
        assert!(!a.within(Time::ZERO, TERMINAL_ACTIVE_US));
        a.touch(Time::from_millis(500));
        assert!(a.within(Time::from_millis(1_500), TERMINAL_ACTIVE_US));
        assert!(!a.within(Time::from_millis(1_501), TERMINAL_ACTIVE_US));
        // 两个句柄是同一个
        let path = PeerPath::default();
        assert_eq!(path.target_us(Time::ZERO), TARGET_ALONE_US);
        path.terminal().clone().touch(Time::from_millis(10));
        assert_eq!(path.target_us(Time::from_millis(20)), TARGET_LOW_US);
    }

    #[test]
    fn connections_to_the_same_peer_and_ip_share_a_path() {
        let budget = Budget::default();
        let (a, b) = ([1u8; 32], [2u8; 32]);
        let ip: IpAddr = [192, 0, 2, 1].into();
        let one = budget.path(&a, ip);
        let same = budget.path(&a, ip);
        assert!(Arc::ptr_eq(&one, &same));
        assert!(!Arc::ptr_eq(&one, &budget.path(&b, ip)));
        assert!(!Arc::ptr_eq(&one, &budget.path(&a, [192, 0, 2, 2].into())));
        one.add_sample(Time::ZERO, 30_000);
        assert_eq!(same.base().base_us(), Some(30_000));
        // 都断了：下次是新的
        drop((one, same));
        assert_eq!(budget.path(&a, ip).base().base_us(), None);
    }

    #[test]
    fn a_change_is_written_with_its_reason() {
        let line = |why| {
            change_line(&Change {
                from: Phase::Steady,
                to: Phase::Capped,
                why,
                rate_bps: 12_345_678,
            })
        };
        assert_eq!(
            line(Why::Shortfall {
                sent: 100,
                lost: 30,
                ceiling_bps: 9_900_000
            }),
            "流控（文件）：稳态 → 封顶，送达跟不上放行：最近发出 100 字节丢了 30，链路能送 9.9 Mbps，速率 12.3 Mbps"
        );
        for why in [
            Why::QueueReached { queue_us: 31_000 },
            Why::StartLimit,
            Why::NoShortfall,
            Why::BaseStale,
            Why::Remeasured,
        ] {
            assert!(line(why).starts_with("流控（文件）：稳态 → 封顶，"));
        }
    }

    #[tokio::test]
    async fn the_pacer_spaces_out_what_it_releases() {
        // 8 Mbps：1 字节每微秒，桶深 5000 字节
        let pacer = Pacer::new(8_000_000);
        assert_eq!((pacer.rate_bps(), pacer.chunk()), (8_000_000, 5_000));
        let started = std::time::Instant::now();
        for _ in 0..4 {
            pacer.wait_for(5_000).await;
        }
        // 第一块用桶里的，后面三块各等 5 ms
        assert!(
            started.elapsed() >= Duration::from_millis(14),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(pacer.released(), 20_000);
        pacer.set_rate(16_000_000);
        assert_eq!(pacer.rate_bps(), 16_000_000);
        assert_eq!(Pacer::default().rate_bps(), START_BPS);
    }
}
