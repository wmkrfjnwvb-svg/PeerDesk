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
            Some(ownership_key_payload(867, (640, 360))),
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

#[test]
fn window_uses_last_progress_and_actual_departure_without_extending_the_deadline() {
    let mut tx = sent();
    let mut window = repair::QuietWindow::default();
    tx.flight.report(Time(40_000), &[(1, 1)], &[]);
    assert!(window.poll(&mut tx, Time(270_000), 20_000).is_none());
    let first = window.poll(&mut tx, Time(290_000), 20_000).unwrap();
    assert!(window.poll(&mut tx, Time(360_000), 20_000).is_none());
    tx.on_packet_sent(Time(365_000), 20, &first);
    assert!(window.poll(&mut tx, Time(390_000), 20_000).is_none());
    assert_eq!(
        tx.pending_frames().next().unwrap().active_at(),
        Time(40_000)
    );
    assert!(window.poll(&mut tx, Time(440_000), 20_000).is_none());
}

#[test]
fn a_lost_reply_allows_one_more_round_after_the_receivers_feedback_clock() {
    let mut tx = sent();
    let mut window = repair::QuietWindow::default();
    let first = window.poll(&mut tx, Time(DEADLINE), 20_000).unwrap();
    tx.on_packet_sent(Time(DEADLINE), 20, &first);
    assert!(window.poll(&mut tx, Time(319_999), 20_000).is_none());
    let again = window.poll(&mut tx, Time(320_000), 20_000).unwrap();
    assert_eq!(first.fragment, again.fragment);
    tx.on_packet_sent(Time(320_000), 21, &again);
    assert!(window.poll(&mut tx, Time(390_000), 20_000).is_none());
    assert_eq!(tx.stats().retransmitted, 2);
    assert_eq!(tx.stats().nack_requests, 0);
    assert!(tx.key_pending());
}

#[test]
fn one_poll_for_the_entire_quiet_window_targets_its_tail() {
    let mut tx = sent();
    let receipt = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(Time(50_000), &encode_feedback_v2(&receipt, &[], None))
        .unwrap();
    for (now, seq) in [(Time(65_000), 10), (Time(100_000), 11)] {
        let job = tx.start_frame(now, 50_000);
        let packets = tx
            .finish_frame(
                now,
                &job,
                Some(closed_service_payload(120, false, 22)),
                false,
            )
            .unwrap();
        assert_eq!(packets.len(), 1);
        tx.on_packet_sent(now, seq, &packets[0]);
    }
    let mut window = repair::QuietWindow::default();
    assert!(window.poll(&mut tx, Time(325_000), 20_000).is_none());
    let probe = window.poll(&mut tx, Time(350_000), 20_000).unwrap();
    assert_eq!(probe.fragment.unwrap().0, 3);
    assert_eq!(tx.pending_frames().count(), 2);
    assert_eq!(tx.stats().retransmitted, 1);
}

#[test]
fn a_real_request_with_new_dependents_queues_an_extra_copy_once() {
    let mut tx = sent();
    tx.set_probe_ids(true);
    let receipt = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    let mut gap = repair::HeadGap::on_growth();
    let clear = encode_feedback_v2(&receipt, &[], None);
    tx.on_numbered_feedback(Time(50_000), &clear, Some((&mut gap, 8)), |_| {})
        .unwrap();
    let publish = |tx: &mut MediaSender, at, bytes, seq| {
        let now = Time(at);
        let job = tx.start_frame(now, 50_000);
        let packets = tx
            .finish_frame(
                now,
                &job,
                Some(closed_service_payload(bytes, false, 24)),
                false,
            )
            .unwrap();
        for (n, p) in (seq..).zip(&packets) {
            tx.on_packet_sent(now, n, p);
        }
    };
    publish(&mut tx, 65_000, 867, 10);
    publish(&mut tx, 100_000, 120, 20);
    let missing = encode_feedback_v2(&receipt, &[(2, PROGRESS | 2), (2, 1)], None);
    let ask = |tx: &mut MediaSender, history: &mut repair::HeadGap, at, seq| {
        tx.on_numbered_feedback(Time(at), &missing, Some((history, seq)), |_| {})
            .unwrap()
    };
    let first = ask(&mut tx, &mut gap, 120_000, 9);
    assert_eq!(first.len(), 1);
    tx.on_packet_sent(Time(120_000), 21, &first[0]);
    publish(&mut tx, 133_000, 120, 22);
    let extra = ask(&mut tx, &mut gap, 140_000, 11);
    assert_eq!(extra.len(), 1);
    assert_eq!(extra[0].fragment, Some((2, 1)));
    assert!(ask(&mut tx, &mut gap, 150_000, 12).is_empty());
    tx.on_packet_sent(Time(151_000), 23, &extra[0]);
    assert!(ask(&mut tx, &mut gap, 160_000, 13).is_empty());
    assert_eq!(ask(&mut tx, &mut gap, 171_000, 14).len(), 1);
    assert_eq!(tx.stats().retransmitted, 3);
}

