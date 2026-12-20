//! 复用受损首图的真实协议前缀。后续为构造的时序，不声称测过像素或仿真链路。
use super::*;
use crate::scale::{FULL_PERMILLE, IDLE_AFTER_US, START_PERMILLE};

fn receipt(sender: &mut MediaSender, at: u64, report: Option<&ArrivalReport>) {
    let ack = Feedback {
        floor: 4,
        delivered: 15,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], report);
    sender.on_feedback_datagram(Time(at), &body).unwrap();
}

fn successor(gap: u64) -> MediaSender {
    let mut sender = closed_service_worst_through_partial_report();
    let job = sender.start_frame(Time(333_330), 51_000);
    assert_eq!((job.frame_id, job.scale_permille), (4, START_PERMILLE));
    let packets = sender
        .finish_frame(
            Time(333_330),
            &job,
            Some(closed_service_payload(10_316, false, 30)),
            true,
        )
        .unwrap();
    let mut report = ArrivalReport {
        base_seq: 22,
        arrivals: Vec::new(),
    };
    for (i, packet) in (0u32..).zip(packets.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        sender.on_packet_sent(Time(333_330 + u64::from(i) * gap), 22 + i, packet);
        report
            .arrivals
            .push(Some(Time(370_000 + u64::from(i) * 1_000)));
    }
    assert_eq!(report.arrivals.len(), 9);
    receipt(&mut sender, 405_437, Some(&report));
    let measured = sender.take_measures();
    assert_eq!(measured.len(), 1);
    assert_eq!(measured[0].verdict, crate::record::MeasureVerdict::AtLeast);
    assert_eq!(measured[0].arrived, 9);
    sender
}

#[test]
fn repaired_key_waits_for_a_real_pause_even_after_an_independent_bound() {
    let mut sender = successor(1_200);
    assert_eq!(
        sender.start_frame(Time(433_329), 51_000).scale_permille,
        START_PERMILLE
    );
    receipt(&mut sender, IDLE_AFTER_US - 1, None);
    assert_eq!(sender.scale.permille(), START_PERMILLE);
    receipt(&mut sender, IDLE_AFTER_US, None);
    assert_eq!(sender.scale.permille(), FULL_PERMILLE);
}

#[test]
fn activity_postpones_a_repaired_key_and_control_acks_do_not_renew_the_bound() {
    let mut sender = successor(1_200);
    sender.screen_changed(Time(425_000));
    receipt(&mut sender, IDLE_AFTER_US, None);
    assert_eq!(
        sender
            .start_frame(Time(IDLE_AFTER_US), 51_000)
            .scale_permille,
        START_PERMILLE
    );
    let expiry = 333_330 + 8 * 1_200 + ContentPolicy::OFFICE.rate_stale_after_us;
    receipt(&mut sender, expiry + 1, None);
    assert_eq!(sender.scale.permille(), START_PERMILLE);
}

#[test]
fn planned_pace_cannot_reopen_a_repaired_key_even_when_idle() {
    let mut sender = successor(0);
    receipt(&mut sender, IDLE_AFTER_US, None);
    assert_eq!(sender.scale.permille(), START_PERMILLE);
}

#[test]
fn late_wide_frame_does_not_overwrite_a_newer_narrow_sample() {
    let mut cc = crate::framecc::FrameCc::new(Profile::WIRELESS, 20_000_000, 100_000, 30_000_000);
    ownership_reported_frame(&mut cc, 1, 20, (0, 480), (20_000, 400), 40_000);
    // 发送顺序 1、2、3，只有回程上第 2 帧的报告比第 3 帧晚。
    let mut delayed = Vec::new();
    for i in 0..20u32 {
        let sent = SentPacket {
            seq: 200 + i,
            send_time: Time(50_000 + u64::from(i) * 480),
            size: 1_200,
            kind: PacketKind::Media,
            frame: Some(2),
        };
        cc.on_sent(sent.send_time, &sent);
        cc.on_frame_packet_count(2, std::num::NonZeroU32::new(20).unwrap());
        delayed.push(crate::cc::report::PacketResult {
            sent,
            recv_time: Some(Time(70_000 + u64::from(i) * 400)),
        });
    }
    ownership_reported_frame(&mut cc, 3, 5, (100_000, 20), (120_000, 40_000), 300_000);
    cc.on_report(Time(310_000), &delayed, 51_000);
    let late = cc.take_measures()[0];
    assert_eq!(late.verdict, crate::record::MeasureVerdict::AtLeast);
    let mut sender = ownership_sender_with_completed_key(cc, (640, 360), 3, 350_000, 600_000);
    assert_eq!(
        sender.start_frame(Time(633_327), 51_000).scale_permille,
        START_PERMILLE
    );
}

