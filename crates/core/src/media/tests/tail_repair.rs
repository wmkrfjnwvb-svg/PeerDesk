//! 单包帧与校验同时丢失的两个发送间隔。只重放传输时序，不模拟解码结果。
use super::*;
use crate::pacer::Pacer;

fn publish(tx: &mut MediaSender, now: Time, wire: usize, key: bool) -> Vec<Outgoing> {
    let job = tx.start_frame(now, 51_000);
    let header = FrameHeader {
        codec: Codec::H264,
        key,
        width: 320,
        height: 180,
    };
    let encoded = EncodedFrame {
        payload: header.frame(&vec![
            7;
            wire - HEADER_LEN
                - VIDEO_HEADER_LEN
                - crate::video::FRAME_HEADER_LEN
        ]),
        key,
        qp: Some(30),
    };
    tx.finish_frame(now, &job, Some(encoded), false).unwrap()
}

fn connection() -> MediaSender {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    tx.set_probe_ids(true);
    tx
}

fn tick(tx: &mut MediaSender, pacer: &mut Pacer, now: Time, busy: bool) -> Vec<Outgoing> {
    tx.on_tick(now);
    tx.queue_tick_packets(now, pacer, false, busy);
    pacer.pop_ready(now, tx.pacing_bps(false))
}

#[test]
fn missing_a_whole_tail_has_only_one_early_retry_when_enabled() {
    for (id, sent, queue, wire, first_tick) in [
        (37, 2_366_643, 2542, 334, 2_450_000),
        (184, 9_966_567, 2470, 603, 10_050_000),
    ] {
        let mut tx = connection();
        tx.last_frame = id - 1;
        let mut pacer = Pacer::new(Time(sent));
        let data = publish(&mut tx, Time(sent), wire, false);
        assert_eq!(data.len(), 2);
        assert_eq!(data[1].flags, FLAG_PARITY);
        tx.on_feedback(
            Time(sent),
            &Feedback {
                floor: id - 1,
                delivered: 1,
                queue_delay_us: queue,
                ..Feedback::default()
            },
        );
        for (seq, packet) in (50..).zip(&data) {
            tx.on_packet_sent(Time(sent), seq, packet);
        }
        let stats = tx.stats();
        let before = Time(sent + 51_000 + u64::from(queue) + 20_000 - 1);
        assert!(tick(&mut tx, &mut pacer, before, false).is_empty());
        let out = tick(&mut tx, &mut pacer, Time(first_tick), false);
        if cfg!(feature = "tail-repair") {
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].kind, PacketKind::Retransmit);
            assert_eq!(out[0].fragment, Some((id, 0)));
            assert_eq!(out[0].body, data[0].body);
            assert_eq!(out[0].flags, 0);
            assert_eq!(tx.stats().retransmitted, stats.retransmitted + 1);
            assert_eq!(
                tx.stats().wire_bytes,
                stats.wire_bytes + u64::try_from(wire - HEADER_LEN).unwrap()
            );
            assert_eq!(tx.stats().nack_requests, stats.nack_requests);
            tx.on_packet_sent(Time(first_tick), 60, &out[0]);
        } else {
            assert!(out.is_empty());
            assert_eq!(tx.stats().retransmitted, 0);
        }
        assert!(tick(&mut tx, &mut pacer, Time(first_tick + 90_000), false).is_empty());
    }
}

#[cfg(feature = "tail-repair")]
mod enabled {
    use super::*;

    fn send(tx: &mut MediaSender, now: Time, wire: usize, key: bool) {
        let data = publish(tx, now, wire, key);
        for (seq, packet) in (0u32..).zip(data) {
            tx.on_packet_sent(now, seq.wrapping_sub(1), &packet);
        }
    }

    fn waiting() -> MediaSender {
        let mut tx = connection();
        tx.last_frame = 1;
        send(&mut tx, Time::ZERO, 334, false);
        tx
    }

    fn no_retry(tx: &mut MediaSender) {
        let mut p = Pacer::new(Time::ZERO);
        let before = tx.stats().retransmitted;
        assert!(tick(tx, &mut p, Time(150_000), false).is_empty());
        assert_eq!(tx.stats().retransmitted, before);
    }

