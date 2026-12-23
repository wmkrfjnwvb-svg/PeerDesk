use super::*;
use crate::pacer::Pacer;
use crate::proto::VIDEO_HEADER_LEN;
use crate::transport::RS_PARITY_PREFIX;
use crate::video::FRAME_HEADER_LEN;

fn sender() -> MediaSender {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    tx
}

#[test]
fn protection_quote_matches_publication_including_short_columns_and_headers() {
    for n in [1, 1156, 1157, 1653, 9152, 30_000] {
        let mut tx = sender();
        let job = tx.start_frame(Time::ZERO, 50_000);
        let size = job.service.unwrap().wire_bytes(n);
        let encoded = ownership_key_payload(n + FRAME_HEADER_LEN, (1280, 720));
        let packets = tx
            .finish_frame(Time::ZERO, &job, Some(encoded), false)
            .unwrap();
        assert_eq!(size, Some(Traffic::packets(&packets).wire_bytes()), "{n}");
    }
}

#[test]
fn the_same_rate_and_mtu_can_admit_the_first_step_and_defer_the_next() {
    let mut budget = sender().start_frame(Time::ZERO, 50_000).service.unwrap();
    budget.link_bps = 128_497;
    budget.queue_us = 449;
    assert_eq!(budget.available(200_000), 3205);
    assert_eq!(budget.wire_bytes(1498), Some(2768));
    budget.queue_us = 53_169;
    assert_eq!(budget.available(200_000), 2358);
    assert_eq!(budget.wire_bytes(1653), Some(2923));
    assert_eq!(budget.wire_bytes(9152), Some(11814));
    assert_eq!(budget.wire_bytes(usize::MAX), None);
    assert_eq!(budget.available(53_168), 0);
}

#[test]
fn refinement_shares_the_queue_target_with_the_send_budget() {
    let mut budget = sender().start_frame(Time::ZERO, 50_000).service.unwrap();
    budget.queue_us = budget::QUEUE_TARGET_US - 1;
    assert!(!budget.queue_full());
    budget.queue_us += 1;
    assert!(budget.queue_full());
}

#[test]
fn a_job_owns_one_snapshot_of_all_outbound_traffic() {
    let mut tx = sender();
    let mut pacer = Pacer::new(Time::ZERO);
    let first = tx.start_frame(Time::ZERO, 50_000);
    let packets = tx
        .finish_frame(
            Time::ZERO,
            &first,
            Some(ownership_key_payload(1659, (1280, 720))),
            false,
        )
        .unwrap();
    pacer.push(packets);
    let start = tx.send_budget(&pacer).at(Time(30_000));
    let before = tx.start_frame(start, 50_000);
    let _ = pacer.dispatch(Time(40_000), u64::MAX);
    let after = tx.start_frame(tx.send_budget(&pacer).at(Time(50_000)), 50_000);
    let a = before.service.unwrap();
    let b = after.service.unwrap();
    assert_eq!(a.reserved_bytes, 2923);
    assert_eq!(b.reserved_bytes, 0);
    assert_eq!(a.available(200_000), b.available(200_000) - 2923);
    assert_eq!(a.available(1), 0);
    assert_eq!(before.started, Time(30_000));
}

#[test]
fn unrelated_codecs_and_unsuitable_packet_shapes_keep_their_existing_plan() {
    let mut tx = sender();
    tx.set_fec(Fec::Xor);
    assert!(tx.start_frame(Time::ZERO, 0).service.is_none());
    tx.set_fec(Fec::Rs);
    tx.set_max_payload(VIDEO_HEADER_LEN + RS_PARITY_PREFIX);
    assert!(tx.start_frame(Time::ZERO, 0).service.is_none());
    let mut tile = MediaSender::detached(SenderConfig::default(), Codec::Tile);
    tile.set_fec(Fec::Rs);
    assert!(tile.start_frame(Time::ZERO, 0).service.is_none());
}

