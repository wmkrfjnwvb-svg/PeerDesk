use super::*;

struct PairLoss {
    tx: MediaSender,
    rx: MediaReceiver,
    seq: u32,
}

impl PairLoss {
    fn new() -> Self {
        let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
        tx.set_profile(Profile {
            fec_permille: 200,
            ..Profile::WIRELESS
        });
        tx.set_fec(Fec::Rs);
        tx.set_reports(true);
        let mut rx = MediaReceiver::new(Time::ZERO, 250_000, Box::new(FakeDecoder::default()));
        rx.set_reports(true);
        rx.set_keyframe_grace(true);
        rx.set_fec(Fec::Rs);
        let mut path = Self { tx, rx, seq: 0 };
        path.send(Time(0), 1, false);
        let first = path.rx.feedback_datagram(Time(40_000));
        assert!(path
            .tx
            .on_feedback_datagram(Time(65_000), &first)
            .unwrap()
            .is_empty());
        assert!(!path.tx.key_pending());
        path
    }

    fn packet(&mut self, at: Time, packet: &Outgoing, lost: bool) {
        self.tx.on_packet_sent(at, self.seq, packet);
        if !lost {
            self.rx
                .on_datagram(at.plus(25_000), at, self.seq, packet.flags, &packet.body)
                .unwrap();
        }
        self.seq += 1;
    }

    fn send(&mut self, at: Time, color: u32, lost: bool) {
        let frame = self
            .tx
            .on_frame(at, &Screen::new(16, 16, color), true, 50_000)
            .unwrap();
        if color > 1 {
            assert_eq!(frame.len(), 2);
            assert_ne!(frame[1].flags & FLAG_PARITY, 0);
        }
        for packet in frame {
            self.packet(at, &packet, lost);
        }
    }

    fn block() -> (Self, Vec<u8>) {
        let mut path = Self::new();
        path.send(Time(100_000), 2, true);
        path.send(Time(133_333), 3, true);
        path.send(Time(166_666), 4, false);
        let first = path.rx.feedback_datagram(Time(206_666));
        let (ack, missing, report) = decode_feedback_v2(&first).unwrap();
        assert_eq!(ack.floor, 1);
        assert_eq!(missing, vec![(3, WHOLE_FRAME)]);
        let arrivals = report.unwrap().arrivals;
        assert_eq!(arrivals.iter().filter(|v| v.is_none()).count(), 4);
        (path, first)
    }
}

#[test]
fn two_whole_losses_repair_the_oldest_reference_without_adding_packets() {
    let (mut path, first) = PairLoss::block();
    // 接收端尚未拿到第三帧的帧头，无法知道它依赖第二帧。
    let earlier = path.tx.on_feedback_datagram(Time(231_666), &first).unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!(earlier[0].fragment, Some((2, 0)));
    // 第一份修复还在路上，下一轮反馈已经发出。
    let next = path.rx.feedback_datagram(Time(226_666));
    path.packet(Time(231_666), &earlier[0], false);
    let later = path.tx.on_feedback_datagram(Time(251_666), &next).unwrap();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].fragment, Some((3, 0)));
    path.packet(Time(251_666), &later[0], false);
    let ack = path.rx.feedback_datagram(Time(290_000));
    assert_eq!(decode_feedback_v2(&ack).unwrap().0.floor, 4);
    assert_eq!(path.tx.stats().retransmitted, 2);
}

#[test]
fn each_copy_must_have_an_explicit_gap() {
    for received in 0..=4 {
        let (mut path, first) = PairLoss::block();
        let (ack, requests, mut report) = decode_feedback_v2(&first).unwrap();
        if received == 4 {
            report = None;
        } else {
            let slot = report
                .as_mut()
                .unwrap()
                .arrivals
                .iter_mut()
                .filter(|v| v.is_none())
                .nth(received)
                .unwrap();
            *slot = Some(Time(190_000));
        }
        let msg = encode_feedback_v2(&ack, &requests, report.as_ref());
        let packets = path.tx.on_feedback_datagram(Time(231_666), &msg).unwrap();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].fragment, Some((3, 0)));
    }
}

