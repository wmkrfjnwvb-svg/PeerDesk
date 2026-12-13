//! 只复核同一路径上独立测到过的交付量。原片间隔仍由逐帧估计器独立采纳。
use super::{SentPacket, Time, APP_LIMITED_AFTER_US};
use crate::cc::report::{PacketKind, PacketResult, DELTA_UNIT_US};
use crate::estimator::{FrameEvidence, FrameObservation};
use crate::framecc::{MIN_ARRIVED_TO_RAISE, MIN_LENGTH, MIN_SPAN_US};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Window {
    path_start: Option<Time>,
    peak: u64,
    drop_at: Option<Time>,
    original: Option<SentPacket>,
    sent: VecDeque<(Time, u32)>,
    gaps: VecDeque<Gap>,
}

struct Gap {
    sent: Time,
    bytes: u64,
    bps: u64,
}

impl Window {
    pub fn change_path(&mut self, now: Time) {
        *self = Self {
            path_start: Some(now),
            ..Self::default()
        };
    }

    #[cfg(feature = "h264-arrival-ceiling")]
    pub fn note_ceiling(&mut self, sample: FrameObservation, bps: u64) {
        if sample.kind == FrameEvidence::Unconfirmed
            && bps > self.peak
            && self.path_start.is_none_or(|start| sample.sent_at > start)
        {
            self.peak = bps;
            self.drop_at = None;
            self.gaps.clear();
        }
    }

    pub fn observe(&mut self, sample: FrameObservation) {
        if sample.kind == FrameEvidence::Unconfirmed
            || self.path_start.is_some_and(|start| sample.sent_at <= start)
        {
            return;
        }
        if sample.kind == FrameEvidence::Capacity && sample.bps < self.peak {
            self.drop_at = Some(sample.available_at);
            self.gaps.clear();
        } else if sample.bps >= self.peak {
            self.peak = sample.bps;
            self.drop_at = None;
            self.gaps.clear();
        }
    }

    /// 只有同一帧同一交网时刻的原片与首个校验可组成样本。尺寸以实发为准。
    pub fn sent(&mut self, pkt: SentPacket, single: bool, check: Option<u32>) {
        if self.drop_at.is_none() {
            return;
        }
        self.expire(pkt.send_time);
        if let Some(first) = self.original.take() {
            if first.frame.is_some()
                && first.frame == check
                && first.send_time == pkt.send_time
                && first.seq.wrapping_add(1) == pkt.seq
                && pkt.kind == PacketKind::Media
            {
                self.sent.push_back((first.send_time, first.seq));
            }
        }
        if single && pkt.kind == PacketKind::Media {
            self.original = Some(pkt);
        }
    }

    fn expire(&mut self, now: Time) {
        while self
            .sent
            .front()
            .is_some_and(|(t, _)| now.since(*t) >= APP_LIMITED_AFTER_US)
        {
            self.sent.pop_front();
        }
        // 少量已复核的间隔按反馈先后到达，不一定按出队顺序。
        self.gaps
            .retain(|g| now.since(g.sent) < APP_LIMITED_AFTER_US);
    }