#[test]
fn resuming_a_deferred_refine_does_not_accumulate_a_burst() {
    for (waiting, same, n, expected) in [
        (true, true, 9152, 1),
        (true, false, 9152, 5),
        (false, true, 9152, 5),
        (true, true, 100, 2),
    ] {
        let mut tx = sender();
        let mut pacer = Pacer::new(Time::ZERO);
        if waiting {
            let mut earlier = tx.start_frame(Time::ZERO, 50_000);
            earlier.rate_stale = true;
            tx.finish_frame(Time::ZERO, &earlier, None, RefineStatus::Deferred)
                .unwrap();
        }
        let now = Time(100_000);
        let mut job = tx.start_frame(now, 50_000);
        job.rate_stale = false;
        let service = job.service.as_mut().unwrap();
        service.link_bps = 128_497;
        service.queue_us = 104_942;
        let payload = FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 1280,
            height: 720,
        }
        .frame(&vec![0; n]);
        let encoded = EncodedFrame {
            payload,
            key: false,
            qp: Some(26),
        };
        let hint = Hint::unpack(&mut [if same { 0x81 } else { 0x80 }, 24]);
        let packets = tx
            .finish_with_hint(now, &job, Some(encoded), true, hint)
            .unwrap();
        let count = packets.len();
        pacer.push(packets);
        let first = tx.dispatch_ready(now, &mut pacer, true);
        assert_eq!(first.packets.len(), expected, "{waiting} {same} {n}");
        let rest = tx.dispatch_ready(now, &mut pacer, true);
        assert!(rest.packets.is_empty());
        assert_eq!(
            pacer.reserved().wire_bytes() + Traffic::packets(&first.packets).wire_bytes(),
            if n == 9152 { 11814 } else { 282 }
        );
        assert_eq!(first.credit.queued_packets, count);
    }
}

#[test]
fn waiting_for_stillness_is_not_a_service_refusal() {
    let mut tx = sender();
    let mut job = tx.start_frame(Time(4_099_959), 50_000);
    job.rate_stale = true;
    tx.finish_frame(Time(4_099_959), &job, None, true).unwrap();
    assert!(!tx.deferred);
}

#[test]
fn unrelated_traffic_cannot_use_the_one_time_resume_limit() {
    use crate::media::service::Resume;
    let mut tx = activity::awaiting_receipt();
    assert!(!tx.start_resume(Some(1)));
    tx.recent.back_mut().unwrap().resume = Resume::Published;
    assert!(!tx.start_resume(None));
    assert!(!tx.start_resume(Some(8)));
    assert!(tx.start_resume(Some(1)));
    assert!(!tx.start_resume(Some(1)));
}

#[test]
fn queued_and_dispatched_repairs_have_distinct_service_times() {
    use super::activity::awaiting_receipt;
    let mut tx = awaiting_receipt();
    let ask = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
    let approved = tx.on_feedback_datagram(Time(70_000), &ask).unwrap();
    let snapshot = |tx: &MediaSender| tx.network.attempts.retries(1).collect::<Vec<_>>();
    assert_eq!(snapshot(&tx), vec![None]);
    tx.on_packet_sent(Time(75_000), 10, approved.first().unwrap());
    assert_eq!(snapshot(&tx), vec![Some(Time(75_000))]);
}

#[test]
fn last_interval_pays_for_a_complete_retry_without_releasing_reference_credit() {
    for (queue, same, sample, bps, saved) in [
        (120_225, true, true, 321_365, 248),
        (100_000, true, true, 235_920, 248),
        (99_999, true, true, 321_365, 0),
        (120_225, false, true, 321_365, 0),
        (120_225, true, false, 321_365, 0),
        (100_000, true, true, 235_919, 0),
    ] {
        let mut tx = activity::awaiting_receipt();
        let feedback = encode_feedback_v2(
            &Feedback {
                queue_delay_us: queue,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 1,
                arrivals: vec![sample.then_some(Time(40_000))],
            }),
        );
        let now = Time(180_000);
        tx.on_feedback_datagram(now, &feedback).unwrap();
        let mut job = tx.start_frame(now, 50_000);
        job.interval_us = 100_000;
        job.budget = 803;
        let service = job.service.as_mut().unwrap();
        service.link_bps = bps;
        let quoted = service.wire_bytes(1679).unwrap();
        let frame = closed_service_payload(1685, false, 17);
        let hint = Hint::unpack(&mut [if same { 0x81 } else { 0x80 }, 24]);
        let packets = tx
            .finish_with_hint(now, &job, Some(frame), true, hint)
            .unwrap();
        assert_eq!(packets.len(), 3);
        let actual = Traffic::packets(&packets).wire_bytes();
        assert_eq!(quoted - actual, saved, "{queue} {same} {sample} {bps}");
        let tail = Traffic::packets(&packets[1..2]).wire_bytes();
        assert_eq!(actual + tail, quoted + 555);
        assert!(tail <= 803);
        let charged = tx.flight.recent_bytes(now, job.interval_us);
        assert_eq!(charged.reference, saved);
        assert_eq!(charged.body + charged.reference, quoted - 3 * 20);
    }
}