#[test]
fn new_bottleneck_in_the_idle_ack_revokes_the_old_bound_before_upgrading() {
    let mut sender = successor(1_200);
    let at = Time(433_329);
    let job = sender.start_frame(at, 51_000);
    let packets = sender
        .finish_frame(
            at,
            &job,
            Some(closed_service_payload(5_148, false, 40)),
            false,
        )
        .unwrap();
    let mut report = ArrivalReport {
        base_seq: 31,
        arrivals: Vec::new(),
    };
    for (i, packet) in (0u32..).zip(packets.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        sender.on_packet_sent(at, 31 + i, packet);
        report
            .arrivals
            .push(Some(Time(460_000 + u64::from(i) * 35_000)));
    }
    let ack = Feedback {
        floor: 5,
        delivered: 31,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], Some(&report));
    sender.on_feedback_datagram(Time(650_000), &body).unwrap();
    let measured = sender.take_measures();
    assert_eq!(measured[0].verdict, crate::record::MeasureVerdict::Capacity);
    assert!(measured[0].sample_bps < 599_040);
    assert!(sender.rate_bps() > 599_040);
    assert_eq!(sender.scale.permille(), START_PERMILLE);
}

// 第 4 帧证明了下界。第 5 帧很小，收包不足一次调速测量。
// 同一份反馈越过静止时限，能否借用之前的下界取决于有无更新的原片缺口。
fn after_small_frame(missing: bool) -> MediaSender {
    let mut sender = successor(1_200);
    let at = Time(433_329);
    let job = sender.start_frame(at, 51_000);
    let packets = sender
        .finish_frame(
            at,
            &job,
            Some(closed_service_payload(
                if missing { 2_913 } else { 1_713 },
                false,
                40,
            )),
            true,
        )
        .unwrap();
    for (i, packet) in (0u32..).zip(packets.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        sender.on_packet_sent(at, 31 + i, packet);
    }
    let report = ArrivalReport {
        base_seq: 31,
        arrivals: if missing {
            vec![Some(Time(470_000)), None, Some(Time(470_750))]
        } else {
            vec![Some(Time(470_000)), Some(Time(470_750))]
        },
    };
    let ack = Feedback {
        floor: 5,
        delivered: 31,
        loss_permille: 250,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], Some(&report));
    sender
        .on_feedback_datagram(Time(IDLE_AFTER_US), &body)
        .unwrap();
    let measured = sender.take_measures();
    assert_eq!(measured.len(), 1);
    assert_eq!(measured[0].arrived, 2);
    assert_eq!(
        measured[0].verdict,
        crate::record::MeasureVerdict::Unused(crate::record::UnusedWhy::TooSmall)
    );
    sender
}

#[test]
fn missing_original_revokes_before_idle_even_without_a_rate_sample() {
    let mut sender = after_small_frame(true);
    assert_eq!(sender.scale.permille(), START_PERMILLE);
    let body = encode_feedback_v2(
        &Feedback {
            floor: 5,
            delivered: 31,
            ..Feedback::default()
        },
        &[],
        None,
    );
    sender.on_feedback_datagram(Time(510_000), &body).unwrap();
    assert_eq!(sender.scale.permille(), START_PERMILLE);
}

#[test]
fn aggregate_loss_without_a_missing_original_does_not_cancel_the_bound() {
    let sender = after_small_frame(false);
    assert_eq!(sender.scale.permille(), FULL_PERMILLE);
}

// 按交网顺序构造两帧。完整的九片给出独立下界，另一帧只有一片且未到。
// 调换报告顺序或合并回执，都不能把反馈到达顺序当成交网顺序。
fn two_frames(first_complete: bool, joined: bool) -> MediaSender {
    let mut sender = closed_service_worst_through_partial_report();
    let mut reports = Vec::new();
    let mut seq = 22;
    for frame in 4..=5 {
        let complete = (frame == 4) == first_complete;
        let count = if complete { 9 } else { 1 };
        let mut report = ArrivalReport {
            base_seq: seq,
            arrivals: Vec::new(),
        };
        for i in 0..count {
            let us = 333_330 + u64::from(frame - 4) * 50_000 + u64::from(i) * 1_200;
            let packet = SentPacket {
                seq,
                send_time: Time(us),
                kind: PacketKind::Media,
                frame: Some(frame),
                size: 1_200,
            };
            sender
                .network
                .sent(packet, None, std::num::NonZeroU32::new(count), None);
            report.arrivals.push(complete.then_some(Time(us + 30_000)));
            seq += 1;
        }
        reports.push(report);
    }
    let mut next = reports.pop().unwrap();
    let mut first = reports.pop().unwrap();
    if joined {
        first.arrivals.append(&mut next.arrivals);
    } else {
        receipt(&mut sender, 450_000, Some(&next));
    }
    receipt(&mut sender, 460_000, Some(&first));
    assert_eq!(
        sender.network.frame_observation().unwrap().kind,
        FrameEvidence::LowerBound
    );
    receipt(&mut sender, IDLE_AFTER_US, None);
    sender
}

