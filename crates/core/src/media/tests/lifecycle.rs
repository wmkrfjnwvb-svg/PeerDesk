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

#[test]
fn empty_reports_do_not_erase_a_measured_return_time_for_the_unreported_tail() {
    for (resume, now, scheduled) in [
        (false, 129_938, true),
        (true, 129_938, false),
        (true, 181_281, false),
        (true, 181_282, true),
    ] {
        let mut tx = awaiting_receipt();
        if resume {
            tx.recent.back_mut().unwrap().resume = crate::media::service::Resume::Serving;
        }
        tx.network.attempts.publish(1, 4);
        let originals = tx.recent.back().unwrap().packets.clone();
        tx.on_packet_sent(Time(1), 10, &originals[0]);
        tx.on_packet_sent(Time(73_275), 11, &originals[1]);
        tx.on_feedback_datagram(Time(108_008), &packet_report(10, true, &[]))
            .unwrap();
        let nack = encode_feedback_v2(&Feedback::default(), &[(1, 1)], None);
        let out = tx.on_feedback_datagram(Time(now), &nack).unwrap();
        assert_eq!(!out.is_empty(), scheduled, "resume={resume} at={now}");
    }
}

#[test]
fn a_tail_sample_excludes_gaps_and_confirmations_of_retransmissions() {
    use crate::cc::report::PacketKind;
    let mut tx = awaiting_receipt();
    assert_eq!(tx.network.attempts.tail_wait((1, 3)), None);
    tx.on_feedback_datagram(Time(90_001), &packet_report(1, true, &[]))
        .unwrap();
    assert_eq!(tx.network.attempts.tail_wait((1, 3)), Some(90_000));
    tx.on_feedback_datagram(Time(91_001), &packet_report(3, false, &[]))
        .unwrap();
    assert_eq!(tx.network.attempts.tail_wait((1, 2)), None);
    assert_eq!(tx.network.attempts.tail_wait((1, 1)), None);
    assert_eq!(tx.network.attempts.tail_wait((1, 3)), Some(90_000));
    let mut copy = tx.recent.back().unwrap().packets[2].clone();
    copy.kind = PacketKind::Retransmit;
    tx.on_packet_sent(Time(92_001), 7, &copy);
    let last = tx.recent.back().unwrap().packets[3].clone();
    tx.on_packet_sent(Time(100_001), 8, &last);
    tx.on_feedback_datagram(Time(220_001), &packet_report(7, true, &[]))
        .unwrap();
    assert_eq!(tx.network.attempts.tail_wait((1, 3)), Some(90_000));
}

#[test]
fn rising_ack_delays_are_visible_only_after_matching_the_second_original() {
    let mut tx = awaiting_receipt();
    tx.on_feedback_datagram(Time(108_008), &packet_report(1, true, &[]))
        .unwrap();
    assert_eq!(tx.network.attempts.tail_wait((1, 3)), Some(108_007));
    tx.on_feedback_datagram(Time(119_472), &packet_report(2, true, &[]))
        .unwrap();
    assert_eq!(tx.network.attempts.tail_wait((1, 3)), Some(130_935));
    tx.on_feedback_datagram(Time(142_631), &packet_report(3, true, &[]))
        .unwrap();
    assert_eq!(tx.network.attempts.tail_wait((1, 3)), Some(177_253));
}

#[test]
fn a_late_parity_receipt_cannot_explain_newer_unreported_repairs() {
    for (sent, expected) in [
        (None, true),
        (Some(79_999), true),
        (Some(80_000), false),
        (Some(81_000), false),
    ] {
        let mut tx = awaiting_receipt();
        let ask = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
        let copies = tx.on_feedback_datagram(Time(70_000), &ask).unwrap();
        if let Some(at) = sent.filter(|at| *at < 80_000) {
            tx.on_packet_sent(Time(at), 6, &copies[0]);
        }
        let input = tx.start_frame(Time(80_000), 50_000);
        tx.finish_frame(
            Time(80_000),
            &input,
            Some(ownership_key_payload(256, (640, 360))),
            false,
        )
        .unwrap();
        if let Some(at) = sent.filter(|at| *at >= 80_000) {
            tx.on_packet_sent(Time(at), 6, &copies[0]);
        }
        let feedback = encode_feedback_v2(
            &Feedback {
                floor: 1,
                delivered: 1,
                queue_delay_us: 77_016,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 5,
                arrivals: vec![Some(Time(60_000))],
            }),
        );
        tx.on_feedback_datagram(Time(95_000), &feedback).unwrap();
        let s = tx.start_frame(Time(100_000), 50_000).service.unwrap();
        assert!(s.queue_full() && s.queue_sampled());
        assert_eq!(s.prior_parity(), expected, "copy at {sent:?}");
    }
}

#[test]
fn only_an_arrived_older_parity_report_marks_the_encoder_sample() {
    for (seq, arrivals, expected) in [
        (5, vec![Some(Time(60_000))], true),
        (4, vec![Some(Time(60_000))], false),
        (5, vec![None], false),
        (4, vec![Some(Time(60_000)), Some(Time(61_000))], false),
    ] {
        let mut tx = awaiting_receipt();
        let input = tx.start_frame(Time(66_666), 50_000);
        let frame = ownership_key_payload(256, (640, 360));
        tx.finish_frame(Time(66_666), &input, Some(frame), false)
            .unwrap();
        let feedback = encode_feedback_v2(
            &Feedback {
                queue_delay_us: 52_383,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: seq,
                arrivals,
            }),
        );
        tx.on_feedback_datagram(Time(75_000), &feedback).unwrap();
        let job = tx.start_frame(Time(133_332), 50_000);
        let service = job.service.unwrap();
        assert_eq!(service.queue_us, 52_383);
        assert_eq!(service.prior_parity(), expected);
    }
}

#[test]
fn a_zero_queue_sample_and_an_empty_repair_report_are_distinct() {
    let mut tx = awaiting_receipt();
    let empty = encode_feedback_v2(&Feedback::default(), &[(1, 1)], None);
    for (at, feedback, observed) in [
        (65_000, packet_report(0, true, &[]), false),
        (70_000, packet_report(1, true, &[]), true),
        (75_000, empty, false),
        (80_000, packet_report(2, false, &[]), false),
        (85_000, packet_report(3, true, &[]), true),
    ] {
        tx.on_feedback_datagram(Time(at), &feedback).unwrap();
        let job = tx.start_frame(Time(at), 50_000);
        let s = job.service.unwrap();
        assert_eq!(s.queue_us, 0);
        assert_eq!(s.queue_sampled(), observed);
    }
}

fn resumed_tail() -> MediaSender {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    let earlier = tx.start_frame(Time::ZERO, 50_000);
    tx.finish_frame(Time::ZERO, &earlier, None, RefineStatus::Deferred)
        .unwrap();
    let start = Time(100_000);
    let mut job = tx.start_frame(start, 50_000);
    job.service.as_mut().unwrap().queue_us = 200_000;
    let frame = EncodedFrame {
        payload: FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 1280,
            height: 720,
        }
        .frame(&[0; 1950]),
        key: false,
        qp: Some(26),
    };
    let hint = Hint::unpack(&mut [0x81, 24]);
    let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
    pacer.push(
        tx.finish_with_hint(start, &job, Some(frame), true, hint)
            .unwrap(),
    );
    let first = tx.dispatch_ready(start, &mut pacer, true);
    assert_eq!(first.packets.len(), 1);
    tx.on_packet_sent(start, 10, &first.packets[0]);
    let later = start.plus(22_577);
    let next = tx.dispatch_ready(later, &mut pacer, true);
    tx.on_packet_sent(later, 11, &next.packets[0]);
    tx
}