    #[test]
    fn actual_departure_and_last_parity_start_the_wait() {
        let mut tx = connection();
        tx.last_frame = 1;
        let data = publish(&mut tx, Time::ZERO, 334, false);
        let mut p = Pacer::new(Time::ZERO);
        assert!(tick(&mut tx, &mut p, Time(100_000), false).is_empty());
        tx.on_packet_sent(Time(110_000), 1, &data[0]);
        tx.on_packet_sent(Time(130_000), 2, &data[1]);
        assert!(tick(&mut tx, &mut p, Time(200_999), false).is_empty());
        assert_eq!(tick(&mut tx, &mut p, Time(201_000), false).len(), 1);
    }

    #[test]
    fn acknowledgement_or_a_late_positive_receipt_survives_reordering_and_wrap() {
        for delivered in [0, 1] {
            let mut tx = waiting();
            tx.on_feedback(
                Time(40_000),
                &Feedback {
                    floor: 2,
                    delivered,
                    ..Feedback::default()
                },
            );
            tx.on_feedback(
                Time(50_000),
                &Feedback {
                    floor: 1,
                    delivered: 1,
                    ..Feedback::default()
                },
            );
            no_retry(&mut tx);
        }
        for received in [0, 1] {
            let mut tx = waiting();
            let mut report = ArrivalReport {
                base_seq: u32::MAX,
                arrivals: vec![None, None],
            };
            for time in [40_000, 50_000, 60_000] {
                report.arrivals[received] = (time == 50_000).then_some(Time(23_000));
                let fb = encode_feedback_v2(&Feedback::default(), &[], Some(&report));
                tx.on_feedback_datagram(Time(time), &fb).unwrap();
            }
            no_retry(&mut tx);
        }
    }

    #[test]
    fn progress_or_normal_repair_owns_the_frame_even_if_the_request_is_early() {
        for (at, part, expected) in [
            (20_000, PROGRESS | 1, 0),
            (20_000, 0, 0),
            (70_000, WHOLE_FRAME, 1),
        ] {
            let mut tx = waiting();
            let fb = encode_feedback_v2(&Feedback::default(), &[(2, part)], None);
            let out = tx.on_feedback_datagram(Time(at), &fb).unwrap();
            assert_eq!(out.len(), expected);
            for packet in out {
                tx.on_packet_sent(Time(at), 1, &packet);
            }
            no_retry(&mut tx);
        }
    }

    #[test]
    fn a_confirmed_receive_stage_stops_repair_when_the_network_ack_is_lost() {
        use crate::stage_feedback::{
            self as stage, DecodeResult, DurationUs, Envelope, Identity, Latest, Record,
        };
        let mut tx = connection();
        tx.last_frame = 1;
        tx.enable_stage_timing();
        send(&mut tx, Time::ZERO, 334, false);
        let identity = Identity {
            frame: 2,
            reference: 1,
            header: FrameHeader {
                codec: Codec::H264,
                key: false,
                width: 320,
                height: 180,
            },
        };
        let body = Envelope {
            feedback: None,
            record: Record::receive_done(identity, DecodeResult::Picture, None, None, None),
            report_age: DurationUs::measured(3),
        }
        .encode(1200)
        .unwrap();
        let result = tx
            .on_control_feedback(
                Time(48_000),
                stage::CONTROL_FLAG,
                &body,
                &mut Latest::default(),
            )
            .unwrap();
        assert_eq!(result.stage, StageDisposition::Accepted);
        assert!(tx.in_flight() > 0);
        no_retry(&mut tx);
    }

    #[test]
    fn one_lost_early_repair_still_allows_normal_requests_after_the_rtt() {
        let mut tx = waiting();
        let mut p = Pacer::new(Time::ZERO);
        let out = tick(&mut tx, &mut p, Time(80_000), false);
        tx.on_packet_sent(Time(80_000), 1, &out[0]);
        let fb = encode_feedback_v2(&Feedback::default(), &[(2, WHOLE_FRAME)], None);
        assert!(tx
            .on_feedback_datagram(Time(90_000), &fb)
            .unwrap()
            .is_empty());
        let retry = tx.on_feedback_datagram(Time(140_000), &fb).unwrap();
        assert_eq!(retry, out);
        assert_eq!(tx.stats().nack_requests, 2);
        assert_eq!(tx.stats().retransmitted, 2);
    }

