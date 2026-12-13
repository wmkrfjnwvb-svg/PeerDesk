//! 真实封装与反馈，只替换编码载荷。240 kbps 的一步可发 6000 B。
use super::*;

fn published(same: bool, rate: u64) -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: rate,
            min_bps: rate,
            max_bps: rate,
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_probe_ids(true);
    tx.set_fec(Fec::Rs);
    let mut source = crate::temporal::Source::default();
    let mut seq = 0;
    for id in 1..=2 {
        let at = Time(u64::from(id) * 300_000);
        let key = id == 1;
        let rgb = Arc::new(Screen::new(64, 64, u32::from(!key && !same)));
        let job = tx.start_frame(at, 0);
        let header = FrameHeader {
            codec: Codec::H264,
            key,
            width: 64,
            height: 64,
        };
        let encoded = EncodedFrame {
            payload: header.frame(&vec![0; 4500]),
            key,
            qp: Some(if key { 24 } else { 23 }),
        };
        let hint = source.for_frame(id, &rgb, Some(&encoded));
        if !key {
            assert_eq!(hint.unwrap().same_as_previous(), same);
        }
        let packets = tx
            .finish_with_hint(at, &job, Some(encoded), false, hint)
            .unwrap();
        assert_eq!(packets.len(), 5);
        assert_eq!(
            packets
                .iter()
                .filter(|p| p.flags & FLAG_PARITY == 0)
                .count(),
            4
        );
        for packet in &packets {
            tx.on_packet_sent(at, seq, packet);
            seq += 1;
        }
        if key {
            tx.observe(at.plus(40_000), &ack(), Extension::default());
        }
    }
    tx
}

fn ack() -> Feedback {
    Feedback {
        floor: 1,
        delivered: 1,
        ..Feedback::default()
    }
}

#[cfg(feature = "h264-refine-repair")]
fn request(tx: &mut MediaSender, elapsed: u64, progress: u16, missing: &[u16]) -> usize {
    let mut nacks = vec![(2, PROGRESS | progress)];
    nacks.extend(missing.iter().map(|i| (2, *i)));
    let buf = encode_feedback_v2(&ack(), &nacks, None);
    tx.on_feedback_datagram(Time(600_000 + elapsed), &buf)
        .unwrap()
        .len()
}

#[cfg(feature = "h264-refine-repair")]
#[test]
fn moving_prefix_spares_the_last_step_but_stalling_restores_repair() {
    let mut tx = published(true, 240_000);
    assert_eq!(request(&mut tx, 100_000, 1, &[1, 2, 3]), 0);
    assert_eq!(tx.stats().resend_skipped, 0, "单步余额不足不能计成刚发过");
    assert_eq!(tx.stats().refine_deferred, 3);
    assert_eq!(request(&mut tx, 120_000, 2, &[2, 3]), 0);
    assert!(request(&mut tx, 140_000, 2, &[2, 3]) > 0);
}

#[cfg(feature = "h264-refine-repair")]
#[test]
fn normal_repair_survives_a_hole_truncated_list_deadline_and_input() {
    for (progress, missing) in [(2, &[1, 3][..]), (1, &[1, 2][..]), (1, &[WHOLE_FRAME][..])] {
        assert!(request(&mut published(true, 240_000), 100_000, progress, missing) > 0);
    }
    assert!(request(&mut published(true, 240_000), 200_000, 1, &[1, 2, 3]) > 0);
    assert!(request(&mut published(false, 240_000), 100_000, 1, &[1, 2, 3]) > 0);
    let mut tx = published(true, 240_000);
    tx.screen_changed(Time(690_000));
    assert!(request(&mut tx, 100_000, 1, &[1, 2, 3]) > 0);
}

#[cfg(feature = "h264-refine-repair")]
#[test]
fn room_for_one_retry_can_only_be_spent_once_across_feedback() {
    let mut tx = published(true, 300_000);
    assert_eq!(request(&mut tx, 100_000, 1, &[1, 2, 3]), 1);
    assert_eq!(request(&mut tx, 120_000, 2, &[2, 3]), 0);
}

