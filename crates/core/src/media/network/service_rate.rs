//! 只在长时间密集丢包、低排队时估算限速器的持续放行量。
//! 使用真实交网与逐包回报，包含校验、重传及探测。达不到证据门槛就不干预。
//!
//! “持续放行量”量的是丢包期间的送达速率。固定比例的随机丢包（无线、跨网）也满足“密集丢包、不排队”，
//! 这时量到的只是应用自己发了多少，不是链路能过多少：2027-01-01 实机丢包 20%，24 万字节的帧按它发了 1.2 秒。
//! 两者用 [`Fates::cause`] 分开：限速器桶里有余额就不丢、没余额就一定丢，随机丢包不管有没有余额都一样。
use crate::cc::report::{PacketResult, SentPacket};
use crate::pacer::FrameLimit;
use crate::time::Time;
use std::collections::VecDeque;

#[derive(Clone, Copy)]
struct Loss {
    sent: Time,
    delivered: u64,
    total_before: u64,
    total_after: u64,
}

#[derive(Default)]
struct Report {
    at: Time,
    missing: usize,
    lost_bytes: u64,
    total: u64,
    // 接收时钟的偏移在正反向时差之和中抵消。
    clocks: Option<(i128, i128)>,
}

#[derive(Default)]
pub(super) struct ServiceRate {
    since: Time,
    // 只由已经送达的分段大帧启动，后续小帧不能续期。
    follow: Option<(Time, u64)>,
    last: Option<(u32, Time)>,
    offered: VecDeque<(Time, u32)>,
    delivered: VecDeque<(Time, u32)>,
    losses: VecDeque<Loss>,
    total: u64,
    received: u64,
    reports: VecDeque<Report>,
    queues: VecDeque<(Time, u32)>,
    dense: VecDeque<(Time, u64)>,
    /// 最近几秒每个包的发出时刻、大小、丢没丢（见 [`Self::judge`]）。
    fates: VecDeque<(Time, u32, bool)>,
    latest: Option<(Time, u64)>,
    pressure: Option<Time>,
}

/// 看多久以内的包来分辨丢包的原因。
const FATES_US: u64 = 5_000_000;
/// 算“一定有余额”时，假设限速器的桶只有这么深（四个包）。真实的限速器都比它深。
const SHALLOW_BYTES: u64 = 4_800;
/// 算“一定没余额”时，刚丢过包的桶里最多还剩这么多（两个包），路上抖动最多多回填这么久。
const LEFT_BYTES: u64 = 2_400;
const LEFT_US: u64 = 5_000;
/// 一类包至少看到这么多个，才用它下结论。
const MIN_FATES: u64 = 20;
/// 和发送速率无关的丢包至少这么多个，才算随机丢包。
const MIN_BASE_LOST: u64 = 3;

/// 一类包丢了几个、共几个。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::media) struct Tally {
    pub lost: u64,
    pub all: u64,
}

impl Tally {
    fn add(&mut self, lost: bool) {
        self.all += 1;
        self.lost += u64::from(lost);
    }

    const fn plus(self, other: Self) -> Self {
        Self {
            lost: self.lost + other.lost,
            all: self.all + other.all,
        }
    }
}

/// 假设真有这样一个限速器，最近的包按它该不该丢分的账。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::media) struct Fates {
    /// 桶里一定有余额，不该丢。
    pub funded: Tally,
    /// 桶里一定没余额，必须丢。
    pub broke: Tally,
    /// 说不准。
    pub unsure: Tally,
}

/// 密集丢包是谁造成的。每次要给大帧分段时重新判断，证据只用最近 [`FATES_US`]，换路径清空。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::media) enum Cause {
    /// 两类包都太少，分不出来。照旧按限速器处理。
    Unproven,
    /// 丢包跟着发送速率走，是限速器。
    Limiter,
    /// 丢包和发送速率无关，量到的速率只是自己发了多少，不是链路的上限。
    Random,
}

