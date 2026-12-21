//! Feedback for adjacent software H.264 changes. All budgets and sizes here
//! exclude the SEI allowance already reserved by the desktop adapter.
use super::{Time, REFINE_AFTER_US};

/// Identity from the scheduler, independent of local codec submission tokens.
#[derive(Debug, Clone, Copy)]
pub struct Cadence {
    pub source: u64,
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
        (p.cadence.source.checked_add(1) == Some(self.cadence.source)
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
    pub fn offset(self) -> u64 {
        self.offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn slot(source: u64) -> Slot {
        Slot {
            cadence: Cadence { source, fps: 30 },
            at: Time(source * 33_334),
            rate: 260_000,
            target: 1_000,
            size: (640, 360),
        }
    }

    #[test]
    fn spare_expires_after_one_change_and_only_offsets_overshoot() {
        let a = slot(1).completed(600, None);
        let b = slot(2);
        for (bytes, offset) in [(1000, 0), (1001, 1), (1300, 300), (1401, 400)] {
            let delta = b.completed(bytes, b.adjacent(Some(a)));
            assert_eq!(delta.offset(), offset);
            let c = slot(3);
            assert_eq!(c.completed(1370, c.adjacent(Some(delta))).offset(), 0);
        }
        let early = Slot {
            at: a.slot.at.plus(25_000),
            ..b
        };
        assert_eq!(early.completed(1300, early.adjacent(Some(a))).offset(), 150);
    }

    #[test]
    fn a_cut_gap_or_resize_discards_the_offset() {
        let a = slot(1).completed(600, None);
        let b = slot(2);
        let delta = b.completed(1300, b.adjacent(Some(a)));
        let c = slot(3);
        assert_eq!(c.adjacent(Some(delta)).unwrap().offset(), 300);
        for next in [
            slot(4),
            Slot { at: b.at, ..c },
            Slot {
                at: b.at.plus(66_667),
                ..c
            },
            Slot {
                cadence: Cadence { source: 3, fps: 24 },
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