    #[test]
    fn no_key_multi_fragment_newer_picture_or_reconnected_sender_can_repair_the_old_frame() {
        for (wire, key) in [(334, true), (2400, false)] {
            let mut tx = connection();
            tx.last_frame = 1;
            send(&mut tx, Time::ZERO, wire, key);
            no_retry(&mut tx);
        }
        let mut old = waiting();
        old.screen_changed(Time(30_000));
        no_retry(&mut old);
        let mut tx = waiting();
        send(&mut tx, Time(30_000), 334, false);
        no_retry(&mut tx);
        no_retry(&mut connection());
        let mut legacy = connection();
        legacy.set_reports(false);
        legacy.last_frame = 1;
        send(&mut legacy, Time::ZERO, 334, false);
        no_retry(&mut legacy);

        let mut tx = waiting();
        let mut p = Pacer::new(Time::ZERO);
        assert!(tick(&mut tx, &mut p, Time(80_000), true).is_empty());
        assert!(tick(&mut tx, &mut p, Time(FRAME_DEADLINE_US), false).is_empty());
    }

    #[test]
    fn never_waits_behind_queued_packets_or_outstanding_token_debt() {
        let mut tx = waiting();
        let mut p = Pacer::new(Time::ZERO);
        let mut other = tx.recent.back().unwrap().packets[0].clone();
        other.body.resize(1200, 0);
        p.push(vec![other; 6]);
        tx.queue_tick_packets(Time(80_000), &mut p, false, false);
        assert_eq!(tx.stats().retransmitted, 0);
        let _ = p.pop_ready(Time(80_000), 100_000);
        p.retain(|_| false);
        assert!(p.is_empty());
        tx.queue_tick_packets(Time(80_000), &mut p, false, false);
        assert!(p.is_empty());
        assert_eq!(tx.stats().retransmitted, 0);
        assert_eq!(tick(&mut tx, &mut p, Time(105_000), false).len(), 1);
    }
}

#[cfg(feature = "tail-confirm")]
mod cadence {
    use super::*;

    fn after_gap(sent: u64, gap: u64, wire: usize) -> MediaSender {
        let mut tx = connection();
        let key = publish(&mut tx, Time(sent - gap), 334, true);
        tx.on_packet_sent(Time(sent - gap), 10, &key[0]);
        tx.on_feedback(
            Time(sent - 1),
            &Feedback {
                floor: 1,
                delivered: 1,
                ..Feedback::default()
            },
        );
        let data = publish(&mut tx, Time(sent), wire, false);
        for (seq, packet) in (11..).zip(&data) {
            tx.on_packet_sent(Time(sent), seq, packet);
        }
        tx
    }

    #[test]
    fn sparse_changes_get_their_next_frame_chance_before_a_blind_retry() {
        for (sent, wire, tick_at) in [
            (2_366_643, 334, 2_450_000),
            (3_566_631, 328, 3_650_000),
            (3_866_628, 323, 3_950_000),
        ] {
            let mut p = Pacer::new(Time::ZERO);
            let gap = 99_999;
            let mut tx = after_gap(sent, gap, wire);
            // 未见确认，发送端在这里区分不了是哪个方向丢了。
            assert!(tick(&mut tx, &mut p, Time(tick_at), false).is_empty());
            tx.screen_changed(Time(sent + gap));
            assert!(tick(&mut tx, &mut p, Time(tick_at + 50_000), false).is_empty());
            assert_eq!(tx.stats().retransmitted, 0);
        }
    }

    #[test]
    fn dense_motion_stopping_and_a_long_idle_gap_still_have_bounded_repair() {
        for (gap, wait) in [(33_333, 71_000), (99_999, 119_999), (2_000_000, 122_000)] {
            let sent = 9_966_567;
            let mut tx = after_gap(sent, gap, 603);
            let mut p = Pacer::new(Time::ZERO);
            let empty = tx.start_frame(Time(sent + 33_333), 51_000);
            assert!(tx
                .finish_frame(Time(sent + 33_333), &empty, None, true)
                .unwrap()
                .is_empty());
            assert!(tick(&mut tx, &mut p, Time(sent + wait - 1), false).is_empty());
            let out = tick(&mut tx, &mut p, Time(sent + wait), false);
            assert_eq!(out.len(), 1);
            assert_eq!(out[0].fragment, Some((2, 0)));
            assert_eq!(out[0].kind, PacketKind::Retransmit);
        }
    }

    #[test]
    fn a_late_ack_cancels_before_the_extended_deadline() {
        let mut tx = after_gap(100_000, 100_000, 334);
        let mut p = Pacer::new(Time::ZERO);
        assert!(tick(&mut tx, &mut p, Time(185_000), false).is_empty());
        tx.on_feedback(
            Time(205_000),
            &Feedback {
                floor: 2,
                delivered: 1,
                ..Feedback::default()
            },
        );
        assert!(tick(&mut tx, &mut p, Time(225_000), false).is_empty());
    }
}
