use super::activity::awaiting_receipt;
use super::*;
use crate::pacer::Pacer;

fn request(tx: &mut MediaSender, at: Time) -> Vec<Outgoing> {
    let ask = encode_feedback_v2(&Feedback::default(), &[(1, 0)], None);
    tx.on_feedback_datagram(at, &ask).unwrap()
}

#[test]
fn expired_approval_cannot_spend_tokens_or_block_a_fresh_request() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let at = Time(70_000);
    let repair = request(&mut tx, at);
    assert_eq!(repair.len(), 1);
    FeedbackEffect::Network(repair).apply(&mut tx, &mut pacer);
    let due = at.plus(tx.cfg.deadline_us);
    let batch = tx.dispatch_ready(due, &mut pacer, true);
    assert!(batch.packets.is_empty());
    assert_eq!(batch.credit.ready, batch.credit.after);
    assert!(pacer.is_empty());
    assert_eq!(request(&mut tx, due).len(), 1);
}

#[test]
fn one_credit_cannot_be_promised_to_a_probe_a_repair_and_new_video() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let probe = ProbeCluster {
        id: 5,
        target_bps: 1_000_000,
        packets: 512,
    };
    pacer.push_probe(probe);
    let at = Time(70_000);
    let budget = tx.send_budget(&pacer);
    assert_eq!(budget.available(), 0);
    assert!(budget.busy(1_000_000, 33_333));
    let repair = request(&mut tx, at);
    assert_eq!(repair.len(), 1);
    FeedbackEffect::Network(repair).apply(&mut tx, &mut pacer);
    assert_eq!(pacer.reserved().repair, 0);
    assert_eq!(request(&mut tx, at.plus(1)).len(), 1);
    assert_eq!(tx.submitted().probe, 0);
}

#[test]
fn packetizer_keeps_the_protection_price_from_the_encoding_job() {
    let mut tx = awaiting_receipt();
    let now = Time(70_000);
    let ack = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(now, &encode_feedback_v2(&ack, &[], None))
        .unwrap();
    let job = tx.start_frame(now, 50_000);
    let ratio = tx.fec_permille();
    let loss = Feedback {
        loss_permille: 300,
        ..ack
    };
    tx.on_feedback_datagram(now.plus(1), &encode_feedback_v2(&loss, &[], None))
        .unwrap();
    assert!(tx.fec_permille() > ratio);
    let packed = tx
        .finish_frame(
            now.plus(2),
            &job,
            Some(closed_service_payload(4100, false, 24)),
            false,
        )
        .unwrap();
    let count = packed.iter().filter(|p| p.flags & FLAG_PARITY == 0).count();
    assert_eq!(
        packed.len() - count,
        crate::transport::rs_count(count, ratio)
    );
}

#[test]
fn frame_settlement_between_feedback_and_dispatch_drops_the_queued_packet() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let now = Time(70_000);
    let approved = request(&mut tx, now);
    FeedbackEffect::Network(approved).apply(&mut tx, &mut pacer);
    let delivery = Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(now.plus(1), &encode_feedback_v2(&delivery, &[], None))
        .unwrap();
    assert!(tx
        .dispatch_ready(now.plus(2), &mut pacer, true)
        .packets
        .is_empty());
}

#[test]
fn probe_waits_as_a_whole_and_cannot_outlive_its_verdict() {
    for expired in [false, true] {
        let mut tx = awaiting_receipt();
        tx.set_idle_probe(true);
        let now = Time(2_000_000);
        tx.on_tick(now);
        assert_eq!(tx.stats().probes.idle_sent, 1);
        let mut pacer = Pacer::new(now);
        pacer.push_probe(ProbeCluster {
            id: 10,
            target_bps: 1_000_000,
            packets: 512,
        });
        assert!(tx.take_probes_for(&pacer).is_empty());
        if expired {
            tx.on_tick(now.plus(IDLE_PROBE_TIMEOUT_US));
        }
        let empty = Pacer::new(now);
        let train = tx.take_probes_for(&empty);
        assert_eq!(train.len(), usize::from(!expired));
        assert!(tx.take_probes_for(&empty).is_empty());
    }
}

