//! 按帧的码率控制（frame-cc）：清晰度第一、延迟第二。
//!
//! 远程桌面的画面大部分时间静止、突然来一个大帧。按“连续码率”估计链路的算法在静止时只看到零星小包，估计会被拉低，
//! 或者要靠额外的探测维持。这里换个思路：**每个够大的帧（和每组探测）本身就是一次测量**。
//!
//! 照 IETF NDTC 草案（draft-ageneau-ccwg-ndtc）的 FDACE：
//! - 每帧量发送跨度 SEND（第一个到最后一个包实际发出）和接收跨度 RECV（第一个到最后一个包到达），
//!   各用各的时钟、只用差值，不需要对时；除以帧的字节数得到“每字节的发送时间” x 和“每字节的接收时间” y。
//! - 节奏按估计的 1.25–1.75 倍逐帧抖动，x 有变化；对 (x, y) 做指数加权的线性回归 y = 斜率·x + 截距：
//!   - 自己独占瓶颈：不管发多快，收的速度都是瓶颈速度，斜率 ≈ 0，截距就是瓶颈每字节的时间；
//!   - 链路比发得快：收得和发得一样快，斜率 ≈ 1、截距 ≈ 0；
//!   - 和别人的流量共用瓶颈：发得越快分到越多，斜率在 0 和 1 之间。
//! - 沿回归线往“收得和发得一样快”（y = x）那一点推三步，得到“按这个速度发、不排队”的可用容量。
//!   不能只拿收包速率当容量：和别人共用瓶颈时，收包速率取决于自己发多快，发慢了量得更慢，一路降到底
//!   （局域网复刻里别人在下载时 12/12 塌到 1 Mbps 以下，就是这么来的）。
//! - 拟合差（抖动大）时多留余量：余量 = 0.25 × y 的标准差 ×（1 − R²）。
//! - 收包跨度太短的帧不算（[`MIN_SPAN_US`]）：节奏器每 2 ms 发一批、接收端成批读包，跨度短于这些的快慢全是噪声。
//!   起步时帧小、测不出来，靠起步探测的探测串（一组也是一次测量，见 `probes`）。
//!
//! 清晰度由编码器的 QP 上限保证，这里只回答“链路多宽、按多快发”；帧大了就晚一点到（少发几帧），不糊。
//! 回归全部用整数（皮秒每字节），不用浮点。

use std::collections::BTreeMap;

use crate::adaptive::Profile;
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::estimator::{Observation, RateEstimator};
use crate::time::Time;

/// 小于这么多字节的帧不算测量（一个包的帧没有跨度）。
pub const MIN_LENGTH: u64 = 2_000;
/// 节奏倍数的范围（‰）：每帧在这之间取一个（NDTC 的抖动），回归要靠发送速率有变化才算得出斜率；
/// 比估计快，链路更宽时才测得出来。
pub const PACE_PERMILLE: (u64, u64) = (1_250, 1_750);
/// 收包跨度至少这么长（微秒）的帧才算测量：短于节奏器的批次（2 ms）、接收端成批读包和网络抖动的跨度，
/// 测出来的快慢全是噪声（仿真 ms-02560 上三个包的小帧“测得”20–30 Mbps，估计被顶上去再掉下来）。
/// 窄带上两个包的跨度就有几十毫秒，照样测得到；宽带上靠滚动、切换这类大帧和探测串：门槛随链路自己变。
pub const MIN_SPAN_US: u64 = 6_000;
/// 码率（给编码器定每帧预算、给在途上限）用容量的这个比例（‰）：留出余量，链路波动时帧也能在一个帧间隔里
/// 送完、不排队（NDTC：每帧目标是容量的 0.6 个帧间隔）。节奏仍按容量算。
pub const UTIL_PERMILLE: u64 = 700;
/// 加权回归的最小权重的倒数：最近大约这么多次测量（NDTC 用 1/0.04 = 25；远程桌面大帧稀疏，用 10，跟得快一些）。
const HISTORY: i128 = 10;
/// 沿回归线往 y = x 推几步（NDTC：3）。
const ITERATIONS: u32 = 3;
/// 定点数的 1（斜率、R² 用百万分之一）。
const ONE: i128 = 1_000_000;
/// 探测组最后一个包发出后过这么久（微秒）才测：同一组的包都已发完。
const PROBE_SETTLE_US: u64 = 30_000;
/// 一帧的记录保留多久（微秒）：报告丢了也不会一直留着。
const KEEP_US: u64 = 3_000_000;

