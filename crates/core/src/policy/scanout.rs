//! Bounded selection at the actual viewer refresh. There is no playout
//! timer here: a lone image always leaves on the first available refresh.

/// One 60 Hz refresh, including rounding to whole microseconds.
const REFRESH_US: u64 = 1_000_000_u64.div_ceil(60);
/// As for the desktop encoder, treat a 200 ms pause as the end of motion.
const QUIET_US: u64 = 200_000;

/// Transport hints only. Missing identity or an upstream overrun requires
/// newest-only delivery. This layer never inspects or scores image contents.
#[derive(Debug, Clone, Copy)]
pub struct Meta {
    pub source: Option<u64>,
    pub inputs: Option<u32>,
    pub size: (u16, u16),
    pub burst: bool,
}

impl Meta {
    fn continues(self, prev: Self) -> bool {
        !self.burst
            && self.size == prev.size
            && self.inputs.is_some()
            && self.inputs == prev.inputs
            && matches!((prev.source, self.source), (Some(a), Some(b)) if a < b)
    }
}

#[derive(Debug)]
struct Entry<T> {
    received_us: u64,
    meta: Meta,
    value: T,
}

/// At most two images, for a single session and a single display clock.
/// The caller supplies receiver-local monotonic times in microseconds.
/// Reset on reconnect. If pop leaves an image, schedule another refresh.
#[derive(Debug)]
pub struct Scanout<T> {
    older: Option<Entry<T>>,
    newest: Option<Entry<T>>,
    latest_only: bool,
    last: Option<(u64, Meta)>,
    input_us: Option<u64>,
    superseded: u64,
}

impl<T> Default for Scanout<T> {
    fn default() -> Self {
        Self {
            older: None,
            newest: None,
            latest_only: false,
            last: None,
            input_us: None,
            superseded: 0,
        }
    }
}

impl<T> Scanout<T> {
    /// Raw local intent, including wheel and pointer actions that need
    /// not change the video's acknowledged input sequence.
    pub fn input(&mut self, now_us: u64) {
        self.input_us = Some(now_us);
        if self.has_pending() {
            self.latest_only = true;
        }
    }

    pub fn push(&mut self, received_us: u64, meta: Meta, value: T) {
        let next = Entry {
            received_us,
            meta,
            value,
        };
        self.latest_only |= meta.burst || self.older.is_some();
        if let Some(prev) = self.newest.replace(next) {
            if self.latest_only {
                self.superseded += 1 + u64::from(self.older.take().is_some());
            } else {
                self.older = Some(prev);
            }
        }
    }

    fn can_split(&self, now: u64) -> bool {
        let (Some((shown, prev)), Some(a), Some(b)) =
            (self.last, self.older.as_ref(), self.newest.as_ref())
        else {
            return false;
        };
        !self.latest_only
            && self
                .input_us
                .is_none_or(|t| now.saturating_sub(t) >= QUIET_US)
            && now.saturating_sub(shown) < QUIET_US
            && shown <= a.received_us
            && a.received_us <= b.received_us
            && b.received_us <= now
            && now - a.received_us <= REFRESH_US
            && a.meta.continues(prev)
            && b.meta.continues(a.meta)
    }

    /// The second image is eligible at the very next refresh. If any
    /// newer frame arrives first, immediately collapse back to the latest.
    pub fn pop(&mut self, now_us: u64) -> Option<T> {
        let picked = if self.can_split(now_us) {
            self.latest_only = true;
            self.older.take()?
        } else {
            self.superseded += u64::from(self.older.take().is_some());
            self.latest_only = false;
            self.newest.take()?
        };
        self.last = Some((now_us, picked.meta));
        Some(picked.value)
    }

    /// Non-display consumers have no refresh clock and never retain a tail.
    pub fn take_latest(&mut self) -> Option<T> {
        self.superseded += u64::from(self.older.take().is_some());
        self.latest_only = false;
        self.last = None;
        self.newest.take().map(|v| v.value)
    }