#[test]
fn repair_precedes_queued_video_without_erasing_its_cost() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let at = Time(70_000);
    let retry = request(&mut tx, at);
    let mut video = retry[0].clone();
    video.kind = PacketKind::Media;
    video.fragment = Some((1, 1));
    let bytes = video.body_bytes();
    let count = tx.send_budget(&pacer).limit / bytes + 1;
    pacer.push(vec![video; usize::try_from(count).unwrap()]);
    let before = tx.send_budget(&pacer);
    assert_eq!(before.available(), 0);
    FeedbackEffect::Network(retry).apply(&mut tx, &mut pacer);
    let after = tx.send_budget(&pacer);
    assert_eq!(after.reserved.repair, bytes);
    assert_eq!(after.committed(), before.committed() + bytes);
    assert_eq!(after.available(), 0);
    let batch = tx.dispatch_ready(at, &mut pacer, true);
    assert_eq!(batch.packets[0].kind, PacketKind::Retransmit);
}

#[test]
fn queued_repairs_cannot_borrow_from_each_other() {
    let mut slot = SendBudget {
        reserved: Traffic::default(),
        probe_us: 0,
        limit: 1000,
        repair_limit: 1000,
    };
    assert!(slot.reserve_repair(900));
    assert!(!slot.reserve_repair(101));
    assert!(slot.reserve_repair(100));
    assert!(!slot.reserve_repair(1));
    assert_eq!(slot.committed(), 1000);
}

#[test]
fn approved_repair_is_not_charged_to_the_next_capture_window() {
    for (rate, first) in [(130_692, 581), (134_400, 1174)] {
        let cfg = SenderConfig {
            start_bps: rate,
            max_bps: rate,
            min_bps: rate,
            ..SenderConfig::default()
        };
        let mut tx = MediaSender::detached(cfg, Codec::H264);
        tx.rtt_us = 51_000;
        let mut grant = tx.send_budget(&Pacer::new(Time::ZERO));
        assert!(grant.limit < first + 1174);
        assert!(grant.reserve_repair(first));
        assert!(grant.reserve_repair(1174));
        assert_eq!(grant.committed(), first + 1174);
        assert_eq!(grant.available(), 0);
        assert!(grant.busy(rate, 33_333));
        assert!(!grant.reserve_repair(rate * cfg.deadline_us / 8_000_000));
    }
}

#[test]
fn admitted_startup_probe_is_still_subject_to_the_queue_and_its_verdict() {
    let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
    tx.set_start_probe(true);
    let now = Time(10_000);
    tx.probe_on_candidate(now, tx.rate_bps() * 2);
    let mut pacer = Pacer::new(now);
    let start = tx.pending_probe.unwrap();
    let mut cost = Traffic::default();
    cost.reserve_probes(start.packets);
    pacer.push_probe(start);
    assert!(tx.take_probes_for(&pacer).is_empty());
    assert_eq!(pacer.reserved(), cost);
    let empty = Pacer::new(now);
    let eligible = tx.take_probes_for(&empty);
    assert_eq!(eligible.len(), 1);
    assert_eq!(eligible[0].id, start.id);
    let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
    tx.set_start_probe(true);
    tx.probe_on_candidate(now, tx.rate_bps() * 2);
    tx.on_tick(now.plus(START_PROBE_MAX_US));
    assert!(tx.take_probes_for(&empty).is_empty());
}

#[test]
fn media_time_and_a_first_indivisible_repair_have_inclusive_boundaries() {
    let mut budget = SendBudget {
        reserved: Traffic::default(),
        probe_us: 0,
        limit: 500,
        repair_limit: 500,
    };
    assert!(budget.reserve_repair(1000));
    assert_eq!(budget.available(), 0);
    assert!(!budget.reserve_repair(1));
    assert!(!budget.busy(800_000, 10_000));
    assert!(budget.busy(800_000, 9_999));
}

#[test]
fn a_probe_cluster_can_use_exactly_the_unreserved_bytes() {
    let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
    tx.set_start_probe(true);
    let now = Time(10_000);
    tx.probe_on_candidate(now, tx.rate_bps() * 2);
    let probe = tx.pending_probe.unwrap();
    let mut cost = Traffic::default();
    cost.reserve_probes(probe.packets);
    tx.rtt_us = 250_000;
    for extra in [1, 0] {
        let mut pacer = Pacer::new(now);
        let available = tx.send_budget(&pacer).available();
        let bytes = usize::try_from(available - cost.probe + extra).unwrap();
        pacer.push(vec![Outgoing {
            flags: 0,
            body: vec![0; bytes],
            kind: PacketKind::Media,
            fragment: Some((1, 0)),
        }]);
        assert_eq!(tx.take_probes_for(&pacer).len(), usize::from(extra == 0));
    }
}

