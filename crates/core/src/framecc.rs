//! 按帧的码率控制（frame-cc）：清晰度第一、延迟第二。
//!
//! 远程桌面的画面大部分时间静止、突然来一个大帧。按“连续码率”估计链路的算法（GCC、经典算法）在静止时只看到
//! 零星小包，估计会被拉低或者要靠额外的探测维持。这里换个思路：**每个够大的帧本身就是一次测量**。
//!
//! - 发送端按节奏把一帧的包发出去，记下第一个和最后一个包的实际发出时刻（发送跨度 SEND）；
//!   接收端的到达报告给出第一个和最后一个包的到达时刻（接收跨度 RECV）。两边各用各的时钟，只用差值，不需要对时。
//! - 收得比发得慢（RECV 明显长于 SEND）：瓶颈在限速，这一帧的收包速率（收到的字节 ÷ RECV）就是这条路此刻
//!   能给我们的速率——**容量样本**。
//! - 收得和发得一样快：这条路至少有这么快——**下界样本**，只能把估计往上推。
//! - 太小的帧（少于两个包或不到 [`MIN_LENGTH`]）不算：静止时的小包不会把估计拉低。
//!
//! 节奏按估计的 1.1–2 倍（逐帧抖动，见 [`RAMP_PACE_PERMILLE`]）发：比估计快一些，链路更宽时就能测出来（下界样本），
//! 估计逐帧往上走；链路没那么宽时这一帧变成容量样本，估计落到实际值。不发额外的探测包。
//!
//! 思路参考 IETF NDTC 草案（按帧的发送/接收跨度估计可用容量、小帧不算）和 Pudica（NSDI 2024，按帧测瓶颈），
//! 规则按远程桌面简化：没有回归，容量样本平滑、下界样本直接抬高。
//!
//! 清晰度由编码器的 QP 上限保证，这里只回答“链路多宽、按多快发”；帧大了就晚一点到（少发几帧），不糊。

use std::collections::BTreeMap;

use crate::adaptive::Profile;
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::estimator::{Observation, RateEstimator};
use crate::time::Time;

/// 小于这么多字节的帧不算测量（照 NDTC：一个包的帧没有跨度；太小的跨度全是抖动）。窄带上一帧只有一两 KB，
/// 门槛高了就几乎测不到：仿真的 ms-02683（186–558 kbps）一场 40 秒只测到一帧，估计停在起步的 1 Mbps，冻结多了四倍。
pub const MIN_LENGTH: u64 = 2_000;
/// 节奏倍数的范围（‰）：每帧在这之间取一个，让发送速率有变化，链路更宽时测得出来。
/// 上一次测量说明链路比估计宽（下界样本）时用 [`RAMP_PACE_PERMILLE`]，快一些、往上找；
/// 说明瓶颈在限速（容量样本）时用 [`STEADY_PACE_PERMILLE`]，只比估计快一点：再快只是在瓶颈排队、
/// 和别人的流量抢着被丢尾，帧并不会早到。
pub const RAMP_PACE_PERMILLE: (u64, u64) = (1_250, 2_000);
/// 见 [`RAMP_PACE_PERMILLE`]。
pub const STEADY_PACE_PERMILLE: (u64, u64) = (1_100, 1_250);
/// 接收比发送慢多少才算瓶颈在限速（‰）：收包跨度超过发送跨度的 115%。
const LIMITED_PERMILLE: u64 = 1_150;
/// 容量样本的平滑权重（‰）。
const SMOOTH_PERMILLE: u64 = 300;
/// 容量样本低于估计的这个比例（‰），连着两帧，直接降到样本（链路真的变窄了，不慢慢跟）。
const DROP_PERMILLE: u64 = 700;
/// 码率（给编码器定每帧预算、给在途上限）用容量的这个比例（‰）：留出余量，链路波动时帧也能在一个帧间隔里
/// 送完、不排队（照 NDTC：每帧目标是容量的 0.6 个帧间隔）。节奏仍按容量算。
pub const UTIL_PERMILLE: u64 = 700;
/// 一帧的记录保留多久（微秒）：报告丢了也不会一直留着。
const KEEP_US: u64 = 3_000_000;

/// 一帧发出和到达的记录。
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

/// 窗口跨度超过这么久（微秒）就从头攒：跨太久的窗口说明不了“此刻”。
const WINDOW_MAX_US: u64 = 500_000;
/// 窗口的发送跨度至少这么久（微秒）才判断：几个包的间隔全是抖动，攒够一段时间才看得出“收得比发得慢”。
const WINDOW_MIN_US: u64 = 50_000;

