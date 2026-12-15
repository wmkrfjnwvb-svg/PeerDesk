use super::activity::awaiting_receipt;
use super::*;

fn packet_report(seq: u32, arrived: bool, missing: &[(u32, u16)]) -> Vec<u8> {
    encode_feedback_v2(
        &Feedback::default(),
        missing,
        Some(&ArrivalReport {
            base_seq: seq,
            arrivals: vec![arrived.then_some(Time(1_000))],
        }),
    )
}

#[cfg(feature = "h264-retract-queued")]
#[test]
fn receipt_withdraws_only_the_queued_copy_even_without_trace_or_frame_ack() {
    let mut tx = awaiting_receipt();
    let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
    let nacks = encode_feedback_v2(&Feedback::default(), &[(1, 0), (1, 1)], None);
    let batch = tx.on_feedback_datagram(Time(70_000), &nacks).unwrap();
    assert_eq!(batch.len(), 2);
    let expected = batch[1].body.len();
    FeedbackEffect::Network(batch.clone()).apply(&mut tx, &mut pacer);
    let update = tx
        .on_feedback_datagram(Time(75_000), &packet_report(1, true, &[]))
        .unwrap();
    FeedbackEffect::Network(update).apply(&mut tx, &mut pacer);
    assert_eq!(pacer.queued_bytes(), expected);
    assert!(!tx.wanted(&batch[0]));
    assert!(tx.wanted(&batch[1]));
    assert!(tx.key_pending());
    assert!(tx.in_flight() > 0);
}

#[test]
fn older_attempt_can_prove_receipt_but_its_negative_report_never_proves_loss_of_a_retry() {
    for arrived in [false, true] {
        let mut tx = awaiting_receipt();
        let nack = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
        let first = tx.on_feedback_datagram(Time(70_000), &nack).unwrap();
        tx.on_packet_sent(Time(71_000), 10, &first[0]);
        tx.on_feedback_datagram(Time(73_000), &packet_report(1, arrived, &[]))
            .unwrap();
        assert!(tx
            .on_feedback_datagram(Time(74_000), &nack)
            .unwrap()
            .is_empty());
        let next = tx.on_feedback_datagram(Time(150_000), &nack).unwrap();
        assert_eq!(next.len(), usize::from(!arrived));
        assert!(tx.key_pending());
    }
}

#[test]
fn known_receipt_rejects_stale_requests_before_charging_or_extending_wait() {
    let mut tx = awaiting_receipt();
    let first = packet_report(1, true, &[(1, 0), (1, 1)]);
    let batch = tx.on_feedback_datagram(Time(70_000), &first).unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].fragment, Some((1, 1)));
    let older = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
    let now = Time(230_000);
    assert!(tx.on_feedback_datagram(now, &older).unwrap().is_empty());
    assert_eq!(tx.admission(now).recent_bytes, 0);
    assert_eq!(tx.stats().retransmitted, 1);
}

#[test]
fn split_admission_and_queue_retirement_when_replaying_legacy_dispatch() {
    let mut tx = awaiting_receipt();
    let id = (1, 0);
    let wire = encode_feedback_v2(&Feedback::default(), &[id], None);
    let approved = tx.on_feedback_datagram(Time(70_000), &wire).unwrap();
    tx.on_feedback_datagram(Time(75_000), &packet_report(1, true, &[]))
        .unwrap();
    assert!(tx
        .on_feedback_datagram(Time(150_000), &wire)
        .unwrap()
        .is_empty());
    if cfg!(feature = "h264-retract-queued") {
        assert!(!tx.wanted(&approved[0]));
    } else {
        assert!(tx.wanted(&approved[0]));
        assert_eq!(
            tx.network.attempts.retry(id),
            Some(network::attempts::Retry::Queued)
        );
    }
}

#[test]
fn repeated_effect_cannot_reserve_twice_or_reopen_a_dispatched_repair() {
    let mut tx = awaiting_receipt();
    let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
    let ask = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
    let now = Time(70_000);
    let packets = tx.on_feedback_datagram(now, &ask).unwrap();
    let approved = FeedbackEffect::Network(packets.clone());
    approved.clone().apply(&mut tx, &mut pacer);
    approved.clone().apply(&mut tx, &mut pacer);
    assert_eq!(pacer.queued_bytes(), packets[0].body.len());
    let sent = pacer.pop_ready(now, 1_000_000);
    assert_eq!(sent, packets);
    tx.on_packet_sent(now, 11, &sent[0]);
    approved.apply(&mut tx, &mut pacer);
    assert!(pacer.is_empty());
}

#[test]
fn reservation_covers_data_parity_repairs_and_unfinished_probes_until_dispatch() {
    let mut tx = awaiting_receipt();
    let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
    let now = Time(70_000);
    let ask = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
    let repair = tx.on_feedback_datagram(now, &ask).unwrap();
    let job = tx.start_frame(now, 50_000);
    let packets = tx
        .finish_frame(
            now,
            &job,
            Some(ownership_key_payload(4100, (640, 360))),
            false,
        )
        .unwrap();
    pacer.push(packets.clone());
    FeedbackEffect::Network(repair).apply(&mut tx, &mut pacer);
    pacer.push_probe(ProbeCluster {
        id: 5,
        target_bps: 9_600_000,
        packets: 2,
    });
    let queued = pacer.reserved();
    assert_eq!(queued.original, 4100 + 4 * 12);
    assert_eq!(queued.parity, 1180);
    assert_eq!(queued.repair, 1174);
    assert_eq!(queued.probe, 2360);
    assert_eq!(queued.wire_bytes(), 4100 + 4 * 32 + 1200 + 1194 + 2400);
    let paid = tx.submitted();
    let batch = pacer.dispatch(now, 1_000_000);
    assert_eq!(batch.packets.len(), 1);
    assert_eq!(tx.submitted(), paid);
    assert_eq!(pacer.reserved().wire_bytes() + 1200, queued.wire_bytes());
    tx.on_packet_sent(now, 10, &batch.packets[0]);
    assert_eq!(tx.submitted().wire_bytes(), paid.wire_bytes() + 1200);
    let ack = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(now, &encode_feedback_v2(&ack, &[], None))
        .unwrap();
    FeedbackEffect::DeliveryOnly.apply(&mut tx, &mut pacer);
    assert_eq!(pacer.reserved().repair, 0);
    assert_eq!(
        pacer.reserved().wire_bytes(),
        queued.wire_bytes() - 1200 - 1194
    );
    let second = pacer.pop_ready(Time(71_000), 10_000_000);
    for (seq, packet) in (11..).zip(&second) {
        tx.on_packet_sent(Time(71_000), seq, packet);
    }
    assert_eq!(
        tx.submitted().wire_bytes() - paid.wire_bytes() + pacer.reserved().wire_bytes(),
        queued.wire_bytes() - 1194
    );
}
