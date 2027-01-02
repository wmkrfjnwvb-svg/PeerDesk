//! 帧太小就量不出宽链路变窄：只能证实，不能往下降。
//!
//! 30 Mbps 上一个 4 KB 的帧占线 1 毫秒。收端线程晚醒几毫秒、Wi-Fi 攒一批再交，收包跨度就成了 9 毫秒，算出来只有 4 Mbps。
//! 实机局域网上这样的帧接连来三个，容量 30 → 4 Mbps，后面 250 KB 的大帧按 6 Mbps 发（2027-01-01 10:06:50）。
//! 抖动加上去的时间和帧的大小无关，所以看这一帧按现在的估计本来要占线多久：不到一次可信的测量那么长就不算数。
//! 门槛跟着估计走，1 Mbps 上一两 KB 的帧照样能降。
//!
//! 链路真的变窄时，每一帧都按同一个速率到：连着 [`AGREE`] 帧量到差不多的速率，小帧也算数。抖动只碰到个别帧，中间总有快的。
//! 已经在排队、或者拉长了 [`DECISIVE_STRETCH_US`] 以上时照旧。

use super::{Span, Time, DECISIVE_STRETCH_US, MIN_SPAN_US};

/// 一帧开头那个包比最近最快的晚这么久，就是前面已经在排队。
const QUEUED_US: u64 = 30_000;
/// 连着这么多帧量到的速率都和前面的平均相差不到一半，就是链路的速率。
const AGREE: u32 = 5;
/// 最快的传输时间记多久。分两段轮换，实际记住 5 到 10 秒。
const BASE_US: u64 = 5_000_000;
/// 两端时钟不同，差值可能是负的，先加上它再减。
const CLOCK_SHIFT_US: u64 = 1 << 62;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SizeProof {
    on: bool,
    /// 上一段和这一段里最快的传输时间（加过 [`CLOCK_SHIFT_US`]）。
    fastest: [Option<u64>; 2],
    turned: Option<Time>,
    /// 连着几帧的速率差不多，以及它们的速率（字节每秒）。
    agreed: (u32, u64),
    /// 挡下过几次（诊断用）。
    hits: u32,
}

impl SizeProof {
    pub(super) const fn set(&mut self, on: bool) {
        self.on = on;
    }

    pub(super) const fn hit(&mut self) {
        self.hits = self.hits.saturating_add(1);
    }

    pub(super) const fn hits(&self) -> u32 {
        self.hits
    }

    /// 这一帧能不能当“链路变窄”的证据。
    pub(super) fn accepts(&self, span: &Span, estimate_bps: u64, stretch_us: u64) -> bool {
        let airtime = span.received.saturating_mul(8_000_000) / estimate_bps.max(1);
        !self.on
            || airtime >= MIN_SPAN_US
            || stretch_us >= DECISIVE_STRETCH_US
            || self.agreed.0 >= AGREE
            || self.queued(span)
    }

    /// 又量到一帧的收包速率，分类之前调用。
    pub(super) const fn measured(&mut self, bytes_per_s: u64) {
        let (count, rate) = self.agreed;
        self.agreed = if bytes_per_s.abs_diff(rate).saturating_mul(2) <= rate {
            (count.saturating_add(1), rate.midpoint(bytes_per_s))
        } else {
            (1, bytes_per_s)
        };
    }

    fn queued(&self, span: &Span) -> bool {
        let fastest = self.fastest.iter().flatten().min();
        fastest
            .zip(transit(span))
            .is_some_and(|(fastest, (_, now))| now.saturating_sub(*fastest) >= QUEUED_US)
    }

    pub(super) fn observe(&mut self, span: &Span) {
        let Some((sent, transit)) = transit(span) else {
            return;
        };
        if self.turned.is_none_or(|t| sent.since(t) >= BASE_US) {
            let [_, last] = self.fastest;
            (self.fastest, self.turned) = ([last, None], Some(sent));
        }
        let [_, recent] = &mut self.fastest;
        *recent = Some(recent.map_or(transit, |t| t.min(transit)));
    }
}

