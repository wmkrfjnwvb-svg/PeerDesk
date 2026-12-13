//! 同一份单片原图序列分别模拟需求很小、预算吃紧、无到达证据。
use super::*;

fn stream(codec: Codec, hardware: bool, budget: usize, grouped: bool) -> Vec<ProbeCluster> {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 200_000,
            ..SenderConfig::default()
        },
        codec,
    );
    tx.set_reports(true);
    tx.set_idle_probe(true);
    let mut probes = Vec::new();
    for seq in 0..=25u32 {
        let at = Time(u64::from(seq) * 100_000);
        let mut job = tx.start_frame(at, 50_000);
        job.interval_us = 100_000;
        job.budget = budget;
        tx.set_encode_time(0, hardware);
        let frame = EncodedFrame {
            payload: vec![0; 900],
            key: false,
            qp: None,
        };
        let out = tx.finish_frame(at, &job, Some(frame), false).unwrap();
        tx.on_packet_sent(at, seq, &out[0]);
        let report = ArrivalReport {
            base_seq: seq,
            arrivals: vec![Some(if grouped {
                Time(10_000)
            } else {
                at.plus(10_000)
            })],
        };
        let fb = Feedback {
            floor: job.frame_id,
            delivered: 1,
            loss_permille: 0,
            queue_delay_us: 0,
            recv_bytes_per_s: 9000,
        };
        tx.on_feedback_datagram(
            at.plus(50_000),
            &encode_feedback_v2(&fb, &[], Some(&report)),
        )
        .unwrap();
        tx.on_tick(at.plus(50_000));
        probes.extend(tx.take_probes());
        if seq < 20 {
            assert!(probes.is_empty());
        }
    }
    probes
}

#[test]
fn small_frame_pressure_needs_real_delivery_and_a_software_h264_budget() {
    assert!(stream(Codec::H264, false, 2000, false).is_empty());
    assert!(stream(Codec::H264, false, 1000, true).is_empty());
    assert!(stream(Codec::H264, true, 1000, false).is_empty());
    assert!(stream(Codec::Tile, false, 1000, false).is_empty());
    let probes = stream(Codec::H264, false, 1000, false);
    if cfg!(feature = "h264-small-frame-probe") {
        assert_eq!(probes.len(), 1);
        assert_eq!(probes[0].packets, crate::framecc::MIN_ARRIVED_TO_RAISE);
        assert_eq!(probes[0].id, RUN_PROBE_ID_BASE | 1);
    } else {
        assert!(probes.is_empty());
    }
}
