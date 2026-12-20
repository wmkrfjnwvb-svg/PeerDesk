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
fn office_repairs_follow_packet_evidence_not_an_uncovered_suffix() {
    for (arrived, progress, expected) in [(true, 1, 0), (false, 1, 2), (true, 2, 1)] {
        let mut tx = awaiting_receipt();
        assert!(tx.enable_office_motion());
        let requests = [(1, PROGRESS | progress), (1, 0), (1, 1)];
        let first = packet_report(1, arrived, &requests);
        let batch = tx.on_feedback_datagram(Time(70_000), &first).unwrap();
        assert_eq!(batch.len(), expected);
        assert!(tx.key_pending());
        if expected == 0 {
            // 无新签收，重复进度不能续等，哪怕同一片仍在报告前沿外。
            let stalled = encode_feedback_v2(&Feedback::default(), &requests, None);
            let retry = tx.on_feedback_datagram(Time(90_000), &stalled).unwrap();
            assert_eq!(retry.len(), 1);
            assert_eq!(retry[0].fragment, Some((1, 1)));
        }
    }
}

#[test]
fn office_progress_requires_a_clean_report_and_cannot_hide_a_lost_tail() {
    for (loss, gap) in [(1, false), (0, true), (0, false)] {
        let mut tx = awaiting_receipt();
        assert!(tx.enable_office_motion());
        let report = |seq: u32| {
            encode_feedback_v2(
                &Feedback {
                    loss_permille: loss,
                    ..Feedback::default()
                },
                &[(1, PROGRESS | u16::try_from(seq).unwrap()), (1, 3)],
                Some(&ArrivalReport {
                    base_seq: seq - u32::from(gap),
                    arrivals: if gap {
                        vec![None, Some(Time(10_000))]
                    } else {
                        vec![Some(Time(u64::from(seq) * 10_000))]
                    },
                }),
            )
        };
        let batch = tx.on_feedback_datagram(Time(70_000), &report(1)).unwrap();
        if loss != 0 || gap {
            assert_eq!(batch.len(), 1);
        } else {
            assert!(batch.is_empty());
            assert!(tx
                .on_feedback_datagram(Time(90_000), &report(2))
                .unwrap()
                .is_empty());
            let stalled =
                encode_feedback_v2(&Feedback::default(), &[(1, PROGRESS | 2), (1, 3)], None);
            let retry = tx.on_feedback_datagram(Time(110_000), &stalled).unwrap();
            assert_eq!(retry.len(), 1);
            assert_eq!(retry[0].fragment, Some((1, 3)));
        }
    }
}

#[test]
fn office_prefix_cannot_consume_the_last_repair_opportunity() {
    let mut tx = awaiting_receipt();
    assert!(tx.enable_office_motion());
    let first = packet_report(1, true, &[(1, PROGRESS | 1), (1, 1)]);
    let retry = tx
        .on_feedback_datagram(Time(tx.cfg.deadline_us - 1), &first)
        .unwrap();
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].fragment, Some((1, 1)));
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