impl Fates {
    /// 先估和发送速率无关的那部分丢包：有余额的包丢了多少；没余额的包多半也过去了，说明前面那个包不是限速器丢的，
    /// 它们也算进来。其余的包丢得不到它的两倍，丢包就和发送速率无关。限速器叠加随机丢包时其余的丢得明显更多，仍判限速器。
    pub(in crate::media) const fn cause(&self) -> Cause {
        let Self {
            funded,
            broke,
            unsure,
        } = *self;
        let passed = broke.all >= MIN_FATES && broke.lost.saturating_mul(2) < broke.all;
        let (base, rest) = if passed {
            (funded.plus(broke), unsure)
        } else {
            (funded, unsure.plus(broke))
        };
        if base.all < MIN_FATES {
            return Cause::Unproven;
        }
        if base.lost >= MIN_BASE_LOST
            && base.lost.saturating_mul(2).saturating_mul(rest.all)
                >= rest.lost.saturating_mul(base.all)
        {
            Cause::Random
        } else {
            Cause::Limiter
        }
    }
}

// 同时限制时间和条数。接收端可控制报告频率，不能依赖报告周期来限定内存。
fn keep<T>(q: &mut VecDeque<T>, item: T, max: usize, expired: impl Fn(&T) -> bool) {
    while q.len() >= max || q.front().is_some_and(&expired) {
        q.pop_front();
    }
    q.push_back(item);
}

fn median(xs: &[u64]) -> Option<u64> {
    let n = xs.len();
    Some(xs.get(n / 2)?.midpoint(*xs.get(n.saturating_sub(1) / 2)?))
}

/// 两个区间的单位都是 bit/s。突发只用于最初 50 ms，持续估计不包含桶内余额。
pub(in crate::media) struct Bands {
    pub burst: (u64, u64),
    pub sustained: (u64, u64),
    pub fates: Fates,
}

impl Bands {
    pub(in crate::media) fn limit(&self, frame: u32) -> FrameLimit {
        FrameLimit {
            frame,
            head_bytes: self.burst.0 / 160,
            head_bps: center(self.burst.0, self.burst.1),
            tail_bps: center(self.sustained.0, self.sustained.1),
        }
    }
}

impl ServiceRate {
    pub(super) fn change_path(&mut self, now: Time) {
        *self = Self {
            since: now,
            ..Self::default()
        };
    }

    pub(super) fn sent(&mut self, p: SentPacket) {
        keep(&mut self.offered, (p.send_time, p.size), 4096, |x| {
            p.send_time.since(x.0) > 1_000_000
        });
    }

    pub(super) fn report(&mut self, now: Time, packets: &[PacketResult]) {
        let mut report = Report {
            at: now,
            ..Report::default()
        };
        for packet in packets {
            let p = packet.sent;
            let t = p.send_time;
            if t < self.since
                || self.last.is_some_and(|(seq, at)| {
                    t < at || p.seq == seq || p.seq.wrapping_sub(seq) >= 1 << 31
                })
            {
                continue;
            }
            if self.last.is_some_and(|(_, at)| t.since(at) > 80_000) {
                self.losses.clear();
            }
            self.last = Some((p.seq, t));
            let bytes = u64::from(p.size);
            report.total += bytes;
            let fate = (t, p.size, packet.recv_time.is_none());
            keep(&mut self.fates, fate, 8192, |x| t.since(x.0) > FATES_US);
            let before = self.total;
            self.total = self.total.saturating_add(bytes);
            if let Some(arrival) = packet.recv_time {
                self.received = self.received.saturating_add(bytes);
                let fwd = i128::from(arrival.micros()) - i128::from(t.micros());
                let rev = i128::from(now.micros()) - i128::from(arrival.micros());
                let old = report.clocks.unwrap_or((fwd, rev));
                report.clocks = Some((old.0.min(fwd), old.1.min(rev)));
                keep(&mut self.delivered, (t, p.size), 8192, |x| {
                    t.since(x.0) > 6_000_000
                });
            } else {
                report.missing += 1;
                report.lost_bytes += bytes;
                let loss = Loss {
                    sent: t,
                    delivered: self.received,
                    total_before: before,
                    total_after: self.total,
                };
                keep(&mut self.losses, loss, 2048, |x| t.since(x.sent) > 900_000);
            }
        }
        if report.total == 0 {
            return;
        }
        keep(&mut self.reports, report, 512, |x| {
            now.since(x.at) > 3_000_000
        });
        if let Some((_, end)) = self.last {
            while self
                .losses
                .front()
                .is_some_and(|x| end.since(x.sent) > 900_000)
            {
                self.losses.pop_front();
            }
        }
        if let Some(rate) = self.span_rate() {
            self.latest = Some(rate);
        }
    }

