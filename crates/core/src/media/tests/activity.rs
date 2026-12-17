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

/// 同一组 RGB 输入、重复回报和切路，供常规回归与开启跟踪的检查共同使用。
pub(super) fn rgb_across_path_change(track: bool) -> (Vec<Outgoing>, Vec<Outgoing>) {
    let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
    tx.set_reports(true);
    if track {
        tx.observe_delivery();
    }
    let arrivals =
        |tx: &MediaSender, now: Time| tx.original_delivery(now, 33_333).map(|e| e.packets);
    let mut history = crate::temporal::Source::default();
    let screen = Arc::new(Screen::new(64, 64, 0));
    let packets = tx
        .on_rgb_frame(Time::ZERO, &screen, true, 50_000, &mut history)
        .unwrap();
    let frame_bytes = tx.in_flight();
    tx.on_packet_sent(Time(1), 6034, &packets[0]);
    let feedback = encode_feedback_v2(
        &Feedback::default(),
        &[],
        Some(&ArrivalReport {
            base_seq: 6034,
            arrivals: vec![Some(Time(27_000))],
        }),
    );
    for at in [52_000, 53_000] {
        tx.on_feedback_datagram(Time(at), &feedback).unwrap();
        assert_eq!(arrivals(&tx, Time(at)), track.then_some(1));
        assert_eq!(tx.in_flight(), frame_bytes);
    }
    tx.on_tick(Time(54_000));
    tx.expire_unacked(Time(54_000));
    assert_eq!(
        tx.request_frame(Time(54_000), true, false, false)
            .transport(),
        Some(Block::Reference)
    );
    tx.delivery_path_changed(Time(55_000));
    assert_eq!(arrivals(&tx, Time(55_000)), track.then_some(0));
    assert_eq!(tx.in_flight(), frame_bytes);
    assert!(tx.key_pending());
    let confirm = encode_feedback_v2(
        &Feedback {
            floor: 1,
            delivered: 1,
            ..Feedback::default()
        },
        &[],
        None,
    );
    tx.on_feedback_datagram(Time(56_000), &confirm).unwrap();
    assert!(!tx.key_pending());
    assert_eq!(tx.in_flight(), 0);
    let changed = Arc::new(Screen::new(64, 64, 9));
    let next = tx
        .on_rgb_frame(Time(66_666), &changed, true, 50_000, &mut history)
        .unwrap();
    tx.on_packet_sent(Time(66_667), 6055, &next[0]);
    assert_eq!(arrivals(&tx, Time(66_667)), track.then_some(0));
    (packets, next)
}

#[test]
fn measuring_delivery_does_not_change_rgb_packets_or_release_the_reference() {
    assert_eq!(rgb_across_path_change(true), rgb_across_path_change(false));
}

#[test]
fn static_refinement_before_the_last_report_requires_an_explicit_trial() {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.set_probe_ids(true);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    tx.scale = ScalePolicy::full();
    let job = tx.start_frame(Time::ZERO, 180_000);
    tx.set_encode_time(158_400, false);
    let published = Time(158_400);
    let packets = tx
        .finish_frame(
            published,
            &job,
            Some(ownership_key_payload(4100, (640, 360))),
            true,
        )
        .unwrap();
    for (seq, p) in (1..).zip(&packets) {
        tx.on_packet_sent(published, seq, p);
    }
    let at = Time(360_000);
    report(&mut tx, at, &[(1, PROGRESS | 2)]);
    assert!(!tx.frame_gate(at, true, false));
    let later = at.plus(20_000);
    report(&mut tx, later, &[(1, PROGRESS | 3)]);
    assert_eq!(
        tx.pending_frames().next().unwrap().progress,
        Some((later, 3))
    );
    assert!(!tx.frame_gate(later, true, true));
    assert_eq!(
        tx.frame_gate(later, true, false),
        cfg!(feature = "h264-startup-refinement")
    );
    assert!(tx.key_pending());
    tx.screen_changed(later);
    assert!(!tx.frame_gate(later, true, false));
}