#[test]
fn the_next_deferral_does_not_erase_an_earlier_frames_paced_tail() {
    let mut tx = resumed_tail();
    let now = Time(150_000);
    let next = tx.start_frame(now, 50_000);
    tx.finish_frame(now, &next, None, RefineStatus::Deferred)
        .unwrap();
    tx.on_feedback_datagram(Time(208_007), &packet_report(10, true, &[]))
        .unwrap();
    let nack = encode_feedback_v2(&Feedback::default(), &[(1, 1)], None);
    assert!(tx
        .on_feedback_datagram(Time(230_583), &nack)
        .unwrap()
        .is_empty());
    assert_eq!(
        tx.on_feedback_datagram(Time(230_584), &nack).unwrap().len(),
        1
    );
}

#[test]
fn the_receivers_assembly_deadline_excludes_the_path_round_trip() {
    let mut tx = resumed_tail();
    tx.on_feedback_datagram(Time(381_735), &packet_report(10, true, &[]))
        .unwrap();
    let nack = encode_feedback_v2(&Feedback::default(), &[(1, 1)], None);
    assert!(tx
        .on_feedback_datagram(Time(403_743), &nack)
        .unwrap()
        .is_empty());
    assert_eq!(
        tx.on_feedback_datagram(Time(404_312), &nack).unwrap().len(),
        1
    );
}

#[test]
fn a_delayed_report_cannot_extend_the_paced_tail_beyond_one_assembly_and_round_trip() {
    let mut tx = resumed_tail();
    tx.on_feedback_datagram(Time(410_000), &packet_report(10, true, &[]))
        .unwrap();
    let nack = encode_feedback_v2(&Feedback::default(), &[(1, 1)], None);
    assert!(tx
        .on_feedback_datagram(Time(422_576), &nack)
        .unwrap()
        .is_empty());
    assert_eq!(
        tx.on_feedback_datagram(Time(422_577), &nack).unwrap().len(),
        1
    );
}

#[test]
fn a_report_can_request_an_ancestor_but_measure_a_newer_frame() {
    for (base_seq, arrivals, expected) in [
        (1, vec![Some(Time(70_000))], true),
        (5, vec![Some(Time(70_000))], false),
        (6, vec![Some(Time(70_000))], false),
        (4, vec![Some(Time(70_000)), None, Some(Time(70_100))], false),
        (1, vec![None], false),
    ] {
        let mut tx = awaiting_receipt();
        let at = Time(66_666);
        let second = tx.start_frame(at, 50_000);
        let packets = tx
            .finish_frame(
                at,
                &second,
                Some(closed_service_payload(1800, false, 28)),
                true,
            )
            .unwrap();
        for (seq, packet) in (6..).zip(&packets) {
            tx.on_packet_sent(at, seq, packet);
        }
        let now = Time(105_000);
        tx.flight.report(now, &[(1, 1)], &[]);
        let report = encode_feedback_v2(
            &Feedback {
                queue_delay_us: 9857,
                ..Feedback::default()
            },
            &[(1, 2)],
            Some(&ArrivalReport { base_seq, arrivals }),
        );
        tx.on_feedback_datagram(now, &report).unwrap();
        let s = tx.start_frame(Time(133_332), 50_000).service.unwrap();
        assert_eq!(s.pending(), PendingReference::Partial);
        assert_eq!(s.partial_sample(), expected, "base_seq {base_seq}");
    }
}

pub(super) fn tail_sender(corroborated: bool) -> MediaSender {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.enable_stage_timing();
    tx.set_probe_ids(true);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    if corroborated {
        tx.network = Network::new(Box::new(crate::framecc::paired_meter()));
        tx.set_profile(Profile::WIRELESS);
    }
    let job = tx.start_frame(Time(166_665), 31_000);
    let out = tx
        .finish_frame(
            Time(178_992),
            &job,
            Some(ownership_key_payload(33_296, (1920, 1080))),
            false,
        )
        .unwrap();
    for (i, packet) in (0u32..).zip(&out) {
        let us = 178_992 + u64::from(i.saturating_sub(6)) * 1_695;
        tx.on_packet_sent(Time(us), 33 + i, packet);
    }
    tx
}

pub(super) fn advancing_report() -> Vec<u8> {
    let report = ArrivalReport {
        base_seq: 35,
        arrivals: (0..11).map(|i| Some(Time(200_000 + 1_875 * i))).collect(),
    };
    encode_feedback_v2(
        &Feedback {
            queue_delay_us: 4_109,
            ..Feedback::default()
        },
        &[(1, PROGRESS | 13), (1, 13), (1, 14)],
        Some(&report),
    )
}

#[test]
fn advancing_feedback_does_not_spend_repair_credit_on_an_uncovered_tail() {
    // 1080p30 第 6 份反馈。只覆盖到 45，46 和 47 仍在报告前沿之外。
    let mut tx = tail_sender(true);
    let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
    let batch = tx
        .on_feedback_datagram(Time(236_072), &advancing_report())
        .unwrap();
    FeedbackEffect::Network(batch).apply(&mut tx, &mut pacer);
    assert_eq!(tx.send_budget(&pacer).reserved.repair, 0);
    assert_eq!(tx.stats().retransmitted, 0);
    assert!(tx.key_pending());
    // 下一份报告确认 46、明确跳过 47。只补真实缺口，不能靠等待把帧结算。
    let after = encode_feedback_v2(
        &Feedback::default(),
        &[(1, 13), (1, 14)],
        Some(&ArrivalReport {
            base_seq: 46,
            arrivals: vec![Some(Time(221_000)), None, Some(Time(224_500))],
        }),
    );
    let batch = tx.on_feedback_datagram(Time(255_912), &after).unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].fragment, Some((1, 14)));
    assert!(tx.key_pending());
}

#[test]
fn a_closed_parity_burst_cannot_charge_the_same_queue_to_two_frames() {
    let mut tx = tail_sender(true);
    let report = |base, count| {
        encode_feedback_v2(
            &Feedback {
                floor: 1,
                delivered: 1,
                queue_delay_us: 48_767,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: base,
                arrivals: (0..count).map(|i| Some(Time(250_000 + i * 250))).collect(),
            }),
        )
    };
    tx.on_feedback_datagram(Time(315_680), &report(33, 29))
        .unwrap();
    let first = tx.start_frame(Time(333_330), 31_000);
    tx.on_feedback_datagram(Time(335_557), &report(62, 5))
        .unwrap();
    let out = tx
        .finish_frame(
            Time(343_000),
            &first,
            Some(closed_service_payload(800, false, 30)),
            false,
        )
        .unwrap();
    tx.on_packet_sent(Time(343_001), 67, &out[0]);
    let now = Time(366_663);
    let plan = tx.frame_budget_at(now);
    assert!(plan.frame.bytes > first.budget, "{plan:?} {first:?}");
    assert_eq!(
        tx.last_observation().unwrap().feedback.queue_delay_us,
        48767
    );
}

#[test]
fn a_burst_without_a_cross_checked_path_keeps_the_original_retry() {
    let mut tx = tail_sender(false);
    let scheduled = tx
        .on_feedback_datagram(Time(236_072), &advancing_report())
        .unwrap();
    assert_eq!(scheduled.len(), 2);
}

