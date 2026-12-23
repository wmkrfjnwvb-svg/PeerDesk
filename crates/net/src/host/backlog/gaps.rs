//! 连续原片之间的提交间隔。跟踪所有大小，一窗只保存最长的一对。
//! 只用本端的提交时刻和出队后当时的令牌，不用反馈到达时间推算。
use super::{original, Outgoing, Time};

#[derive(Default)]
struct Gap {
    frame: u32,
    index: u16,
    at: Time,
    elapsed: u64,
    between: u64,
    due: Option<u64>,
    input: u64,
    pickup: u64,
    other: u64,
    same_batch: bool,
}

#[derive(Default)]
struct Window {
    count: u64,
    over_tick: u64,
    slow: Gap,
}

#[derive(Default)]
pub(in crate::host) struct Gaps {
    previous: Option<Gap>,
    window: Window,
}

impl Gaps {
    pub(in crate::host) fn input(&mut self, elapsed: u64) {
        if let Some(p) = &mut self.previous {
            p.input = p.input.saturating_add(elapsed);
        }
    }

    pub(in crate::host) fn pickup(&mut self, elapsed: u64) {
        if let Some(p) = &mut self.previous {
            p.pickup = p.pickup.saturating_add(elapsed);
        }
    }

    pub(in crate::host) fn submitted(&mut self, packet: &Outgoing, now: Time, batch_at: Time) {
        let Some((frame, index)) = original(packet) else {
            if let Some(p) = &mut self.previous {
                p.other = p.other.saturating_add(1);
                p.due = None;
            }
            return;
        };
        if let Some(mut p) = self
            .previous
            .take()
            .filter(|p| p.frame == frame && p.index.checked_add(1) == Some(index))
        {
            let w = &mut self.window;
            let elapsed = now.since(p.at);
            w.count = w.count.saturating_add(1);
            if elapsed > super::super::PACE_TICK_US {
                w.over_tick = w.over_tick.saturating_add(1);
            }
            if w.count == 1 || elapsed > w.slow.elapsed {
                p.elapsed = elapsed;
                if !p.same_batch {
                    p.between = batch_at.since(p.at);
                }
                w.slow = p;
            }
        }
        self.previous = Some(Gap {
            frame,
            index,
            at: now,
            same_batch: true,
            ..Gap::default()
        });
    }

    // 只在批次刚刚提交了原片、而且最后一个包是原片时，记当时预计的下一次可发时刻。
    // 期间遇到补片、探测、校验，不把旧的估计移接到后来的原片。
    pub(in crate::host) fn batch_end(&mut self, due: Option<Time>) {
        if let Some(p) = &mut self.previous {
            p.same_batch = false;
            if p.other == 0 {
                p.due = due.map(|at| at.since(p.at));
            }
        }
    }

    pub(super) fn take_line(&mut self) -> Option<String> {
        let w = std::mem::take(&mut self.window);
        if w.count == 0 {
            return None;
        }
        let g = w.slow;
        Some(format!(
            "原片间隔 count={} over_tick={} frame={} index={} at_us={} gap_us={} same_batch={} between_us={} due_us={} input_us={} pickup_us={} other={}",
            w.count,w.over_tick,g.frame,g.index,g.at.micros(),g.elapsed,u8::from(g.same_batch),
            g.between,g.due.map_or_else(|| "NA".to_owned(), |us| us.to_string()),
            g.input,g.pickup,g.other
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::cc::report::PacketKind;

    fn part(frame: u32, index: u16) -> Outgoing {
        Outgoing {
            flags: 0,
            fragment: Some((frame, index)),
            kind: PacketKind::Media,
            body: vec![],
        }
    }

    #[test]
    fn adjacent_fragments_cross_a_window_without_losing_their_budget() {
        let mut g = Gaps::default();
        g.submitted(&part(7, 0), Time(10), Time(9));
        g.batch_end(Some(Time(300)));
        g.input(7000);
        assert_eq!(g.take_line(), None);
        g.pickup(100);
        g.submitted(&part(7, 1), Time(8010), Time(8000));
        g.submitted(&part(7, 2), Time(8020), Time(8000));
        assert_eq!(g.take_line().unwrap(), "原片间隔 count=2 over_tick=1 frame=7 index=0 at_us=10 gap_us=8000 same_batch=0 between_us=7990 due_us=290 input_us=7000 pickup_us=100 other=0");
        assert_eq!(g.take_line(), None);
    }

    #[test]
    fn no_span_across_frames_or_discontinuities_and_zero_is_observed() {
        let mut g = Gaps::default();
        g.submitted(&part(3, 0), Time(10), Time(9));
        g.batch_end(None);
        g.submitted(&part(4, 0), Time(5000), Time(5000));
        g.submitted(&part(4, 2), Time(5000), Time(5000));
        assert_eq!(g.take_line(), None);
        g.submitted(&part(4, 3), Time(5000), Time(5000));
        assert_eq!(g.take_line().unwrap(), "原片间隔 count=1 over_tick=0 frame=4 index=2 at_us=5000 gap_us=0 same_batch=1 between_us=0 due_us=NA input_us=0 pickup_us=0 other=0");
    }

    #[test]
    fn intervening_repairs_and_probes_invalidate_the_first_estimate() {
        let mut g = Gaps::default();
        g.submitted(&part(7, 1), Time(10), Time(9));
        g.batch_end(Some(Time(11)));
        let mut packet = part(7, 2);
        packet.kind = PacketKind::Retransmit;
        g.submitted(&packet, Time(100), Time(99));
        packet.kind = PacketKind::Probe(2);
        g.submitted(&packet, Time(101), Time(99));
        g.batch_end(Some(Time(102)));
        packet.kind = PacketKind::Media;
        packet.flags = peerdesk_core::media::FLAG_PARITY;
        g.submitted(&packet, Time(200), Time(199));
        g.submitted(&part(7, 2), Time(2010), Time(199));
        assert_eq!(g.take_line().unwrap(),"原片间隔 count=1 over_tick=0 frame=7 index=1 at_us=10 gap_us=2000 same_batch=0 between_us=189 due_us=NA input_us=0 pickup_us=0 other=3");
    }

    #[test]
    fn already_due_is_zero_not_missing() {
        let mut g = Gaps::default();
        g.submitted(&part(7, 0), Time(200), Time(100));
        g.batch_end(Some(Time(150)));
        g.submitted(&part(7, 1), Time(6000), Time(5800));
        assert!(g.take_line().unwrap().contains("between_us=5600 due_us=0 "));
    }
}