#[test]
fn a_longer_tail_cannot_spend_more_than_the_saved_parity() {
    use super::protection::retry_width;
    // 三个原片。只有一个校验时，尾片增长量是节省量的两倍。
    assert_eq!(retry_width(2500, 1162, 150, 1200), 1162);
    assert_eq!(retry_width(2500, 1162, 500, 1200), 834);
    assert_eq!(retry_width(2500, 1162, 500, 632), 950);
    assert_eq!(retry_width(2500, 1162, 500, 32), 1162);
    assert_eq!(retry_width(1162, 1162, 500, 1200), 1162);
    assert_eq!(retry_width(1200, 1162, 0, 1200), 1162);
    for len in 1163_usize..=3486 {
        for share in [0, 32, 534, 803, 1200, usize::MAX] {
            for ratio in [150, 500, 1000] {
                let original = 1162;
                let k = len.div_ceil(original);
                let m = crate::transport::rs_count(k, ratio);
                let width = retry_width(len, original, ratio, share);
                assert_eq!(len.div_ceil(width), k);
                let before = len - original * (k - 1);
                let after = len - width * (k - 1);
                assert!(after + 32 <= share || width == original);
                assert!(width * m + after <= original * m + before);
            }
        }
    }
}

#[test]
fn pricing_two_refinements_charges_the_queue_once_and_fec_twice() {
    let mut s = sender().start_frame(Time::ZERO, 50_000).service.unwrap();
    s.link_bps = 415_133;
    s.encoder_interval_us = 66_666;
    s.queue_us = 50_567;
    assert_eq!(s.wire_bytes(1176), Some(2446));
    assert_eq!(s.available(133_332), 4294);
    assert!(!s.can_repeat(1176));
    s.link_bps = 321_365;
    s.encoder_interval_us = 100_000;
    s.queue_us = 55_740;
    assert_eq!(s.wire_bytes(1394), Some(2664));
    assert_eq!(s.available(200_000), 5795);
    s.reserved_bytes = 467;
    assert!(s.can_repeat(1394));
    s.reserved_bytes += 1;
    assert!(!s.can_repeat(1394));
    assert!(!s.can_repeat(u64::MAX));
}

#[test]
fn the_oldest_unsettled_reference_keeps_its_repair_layout() {
    let mut tx = activity::awaiting_receipt();
    let at = Time(60_000);
    let second = tx.start_frame(at, 50_000);
    tx.finish_frame(
        at,
        &second,
        Some(closed_service_payload(1600, false, 30)),
        true,
    )
    .unwrap();
    let mut snapshot = |floor| {
        let report = encode_feedback_v2(
            &Feedback {
                floor,
                delivered: u32::from(floor > 0),
                queue_delay_us: 153_427,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 1 + floor,
                arrivals: vec![Some(Time(70_000))],
            }),
        );
        let now = Time(120_000 + u64::from(floor));
        tx.on_feedback_datagram(now, &report).unwrap();
        let mut job = tx.start_frame(now, 50_000);
        job.interval_us = 66_666;
        job.budget = 706;
        job.service.as_mut().unwrap().link_bps = 423_763;
        job
    };
    let backlog = snapshot(0);
    let previous = snapshot(1);
    let drained = snapshot(2);
    assert_eq!(
        backlog.service.unwrap().pending(),
        PendingReference::Earlier
    );
    assert_eq!(
        previous.service.unwrap().pending(),
        PendingReference::Previous
    );
    assert_eq!(
        drained.service.unwrap().pending(),
        PendingReference::Drained
    );
    assert!(!drained.service.unwrap().idle());
    let width = |job: &FrameJob| job.service.unwrap().refine_width(1202, 1162, job);
    assert_eq!(width(&backlog), 1162);
    assert_eq!(width(&previous), 601);
}