#[test]
fn an_old_burst_or_a_new_path_cannot_spend_the_previous_wait_credit() {
    let previous = |base, recv| {
        encode_feedback_v2(
            &Feedback::default(),
            &[],
            Some(&ArrivalReport {
                base_seq: base,
                arrivals: vec![recv],
            }),
        )
    };
    let older = |tx: &mut MediaSender| {
        tx.on_feedback_datagram(Time(215_000), &previous(45, Some(Time(200_000))))
            .unwrap();
        encode_feedback_v2(
            &Feedback::default(),
            &[(1, PROGRESS | 13), (1, 13), (1, 14)],
            Some(&ArrivalReport {
                base_seq: 35,
                arrivals: (0..10).map(|i| Some(Time(197_000 + i * 250))).collect(),
            }),
        )
    };
    for case in ["old", "moved", "missing", "late", "deadline"] {
        let mut tx = tail_sender(true);
        let mut report = advancing_report();
        let mut at = Time(236_072);
        match case {
            "old" => report = older(&mut tx),
            "moved" => tx.delivery_path_changed(Time(222_222)),
            "missing" => {
                tx.on_feedback_datagram(Time(215_000), &previous(33, None))
                    .unwrap();
            }
            "late" => at = Time(270_000),
            _ => tx.cfg.deadline_us = 80_000,
        }
        let scheduled = tx.on_feedback_datagram(at, &report).unwrap();
        assert_eq!(scheduled.len(), 2, "{case}");
    }
}

#[test]
fn the_repair_queue_keeps_one_return_trip_and_the_observed_backlog() {
    let mut tx = tail_sender(true);
    tx.on_feedback_datagram(Time(236_072), &advancing_report())
        .unwrap();
    let quote = tx.send_budget(&crate::pacer::Pacer::new(Time::ZERO));
    let available = tx.cfg.deadline_us - 31_000 - 4_109;
    assert_eq!(quote.repair_limit, tx.rate_bps() * available / 8_000_000);
    assert_eq!(quote.limit, Admission::rate_window(31_000, tx.rate_bps()));
}

#[test]
fn receiver_pressure_limits_only_the_next_frames_extra_allowance() {
    use crate::stage_feedback::{
        self as stage, DecodeResult, DurationUs, Envelope, Identity, Latest, Record,
    };
    for (queue, service, outcome, limited) in [
        (Some(35_000), Some(40_000), DecodeResult::Picture, true),
        (Some(35_000), Some(40_000), DecodeResult::Failed, false),
        (None, Some(40_000), DecodeResult::Picture, false),
        (Some(35_000), None, DecodeResult::Picture, false),
        (Some(0), Some(40_000), DecodeResult::Picture, false),
        (Some(35_000), Some(0), DecodeResult::Picture, false),
        (Some(35_000), Some(200_000), DecodeResult::Picture, false),
    ] {
        let mut tx = tail_sender(true);
        let id = Identity {
            frame: 1,
            reference: 1,
            header: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 1920,
                height: 1080,
            },
        };
        let record = Record::receive_done(id, outcome, None, queue, service);
        let ack = Feedback {
            floor: 1,
            delivered: 1,
            ..Feedback::default()
        };
        let body = Envelope {
            feedback: Some(encode_feedback_v2(&ack, &[], None)),
            record,
            report_age: DurationUs::measured(0),
        }
        .encode(65535)
        .unwrap();
        let before = (tx.rate_bps(), tx.fps_limits());
        let effect = tx
            .on_control_feedback(
                Time(300_000),
                stage::CONTROL_FLAG,
                &body,
                &mut Latest::default(),
            )
            .unwrap();
        assert_eq!(effect.stage, StageDisposition::Accepted);
        assert!(!tx.key_pending());
        assert_eq!(tx.frame_budget_at(Time(299_999)).burst_limit, None);
        assert_eq!(tx.frame_budget_at(Time(600_000)).burst_limit, None);
        let now = Time(310_000);
        let plan = tx.frame_budget_at(now);
        let task = tx.start_frame(now, 31_000);
        assert_eq!(task.burst_limit, limited.then_some(plan.encoder.bytes));
        if limited {
            assert_eq!(task.budget, plan.encoder.bytes);
        }
        assert_eq!(before, (tx.rate_bps(), tx.fps_limits()));
    }
}

#[test]
fn only_the_current_protected_report_can_shorten_the_recovery_window() {
    for (loss, rs, reports) in [
        (true, true, true),
        (false, false, true),
        (false, true, false),
    ] {
        let mut tx = tail_sender(true);
        let evidence = Feedback {
            queue_delay_us: 4_109,
            loss_permille: u16::from(loss),
            ..Feedback::default()
        };
        let bytes = encode_feedback_v2(
            &evidence,
            &[(1, PROGRESS | 13)],
            Some(&ArrivalReport {
                base_seq: 35,
                arrivals: (0..11).map(|i| Some(Time(200_000 + i * 1_875))).collect(),
            }),
        );
        tx.on_feedback_datagram(Time(236_072), &bytes).unwrap();
        if !rs {
            tx.set_fec(Fec::Xor);
        }
        tx.set_reports(reports);
        let grant = tx.send_budget(&crate::pacer::Pacer::new(Time::ZERO));
        assert_eq!(
            grant.repair_limit,
            tx.rate_bps() * tx.cfg.deadline_us / 8_000_000
        );
        assert_eq!(
            tx.frame_budget_at(Time(240_000)).inputs.queue_delay_us(),
            4_109
        );
    }
}

#[test]
fn an_incomplete_report_cannot_keep_extending_the_same_request() {
    let mut tx = tail_sender(true);
    let first = tx
        .on_feedback_datagram(Time(236_072), &advancing_report())
        .unwrap();
    assert!(first.is_empty());
    let next = encode_feedback_v2(&Feedback::default(), &[(1, 13)], None);
    let scheduled = tx.on_feedback_datagram(Time(237_072), &next).unwrap();
    assert_eq!(scheduled.len(), 1);
    assert_eq!(scheduled[0].fragment, Some((1, 13)));
}

#[test]
fn consume_the_dynamic_qp_cap_with_the_output_that_produced_it() {
    for (policy, hardware, discarded, limit) in [
        (ContentPolicy::DESIGN, false, false, 20),
        (ContentPolicy::DESIGN, false, true, 30),
        (ContentPolicy::DESIGN, true, false, 30),
        (ContentPolicy::OFFICE, false, false, 30),
    ] {
        let cfg = SenderConfig {
            policy,
            ..SenderConfig::default()
        };
        let mut tx = MediaSender::detached(cfg, Codec::H264);
        for i in 0..3 {
            let at = Time(i * 33_333);
            let timing = crate::video::EncodeTiming {
                qp_cap: Some(30),
                hardware,
                ..Default::default()
            };
            let mut job = tx.start_frame(at, 20_000);
            tx.set_encode_timing(900, &timing);
            if discarded {
                tx.finish_frame(at, &job, None, false).unwrap();
                job = tx.start_frame(at, 20_000);
            }
            let bytes = job.budget.max(500) * 3;
            tx.finish_frame(
                at,
                &job,
                Some(closed_service_payload(bytes, false, 30)),
                false,
            )
            .unwrap();
        }
        assert_eq!(
            tx.fps(),
            limit,
            "policy={policy:?} hw={hardware} discarded={discarded}"
        );
    }
}

#[cfg(feature = "h264-startup-refinement")]
mod startup_refinement {
    use super::*;

    fn after_refinement(qp: u8) -> (MediaSender, Vec<Outgoing>, Time) {
        refine_after_anchor(qp, true)
    }

    fn refine_after_anchor(qp: u8, overlap: bool) -> (MediaSender, Vec<Outgoing>, Time) {
        let mut tx = awaiting_receipt();
        let mut source = crate::temporal::Source::default();
        let rgb = Arc::new(Screen::new(640, 360, 0));
        source.for_frame(1, &rgb, Some(&closed_service_payload(4100, true, 51)));
        let ack = Feedback {
            floor: 1,
            delivered: 1,
            ..Feedback::default()
        };
        tx.refine = RefineStatus::Pending;
        tx.scale = ScalePolicy::full();
        if overlap {
            activity::report(&mut tx, Time(190_000), &[(1, PROGRESS | 3)]);
            assert!(tx.can_refine_pending(Time(200_000)));
        } else {
            tx.acknowledge(Time(190_000), &ack, |_| {});
        }
        let job = tx.start_frame(Time(200_000), 180_000);
        if overlap {
            tx.acknowledge(Time(210_000), &ack, |_| {});
        }
        tx.set_encode_time(150_000, false);
        let encoded = closed_service_payload(4100, false, qp);
        let hint = source.for_frame(2, &rgb, Some(&encoded));
        assert!(hint.is_some_and(Hint::same_as_previous));
        let sent = Time(350_000);
        let packets = tx
            .finish_with_hint(sent, &job, Some(encoded), true, hint)
            .unwrap();
        (tx, packets, sent)
    }

