//! 以两次原尺寸硬编首帧的统计量构造反馈。缺报位置和包间隔为合成值，
//! 只验证发送端的起探决定，不代替硬件编码和最终显示验收。
use super::*;
use crate::frame::{Nv12, TestGpuFrame};

#[derive(Clone, Copy)]
struct Key {
    bytes: usize,
    sent: u32,
    missing_report: u32,
    send_us: u64,
    recv_us: u64,
}

const FIRST: Key = Key {
    bytes: 46_850,
    sent: 41,
    missing_report: 3,
    send_us: 193_740,
    recv_us: 202_750,
};
const SECOND: Key = Key {
    bytes: 44_457,
    sent: 39,
    missing_report: 8,
    send_us: 184_113,
    recv_us: 184_000,
};

fn key_with_missing_report(key: Key, hardware: bool) -> (MediaSender, ArrivalReport) {
    let mut tx = MediaSender::detached(
        SenderConfig {
            fps: 60,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_start_probe(true);
    tx.set_fec(Fec::Rs);
    tx.on_tick(Time::ZERO);
    tx.screen_changed(Time::ZERO);
    let size = (2240, 1400);
    let gpu = Frame::Gpu(Arc::new(TestGpuFrame::new(
        Nv12::new(size.0, size.1, vec![0; 2240 * 1400 * 3 / 2]).unwrap(),
    )));
    tx.align_first_capture(&gpu, Some(size));
    let job = tx.start_frame(Time::ZERO, 30_000);
    tx.set_encode_time(200_000, hardware);
    let out = tx
        .finish_frame(
            Time(200_000),
            &job,
            Some(ownership_key_payload(key.bytes, size)),
            true,
        )
        .unwrap();
    assert_eq!(out.len(), usize::try_from(key.sent).unwrap());
    let mut first = ArrivalReport::default();
    let mut tail = ArrivalReport {
        base_seq: 10 + key.missing_report,
        arrivals: Vec::new(),
    };
    for (i, packet) in (0u32..).zip(&out) {
        let at = |span| Time(200_000 + u64::from(i) * span / u64::from(key.sent - 1));
        tx.on_packet_sent(at(key.send_us), i, packet);
        let received = Some(at(key.recv_us).plus(15_000));
        if i < 10 {
            first.arrivals.push(received);
        } else if i >= tail.base_seq {
            tail.arrivals.push(received);
        }
        if i == 17 {
            let body = encode_feedback_v2(&Feedback::default(), &[], Some(&first));
            tx.on_feedback_datagram(at(key.send_us), &body).unwrap();
            assert!(tx.take_probes().is_empty());
        }
    }
    (tx, tail)
}

fn key_ack() -> Feedback {
    Feedback {
        floor: 1,
        delivered: 1,
        queue_delay_us: 2_500,
        ..Feedback::default()
    }
}

#[test]
fn acknowledged_native_key_can_probe_despite_a_missing_report() {
    for key in [FIRST, SECOND] {
        let (mut tx, tail) = key_with_missing_report(key, true);
        let body = encode_feedback_v2(&key_ack(), &[], Some(&tail));
        tx.on_feedback_datagram(Time(440_000), &body).unwrap();
        assert!(!tx.key_pending());
        assert!(
            tx.take_measures().is_empty(),
            "未完整对账，不能生成调速样本"
        );
        assert_eq!(tx.rate_bps(), 700_000);
        let probes = tx.take_probes();
        assert_eq!(probes.len(), 1, "首图已签收且已报告的原片足够证明起探资格");
        assert_eq!(probes[0].target_bps, 2_800_000);
        tx.on_feedback_datagram(Time(445_000), &body).unwrap();
        assert!(tx.take_probes().is_empty());
    }
}

#[test]
fn partial_reports_cannot_override_weak_or_untrusted_delivery() {
    let ack = key_ack();
    for (key, hardware, feedback) in [
        (FIRST, false, ack),
        (
            FIRST,
            true,
            Feedback {
                queue_delay_us: Profile::STABLE.low_delay_us,
                ..ack
            },
        ),
        (
            FIRST,
            true,
            Feedback {
                loss_permille: 1,
                ..ack
            },
        ),
        (
            FIRST,
            true,
            Feedback {
                delivered: 0,
                ..ack
            },
        ),
        (FIRST, true, Feedback::default()),
        (
            Key {
                missing_report: 15,
                ..FIRST
            },
            true,
            ack,
        ),
        (
            Key {
                recv_us: 205_000,
                ..SECOND
            },
            true,
            ack,
        ),
    ] {
        let (mut tx, tail) = key_with_missing_report(key, hardware);
        let body = encode_feedback_v2(&feedback, &[], Some(&tail));
        tx.on_feedback_datagram(Time(440_000), &body).unwrap();
        assert!(tx.take_probes().is_empty());
        assert_eq!(tx.rate_bps(), 700_000);
    }
}

#[test]
fn incomplete_first_key_stays_unmeasured_during_tiny_changes() {
    let (mut tx, tail) = key_with_missing_report(FIRST, true);
    let ack = encode_feedback_v2(&key_ack(), &[], Some(&tail));
    tx.on_feedback_datagram(Time(440_000), &ack).unwrap();
    let probes = tx.take_probes_for(&crate::pacer::Pacer::new(Time(450_000)));
    // 不回报探测组。持续 60 fps 小变化也不能凭空抬高码率或重开探测。
    for i in 0..180u32 {
        let now = Time(460_000 + u64::from(i) * 16_667);
        tx.on_tick(now);
        tx.screen_changed(now);
        let job = tx.start_frame(now, 30_000);
        let size = (2240, 1400);
        let encoded = EncodedFrame {
            payload: FrameHeader {
                codec: Codec::H264,
                key: false,
                width: size.0,
                height: size.1,
            }
            .frame(&[0; 450]),
            key: false,
            qp: Some(47),
        };
        tx.set_encode_time(9_000, true);
        let out = tx
            .finish_frame(now.plus(9_000), &job, Some(encoded), true)
            .unwrap();
        assert_eq!(out.len(), 1);
        let seq = FIRST.sent + i;
        tx.on_packet_sent(now.plus(9_000), seq, &out[0]);
        if i >= 2 {
            let report = ArrivalReport {
                base_seq: seq - 2,
                arrivals: vec![Some(Time(now.micros() - 9_334))],
            };
            let feedback = Feedback {
                floor: job.frame_id - 2,
                delivered: u32::MAX,
                ..key_ack()
            };
            let body = encode_feedback_v2(&feedback, &[], Some(&report));
            tx.on_feedback_datagram(now.plus(10_000), &body).unwrap();
        }
        assert_eq!(tx.rate_bps(), 700_000);
        assert!(tx.take_probes().is_empty());
    }
    assert!(!tx.start_probing());
    assert!(tx.take_measures().iter().any(|m| m.id == 1
        && m.arrived == 38
        && m.lost == 0
        && m.verdict == crate::record::MeasureVerdict::Unused(crate::record::UnusedWhy::Expired)));
    assert_eq!(probes.len(), 1);
}

#[test]
fn partial_key_evidence_expires_on_path_change_or_known_packet_loss() {
    for change_path in [true, false] {
        let (mut tx, mut tail) = key_with_missing_report(FIRST, true);
        if change_path {
            tx.delivery_path_changed(Time(400_000));
        } else {
            // 逐包报告已有丢失，区间丢包统计仍为零。
            tail.arrivals[1] = None;
        }
        let ack = encode_feedback_v2(&key_ack(), &[], Some(&tail));
        tx.on_feedback_datagram(Time(440_000), &ack).unwrap();
        assert!(tx.take_probes().is_empty());
    }
}

#[test]
fn only_the_train_can_raise_or_cut_the_rate_after_partial_feedback() {
    for (recv_gap, expected_rate, further) in [(20_000, 336_000, false), (4_000, 1_680_000, true)] {
        let (mut tx, tail) = key_with_missing_report(SECOND, true);
        let ack = encode_feedback_v2(&key_ack(), &[], Some(&tail));
        tx.on_feedback_datagram(Time(440_000), &ack).unwrap();
        let mut pacer = crate::pacer::Pacer::new(Time(450_000));
        let cluster = tx.take_probes_for(&pacer).pop().unwrap();
        pacer.push_probe(cluster);
        let mut report = ArrivalReport {
            base_seq: SECOND.sent,
            arrivals: Vec::new(),
        };
        for i in 0..cluster.packets {
            let at = Time(450_000 + u64::from(i) * 3_429);
            for packet in pacer.pop_ready(at, tx.pacing_bps(false)) {
                assert_eq!(packet.kind, PacketKind::Probe(cluster.id));
                let seq = u32::try_from(report.arrivals.len()).unwrap();
                tx.on_packet_sent(at, report.base_seq + seq, &packet);
                report
                    .arrivals
                    .push(Some(Time(465_000 + u64::from(seq) * recv_gap)));
            }
        }
        assert_eq!(report.arrivals.len(), 16);
        assert_eq!(tx.rate_bps(), 700_000);
        let feedback = encode_feedback_v2(&key_ack(), &[], Some(&report));
        tx.on_feedback_datagram(Time(500_000 + 15 * recv_gap), &feedback)
            .unwrap();
        assert_eq!(tx.rate_bps(), expected_rate);
        assert_eq!(tx.start_probing(), further);
        assert_eq!(!tx.take_probes().is_empty(), further);
    }
}

#[test]
fn a_late_middle_report_closes_the_original_measurement_once() {
    let (mut tx, tail) = key_with_missing_report(FIRST, true);
    let ack = encode_feedback_v2(&key_ack(), &[], Some(&tail));
    tx.on_feedback_datagram(Time(440_000), &ack).unwrap();
    assert_eq!(tx.take_probes().len(), 1);
    let middle = ArrivalReport {
        base_seq: 10,
        arrivals: (10..tail.base_seq)
            .map(|seq| Some(Time(215_000 + u64::from(seq) * FIRST.recv_us / 40)))
            .collect(),
    };
    let body = encode_feedback_v2(&Feedback::default(), &[], Some(&middle));
    for at in [450_000, 451_000] {
        tx.on_feedback_datagram(Time(at), &body).unwrap();
        assert!(tx.take_probes().is_empty());
    }
    let measures = tx.take_measures();
    assert_eq!(measures.len(), 1);
    assert_eq!(measures[0].arrived, FIRST.sent);
    assert_eq!(tx.rate_bps(), 1_050_000);
}

#[test]
fn a_control_ack_alone_cannot_replay_an_earlier_partial_report() {
    let (mut tx, tail) = key_with_missing_report(FIRST, true);
    let body = encode_feedback_v2(&Feedback::default(), &[], Some(&tail));
    tx.on_feedback_datagram(Time(440_000), &body).unwrap();
    assert!(tx.take_probes().is_empty());
    for report in [None, Some(&tail)] {
        let ack = encode_feedback_v2(&key_ack(), &[], report);
        tx.on_feedback_datagram(Time(445_000), &ack).unwrap();
        assert!(!tx.key_pending());
        assert!(tx.take_probes().is_empty());
    }
}

#[test]
fn an_expired_or_retried_key_cannot_qualify_from_partial_delivery() {
    for retry in [true, false] {
        let (mut tx, tail) = key_with_missing_report(FIRST, true);
        let at = if retry {
            let request = encode_feedback_v2(&Feedback::default(), &[(1, 10)], None);
            let resend = tx.on_feedback_datagram(Time(405_000), &request).unwrap();
            assert_eq!(resend.len(), 1);
            tx.on_packet_sent(Time(406_000), FIRST.sent, &resend[0]);
            Time(440_000)
        } else {
            Time(450_001)
        };
        let body = encode_feedback_v2(&key_ack(), &[], Some(&tail));
        tx.on_feedback_datagram(at, &body).unwrap();
        assert!(tx.take_probes().is_empty());
    }
}

// 家庭样本 X46 和晚间样本 X52 分别只有 23/38、28/40 片的回报。
// 保留原片统计，未知的漏报位置按中间连续缺片构造。
#[test]
fn first_picture_recap_recovers_lost_feedback_exactly_once() {
    for (key, at) in [
        (
            Key {
                bytes: 43_553,
                sent: 38,
                missing_report: 15,
                send_us: 177_234,
                recv_us: 170_000,
            },
            Time(508_338),
        ),
        (
            Key {
                bytes: 45_871,
                sent: 40,
                missing_report: 12,
                send_us: 188_959,
                recv_us: 160_250,
            },
            Time(430_190),
        ),
    ] {
        let (mut tx, tail) = key_with_missing_report(key, true);
        let mut history = reports::StartupHistory::default();
        for (start, stop) in [(0, 10), (10, 10 + key.missing_report)] {
            let batch = ArrivalReport {
                base_seq: start,
                arrivals: (start..stop)
                    .map(|n| {
                        Some(Time(
                            215_000 + u64::from(n) * key.recv_us / u64::from(key.sent - 1),
                        ))
                    })
                    .collect(),
            };
            let mut body = encode_feedback_v2(&Feedback::default(), &[], Some(&batch));
            let original = body.clone();
            history.protect(&mut body, 1100);
            assert_eq!(body, original);
        }
        let mut body = encode_feedback_v2(&key_ack(), &[], Some(&tail));
        history.protect(&mut body, 1100);
        tx.on_feedback_datagram(at, &body).unwrap();
        let measures = tx.take_measures();
        assert_eq!(measures.len(), 1);
        assert_eq!(measures[0].arrived, key.sent);
        assert_eq!(tx.take_probes().len(), 1);
        tx.on_feedback_datagram(at.plus(5_000), &body).unwrap();
        assert!(tx.take_measures().is_empty());
        assert!(tx.take_probes().is_empty());
        let mut next = encode_feedback_v2(&key_ack(), &[], None);
        let original = next.clone();
        history.protect(&mut next, 1100);
        assert_eq!(next, original);
    }
}

#[test]
fn first_picture_recap_respects_gaps_loss_and_mtu() {
    for (lost, base, delivered, limit) in [
        (true, 1, 1, 1100),
        (false, 2, 1, 1100),
        (false, 1, 0, 1100),
        (false, 1, 1, 32),
    ] {
        let mut history = reports::StartupHistory::default();
        let first = ArrivalReport {
            base_seq: 0,
            arrivals: vec![(!lost).then_some(Time(1_000))],
        };
        let mut body = encode_feedback_v2(&Feedback::default(), &[], Some(&first));
        history.protect(&mut body, limit);
        let report = ArrivalReport {
            base_seq: base,
            arrivals: vec![Some(Time(2_000))],
        };
        let feedback = Feedback {
            delivered,
            ..key_ack()
        };
        let mut body = encode_feedback_v2(&feedback, &[(2, 1)], Some(&report));
        let original = body.clone();
        history.protect(&mut body, limit);
        assert_eq!(body, original);
    }
}

#[test]
fn first_picture_recap_with_no_loss_keeps_the_same_measurement_and_budget() {
    let run = |recap| {
        let key = Key {
            missing_report: 0,
            ..FIRST
        };
        let (mut tx, tail) = key_with_missing_report(key, true);
        let mut body = encode_feedback_v2(&key_ack(), &[], Some(&tail));
        if recap {
            let prefix = ArrivalReport {
                base_seq: 0,
                arrivals: (0..10u64)
                    .map(|n| Some(Time(215_000 + n * key.recv_us / u64::from(key.sent - 1))))
                    .collect(),
            };
            let mut history = reports::StartupHistory::default();
            let mut partial = encode_feedback_v2(&Feedback::default(), &[], Some(&prefix));
            history.protect(&mut partial, 1100);
            let prior = body.len();
            history.protect(&mut body, 1100);
            assert!(body.len() > prior);
        }
        tx.on_feedback_datagram(Time(440_000), &body).unwrap();
        let measures = tx.take_measures();
        assert_eq!(measures.len(), 1);
        assert_eq!(measures[0].arrived, key.sent);
        let probes: Vec<_> = tx.take_probes().into_iter().map(|p| p.target_bps).collect();
        let plan = tx.frame_budget_at(Time(453_333));
        (
            tx.rate_bps(),
            probes,
            plan.inputs.link_bps,
            plan.frame.bytes,
            plan.encoder_bps,
            plan.burst_limit,
        )
    };
    assert_eq!(run(true), run(false));
}