impl Span {
    /// 窗口里加一个收到的包；攒够了就测一次、从头攒。
    fn push(&mut self, sent: Time, recv: Time, size: u64) -> Option<Sample> {
        if self
            .first_send
            .is_some_and(|t| sent.since(t) > WINDOW_MAX_US || sent < t)
        {
            *self = Self::default();
        }
        self.sent = self.sent.saturating_add(1);
        if self.first_send.is_none() {
            self.first_send = Some(sent);
            self.first_recv = Some(recv);
            self.first_size = size;
        } else {
            self.received = self.received.saturating_add(size);
        }
        self.last_send = Some(sent);
        self.last_recv = Some(self.last_recv.map_or(recv, |t| t.max(recv)));
        if self
            .first_send
            .is_none_or(|t| sent.since(t) < WINDOW_MIN_US)
        {
            return None;
        }
        let sample = FrameCc::measure(self)?;
        *self = Self::default();
        Some(sample)
    }
}

/// 一帧测出来的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sample {
    /// 收得比发得慢：瓶颈在限速，收包速率就是此刻的可用容量（字节每秒）。
    Capacity(u64),
    /// 收得和发得一样快：链路至少有这么快（字节每秒）。
    AtLeast(u64),
}

/// 按帧的码率控制。
#[derive(Debug, Clone)]
pub struct FrameCc {
    profile: Profile,
    min_bps: u64,
    max_bps: u64,
    /// 可用容量的估计（比特每秒）。
    capacity_bps: u64,
    /// 上一个容量样本是不是已经明显低于估计（连着两帧才直接降）。
    low_once: bool,
    /// 收到过几个容量样本：前几个权重大（第一个直接用，照 NDTC 的 max(λ, 1/个数)），起步时估计很快落到实际值。
    samples: u64,
    /// 上一次测量是下界样本（链路比估计宽，节奏快一些往上找）。起步时不知道，按往上找。
    ramping: bool,
    frames: BTreeMap<u32, Span>,
    /// 连续几帧的包攒在一起的测量（窄带上一帧只有一两个包，单帧测不出来；攒够 [`MIN_LENGTH`] 再判断）。
    /// 规则和单帧一样：收得比发得慢才是容量样本——自己发多了、队列在涨；别人的常驻排队只是整体往后推，
    /// 收得和发得一样快，不算（2026-11-30 局域网 Win 控 Win 就是把别人的排队当成自己的，一路降到底）。
    window: Span,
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
            capacity_bps: start_bps.clamp(min_bps, max_bps),
            low_once: false,
            samples: 0,
            ramping: true,
            frames: BTreeMap::new(),
            window: Span::default(),
            pace_permille: RAMP_PACE_PERMILLE.1,
            newest_frame: None,
            rng: 0x9E37_79B9_7F4A_7C15,
            notes: Vec::new(),
        }
    }

    /// 可用容量的估计（比特每秒）；码率是它的 [`UTIL_PERMILLE`]。
    #[must_use]
    pub const fn capacity_bps(&self) -> u64 {
        self.capacity_bps
    }

    /// 一帧测完：按结果调整估计。
    pub fn on_sample(&mut self, sample: Sample) {
        let before = self.capacity_bps;
        match sample {
            Sample::AtLeast(bytes_per_s) => {
                let bps = bytes_per_s.saturating_mul(8);
                self.capacity_bps = self.capacity_bps.max(bps);
                self.low_once = false;
                self.ramping = true;
            }
            Sample::Capacity(bytes_per_s) => {
                let bps = bytes_per_s.saturating_mul(8);
                let low =
                    bps.saturating_mul(1000) < self.capacity_bps.saturating_mul(DROP_PERMILLE);
                self.samples = self.samples.saturating_add(1);
                let weight = SMOOTH_PERMILLE.max(1000 / self.samples);
                self.capacity_bps = if low && self.low_once {
                    bps
                } else {
                    let keep = self.capacity_bps.saturating_mul(1000 - weight);
                    keep.saturating_add(bps.saturating_mul(weight)) / 1000
                };
                self.low_once = low;
                self.ramping = false;
            }
        }
        self.capacity_bps = self.capacity_bps.clamp(self.min_bps, self.max_bps);
        if self.capacity_bps != before {
            self.notes.push(format!(
                "容量 {} → {} kbps：{}",
                before / 1000,
                self.capacity_bps / 1000,
                match sample {
                    Sample::AtLeast(b) => format!(
                        "一帧收得和发得一样快（{} kbps），链路至少这么宽",
                        b * 8 / 1000
                    ),
                    Sample::Capacity(b) =>
                        format!("一帧收得比发得慢（{} kbps），瓶颈在限速", b * 8 / 1000),
                }
            ));
        }
    }

    /// 一帧的记录齐了：算出测量结果；太小、只有一个包、或者没收到的不算。
    fn measure(span: &Span) -> Option<Sample> {
        let send = span.last_send?.since(span.first_send?);
        let recv = span.last_recv?.since(span.first_recv?);
        let length = span.received.saturating_add(span.first_size);
        if span.sent < 2 || length < MIN_LENGTH || recv == 0 || span.received == 0 {
            return None;
        }
        let rate = span.received.saturating_mul(1_000_000) / recv;
        if recv.saturating_mul(1000) > send.saturating_mul(LIMITED_PERMILLE) {
            Some(Sample::Capacity(rate))
        } else {
            // 收得和发得一样快：链路至少有“发送速率”这么快。不用收包速率：接收端成批读包时到达时刻挤在一起，
            // 收包跨度被压短、收包速率虚高（仿真的窄带轨迹上这样把估计顶到链路的两倍，冻结多了三倍）。
            let sent_rate = span
                .received
                .saturating_mul(1_000_000)
                .checked_div(send)
                .unwrap_or(rate);
            Some(Sample::AtLeast(rate.min(sent_rate)))
        }
    }

    fn next_pace(&mut self) {
        // xorshift：只要在范围里分散开，不需要好的随机数
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        let (lo, hi) = if self.ramping {
            RAMP_PACE_PERMILLE
        } else {
            STEADY_PACE_PERMILLE
        };
        self.pace_permille = lo.saturating_add(self.rng % (hi - lo + 1));
    }
}