    #[test]
    fn slow_static_refinement_allows_the_original_tail_to_finish() {
        let (mut tx, packets, sent) = after_refinement(46);
        for (seq, p) in (10..).zip(&packets) {
            tx.on_packet_sent(sent.plus(u64::from(seq - 10) * 500), seq, p);
        }
        let missing = [(2, PROGRESS | 2), (2, 2)];
        let feedback = packet_report(10, true, &missing);
        let early = tx
            .on_feedback_datagram(sent.plus(200_000), &feedback)
            .unwrap();
        assert_eq!(tx.pending_frames().next().unwrap().progress.unwrap().1, 2);
        assert!(early.is_empty(), "原片还在报告范围以外");
        let late = tx
            .on_feedback_datagram(
                sent.plus(201_000),
                &encode_feedback_v2(&Feedback::default(), &missing, None),
            )
            .unwrap();
        assert_eq!(late.len(), 1);
    }

    #[test]
    fn preserve_coarse_recovery_and_price_extra_detail_against_the_queue() {
        let threshold = crate::governor::QP_QUALITY_SPENT;
        for (qp, changed) in [
            (threshold, false),
            (threshold - 1, false),
            (threshold - 1, true),
        ] {
            let (mut tx, packets, published) = after_refinement(qp);
            let mut pacer = crate::pacer::Pacer::new(published);
            pacer.push(packets);
            let at = published.plus(1);
            if changed {
                tx.screen_changed(at);
            }
            let plan = tx.frame_budget_at(at);
            assert!(plan.frame.bytes > plan.encoder.bytes);
            let next = tx.start_frame(tx.send_budget(&pacer).at(at), 180_000);
            assert_eq!(next.service.unwrap().available(next.interval_us), 0);
            let expected = if qp >= threshold || changed {
                plan.frame.bytes
            } else {
                plan.encoder.bytes
            };
            assert_eq!(next.budget, expected, "QP={qp}, changed={changed}");
        }
    }

    #[test]
    fn an_unconfirmed_raise_only_prices_one_new_tick_at_the_higher_rate() {
        let (mut tx, packets, published) = after_refinement(46);
        let mut pacer = crate::pacer::Pacer::new(published);
        pacer.push(packets);
        let at = published.plus(1);
        let mut plan = tx.frame_budget_at(at);
        let service = tx
            .start_frame(tx.send_budget(&pacer).at(at), 180_000)
            .service;
        let original = plan.inputs.link_bps;
        let bonus = plan.frame.bytes - plan.encoder.bytes;
        assert!(bonus > 0 && tx.rtt_us > 0);
        for raised in [false, true] {
            plan.inputs.link_bps = if raised { original * 2 } else { original / 2 };
            plan.encoder = plan.inputs.share(plan.encoder_interval_us);
            plan.frame = plan.inputs.share(plan.interval_us);
            let full = plan.frame.bytes;
            let split = if raised {
                plan.encoder.bytes + bonus
            } else {
                full
            };
            for (age, expected) in [(tx.rtt_us - 1, full), (tx.rtt_us, split)] {
                plan.rate_age_us = Some(age);
                assert_eq!(tx.refinement_budget(&plan, service), expected);
            }
        }
    }

    #[test]
    fn ordinary_refinement_does_not_inherit_tail_overlap_accounting() {
        let (tx, _, _) = refine_after_anchor(34, false);
        assert!(!matches!(
            tx.recent.back().unwrap().resume,
            crate::media::service::Resume::SlowRefinement(..)
        ));
    }

    #[test]
    fn one_clear_slot_is_not_a_repeatable_refinement_plan() {
        let (mut tx, packets, at) = after_refinement(34);
        let mut pacer = crate::pacer::Pacer::new(at);
        pacer.push(packets);
        let mut plan = tx.frame_budget_at(at);
        let mut quote = tx
            .start_frame(tx.send_budget(&pacer).at(at), 180_000)
            .service
            .unwrap();
        quote.link_bps = 7_562_844;
        quote.reserved_bytes = 2360;
        quote.queue_us = 20323;
        plan.frame.bytes = 27929;
        plan.encoder.bytes = 14961;
        plan.interval_us = 62219;
        assert!(quote.wire_bytes(plan.frame.bytes).unwrap() <= quote.available(plan.interval_us));
        assert!(!quote.can_repeat(27929));
        assert_eq!(tx.refinement_budget(&plan, Some(quote)), 14961);
    }

    #[test]
    fn additional_refinement_cannot_rely_on_a_rate_older_than_a_return_trip() {
        let (mut tx, _, at) = after_refinement(33);
        let mut plan = tx.frame_budget_at(at);
        for (age, expected) in [
            (Some(tx.rtt_us - 1), true),
            (Some(tx.rtt_us), false),
            (None, false),
        ] {
            plan.rate_age_us = age;
            let service = tx.service_budget(at.into(), &plan, 150).unwrap();
            assert_eq!(service.calibration_allowed(), expected);
        }
        plan.rate_age_us = Some(0);
        tx.screen_changed(at.plus(1));
        assert!(!tx
            .service_budget(at.plus(1).into(), &plan, 150)
            .unwrap()
            .calibration_allowed());
    }
}