/// 一帧（或一组探测）发出和到达的记录。
#[derive(Debug, Clone, Copy, Default)]
struct Span {
    sent: u32,
    resolved: u32,
    lost: u32,
    first_send: Option<Time>,
    last_send: Option<Time>,
    first_recv: Option<Time>,
    last_recv: Option<Time>,
    /// 收到的字节（不算第一个包：跨度从第一个包到最后一个包，中间收到的是除第一个以外的包）。
    received: u64,
    first_size: u64,
}

impl Span {
    fn sent_at(&mut self, now: Time) {
        self.sent = self.sent.saturating_add(1);
        self.first_send.get_or_insert(now);
        self.last_send = Some(now);
    }

    /// 报告里的一个包：到了（到达时刻）或者没到。
    fn record(&mut self, recv: Option<Time>, size: u64) {
        self.resolved = self.resolved.saturating_add(1);
        match recv {
            Some(at) => {
                if self.first_recv.is_none_or(|t| at < t) {
                    // 新的第一个包：之前算作“第一个”的那个包改算进收到的字节
                    if self.first_recv.is_some() {
                        self.received = self.received.saturating_add(self.first_size);
                    }
                    self.first_recv = Some(at);
                    self.first_size = size;
                } else {
                    self.received = self.received.saturating_add(size);
                }
                if self.last_recv.is_none_or(|t| at > t) {
                    self.last_recv = Some(at);
                }
            }
            None => self.lost = self.lost.saturating_add(1),
        }
    }

    /// 测量点 (x, y)：每字节的发送时间、接收时间（皮秒）。太小、跨度太短、没收到的不算。
    fn point(&self) -> Option<(i128, i128)> {
        let send = self.last_send?.since(self.first_send?);
        let recv = self.last_recv?.since(self.first_recv?);
        let length = self.received.saturating_add(self.first_size);
        if self.sent < 2 || length < MIN_LENGTH || recv < MIN_SPAN_US || self.received == 0 {
            return None;
        }
        // 跨度对应的是“除第一个包以外”的字节
        let bytes = i128::from(self.received);
        Some((
            i128::from(send) * ONE / bytes,
            i128::from(recv) * ONE / bytes,
        ))
    }
}

/// 指数加权的双变量统计（均值、方差、协方差），权重 max(1/个数, 1/[`HISTORY`])。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Regression {
    count: i128,
    avg_x: i128,
    avg_y: i128,
    var_x: i128,
    var_y: i128,
    cov: i128,
}

impl Regression {
    fn add(&mut self, x: i128, y: i128) {
        self.count = self.count.saturating_add(1);
        let n = self.count.min(HISTORY);
        let dx = x - self.avg_x;
        let dy = y - self.avg_y;
        self.avg_x += dx / n;
        self.avg_y += dy / n;
        // var = (1 − w)(var + w·dx²)，w = 1/n
        self.var_x = (n - 1) * (self.var_x + dx * dx / n) / n;
        self.var_y = (n - 1) * (self.var_y + dy * dy / n) / n;
        self.cov = (n - 1) * (self.cov + dx * dy / n) / n;
    }

    /// 可用容量（字节每秒）：沿回归线推到 y = x，加上拟合差的余量。还没有测量时 `None`。
    fn available(&self) -> Option<u64> {
        if self.count == 0 {
            return None;
        }
        let slope = if self.var_x > 0 && self.cov > 0 {
            (self.cov * ONE / self.var_x).min(ONE)
        } else {
            0
        };
        let intercept = (self.avg_y - slope * self.avg_x / ONE).max(0);
        let mut estimate = self.avg_y;
        for _ in 0..ITERATIONS {
            estimate = slope * estimate / ONE + intercept;
        }
        let r2 = if self.var_x > 0 && self.var_y > 0 {
            (self.cov * self.cov / self.var_x * ONE / self.var_y).clamp(0, ONE)
        } else {
            0
        };
        let sd = i128::try_from(u128::try_from(self.var_y).unwrap_or(0).isqrt()).unwrap_or(0);
        let margin = sd * (ONE - r2) / ONE / 4;
        let per_byte_ps = (estimate + margin).max(1);
        u64::try_from(1_000_000_000_000 / per_byte_ps).ok()
    }
}