#[test]
fn preserve_explicit_fragments_multiple_requests_and_advanced_acknowledgements() {
    for (floor, requests, expected) in [
        (1, vec![(3, 0)], vec![(3, 0)]),
        (
            1,
            vec![(3, WHOLE_FRAME), (2, WHOLE_FRAME)],
            vec![(3, 0), (2, 0)],
        ),
        (2, vec![(3, WHOLE_FRAME)], vec![(3, 0)]),
    ] {
        let (mut path, first) = PairLoss::block();
        let (mut ack, _, report) = decode_feedback_v2(&first).unwrap();
        ack.floor = floor;
        let msg = encode_feedback_v2(&ack, &requests, report.as_ref());
        let packets = path.tx.on_feedback_datagram(Time(231_666), &msg).unwrap();
        assert_eq!(
            packets
                .iter()
                .filter_map(|p| p.fragment)
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn queued_repair_is_not_requeued_by_duplicate_feedback() {
    let (mut path, first) = PairLoss::block();
    let mut requested = Vec::new();
    for at in [231_666, 251_666, 271_666] {
        requested.extend(
            path.tx
                .on_feedback_datagram(Time(at), &first)
                .unwrap()
                .iter()
                .filter_map(|p| p.fragment),
        );
    }
    assert_eq!(requested, vec![(2, 0), (3, 0)]);
}

impl PairLoss {
    // 这次有帧头，只缺第 0 片。原片、校验和第一份重传未到达。接收端
    // 在重传在途时还请求一次，随后两个反馈周期全部丢失。
    fn stalled_fragment() -> Self {
        Self::stalled_since(Time(100_000))
    }

    fn stalled_since(sent: Time) -> Self {
        let mut path = Self::new();
        path.tx.cfg.max_payload = VIDEO_HEADER_LEN + RS_PARITY_PREFIX + 10;
        let frame = path
            .tx
            .on_frame(sent, &Screen::new(16, 16, 2), true, 50_000)
            .unwrap();
        assert!(frame.len() >= 3);
        for packet in frame {
            let lost = packet.flags & FLAG_PARITY != 0 || packet.fragment == Some((2, 0));
            path.packet(sent, &packet, lost);
        }
        let request = path.rx.feedback_datagram(Time(148_000));
        assert_eq!(decode_feedback_v2(&request).unwrap().1, vec![(2, 0)]);
        let repeated = path.rx.feedback_datagram(Time(168_000));
        let retry = path
            .tx
            .on_feedback_datagram(Time(173_000), &request)
            .unwrap();
        assert_eq!(retry.len(), 1);
        path.packet(Time(173_000), &retry[0], true);
        assert!(path
            .tx
            .on_feedback_datagram(Time(193_000), &repeated)
            .unwrap()
            .is_empty());
        path.tx.cfg = cfg();
        path.send(Time(200_000), 3, false);
        path
    }
}

#[test]
fn repeated_gap_and_feedback_silence_recover_a_lost_retry_once() {
    let mut path = PairLoss::stalled_fragment();
    assert!(path.tx.take_timeout_repair(Time(232_999)).is_none());
    // 提前一拍会把已送达但 ACK 还在路上的重传再次发出。
    assert!(path.tx.take_timeout_repair(Time(242_000)).is_none());
    assert_eq!(path.tx.timeout_repair_due(), Some(Time(255_500)));
    assert!(path.tx.take_timeout_repair(Time(255_499)).is_none());
    let retry = path
        .tx
        .take_timeout_repair(Time(255_500))
        .expect("one packet while feedback is silent");
    assert_eq!(retry.fragment, Some((2, 0)));
    assert_eq!(retry.kind, PacketKind::Retransmit);
    assert!(path.tx.take_timeout_repair(Time(260_000)).is_none());
    path.packet(Time(262_000), &retry, false);
    let ack = path.rx.feedback_datagram(Time(300_000));
    assert_eq!(decode_feedback_v2(&ack).unwrap().0.floor, 3);
    assert!(path
        .tx
        .on_feedback_datagram(Time(325_000), &ack)
        .unwrap()
        .is_empty());
    assert!(path.tx.take_timeout_repair(Time(345_000)).is_none());
    assert_eq!(path.tx.stats().retransmitted, 2);
}

#[test]
fn new_feedback_queueing_and_superseded_retries_cancel_blind_repair() {
    let mut session = PairLoss::stalled_fragment();
    let no_gap = session.rx.feedback(Time(190_000));
    session.tx.on_feedback(Time(215_000), &no_gap);
    assert!(session.tx.take_timeout_repair(Time(265_000)).is_none());

    let mut session = PairLoss::stalled_fragment();
    session.tx.rtt_us = 100_000;
    assert!(session.tx.take_timeout_repair(Time(265_000)).is_none());

    let mut session = PairLoss::stalled_fragment();
    session.tx.resent.insert((2, 0), None);
    assert!(session.tx.take_timeout_repair(Time(265_000)).is_none());

    let mut session = PairLoss::stalled_fragment();
    session.tx.last_key = 3;
    assert!(session.tx.take_timeout_repair(Time(265_000)).is_none());
}

#[test]
fn a_later_request_cannot_reorder_a_gap_from_an_older_report() {
    let (mut path, first) = PairLoss::block();
    let (ack, requests, report) = decode_feedback_v2(&first).unwrap();
    let early = encode_feedback_v2(&ack, &[], report.as_ref());
    assert!(path
        .tx
        .on_feedback_datagram(Time(231_666), &early)
        .unwrap()
        .is_empty());
    let late = encode_feedback_v2(&ack, &requests, None);
    let packets = path.tx.on_feedback_datagram(Time(251_666), &late).unwrap();
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].fragment, Some((3, 0)));
}

#[test]
fn expired_or_unreachable_fragments_still_wait_for_an_explicit_request() {
    for deadline in [150_000, 170_000] {
        let mut path = PairLoss::stalled_fragment();
        path.tx.cfg.deadline_us = deadline;
        // 原片在 100 ms 出队。现在已过 156 ms，单程至少还要估算 25 ms。
        assert!(path.tx.take_timeout_repair(Time(256_000)).is_none());
        assert_eq!(path.tx.timeout_repair_due(), None);
        assert_eq!(path.tx.stats().retransmitted, 1);
        // 时限只约束主动补发。对端仍在等这片时保留原有处理。
        let request = path.rx.feedback_datagram(Time(240_000));
        let retry = path
            .tx
            .on_feedback_datagram(Time(265_000), &request)
            .unwrap();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].fragment, Some((2, 0)));
    }
}

