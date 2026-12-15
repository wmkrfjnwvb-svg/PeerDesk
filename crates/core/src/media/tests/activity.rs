use super::*;

pub(super) fn awaiting_receipt() -> MediaSender {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.set_probe_ids(true);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    let job = tx.start_frame(Time::ZERO, 50_000);
    let packets = tx
        .finish_frame(
            Time::ZERO,
            &job,
            Some(ownership_key_payload(4100, (640, 360))),
            false,
        )
        .unwrap();
    assert_eq!(
        packets
            .iter()
            .filter(|p| p.flags & FLAG_PARITY == 0)
            .count(),
        4
    );
    assert_eq!(packets.len(), 5);
    for (seq, packet) in (1..).zip(&packets) {
        tx.on_packet_sent(Time(1), seq, packet);
    }
    tx
}

pub(super) fn report(tx: &mut MediaSender, now: Time, items: &[(u32, u16)]) -> Vec<repair::Reason> {
    let buf = encode_feedback_v2(&Feedback::default(), items, None);
    let mut reasons = Vec::new();
    tx.on_feedback_with_repairs(now, &buf, |d| reasons.push(d.reason))
        .unwrap();
    reasons
}

#[test]
fn activity_unknown_fragment_cannot_reopen_admission_or_extend_key_wait() {
    let mut tx = awaiting_receipt();
    let now = Time(160_000);
    assert_eq!(tx.admission(now).recent_bytes, 0);
    assert_eq!(
        report(&mut tx, now, &[(1, 4)]),
        [repair::Reason::UnknownFragment]
    );
    assert_eq!(tx.admission(now).recent_bytes, 0);
    let expiry = Time(tx.receipt_wait().duration_us(tx.in_flight()));
    tx.expire_unacked(Time(expiry.micros() - 1));
    assert!(tx.key_pending());
    tx.expire_unacked(expiry);
    assert!(!tx.key_pending());
}

#[test]
fn activity_impossible_count_does_not_mask_later_progress_in_same_report() {
    let mut tx = awaiting_receipt();
    let now = Time(160_000);
    report(&mut tx, now, &[(1, PROGRESS | 6), (1, PROGRESS | 2)]);
    assert_eq!(tx.pending_frames().next().unwrap().progress, Some((now, 2)));
    let later = Time(320_000);
    report(&mut tx, later, &[(1, PROGRESS | 2)]);
    assert_eq!(tx.admission(later).recent_bytes, 0);
    report(&mut tx, later, &[(1, PROGRESS | 3)]);
    assert_eq!(tx.admission(later).recent_bytes, tx.in_flight());
}

#[test]
fn activity_zero_progress_is_inert_and_whole_request_still_counts() {
    let mut tx = awaiting_receipt();
    let now = Time(160_000);
    report(&mut tx, now, &[(1, PROGRESS)]);
    assert_eq!(tx.admission(now).recent_bytes, 0);
    assert!(!report(&mut tx, now, &[(1, WHOLE_FRAME)]).is_empty());
    assert_eq!(tx.admission(now).recent_bytes, tx.in_flight());
}

#[test]
fn one_symbol_is_progress_but_all_symbols_cannot_describe_an_incomplete_frame() {
    let mut tx = awaiting_receipt();
    let at = Time(70_000);
    report(&mut tx, at, &[(1, PROGRESS | 1)]);
    assert_eq!(tx.pending_frames().next().unwrap().progress, Some((at, 1)));
    report(&mut tx, Time(230_000), &[(1, PROGRESS | 5)]);
    assert_eq!(tx.admission(Time(230_000)).recent_bytes, 0);
}
