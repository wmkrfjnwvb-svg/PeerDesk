//! 降档只消费已分类的样本和测量条件。原片记录与交付记录都由外层维护。
use super::{
    Span, Time, DECISIVE_STRETCH_US, DROP_PERMILLE, JUMP_AFTER, PACER_TICK_US, SMOOTH_PERMILLE,
};
#[cfg(feature = "network-trace")]
use crate::trace::network::{self as diag, Key as TraceKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Timing {
    Independent,
    Batch,
    Compressed,
    // 两三片在单个发送节拍内交网且没有丢失。没有独立的发送跨度。
    SmallBatch(Time),
}

impl Timing {
    pub(super) fn of(span: &Span, jitter_us: u64) -> Self {
        let (Some(first), Some(last), Some(start), Some(end)) = (
            span.first_send,
            span.last_send,
            span.first_recv,
            span.last_recv,
        ) else {
            return Self::Independent;
        };
        if span.lost > 0 || last.since(first) >= PACER_TICK_US {
            Self::Independent
        } else if end.since(start) <= jitter_us {
            Self::Compressed
        } else if span.arrived <= super::MIN_ARRIVED_TO_RAISE {
            Self::SmallBatch(first)
        } else {
            Self::Batch
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Descent {
    pub(super) lows: u32,
    /// 不采用那次压缩上调时，按相同权重平滑到第三个低样本之前的容量。
    without_peak_bps: Option<u64>,
    first_low_at: Option<Time>,
    first_receive_only: bool,
    /// 触发直接降档的前一次弱证据的到达时间和实测速率。
    batch: Option<(Time, u64)>,
}

impl Descent {
    pub(super) fn restart(&mut self, before_rise: Option<u64>) {
        self.lows = 0;
        self.first_low_at = None;
        self.first_receive_only = false;
        self.batch = None;
        self.without_peak_bps = before_rise;
    }

    pub(super) fn direct(&self) -> bool {
        self.lows >= JUMP_AFTER
    }

    /// 已在途的帧没有经历第一次降档，不能证明调整后的节奏还有余量。
    pub(super) fn without_peak(&self, sent: Option<Time>) -> Option<u64> {
        if self.lows != JUMP_AFTER || sent? <= self.first_low_at? {
            return None;
        }
        self.without_peak_bps
    }

    pub(super) fn update(
        &mut self,
        current: u64,
        measured: u64,
        stretch_us: u64,
        samples: u64,
        timing: Timing,
        at: Option<Time>,
    ) -> u64 {
        let low = measured.saturating_mul(1000) < current.saturating_mul(DROP_PERMILLE);
        // X53 的滚动中多个小帧早已在途。连续到达的反馈共用同一段抖动，
        // 并未检验刚降过的节奏。只在原估计宽裕、落差超过四倍时继续平滑。
        // 丢失、有独立发送跨度或决定性拉长仍照常降档。
        const WIDE_BPS: u64 = 8_000_000;
        const COLLAPSE_RATIO: u64 = 4;
        let weak = matches!(timing, Timing::SmallBatch(_) | Timing::Batch);
        let abrupt = weak
            && measured.saturating_mul(COLLAPSE_RATIO) < current
            && current >= WIDE_BPS
            && stretch_us < DECISIVE_STRETCH_US;
        // X54 的前两次回报只隔 15 ms。两个只靠接收间隔估算的低样本挤在
        // 一个控制周期内，隔了整个排队观察期才有新证据时再重新计数。
        // 如果前两次已经跨过一个控制周期，保留原来的连续降速判断。
        const CONTROL_INTERVAL_US: u64 = 25_000;
        // 若第三份回报连第二次的实测速率都明显达不到，它提供了新的
        // 降速证据。沿用控制器的显著下降门槛，不能只按回报间隔丢弃。
        if abrupt
            && self.first_receive_only
            && self
                .batch
                .zip(self.first_low_at)
                .is_some_and(|((second, rate), first)| {
                    second.since(first) < CONTROL_INTERVAL_US
                        && measured.saturating_mul(1000) >= rate.saturating_mul(DROP_PERMILLE)
                        && at.is_some_and(|now| now.since(second) >= DECISIVE_STRETCH_US)
                })
        {
            self.restart(None);
        }
        let related = abrupt
            && matches!(
                (timing, self.batch),
                (Timing::SmallBatch(sent), Some((observed, _))) if sent <= observed
            );
        if !related || !low {
            self.lows = if low { self.lows.saturating_add(1) } else { 0 };
            self.batch = if self.lows == JUMP_AFTER - 1 && weak {
                at.map(|time| (time, measured))
            } else {
                None
            };
        }
        if !low || !weak {
            self.without_peak_bps = None;
        }
        if self.lows == 1 {
            self.first_low_at = at;
            self.first_receive_only = weak;
        }
        #[cfg(feature = "network-trace")]
        diag::event("descent.mode", TraceKey::None, || {
            format!(
                "current_bps={current} measured_bps={measured} stretch_us={stretch_us} \
                    samples={samples} timing={timing:?} lows={} jump_after={JUMP_AFTER} direct={}",
                self.lows,
                self.direct(),
            )
        });
        if self.direct() {
            return measured;
        }
        let stretched = stretch_us.saturating_mul(1000) / DECISIVE_STRETCH_US;
        let weight = SMOOTH_PERMILLE.max(1000 / samples).max(stretched).min(1000);
        #[cfg(feature = "network-trace")]
        diag::event("descent.smooth", TraceKey::None, || {
            format!("weight_permille={weight} floor_permille={SMOOTH_PERMILLE} decisive_us={DECISIVE_STRETCH_US}")
        });
        let smooth = |estimate: u64| {
            let keep = estimate.saturating_mul(1000 - weight);
            keep.saturating_add(measured.saturating_mul(weight)) / 1000
        };
        self.without_peak_bps = self.without_peak_bps.map(smooth);
        smooth(current)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framecc::MIN_ARRIVED_TO_RAISE;

    #[test]
    fn short_batches_already_in_flight_share_the_jitter_observation() {
        // X53 原始轨迹生成的桌面仿真，在发送端 29.5 秒附近的回报。
        let mut d = Descent::default();
        let mut capacity = 30_000_000;
        for (t, sent, bps, stretched, expected) in [
            (27_000_000, 26_850_000, 1_812_800, 5_000, 21_543_840),
            (29_502_894, 29_299_000, 864_472, 16_750, 15_340_029),
            (29_558_376, 29_332_000, 604_120, 24_750, 10_919_256),
            (29_606_762, 29_399_000, 251_728, 26_250, 7_718_997),
        ] {
            capacity = d.update(
                capacity,
                bps,
                stretched,
                100,
                Timing::SmallBatch(Time(sent)),
                Some(Time(t)),
            );
            assert_eq!(capacity, expected);
        }
        assert!(!d.direct());
        assert_eq!(d.batch, Some((Time(29_502_894), 864_472)));
        assert_eq!(d.lows, 2);
    }

    #[test]
    fn a_stale_pair_of_receive_only_lows_cannot_collapse_the_next_burst() {
        // X54 的 639、640、649 帧原片都收齐，交网跨度均不足一个节拍。
        let mut d = Descent::default();
        let mut capacity = 24_980_504;
        for (t, measured, stretch, expected) in [
            (23_010_249, 7_098_280, 6994, 19_615_836),
            (23_025_213, 5_017_800, 7741, 15_236_425),
            (23_324_136, 3_797_328, 9735, 11_804_695),
        ] {
            capacity = d.update(
                capacity,
                measured,
                stretch,
                100,
                Timing::Batch,
                Some(Time(t)),
            );
            assert_eq!(capacity, expected);
        }
        assert_eq!(d.lows, 1);
        assert_eq!(d.first_low_at, Some(Time(23_324_136)));
        assert_eq!(d.batch, None);
        // 下一组连续收到的独立证据仍能跟上真实降速。
        for at in [23_350_000, 23_380_000] {
            capacity = d.update(
                capacity,
                2_000_000,
                20_000,
                100,
                Timing::Batch,
                Some(Time(at)),
            );
        }
        assert_eq!(capacity, 2_000_000);
    }

    #[test]
    fn another_large_decrease_after_a_gap_is_still_independent_evidence() {
        // hist-batch，三次采样的接收跨度都为 18 ms。第三次虽晚到，
        // 传输速率从 4.28 Mbps 再跌至 1.30 Mbps，应当及时降档。
        let mut d = Descent::default();
        let mut capacity = 24_533_328;
        for (at, measured) in [
            (1_134_000, 2_050_216),
            (1_152_000, 4_280_440),
            (1_494_000, 1_304_888),
        ] {
            capacity = d.update(
                capacity,
                measured,
                18_000,
                100,
                Timing::Batch,
                Some(Time(at)),
            );
        }
        assert!(d.direct());
        assert_eq!(capacity, 1_304_888);
    }

    #[test]
    fn independent_lows_are_not_discarded_when_the_third_report_is_late() {
        // X02 在 17.2 秒附近，两个样本相隔 103 ms，第三个跨过 500 ms。
        for (first, gap) in [
            (Timing::SmallBatch(Time(1)), 103_274),
            (Timing::SmallBatch(Time(1)), 25_000),
            (Timing::Independent, 15_000),
        ] {
            let mut d = Descent::default();
            let mut capacity = 30_000_000;
            for (at, rate, timing) in [
                (17_195_243, 1_103_448, first),
                (
                    17_195_243 + gap,
                    1_124_320,
                    Timing::SmallBatch(Time(17_175_386)),
                ),
                (17_799_742, 781_472, Timing::SmallBatch(Time(17_675_763))),
            ] {
                capacity = d.update(capacity, rate, 14_250, 100, timing, Some(Time(at)));
            }
            assert!(d.direct());
            assert_eq!(capacity, 781_472);
        }
    }

    #[test]
    fn genuine_decreases_keep_their_full_weight() {
        for (condition, current, measured, stretch) in [
            (Timing::SmallBatch(Time(101)), 15_000_000, 600_000, 24_750),
            (Timing::Independent, 15_000_000, 600_000, 24_750),
            (Timing::Batch, 15_000_000, 600_000, 24_750),
            (
                Timing::SmallBatch(Time(99)),
                15_000_000,
                600_000,
                DECISIVE_STRETCH_US,
            ),
            (Timing::SmallBatch(Time(99)), 7_999_999, 600_000, 24_750),
            (Timing::SmallBatch(Time(99)), 15_000_000, 4_000_000, 24_750),
        ] {
            let mut d = Descent {
                lows: JUMP_AFTER - 1,
                batch: Some((Time(100), 600_000)),
                ..Descent::default()
            };
            assert_eq!(
                d.update(current, measured, stretch, 100, condition, Some(Time(130))),
                measured
            );
            assert!(d.direct());
        }
    }

    #[test]
    fn only_a_small_lossless_single_send_batch_is_eligible() {
        let mut span = Span::default();
        for i in 0..MIN_ARRIVED_TO_RAISE {
            span.sent_at(Time(10), 4_000_000, 1200);
            span.record(Time(10), Some(Time(15_000 + u64::from(i) * 9_000)), 1200);
        }
        assert_eq!(Timing::of(&span, 1_000), Timing::SmallBatch(Time(10)));
        let mut lost = span;
        lost.sent_at(Time(10), 4_000_000, 1200);
        lost.record(Time(10), None, 1200);
        assert_eq!(Timing::of(&lost, 1_000), Timing::Independent);
        span.sent_at(Time(10), 4_000_000, 1200);
        span.record(Time(10), Some(Time(44_000)), 1200);
        assert_eq!(Timing::of(&span, 1_000), Timing::Batch);
    }
}