fn transit(span: &Span) -> Option<(Time, u64)> {
    let (sent, recv) = span.lead?;
    let shifted = recv?.micros().saturating_add(CLOCK_SHIFT_US);
    Some((sent, shifted.saturating_sub(sent.micros())))
}

#[cfg(test)]
mod tests {
    use crate::adaptive::Profile;
    use crate::cc::report::{PacketKind, PacketResult, SentPacket};
    use crate::estimator::RateEstimator;
    use crate::framecc::FrameCc;
    use crate::time::Time;
    use std::num::NonZeroU32;

    fn link(start_bps: u64, on: bool) -> FrameCc {
        let mut c = FrameCc::new(Profile::STABLE, start_bps, 100_000, 30_000_000);
        c.set_size_proof(on);
        c
    }

    /// 一帧 `count` 个 1200 字节的包同时发出，第一个包路上走 `delay_us`，之后每隔 `gap_us` 到一个。
    fn burst(c: &mut FrameCc, frame: u32, count: u32, delay_us: u64, gap_us: u64) {
        let at = u64::from(frame) * 300_000;
        let mut results = Vec::new();
        for i in 0..count {
            let sent = SentPacket {
                seq: frame * 1000 + i,
                send_time: Time(at),
                size: 1_200,
                kind: PacketKind::Media,
                frame: Some(frame),
            };
            c.on_sent(sent.send_time, &sent);
            c.on_frame_packet_count(frame, NonZeroU32::new(count).unwrap());
            results.push(PacketResult {
                sent,
                recv_time: Some(Time(at + delay_us + u64::from(i) * gap_us)),
            });
        }
        c.on_report(Time(at + 250_000), &results, 10_000);
    }

    /// 实机 10:06:50：三个 4 KB 左右的帧各被拉长 7–9 毫秒，30 → 22 → 17 → 4 Mbps。
    #[test]
    fn late_wakeups_around_small_frames_do_not_cut_a_wide_link() {
        for (on, low, high) in [
            (false, 3_000_000, 5_000_000),
            (true, 30_000_000, 30_000_000),
        ] {
            let mut c = link(30_000_000, on);
            for frame in 1..=3 {
                burst(&mut c, frame, 4, 5_000, 3_000);
            }
            assert!(
                (low..=high).contains(&c.capacity_bps()),
                "开关 {on}：{}",
                c.capacity_bps()
            );
        }
    }

    #[test]
    fn the_same_small_frames_still_cut_when_they_are_big_for_the_link() {
        let mut c = link(2_000_000, true);
        for frame in 1..=3 {
            burst(&mut c, frame, 2, 5_000, 30_000);
        }
        assert!(c.capacity_bps() < 1_000_000, "{}", c.capacity_bps());
    }

    #[test]
    fn a_large_frame_or_a_standing_queue_still_cuts_a_wide_link() {
        let mut c = link(30_000_000, true);
        burst(&mut c, 1, 100, 5_000, 3_200);
        assert!(c.capacity_bps() < 30_000_000, "大帧照旧");

        // 队列每帧多排 5 毫秒，夹着快的，速率不一致。排到 30 毫秒之前不算
        let mut c = link(30_000_000, true);
        let gap = |frame| if frame % 3 == 0 { 500 } else { 9_000 };
        for frame in 1..=6 {
            burst(&mut c, frame, 4, u64::from(frame) * 5_000, gap(frame));
        }
        assert_eq!(c.capacity_bps(), 30_000_000);
        for frame in 7..=11 {
            burst(&mut c, frame, 4, u64::from(frame) * 5_000, gap(frame));
        }
        assert!(c.capacity_bps() < 25_000_000, "{}", c.capacity_bps());
    }

    /// 链路真的窄到 4 Mbps：每一帧都按这个速率到，第五帧起算数。
    #[test]
    fn small_frames_that_all_arrive_at_the_same_rate_cut_a_wide_link() {
        let mut c = link(30_000_000, true);
        for frame in 1..=4 {
            burst(&mut c, frame, 4, 5_000, 2_400);
        }
        assert_eq!(c.capacity_bps(), 30_000_000);
        for frame in 5..=7 {
            burst(&mut c, frame, 4, 5_000, 2_400);
        }
        assert!(c.capacity_bps() < 5_000_000, "{}", c.capacity_bps());
    }
}
