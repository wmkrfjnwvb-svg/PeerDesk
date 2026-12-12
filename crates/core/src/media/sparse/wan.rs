//! 远端的单包间隔只证明节奏稳定，不能证明更高容量。
//! 用连续画面夹住一次短组，分开核对正向相对延时、回报年龄、包间隔。
use super::*;
use crate::cc::report::DELTA_UNIT_US;

#[derive(Default)]
pub(crate) struct Cadence {
    first: Option<(Time, Time)>,
    last: Option<(u32, Time)>,
    count: u32,
}

impl Cadence {
    fn tracks(&self, send: Time, recv: Time) -> bool {
        self.first.is_some_and(|(s, r)| {
            send > s && recv > r && send.since(s).abs_diff(recv.since(r)) <= DELTA_UNIT_US
        })
    }

    pub(super) fn picture(&mut self, frame: u32, send: Time, recv: Time) {
        if !self.tracks(send, recv)
            || !self.last.is_some_and(|(id, t)| {
                frame == id.wrapping_add(1) && (75_000..=125_000).contains(&send.since(t))
            })
        {
            self.first = Some((send, recv));
            self.count = 0;
        }
        self.last = Some((frame, send));
        self.count = self.count.saturating_add(1);
    }

    pub(super) fn followed(&self, sent: Time) -> bool {
        self.count >= 10 && self.last.is_some_and(|(_, t)| t > sent)
    }

    pub(super) fn bound(&self, packets: &[PacketResult]) -> Option<u64> {
        let span = FrameCc::sparse_rate(packets)?;
        let mut slowest = 0;
        let mut prev = None;
        for p in packets {
            let s = p.sent.send_time;
            let r = p.recv_time?;
            if !self.tracks(s, r) {
                return None;
            }
            if let Some((send, recv)) = prev {
                // 接收戳按 250 µs 向下取整。每个间隔按最坏量化误差和较慢方向算。
                slowest = slowest
                    .max(s.since(send))
                    .max(r.since(recv).saturating_add(DELTA_UNIT_US));
            }
            prev = Some((s, r));
        }
        let gap_rate = u64::from(PROBE_PACKET_BYTES)
            .saturating_mul(8_000_000)
            .checked_div(slowest)?;
        Some(span.min(gap_rate))
    }
}

impl MediaSender {
    pub(super) fn long_path(&self) -> bool {
        self.cfg.profile.name == Profile::LONG_HAUL.name
            && (120_000..=FRAME_DEADLINE_US).contains(&self.rtt_us)
            && self.view.is_some_and(|(w, h)| w != 0 && h != 0)
    }

    // 在途的只能是最近一个往返内、已发出的少量连续单包。到达报告缺洞不能算空闲。
    pub(super) fn wan_gap(&self, now: Time) -> bool {
        let Some((frame, sent)) = self.cadence.last else {
            return false;
        };
        let age = self.rtt_us.saturating_add(START_PROBE_TICK_US);
        self.cadence.count >= 10
            && now.since(sent) <= age.saturating_add(START_PROBE_TICK_US)
            && (1..=3).contains(&self.unacked.len())
            && self.history.pending().len() <= 2 * self.unacked.len()
            && self.history.in_flight() <= 3 * u64::from(PROBE_PACKET_BYTES)
            && self.history.pending().last().is_some_and(|p| (20_000..=50_000).contains(&now.since(p.send_time)))
            && self.history.pending().all(|p| {
                p.kind == PacketKind::Media && p.size <= PROBE_PACKET_BYTES && now.since(p.send_time) <= age
            })
            // 跨洲画像下，单原包也可跟一个 RS 校验包。计入在途总量，不当成第二幅画面。
            && self.history.pending().filter_map(|p| p.frame).eq(self.unacked.iter().map(|&(id, _, _)| id))
            && self.unacked.iter().enumerate().all(|(i, &(id, t, _))| {
                now.since(t) <= age && usize::try_from(id.wrapping_sub(frame)) == Ok(i + 1)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::SentPacket;

    fn paced() -> Cadence {
        let mut c = Cadence::default();
        for i in 0..10 {
            let time = u64::from(i) * 100_000;
            c.picture(i, Time(time), Time(time + 9_000_000));
        }
        c
    }

    #[test]
    fn neither_a_sparse_history_nor_a_slow_or_compressed_train_can_authorize_full_size() {
        fn train(gap: u64, drift: [u64; 3]) -> Vec<PacketResult> {
            (0..3)
                .zip(drift)
                .map(|(seq, d)| {
                    let send = 925_000 + u64::from(seq) * gap;
                    PacketResult {
                        sent: SentPacket {
                            seq,
                            send_time: Time(send),
                            size: PROBE_PACKET_BYTES,
                            kind: PacketKind::Probe(SPARSE_ID),
                            frame: None,
                        },
                        recv_time: Some(Time(send + 9_000_000 + d)),
                    }
                })
                .collect()
        }
        let c = paced();
        assert_eq!(c.bound(&[]), None);
        assert_eq!(c.bound(&train(6_000, [0; 3])), Some(1_536_000));
        assert_eq!(c.bound(&train(8_000, [0; 3])), Some(1_163_636));
        assert_eq!(c.bound(&train(6_000, [12_000, 6_000, 0])), None);
        assert_eq!(c.bound(&train(6_000, [0, 500, 0])), None);
        assert_eq!(c.bound(&train(6_000, [1_000; 3])), None);
    }

    #[test]
    fn trailing_frame_must_continue_the_clock_without_skips_stops_or_queue_growth() {
        let mut clean = paced();
        assert!(!clean.followed(Time(937_000)));
        clean.picture(10, Time(1_000_000), Time(10_000_000));
        assert!(clean.followed(Time(937_000)));
        for (id, t, delay) in [
            (11, 1_000_000, 0),
            (10, 1_000_000, 500),
            (10, 1_050_000, 0),
            (10, 950_000, 0),
        ] {
            let mut c = paced();
            c.picture(id, Time(t), Time(t + 9_000_000 + delay));
            assert!(!c.followed(Time(937_000)));
        }
    }
}
