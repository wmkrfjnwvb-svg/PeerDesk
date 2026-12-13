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