#[test]
fn reordered_feedback_cannot_reopen_a_settled_frame() {
    for delivered in [1, 0] {
        let mut tx = sent();
        let late = encode_feedback_v2(&Feedback::default(), &[(1, 0), (1, WHOLE_FRAME)], None);
        let receipt = Feedback {
            floor: 1,
            delivered,
            ..Feedback::default()
        };
        let mut settled = Vec::new();
        tx.on_numbered_feedback_with(
            Time(80_000),
            &encode_feedback_v2(&receipt, &[], None),
            None,
            |_| {},
            |event| settled.push(event),
        )
        .unwrap();
        assert_eq!(settled.len(), 1);
        let before = tx.stats();
        let mut decisions = Vec::new();
        let stale = tx
            .on_numbered_feedback_with(
                Time(90_000),
                &late,
                None,
                |decision| decisions.push(decision),
                |event| settled.push(event),
            )
            .unwrap();
        assert!(stale.is_empty(), "已结算帧又调度了 {} 个补片", stale.len());
        assert!(!decisions.is_empty());
        assert!(decisions
            .iter()
            .all(|d| d.used_bytes == 0 && d.reason == repair::Reason::Settled));
        assert_eq!(tx.stats().wire_bytes, before.wire_bytes);
        assert_eq!(tx.stats().retransmitted, before.retransmitted);
        assert_eq!(settled.len(), 1);
    }
}

#[test]
fn expiry_closes_the_old_attempt_even_if_a_request_arrives_before_the_next_capture() {
    let mut tx = sent();
    let mut settled = Vec::new();
    tx.expire_unacked_with(Time(1_000_000), |event| settled.push(event));
    assert_eq!(
        settled,
        [Settlement {
            id: 1,
            result: Outcome::Unconfirmed
        }]
    );
    let late = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
    assert!(tx
        .on_feedback_datagram(Time(1_000_001), &late)
        .unwrap()
        .is_empty());
}

#[test]
fn proposing_the_same_repair_twice_has_no_external_effect() {
    use repair::{Reason, Round};
    let mut tx = sent();
    let snapshot = tx.repair_inventory();
    let before = tx.stats();
    let plan = || {
        let mut reasons = Vec::new();
        let candidate = Round::new(Time(70_000), 8_000_000, 50_000, 0).plan(
            &[(1, 0), (1, 0)],
            &snapshot,
            |d| reasons.push(d.reason),
        );
        assert_eq!(reasons, [Reason::Schedule, Reason::RetryQueued]);
        candidate
    };
    let _discarded = plan();
    let chosen = plan();
    assert_eq!(tx.stats(), before);
    assert!(tx.network.attempts.retries(1).next().is_none());
    let work = chosen.commit(&mut tx.network.attempts, &mut tx.stats);
    assert_eq!(work.packets.len(), 1);
    assert_eq!(tx.stats().retransmitted, before.retransmitted + 1);
    assert_eq!(
        tx.network.attempts.retry((1, 0)),
        Some(network::attempts::Retry::Queued)
    );
    tx.on_packet_sent(Time(80_000), 12, &work.packets[0]);
    assert_eq!(
        tx.network.attempts.retry((1, 0)),
        Some(network::attempts::Retry::Sent(Time(80_000)))
    );
}