#[test]
fn sustained_motion_reserves_the_price_of_real_frames_instead_of_waiting_for_double_cost() {
    let mut tx = MediaSender::detached(
        SenderConfig {
            fps: 360,
            policy: ContentPolicy::GAME,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    // 同一组开编快照来自 1440p360 的第 66–68 帧。每一帧都没有超过两倍预算。
    for (i, (bytes, allowance)) in [(27_966, 25_558), (25_219, 23_539), (28_582, 23_484)]
        .into_iter()
        .enumerate()
    {
        let at = Time(u64::try_from(i).unwrap() * 10_000);
        let mut job = tx.start_frame(at, 2_000);
        job.budget = allowance;
        job.rate_bps = 16_790_400;
        tx.set_encode_timing(
            7_000,
            &crate::video::EncodeTiming {
                qp_cap: Some(30),
                ..Default::default()
            },
        );
        assert_eq!(tx.fps(), 360);
        let mut frame = closed_service_payload(bytes, false, 30);
        frame.payload.resize(bytes, 0);
        tx.finish_frame(at.plus(7_000), &job, Some(frame), false)
            .unwrap();
    }
    let price = tx.governor.price().unwrap();
    assert_eq!(
        (price.bytes, price.allowance, price.affordable_fps),
        (81767, 72581, 77)
    );
    assert!(!price.backlogged);
    assert_eq!(tx.fps(), 360, "没有排队依据时不能把估价当硬上限");
}

fn motion_with_reports(fresh: bool, pressure: u32) -> MediaSender {
    motion_with_size(fresh, pressure, 28_582)
}

fn motion_with_size(fresh: bool, pressure: u32, bytes: usize) -> MediaSender {
    motion_with_limit(fresh, pressure, bytes, 30, Some(30))
}

fn motion_with_limit(
    fresh: bool,
    pressure: u32,
    bytes: usize,
    qp: u8,
    qp_cap: Option<u8>,
) -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            fps: 360,
            policy: ContentPolicy::GAME,
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_fec(Fec::Rs);
    tx.set_reports(true);
    let mut job = tx.start_frame(Time::ZERO, 50_000);
    assert_eq!(job.control.phase, control::Phase::FirstPicture);
    for id in 1..=4 {
        let key = id == 1;
        if !key {
            let at = Time(u64::from(id) * 30_000);
            tx.screen_changed(at);
            let preview = tx.frame_control(at);
            job = tx.start_frame(at, 50_000);
            assert_eq!(job.control, preview);
            assert_eq!(job.control.phase, control::Phase::Changed);
            let sample = job.service.unwrap();
            assert!(sample.queue_sampled());
            assert_eq!(sample.queue_full(), pressure >= 50_000);
            job.rate_bps = 16_790_400;
            job.budget = 23_484;
            tx.set_encode_timing(
                7000,
                &crate::video::EncodeTiming {
                    qp_cap,
                    ..Default::default()
                },
            );
        }
        let frame = closed_service_payload(if key { 512 } else { bytes }, key, qp);
        let at = job.started.plus(7000);
        let packets = tx.finish_frame(at, &job, Some(frame), false).unwrap();
        tx.on_packet_sent(at.plus(1), id, packets.first().unwrap());
        if fresh || key {
            let message = encode_feedback_v2(
                &Feedback {
                    floor: id,
                    delivered: (1 << id) - 1,
                    queue_delay_us: pressure,
                    ..Default::default()
                },
                &[],
                Some(&ArrivalReport {
                    base_seq: id,
                    arrivals: vec![Some(at.plus(10_000))],
                }),
            );
            tx.on_feedback_datagram(at.plus(20_000), &message).unwrap();
        }
    }
    tx
}

#[test]
fn format_limit_requires_real_shortfall_and_fresh_originals() {
    for (fresh, qp, expected) in [(false, 51, 360), (true, 50, 360), (true, 51, 240)] {
        let tx = motion_with_limit(fresh, 50_000, 28_582, qp, None);
        assert_eq!(tx.fps(), expected);
    }
}

#[test]
fn severe_motion_must_not_count_one_queue_report_as_three() {
    // 超过两倍时，旧的逐帧兜底也不能绕过整组反馈检查。
    let repeated = motion_with_size(false, 50_000, 47_000);
    assert_eq!(repeated.fps(), 360);
    let renewed = motion_with_size(true, 50_000, 47_000);
    assert_eq!(renewed.fps(), 240);
}

#[test]
fn sustained_motion_needs_new_queue_evidence_before_slowing_the_source() {
    let mut repeated = motion_with_reports(false, 50_000);
    assert_eq!(repeated.fps(), 360, "同一份反馈不能证明队列一直满");
    assert!(repeated.frame_control(Time(150_000)).price.is_some());
    repeated.delivery_path_changed(Time(155_000));
    assert_eq!(repeated.frame_control(Time(156_000)).price, None);
    let quiet = motion_with_reports(true, 49_999);
    assert_eq!(quiet.fps(), 360);
    assert_eq!(
        quiet
            .frame_control(Time(120_000 + crate::scale::IDLE_AFTER_US))
            .price,
        None
    );
    let congested = motion_with_reports(true, 50_000);
    assert_eq!(congested.fps(), 240, "有新反馈时一次只退一档");
}

#[test]
fn sustained_motion_never_splices_a_running_job_across_paths() {
    let mut tx = motion_with_reports(true, 0);
    for id in 0..4 {
        let at = Time(160_000 + id * 20_000);
        tx.screen_changed(at);
        let mut job = tx.start_frame(at, 50_000);
        if id == 0 {
            assert!(job.control.price.is_some());
            tx.delivery_path_changed(at.plus(1));
        }
        job.budget = 24_000;
        let frame = closed_service_payload(26_000, false, 30);
        tx.set_encode_timing(
            7000,
            &crate::video::EncodeTiming {
                qp_cap: Some(30),
                ..Default::default()
            },
        );
        tx.finish_frame(at.plus(7000), &job, Some(frame), false)
            .unwrap();
        assert_eq!(
            tx.frame_control(at.plus(8_000)).price.is_some(),
            id == 3,
            "换路后只记录完整的开编周期 {id}"
        );
    }
}

#[test]
fn only_the_matching_quiet_job_before_the_deadline_can_finish_locally() {
    let mut tx = motion_with_reports(true, 0);
    let size = (640, 360);
    let deadline = Time(200_000);
    let waiting = RefineStatus::WaitingUntil { at: deadline, size };
    tx.refine = waiting;
    let job = tx.start_frame(Time(199_999), 50_000);
    assert_eq!(job.control.phase, control::Phase::Refinement);
    assert_eq!(tx.waiting_refinement(&job, false, size), Some(waiting));
    assert!(tx.waiting_refinement(&job, true, size).is_none());
    assert!(tx.waiting_refinement(&job, false, (320, 180)).is_none());
    let before = tx.stats();
    assert!(tx
        .finish_frame(Time(199_999), &job, None, waiting)
        .unwrap()
        .is_empty());
    assert!(tx.wants_frame());
    assert_eq!(tx.stats(), before);
    let next = tx.start_frame(deadline, 50_000);
    assert_eq!(job.frame_id, next.frame_id);
    assert!(tx.waiting_refinement(&next, false, size).is_none());

    for cause in [
        RefineStatus::Pending,
        RefineStatus::Deferred,
        RefineStatus::Idle,
    ] {
        tx.refine = cause;
        assert!(tx.waiting_refinement(&job, false, size).is_none());
    }
    tx.refine = waiting;
    for phase in [
        control::Phase::Recovery,
        control::Phase::Refresh,
        control::Phase::FirstPicture,
        control::Phase::Changed,
    ] {
        let mut urgent = job.clone();
        urgent.control.phase = phase;
        assert!(tx.waiting_refinement(&urgent, false, size).is_none());
    }
}

#[test]
fn phase_separates_key_confirmation_new_input_and_background_work() {
    use control::Phase;
    let mut tx = motion_with_reports(true, 0);
    let at = Time(160_000);
    assert_eq!(tx.frame_control(at).phase, Phase::Idle);
    tx.refine = RefineStatus::Pending;
    assert_eq!(tx.frame_control(at).phase, Phase::Refinement);
    tx.set_view(Some((1920, 1080)));
    assert_eq!(tx.frame_control(at).phase, Phase::Refresh);
    tx.screen_changed(at);
    let control = tx.frame_control(at);
    assert_eq!(control.phase, Phase::Changed);
    assert_eq!(control.fps(), tx.fps());
    assert!(control.can_trim());
    let job = tx.start_frame(at, 50_000);
    assert_eq!(job.control, control);
    tx.finish_frame(
        at.plus(7000),
        &job,
        Some(closed_service_payload(18_000, true, 30)),
        false,
    )
    .unwrap();
    assert_eq!(tx.frame_control(at.plus(8000)).phase, Phase::Recovery);
    assert!(tx.frame_control(at.plus(8000)).price.is_none());
}

#[test]
fn priced_motion_retains_all_four_repairs_and_respects_an_expired_quote() {
    for (late, loss, width) in [(false, 0, 1130), (true, 0, 1162), (false, 1, 1162)] {
        let mut tx = motion_with_reports(true, 0);
        let at = Time(160_000);
        tx.screen_changed(at);
        let mut job = tx.start_frame(at, 50_000);
        job.budget = 22_000;
        job.protection.1 = loss;
        let elapsed = if late { job.interval_us } else { 1 };
        tx.set_encode_timing(
            elapsed,
            &crate::video::EncodeTiming {
                qp_cap: Some(30),
                ..Default::default()
            },
        );
        let frame = closed_service_payload(24_776, false, 30);
        let payload = frame.payload.clone();
        let packets = tx
            .finish_frame(at.plus(elapsed), &job, Some(frame), false)
            .unwrap();
        assert_eq!(packets.len(), 26);
        assert_eq!(
            packets.first().unwrap().body.len(),
            width + crate::proto::VIDEO_HEADER_LEN
        );
        let mut rx = Reassembler::new(180_000, 16);
        rx.set_fec(Fec::Rs);
        let mut restored = None;
        for (i, p) in packets.iter().enumerate().rev() {
            if matches!(i, 0 | 3 | 9 | 21) {
                continue;
            }
            let mut reader = Reader::new(&p.body);
            let packet = VideoPacket {
                header: VideoHeader::decode(&mut reader).unwrap(),
                parity: p.flags & FLAG_PARITY != 0,
                data: reader.rest().to_vec(),
            };
            if let Some(frame) = rx.push(at, packet).unwrap() {
                restored = Some(frame.data);
            }
        }
        assert_eq!(restored.as_deref(), Some(payload.as_slice()));
    }
}

#[test]
fn local_and_separate_workers_use_the_same_session_ceiling() {
    use crate::policy::presentation::{Devices, Presentation};
    let intent = Presentation {
        resolution: Resolution::bounds(160, 96).unwrap(),
        ..Presentation::default()
    };
    let plan = intent.plan(cfg(), None, Devices::default()).unwrap();
    let mut embedded = MediaSender::with_plan(plan, Box::new(HugeEncoder));
    let mut detached = MediaSender::detached_with_plan(plan, Codec::H264);
    for tx in [&mut embedded, &mut detached] {
        tx.set_view(Some((100, 56)));
        assert_eq!(tx.encode_size((320, 192)), (160, 96));
        assert_eq!(
            tx.start_frame(Time::ZERO, 50_000).control.resolution,
            intent.resolution
        );
    }
}

#[test]
fn sustained_motion_keeps_a_one_byte_quote_but_expires_on_zero_or_invalid_evidence() {
    for (stale, rate, budget) in [
        (true, 16_790_400, 22_000),
        (false, 0, 22_000),
        (false, 16_790_400, 0),
        (false, 16_790_400, 1),
        (false, 16_790_400, 24_776),
    ] {
        let mut tx = motion_with_reports(true, 0);
        let at = Time(160_000);
        tx.screen_changed(at);
        let mut job = tx.start_frame(at, 50_000);
        assert!(job.control.price.is_some());
        job.rate_stale = stale;
        job.rate_bps = rate;
        job.budget = budget;
        tx.set_encode_timing(
            1000,
            &crate::video::EncodeTiming {
                qp_cap: Some(30),
                ..Default::default()
            },
        );
        let packets = tx
            .finish_frame(
                at.plus(1000),
                &job,
                Some(closed_service_payload(24_776, false, 30)),
                false,
            )
            .unwrap();
        assert_eq!(
            packets.first().unwrap().body.len(),
            1162 + crate::proto::VIDEO_HEADER_LEN
        );
        // 一字节是有效的正数份额，仍可定价，但容不下单片补发，不能改变布局。
        let expected = if budget == 1 { job.control.price } else { None };
        assert_eq!(tx.frame_control(at.plus(1000)).price, expected);
    }
}

#[test]
fn a_motion_forecast_is_only_for_the_next_change_on_the_same_path() {
    let mut tx = motion_with_reports(true, 0);
    let now = Time(150_000);
    let idle = tx.frame_control(now);
    assert_eq!(idle.predicted_bytes, None);
    tx.screen_changed(now);
    let changed = tx.frame_control(now);
    assert_eq!(
        changed.predicted_bytes,
        Some(changed.price.unwrap().bytes / 3)
    );
    let job = tx.start_frame(now, 50_000);
    assert_eq!(job.control.predicted_bytes, changed.predicted_bytes);
    tx.delivery_path_changed(now.plus(1));
    assert_eq!(tx.frame_control(now.plus(2)).predicted_bytes, None);
}

#[test]
fn motion_forecast_does_not_price_a_view_change_or_office_input() {
    for office in [true, false] {
        let mut tx = motion_with_reports(true, 0);
        let now = Time(151_000);
        tx.screen_changed(now);
        assert!(tx.frame_control(now).predicted_bytes.is_some());
        if office {
            tx.cfg.policy = ContentPolicy::OFFICE;
        } else {
            tx.set_view(Some((1920, 1080)));
        }
        let snapshot = tx.frame_control(now);
        assert!(snapshot.price.is_some());
        assert_eq!(snapshot.predicted_bytes, None);
    }
}

fn motion_receipt(mask: u32, loss: u16, queue: u32, delay: u64) -> (MediaSender, FrameJob) {
    let mut tx = motion_with_reports(false, 0);
    let at = Time(160_000);
    tx.screen_changed(at);
    let mut job = tx.start_frame(at, 50_000);
    job.budget = 22_000;
    assert_eq!(job.service.unwrap().pending(), PendingReference::Earlier);
    assert!(job.control.predicted_bytes.is_some());
    job.service.as_mut().unwrap().link_bps = 8_000_000;
    job.interval_us = 10_000;
    let feedback = encode_feedback_v2(
        &Feedback {
            floor: 4,
            delivered: mask,
            queue_delay_us: queue,
            loss_permille: loss,
            ..Default::default()
        },
        &[],
        Some(&ArrivalReport {
            base_seq: 2,
            arrivals: vec![Some(Time(80_000)), Some(Time(110_000)), Some(Time(140_000))],
        }),
    );
    tx.on_feedback_datagram(at.plus(delay), &feedback).unwrap();
    (tx, job)
}

fn publish_motion(mut tx: MediaSender, job: FrameJob, elapsed: u64, len: usize) -> Vec<Outgoing> {
    tx.set_encode_timing(
        elapsed,
        &crate::video::EncodeTiming {
            qp_cap: Some(30),
            ..Default::default()
        },
    );
    let frame = closed_service_payload(len, false, 30);
    tx.finish_frame(job.started.plus(elapsed), &job, Some(frame), false)
        .unwrap()
}

#[test]
fn motion_settled_during_encode_can_trim_only_when_the_whole_chain_arrived() {
    // 7,376 B 加上 7 份原片头与 2 个校验恰好占用 10,000 B。
    for (mask, loss, queue, delay, elapsed, predicted, width) in [
        (15, 0, 0, 1_000, 2_000, 7_377, 1130),
        (15, 0, 0, 1_000, 2_000, 7_376, 1162),
        (15, 0, 0, 0, 2_000, 7_377, 1162),
        (13, 0, 0, 1_000, 2_000, 7_377, 1162),
        (11, 0, 0, 1_000, 2_000, 7_377, 1162),
        (15, 1, 0, 1_000, 2_000, 7_377, 1162),
        (15, 0, 7_999, 1_000, 2_000, 7_377, 1130),
        (15, 0, 8_000, 1_000, 2_000, 7_377, 1162),
        // 第 78 帧的情形。开编报价到期，只能按本轮收齐的证据再核对填充。
        (15, 0, 0, 8_000, 10_000, 7_377, 1130),
        (15, 0, 0, 10_000, 12_000, 7_377, 1130),
        (15, 0, 0, 10_000, 12_000, 7_376, 1162),
        (13, 0, 0, 10_000, 12_000, 7_377, 1162),
        (15, 1, 0, 10_000, 12_000, 7_377, 1162),
        (15, 0, 8_000, 10_000, 12_000, 7_377, 1162),
        (15, 0, 0, 10_000, 20_000, 7_377, 1162),
        (15, 0, 0, 0, 12_000, 7_377, 1162),
    ] {
        let (tx, mut job) = motion_receipt(mask, loss, queue, delay);
        job.control.predicted_bytes = Some(predicted);
        let packets = publish_motion(tx, job, elapsed, 24_776);
        assert_eq!(packets.len(), 26);
        assert_eq!(
            packets[0].body.len(),
            width + crate::proto::VIDEO_HEADER_LEN,
            "mask={mask}, loss={loss}, queue={queue}, delay={delay}, elapsed={elapsed}, predicted={predicted}"
        );
    }
}

#[test]
fn expired_motion_uses_the_current_protection_and_the_actual_wire_length() {
    // 22 个原片及 4 个校验，含外层头恰好 30,280 B。再加一字节才跨过窗口。
    for (bytes, changed, width) in [
        (24_776, false, 1162),
        (24_777, false, 1130),
        (24_777, true, 1162),
    ] {
        let (mut tx, mut job) = motion_receipt(15, 0, 0, 9_000);
        let path = tx.path_budget(job.started.plus(9_000));
        let us = (30_280_u64 * 8_000_000).div_ceil(path.rate_bps);
        assert!(us > 9_000);
        assert_eq!(path.bytes_in(us), 30_280);
        job.interval_us = us;
        job.control.predicted_bytes = Some(24_777);
        job.service.as_mut().unwrap().link_bps = path.rate_bps;
        if changed {
            tx.set_profile(Profile::CELLULAR);
            assert_ne!(job.protection.0, tx.fec_permille());
        }
        let packets = publish_motion(tx, job, us, bytes);
        assert_eq!(packets.len(), if changed { 27 } else { 26 });
        assert_eq!(
            packets[0].body.len(),
            width + crate::proto::VIDEO_HEADER_LEN
        );
    }
}

#[test]
fn expired_motion_keeps_its_tail_when_an_old_retry_is_still_unreported() {
    for (retried, width) in [(false, 1130), (true, 1162)] {
        let (mut tx, mut job) = motion_receipt(15, 0, 0, 10_000);
        job.control.predicted_bytes = Some(7_377);
        if retried {
            let mut copy = tx.recent.back().unwrap().packets[0].clone();
            copy.kind = PacketKind::Retransmit;
            tx.on_packet_sent(job.started.plus(10_001), 5, &copy);
        }
        let packets = publish_motion(tx, job, 12_000, 24_776);
        assert_eq!(
            packets[0].body.len(),
            width + crate::proto::VIDEO_HEADER_LEN
        );
    }
}

#[test]
fn motion_quote_prices_the_existing_header_once_including_a_full_last_symbol() {
    let mut tx = motion_with_reports(true, 0);
    let at = Time(160_000);
    tx.screen_changed(at);
    let mut job = tx.start_frame(at, 50_000);
    job.control.predicted_bytes = Some(1162 * 20);
    job.interval_us = 12_345;
    let quote = job.motion_quote().unwrap();
    assert_eq!(quote.originals, 1194 * 20);
    assert_eq!(quote.protected, quote.originals + 1200 * 3);
    assert_eq!(quote.available, job.link_bps * job.interval_us / 8_000_000);
    job.control.predicted_bytes = Some(1162 * 20 + 1);
    assert_eq!(
        job.motion_quote().unwrap().protected,
        quote.protected + 33 + 1200
    );
    job.control.predicted_bytes = None;
    assert!(job.motion_quote().is_none());
    job.control.predicted_bytes = Some(1);
    job.service = None;
    assert!(job.motion_quote().is_none());
}

#[test]
fn motion_supply_matches_the_source_wake_after_release_without_applying_a_second_limit() {
    let mut tx = motion_with_reports(true, 0);
    let mut start = Time(150_000);
    for _ in 0..4 {
        tx.screen_changed(start);
        let _ = tx.request_frame(start, true, false, false);
        let mut job = tx.start_frame(start, 50_000);
        job.rate_bps = 16_790_400;
        job.budget = 23_484;
        let time = crate::video::EncodeTiming {
            qp_cap: Some(30),
            ..Default::default()
        };
        tx.set_encode_timing(7_371, &time);
        let _ = tx.request_frame(start.plus(5_554), true, true, false);
        tx.finish_frame(
            start.plus(7_371),
            &job,
            Some(closed_service_payload(22_123, false, 30)),
            false,
        )
        .unwrap();
        start = start.plus(8_331);
    }
    tx.screen_changed(start);
    let preview = tx.frame_control(start);
    let supply = preview.supply.unwrap();
    assert_eq!(supply.cycles, 4);
    assert_eq!(supply.occupied_us, 7000 + 3 * 7371);
    assert_eq!(supply.next_source_us, 23000 + 3 * 960);
    assert_eq!(supply.admission_us, 0);
    assert_eq!(preview.fps(), 360);
    let mut job = tx.start_frame(start, 50_000);
    assert_eq!(job.control, preview);
    assert_eq!(supply.payload_bytes, 4 * 22123);
    job.rate_bps = 16_790_400;
    job.rate_stale = false;
    assert_eq!(job.affordable_motion_fps(), Some(94));
    job.rate_stale = true;
    assert_eq!(job.affordable_motion_fps(), None);
    job.rate_stale = false;
    job.control.supply = None;
    assert_eq!(job.affordable_motion_fps(), None);
    tx.delivery_path_changed(start.plus(1));
    tx.screen_changed(start.plus(2));
    assert!(tx.frame_control(start.plus(2)).supply.is_none());
}

#[test]
fn hardware_returns_charge_the_submitted_budget_only_to_the_frame_rate() {
    // 同一批输出、同一发布时点，只有原提交的预算不同。
    for (dispatch, submitted, hw, expected) in [
        (3_000, 10_000, true, 360),
        (10_000, 3_000, true, 240),
        (3_000, 0, true, 240),
        (3_000, 10_000, false, 240),
    ] {
        let mut tx = motion_with_reports(false, 0);
        for i in 0..3 {
            let at = Time(160_000 + i * 20_000);
            tx.screen_changed(at);
            let mut job = tx.start_frame(at, 50_000);
            job.budget = dispatch;
            tx.set_encode_timing(
                1_000,
                &crate::video::EncodeTiming {
                    hardware: hw,
                    budget_bytes: submitted,
                    ..Default::default()
                },
            );
            let frame = closed_service_payload(7_000, false, 51);
            let packets = tx
                .finish_frame(at.plus(1_000), &job, Some(frame), false)
                .unwrap();
            assert!(Traffic::packets(&packets).wire_bytes() > 7_000);
            assert_eq!(
                tx.net_limited == Some((at.plus(1_000), NetCause::FrameNearBudget)),
                dispatch == 3_000,
                "发送端看当前额度"
            );
            assert_eq!(
                tx.fps(),
                if i < 2 { 360 } else { expected },
                "第 {i} 次，发布 {dispatch}，提交 {submitted}，硬编 {hw}"
            );
        }
    }
}

fn planned_pulses(source: u16, target: u16, scene: crate::policy::Scene) -> Vec<u64> {
    use crate::policy::presentation::{Devices, Presentation};
    use std::num::NonZeroU16;

    let plan = Presentation {
        target_fps: NonZeroU16::new(target),
        ..Presentation::default()
    }
    .plan(
        SenderConfig {
            fps: u32::from(source),
            ..SenderConfig::default()
        },
        Some(scene),
        Devices {
            capture: NonZeroU16::new(source),
            ..Devices::default()
        },
    )
    .unwrap();
    let mut tx = MediaSender::detached_with_plan(plan, Codec::H264);
    tx.set_reports(true);
    let mut published = Vec::new();
    for tick in 0..u64::from(source) {
        let at = Time(tick * 1_000_000 / u64::from(source));
        tx.screen_changed(at);
        if !tx.frame_gate(at, true, false) {
            continue;
        }
        let job = tx.start_frame(at, 1_000);
        assert_eq!(job.control.ceiling_fps, u32::from(target.min(source)));
        let output = closed_service_payload(100, tick == 0, 30);
        let packets = tx
            .finish_frame(at.plus(100), &job, Some(output), false)
            .unwrap();
        tx.on_packet_sent(at.plus(101), job.frame_id, packets.first().unwrap());
        tx.on_feedback(
            at.plus(1_000),
            &Feedback {
                floor: job.frame_id,
                delivered: u32::MAX,
                ..Feedback::default()
            },
        );
        published.push(tick);
    }
    published
}

#[test]
fn planned_game_rate_keeps_the_capture_clock_separate_from_the_output_limit() {
    use crate::policy::Scene;
    for (source, target) in [
        (240, 144),
        (360, 240),
        (360, 144),
        (144, 60),
        (60, 30),
        (60, 144),
    ] {
        let ticks = planned_pulses(source, target, Scene::Game);
        let rate = u64::from(target.min(source));
        let expected: Vec<_> = (0..rate)
            .map(|slot| (slot * u64::from(source)).div_ceil(rate))
            .collect();
        assert_eq!(ticks, expected, "{source} Hz 采集，目标 {target} 帧");
    }
    // 电影沿用整拍等待，不继承游戏的相位。
    assert_eq!(planned_pulses(240, 144, Scene::Video).len(), 120);
}

#[test]
fn unaccepted_change_reclaims_input_budget_even_when_an_older_frame_was_sent() {
    for output in [None, Some(closed_service_payload(7_000, false, 30))] {
        let mut tx = motion_with_reports(true, 0);
        let at = Time(160_000);
        tx.screen_changed(at);
        let job = tx.start_frame(at, 50_000);
        let sent = output.is_some();
        let out = tx
            .finish_frame(at.plus(1_000), &job, output, RefineStatus::RetryChange)
            .unwrap();
        assert_eq!(!out.is_empty(), sent);
        assert_eq!(
            tx.frame_control(at.plus(2_000)).phase,
            control::Phase::Changed
        );
        let retry = tx.start_frame(at.plus(16_667), 50_000);
        assert_eq!(retry.control.phase, control::Phase::Changed);
        assert_eq!(retry.frame_id, job.frame_id + u32::from(sent));
        assert!(tx.waiting_refinement(&retry, false, (640, 360)).is_none());
        tx.finish_frame(
            at.plus(18_000),
            &retry,
            Some(closed_service_payload(4_000, false, 30)),
            RefineStatus::Pending,
        )
        .unwrap();
        assert_eq!(
            tx.frame_control(at.plus(19_000)).phase,
            control::Phase::Refinement
        );
    }
}

fn busy_tail_report(seq: u32, arrived: bool, missing: &[(u32, u16)]) -> Vec<u8> {
    encode_feedback_v2(
        &Feedback {
            queue_delay_us: 50_000,
            ..Feedback::default()
        },
        missing,
        Some(&ArrivalReport {
            base_seq: seq,
            arrivals: vec![arrived.then_some(Time(1_000))],
        }),
    )
}

fn idle_tail() -> MediaSender {
    let mut tx = awaiting_receipt();
    // 保留同一份发包历史，只改变末帧的来源。
    tx.recent.back_mut().unwrap().refinement = true;
    tx.refine = RefineStatus::Idle;
    tx.on_feedback_datagram(
        Time(40_000),
        &busy_tail_report(1, true, &[(1, PROGRESS | 1)]),
    )
    .unwrap();
    tx
}

#[test]
fn advancing_idle_tail_only_waits_for_the_current_contiguous_report() {
    let mut tx = idle_tail();
    let next = busy_tail_report(2, true, &[(1, PROGRESS | 2), (1, 2)]);
    assert!(tx
        .on_feedback_datagram(Time(150_000), &next)
        .unwrap()
        .is_empty());
    assert_eq!(tx.network.deferred_tail, Some(1));
    assert_eq!(
        tx.network.attempts.advancing_tail(1, Time(150_000)),
        Some(260_000)
    );
    // 同一回报或者只重复请求不能再延长。
    let copied = tx.on_feedback_datagram(Time(151_000), &next).unwrap();
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0].fragment, Some((1, 2)));
    assert_eq!(tx.network.attempts.advancing_tail(1, Time(150_000)), None);
    tx.delivery_path_changed(Time(152_000));
    assert_eq!(tx.network.deferred_tail, None);
}

