//! 构造两份速率控制均不需要改变目标的逐包报告，检查当前关键帧真正取得的服务。
use super::*;
use crate::estimator::ServiceSource;
use crate::record::{MeasureVerdict, UnusedWhy};
use crate::scale::{FULL_PERMILLE, START_PERMILLE};

const START: u64 = 3_000_000;
const ACK: u64 = START + 134_000;
const GAP: u64 = 650;

fn band_key(bytes: usize, gap: u64) -> MediaSender {
    let mut cc = crate::framecc::FrameCc::new(Profile::WIRELESS, 6_000_000, 100_000, 30_000_000);
    // 此前调速用的第 1 帧同批发出，等到第 2 帧也早已过期。
    let old = ownership_reported_frame(&mut cc, 1, 3, (0, 0), (20_000, 500), 40_000);
    assert_eq!(old.verdict, MeasureVerdict::AtLeast);
    let mut sender = MediaSender::detached(
        SenderConfig {
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    sender.network = Network::new(Box::new(cc));
    sender.last_frame = 1;
    sender.set_reports(true);
    sender.screen_changed(Time(START));
    let job = sender.start_frame(Time(START), 51_000);
    let out = sender
        .finish_frame(
            Time(START),
            &job,
            Some(ownership_key_payload(bytes, (640, 360))),
            false,
        )
        .unwrap();
    let mut report = ArrivalReport {
        base_seq: 0,
        arrivals: Vec::new(),
    };
    for (index, packet) in (0u32..).zip(out.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        let i = u64::from(index);
        sender.on_packet_sent(Time(START + i * GAP), index, packet);
        report.arrivals.push(Some(Time(START + 40_000 + i * gap)));
    }
    let ack = Feedback {
        floor: 2,
        delivered: 1,
        ..Feedback::default()
    };
    let body = encode_feedback_v2(&ack, &[], Some(&report));
    sender.on_feedback_datagram(Time(ACK), &body).unwrap();
    let measured = sender.take_measures();
    assert_eq!(measured.len(), 1);
    assert_eq!(measured[0].verdict, MeasureVerdict::Unused(UnusedWhy::Band));
    assert_eq!(
        measured[0].capacity_before_bps,
        measured[0].capacity_after_bps
    );
    assert_eq!(sender.rate_bps(), 6_300_000);
    assert_eq!(sender.network.frame_observation().unwrap().frame, 1);
    assert!(!sender.key_pending());
    sender
}

#[test]
fn real_delivery_survives_a_no_change_rate_decision() {
    let mut sender = band_key(42_015, 1_100);
    let service = sender
        .network
        .closed_service(Time(ACK), ContentPolicy::OFFICE.rate_stale_after_us)
        .unwrap();
    assert_eq!(service.source, ServiceSource::Frame(2));
    assert_eq!(service.first_send, Time(START));
    assert_eq!(service.last_arrived_send, Time(START + 36 * GAP));
    assert_eq!(service.available_at, Time(ACK));
    assert_eq!(
        sender.start_frame(Time(ACK), 51_000).scale_permille,
        FULL_PERMILLE
    );
}

#[test]
fn a_fast_receive_burst_does_not_authorize_the_same_upgrade_for_a_small_key() {
    let mut sender = band_key(5_148, 1_000);
    let service = sender
        .network
        .closed_service(Time(ACK), ContentPolicy::OFFICE.rate_stale_after_us)
        .unwrap();
    assert_eq!(service.source, ServiceSource::Frame(2));
    assert!(service.arrived_bytes * 8_000_000 / (ACK - START) < 599_040);
    assert_eq!(
        sender.start_frame(Time(ACK), 51_000).scale_permille,
        START_PERMILLE
    );
}

#[test]
fn service_expires_from_actual_egress_not_from_the_control_ack() {
    let expiry = START + 36 * GAP + ContentPolicy::OFFICE.rate_stale_after_us;
    for (at, expected) in [(expiry, FULL_PERMILLE), (expiry + 1, START_PERMILLE)] {
        let mut sender = band_key(42_015, 1_100);
        sender.screen_changed(Time(at));
        let ack = Feedback {
            floor: 2,
            delivered: 1,
            ..Feedback::default()
        };
        sender
            .on_feedback_datagram(Time(at), &encode_feedback_v2(&ack, &[], None))
            .unwrap();
        assert_eq!(
            sender.start_frame(Time(at), 51_000).scale_permille,
            expected
        );
    }
}

#[test]
fn a_live_probe_with_the_same_number_cannot_stand_in_for_the_key() {
    let mut cc = crate::framecc::FrameCc::new(Profile::WIRELESS, 6_000_000, 100_000, 30_000_000);
    ownership_reported_frame(&mut cc, 1, 3, (0, 0), (20_000, 500), 40_000);
    let mut packets = Vec::new();
    for seq in 200..208u32 {
        let at = Time(START - 100_000 + u64::from(seq - 200) * 1_000);
        let sent = SentPacket {
            seq,
            send_time: at,
            size: 1_200,
            kind: PacketKind::Probe(2),
            frame: None,
        };
        cc.on_sent(at, &sent);
        packets.push(crate::cc::report::PacketResult {
            sent,
            recv_time: Some(at.plus(10_000)),
        });
    }
    cc.on_report(Time(START - 60_000), &packets, 51_000);
    let mut sender = ownership_sender_with_completed_key(cc, (640, 360), 1, START, ACK);
    let service = sender
        .network
        .closed_service(Time(ACK), ContentPolicy::OFFICE.rate_stale_after_us)
        .unwrap();
    assert_eq!(service.source, ServiceSource::Probe(2));
    assert!(
        service.arrived_bytes * 8_000_000 / service.available_at.since(service.first_send)
            > 599_040
    );
    assert_eq!(
        sender.start_frame(Time(ACK), 51_000).scale_permille,
        START_PERMILLE
    );
}