#[test]
fn feedback_timeout_does_not_exceed_the_existing_flight_limit() {
    let mut path = PairLoss::stalled_fragment();
    path.tx.unacked.back_mut().unwrap().2 = 64_000;
    assert!(path.tx.in_flight_full(Time(256_000)));
    assert!(path.tx.take_timeout_repair(Time(256_000)).is_none());
    assert_eq!(path.tx.timeout_repair_due(), None);
    assert_eq!(path.tx.stats().retransmitted, 1);
}

#[test]
fn only_a_repair_that_can_still_prevent_a_stall_warrants_a_speculative_packet() {
    // 256 ms 到期、25 ms 单程。预计到达帧龄 179.999、180、199.999、200 ms。
    for (start, should_repair) in [
        (101_001, false),
        (101_000, true),
        (81_001, true),
        (81_000, false),
    ] {
        let mut path = PairLoss::stalled_since(Time(start));
        let retry = path.tx.take_timeout_repair(Time(256_000));
        assert_eq!(retry.is_some(), should_repair, "sent at {start}");
        assert!(path.tx.timeout_repair_due().is_none());
    }
}

#[test]
fn a_late_whole_request_does_not_speculate_past_the_parent_deadline() {
    // 参考帧在 100 ms 发布，估计单程 25 ms。到达时已经太晚时，优先响应显式请求。
    for (at, expected) in [(324_999, 2), (325_000, 3), (366_650, 3)] {
        let (mut path, first) = PairLoss::block();
        let packets = path.tx.on_feedback_datagram(Time(at), &first).unwrap();
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].fragment, Some((expected, 0)), "feedback at {at}");
    }
}