#[test]
fn initial_reports_holes_and_new_input_keep_the_normal_repair_deadline() {
    for kind in 0..7 {
        let mut tx = idle_tail();
        let mut next = busy_tail_report(2, true, &[(1, PROGRESS | 2), (1, 2)]);
        match kind {
            0 => {
                tx = awaiting_receipt();
                tx.recent.back_mut().unwrap().refinement = true;
                next = busy_tail_report(1, true, &[(1, PROGRESS | 1), (1, 2)]);
            }
            1 => next = busy_tail_report(2, false, &[(1, PROGRESS | 2), (1, 2)]),
            2 => tx.screen_changed(Time(70_000)),
            3 => tx.refine = RefineStatus::Pending,
            4 => tx.recent.back_mut().unwrap().refinement = false,
            5 => next = packet_report(2, true, &[(1, PROGRESS | 2), (1, 2)]),
            _ => next = busy_tail_report(2, true, &[(1, PROGRESS | 1), (1, 2)]),
        }
        let batch = tx.on_feedback_datagram(Time(150_000), &next).unwrap();
        assert_eq!(batch.len(), 1, "case {kind}");
        assert_eq!(tx.network.deferred_tail, None);
    }
}

#[test]
fn a_matching_delivery_boundary_can_age_only_old_retry_work() {
    let mut tx = awaiting_receipt();
    // 一次补片额度只够前三片，分两轮交网。
    for pair in 0..2u16 {
        let ask = encode_feedback_v2(
            &Feedback::default(),
            &[(1, pair * 2), (1, pair * 2 + 1)],
            None,
        );
        let time = 70_000 + u64::from(pair) * 2_000;
        let copies = tx.on_feedback_datagram(Time(time), &ask).unwrap();
        assert_eq!(copies.len(), 2);
        for (seq, copy) in (6 + u32::from(pair) * 2..).zip(&copies) {
            tx.on_packet_sent(Time(time + 1000), seq, copy);
        }
    }
    let job = tx.start_frame(Time(80_000), 50_000);
    tx.finish_frame(
        Time(80_000),
        &job,
        Some(ownership_key_payload(256, (640, 360))),
        false,
    )
    .unwrap();
    let feedback = encode_feedback_v2(
        &Feedback {
            floor: 1,
            delivered: 1,
            queue_delay_us: 30_000,
            ..Feedback::default()
        },
        &[],
        Some(&ArrivalReport {
            base_seq: 6,
            arrivals: (0..4).map(|i| Some(Time(76_000 + 100 * i))).collect(),
        }),
    );
    tx.on_feedback_datagram(Time(95_000), &feedback).unwrap();
    assert!(tx.network.prior_retry(Time(80_000)));
    assert!(!tx.network.prior_retry(Time(73_000)));
    let now = Time(110_000);
    assert_eq!(tx.budget_inputs(now).prior_age_us, 0);
    tx.network.deferred_tail = Some(1);
    assert_eq!(tx.budget_inputs(Time(95_000)).prior_age_us, 0);
    let age = tx.budget_inputs(now).prior_age_us;
    assert!(age > 0 && age < 15_000, "{age}");
    let stale = Time(95_000).plus(tx.rtt_us);
    assert_eq!(tx.budget_inputs(stale).prior_age_us, 0);
    tx.delivery_path_changed(now);
    assert_eq!(tx.budget_inputs(now).prior_age_us, 0);
}