/// 按帧的码率控制。
#[derive(Debug, Clone)]
pub struct FrameCc {
    profile: Profile,
    min_bps: u64,
    max_bps: u64,
    start_bps: u64,
    fit: Regression,
    frames: BTreeMap<u32, Span>,
    /// 探测组（起步、静止时的探测串）：和帧一样，一组就是一次测量。探测组号不和帧号混。
    probes: BTreeMap<u32, Span>,
    /// 测完的探测组：(组号, 收包速率 bps)，等发送端取走（起步探测据此判断要不要接着往上探）。
    probe_results: Vec<(u32, u64)>,
    /// 当前这一帧的节奏倍数（‰）。
    pace_permille: u64,
    newest_frame: Option<u32>,
    rng: u64,
    notes: Vec<String>,
}

impl FrameCc {
    /// 从 `start_bps` 起步。
    #[must_use]
    pub fn new(profile: Profile, start_bps: u64, min_bps: u64, max_bps: u64) -> Self {
        Self {
            profile,
            min_bps,
            max_bps,
            start_bps: start_bps.clamp(min_bps, max_bps),
            fit: Regression::default(),
            frames: BTreeMap::new(),
            probes: BTreeMap::new(),
            probe_results: Vec::new(),
            pace_permille: PACE_PERMILLE.1,
            newest_frame: None,
            rng: 0x9E37_79B9_7F4A_7C15,
            notes: Vec::new(),
        }
    }

    /// 可用容量的估计（比特每秒）；码率是它的 [`UTIL_PERMILLE`]。
    #[must_use]
    pub fn capacity_bps(&self) -> u64 {
        self.fit
            .available()
            .map_or(self.start_bps, |b| b.saturating_mul(8))
            .clamp(self.min_bps, self.max_bps)
    }

    fn add_point(&mut self, span: &Span) {
        let Some((x, y)) = span.point() else {
            return;
        };
        let before = self.capacity_bps();
        self.fit.add(x, y);
        let after = self.capacity_bps();
        // 变化超过一成才写说明（日志里能看出为什么升降）
        if after.abs_diff(before).saturating_mul(10) > before {
            self.notes.push(format!(
                "容量 {} → {} kbps：一次测量每 KB 发 {} µs、收 {} µs",
                before / 1000,
                after / 1000,
                x * 1000 / ONE,
                y * 1000 / ONE
            ));
        }
    }

    fn next_pace(&mut self) {
        // xorshift：只要在范围里分散开，不需要好的随机数
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let (lo, hi) = PACE_PERMILLE;
        self.pace_permille = lo.saturating_add(self.rng % (hi - lo + 1));
    }

    fn prune(map: &mut BTreeMap<u32, Span>, now: Time) {
        while let Some((&old, s)) = map.first_key_value() {
            if s.last_send.is_some_and(|t| now.since(t) > KEEP_US) {
                map.remove(&old);
            } else {
                break;
            }
        }
    }
}

