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

// 让同一帧跨越两条路径。对端的回报时钟与本机无共同原点。
fn moving_sender() -> (MediaSender, Vec<Outgoing>) {
    let mut tx = MediaSender::detached(cfg(), Codec::H264);
    assert!(tx.enable_office_motion());
    tx.set_reports(true);
    let job = tx.start_frame(Time::ZERO, 50_000);
    let out = tx
        .finish_frame(
            Time(1_000),
            &job,
            Some(ownership_key_payload(4100, (640, 360))),
            false,
        )
        .unwrap();
    assert!(out.len() >= 10);
    (tx, out)
}

fn route_report(seq: u32, count: usize, ack: bool) -> Vec<u8> {
    let feedback = Feedback {
        floor: u32::from(ack),
        delivered: u32::from(ack),
        recv_bytes_per_s: 5_000_000,
        queue_delay_us: 50_000,
        loss_permille: 110,
    };
    let r = ArrivalReport {
        base_seq: seq,
        arrivals: vec![Some(Time(900_000)); count],
    };
    encode_feedback_v2(&feedback, &[], (count != 0).then_some(&r))
}

#[test]
fn old_path_reports_acknowledge_but_cannot_price_the_new_route() {
    let (mut tx, out) = moving_sender();
    for (seq, p) in (5u32..).zip(&out) {
        tx.on_packet_sent(Time(10_000), seq, p);
    }
    tx.change_route(Time(20_000), &mut crate::pacer::Pacer::new(Time::ZERO));
    let baseline = tx.fec_permille();
    assert!(tx.key_pending());
    for (seq, ack) in [(5, false), (6, true)] {
        let now = Time(u64::from(seq) * 6_000);
        tx.on_feedback_datagram(now, &route_report(seq, 1, ack))
            .unwrap();
        assert_eq!(tx.last_observation(), None);
        assert_eq!(tx.frame_budget_at(now).rate_age_us, None);
        assert_eq!(tx.profile_name(), Profile::STABLE.name);
        assert_eq!(tx.fec_permille(), baseline);
        assert!(!tx.network.queue_sampled());
        assert_eq!(tx.key_pending(), !ack);
    }
    assert_eq!(tx.in_flight(), 0);
}

#[test]
fn path_switch_breaks_loss_streak_and_requires_a_whole_current_range() {
    let (mut tx, out) = moving_sender();
    tx.on_packet_sent(Time(10_000), 0, &out[0]);
    tx.on_feedback_datagram(Time(12_000), &route_report(0, 1, false))
        .unwrap();
    assert!(tx.last_observation().is_some());
    tx.on_packet_sent(Time(15_000), 1, &out[1]);
    tx.on_packet_sent(Time(20_000), 2, &out[2]);
    tx.delivery_path_changed(Time(20_000));
    for (seq, p) in (3u32..).zip(&out[3..]) {
        tx.on_packet_sent(Time(25_000), seq, p);
    }
    for (seq, count) in [(2, 2), (3, 2), (0, 0), (99, 1)] {
        tx.on_feedback_datagram(Time(30_000), &route_report(seq, count, false))
            .unwrap();
        assert_eq!(tx.last_observation(), None);
    }
    // 切路同刻的包参与了结算。重放与新包混合仍不能刷新汇总。
    assert!(tx.network.attempts.received((1, 2)));
    assert!(tx.network.attempts.received((1, 4)));
    tx.on_feedback_datagram(Time(31_000), &route_report(5, 1, false))
        .unwrap();
    assert!(tx.network.queue_sampled());
    let clean = tx.last_observation().unwrap().feedback;
    assert_eq!(clean.loss_permille, 0);
    assert_eq!(clean.queue_delay_us, 0);
    assert_eq!(clean.recv_bytes_per_s, 0);
    assert_eq!(tx.network.rate_age_us(Time(32_000)), None);
    assert_eq!(tx.profile_name(), Profile::STABLE.name);
    for seq in [1, 5] {
        tx.on_feedback_datagram(Time(33_000), &route_report(seq, 1, false))
            .unwrap();
        assert_eq!(tx.network.feedback_age_us(Time(33_000)), Some(2000));
        assert!(tx.network.queue_sampled());
        assert_eq!(tx.profile_name(), Profile::STABLE.name);
    }
    for (base_seq, now, expected) in [(6, 35_000, Profile::STABLE), (8, 39_000, Profile::WIRELESS)]
    {
        let bytes = encode_feedback_v2(
            &Feedback::default(),
            &[],
            Some(&ArrivalReport {
                base_seq,
                arrivals: vec![None, Some(Time(900_000 + now))],
            }),
        );
        tx.on_feedback_datagram(Time(now), &bytes).unwrap();
        assert_eq!(tx.last_observation().unwrap().feedback.loss_permille, 500);
        assert_eq!(tx.profile_name(), expected.name);
    }
}

