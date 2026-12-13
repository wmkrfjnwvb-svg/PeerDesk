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
