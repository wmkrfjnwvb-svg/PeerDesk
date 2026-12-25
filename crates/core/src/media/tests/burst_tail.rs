use super::*;
use crate::pacer::Pacer;

// 三幅相同布局的差分帧。前两幅各缺末片，第三幅尚无回报。
fn sample() -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 8_000_000,
            deadline_us: 250_000,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_probe_ids(true);
    tx.set_profile(Profile {
        fec_permille: 0,
        ..Profile::STABLE
    });
    tx.set_planner_policy(planner::Policy {
        burst_tail: true,
        ..Default::default()
    });
    let mut seq = 0;
    for frame in 1..=4 {
        let at = Time(20_000 * frame);
        tx.screen_changed(at);
        let job = tx.start_frame(at, 51_000);
        let out = tx
            .finish_frame(
                at,
                &job,
                Some(closed_service_payload(4100, frame == 1, 24)),
                false,
            )
            .unwrap();
        assert_eq!(out.len(), 4);
        for packet in out {
            tx.on_packet_sent(at, seq, &packet);
            seq += 1;
        }
        if frame == 1 {
            let ack = Feedback {
                floor: 1,
                delivered: 1,
                ..Feedback::default()
            };
            tx.on_feedback_datagram(Time(35_000), &encode_feedback_v2(&ack, &[], None))
                .unwrap();
        }
    }
    tx.rtt_us = 100_000;
    let report = Feedback {
        floor: 1,
        delivered: 1,
        recv_bytes_per_s: 125_000,
        ..Feedback::default()
    };
    let missing = [(2, PROGRESS | 3), (3, PROGRESS | 3), (2, 3), (3, 3)];
    let arrivals = ArrivalReport {
        base_seq: 8,
        arrivals: vec![Some(Time(75_000)); 3],
    };
    tx.on_feedback_datagram(
        Time(120_000),
        &encode_feedback_v2(&report, &missing, Some(&arrivals)),
    )
    .unwrap();
    tx
}

fn confirm(tx: &mut MediaSender, received: u32, queue: u32) {
    let report = Feedback {
        floor: 3,
        delivered: 7,
        recv_bytes_per_s: received,
        queue_delay_us: queue,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(Time(160_000), &encode_feedback_v2(&report, &[], None))
        .unwrap();
    tx.rtt_us = 100_000;
}

#[test]
fn burst_tail_is_one_charged_attempt_after_a_round_trip() {
    let mut tx = sample();
    let pacer = Pacer::new(Time::ZERO);
    confirm(&mut tx, 125_000, 3_000);
    assert!(tx.take_burst_tail(Time(179_999), &pacer).is_none());
    tx.set_output_pending(true);
    assert!(tx.take_burst_tail(Time(190_000), &pacer).is_none());
    tx.set_output_pending(false);
    let stats = tx.stats();
    let retry = tx.take_burst_tail(Time(190_000), &pacer).unwrap();
    assert_eq!(retry.fragment, Some((4, 3)));
    assert_eq!(retry.kind, PacketKind::Retransmit);
    assert_eq!(tx.stats().nack_requests, stats.nack_requests);
    assert_eq!(tx.stats().retransmitted, stats.retransmitted + 1);
    assert!(tx.take_burst_tail(Time(200_000), &pacer).is_none());
}

#[test]
fn burst_tail_requires_recent_positive_feedback_and_the_same_path() {
    let pacer = Pacer::new(Time::ZERO);
    for (received, queue) in [(0, 0), (125_000, 590_103)] {
        let mut tx = sample();
        confirm(&mut tx, received, queue);
        assert!(tx.take_burst_tail(Time(190_000), &pacer).is_none());
        // 拒绝试发不妨碍真缺片的正常修复。
        let report = Feedback {
            floor: 3,
            delivered: 7,
            ..Feedback::default()
        };
        let ask = encode_feedback_v2(&report, &[(4, 3)], None);
        assert_eq!(
            tx.on_feedback_datagram(Time(200_000), &ask).unwrap().len(),
            1
        );
    }
    let mut tx = sample();
    confirm(&mut tx, 125_000, 0);
    assert!(tx.take_burst_tail(Time(220_001), &pacer).is_none());
    let mut tx = sample();
    confirm(&mut tx, 125_000, 0);
    tx.delivery_path_changed(Time(175_000));
    assert!(tx.take_burst_tail(Time(190_000), &pacer).is_none());
}