#[test]
fn path_queue_restarts_for_shorter_and_longer_routes_despite_a_late_packet() {
    for (old, new) in [(5_000, 60_000), (60_000, 5_000)] {
        let (mut tx, out) = moving_sender();
        let mut rx = MediaReceiver::new(Time(500_000), 900_000, Box::new(FakeDecoder::default()));
        rx.set_reports(true);
        let packet = |rx: &mut MediaReceiver, i: usize, sent, delay| {
            rx.on_datagram(
                Time(500_000 + sent + delay),
                Time(sent),
                u32::try_from(i).unwrap(),
                out[i].flags,
                &out[i].body,
            )
            .unwrap();
        };
        tx.on_packet_sent(Time(10_000), 0, &out[0]);
        packet(&mut rx, 0, 10_000, old);
        tx.on_feedback_datagram(Time(90_000), &rx.feedback_datagram(Time(580_000)))
            .unwrap();
        tx.on_packet_sent(Time(100_000), 1, &out[1]);
        tx.delivery_path_changed(Time(110_000));
        tx.on_packet_sent(Time(120_000), 2, &out[2]);
        packet(&mut rx, 2, 120_000, new);
        // 第一份跨路报告对账了 1 和 2，原片 1 实际到达更晚，已不在下一份范围中。
        tx.on_feedback_datagram(Time(195_000), &rx.feedback_datagram(Time(685_000)))
            .unwrap();
        assert_eq!(tx.last_observation(), None);
        packet(&mut rx, 1, 100_000, 96_000);
        for (seq, sent, extra) in [(3, 200_000, 0), (4, 300_000, 20_000), (5, 400_000, 0)] {
            let i = seq as usize;
            tx.on_packet_sent(Time(sent), seq, &out[i]);
            packet(&mut rx, i, sent, new + extra);
            let data = rx.feedback_datagram(Time(500_000 + sent + new + extra + 1_000));
            tx.on_feedback_datagram(Time(sent + new + extra + 5_000), &data)
                .unwrap();
            let f = tx.last_observation().unwrap().feedback;
            assert_eq!(u64::from(f.queue_delay_us), extra);
            assert_eq!(f.loss_permille, 0);
            if i == 3 {
                assert!(f.recv_bytes_per_s < rx.last_feedback().unwrap().recv_bytes_per_s);
                if new > old {
                    assert_eq!(rx.last_feedback().unwrap().queue_delay_us, 55_000);
                }
            }
        }
    }
}