    pub fn report(&mut self, now: Time, packets: &[PacketResult]) -> Option<u64> {
        let since = self.drop_at?;
        self.expire(now);
        if packets.iter().any(|p| p.recv_time.is_none()) {
            self.gaps.clear();
            self.sent.clear();
            return None;
        }
        for pair in packets.windows(2) {
            let [a, b] = pair else {
                continue;
            };
            if a.sent.send_time < since || b.sent.seq != a.sent.seq.wrapping_add(1) {
                continue;
            }
            let key = (a.sent.send_time, a.sent.seq);
            let Some(i) = self.sent.iter().position(|p| *p == key) else {
                continue;
            };
            self.sent.remove(i);
            let gap = b.recv_time?.since(a.recv_time?);
            if gap < MIN_SPAN_US {
                continue;
            }
            let bytes = u64::from(b.sent.size);
            let bps = bytes.saturating_mul(8_000_000) / gap.saturating_add(DELTA_UNIT_US);
            self.gaps.push_back(Gap {
                sent: a.sent.send_time,
                bytes,
                bps,
            });
        }
        let required = MIN_ARRIVED_TO_RAISE as usize;
        while self.gaps.len() > required {
            self.gaps.pop_front();
        }
        if self.gaps.len() < required || self.gaps.iter().map(|g| g.bytes).sum::<u64>() < MIN_LENGTH
        {
            return None;
        }
        let rate = self.gaps.iter().map(|g| g.bps).min()?.min(self.peak);
        self.gaps.clear();
        Some(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::PacketKind;
    use crate::estimator::FrameEvidence;

    #[test]
    fn feedback_order_cannot_extend_a_departure_lease() {
        let mut w = dropped();
        w.gaps.push_back(Gap {
            sent: Time(200_000),
            bytes: 1000,
            bps: 600_000,
        });
        w.gaps.push_back(Gap {
            sent: Time(100_000),
            bytes: 1000,
            bps: 600_000,
        });
        w.expire(Time(600_000));
        assert_eq!(w.gaps.len(), 1);
        assert_eq!(w.gaps[0].sent, Time(200_000));
    }

    #[test]
    fn late_old_path_observation_cannot_seed_a_new_path_ceiling() {
        let mut w = dropped();
        w.change_path(Time(15_000));
        let mut late = sample(700_000, FrameEvidence::LowerBound);
        late.available_at = Time(20_000);
        w.observe(late);
        let mut new = sample(180_000, FrameEvidence::Capacity);
        new.sent_at = Time(25_000);
        new.available_at = Time(30_000);
        w.observe(new);
        for i in 4..7 {
            assert_eq!(pair(&mut w, i, i, 12000), None);
        }
    }

    fn sample(bps: u64, kind: FrameEvidence) -> FrameObservation {
        FrameObservation {
            frame: 3,
            sent_at: Time(1000),
            available_at: Time(10000),
            bps,
            kind,
        }
    }
    fn dropped() -> Window {
        let mut w = Window::default();
        w.observe(sample(560_000, FrameEvidence::LowerBound));
        w.observe(sample(186_000, FrameEvidence::Capacity));
        w
    }
    fn pair(w: &mut Window, i: u32, check: u32, gap: u64) -> Option<u64> {
        let t = Time(u64::from(i) * 100_000);
        let orig = SentPacket {
            seq: i * 2,
            send_time: t,
            size: 1000,
            kind: PacketKind::Media,
            frame: Some(i),
        };
        let parity = SentPacket {
            seq: i * 2 + 1,
            frame: None,
            ..orig
        };
        w.sent(orig, true, None);
        w.sent(parity, false, Some(check));
        w.report(
            t.plus(80_000),
            &[
                PacketResult {
                    sent: orig,
                    recv_time: Some(t.plus(30_000)),
                },
                PacketResult {
                    sent: parity,
                    recv_time: Some(t.plus(30_000 + gap)),
                },
            ],
        )
    }
    #[test]
    fn only_an_independently_observed_rate_can_be_restored() {
        let mut w = dropped();
        assert_eq!(pair(&mut w, 4, 4, 11000), None);
        assert_eq!(pair(&mut w, 5, 5, 12000), None);
        assert_eq!(pair(&mut w, 6, 6, 9000), Some(560_000));
        let mut no = Window::default();
        no.observe(sample(560_000, FrameEvidence::Unconfirmed));
        no.observe(sample(186_000, FrameEvidence::Capacity));
        for i in 4..10 {
            assert_eq!(pair(&mut no, i, i, 9000), None);
        }
    }
    #[test]
    fn weakest_gap_includes_one_clock_quantum() {
        let mut w = dropped();
        pair(&mut w, 4, 4, 13000);
        pair(&mut w, 5, 5, 15750);
        assert_eq!(pair(&mut w, 6, 6, 9000), Some(500_000));
    }
    #[test]
    fn a_mismatched_frame_loss_or_stale_run_cannot_complete_a_sample() {
        let mut w = dropped();
        pair(&mut w, 4, 4, 9000);
        pair(&mut w, 5, 5, 9000);
        assert_eq!(pair(&mut w, 6, 7, 9000), None);
        assert_eq!(pair(&mut w, 14, 14, 9000), None);
        pair(&mut w, 15, 15, 9000);
        let lost = SentPacket {
            seq: 32,
            send_time: Time(1_600_000),
            size: 1000,
            kind: PacketKind::Media,
            frame: Some(16),
        };
        w.report(
            Time(1_680_000),
            &[PacketResult {
                sent: lost,
                recv_time: None,
            }],
        );
        assert_eq!(pair(&mut w, 17, 17, 9000), None);
    }
}