#[test]
fn one_byte_of_existing_debt_disables_the_empty_queue_exception() {
    let mut budget = SendBudget {
        reserved: Traffic::default(),
        probe_us: 0,
        limit: 1000,
        repair_limit: 1000,
    };
    assert!(budget.reserve_repair(1));
    assert!(!budget.reserve_repair(1000));
    assert!(budget.busy(0, 33_333));
    assert!(budget.reserve_repair(999));
}

#[test]
fn expired_backlog_cannot_turn_into_a_burst_when_new_video_arrives() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let at = Time(70_000);
    let old = request(&mut tx, at);
    let mut video = old[0].clone();
    video.kind = PacketKind::Media;
    video.fragment = Some((1, 1));
    FeedbackEffect::Network(old).apply(&mut tx, &mut pacer);
    let expiry = at.plus(tx.cfg.deadline_us);
    assert!(tx
        .dispatch_ready(expiry, &mut pacer, true)
        .packets
        .is_empty());
    pacer.push(vec![video.clone(), video]);
    let start = tx.dispatch_ready(expiry.plus(1), &mut pacer, true);
    assert_eq!(start.packets.len(), 1);
    assert!(start.credit.after < 0);
    let due = pacer.next_due(expiry.plus(1), start.rate_bps).unwrap();
    assert!(due > expiry.plus(1));
    let tail = tx.dispatch_ready(due, &mut pacer, true);
    assert_eq!(tail.packets.len(), 1);
}

#[test]
fn when_the_link_is_still_queued_after_expiry_restart_at_the_sustainable_rate() {
    let mut tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time::ZERO);
    let at = Time(70_000);
    let old = request(&mut tx, at);
    FeedbackEffect::Network(old).apply(&mut tx, &mut pacer);
    let expiry = at.plus(tx.cfg.deadline_us);
    tx.dispatch_ready(expiry, &mut pacer, true);
    let feedback = Feedback {
        queue_delay_us: 140_000,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(expiry.plus(1), &encode_feedback_v2(&feedback, &[], None))
        .unwrap();
    let paced = tx.pacing_bps(true);
    assert!(paced > tx.rate_bps());
    assert_eq!(tx.dispatch_bps(expiry.plus(2), &pacer, true), tx.rate_bps());
    assert_eq!(tx.dispatch_bps(expiry.plus(2_000_000), &pacer, true), paced);
}

