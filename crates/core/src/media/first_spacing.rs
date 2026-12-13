//! 首图受限且旧排队证据已过期时，借一段原片间距检查当前服务能力。
//! 不增加探测包。两段短间隔后用一段长间隔偿还，常态限速只接受新回执。
use super::{SentPacket, START_PROBE_MAX_US};
use crate::cc::report::{PacketKind, PacketResult};
use crate::framecc::MIN_SPAN_US;
use crate::Time;

#[derive(Debug)]
struct Part {
    seq: u32,
    sent: Time,
    received: Option<Time>,
}

#[derive(Debug)]
pub(super) struct Spacing {
    pub until: Time,
    fast: u64,
    repay: u64,
    bytes: u32,
    parts: Vec<Part>,
    settled: bool,
    invalid: bool,
}

impl Spacing {
    pub fn plan(now: Time, pace: u64, floor: u64, limit: u64) -> Option<Self> {
        // 同长包的三段间隔合计不变。2 / fast + 1 / repay = 3 / pace。
        let repay = pace.div_ceil(2).max(floor);
        if repay >= pace {
            return None;
        }
        let p = u128::from(pace);
        let r = u128::from(repay);
        let fast = u64::try_from(2 * p * r / (3 * r - p)).ok()?;
        if fast <= pace || fast > limit {
            return None;
        }
        Some(Self {
            until: now.plus(START_PROBE_MAX_US),
            fast,
            repay,
            bytes: 0,
            parts: Vec::with_capacity(3),
            settled: false,
            invalid: false,
        })
    }

    pub fn rate(&self) -> Option<u64> {
        if self.settled || self.invalid {
            return None;
        }
        match self.parts.len() {
            1 | 2 => Some(self.fast),
            3 => Some(self.repay),
            _ => None,
        }
    }

    pub fn sent(&mut self, frame: u32, p: SentPacket) {
        if self.parts.len() == 3 {
            self.settled = true;
            return;
        }
        if p.kind != PacketKind::Media
            || p.frame != Some(frame)
            || p.size == 0
            || self.parts.last().is_some_and(|part| {
                part.seq.checked_add(1) != Some(p.seq)
                    || p.send_time <= part.sent
                    || self.bytes != p.size
            })
        {
            self.invalid = true;
            return;
        }
        self.bytes = p.size;
        self.parts.push(Part {
            seq: p.seq,
            sent: p.send_time,
            received: None,
        });
    }

    pub fn reported(&mut self, packets: &[PacketResult]) {
        for p in packets {
            if let Some(part) = self
                .parts
                .iter_mut()
                .find(|s| s.seq == p.sent.seq && s.sent == p.sent.send_time)
            {
                part.received = p.recv_time;
                self.invalid |= p.recv_time.is_none();
            }
        }
    }

    pub fn finished(&self) -> bool {
        self.invalid || (self.settled && self.parts.iter().all(|p| p.received.is_some()))
    }

    pub fn service(&self) -> Option<u64> {
        if !self.settled || self.invalid {
            return None;
        }
        let mut bound = self.fast;
        for pair in self.parts.windows(2) {
            let [a, b] = pair else { return None };
            let send = b.sent.since(a.sent);
            let receive = b.received?.since(a.received?);
            if send < MIN_SPAN_US || receive < MIN_SPAN_US || send.abs_diff(receive) > MIN_SPAN_US {
                return None;
            }
            bound = bound.min(u64::from(self.bytes) * 8_000_000 / send.max(receive));
        }
        Some(bound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original(seq: u32) -> SentPacket {
        SentPacket {
            seq,
            frame: Some(1),
            kind: PacketKind::Media,
            size: 1200,
            send_time: Time(u64::from(seq) * 20_000),
        }
    }

    #[test]
    fn two_short_gaps_are_followed_by_repayment_and_normal_pacing() {
        let mut check = Spacing::plan(Time(0), 240_000, 100_000, 800_000).unwrap();
        assert_eq!(check.rate(), None);
        for (seq, rate) in (0..).zip([Some(480_000), Some(480_000), Some(120_000), None]) {
            check.sent(1, original(seq));
            assert_eq!(check.rate(), rate);
        }
        assert!(check.service().is_none());
        assert!(!check.finished());
        assert!(Spacing::plan(Time(0), 100_000, 100_000, 800_000).is_none());
        assert!(Spacing::plan(Time(0), 240_000, 100_000, 350_000).is_none());
    }

    #[test]
    fn other_traffic_or_fragment_loss_cannot_give_credit() {
        for p in [
            SentPacket {
                kind: PacketKind::Retransmit,
                ..original(1)
            },
            SentPacket {
                size: 800,
                ..original(1)
            },
            SentPacket {
                frame: Some(2),
                ..original(1)
            },
            original(2),
        ] {
            let mut check = Spacing::plan(Time(0), 240_000, 100_000, 800_000).unwrap();
            check.sent(1, original(0));
            check.sent(1, p);
            assert!(check.finished());
            assert_eq!(check.rate(), None);
            assert!(check.service().is_none());
        }
        let mut check = Spacing::plan(Time(0), 240_000, 100_000, 800_000).unwrap();
        check.sent(1, original(0));
        check.reported(&[PacketResult {
            sent: original(0),
            recv_time: None,
        }]);
        assert!(check.finished());
        assert!(check.service().is_none());
    }
}
