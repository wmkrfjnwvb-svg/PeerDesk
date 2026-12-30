//! 从首次发现内容变化到派给编码线程。记录两次检查之间最后一次被挡的原因，
//! 不推算条件真正解除的时刻。没有输入事件的动画也能测，静止精修不计。
use peerdesk_core::media::admission::Block;
use peerdesk_core::time::Time;
use std::fmt::Write;

#[derive(Copy, Clone)]
pub(super) enum Gate {
    Local,
    Encoder,
    Cadence,
    Decoder,
    Reference,
    InFlight,
    Pacer,
}

impl From<Block> for Gate {
    fn from(value: Block) -> Self {
        match value {
            Block::Reference => Self::Reference,
            Block::InFlight => Self::InFlight,
            Block::Pacer => Self::Pacer,
        }
    }
}

#[derive(Default)]
struct Sample {
    frame: u32,
    first: Time,
    latest: Time,
    merged: u64,
    total: u64,
    parts: [u64; 7],
}

struct Pending {
    generation: u64,
    gate: Gate,
    sample: Sample,
}

#[derive(Default)]
struct Window {
    count: u64,
    sum: u64,
    merged: u64,
    slow: Sample,
}

#[derive(Default)]
pub(super) struct ChangeWait {
    retained: Option<Pending>,
    pending: Option<Pending>,
    window: Window,
}

impl ChangeWait {
    pub(super) fn retain_pending(&mut self) {
        self.retained = self.pending.take();
    }

    pub(super) fn discard_retained(&mut self) {
        self.retained = None;
    }

    pub(super) fn reset_pending(&mut self) {
        self.retained = None;
        self.pending = None;
    }

    pub(super) fn pickup(&mut self, now: Time, generation: u64, changed: bool) {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.generation != generation)
        {
            self.pending = None;
        }
        self.gate(now, Gate::Local);
        if !changed {
            return;
        }
        if let Some(p) = &mut self.pending {
            p.sample.latest = now;
            p.sample.merged = p.sample.merged.saturating_add(1);
        } else {
            self.pending = Some(Pending {
                generation,
                gate: Gate::Local,
                sample: Sample {
                    first: now,
                    latest: now,
                    ..Sample::default()
                },
            });
        }
    }

    pub(super) fn gate(&mut self, now: Time, gate: Gate) {
        // 较早一幅未派发时，同一阻塞也挡住了后来可见的操作。
        for p in self.retained.iter_mut().chain(&mut self.pending) {
            let s = &mut p.sample;
            let age = now.since(s.first).max(s.total);
            if let Some(part) = s.parts.get_mut(p.gate as usize) {
                *part += age - s.total;
            }
            s.total = age;
            p.gate = gate;
        }
    }

    pub(super) fn dispatched(&mut self, now: Time, frame: u32) {
        self.gate(now, Gate::Local);
        let Some(mut p) = self.retained.take().or_else(|| self.pending.take()) else {
            return;
        };
        // 后继仍在等刚派发的前序，直到下一次检查或前序交回。
        self.gate(now, Gate::Encoder);
        let w = &mut self.window;
        w.count = w.count.saturating_add(1);
        w.sum = w.sum.saturating_add(p.sample.total);
        w.merged = w.merged.saturating_add(p.sample.merged);
        if w.count == 1 || p.sample.total > w.slow.total {
            p.sample.frame = frame;
            w.slow = p.sample;
        }
    }

    pub(super) fn take_line(&mut self) -> Option<String> {
        // 跨秒的等待只在派发时计算一次。会话中止时不编造完成时间。
        let w = std::mem::take(&mut self.window);
        if w.count == 0 {
            return None;
        }
        let s = &w.slow;
        let mut line = format!(
            "画面变化待编 count={} sum_us={} merged={} frame={} first_us={} latest_us={} slow_us={} slow_merged={} gates_us={}",
            w.count,w.sum,w.merged,s.frame,s.first.micros(),s.latest.micros(),s.total,s.merged,s.parts[0]
        );
        for us in &s.parts[1..] {
            let _ = write!(line, "/{us}");
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesced_updates_preserve_oldest_newest_and_the_same_dispatch() {
        let mut m = ChangeWait::default();
        m.pickup(Time(10), 3, true);
        m.gate(Time(13), Gate::Encoder);
        assert_eq!(m.take_line(), None);
        m.pickup(Time(30), 3, true);
        m.gate(Time(31), Gate::Cadence);
        m.pickup(Time(42), 3, false);
        m.gate(Time(44), Block::Pacer.into());
        m.pickup(Time(50), 3, false);
        m.dispatched(Time(51), 12);
        m.pickup(Time(60), 3, true);
        m.gate(Time(60), Block::InFlight.into());
        m.dispatched(Time(70), 13);
        assert_eq!(m.take_line().unwrap(), "画面变化待编 count=2 sum_us=51 merged=1 frame=12 first_us=10 latest_us=30 slow_us=41 slow_merged=1 gates_us=7/17/11/0/0/0/6");
        assert_eq!(m.take_line(), None);
    }

    #[test]
    fn refresh_and_reopen_do_not_finish_the_previous_change() {
        let mut m = ChangeWait::default();
        m.pickup(Time(0), 1, false);
        m.dispatched(Time(1), 1);
        m.pickup(Time(2), 1, true);
        m.gate(Time(2), Block::Reference.into());
        m.pickup(Time(100), 2, false);
        m.dispatched(Time(110), 2);
        assert!(m.take_line().is_none());
        m.pickup(Time(150), 2, true);
        m.gate(Time(152), Gate::Decoder);
        m.dispatched(Time(162), 3);
        assert_eq!(m.take_line().unwrap(), "画面变化待编 count=1 sum_us=12 merged=0 frame=3 first_us=150 latest_us=150 slow_us=12 slow_merged=0 gates_us=2/0/0/10/0/0/0");
    }

    #[test]
    fn a_zero_wait_is_still_a_real_sample() {
        let mut m = ChangeWait::default();
        m.pickup(Time(9), 1, true);
        m.dispatched(Time(9), 4);
        assert!(m
            .take_line()
            .unwrap()
            .contains("frame=4 first_us=9 latest_us=9 slow_us=0"));
    }
}
