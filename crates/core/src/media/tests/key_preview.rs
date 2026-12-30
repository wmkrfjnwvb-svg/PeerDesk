use super::*;

fn approved(
    enabled: bool,
    floor: u32,
    delivered: u32,
    index: u16,
) -> (MediaSender, Vec<Outgoing>, Outgoing) {
    prepare(enabled, floor, delivered, index, None, false)
}

fn prepare(
    enabled: bool,
    floor: u32,
    delivered: u32,
    index: u16,
    key_age: Option<u64>,
    progress: bool,
) -> (MediaSender, Vec<Outgoing>, Outgoing) {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 8_000_000,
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
    tx.set_fec(Fec::Rs);
    tx.enable_recovery_preview();
    tx.set_planner_policy(planner::Policy {
        key_preview: enabled,
        ..Default::default()
    });
    let mut seq = 0;
    let mut key = Vec::new();
    for n in 1..=4 {
        let at = if n == 4 {
            key_age.map_or(Time(80_000), |age| Time(700_000 - age))
        } else {
            Time(20_000 * n)
        };
        tx.screen_changed(at);
        let job = tx.start_frame(at, 575_332);
        let mut payload = closed_service_payload(2500, n == 1 || n == 4, 24);
        for (i, byte) in payload
            .payload
            .iter_mut()
            .enumerate()
            .skip(crate::video::FRAME_HEADER_LEN)
        {
            *byte = i.to_le_bytes()[0];
        }
        let out = tx.finish_frame(at, &job, Some(payload), false).unwrap();
        assert_eq!(out.len(), 3);
        for packet in &out {
            tx.on_packet_sent(at, seq, packet);
            seq += 1;
        }
        if n == 1 {
            tx.on_feedback(
                Time(35_000),
                &Feedback {
                    floor: 1,
                    delivered: 1,
                    ..Feedback::default()
                },
            );
        }
        key = out;
    }
    tx.rtt_us = 575_332;
    if progress {
        tx.flight.report(Time(680_000), &[(4, 1)], &[]);
    }
    let ack = Feedback {
        floor,
        delivered,
        ..Feedback::default()
    };
    let req = encode_feedback_v2(&ack, &[(3, index)], None);
    let mut out = tx.on_feedback_datagram(Time(700_000), &req).unwrap();
    assert_eq!(out.len(), 1);
    (tx, key, out.remove(0))
}

#[test]
fn only_an_approved_equal_size_abandoned_delta_can_fund_a_key_row() {
    for (enabled, floor, delivered, index) in [
        (false, 2, 2, 0),
        (true, 1, 1, 0),
        (true, 2, 3, 0),
        (true, 2, 2, 2),
    ] {
        let (_, _, old) = approved(enabled, floor, delivered, index);
        assert_eq!(old.kind, PacketKind::Retransmit);
        assert_eq!(old.fragment, Some((3, index)));
    }
    let (mut tx, key, row) = approved(true, 2, 2, 0);
    assert_eq!(row.kind, PacketKind::Media);
    assert_eq!(row.fragment, Some((4, 0)));
    assert_eq!(row.flags, FLAG_PARITY | preview::FLAG);
    assert_eq!(row.body.len(), key[0].body.len());
    let before = tx.submitted();
    tx.on_packet_sent(Time(700_000), 12, &row);
    assert_eq!(tx.submitted().wire_bytes() - before.wire_bytes(), 1194);
    assert!(tx.network.attempts.retry((3, 0)).is_none());
    assert!(tx.network.attempts.retry((4, 0)).is_none());
    let ack = Feedback {
        floor: 2,
        delivered: 2,
        ..Feedback::default()
    };
    let ask = encode_feedback_v2(&ack, &[(3, 0), (4, 0)], None);
    let out = tx.on_feedback_datagram(Time(720_000), &ask).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].fragment, Some((4, 0)));
    assert_eq!(out[0].kind, PacketKind::Retransmit);
}

#[test]
fn a_key_row_has_a_single_repair_reservation_and_expires_with_it() {
    let (mut tx, _, row) = approved(true, 2, 2, 0);
    let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
    let effect = FeedbackEffect::Network(vec![row.clone()]);
    effect.clone().apply(&mut tx, &mut pacer);
    effect.apply(&mut tx, &mut pacer);
    assert_eq!(pacer.reserved().repair, row.body_bytes());
    let due = Time(700_000).plus(tx.cfg.deadline_us);
    let batch = tx.dispatch_ready(due, &mut pacer, true);
    assert!(batch.packets.is_empty());
    assert!(pacer.is_empty());
    assert!(!tx.wanted(&row));
}

#[test]
fn key_preview_keeps_normal_nacks_and_never_completes_the_transport_early() {
    let (_, key, row) = approved(true, 2, 2, 0);
    for holes in [vec![0], vec![1], vec![2], vec![0, 1]] {
        let mut rx = MediaReceiver::detached(Time::ZERO, 250_000);
        rx.set_fec(Fec::Rs);
        rx.set_keyframe_grace(true);
        rx.enable_recovery_preview();
        rx.enable_key_preview();
        let previous = fragment(3, 3, b"previous", 1162).unwrap().remove(0);
        rx.reassembler.push(Time::ZERO, previous).unwrap().unwrap();
        rx.log.advance(3);
        let mut seq = 0;
        let mut send = |rx: &mut MediaReceiver, p: &Outgoing| {
            seq += 1;
            rx.on_datagram_deferred(Time(u64::from(seq)), Time::ZERO, seq, p.flags, &p.body)
                .unwrap()
        };
        for (index, part) in key.iter().enumerate() {
            if !holes.contains(&index) {
                assert!(send(&mut rx, part).is_empty());
            }
        }
        let before = rx.reassembler.missing(Time(100_000), 0, 10);
        let mut jobs = send(&mut rx, &row);
        assert_eq!(jobs.len(), usize::from(holes == [0] || holes == [1]));
        assert!(send(&mut rx, &row).is_empty());
        assert_eq!(rx.reassembler.missing(Time(100_000), 0, 10), before);
        assert_eq!(rx.log.snapshot(), (3, 0));
        for i in holes {
            jobs.extend(send(&mut rx, &key[i]));
        }
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].frame_id, 4);
        assert_eq!(rx.log.snapshot(), (4, 1));
    }
}
#[test]
fn the_key_must_have_waited_a_deadline_without_progress() {
    let deadline = SenderConfig::default().deadline_us;
    for (age, progress, converted) in [
        (deadline - 1, false, false),
        (deadline, false, true),
        (deadline + 1, true, false),
    ] {
        let (_, _, packet) = prepare(true, 2, 2, 0, Some(age), progress);
        assert_eq!(packet.key_preview_id().is_some(), converted);
        if !converted {
            assert_eq!(packet.kind, PacketKind::Retransmit);
        }
    }
}
