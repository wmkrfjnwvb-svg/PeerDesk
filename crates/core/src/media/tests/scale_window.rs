//! 按 ms-09235 / 12 第 16 帧的时序构造最小回放，首图之后省略中间细化帧。
//! 最后一份回执同时带着前帧缺失的校验片和本帧原片。所有时刻均为发送端 µs。
use super::*;
use crate::scale::{FULL_PERMILLE, START_PERMILLE};

const PUBLISHED: u64 = 799_992;
const ACK: u64 = 865_634;

fn last_refine(bytes: usize, refining: bool) -> (MediaSender, ArrivalReport) {
    last_refine_after_probe(bytes, refining, None)
}

fn last_refine_after_probe(
    bytes: usize,
    refining: bool,
    probe: Option<u64>,
) -> (MediaSender, ArrivalReport) {
    let mut sender = MediaSender::detached(
        SenderConfig {
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    sender.set_reports(true);
    sender.set_fec(Fec::Rs);
    sender.screen_changed(Time::ZERO);
    let job = sender.start_frame(Time::ZERO, 51_000);
    let key = sender
        .finish_frame(
            Time::ZERO,
            &job,
            Some(closed_service_payload(5_148, true, 47)),
            true,
        )
        .unwrap();
    assert_eq!(key.len(), 6);
    for (seq, p) in (0..).zip(&key) {
        sender.on_packet_sent(Time::ZERO, seq, p);
    }
    assert_ne!(key[5].flags & FLAG_PARITY, 0);
    sender.on_feedback(
        Time(127_366),
        &Feedback {
            floor: 1,
            delivered: 1,
            loss_permille: 500,
            ..Feedback::default()
        },
    );
    if let Some(bps) = probe {
        sender.network.legacy_probe(Time(750_000), bps);
    }
    let at = Time(PUBLISHED);
    let job = sender.start_frame(at, 51_000);
    assert_eq!((job.frame_id, job.scale_permille), (2, START_PERMILLE));
    let packets = sender
        .finish_frame(
            at,
            &job,
            Some(closed_service_payload(bytes, false, 30)),
            refining,
        )
        .unwrap();
    let mut arrivals = vec![None];
    for (seq, p) in (6u32..).zip(packets.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        sender.on_packet_sent(at, seq, p);
        arrivals.push(Some(Time(826_500 + u64::from(seq - 6) * 1_000)));
    }
    (
        sender,
        ArrivalReport {
            base_seq: 5,
            arrivals,
        },
    )
}

fn settle(sender: &mut MediaSender, report: Option<&ArrivalReport>, delivered: u32) {
    let ack = Feedback {
        floor: 2,
        delivered,
        loss_permille: 100,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], report);
    sender.on_feedback_datagram(Time(ACK), &body).unwrap();
}

#[test]
fn prior_parity_loss_does_not_erase_a_complete_current_payload() {
    let (mut sender, report) = last_refine(7_157, false);
    assert_eq!(report.arrivals.len(), 8);
    settle(&mut sender, Some(&report), 3);
    assert_eq!(sender.scale.permille(), FULL_PERMILLE);
    assert!(sender.wants_frame());
}

#[test]
fn same_loss_fraction_cannot_hide_an_original_gap_or_missing_report() {
    for kind in 0..4 {
        let (mut sender, mut report) = last_refine(7_157, false);
        match kind {
            0 => {
                report.arrivals.swap(0, 3);
            }
            1 => {
                report.arrivals.pop();
            }
            2 => {
                report.arrivals.clear();
            }
            _ => {}
        }
        settle(
            &mut sender,
            (!report.arrivals.is_empty()).then_some(&report),
            if kind == 3 { 2 } else { 3 },
        );
        assert_eq!(sender.scale.permille(), START_PERMILLE);
    }
}

#[test]
fn partial_pixel_budget_active_work_and_new_content_never_borrow_a_still_receipt() {
    // 4,880 B 原载荷略低于像素门槛，加上线上分片头后却超过。只认有效视频。
    for (bytes, refining, change) in [
        (4_880, false, None),
        (7_157, true, None),
        (7_157, false, Some(820_000)),
    ] {
        let (mut sender, report) = last_refine(bytes, refining);
        if let Some(at) = change {
            sender.screen_changed(Time(at));
        }
        settle(&mut sender, Some(&report), 3);
        assert_eq!(sender.scale.permille(), START_PERMILLE);
    }
}

// 用同样的七个原片、同一份回执改变事前速率估计，区分瓶颈样本和成批发送下界。
fn before_restoration(probe: Option<u64>) -> MediaSender {
    let (mut sender, mut report) = last_refine_after_probe(7_157, false, probe);
    for (arrival, time) in report.arrivals[1..].iter_mut().zip([
        826_500, 829_750, 828_500, 830_750, 833_250, 834_250, 834_500,
    ]) {
        *arrival = Some(Time(time));
    }
    settle(&mut sender, Some(&report), 3);
    assert_eq!(sender.scale.permille(), FULL_PERMILLE);
    sender
}

fn publish_restoration(sender: &mut MediaSender) {
    let at = Time(866_658);
    let job = sender.start_frame(at, 51_000);
    assert_eq!((job.frame_id, job.scale_permille), (3, FULL_PERMILLE));
    sender
        .finish_frame(
            at,
            &job,
            Some(ownership_key_payload(71_767, (1280, 720))),
            true,
        )
        .unwrap();
    assert!(sender.key_pending());
}

#[test]
fn newly_affordable_restore_uses_the_current_capacity_only_while_pending() {
    let mut sender = before_restoration(Some(10_002_410));
    let sample = sender.network.frame_observation().unwrap();
    assert_eq!(sample.kind, crate::estimator::FrameEvidence::Capacity);
    assert_eq!(sample.bps, 6_187_000);
    let target = sender.rate_bps();
    let pace = sender.network.rates().pacing_bps.unwrap();
    assert!(pace > sample.bps);
    assert_eq!(sender.pacing_bps(false), pace);
    publish_restoration(&mut sender);
    assert_eq!(sender.pacing_bps(false), sample.bps);
    assert_eq!(sender.rate_bps(), target);
    sender.on_feedback(
        Time(1_007_530),
        &Feedback {
            floor: 3,
            delivered: 7,
            ..Feedback::default()
        },
    );
    assert!(!sender.key_pending());
    assert_eq!(sender.pacing_bps(false), pace);
}

#[test]
fn new_content_or_stale_measurement_releases_background_pacing() {
    for expired in [true, false] {
        let mut sender = before_restoration(Some(10_002_410));
        publish_restoration(&mut sender);
        let pace = sender.network.rates().pacing_bps.unwrap();
        assert!(sender.pacing_bps(false) < pace);
        if expired {
            sender.touch(Time(PUBLISHED + sender.cfg.policy.rate_stale_after_us + 1));
        } else {
            sender.screen_changed(Time(899_991));
        }
        assert_eq!(sender.pacing_bps(false), pace);
    }
}

#[test]
fn a_planned_lower_bound_never_limits_background_pacing() {
    let mut sender = before_restoration(None);
    assert_eq!(
        sender.network.frame_observation().unwrap().kind,
        crate::estimator::FrameEvidence::Unconfirmed
    );
    publish_restoration(&mut sender);
    assert_eq!(
        sender.pacing_bps(false),
        sender.network.rates().pacing_bps.unwrap()
    );
}