    fn span_rate(&self) -> Option<(Time, u64)> {
        let start = self.losses.front()?;
        let end = self.losses.back()?;
        let span = end.sent.since(start.sent);
        let good = end.delivered - start.delivered;
        let total = end.total_after - start.total_before;
        if self.losses.len() < 12
            || span < 150_000
            || good < 6000
            || good.saturating_mul(4) > total.saturating_mul(3)
        {
            return None;
        }
        Some((end.sent, good.saturating_mul(8_000_000) / span))
    }

    fn heavy_loss(&self, now: Time) -> bool {
        let (mut missing, mut lost, mut total) = (0, 0, 0);
        for r in self
            .reports
            .iter()
            .rev()
            .take_while(|r| now.since(r.at) <= 1_200_000)
        {
            if now.since(r.at) <= 1_000_000 {
                missing += r.missing;
            }
            lost += r.lost_bytes;
            total += r.total;
        }
        missing >= 80 && lost * 100 > total * 15
    }

    pub(super) fn observe(&mut self, now: Time, queue: u32) {
        keep(&mut self.queues, (now, queue), 256, |x| {
            now.since(x.0) > 1_000_000
        });
        if let Some((_, rate)) = self.latest.filter(|x| now.since(x.0) <= 2_000_000) {
            keep(&mut self.dense, (now, rate), 512, |x| {
                now.since(x.0) > 5_000_000
            });
            if self.heavy_loss(now) {
                self.pressure = Some(now);
            }
        }
    }

    fn propagation(&self, now: Time) -> Option<u64> {
        let mut recent = self
            .reports
            .iter()
            .rev()
            .filter(|r| now.since(r.at) < 3_000_000 && r.clocks.is_some());
        let last = recent.next()?;
        if now.since(last.at) > 300_000 {
            return None;
        }
        let (f, r) = recent
            .filter_map(|r| r.clocks)
            .fold(last.clocks?, |a, b| (a.0.min(b.0), a.1.min(b.1)));
        u64::try_from((f + r) / 2).ok().filter(|t| *t <= 150_000)
    }

    // 余额以持续速率可占用的微秒表示。假设限速器在近端、中点和远端，三者必须一致。
    fn balance(&self, last: Time, end: Time, rate: u64, depth: u64) -> (u64, u64) {
        let (mut credit, mut offered, mut cursor) = (0_u64, 0, last);
        for &(t, size) in self.offered.iter().filter(|(t, _)| *t > last && *t <= end) {
            credit = credit
                .saturating_add(t.since(cursor))
                .min(depth)
                .saturating_sub(u64::from(size) * 8_000_000 / rate);
            if end.since(t) < 100_000 {
                offered += u64::from(size);
            }
            cursor = t;
        }
        (credit.saturating_add(end.since(cursor)).min(depth), offered)
    }

    fn burst(&self, now: Time, rate: u64, point: u64, stable: bool) -> Option<(u64, u64)> {
        let prop = self.propagation(now)?;
        let last = self.losses.back()?.sent;
        let age = now.since(last);
        if age < prop || age > 1_000_000 || !self.heavy_loss(now) {
            return None;
        }
        let ends = [0, prop / 2, prop].map(|delay| Time(now.micros().saturating_sub(delay)));
        if stable
            && age <= 350_000
            && ends.iter().all(|end| {
                let (credit, sent) = self.balance(last, *end, rate, u64::MAX);
                credit <= 50_000 && sent * 800 >= rate * 11
            })
        {
            return Some((rate * 80 / 100, rate * 195 / 100));
        }
        // 只有先前实收超过持续上限，且三个位置都支持余额恢复，才放宽首段。
        if point < rate * 5 / 2 {
            return None;
        }
        let (mut depth, mut extra, mut prev) = (0, 0_u64, Time::ZERO);
        for &(t, size) in self
            .delivered
            .iter()
            .filter(|(t, _)| now.since(*t) <= 6_000_000)
        {
            extra = u64::from(size) * 8_000_000 / rate
                + extra.saturating_sub(t.since(prev).saturating_mul(14) / 10);
            depth = depth.max(extra);
            prev = t;
        }
        if !(37_500..=150_000).contains(&depth) {
            return None;
        }
        let estimates =
            ends.map(|end| rate + rate * self.balance(last, end, rate, depth).0 / 50_000);
        let low = *estimates.iter().min()?;
        let high = *estimates.iter().max()?;
        if low * 4 < rate * 7 || high * 100 > low * 145 {
            return None;
        }
        let peak = point.min(center(low, high)) * 9 / 10;
        Some((peak * 63 / 100, peak * 154 / 100))
    }