#[test]
fn older_bound_cannot_reopen_after_a_newer_gap_in_same_or_earlier_report() {
    for joined in [false, true] {
        let sender = two_frames(true, joined);
        assert_eq!(sender.scale.permille(), START_PERMILLE);
    }
}

#[test]
fn older_gap_cannot_revoke_a_newer_independent_bound() {
    for joined in [false, true] {
        let sender = two_frames(false, joined);
        assert_eq!(sender.scale.permille(), FULL_PERMILLE);
    }
}

#[test]
fn missing_parity_retransmit_and_probe_are_not_missing_originals() {
    let mut sender = successor(1_200);
    for (seq, kind) in (31..).zip([
        PacketKind::Media,
        PacketKind::Retransmit,
        PacketKind::Probe(101),
    ]) {
        sender.network.sent(
            SentPacket {
                seq,
                send_time: Time(433_329),
                kind,
                frame: None,
                size: 1_200,
            },
            None,
            None,
            None,
        );
    }
    let report = ArrivalReport {
        base_seq: 31,
        arrivals: vec![None; 3],
    };
    receipt(&mut sender, IDLE_AFTER_US, Some(&report));
    assert_eq!(sender.scale.permille(), FULL_PERMILLE);
}

/// 同一批报告可能同时带来两帧的结果。只让新原片的证据决定像素资格，
/// 既不能改读估计器缓存，也不能借用另一帧的最大试发值。
#[test]
fn pixel_approval_consumes_the_reported_observation_without_borrowing_the_trial() {
    for (probe, bps, gap, expected) in [
        (Some(1_750_000), 599_039, false, START_PERMILLE),
        (Some(1_750_000), 599_040, false, FULL_PERMILLE),
        (None, 599_040, false, FULL_PERMILLE),
        (Some(1_750_000), 599_040, true, START_PERMILLE),
    ] {
        let now = Time(367_526);
        let mut tx = MediaSender::detached(cfg(), Codec::H264);
        tx.scale.on_change(Time(0));
        tx.scale
            .on_keyframe(500, 5_148, (640, 360), Some(1_750_000));
        tx.scale.on_key_delivered(127_366, 51_000);
        let update = FeedbackUpdate {
            use_summary: true,
            effects: Effects::default(),
            probe_candidate_bps: probe,
            observation: Some(FrameObservation {
                frame: 1,
                sent_at: Time(333_330),
                available_at: now,
                kind: FrameEvidence::LowerBound,
                bps,
            }),
            newer_gap: gap,
        };
        tx.apply_feedback(
            now,
            &Feedback::default(),
            Extension::default(),
            update,
            |_| {},
        );
        assert_eq!(
            tx.scale.decide(now, 1_050_000, false),
            expected,
            "{probe:?} {bps} {gap}"
        );
    }
}

// 首图被起步节奏限制，后继帧已有充足带宽。用合成的长度和虚拟时钟复现，
// 首图往返扣除后需 230 ms，按三倍估计 690 ms，超过 650 ms 的运动期门槛。
fn paced_start() -> MediaSender {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.set_fec(Fec::Rs);
    tx.screen_changed(Time::ZERO);
    let job = tx.start_frame(Time::ZERO, 30_000);
    let out = tx
        .finish_frame(
            Time::ZERO,
            &job,
            Some(closed_service_payload(40_000, true, 35)),
            false,
        )
        .unwrap();
    for (seq, packet) in (0..).zip(&out) {
        tx.on_packet_sent(Time(u64::from(seq) * 5_000), seq, packet);
    }
    tx.on_feedback(
        Time(260_000),
        &Feedback {
            floor: 1,
            delivered: 1,
            ..Feedback::default()
        },
    );
    // 起步探测只更新链路估计。单靠它不能证明大画面已能交付。
    tx.network.legacy_probe(Time(280_000), 20_000_000);
    assert_eq!(tx.scale.permille(), START_PERMILLE);
    assert_eq!(tx.encode_size((1280, 720)), (640, 360));
    tx
}

