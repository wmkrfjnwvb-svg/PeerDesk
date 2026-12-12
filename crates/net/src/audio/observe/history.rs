//! Timing metadata only. No packet body, samples, device details or absolute time.
use std::fmt;

const LIMIT: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Normal,
    Accelerate,
    Expand,
    Wait,
    BadDecode,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    Source(u32, u64),
    Encode(u32),
    Send(u32),
    SendFailed,
    Receive(u32),
    BadPacket,
    Tick(u64),
    Output(Action, u64, u64),
}

#[derive(Debug)]
pub(super) struct History {
    entries: Vec<(u64, Event)>,
    omitted: usize,
}

impl Default for History {
    fn default() -> Self {
        Self {
            entries: Vec::with_capacity(LIMIT),
            omitted: 0,
        }
    }
}

impl History {
    pub(super) fn push(&mut self, t: u64, event: Event) {
        if self.entries.len() < LIMIT {
            self.entries.push((t, event));
        } else {
            self.omitted = self.omitted.saturating_add(1);
        }
    }
}

#[derive(Default)]
struct Track {
    count: usize,
    first: u64,
    last: u64,
    gap: (u64, usize),
    late: (u64, usize),
}

impl Track {
    fn note(&mut self, t: u64, seq: usize, late: u64) {
        if self.count == 0 {
            self.first = t;
        } else if t.saturating_sub(self.last) > self.gap.0 {
            self.gap = (t - self.last, seq);
        }
        if late > self.late.0 {
            self.late = (late, seq);
        }
        self.count += 1;
        self.last = t;
    }
}

impl fmt::Display for Track {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}[{}..{}] gap={}@{} late={}@{}",
            self.count, self.first, self.last, self.gap.0, self.gap.1, self.late.0, self.late.1
        )
    }
}

impl fmt::Display for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [mut src, mut enc, mut tx, mut rx, mut tick, mut play] = <[Track; 6]>::default();
        let (mut send_failed, mut bad_packet, mut bad_decode) = (0, 0, 0);
        let (mut initial, mut refill, mut expand, mut accelerated) = (0, 0, 0, 0);
        let (mut last_src, mut last_tx, mut last_rx) = (None, None, None);
        let (mut next_rx, mut seq_breaks, mut tick_late) = (0, 0, 0);
        let (mut focus, mut window) = (None, Vec::new());
        for &(t, event) in &self.entries {
            match event {
                Event::Source(seq, late) => {
                    last_src = Some((seq, t, late));
                    src.note(t, usize::try_from(seq).unwrap_or(usize::MAX), late)
                }
                Event::Encode(seq) => enc.note(t, usize::try_from(seq).unwrap_or(usize::MAX), 0),
                Event::Send(seq) => {
                    last_tx = Some((seq, t));
                    tx.note(t, usize::try_from(seq).unwrap_or(usize::MAX), 0);
                }
                Event::SendFailed => send_failed += 1,
                Event::Receive(seq) => {
                    if seq != next_rx {
                        seq_breaks += 1;
                    }
                    next_rx = seq.wrapping_add(1);
                    last_rx = Some((seq, t));
                    rx.note(t, usize::try_from(seq).unwrap_or(usize::MAX), 0);
                }
                Event::BadPacket => bad_packet += 1,
                Event::Tick(late) => {
                    tick_late = late;
                    tick.note(t, tick.count, late);
                }
                Event::Output(action, level, target) => {
                    match action {
                        Action::Wait if initial == play.count => initial += 1,
                        Action::Wait => refill += 1,
                        Action::Expand => expand += 1,
                        Action::Accelerate => accelerated += 1,
                        Action::BadDecode => bad_decode += 1,
                        Action::Normal => {}
                    }
                    if refill + bad_decode > 0 {
                        focus.get_or_insert(play.count);
                    }
                    window.push((
                        t, action, level, target, tick_late, last_src, last_tx, last_rx,
                    ));
                    play.note(t, play.count, 0);
                }
            }
        }
        writeln!(
            f,
            "\naudio us gap@seq/tick late@tick: src={src} enc={enc} tx={tx}"
        )?;
        writeln!(f, "rx={rx} tick={tick} play={play}")?;
        write!(f, "seq_breaks={seq_breaks} wait={initial}+{refill} expand={expand} accel={accelerated} send_failed={send_failed} bad_packet={bad_packet} bad_decode={bad_decode} omitted={}", self.omitted)?;
        let center = focus.unwrap_or(tick.late.1);
        for (i, (t, action, level, target, late, source, sent, latest)) in window
            .iter()
            .enumerate()
            .skip(center.saturating_sub(4))
            .take(9)
        {
            write!(f, "\n#{i}@{t} {action:?}({level}/{target}) late={late}")?;
            if let Some((seq, at, delay)) = source {
                write!(f, " src={seq}@{at}+{delay}")?;
            }
            if let Some((seq, at)) = sent {
                write!(f, " tx={seq}@{at}")?;
            }
            if let Some((seq, at)) = latest {
                write!(f, " rx={seq}@{at}")?;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_and_timer_debt_are_distinct_from_sequence_discontinuities() {
        let mut h = History::default();
        for (seq, t) in [(0, 10), (1, 10_010), (2, 42_010)] {
            h.push(t, Event::Source(seq, if seq == 2 { 22_000 } else { 0 }));
            h.push(t + 100, Event::Send(seq));
            if seq != 1 {
                h.push(t + 250, Event::Receive(seq));
            }
        }
        h.push(50_000, Event::Tick(20_000));
        h.push(50_001, Event::Output(Action::Wait, 0, 20));
        h.push(50_003, Event::Tick(10_003));
        h.push(50_004, Event::Output(Action::Normal, 20, 20));
        h.push(50_005, Event::BadPacket);
        for t in [60_000, 70_000, 80_000] {
            h.push(t, Event::Tick(0));
            h.push(t + 5, Event::Output(Action::Wait, 0, 20));
        }
        let text = h.to_string();
        for needle in [
            "src=3[10..42010] gap=32000@2 late=22000@2",
            "tx=3[110..42110] gap=32000@2",
            "rx=2[260..42260] gap=42000@2",
            "seq_breaks=1",
            "tick=5[50000..80000] gap=10000@3 late=20000@0",
            "wait=1+3",
            "bad_packet=1",
            "#2@60005 Wait(0/20) late=0 src=2@42010+22000 tx=2@42110 rx=2@42260",
        ] {
            assert!(text.contains(needle), "{needle} missing in {text}");
        }
    }

    #[test]
    fn bounded_and_honest_about_incomplete_traces() {
        let mut h = History::default();
        for t in 0..LIMIT + 3 {
            h.push(
                u64::try_from(t).unwrap_or_default(),
                Event::Output(Action::BadDecode, 0, 40),
            );
        }
        let text = h.to_string();
        assert!(text.contains("omitted=3"));
        assert!(text.contains("rx=0"));
        assert!(text.len() < 2000);
    }
}