impl RateEstimator for FrameCc {
    fn name(&self) -> &'static str {
        "frame-v1"
    }

    fn rate_bps(&self) -> u64 {
        (self.capacity_bps().saturating_mul(UTIL_PERMILLE) / 1000).max(self.min_bps)
    }

    fn on_observation(&mut self, _now: Time, _obs: &Observation) {}

    fn profile(&self) -> &Profile {
        &self.profile
    }

    fn set_profile(&mut self, profile: Profile) {
        self.profile = profile;
    }

    fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    fn uses_reports(&self) -> bool {
        true
    }

    fn on_sent(&mut self, now: Time, packet: &SentPacket) {
        match (packet.kind, packet.frame) {
            (PacketKind::Probe(id), _) => {
                self.probes.entry(id).or_default().sent_at(now);
                Self::prune(&mut self.probes, now);
            }
            (PacketKind::Media, Some(frame)) => {
                if self.newest_frame.is_none_or(|n| frame > n) {
                    self.newest_frame = Some(frame);
                    self.next_pace();
                }
                self.frames.entry(frame).or_default().sent_at(now);
                Self::prune(&mut self.frames, now);
            }
            (PacketKind::Media | PacketKind::Retransmit, _) => {}
        }
    }

    fn on_report(&mut self, now: Time, packets: &[PacketResult], _rtt_us: u64) {
        let mut done = Vec::new();
        for p in packets {
            let size = u64::from(p.sent.size);
            match (p.sent.kind, p.sent.frame) {
                (PacketKind::Probe(id), _) => {
                    if let Some(span) = self.probes.get_mut(&id) {
                        span.record(p.recv_time, size);
                    }
                }
                (PacketKind::Media, Some(frame)) => {
                    let Some(span) = self.frames.get_mut(&frame) else {
                        continue;
                    };
                    span.record(p.recv_time, size);
                    // 这一帧的包都对上了，而且之后的帧已经开始发（这一帧不会再有包）：测完
                    if span.resolved >= span.sent && self.newest_frame.is_some_and(|n| n > frame) {
                        done.push(frame);
                    }
                }
                (PacketKind::Media | PacketKind::Retransmit, _) => {}
            }
        }
        let mut spans: Vec<Span> = done
            .into_iter()
            .filter_map(|frame| self.frames.remove(&frame))
            .collect();
        // 探测组：包都对上了、最后一个包发出去已经 PROBE_SETTLE_US（这一组不会再有包）就测完
        let finished: Vec<u32> = self
            .probes
            .iter()
            .filter(|(_, s)| {
                s.resolved >= s.sent && s.last_send.is_some_and(|t| now.since(t) >= PROBE_SETTLE_US)
            })
            .map(|(&id, _)| id)
            .collect();
        for id in finished {
            if let Some(span) = self.probes.remove(&id) {
                if let Some(recv) = span.last_recv.zip(span.first_recv).map(|(l, f)| l.since(f)) {
                    if recv > 0 && span.received > 0 {
                        self.probe_results
                            .push((id, span.received.saturating_mul(8_000_000) / recv));
                    }
                }
                spans.push(span);
            }
        }
        for span in spans {
            self.add_point(&span);
        }
    }

    fn pacing_bps(&self) -> Option<u64> {
        Some(self.capacity_bps().saturating_mul(self.pace_permille) / 1000)
    }

    fn take_probe_result(&mut self) -> Option<(u32, u64)> {
        self.probe_results.pop()
    }

    fn wants_idle_probe(&self) -> bool {
        // 起步探测、静止时的探测串都要：起步时估计还小、帧也小，测不出链路多宽；静止时没有帧，链路变了不知道。
        // 结果不靠接收端算的包串速率（到达报告格式里没有），按到达报告自己测（见 `probes`）。
        true
    }

    fn state_line(&self) -> Option<String> {
        Some(format!(
            "frame-v1 容量 {} kbps，节奏 {}‰，测量 {} 次",
            self.capacity_bps() / 1000,
            self.pace_permille,
            self.fit.count
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc() -> FrameCc {
        FrameCc::new(Profile::STABLE, 2_000_000, 100_000, 200_000_000)
    }

    /// 发一帧：`packets` 个 1200 字节的包，发送间隔 `send_gap_us`、到达间隔 `recv_gap_us`、
    /// 第 `lost` 个包丢了（`None` 不丢）；之后发下一帧的第一个包，让这一帧测完。
    fn frame(
        c: &mut FrameCc,
        id: u32,
        packets: u32,
        send_gap_us: u64,
        recv_gap_us: u64,
        lost: Option<u32>,
    ) {
        let t0 = u64::from(id) * 1_000_000;
        let mut results = Vec::new();
        for i in 0..packets {
            let sent = SentPacket {
                seq: id * 1000 + i,
                send_time: Time(t0 + u64::from(i) * send_gap_us),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(id),
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: (lost != Some(i)).then(|| Time(t0 + 5_000 + u64::from(i) * recv_gap_us)),
            });
        }
        // 下一帧（帧号故意隔开，不和测试里的下一帧混在一起）
        let next = SentPacket {
            seq: id * 1000 + 999,
            send_time: Time(t0 + 500_000),
            size: 1200,
            kind: PacketKind::Media,
            frame: Some(id + 1000),
        };
        c.on_sent(next.send_time, &next);
        c.on_report(Time(t0 + 600_000), &results, 20_000);
    }

    /// 收包间隔（微秒）对应的速率（bps）：1200 字节每 `gap` 微秒。
    const fn bps(gap: u64) -> u64 {
        1200 * 8 * 1_000_000 / gap
    }

    #[test]
    fn alone_at_the_bottleneck_the_estimate_is_the_bottleneck_rate() {
        let mut c = cc();
        // 发送速率逐帧变（抖动），收的速度都是瓶颈的 10 Mbps（960 µs 一个包）
        for (id, send_gap) in (1..=12).zip([400, 600, 500, 700, 450, 650].into_iter().cycle()) {
            frame(&mut c, id, 20, send_gap, 960, None);
        }
        let cap = c.capacity_bps();
        assert!(
            (8_500_000..=10_500_000).contains(&cap),
            "独占瓶颈：容量 ≈ 瓶颈速率（留了拟合余量）：{cap}"
        );
        assert_eq!(c.rate_bps(), cap * 7 / 10, "码率按容量的 70%");
        assert!(c.take_notes().iter().any(|n| n.contains("容量")));
    }

    #[test]
    fn a_wider_link_is_followed_upward() {
        let mut c = cc();
        // 收得和发得一样快：链路比发得宽，估计跟着发送速率往上走
        frame(&mut c, 1, 20, 480, 480, None);
        assert!(
            c.capacity_bps() >= bps(480) * 9 / 10,
            "{}",
            c.capacity_bps()
        );
        let before = c.capacity_bps();
        frame(&mut c, 2, 20, 330, 330, None);
        assert!(
            c.capacity_bps() > before,
            "发得更快也收得一样快：估计上升 {before} → {}",
            c.capacity_bps()
        );
    }

    #[test]
    fn sharing_with_cross_traffic_does_not_spiral_down() {
        let mut c = cc();
        // 和别人共用瓶颈：发得越快分到越多（收包时间 = 0.5 × 发送时间 + 常数），估计停在“发多少收多少”的那一点，
        // 不会因为“收得比发得慢”一路往下
        for (id, send_gap) in (1..=20).zip([400, 800, 600, 1000, 500, 900].into_iter().cycle()) {
            let recv_gap = send_gap / 2 + 500;
            frame(&mut c, id, 20, send_gap, recv_gap, None);
        }
        let cap = c.capacity_bps();
        // 不动点：t = 0.5 t + 500 → t = 1000 µs/包 → 9.6 Mbps
        assert!(
            (7_000_000..=10_500_000).contains(&cap),
            "共用瓶颈：停在不动点附近：{cap}"
        );
    }

    #[test]
    fn short_spans_and_single_packets_do_not_count() {
        let mut c = cc();
        frame(&mut c, 1, 1, 0, 0, None);
        // 20 个包挤在 380 µs 里到达（接收端成批读包）：跨度太短
        frame(&mut c, 2, 20, 480, 20, None);
        assert_eq!(c.capacity_bps(), 2_000_000, "还没有有效的测量，停在起步值");
    }

    #[test]
    fn a_lost_packet_still_measures_what_arrived() {
        let mut c = cc();
        frame(&mut c, 1, 20, 480, 480, Some(7));
        assert!(c.capacity_bps() >= 15_000_000, "{}", c.capacity_bps());
    }

    #[test]
    fn pacing_is_faster_than_the_estimate_and_varies_per_frame() {
        let mut c = cc();
        let mut seen = std::collections::BTreeSet::new();
        for id in 1..=20 {
            frame(&mut c, id, 1, 0, 0, None);
            let p = c.pacing_bps().unwrap_or(0);
            assert!(p >= c.capacity_bps() * 5 / 4 && p <= c.capacity_bps() * 7 / 4);
            seen.insert(p * 1000 / c.capacity_bps());
        }
        assert!(seen.len() > 5, "节奏倍数逐帧变化：{seen:?}");
    }

    #[test]
    fn a_probe_train_is_measured_like_a_frame_and_reported() {
        let mut c = cc();
        let mut results = Vec::new();
        for i in 0..20u32 {
            let sent = SentPacket {
                seq: 50_000 + i,
                send_time: Time(u64::from(i) * 20),
                size: 1200,
                kind: PacketKind::Probe(7),
                frame: None,
            };
            c.on_sent(sent.send_time, &sent);
            results.push(PacketResult {
                sent,
                recv_time: Some(Time(5_000 + u64::from(i) * 480)),
            });
        }
        // 最后一个包刚发出：这一组可能还没发完，先不测
        c.on_report(Time(1_000), &results[..10], 20_000);
        assert_eq!(c.take_probe_result(), None);
        c.on_report(Time(100_000), &results[10..], 20_000);
        assert_eq!(c.take_probe_result(), Some((7, 20_000_000)));
        assert!(c.capacity_bps() >= 18_000_000, "{}", c.capacity_bps());
        assert!(c.wants_idle_probe() && c.uses_reports());
        assert_eq!(c.name(), "frame-v1");
        assert!(c.state_line().is_some_and(|l| l.contains("测量 1 次")));
    }
}