fn send_after_paced_key(tx: &mut MediaSender, bytes: usize) -> ArrivalReport {
    tx.screen_changed(Time(300_000));
    let job = tx.start_frame(Time(300_000), 30_000);
    assert_eq!(job.scale_permille, START_PERMILLE);
    let out = tx
        .finish_frame(
            Time(300_000),
            &job,
            Some(closed_service_payload(bytes, false, 30)),
            true,
        )
        .unwrap();
    let mut report = ArrivalReport {
        base_seq: 100,
        arrivals: Vec::new(),
    };
    for (i, packet) in (0u32..).zip(out.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        tx.on_packet_sent(Time(300_000 + u64::from(i) * 500), 100 + i, packet);
        report
            .arrivals
            .push(Some(Time(320_000 + u64::from(i) * 500)));
    }
    report
}

fn ack_after_paced_key(tx: &mut MediaSender, report: Option<&ArrivalReport>, now: Time, loss: u16) {
    let ack = Feedback {
        floor: 2,
        delivered: 3,
        loss_permille: loss,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], report);
    tx.on_feedback_datagram(now, &body).unwrap();
}

#[test]
fn a_complete_successor_can_disprove_the_paced_key_time_while_moving() {
    let mut tx = paced_start();
    let report = send_after_paced_key(&mut tx, 42_000);
    ack_after_paced_key(&mut tx, Some(&report), Time(365_000), 0);
    assert!(tx.frame_demand(false).refresh.restore);
    tx.screen_changed(Time(370_000));
    assert_eq!(
        tx.start_frame(Time(370_000), 30_000).scale_permille,
        FULL_PERMILLE
    );
    assert_eq!(tx.encode_size((1280, 720)), (1280, 720));
}

#[test]
fn scale_recheck_requires_complete_originals_on_one_path_and_a_real_ack() {
    for case in [
        "small", "hole", "partial", "path", "loss", "late", "ack_only", "key_loss", "retry",
    ] {
        let mut tx = paced_start();
        let mut report =
            send_after_paced_key(&mut tx, if case == "small" { 39_999 } else { 42_000 });
        match case {
            "hole" => report.arrivals[3] = None,
            "partial" => {
                report.arrivals.pop();
            }
            "path" => tx.delivery_path_changed(Time(310_000)),
            "key_loss" => tx.scale.note_key_loss(),
            "retry" => tx.network.attempts.queue((2, 1), Time(330_000)),
            _ => {}
        }
        let now = if case == "late" {
            Time(520_000)
        } else {
            Time(365_000)
        };
        ack_after_paced_key(
            &mut tx,
            (case != "ack_only").then_some(&report),
            now,
            u16::from(case == "loss"),
        );
        assert_eq!(tx.scale.permille(), START_PERMILLE, "{case}");
        // 不能靠重复 ACK 把前次缺失的交付证据补进已经结算的帧。
        ack_after_paced_key(&mut tx, Some(&report), now.plus(1), 0);
        assert_eq!(tx.scale.permille(), START_PERMILLE, "replayed {case}");
    }
}

#[test]
fn motion_restore_needs_this_paths_current_ordinary_delivery() {
    for case in [
        "clear", "queue", "path", "late", "loss", "retry", "legacy", "partial",
    ] {
        let mut tx = paced_start();
        if case != "legacy" {
            assert!(tx.enable_office_motion());
        }
        tx.scale.note_key_loss();
        let mut report = send_after_paced_key(&mut tx, 120_000);
        let mut ack = Feedback {
            floor: 2,
            delivered: 3,
            ..Feedback::default()
        };
        let mut now = Time(410_000);
        match case {
            "queue" => ack.queue_delay_us = tx.profile().low_delay_us,
            "path" => tx.delivery_path_changed(Time(370_000)),
            "late" => now = Time(300_001 + tx.cfg.deadline_us),
            "loss" => ack.loss_permille = 1,
            "retry" => tx.network.attempts.queue((2, 1), Time(380_000)),
            "partial" => {
                report.arrivals.pop();
            }
            _ => {}
        }
        let body = encode_feedback_v2(&ack, &[], Some(&report));
        tx.on_feedback_datagram(now, &body).unwrap();
        let expected = if case == "clear" {
            FULL_PERMILLE
        } else {
            START_PERMILLE
        };
        assert_eq!(tx.scale.permille(), expected, "{case}");
        ack_after_paced_key(&mut tx, Some(&report), now.plus(1), 0);
        assert_eq!(tx.scale.permille(), expected, "replayed {case}");
    }
}