    /// 假设真有一个每秒放行 `rate` 的限速器，把最近的包重放一遍。丢过一个包就说明桶刚好空了，从那里重新记账：
    /// 余额的下限按七折速率回填、桶深只算 [`SHALLOW_BYTES`]；上限按一倍半速率回填，桶深不限。
    /// 下限都够两个包的一定有余额，上限都不够这个包的一定没余额。
    fn judge(&self, rate: u64) -> Fates {
        let filled = |permille: u64, us: u64| {
            rate.saturating_mul(permille) / 1000 * us.min(FATES_US) / 8_000_000
        };
        let mut fates = Fates::default();
        let (mut low, mut cursor) = (0_u64, None::<Time>);
        // 上一次丢包的时刻，和那之后送达的字节
        let mut since_loss = None::<(Time, u64)>;
        for &(t, size, lost) in &self.fates {
            let size = u64::from(size);
            let idle = cursor.map_or(0, |at| t.since(at));
            low = low.saturating_add(filled(700, idle)).min(SHALLOW_BYTES);
            cursor = Some(t);
            let high = since_loss.map(|(at, passed): (Time, u64)| {
                (LEFT_BYTES + filled(1_500, t.since(at) + LEFT_US)).saturating_sub(passed)
            });
            let class = if low >= size.saturating_mul(2) {
                &mut fates.funded
            } else if high.is_some_and(|h| h < size) {
                &mut fates.broke
            } else {
                &mut fates.unsure
            };
            class.add(lost);
            if lost {
                (low, since_loss) = (0, Some((t, 0)));
            } else {
                low = low.saturating_sub(size);
                if let Some((_, passed)) = &mut since_loss {
                    *passed = passed.saturating_add(size);
                }
            }
        }
        fates
    }

    pub(super) const fn clear_follow(&mut self) {
        self.follow = None;
    }

    pub(super) fn delivered(&mut self, now: Time, limit: FrameLimit) -> Option<u64> {
        if limit.head_bytes == 0 {
            return None;
        }
        self.follow = Some((now, limit.tail_bps));
        self.follow_bps(now)
    }

    pub(super) fn follow_bps(&self, now: Time) -> Option<u64> {
        let (start, rate) = self.follow?;
        if now.since(start) > 1_000_000
            || now.since(self.reports.back()?.at) > 300_000
            || self.queues.back()?.1 > 100_000
        {
            return None;
        }
        // 按持续区间中心留一成余量，覆盖包头和补片，不把首段余量算给下一帧。
        Some(rate * 9 / 10)
    }

    // 最近一轮丢包已不足以维持原来的重压判断时，必须再有独立的短期放行量、
    // 高于持续速率的控制器目标和三个位置都接近空桶的证据。不能把安静当成恢复。
    fn depleted(&self, now: Time, rate: u64, point: u64) -> Option<(u64, u64)> {
        let last = self.losses.back()?.sent;
        let prop = self.propagation(now)?;
        let (sample_at, sample) = self.latest?;
        if self.losses.len() < 12
            || now.since(sample_at) > 350_000
            || now.since(self.pressure?) > 1_000_000
            || !(prop..=350_000).contains(&now.since(last))
            || point < rate * 5 / 2
            || !(rate * 4 / 5..=rate * 5 / 4).contains(&sample)
        {
            return None;
        }
        let depleted = [0, prop / 2, prop].into_iter().all(|d| {
            let end = Time(now.micros().saturating_sub(d));
            self.balance(last, end, rate, u64::MAX).0 <= 50_000
        });
        depleted.then_some((rate * 88 / 100, rate * 214 / 100))
    }

