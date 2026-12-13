//! 按 ms-09235 / 12 第 16 帧的时序构造最小回放，首图之后省略中间细化帧。
//! 最后一份回执同时带着前帧缺失的校验片和本帧原片。所有时刻均为发送端 µs。
use super::*;
use crate::scale::{FULL_PERMILLE, START_PERMILLE};

const PUBLISHED: u64 = 799_992;
const ACK: u64 = 865_634;

fn last_refine(bytes: usize, refining: bool) -> (MediaSender, ArrivalReport) {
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

#[cfg(feature = "h264-restore-price")]
fn granted() -> MediaSender {
    let (mut tx, report) = last_refine(7_157, false);
    settle(&mut tx, Some(&report), 3);
    assert_eq!(tx.scale.permille(), FULL_PERMILLE);
    assert!(tx.frame_demand(false).refresh.restore);
    tx
}

// 缩短回放不能同时保留开场和升档后的传输报价。三个参与者分别是开场的
// 关键帧测量、后继原片对账和编码预算。把高目标从开场强加会使第二帧已经原尺寸，
// 沿用缩短后的低目标又检不出过高报价。只给纯预算入口传入固定的目标，
// 真实网络控制、连续历史和响应时间另用完整世界回放验证。
#[cfg(feature = "h264-restore-price")]
fn with_high_target(tx: &MediaSender, now: Time) -> budget::FrameBudget {
    let inputs = budget::Inputs {
        link_bps: 6_200_450,
        ..tx.budget_inputs()
    };
    tx.frame_budget_for(now, inputs)
}

#[cfg(feature = "h264-restore-price")]
#[test]
fn the_receipt_funds_one_background_job_without_repricing_the_path() {
    let mut tx = granted();
    let now = Time(866_658);
    let rate = tx.rate_bps();
    let cost = 7_157u64 * 8_000_000 / (ACK - PUBLISHED);
    let before = with_high_target(&tx, now);
    assert_eq!(before.inputs.link_bps, 6_200_450);
    assert!(
        before.encoder_bps <= cost,
        "首个原尺寸任务预算 {} 超过实测净载荷 {}",
        before.encoder_bps,
        cost
    );
    assert!(before.burst_limit.is_none());
    assert_eq!(before.encoder_bps, with_high_target(&tx, now).encoder_bps);
    let live = tx.frame_budget_at(now);
    let job = tx.start_frame(now, 51_000);
    assert_eq!(job.rate_bps, live.encoder_bps);
    assert_eq!(job.link_bps, rate);
    assert!(with_high_target(&tx, now).encoder_bps > cost);
    assert_eq!(tx.rate_bps(), rate);
}

#[cfg(feature = "h264-restore-price")]
#[test]
fn input_view_route_and_age_invalidate_the_background_quote() {
    for event in 0..4 {
        let mut tx = granted();
        let mut now = Time(866_658);
        match event {
            0 => tx.screen_changed(now),
            1 => tx.set_view(Some((720, 480))),
            2 => tx.delivery_path_changed(now),
            _ => now = Time(PUBLISHED + tx.cfg.policy.rate_stale_after_us + 1),
        }
        assert!(
            with_high_target(&tx, now).encoder_bps > 872_246,
            "event={event}"
        );
    }
}