#[test]
fn only_a_probe_without_queued_media_can_share_the_adaptive_encoder_interval() {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    let mut pacer = Pacer::new(Time::ZERO);
    pacer.push_probe(ProbeCluster {
        id: 7,
        target_bps: 1_000_000,
        packets: 8,
    });
    // 5 个探测包需要 48 ms。采集每 33 ms 一次，编码已降到每 66 ms 一帧。
    assert_eq!(pacer.dispatch(Time::ZERO, 500_000).packets.len(), 1);
    assert_eq!(pacer.dispatch(Time(19_200), 500_000).packets.len(), 2);
    let grant = tx.send_budget(&pacer);
    assert!(tx.pacer_busy(grant, true));
    tx.governor = FpsGovernor::new(15);
    assert!(!tx.pacer_busy(grant, true));
    assert_eq!(grant.reserved.wire_bytes(), 6000);
    pacer.push(vec![Outgoing {
        flags: 0,
        body: vec![1; 32],
        kind: PacketKind::Media,
        fragment: Some((1, 0)),
    }]);
    assert!(tx.pacer_busy(tx.send_budget(&pacer), true));
    // 采集端尚未报告帧率时沿用发送端的一帧每秒下界。
    let unset = MediaSender::detached(
        SenderConfig {
            fps: 0,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    assert!(!unset.pacer_busy(unset.send_budget(&pacer), true));
    let mut longer = Pacer::new(Time::ZERO);
    longer.push_probe(ProbeCluster {
        id: 8,
        target_bps: 1_000_000,
        packets: 7,
    });
    assert!(tx.pacer_busy(tx.send_budget(&longer), true));
}

#[test]
fn a_probe_uses_its_dispatch_clock_when_deciding_whether_to_encode() {
    let tx = awaiting_receipt();
    let mut pacer = Pacer::new(Time(625_000));
    pacer.push_probe(ProbeCluster {
        id: 10,
        target_bps: 4_155_000,
        packets: 16,
    });
    let dispatched = pacer.dispatch(Time(625_000), 2_555_296);
    assert_eq!(dispatched.packets.len(), 1);
    assert_eq!(pacer.dispatch(Time(633_327), 2_555_296).packets.len(), 3);
    let budget = tx.send_budget(&pacer);
    assert_eq!(budget.reserved.wire_bytes(), 14_400);
    assert!(!budget.busy(2_555_296, 33_333));
    assert!(budget.busy(2_555_296, 25_000));
    pacer.push(vec![Outgoing {
        flags: 0,
        body: vec![0; 2000],
        kind: PacketKind::Media,
        fragment: Some((1, 2)),
    }]);
    assert!(tx.send_budget(&pacer).busy(2_555_296, 33_333));
}

fn overlapping_key(approval: Time, deadline_us: u64) -> (MediaSender, Pacer) {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 1_500_000,
            deadline_us,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    tx.set_start_probe(true);
    assert_eq!(tx.rate_bps(), 1_050_000);
    tx.probe_on_candidate(approval, tx.rate_bps() * 2);
    let mut pacer = Pacer::new(Time::ZERO);
    let now = Time(99_999);
    let job = tx.start_frame(now, 51_000);
    pacer.push(
        tx.finish_frame(
            now,
            &job,
            Some(ownership_key_payload(14716, (1280, 720))),
            true,
        )
        .unwrap(),
    );
    assert_eq!(pacer.dispatch(now, 2_625_000).packets.len(), 5);
    let remaining = pacer.reserved();
    assert_eq!(remaining.wire_bytes(), 11562);
    let start = tx.pending_probe.unwrap();
    assert_eq!(start.packets, 16);
    (tx, pacer)
}

#[test]
fn an_approved_startup_train_and_later_key_must_fit_the_same_delivery_deadline() {
    for (deadline_us, expected) in [(234_378, true), (234_377, false)] {
        let (mut tx, pacer) = overlapping_key(Time(87_788), deadline_us);
        let remaining = pacer.reserved();
        assert_eq!(tx.take_probes_for(&pacer).len(), usize::from(expected));
        assert_eq!(tx.pending_probe.is_none(), expected);
        assert_eq!(remaining, pacer.reserved());
    }
}

#[test]
fn a_shared_deadline_cannot_cover_a_later_approval_or_another_reservation() {
    let (mut tx, pacer) = overlapping_key(Time(99_999), 250_000);
    assert!(tx.take_probes_for(&pacer).is_empty());

    let (mut tx, mut pacer) = overlapping_key(Time(87_788), 250_000);
    pacer.push_probe(ProbeCluster {
        id: 7,
        target_bps: 1_000_000,
        packets: 1,
    });
    assert!(tx.take_probes_for(&pacer).is_empty());

    let (mut tx, mut pacer) = overlapping_key(Time(87_788), 250_000);
    pacer.push_front(vec![Outgoing {
        flags: 0,
        body: vec![0; 1174],
        kind: PacketKind::Retransmit,
        fragment: Some((1, 0)),
    }]);
    assert!(tx.take_probes_for(&pacer).is_empty());
}

#[test]
fn a_shared_deadline_pays_for_elapsed_time_and_reported_queue_once() {
    for (delay, expected) in [(12_049, true), (12_050, false)] {
        let (mut tx, pacer) = overlapping_key(Time(87_788), 250_000);
        let report = encode_feedback_v2(
            &Feedback {
                queue_delay_us: delay,
                ..Feedback::default()
            },
            &[],
            None,
        );
        tx.on_feedback_datagram(Time(99_999 + 3_573), &report)
            .unwrap();
        assert_eq!(tx.rate_bps(), 1_050_000);
        assert_eq!(tx.take_probes_for(&pacer).len(), usize::from(expected));
    }
}

#[test]
fn a_late_publication_renews_only_the_expired_protection_quote() {
    for (loss_at_start, loss_at_finish) in [(500, 0), (0, 500)] {
        for early in [true, false] {
            let mut tx = awaiting_receipt();
            let now = Time(70_000);
            let report = |loss_permille| {
                encode_feedback_v2(
                    &Feedback {
                        floor: 1,
                        delivered: 1,
                        loss_permille,
                        ..Feedback::default()
                    },
                    &[],
                    None,
                )
            };
            tx.on_feedback_datagram(now, &report(loss_at_start))
                .unwrap();
            let job = tx.start_frame(now, 50_000);
            let original = job.protection.0;
            let planned = job.service.unwrap().wire_bytes(7196).unwrap();
            tx.on_feedback_datagram(now.plus(1), &report(loss_at_finish))
                .unwrap();
            let renewed = tx.fec_permille();
            assert_ne!(original, renewed);
            let publish = now.plus(job.interval_us - u64::from(early));
            let packets = tx
                .finish_frame(
                    publish,
                    &job,
                    Some(closed_service_payload(7202, false, 46)),
                    false,
                )
                .unwrap();
            let ordinary = packets
                .iter()
                .filter(|p| p.flags & FLAG_PARITY == 0)
                .count();
            assert_eq!(ordinary, 7);
            let rate = if early { original } else { renewed };
            assert_eq!(
                packets.len() - ordinary,
                crate::transport::rs_count(ordinary, rate)
            );
            assert_eq!(job.service.unwrap().wire_bytes(7196), Some(planned));
        }
    }
}

fn probe_after_reference(step: u64, enabled: bool) -> (MediaSender, Pacer, Time) {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 1_500_000,
            deadline_us: 400_000,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_planner_policy(planner::Policy {
        defer_probe: enabled,
        ..Default::default()
    });
    let job = tx.start_frame(Time(1), 400_000);
    let packets = tx
        .finish_frame(
            Time(1),
            &job,
            Some(ownership_key_payload(6800, (640, 360))),
            false,
        )
        .unwrap();
    let mut arrivals = Vec::new();
    for (seq, packet) in (1..).zip(&packets) {
        tx.on_packet_sent(Time(5_000 * u64::from(seq)), seq, packet);
        arrivals.push(Some(Time(200_000 + step * u64::from(seq))));
    }
    tx.screen_changed(Time(320_000));
    let at = Time(450_000);
    tx.on_feedback_datagram(
        at,
        &encode_feedback_v2(
            &Feedback {
                floor: 1,
                delivered: 1,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 1,
                arrivals,
            }),
        ),
    )
    .unwrap();
    assert!(!tx.key_pending());
    tx.set_start_probe(true);
    tx.probe_on_candidate(at, tx.rate_bps() * 3);
    // 即使满足所有到达条件，首轮探测也必须保持原顺序。
    let pacer = Pacer::new(at);
    let first = tx.pending_probe.unwrap();
    let issued = tx.take_probes_for(&pacer);
    assert_eq!(issued.len(), 1);
    assert_eq!(issued.first().unwrap().id, first.id);
    assert_eq!(tx.timing.deferred_probe, None);
    tx.record_start_probe(at, first.target_bps, true);
    assert_ne!(tx.pending_probe.unwrap().id, first.id);
    (tx, pacer, at)
}

#[test]
fn a_delayed_probe_rechecks_only_after_the_input_and_only_once() {
    let (mut tx, mut pacer, _) = probe_after_reference(5_000, true);
    let cluster = tx.pending_probe.unwrap();
    assert!(tx.take_probes_for(&pacer).is_empty());
    assert_eq!(tx.timing.deferred_probe, Some(cluster.id));
    tx.resume_probe_after_send(&mut pacer);
    assert!(pacer.is_empty());
    tx.input_since = None;
    tx.resume_probe_after_send(&mut pacer);
    let grant = pacer.reserved();
    let mut expected = Traffic::default();
    expected.reserve_probes(cluster.packets);
    assert_eq!(grant, expected);
    tx.resume_probe_after_send(&mut pacer);
    assert_eq!(pacer.reserved(), grant);
    assert!(tx.pending_probe.is_none());
}

#[test]
fn compressed_arrivals_disabled_policy_and_short_rtt_keep_the_original_order() {
    for (step, enabled, rtt) in [
        (1_000, true, 400_000),
        (5_000, false, 400_000),
        (5_000, true, 40_000),
        (12_000, true, 400_000),
    ] {
        let (mut tx, pacer, _) = probe_after_reference(step, enabled);
        tx.rtt_us = rtt;
        assert_eq!(tx.take_probes_for(&pacer).len(), 1);
        assert_eq!(tx.timing.deferred_probe, None);
    }
}

#[test]
fn deferred_probe_cannot_outlive_the_next_control_tick_or_a_cancelled_train() {
    let (mut tx, pacer, now) = probe_after_reference(5_000, true);
    assert!(tx.take_probes_for(&pacer).is_empty());
    tx.on_tick(now.plus(START_PROBE_TICK_US));
    assert_eq!(tx.take_probes_for(&pacer).len(), 1);
    let (mut tx, mut pacer, _) = probe_after_reference(5_000, true);
    assert!(tx.take_probes_for(&pacer).is_empty());
    tx.input_since = None;
    tx.set_start_probe(false);
    tx.resume_probe_after_send(&mut pacer);
    assert!(pacer.is_empty());
    assert_eq!(tx.timing.deferred_probe, None);
}