    pub(super) fn estimate(&self, now: Time, point: u64) -> Option<Bands> {
        if now.since(self.pressure?) > 3_500_000 || point == 0 {
            return None;
        }
        let mut speeds = self
            .dense
            .iter()
            .filter(|(t, _)| now.since(*t) <= 5_000_000);
        let first = speeds.next()?.0;
        if self.dense.back()?.0.since(first) < 300_000 {
            return None;
        }
        let mut queues: Vec<_> = self
            .queues
            .iter()
            .filter(|(t, _)| now.since(*t) <= 1_000_000)
            .map(|x| u64::from(x.1))
            .collect();
        queues.sort_unstable();
        if median(&queues)? >= 40_000 || *queues.last()? >= 250_000 {
            return None;
        }
        let mut rates: Vec<_> = self
            .dense
            .iter()
            .filter(|x| x.0 >= first)
            .map(|x| x.1)
            .collect();
        rates.sort_unstable();
        let rate = median(&rates)?;
        if !(100_000..=1_000_000_000).contains(&rate) {
            return None;
        }
        let edge = (rates.len() - 1) / 10;
        let stable =
            rates.iter().rev().nth(edge)?.saturating_mul(10) <= rates.get(edge)?.saturating_mul(14);
        let (low, high) = self.burst(now, rate, point, stable).or_else(|| {
            if stable {
                self.depleted(now, rate, point)
            } else {
                None
            }
        })?;
        Some(Bands {
            burst: (low, high),
            sustained: (rate * 63 / 100, rate * 154 / 100),
            fates: self.judge(rate),
        })
    }
}