#[cfg(feature = "h264-refine-cadence")]
fn settled(same: bool) -> MediaSender {
    let mut tx = published(same, 240_000);
    tx.observe(
        Time(700_000),
        &Feedback {
            floor: 2,
            delivered: 3,
            ..Feedback::default()
        },
        Extension::default(),
    );
    assert!(!tx.flight.contains(2));
    tx
}

#[cfg(feature = "h264-refine-cadence")]
#[test]
fn early_ack_cannot_refund_the_next_idle_step_but_never_blocks_input() {
    let more = Demand {
        encoder: true,
        ..Demand::default()
    };
    let mut tx = settled(true);
    let t = Time(766_665);
    for demand in [
        Demand {
            changed: true,
            ..more
        },
        Demand {
            loss_notice: true,
            ..more
        },
        Demand {
            refresh: Refresh {
                view: true,
                restore: false,
            },
            ..more
        },
        Demand {
            refresh: Refresh {
                restore: true,
                view: false,
            },
            ..more
        },
    ] {
        assert_eq!(
            tx.request_demand(t, demand, false, false).decision(),
            Decision::Start
        );
    }
    assert_eq!(
        settled(false)
            .request_demand(t, more, false, false)
            .decision(),
        Decision::Start
    );
    assert_eq!(
        tx.request_demand(t, more, false, false).decision(),
        Decision::RefineService
    );
    assert_eq!(
        tx.request_demand(Time(800_000), more, false, false)
            .decision(),
        Decision::Start
    );
}

#[cfg(feature = "h264-refine-cadence")]
#[test]
fn inline_loss_notifies_the_encoder_instead_of_the_detached_queue() {
    let mut tx = published(true, 240_000);
    tx.encoder = Some(Box::new(FakeEncoder::default()));
    tx.observe(
        Time(700_000),
        &Feedback {
            floor: 2,
            delivered: 2,
            ..Feedback::default()
        },
        Extension::default(),
    );
    assert_eq!(tx.stats().lost, 1);
    assert!(tx.notes.0.is_empty());
    // 同步后端已收到 on_lost，下一次恢复的请求里没有异步线程的 loss_notice。
    let repair = tx.frame_demand(false);
    assert!(repair.encoder && !repair.loss_notice);
    let slot = tx.request_demand(Time(766_665), repair, false, false);
    assert_eq!(slot.decision(), Decision::Start);
}

#[cfg(feature = "h264-refine-cadence")]
#[test]
fn encoding_and_previous_datagrams_use_different_resources() {
    let more = Demand {
        encoder: true,
        ..Demand::default()
    };
    let t = Time(766_665);
    let mut tx = settled(true);
    let cost = tx.request_demand(t, more, false, false).refine_wait_us;
    assert!(cost > 1);
    // 新参考后没有增量耗时实测，旧组不能替它决定。
    tx.inter_cost.observe(true, 300_000);
    assert_eq!(
        tx.request_demand(t, more, false, false).refine_wait_us,
        cost
    );
    tx.inter_cost.observe(false, cost);
    let overlap = tx.request_demand(t, more, false, false);
    assert_eq!(overlap.decision(), Decision::Start);
    assert_eq!(overlap.refine_wait_us, 0);
    // 组内最快一次不足以覆盖，仍需等待余下的一微秒。
    tx.inter_cost.observe(false, cost - 1);
    assert_eq!(tx.request_demand(t, more, false, false).refine_wait_us, 1);
    assert_eq!(
        tx.request_demand(t.plus(1), more, false, false).decision(),
        Decision::Start
    );
    tx.inter_cost.observe(false, 0);
    assert_eq!(
        tx.request_demand(t.plus(2), more, false, false)
            .refine_wait_us,
        cost - 2
    );
}
