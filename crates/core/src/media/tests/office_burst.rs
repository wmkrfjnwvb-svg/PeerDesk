use super::*;
use crate::pacer::Pacer;

fn connection(start_bps: u64, size: usize) -> (MediaSender, Pacer) {
    let mut sender = MediaSender::detached(
        SenderConfig {
            fps: 60,
            start_bps,
            max_bps: 30_000_000,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    assert!(sender.enable_office_motion());
    sender.set_reports(true);
    sender.set_fec(Fec::Rs);
    let mut pacer = Pacer::new(Time::ZERO);
    sender.screen_changed(Time(1000));
    let job = sender.start_frame(Time(1000), 6_000);
    let out = sender
        .finish_frame(
            Time(4000),
            &job,
            Some(closed_service_payload(size, false, 26)),
            false,
        )
        .unwrap();
    pacer.push(out);
    // 一次出队，不同的 T_send。接收时钟由反馈给出，不和发送时钟相减。
    let sent = sender.dispatch_ready(Time(10_000), &mut pacer, false);
    let n = 14u32;
    assert!(sent.packets.len() > usize::try_from(n).unwrap());
    for (seq, p) in (0u32..).zip(sent.packets) {
        sender.on_packet_dispatched(
            Time(10_000 + u64::from(seq) * 8),
            seq,
            &p,
            Some(sent.rate_bps),
        );
    }
    let report = ArrivalReport {
        base_seq: 0,
        arrivals: (0..n)
            .map(|i| Some(Time(200_000 + u64::from(i) * 100)))
            .collect(),
    };
    let at = Time(18_000);
    sender.network.feedback(at, Some(&report), 6_000, None);
    sender.network.observe(
        at,
        Observation {
            feedback: Feedback::default(),
            ext: Extension::default(),
            rtt_us: 6_000,
            in_flight: sender.in_flight(),
            limit: Default::default(),
        },
    );
    (sender, pacer)
}

#[test]
fn a_busy_original_can_use_delivery_headroom_without_raising_the_encoder_budget() {
    let (mut tx, mut p) = connection(30_000_000, 600_000);
    let normal = tx.pacing_bps(false);
    let budget = tx.rate_bps();
    let now = Time(18_000);
    let bps = tx.dispatch_bps(now, &p, false);
    assert!(bps > normal && bps <= 2 * normal);
    let out = tx.dispatch_ready(now, &mut p, false);
    assert!(!out.packets.is_empty());
    assert_eq!(out.rate_bps, bps);
    assert_eq!(tx.rate_bps(), budget);
    assert_eq!(tx.pacing_bps(false), normal);
    assert_eq!(tx.dispatch_bps(Time(110_000), &p, false), normal);
    tx.dispatch_ready(Time(19_000), &mut p, false);
    let lines = tx.take_timed_events();
    let mut notes = lines
        .iter()
        .filter(|(_, line)| line.starts_with("office_delivery_burst "));
    let (_, line) = notes.next().unwrap();
    assert!(line.contains("train_packets=14 send_us=104 arrival_us=1300"));
    assert!(notes.next().is_none());
}

#[test]
fn a_small_frame_or_an_estimator_below_the_ceiling_keeps_normal_pacing() {
    for (start, bytes) in [(30_000_000, 90_000), (16_000_000, 600_000)] {
        let (tx, p) = connection(start, bytes);
        assert_eq!(
            tx.dispatch_bps(Time(18_000), &p, false),
            tx.pacing_bps(false)
        );
    }
}

#[test]
fn no_shortcut_on_new_congestion_or_an_unrelated_picture() {
    for case in 0..10 {
        let (mut tx, p) = connection(30_000_000, 600_000);
        let now = Time(18_000);
        let normal = tx.pacing_bps(false);
        assert!(tx.dispatch_bps(now, &p, false) > normal);
        let mut obs = tx.last_observation().unwrap();
        match case {
            0 => obs.feedback.loss_permille = 1,
            1 => obs.feedback.queue_delay_us = 20_000,
            2 => tx.set_fec(Fec::Xor),
            3 => tx.office_motion = false,
            4 => tx.network.path_changed(now, true),
            5 => tx.recent.back_mut().unwrap().motion = false,
            6 => tx.cfg.max_bps = 10_000_000,
            7 => tx.rtt_us = 0,
            8 => tx.rtt_us = office::PERIOD_US - resources::REPORT_INTERVAL_US + 1,
            _ => obs.feedback.queue_delay_us = 8_000,
        }
        tx.network.observe(now, obs);
        assert_eq!(tx.dispatch_bps(now, &p, false), normal, "case {case}");
    }
}

#[test]
fn clear_feedback_after_queueing_needs_new_delivery_evidence() {
    let (mut tx, p) = connection(30_000_000, 600_000);
    let normal = tx.pacing_bps(false);
    assert!(tx.dispatch_bps(Time(18_000), &p, false) > normal);
    let clean = tx.last_observation().unwrap();
    let mut queued = clean;
    queued.feedback.queue_delay_us = 8000;
    tx.network.observe(Time(19_000), queued);
    tx.network.observe(Time(20_000), clean);
    assert_eq!(tx.dispatch_bps(Time(20_000), &p, false), normal);
}

#[test]
fn an_encoder_can_only_draw_on_the_preceding_frame() {
    let (mut tx, _) = connection(30_000_000, 600_000);
    let normal = tx.pacing_bps(false);
    let now = Time(18_000);
    let next = tx.last_frame + 1;
    assert!(tx.office_headroom(now, next, normal).is_some());
    assert!(tx.office_headroom(now, next + 1, normal).is_none());
    tx.office_motion = false;
    assert!(tx.office_headroom(now, next, normal).is_none());
}

#[test]
fn only_transport_wait_during_the_pending_change_can_carry_motion_history() {
    for wake in [Decision::Encoding, Decision::Network(Block::Pacer)] {
        let mut tx = MediaSender::detached(
            SenderConfig {
                fps: 60,
                ..SenderConfig::default()
            },
            Codec::H264,
        );
        assert!(tx.enable_office_motion());
        tx.screen_changed(Time::ZERO);
        let first = tx.start_frame(Time::ZERO, 6_000);
        tx.finish_frame(Time(1000), &first, None, false).unwrap();
        tx.net_event(Time(2000), NetCause::FrameBlocked);
        for i in 1..=18 {
            tx.screen_changed(Time(i * 16_666));
        }
        let blocked = tx.request_frame(Time(300_000), true, wake == Decision::Encoding, true);
        assert_eq!(blocked.decision(), wake);
        let job = tx.start_frame(Time(302_000), 6_000);
        assert_eq!(
            job.change_gap_us,
            (wake != Decision::Encoding).then_some(16_666)
        );
        tx.finish_frame(Time(305_000), &job, None, false).unwrap();
        tx.screen_changed(Time(320_000));
        tx.screen_changed(Time(336_000));
        assert_eq!(tx.start_frame(Time(340_000), 6_000).change_gap_us, None);
    }
}
