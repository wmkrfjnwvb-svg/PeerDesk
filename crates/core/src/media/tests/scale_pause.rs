//! 保留 ms-09235 / 12 受损首图和最后一次细化的时钟。中间变化帧省略，帧号重新连续编号。
use super::*;
use crate::scale::{FULL_PERMILLE, IDLE_AFTER_US, START_PERMILLE};

const CHANGE: u64 = 9_966_567;
const PUBLISH: u64 = 10_199_898;
const REPORT: u64 = 10_265_545;
const CHECK: u64 = CHANGE + IDLE_AFTER_US;

fn settled(bytes: usize, omitted: bool, refine: bool) -> MediaSender {
    let mut sender = MediaSender::detached(
        SenderConfig {
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    sender.set_reports(true);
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
    for (seq, out) in (0..).zip(&key) {
        sender.on_packet_sent(Time::ZERO, seq, out);
    }
    sender.on_feedback(
        Time(127_366),
        &Feedback {
            floor: 1,
            delivered: 1,
            loss_permille: 500,
            ..Feedback::default()
        },
    );
    sender.screen_changed(Time(CHANGE));
    let job = sender.start_frame(Time(PUBLISH), 51_000);
    assert_eq!((job.frame_id, job.scale_permille), (2, START_PERMILLE));
    let out = sender
        .finish_frame(
            Time(PUBLISH),
            &job,
            Some(closed_service_payload(bytes, false, 39)),
            refine,
        )
        .unwrap();
    let mut arrivals = Vec::new();
    for (seq, packet) in (10u32..).zip(out.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        sender.on_packet_sent(Time(PUBLISH), seq, packet);
        arrivals.push(Some(Time(10_227_500 + u64::from(seq - 10) * 1_000)));
    }
    assert_eq!(arrivals.len(), 5);
    if omitted {
        arrivals.pop();
    }
    let report = ArrivalReport {
        base_seq: 10,
        arrivals,
    };
    let ack = Feedback {
        floor: 2,
        delivered: 3,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], Some(&report));
    sender.on_feedback_datagram(Time(REPORT), &body).unwrap();
    assert_eq!(sender.scale.permille(), START_PERMILLE);
    assert!(!sender.key_pending());
    sender
}

#[test]
fn completed_payload_can_wake_still_screen_without_another_ack_or_timeout() {
    let mut sender = settled(5_246, false, false);
    assert!(!sender.wants_frame());
    let bps = sender.rate_bps();
    sender.on_tick(Time(CHECK - 1));
    assert!(!sender.wants_frame());
    sender.on_tick(Time(CHECK));
    assert!(sender.wants_frame());
    assert_eq!(sender.rate_bps(), bps);
    assert_eq!(
        sender.start_frame(Time(10_499_895), 51_000).scale_permille,
        FULL_PERMILLE
    );
}

#[test]
fn headers_and_unreported_originals_do_not_prove_pixel_supply() {
    for mut sender in [settled(4_875, false, false), settled(5_246, true, false)] {
        sender.on_tick(Time(CHECK));
        assert!(!sender.wants_frame());
        assert_eq!(sender.scale.permille(), START_PERMILLE);
    }
}

#[test]
fn only_the_current_still_image_without_work_can_use_the_receipt() {
    let mut changed = settled(5_246, false, false);
    changed.screen_changed(Time(CHECK - 1));
    changed.on_tick(Time(CHECK + IDLE_AFTER_US));
    let mut expired = settled(5_246, false, false);
    expired.on_tick(Time(
        PUBLISH + ContentPolicy::OFFICE.rate_stale_after_us + 1,
    ));
    let mut refining = settled(5_246, false, true);
    refining.on_tick(Time(CHECK));
    for sender in [changed, expired, refining] {
        assert_eq!(sender.scale.permille(), START_PERMILLE);
    }
}