#[test]
fn older_new_path_ranges_and_empty_reports_cannot_overwrite_a_sample() {
    let (mut tx, out) = moving_sender();
    tx.delivery_path_changed(Time(5_000));
    for (seq, p) in (1u32..).zip(&out) {
        tx.on_packet_sent(Time(10_000), seq, p);
    }
    tx.on_feedback_datagram(Time(19_000), &route_report(2, 1, false))
        .unwrap();
    let evidence = tx.last_observation().unwrap();
    let missing = encode_feedback_v2(
        &Feedback::default(),
        &[],
        Some(&ArrivalReport {
            base_seq: 3,
            arrivals: vec![None],
        }),
    );
    for (at, buf) in [
        (20_000, route_report(1, 1, false)),
        (21_000, missing),
        (22_000, route_report(4, 0, false)),
    ] {
        tx.on_feedback_datagram(Time(at), &buf).unwrap();
        assert_eq!(tx.last_observation(), Some(evidence));
        assert_eq!(tx.network.feedback_age_us(Time(at)), Some(at - 19_000));
    }
    assert!(tx.network.attempts.received((1, 0)));
}

#[test]
fn compressed_reports_preserve_accounting_without_inventing_a_rate_or_persistent_queue() {
    let (mut tx, out) = moving_sender();
    tx.delivery_path_changed(Time(2_000));
    for (seq, p) in (0u32..).zip(&out) {
        tx.on_packet_sent(Time(4_000), seq, p);
    }
    for seq in 0..3 {
        tx.on_feedback_datagram(
            Time(10_000 + u64::from(seq) * 250),
            &route_report(seq, 1, false),
        )
        .unwrap();
        assert_eq!(tx.last_observation().unwrap().feedback.recv_bytes_per_s, 0);
        assert!(tx
            .network
            .attempts
            .received((1, u16::try_from(seq).unwrap())));
        assert_eq!(tx.network.rate_age_us(Time(11_000)), None);
    }
    let data = encode_feedback_v2(
        &Feedback::default(),
        &[],
        Some(&ArrivalReport {
            base_seq: 3,
            arrivals: vec![Some(Time(920_000)), Some(Time(930_000))],
        }),
    );
    tx.on_feedback_datagram(Time(50_500), &data).unwrap();
    let f = tx.last_observation().unwrap().feedback;
    assert_eq!(f.queue_delay_us, 20_000);
    assert_eq!(
        f.recv_bytes_per_s,
        u32::try_from(out[3].body.len() + out[4].body.len()).unwrap() * 25
    );
    assert_eq!(tx.resend_after_us(), tx.rtt_us + 20_000);
    tx.on_feedback_datagram(Time(200_000), &route_report(5, 0, false))
        .unwrap();
    assert_eq!(tx.resend_after_us(), tx.rtt_us);
    assert!(tx.path_budget(Time(200_000)).feedback.is_none());
}

#[test]
fn a_key_started_before_migration_and_published_afterwards_acknowledges_without_old_rtt() {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    assert!(tx.enable_office_motion());
    tx.set_reports(true);
    let job = tx.start_frame(Time(10_000), 300_000);
    tx.delivery_path_changed(Time(12_000));
    let out = tx
        .finish_frame(
            Time(20_000),
            &job,
            Some(ownership_key_payload(7_200, (640, 360))),
            false,
        )
        .unwrap();
    for (seq, p) in (0u32..).zip(&out) {
        tx.on_packet_sent(Time(21_000), seq, p);
    }
    tx.on_feedback_datagram(Time(200_000), &route_report(0, out.len(), true))
        .unwrap();
    assert!(!tx.key_pending());
    assert_eq!(
        tx.scale.decide(Time(210_000), 8_000_000, false),
        crate::scale::START_PERMILLE
    );
}

