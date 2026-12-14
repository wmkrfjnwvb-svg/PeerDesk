use super::*;

const DEADLINE: u64 = 250_000;

fn quiet() -> (MediaSender, Vec<Outgoing>) {
    let mut tx = MediaSender::detached(
        SenderConfig {
            deadline_us: DEADLINE,
            ..cfg()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_profile(Profile {
        fec_permille: 0,
        ..Profile::STABLE
    });
    let job = tx.start_frame(Time::ZERO, 50_000);
    let packets = tx
        .finish_frame(
            Time::ZERO,
            &job,
            Some(ownership_key_payload(867, (64, 64))),
            false,
        )
        .unwrap();
    assert!(packets.len() > 1);
    (tx, packets)
}

fn sent() -> MediaSender {
    let (mut tx, packets) = quiet();
    for (seq, packet) in (0..).zip(&packets) {
        tx.on_packet_sent(Time::ZERO, seq, packet);
    }
    tx
}

#[test]
fn a_tail_retry_is_charged_once_without_inventing_a_request_or_a_receipt() {
    let mut tx = sent();
    let stats = tx.stats();
    let tail = tx.recent.back().unwrap().packets.last().unwrap().clone();
    assert!(tx.take_quiet_retry(Time(DEADLINE - 1)).is_none());
    let retry = tx.take_quiet_retry(Time(DEADLINE)).unwrap();
    assert_eq!(retry.kind, PacketKind::Retransmit);
    assert_eq!(retry.body, tail.body);
    assert_eq!(retry.fragment, tail.fragment);
    assert_eq!(tx.stats().nack_requests, stats.nack_requests);
    assert_eq!(tx.stats().retransmitted, stats.retransmitted + 1);
    assert_eq!(
        tx.stats().wire_bytes,
        stats.wire_bytes + u64::try_from(tail.body.len()).unwrap()
    );
    assert!(tx.take_quiet_retry(Time(DEADLINE + 1)).is_none());
    tx.on_packet_sent(Time(DEADLINE + 2), 20, &retry);
    assert!(tx.take_quiet_retry(Time(DEADLINE + 60_000)).is_none());
    assert!(tx.key_pending());
    let receipt = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(Time(320_000), &encode_feedback_v2(&receipt, &[], None))
        .unwrap();
    assert!(!tx.key_pending());
    assert!(tx.take_quiet_retry(Time(330_000)).is_none());
}

#[test]
fn an_unanswered_retry_does_not_delay_recovery() {
    let mut tx = sent();
    let mut control = sent();
    assert!(tx.take_quiet_retry(Time(DEADLINE)).is_some());
    for us in (DEADLINE..600_000).step_by(1000) {
        tx.expire_unacked(Time(us));
        control.expire_unacked(Time(us));
        assert_eq!(tx.key_pending(), control.key_pending());
    }
    assert!(!tx.key_pending());
    assert_eq!(tx.stats().lost, 1);
}

#[test]
fn skip_queued_requested_or_in_progress_frames_and_late_ticks() {
    let (mut queued, packets) = quiet();
    queued.on_packet_sent(Time::ZERO, 1, packets.last().unwrap());
    assert!(queued.take_quiet_retry(Time(DEADLINE)).is_none());
    let mut requested = sent();
    requested.flight.report(Time(40_000), &[], &[(1, 0)]);
    assert!(requested.take_quiet_retry(Time(310_000)).is_none());
    let mut progress = sent();
    progress.flight.report(Time(40_000), &[(1, 1)], &[]);
    assert!(progress.take_quiet_retry(Time(310_000)).is_none());
    assert!(sent().take_quiet_retry(Time(600_000)).is_none());
}