#[test]
fn older_references_only_reduce_unfunded_parity_after_all_originals_fit() {
    for (available, progress, request, saved) in [
        (1765, false, false, 0),
        (1766, false, false, 103),
        (2059, false, false, 103),
        (2059, true, false, 0),
        (2059, false, true, 0),
        (2965, false, false, 103),
        (2966, false, false, 0),
    ] {
        let mut tx = activity::awaiting_receipt();
        let second = tx.start_frame(Time(60_000), 50_000);
        tx.finish_frame(
            Time(60_000),
            &second,
            Some(closed_service_payload(1600, false, 30)),
            true,
        )
        .unwrap();
        let report = encode_feedback_v2(
            &Feedback {
                queue_delay_us: 150_000,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 1,
                arrivals: vec![Some(Time(70_000))],
            }),
        );
        let now = Time(120_000);
        tx.on_feedback_datagram(now, &report).unwrap();
        tx.flight.report(
            now,
            if progress { &[(1, 1)] } else { &[] },
            if request { &[(1, 1)] } else { &[] },
        );
        let mut job = tx.start_frame(now, 50_000);
        job.interval_us = 66_666;
        job.budget = 675;
        let service = job.service.as_mut().unwrap();
        service.link_bps = available * 160;
        assert_eq!(service.available(200_000), available);
        assert_eq!(service.wire_bytes(1696), Some(2966));
        tx.finish_frame(now, &job, None, RefineStatus::Deferred)
            .unwrap();
        let frame = closed_service_payload(1702, false, 17);
        let hint = Hint::unpack(&mut [0x81, 24]);
        let packets = tx
            .finish_with_hint(now, &job, Some(frame), true, hint)
            .unwrap();
        assert_eq!(packets.len(), 3);
        let actual = Traffic::packets(&packets).wire_bytes();
        assert_eq!(tx.start_resume(Some(job.frame_id)), available < 2966);
        assert_eq!(2966 - actual, saved, "{available} {progress} {request}");
        assert_eq!(
            actual + Traffic::packets(&packets[1..2]).wire_bytes(),
            2966 + 572
        );
        assert_eq!(
            tx.flight.recent_bytes(now, job.interval_us).reference,
            saved
        );
    }
}

#[test]
fn identical_pixels_do_not_turn_an_input_job_into_background_refinement() {
    for (input_at_start, parity) in [(true, 1200), (false, 638)] {
        let mut tx = activity::awaiting_receipt();
        let feedback = encode_feedback_v2(
            &Feedback {
                floor: 1,
                delivered: 1,
                queue_delay_us: 7000,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 1,
                arrivals: vec![Some(Time(40_000))],
            }),
        );
        let now = Time(200_000);
        tx.on_feedback_datagram(now, &feedback).unwrap();
        if input_at_start {
            tx.screen_changed(now);
        }
        let mut job = tx.start_frame(now, 50_000);
        job.interval_us = 200_000;
        job.budget = 15_889;
        job.service.as_mut().unwrap().link_bps = 923_876;
        // 异步编码期间发生的下一次输入属于后续任务。
        tx.screen_changed(Time(201_000));
        let hint = Hint::unpack(&mut [0x81, 46]);
        let packets = tx
            .finish_with_hint(
                Time(202_000),
                &job,
                Some(closed_service_payload(1199, false, 23)),
                true,
                hint,
            )
            .unwrap();
        assert_eq!(packets.len(), 3);
        assert_eq!(Traffic::packets(&packets[..2]).wire_bytes(), 1263);
        assert_eq!(Traffic::packets(&packets[2..]).wire_bytes(), parity);
    }
}

#[test]
fn an_expired_fec_quote_does_not_clear_a_deferred_frames_resume_limit() {
    let mut tx = sender();
    let earlier = tx.start_frame(Time::ZERO, 50_000);
    tx.finish_frame(Time::ZERO, &earlier, None, RefineStatus::Deferred)
        .unwrap();
    let now = Time(100_000);
    let mut job = tx.start_frame(now, 50_000);
    job.service.as_mut().unwrap().link_bps = 128_497;
    tx.on_feedback(
        now.plus(1),
        &Feedback {
            loss_permille: 500,
            ..Feedback::default()
        },
    );
    assert!(tx.fec_permille() > job.protection.0);
    let published = now.plus(job.interval_us);
    let packets = tx
        .finish_with_hint(
            published,
            &job,
            Some(closed_service_payload(9158, false, 26)),
            true,
            Hint::unpack(&mut [0x81, 24]),
        )
        .unwrap();
    let mut pacer = Pacer::new(published);
    pacer.push(packets);
    assert_eq!(
        tx.dispatch_ready(published, &mut pacer, true).packets.len(),
        1
    );
}

