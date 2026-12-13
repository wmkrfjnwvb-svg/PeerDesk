//! 同路径容量曾下滑时，复核原片与校验同时出队后的交付间隔。
use super::{SentPacket, Time};
use crate::cc::report::PacketResult;
use crate::estimator::FrameObservation;

#[derive(Default)]
pub(super) struct Window;
impl Window {
    pub fn sent(&mut self, _pkt: SentPacket, _single: bool, _check: Option<u32>) {}
    pub fn observe(&mut self, _s: FrameObservation) {}
    pub fn report(&mut self, _now: Time, _packets: &[PacketResult]) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::PacketKind;
    use crate::estimator::FrameEvidence;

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