fn center(low: u64, high: u64) -> u64 {
    u64::try_from((u128::from(low) * u128::from(high)).isqrt()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::PacketKind;

    fn traffic(queue: u32, loss_step: u32) -> ServiceRate {
        let mut meter = ServiceRate::default();
        let mut report = Vec::new();
        // 8 Mbps 的发送流中每隔一个包丢一个，实际持续放行 4 Mbps。
        for i in 0..880_u32 {
            let sent = SentPacket {
                seq: i,
                send_time: Time::from_millis(u64::from(i)),
                size: 1000,
                kind: PacketKind::Media,
                frame: Some(1),
            };
            meter.sent(sent);
            if i < 760 {
                report.push(PacketResult {
                    sent,
                    recv_time: (!i.is_multiple_of(loss_step))
                        .then_some(sent.send_time.plus(20_000)),
                });
                if i % 20 == 19 {
                    let now = sent.send_time.plus(120_000);
                    meter.report(now, &report);
                    meter.observe(now, queue);
                    report.clear();
                }
            }
        }
        meter
    }

    #[test]
    fn recent_pressure_splits_a_large_frame_without_renewing_evidence() {
        let mut m = traffic(0, 2);
        let now = Time(880_000);
        let l = m.estimate(now, 12_000_000).unwrap().limit(9);
        assert_eq!((l.frame, l.head_bytes), (9, 20_000));
        assert_eq!(l.head_bps, center(3_200_000, 7_800_000));
        assert_eq!(l.tail_bps, center(2_520_000, 6_160_000));
        assert!(m.estimate(now, 0).is_none());
        assert!(m.estimate(now.plus(320_000), 12_000_000).is_none());
        assert!(m.estimate(now.plus(4_000_000), 12_000_000).is_none());
        let old = SentPacket {
            seq: 101,
            send_time: Time(101_000),
            size: 1000,
            kind: PacketKind::Retransmit,
            frame: None,
        };
        let stale = PacketResult {
            sent: old,
            recv_time: None,
        };
        m.report(now, &[stale]);
        assert_eq!(m.last.unwrap().0, 759);
        m.change_path(now);
        m.report(now, &[stale]);
        assert!(m.last.is_none());
        assert!(m.estimate(now, 12_000_000).is_none());
    }

    /// 每 33 毫秒一帧十个包，包间隔半毫秒；`fate` 说第几个包过不过得去。
    fn frames(mut pass: impl FnMut(Time, u32) -> bool) -> ServiceRate {
        let mut m = ServiceRate::default();
        for frame in 0..90_u64 {
            let mut packets = Vec::new();
            for k in 0..10_u64 {
                let at = Time(frame * 33_000 + k * 500);
                let sent = SentPacket {
                    seq: u32::try_from(frame * 10 + k).unwrap(),
                    send_time: at,
                    size: 1200,
                    kind: PacketKind::Media,
                    frame: Some(1),
                };
                let recv_time = pass(at, 1200).then_some(at.plus(20_000));
                packets.push(PacketResult { sent, recv_time });
            }
            m.report(Time(frame * 33_000 + 30_000), &packets);
        }
        m
    }

    #[test]
    fn loss_that_ignores_the_send_rate_is_not_a_limiter() {
        // 每五个包丢一个，和发得多快无关
        let mut seed = 1_u32;
        let m = frames(|_, _| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            !(seed >> 16).is_multiple_of(5)
        });
        for rate in [300_000, 2_300_000] {
            let fates = m.judge(rate);
            assert_eq!(fates.cause(), Cause::Random, "{fates:?}");
        }
        assert_eq!(Fates::default().cause(), Cause::Unproven);
    }

    #[test]
    fn a_token_bucket_stays_a_limiter_with_or_without_background_loss() {
        // 放行 1.5 Mbps，桶深 6 KB；每五个包再随机丢一个
        for noise in [false, true] {
            let (mut tokens, mut last, mut seed) = (6_000_u64, Time(0), 1_u32);
            let m = frames(|at, size| {
                tokens = (tokens + at.since(last) * 1_500_000 / 8_000_000).min(6_000);
                last = at;
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let pass = tokens >= u64::from(size);
                if pass {
                    tokens -= u64::from(size);
                }
                pass && !(noise && (seed >> 16).is_multiple_of(5))
            });
            let fates = m.judge(1_500_000);
            assert_eq!(fates.cause(), Cause::Limiter, "{noise} {fates:?}");
        }
    }

    #[test]
    fn rejects_queue_overflow_sparse_loss_and_idle_credit_without_delivery() {
        for m in [traffic(40_000, 2), traffic(0, 10), traffic(0, 1)] {
            assert!(m.estimate(Time(880_000), 12_000_000).is_none());
        }
        let mut m = traffic(0, 2);
        m.observe(Time(880_000), 250_000);
        assert!(m.estimate(Time(880_000), 12_000_000).is_none());
        let mut m = traffic(0, 2);
        m.offered.clear();
        assert!(m.estimate(Time(880_000), 9_000_000).is_none());
        assert!(m.estimate(Time(880_000), 12_000_000).is_none());
    }

    #[test]
    fn recharged_head_requires_excess_delivery_and_consistent_locations() {
        let mut m = traffic(0, 2);
        m.delivered.extend([(Time(759_000), 1000); 30]);
        assert!(m.estimate(Time(880_000), 12_000_000).is_some());
        let l = m.estimate(Time(1_018_000), 12_000_000).unwrap().limit(1);
        assert!(l.head_bytes > 20_000 && l.head_bps > 6_000_000);
        m.offered.retain(|(at, _)| at.micros() <= 820_000);
        assert!(m.estimate(Time(880_000), 12_000_000).is_none());
        m.delivered.extend([(Time(759_000), 1000); 60]);
        assert!(m.estimate(Time(1_018_000), 12_000_000).is_none());
    }
    #[test]
    fn a_recent_empty_bucket_needs_a_consistent_rate_and_controller_headroom() {
        let now = Time(880_000);
        let mut m = traffic(0, 2);
        // 重压刚刚缓解，不再满足原分段条件。
        for report in &mut m.reports {
            report.missing = 0;
        }
        assert!(m.burst(now, 4_000_000, 12_000_000, true).is_none());
        let b = m.estimate(now, 12_000_000).unwrap();
        assert_eq!(b.sustained, (2_520_000, 6_160_000));
        assert_eq!(b.burst, (3_520_000, 8_560_000));
        assert!(m.estimate(now, 9_000_000).is_none());
        m.latest = Some((Time(750_000), 2_000_000));
        assert!(m.estimate(now, 12_000_000).is_none());
        m.latest = Some((Time(300_000), 4_000_000));
        assert!(m.estimate(now, 12_000_000).is_none());
    }

    #[test]
    fn following_media_does_not_recharge_the_guard() {
        let now = Time(880_000);
        let mut m = traffic(0, 2);
        let mut l = m.estimate(now, 12_000_000).unwrap().limit(8);
        assert_eq!(m.follow_bps(now), None);
        assert!(m.delivered(now, l).is_some());
        assert_eq!(m.follow_bps(now), Some(l.tail_bps * 9 / 10));
        assert_eq!(m.follow_bps(now.plus(310_000)), None);
        let expired = now.plus(1_000_001);
        m.reports.back_mut().unwrap().at = expired;
        assert_eq!(m.follow_bps(expired), None);
        let later = now.plus(2_100_000);
        m.reports.back_mut().unwrap().at = later;
        l.head_bytes = 0;
        assert!(m.delivered(later, l).is_none());
        assert_eq!(m.follow_bps(later), None);
        l.head_bytes = 1;
        assert!(m.delivered(later, l).is_some());
        m.observe(later, 110_000);
        assert!(m.follow_bps(later).is_none());
        m.change_path(later);
        assert!(m.follow_bps(later).is_none());
    }
}