#[test]
fn the_same_queue_reading_in_a_new_report_counts_as_fresh_evidence() {
    let mut tx = activity::awaiting_receipt();
    let report = |seq| {
        encode_feedback_v2(
            &Feedback {
                floor: 1,
                delivered: 1,
                queue_delay_us: 77_749,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: seq,
                arrivals: vec![Some(Time(40_000))],
            }),
        )
    };
    tx.on_feedback_datagram(Time(180_000), &report(1)).unwrap();
    let job = tx.start_frame(Time(200_000), 50_000);
    assert!(!job.service.unwrap().covers_growth(1056, 678, 491));
    let packets = tx
        .finish_frame(
            Time(201_000),
            &job,
            Some(closed_service_payload(684, false, 23)),
            true,
        )
        .unwrap();
    tx.on_packet_sent(Time(202_000), 10, &packets[0]);
    let quote = |tx: &mut MediaSender, now| tx.start_frame(Time(now), 50_000).service.unwrap();
    let old = quote(&mut tx, 250_000);
    assert_eq!(old.pending(), PendingReference::Previous);
    assert!(old.covers_growth(1056, 678, 491));
    assert_eq!(old.wire_bytes(1056), Some(2194));
    assert_eq!(old.wire_bytes(1180), Some(2450));
    assert!(old.covers_growth(1056, 1180, 256));
    assert!(!old.covers_growth(1056, 1180, 255));
    assert!(!old.covers_growth(558, 1176, 691));
    assert!(!old.covers_growth(1056, u64::MAX, 491));
    tx.on_feedback_datagram(Time(251_000), &report(10)).unwrap();
    let new = quote(&mut tx, 252_000);
    assert_eq!(old.queue_us, new.queue_us);
    assert!(new.queue_sampled());
    assert!(!new.covers_growth(1056, 678, 491));
    // 上轮的校验晚报。队列读数相同，不能把它归给本轮已经发出的原片。
    tx.on_feedback_datagram(Time(253_000), &report(5)).unwrap();
    let parity = quote(&mut tx, 254_000);
    assert!(parity.prior_parity());
    assert!(parity.covers_growth(1056, 1238, 491));
    assert!(!parity.covers_growth(1056, 1562, 491));
}

#[test]
fn acknowledging_a_frame_does_not_account_for_its_in_flight_copies() {
    for sent in [false, true] {
        let mut tx = activity::awaiting_receipt();
        let ask = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
        let copies = tx.on_feedback_datagram(Time(70_000), &ask).unwrap();
        if sent {
            tx.on_packet_sent(Time(75_000), 10, &copies[0]);
        }
        let mut width = |seq, at| {
            let feedback = encode_feedback_v2(
                &Feedback {
                    floor: 1,
                    delivered: 1,
                    queue_delay_us: 108_058,
                    ..Feedback::default()
                },
                &[],
                Some(&ArrivalReport {
                    base_seq: seq,
                    arrivals: vec![Some(Time(at - 10_000))],
                }),
            );
            tx.on_feedback_datagram(Time(at), &feedback).unwrap();
            let mut job = tx.start_frame(Time(at), 50_000);
            job.interval_us = 100_000;
            job.budget = 735;
            job.service.as_mut().unwrap().link_bps = 294_296;
            let mut service = job.service.unwrap();
            assert_eq!(service.pending(), PendingReference::Drained);
            assert_eq!(service.available(200_000), 3382);
            // 保持实际报告的排队时长。普通布局正好 3003 B，少一个字节就不能改列。
            let quoted = service.wire_bytes(1733).unwrap();
            assert_eq!(quoted, 3003);
            service.reserved_bytes = 380;
            assert_eq!(service.refine_width(1739, 1162, &job), 1162);
            service.reserved_bytes -= 1;
            assert_eq!(service.available(200_000), quoted);
            service.refine_width(1739, 1162, &job)
        };
        assert_eq!(width(1, 150_000), if sent { 1162 } else { 1036 });
        if sent {
            assert_eq!(width(10, 165_000), 1036);
        }
    }
}

fn quoted_sender() -> MediaSender {
    let mut tx = sender();
    let mut job = tx.start_frame(Time(100), 50_000);
    job.link_bps = 480_000;
    tx.finish_frame(Time(101), &job, None, RefineStatus::WaitingForRate(500_000))
        .unwrap();
    assert!(!tx.wants_frame());
    assert_eq!(tx.refine_rate, Some((Time(100), 500_000)));
    tx
}

fn report_clean_rate(tx: &mut MediaSender) {
    tx.on_feedback(
        Time(IDLE_PROBE_FIRST_US + 300),
        &Feedback {
            recv_bytes_per_s: 1_000_000,
            ..Feedback::default()
        },
    );
}