#[test]
fn bitmap_after_the_last_original_can_settle_without_promoting_scale() {
    let mut tx = paced_start();
    assert!(tx.enable_office_motion());
    tx.scale.note_key_loss();
    let report = send_after_paced_key(&mut tx, 120_000);
    // 只模拟本会话请求了可靠交付位图。原片回报先到，帧边界仍停在首图。
    tx.recent.back_mut().unwrap().packets[0].flags |= reports::REQUEST_CONFIRMATION;
    let ack = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], Some(&report));
    tx.on_feedback_datagram(Time(409_000), &body).unwrap();
    assert!(tx.network.complete_delivery(2, Time(300_000)));
    assert!(tx
        .network
        .delivered_on_frame(2, Time(409_000), tx.cfg.deadline_us)
        .is_some());
    let receipt = Feedback {
        floor: 2,
        delivered: 3,
        ..Feedback::default()
    };
    tx.on_delivery_confirmation(Time(410_000), &encode_feedback_v2(&receipt, &[], None))
        .unwrap();
    assert!(!tx.flight.contains(2));
    assert_eq!(tx.scale.permille(), START_PERMILLE);
    ack_after_paced_key(&mut tx, Some(&report), Time(411_000), 0);
    assert_eq!(tx.scale.permille(), START_PERMILLE);
}

#[test]
fn motion_run_requires_three_fresh_complete_receipts_on_one_path() {
    for case in [
        "clear",
        "path",
        "loss",
        "queue",
        "profile_high",
        "hole",
        "cumulative",
        "still",
        "legacy",
        "late_enable",
        "last_slow",
    ] {
        let mut tx = paced_start();
        if !matches!(case, "legacy" | "late_enable") {
            assert!(tx.enable_office_motion());
        }
        if case == "last_slow" {
            tx.scale
                .on_keyframe(START_PERMILLE, 7_200, (640, 360), None);
            tx.scale.on_key_delivered(350_000, 30_000);
        }
        tx.scale.note_key_loss();
        let mut seq = 100;
        for id in 2..=4u32 {
            let at = Time(300_000 + u64::from(id - 2) * 100_000);
            if id != 3 || case != "still" {
                tx.screen_changed(at);
            }
            let job = tx.start_frame(at, 30_000);
            assert_eq!((job.frame_id, job.scale_permille), (id, START_PERMILLE));
            let payload = match (case, id) {
                ("last_slow", 4) => 7_200,
                ("last_slow", _) => 19_000,
                _ => 42_000,
            };
            let frame = closed_service_payload(payload, false, 30);
            let out = tx.finish_frame(at, &job, Some(frame), false).unwrap();
            if id == 2 && case == "late_enable" {
                assert!(tx.enable_office_motion());
            }
            let mut report = ArrivalReport {
                base_seq: seq,
                arrivals: vec![],
            };
            for (i, p) in (0u64..).zip(&out) {
                tx.on_packet_sent(at.plus(i * 500), seq, p);
                report.arrivals.push(Some(at.plus(30_000 + i * 500)));
                seq += 1;
            }
            // 推迟中间帧的边界，最后一份累计位图虽能结算两帧，却只有一次新回报。
            let floor = if id == 3 && case == "cumulative" {
                2
            } else {
                id
            };
            let ack = Feedback {
                floor,
                delivered: (1 << floor) - 1,
                queue_delay_us: 10_000,
                ..Feedback::default()
            };
            if id == 3 && case == "hole" {
                report.arrivals[1] = None;
            }
            let body = encode_feedback_v2(&ack, &[], Some(&report));
            // 前两张各 19KB，最后一张 7.2KB。三帧均速足够，末帧仅 288kbps。
            let wait = if case == "last_slow" && id == 4 {
                200_000
            } else {
                70_000
            };
            tx.on_feedback_datagram(at.plus(wait), &body).unwrap();
            let restored = id == 4 && case == "clear";
            assert_eq!(
                tx.scale.permille() == FULL_PERMILLE,
                restored,
                "{case} {id}"
            );
            assert_eq!(tx.frame_demand(false).refresh.restore, restored);
            if id == 2 {
                // 两次有效签收之间的压力不能被下一份干净回报抹去，重复 ACK 也不凑数。
                let between = Feedback {
                    loss_permille: u16::from(case == "loss"),
                    queue_delay_us: match case {
                        "queue" => 33_333,
                        "profile_high" => tx.profile().high_delay_us,
                        _ => 0,
                    },
                    ..ack
                };
                let old = encode_feedback_v2(&between, &[], None);
                tx.on_feedback_datagram(at.plus(80_000), &old).unwrap();
                if case == "path" {
                    tx.delivery_path_changed(at.plus(90_000));
                }
            }
        }
    }
}