#[test]
fn same_tick_loss_still_counts_but_late_feedback_and_stale_parity_do_not() {
    let (mut tx, out) = moving_sender();
    tx.cfg.deadline_us = 60_000;
    tx.set_fec(Fec::Rs);
    tx.delivery_path_changed(Time(2_000));
    for (seq, p) in (0u32..).zip(&out) {
        tx.on_packet_sent(Time(5_000), seq, p);
    }
    let now = Time(20_000);
    tx.on_feedback_datagram(now, &route_report(0, 1, false))
        .unwrap();
    let b = encode_feedback_v2(
        &Feedback::default(),
        &[],
        Some(&ArrivalReport {
            base_seq: 1,
            arrivals: vec![Some(Time(912_000)), None],
        }),
    );
    tx.on_feedback_datagram(now, &b).unwrap();
    let last = tx.last_observation().unwrap();
    assert_eq!(last.feedback.loss_permille, 500);
    assert_eq!(last.feedback.recv_bytes_per_s, 0);
    assert_eq!(tx.fec_permille(), FEC_MAX_PERMILLE);
    let old = Time(65_001);
    tx.on_feedback_datagram(old, &route_report(3, 1, false))
        .unwrap();
    assert_eq!(tx.last_observation(), Some(last));
    let t = Time(81_000);
    tx.on_feedback_datagram(t, &route_report(4, 0, true))
        .unwrap();
    assert_eq!(tx.fec_permille(), 0);
    let job = tx.start_frame(t, 20_000);
    assert_eq!(job.protection, (0, 0));
    assert!(!job.service.unwrap().queue_sampled());
    let sent = tx
        .finish_frame(
            t,
            &job,
            Some(closed_service_payload(6200, false, 40)),
            false,
        )
        .unwrap();
    assert!(!sent.is_empty() && sent.iter().all(|p| p.flags & FLAG_PARITY == 0));
}

#[test]
fn current_key_and_independent_successor_can_restore_on_a_silent_tick_without_probes() {
    for case in [
        "current_key",
        "new_motion",
        "lost",
        "abandoned",
        "same_tick_loss",
        "stale_gap",
    ] {
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_reports(true);
        tx.set_idle_probe(false);
        assert!(tx.enable_office_motion());
        tx.screen_changed(Time(1_000));
        if case == "current_key" {
            tx.delivery_path_changed(Time(2_000));
        }
        let key = tx.start_frame(Time(4_000), 20_000);
        let orig = tx
            .finish_frame(
                Time(5_000),
                &key,
                Some(ownership_key_payload(7271, (640, 360))),
                false,
            )
            .unwrap();
        for (seq, p) in (0u32..).zip(&orig) {
            tx.on_packet_sent(Time(6_000 + u64::from(seq) * 1000), seq, p);
        }
        if case != "current_key" {
            tx.delivery_path_changed(Time(20_000));
        }
        let ack = encode_feedback_v2(
            &Feedback {
                floor: 1,
                delivered: 1,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 0,
                arrivals: (0..orig.len())
                    .map(|i| Some(Time(25_000 + i as u64 * 1000)))
                    .collect(),
            }),
        );
        tx.on_feedback_datagram(Time(50_000), &ack).unwrap();
        assert!(!tx.key_pending());
        if case != "current_key" {
            let start = Time(85_020);
            tx.screen_changed(start);
            let job = tx.start_frame(start, 10_000);
            assert_eq!(job.scale_permille, 500);
            let out = tx
                .finish_frame(
                    Time(95_020),
                    &job,
                    Some(closed_service_payload(6216, false, 40)),
                    false,
                )
                .unwrap();
            let mut arrivals = Vec::new();
            for (i, p) in (0u32..).zip(&out) {
                let at = Time(96_000 + u64::from(i) * 1000);
                tx.on_packet_sent(at, 100 + i, p);
                arrivals.push(Some(at.plus(5_000)));
            }
            let ack = encode_feedback_v2(
                &Feedback {
                    floor: 2,
                    delivered: 3,
                    ..Feedback::default()
                },
                &[],
                Some(&ArrivalReport {
                    base_seq: 100,
                    arrivals,
                }),
            );
            tx.on_feedback_datagram(Time(125_032), &ack).unwrap();
            assert_eq!(tx.scale.permille(), 500);
            if matches!(case, "lost" | "abandoned" | "same_tick_loss" | "stale_gap") {
                let t = Time(125_032);
                let job = tx.start_frame(t, 10_000);
                let more = tx
                    .finish_frame(
                        t,
                        &job,
                        Some(closed_service_payload(3000, false, 41)),
                        false,
                    )
                    .unwrap();
                for (i, p) in (0u32..).zip(&more) {
                    tx.on_packet_sent(t, 200 + i, p);
                }
                if case == "lost" {
                    tx.expire_unacked(Time(750_000));
                } else {
                    let r = ArrivalReport {
                        base_seq: 200,
                        arrivals: vec![None, Some(Time(130_032)), Some(Time(130_032))],
                    };
                    if case == "stale_gap" {
                        // 超期原片的缺口仍须对账。迟报和随后单独送来的 ACK 均不应重新计损。
                        let late = t.plus(tx.cfg.deadline_us + 1);
                        let evidence = tx.network.frame_observation().unwrap();
                        assert_eq!(evidence.frame, 2);
                        for (at, report) in [(late, Some(&r)), (late.plus(1000), None)] {
                            let update = tx.network.feedback(
                                at,
                                report,
                                10_000,
                                Some((&mut Feedback::default(), tx.cfg.deadline_us)),
                            );
                            assert!(!update.use_summary && !update.newer_gap);
                            assert_eq!(tx.network.frame_observation(), Some(evidence));
                            assert!(tx.network.attempts.received((3, 1)));
                        }
                        continue;
                    }
                    let b = encode_feedback_v2(
                        &Feedback {
                            floor: 3,
                            delivered: if case == "abandoned" { 6 } else { 7 },
                            ..Feedback::default()
                        },
                        &[],
                        (case == "same_tick_loss").then_some(&r),
                    );
                    tx.on_feedback_datagram(t, &b).unwrap();
                    if case == "same_tick_loss" {
                        assert!(tx.network.frame_observation().is_none());
                    }
                }
                assert_eq!(tx.in_flight(), 0, "{case}");
            }
        }
        if case != "lost" {
            tx.on_tick(Time(490_000));
        }
        assert_eq!(tx.scale.permille(), 500);
        tx.on_tick(Time(800_000));
        let allowed = matches!(case, "new_motion" | "current_key");
        assert_eq!(tx.scale.permille() == 1000, allowed, "{case}");
        assert_eq!(tx.frame_demand(false).refresh.restore, allowed, "{case}");
    }
}

