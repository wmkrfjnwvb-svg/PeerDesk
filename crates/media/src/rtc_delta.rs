//! Feedback for adjacent software H.264 changes. All budgets and sizes here
//! exclude the SEI allowance already reserved by the desktop adapter.
use super::{Time, REFINE_AFTER_US};

/// Identity from the scheduler, independent of local codec submission tokens.
#[derive(Debug, Clone, Copy)]
pub struct Cadence {
    pub source: u64,
    pub capture_seq: Option<u64>,
    pub fps: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Slot {
    pub cadence: Cadence,
    pub at: Time,
    pub rate: u64,
    pub target: u64,
    pub size: (u16, u16),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Delta {
    slot: Slot,
    actual: u64,
    offset: u64,
}

impl Slot {
    /// For A -> B -> C, only A's unused portion can offset B's excess
    /// when estimating C. Never add spare bytes to C's encoder budget.
    pub fn adjacent(self, previous: Option<Delta>) -> Option<Delta> {
        let prior = previous?;
        let p = prior.slot;
        let us = self.at.since(p.at);
        let contiguous = match (p.cadence.capture_seq, self.cadence.capture_seq) {
            (Some(old), Some(new)) => old.wrapping_add(1) == new,
            (None, None) => true,
            _ => false,
        };
        (contiguous
            && p.cadence.source.checked_add(1) == Some(self.cadence.source)
            && p.size == self.size
            && p.cadence.fps == self.cadence.fps
            && self.cadence.fps > 0
            && p.rate > 0
            && self.rate >= p.rate
            && self.target >= p.target
            && us > 0
            && us < REFINE_AFTER_US
            && us * u64::from(self.cadence.fps) < 2_000_000)
            .then_some(prior)
    }

    pub fn completed(self, actual: u64, previous: Option<Delta>) -> Delta {
        let spare = previous.map_or(0, |p| {
            let elapsed = self.at.since(p.slot.at) * u64::from(self.cadence.fps);
            // A shortened interval cannot earn an entire slot.
            let earned = u128::from(p.slot.target) * u128::from(elapsed.min(1_000_000)) / 1_000_000;
            u64::try_from(earned)
                .unwrap_or(p.slot.target)
                .saturating_sub(p.actual)
        });
        Delta {
            slot: self,
            actual,
            offset: spare.min(actual.saturating_sub(self.target)),
        }
    }
}

impl Delta {
    pub fn offset_for(self, target: u64) -> u64 {
        self.offset.min(self.actual.saturating_sub(target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn slot(source: u64) -> Slot {
        Slot {
            cadence: Cadence {
                source,
                capture_seq: None,
                fps: 30,
            },
            at: Time(source * 33_334),
            rate: 260_000,
            target: 1_000,
            size: (640, 360),
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn suspending_the_video_allocation_clears_prior_spending() {
        let mut encoder = crate::H264Encoder::new(30).with_external_rate_control();
        let a = slot(1).completed(600, None);
        let b = slot(2);
        encoder.rtc_delta = Some(b.completed(1300, b.adjacent(Some(a))));
        assert_eq!(
            slot(3)
                .adjacent(encoder.rtc_delta)
                .unwrap()
                .offset_for(1000),
            300
        );
        encoder.reset_rtc_delta();
        assert!(slot(3).adjacent(encoder.rtc_delta).is_none());
    }

    #[test]
    fn spare_expires_after_one_change_and_only_offsets_overshoot() {
        let a = slot(1).completed(600, None);
        let b = slot(2);
        for (bytes, offset) in [(1000, 0), (1001, 1), (1300, 300), (1401, 400)] {
            let delta = b.completed(bytes, b.adjacent(Some(a)));
            assert_eq!(delta.offset_for(1000), offset);
            let c = slot(3);
            assert_eq!(
                c.completed(1370, c.adjacent(Some(delta))).offset_for(1000),
                0
            );
        }
        let early = Slot {
            at: a.slot.at.plus(25_000),
            ..b
        };
        assert_eq!(
            early
                .completed(1300, early.adjacent(Some(a)))
                .offset_for(1000),
            150
        );
    }

    #[test]
    fn adjacent_source_ids_do_not_hide_missed_capture_updates() {
        let mut a = slot(1);
        let mut b = slot(2);
        a.cadence.capture_seq = Some(10);
        let previous = Some(a.completed(500, None));
        assert!(b.adjacent(previous).is_none());
        b.cadence.capture_seq = Some(12);
        assert!(b.adjacent(previous).is_none());
        b.cadence.capture_seq = Some(11);
        assert!(b.adjacent(previous).is_some());
        a.cadence.capture_seq = Some(u64::MAX);
        b.cadence.capture_seq = Some(0);
        assert!(b.adjacent(Some(a.completed(500, None))).is_some());
    }

    #[test]
    fn a_cut_gap_or_resize_discards_the_offset() {
        let a = slot(1).completed(600, None);
        let b = slot(2);
        let delta = b.completed(1300, b.adjacent(Some(a)));
        assert_eq!(delta.offset_for(1200), 100);
        assert_eq!(delta.offset_for(1300), 0);
        let c = slot(3);
        assert_eq!(c.adjacent(Some(delta)).unwrap().offset_for(1000), 300);
        for next in [
            slot(4),
            Slot { at: b.at, ..c },
            Slot {
                at: b.at.plus(66_667),
                ..c
            },
            Slot {
                cadence: Cadence {
                    source: 3,
                    capture_seq: None,
                    fps: 24,
                },
                target: 1100,
                ..c
            },
            Slot {
                size: (1280, 720),
                ..c
            },
            Slot { rate: 259_999, ..c },
            Slot { target: 999, ..c },
        ] {
            assert!(next.adjacent(Some(delta)).is_none());
        }
    }
}