impl RateEstimator for FrameCc {
    fn name(&self) -> &'static str {
        "frame-v1"
    }

    fn rate_bps(&self) -> u64 {
        (self.capacity_bps.saturating_mul(UTIL_PERMILLE) / 1000).max(self.min_bps)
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
        let (PacketKind::Media, Some(frame)) = (packet.kind, packet.frame) else {
            return;
        };
        if self.newest_frame.is_none_or(|n| frame > n) {
            self.newest_frame = Some(frame);
            self.next_pace();
        }
        let span = self.frames.entry(frame).or_default();
        span.sent = span.sent.saturating_add(1);
        span.first_send.get_or_insert(now);
        span.last_send = Some(now);
        // 太旧的记录丢掉（报告丢了的那几帧）
        while let Some((&old, s)) = self.frames.first_key_value() {
            if s.last_send.is_some_and(|t| now.since(t) > KEEP_US) {
                self.frames.remove(&old);
            } else {
                break;
            }
        }
    }

    fn on_report(&mut self, _now: Time, packets: &[PacketResult], _rtt_us: u64) {
        let mut done = Vec::new();
        for p in packets {
            let (PacketKind::Media, Some(frame)) = (p.sent.kind, p.sent.frame) else {
                continue;
            };
            if let Some(at) = p.recv_time {
                let sample = self
                    .window
                    .push(p.sent.send_time, at, u64::from(p.sent.size));
                if let Some(sample) = sample {
                    self.on_sample(sample);
                }
            }
            let Some(span) = self.frames.get_mut(&frame) else {
                continue;
            };
            span.resolved = span.resolved.saturating_add(1);
            let size = u64::from(p.sent.size);
            match p.recv_time {
                Some(at) => {
                    if span.first_recv.is_none_or(|t| at < t) {
                        // 新的第一个包：之前算作“第一个”的那个包改算进收到的字节
                        if span.first_recv.is_some() {
                            span.received = span.received.saturating_add(span.first_size);
                        }
                        span.first_recv = Some(at);
                        span.first_size = size;
                    } else {
                        span.received = span.received.saturating_add(size);
                    }
                    if span.last_recv.is_none_or(|t| at > t) {
                        span.last_recv = Some(at);
                    }
                }
                None => span.lost = span.lost.saturating_add(1),
            }
            // 这一帧的包都对上了，而且之后的帧已经开始发（这一帧不会再有包）：测完
            if span.resolved >= span.sent && self.newest_frame.is_some_and(|n| n > frame) {
                done.push(frame);
            }
        }
        for frame in done {
            if let Some(span) = self.frames.remove(&frame) {
                if let Some(sample) = Self::measure(&span) {
                    self.on_sample(sample);
                }
            }
        }
    }

    fn pacing_bps(&self) -> Option<u64> {
        Some(
            self.capacity_bps
                .saturating_mul(self.pace_permille)
                .checked_div(1000)
                .unwrap_or(self.capacity_bps),
        )
    }

    fn on_start_probe(&mut self, _now: Time, capacity_bps: u64) {
        // 起步探测测得的是下界
        self.on_sample(Sample::AtLeast(capacity_bps / 8));
    }

    fn state_line(&self) -> Option<String> {
        Some(format!(
            "frame-v1 容量 {} kbps，节奏 {}‰",
            self.capacity_bps / 1000,
            self.pace_permille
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
        let next = SentPacket {
            seq: id * 1000 + 999,
            send_time: Time(t0 + 500_000),
            size: 1200,
            kind: PacketKind::Media,
            // 下一帧（帧号故意隔开，不和测试里的下一帧混在一起）
            frame: Some(id + 1000),
        };
        c.on_sent(next.send_time, &next);
        c.on_report(Time(t0 + 600_000), &results, 20_000);
    }

    #[test]
    fn a_frame_received_as_fast_as_sent_raises_the_estimate_to_at_least_that() {
        let mut c = cc();
        // 1200 字节每 480 µs = 2.5 MB/s = 20 Mbps，收得一样快
        frame(&mut c, 1, 20, 480, 480, None);
        assert_eq!(c.capacity_bps(), 20_000_000);
        assert!(c.take_notes().iter().any(|n| n.contains("链路至少这么宽")));
    }

    #[test]
    fn a_frame_received_slower_than_sent_gives_the_bottleneck_rate() {
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        // 发得快（20 µs 一个包），收得慢：1200 字节每 960 µs = 10 Mbps
        frame(&mut c, 1, 20, 20, 960, None);
        // 第一个容量样本直接用（起步时估计很快落到实际值）
        assert_eq!(c.capacity_bps(), 10_000_000);
        // 第二个（20 Mbps，权重一半）→ 15 Mbps
        frame(&mut c, 2, 20, 20, 480, None);
        assert_eq!(c.capacity_bps(), 15_000_000);
        // 之后明显低于估计（5 Mbps < 15 × 0.7）：第一次照常平滑（权重 1/3），连着第二次直接降到样本
        frame(&mut c, 3, 20, 20, 1920, None);
        assert!(c.capacity_bps() > 8_000_000, "{}", c.capacity_bps());
        frame(&mut c, 4, 20, 20, 1920, None);
        assert_eq!(c.capacity_bps(), 5_000_000);
    }

    #[test]
    fn batched_arrivals_count_at_most_the_send_rate() {
        let mut c = cc();
        // 发送 480 µs 一个包（20 Mbps），接收端成批读包：到达挤在 20 µs 里（看起来 480 Mbps）
        frame(&mut c, 1, 20, 480, 20, None);
        assert_eq!(
            c.capacity_bps(),
            20_000_000,
            "按发送速率算，不按挤在一起的到达"
        );
    }

    #[test]
    fn pacing_slows_down_once_the_bottleneck_is_found() {
        let mut c = FrameCc::new(Profile::STABLE, 20_000_000, 100_000, 200_000_000);
        frame(&mut c, 1, 20, 20, 960, None);
        for id in 2..=10 {
            frame(&mut c, id, 1, 0, 0, None);
            let p = c.pacing_bps().unwrap_or(0) * 1000 / c.capacity_bps();
            assert!(
                (1_100..=1_250).contains(&p),
                "找到瓶颈以后只比估计快一点：{p}‰"
            );
        }
    }

    #[test]
    fn small_frames_and_single_packets_do_not_move_the_estimate() {
        let mut c = cc();
        frame(&mut c, 1, 1, 0, 0, None);
        assert_eq!(c.capacity_bps(), 2_000_000, "一个包的帧没有跨度，不算");
    }

    #[test]
    fn random_loss_still_measures_the_received_rate() {
        let mut c = cc();
        frame(&mut c, 1, 20, 480, 480, Some(7));
        assert!(
            c.capacity_bps() >= 18_000_000,
            "丢一个包，收包速率按收到的算：{}",
            c.capacity_bps()
        );
    }

    #[test]
    fn pacing_is_faster_than_the_estimate_and_varies_per_frame() {
        let mut c = cc();
        let mut seen = std::collections::BTreeSet::new();
        for id in 1..=20 {
            frame(&mut c, id, 2, 10, 10, None);
            let p = c.pacing_bps().unwrap_or(0);
            assert!(p >= c.capacity_bps() * 5 / 4 && p <= c.capacity_bps() * 2);
            seen.insert(p * 1000 / c.capacity_bps());
        }
        assert!(seen.len() > 5, "节奏倍数逐帧变化：{seen:?}");
    }

    #[test]
    fn the_start_probe_is_a_lower_bound() {
        let mut c = cc();
        c.on_start_probe(Time(0), 30_000_000);
        assert_eq!(c.capacity_bps(), 30_000_000);
        c.on_start_probe(Time(0), 1_000_000);
        assert_eq!(c.capacity_bps(), 30_000_000, "下界只抬高");
        assert!(c.state_line().is_some_and(|l| l.contains("30000")));
        assert_eq!(c.rate_bps(), 21_000_000, "码率按容量的 70%");
        assert_eq!(c.name(), "frame-v1");
        assert!(c.uses_reports());
    }
}
