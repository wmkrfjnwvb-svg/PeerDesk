//! 单批原片可以即刻测量；同一条下界能否马上放宽下一帧之后的准入要独立验证。
use super::*;

fn encode(tx: &mut MediaSender, now: Time, key: bool, size: usize) -> Vec<Outgoing> {
    let job = tx.start_frame(now, 50_000);
    let header = FrameHeader {
        codec: Codec::H264,
        key,
        width: 640,
        height: 480,
    };
    let encoded = EncodedFrame {
        payload: header.frame(&vec![7; size]),
        key,
        qp: None,
    };
    tx.finish_frame(now, &job, Some(encoded), false).unwrap()
}

fn after_report(spacing: u64) -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 1_000_000,
            profile: Profile::STABLE,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    let mut rx = MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
    tx.set_reports(true);
    rx.set_reports(true);
    let packets = encode(&mut tx, Time::ZERO, true, 3000);
    for (seq, packet) in (0u32..).zip(&packets) {
        let sent = Time(u64::from(seq) * spacing);
        tx.on_packet_sent(sent, seq, packet);
        let at = Time(25_000 + u64::from(seq) * 1_000);
        rx.on_datagram_deferred(at, sent, seq, packet.flags, &packet.body)
            .unwrap();
    }
    let report = rx.feedback_datagram(Time(40_000));
    tx.on_feedback_datagram(Time(65_000), &report).unwrap();
    assert_eq!(tx.take_measures().len(), 1);
    assert_eq!(tx.rate_bps(), 1_050_000, "末帧即时提速");
    assert!(!tx.in_flight_full(Time(75_000)), "首个后继帧不受限");
    let next = encode(&mut tx, Time(75_000), false, 11_700);
    for (seq, packet) in (u32::try_from(packets.len()).unwrap()..).zip(&next) {
        tx.on_packet_sent(Time(75_000), seq, packet);
    }
    assert!((10_500..13_125).contains(&tx.in_flight()));
    tx
}

#[test]
fn one_batch_raises_the_rate_without_immediately_expanding_admission() {
    let mut tx = after_report(0);
    assert!(
        tx.in_flight_full(Time(150_000)),
        "单批次下界不能立即放宽在途上限"
    );
    assert!(tx.in_flight_full(Time(164_999)));
    assert!(
        !tx.in_flight_full(Time(165_000)),
        "无后续报告时到一个在途窗口释放"
    );
    assert!(tx.take_measures().is_empty(), "释放不重复采样");
    assert_eq!(tx.rate_bps(), 1_050_000);
}

#[test]
fn a_measured_send_span_can_expand_admission_right_away() {
    let tx = after_report(1_000);
    assert!(!tx.in_flight_full(Time(150_000)));
}