#[test]
fn a_mixed_report_can_revoke_current_headroom_only_for_an_actual_current_gap() {
    for lost in [0, 1] {
        let (mut tx, out) = moving_sender();
        tx.on_packet_sent(Time(2_000), 0, &out[0]);
        tx.delivery_path_changed(Time(4_000));
        for (seq, p) in (1u32..).zip(&out[1..5]) {
            tx.on_packet_sent(Time(5_000 + u64::from(seq) * 2_000), seq, p);
        }
        // 先收到更新的区间，随后才来跨路报告。两份均须完成对账。
        let clean = encode_feedback_v2(
            &Feedback::default(),
            &[],
            Some(&ArrivalReport {
                base_seq: 2,
                arrivals: vec![Some(Time(90_000)), Some(Time(94_000)), Some(Time(98_000))],
            }),
        );
        tx.on_feedback_datagram(Time(20_000), &clean).unwrap();
        assert!(tx.network.queue_sampled());
        let mut arrivals = vec![Some(Time(85_000)); 2];
        arrivals[lost] = None;
        let b = encode_feedback_v2(
            &Feedback::default(),
            &[],
            Some(&ArrivalReport {
                base_seq: 0,
                arrivals,
            }),
        );
        let before = tx.last_observation();
        tx.on_feedback_datagram(Time(22_000), &b).unwrap();
        assert_eq!(tx.last_observation(), before);
        assert_eq!(tx.network.queue_sampled(), lost == 0);
        assert!(tx
            .network
            .attempts
            .received((1, u16::try_from(1 - lost).unwrap())));
    }
}
