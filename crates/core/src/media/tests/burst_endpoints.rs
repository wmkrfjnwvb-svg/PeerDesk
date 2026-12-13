//! 两次同批提速的原始交网长度、实际报告接收时间，和保持完整单批提速的对照。
use super::*;

fn sample(capacity: u64, bytes: usize, recv: &[u64], hardware: bool, spacing: u64) -> (u64, u64) {
    let mut sender = MediaSender::detached(
        SenderConfig {
            start_bps: capacity,
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    sender.set_reports(true);
    sender.set_fec(Fec::Rs);
    let job = sender.start_frame(Time::ZERO, 50_000);
    sender.set_encode_time(0, hardware);
    let out = sender
        .finish_frame(
            Time::ZERO,
            &job,
            Some(EncodedFrame {
                key: true,
                payload: vec![0; bytes],
                qp: None,
            }),
            false,
        )
        .unwrap();
    let mut sent = 0;
    for (seq, p) in (0u32..).zip(&out) {
        sender.on_packet_sent(Time(u64::from(seq) * spacing), seq, p);
        if p.flags & FLAG_PARITY == 0 {
            sent += 1;
        }
    }
    assert_eq!(sent, recv.len());
    let feedback = Feedback {
        floor: job.frame_id,
        delivered: 1,
        loss_permille: 0,
        queue_delay_us: 0,
        recv_bytes_per_s: 0,
    };
    let split = recv.len() - 2;
    for (at, base, arrivals) in [
        (90_000, 0, &recv[..split]),
        (100_000, u32::try_from(split).unwrap(), &recv[split..]),
    ] {
        let report = ArrivalReport {
            base_seq: base,
            arrivals: arrivals.iter().map(|t| Some(Time(*t))).collect(),
        };
        sender
            .on_feedback_datagram(Time(at), &encode_feedback_v2(&feedback, &[], Some(&report)))
            .unwrap();
    }
    let measures = sender.take_measures();
    assert_eq!(measures.len(), 1);
    let m = &measures[0];
    assert_eq!(m.at, Time(100_000));
    assert_eq!(m.arrived, m.sent);
    (m.capacity_before_bps, m.capacity_after_bps)
}

const FIRST: &[u64] = &[35000, 44500, 55000, 64500, 67750];
const LATER: &[u64] = &[37250, 44750, 46250];

#[test]
fn last_small_packet_alone_does_not_prove_a_raise() {
    let expected = if cfg!(feature = "h264-burst-endpoints") {
        1000000
    } else {
        1003968
    };
    assert_eq!(sample(1000000, 5144, FIRST, false, 0), (1000000, expected));
}

#[test]
fn first_interval_alone_does_not_prove_a_raise() {
    let expected = if cfg!(feature = "h264-burst-endpoints") {
        1091896
    } else {
        1178664
    };
    assert_eq!(sample(1091896, 2424, LATER, false, 0), (1091896, expected));
}

#[test]
fn strong_batch_hardware_and_measured_sends_still_advance() {
    assert_eq!(sample(1000000, 5144, FIRST, true, 0), (1000000, 1003968));
    assert_eq!(
        sample(1000000, 5144, FIRST, false, 1000),
        (1000000, 1003968)
    );
    assert!(
        sample(
            1000000,
            5144,
            &[10000, 17000, 24000, 31000, 33500],
            false,
            0
        )
        .1 > 1000000
    );
}