#[test]
fn one_new_budget_can_restart_at_most_one_refine() {
    let mut tx = quoted_sender();
    assert!(!tx.can_retry_refine(Time(200)));
    report_clean_rate(&mut tx);
    assert!(
        tx.can_retry_refine(Time(IDLE_PROBE_FIRST_US + 301)),
        "{:?} {:?}",
        tx.network.rate_age_us(Time(IDLE_PROBE_FIRST_US + 301)),
        tx.budget_inputs(Time(IDLE_PROBE_FIRST_US + 301))
    );
    assert!(tx.wants_frame());
    assert!(!tx.can_retry_refine(Time(
        IDLE_PROBE_FIRST_US + 301 + tx.cfg.policy.rate_stale_after_us
    )));
    let job = tx.start_frame(Time(IDLE_PROBE_FIRST_US + 302), 50_000);
    assert!(job.retry_refine);
    tx.finish_frame(
        Time(IDLE_PROBE_FIRST_US + 303),
        &job,
        None,
        RefineStatus::WaitingForRate(job.link_bps + 1),
    )
    .unwrap();
    assert_eq!(tx.refine_rate, None);
    assert!(!tx.wants_frame());
}

#[test]
fn a_screen_path_or_view_change_invalidates_the_quote_even_during_encoding() {
    for change in 0..3 {
        for before in [true, false] {
            let mut tx = sender();
            let mut job = tx.start_frame(Time(100), 50_000);
            job.link_bps = 480_000;
            let cancel = |tx: &mut MediaSender| match change {
                0 => tx.screen_changed(Time(104)),
                1 => tx.delivery_path_changed(Time(104)),
                _ => tx.set_view(Some((800, 600))),
            };
            if before {
                cancel(&mut tx);
            }
            tx.finish_frame(
                Time(if before { 105 } else { 102 }),
                &job,
                None,
                RefineStatus::WaitingForRate(500_000),
            )
            .unwrap();
            if !before {
                cancel(&mut tx);
            }
            report_clean_rate(&mut tx);
            assert_eq!(tx.refine_rate, None);
            assert!(
                !tx.start_frame(Time(IDLE_PROBE_FIRST_US + 310), 50_000)
                    .retry_refine
            );
        }
    }
}

#[test]
fn new_feedback_with_loss_or_a_full_queue_cannot_resume() {
    for (loss_permille, queue_delay_us) in [(1, 0), (0, 50_000)] {
        let mut tx = quoted_sender();
        tx.on_feedback(
            Time(IDLE_PROBE_FIRST_US + 300),
            &Feedback {
                recv_bytes_per_s: 1_000_000,
                loss_permille,
                queue_delay_us,
                ..Feedback::default()
            },
        );
        assert!(!tx.can_retry_refine(Time(IDLE_PROBE_FIRST_US + 310)));
    }
}

#[test]
fn a_pre_idle_ack_cannot_resume_during_a_brief_pause_or_later_by_aging() {
    let mut tx = quoted_sender();
    tx.on_feedback(
        Time(33_433),
        &Feedback {
            recv_bytes_per_s: 1_000_000,
            ..Feedback::default()
        },
    );
    assert_eq!(tx.network.rate_age_us(Time(33_433)), Some(0));
    assert!(!tx.can_retry_refine(Time(33_433)));
    let almost = Time(IDLE_PROBE_FIRST_US + 99);
    tx.on_feedback(
        almost,
        &Feedback {
            recv_bytes_per_s: 1_000_000,
            ..Feedback::default()
        },
    );
    assert!(!tx.can_retry_refine(almost.plus(1)));
    tx.on_feedback(
        almost.plus(1),
        &Feedback {
            recv_bytes_per_s: 1_000_000,
            ..Feedback::default()
        },
    );
    assert!(tx.can_retry_refine(almost.plus(2)));
}

#[test]
fn repricing_cannot_change_pacing_or_tag_foreground_work() {
    use crate::media::service::Resume;
    let mut tx = sender();
    let mut job = tx.start_frame(Time(100_000), 50_000);
    assert_eq!(Resume::published(&job, true, false, 80), Resume::Normal);
    job.retry_refine = true;
    assert_eq!(Resume::published(&job, false, false, 80), Resume::Normal);
    assert_eq!(Resume::published(&job, true, false, 80), Resume::Repriced);
    assert_eq!(
        Resume::published(&job, true, true, u64::MAX),
        Resume::Published
    );
    let mut tx = activity::awaiting_receipt();
    tx.recent.back_mut().unwrap().resume = Resume::Repriced;
    assert!(!tx.start_resume(Some(1)));
}