    #[must_use]
    pub fn newest_us(&self) -> Option<u64> {
        self.newest.as_ref().map(|v| v.received_us)
    }

    #[must_use]
    pub fn has_pending(&self) -> bool {
        self.newest.is_some()
    }

    #[must_use]
    pub fn superseded(&self) -> u64 {
        self.superseded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(n: u64) -> Meta {
        Meta {
            source: Some(n),
            inputs: Some(0),
            size: (1280, 720),
            burst: false,
        }
    }

    fn active() -> Scanout<u64> {
        let mut slot = Scanout::default();
        slot.push(0, meta(1), 1);
        assert_eq!(slot.pop(0), Some(1));
        slot
    }

    #[test]
    fn two_close_images_use_separate_refreshes_and_tail_drains_without_an_arrival() {
        let mut slot = active();
        slot.push(17_000, meta(2), 2);
        slot.push(23_000, meta(3), 3);
        assert_eq!(slot.pop(33_334), Some(2));
        assert_eq!(slot.newest_us(), Some(23_000));
        assert_eq!(slot.pop(50_000), Some(3));
        assert_eq!(slot.pop(66_667), None);
        assert_eq!(slot.superseded(), 0);
    }

    #[test]
    fn no_rolling_backlog_and_all_discards_count_once() {
        let mut slot = active();
        slot.push(20_000, meta(2), 2);
        slot.push(20_000, meta(3), 3);
        assert_eq!(slot.pop(33_334), Some(2));
        slot.push(44_000, meta(4), 4);
        slot.push(45_000, meta(5), 5);
        assert_eq!(slot.pop(50_000), Some(5));
        assert_eq!(slot.superseded(), 2);
        for i in 6..=10 {
            slot.push(60_000, meta(i), i);
        }
        assert_eq!(slot.pop(66_667), Some(10));
        assert_eq!(slot.superseded(), 6);
    }

    #[test]
    fn first_frame_idle_stale_or_local_intent_takes_latest() {
        for (mut slot, at, tick, intent) in [
            (Scanout::default(), 2_000, 10_000, None),
            (active(), 201_000, 205_000, None),
            (active(), 5_000, 30_000, None),
            (active(), 5_000, 10_000, Some(2_000)),
            (active(), 5_000, 10_000, Some(8_000)),
        ] {
            if let Some(t) = intent.filter(|&t| t < at) {
                slot.input(t);
            }
            slot.push(at, meta(2), 2);
            slot.push(at + 1, meta(3), 3);
            if let Some(t) = intent.filter(|&t| t >= at) {
                slot.input(t);
            }
            assert_eq!(slot.pop(tick), Some(3));
            assert!(!slot.has_pending());
            assert_eq!(slot.superseded(), 1);
        }
    }

    #[test]
    fn no_delay_for_refinements_new_input_unknown_identity_or_resize() {
        for next in [
            meta(2),
            Meta {
                source: None,
                ..meta(3)
            },
            Meta {
                inputs: None,
                ..meta(3)
            },
            Meta {
                inputs: Some(1),
                ..meta(3)
            },
            Meta {
                size: (640, 360),
                ..meta(3)
            },
            Meta {
                burst: true,
                ..meta(3)
            },
        ] {
            let mut slot = active();
            slot.push(1_000, meta(2), 2);
            slot.push(2_000, next, 3);
            assert_eq!(slot.pop(16_667), Some(3));
            assert_eq!(slot.pop(33_334), None);
            assert_eq!(slot.superseded(), 1);
        }
    }

    #[test]
    fn first_response_in_a_pair_also_takes_latest() {
        let mut slot = active();
        for i in 2..=3 {
            slot.push(
                1_000,
                Meta {
                    inputs: Some(1),
                    ..meta(i)
                },
                i,
            );
        }
        assert_eq!(slot.pop(16_667), Some(3));
        assert_eq!(slot.superseded(), 1);
    }
}
