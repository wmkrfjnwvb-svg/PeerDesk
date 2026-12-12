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

fn after_report(spacing: u64, fps: u32, next_size: usize) -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            fps,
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
    let sent = Time(75_000u64.max(1_000_000 / u64::from(fps)));
    let next = encode(&mut tx, sent, false, next_size);
    for (seq, packet) in (u32::try_from(packets.len()).unwrap()..).zip(&next) {
        tx.on_packet_sent(sent, seq, packet);
    }
    tx
}

#[test]
fn one_batch_raises_the_rate_without_immediately_expanding_admission() {
    let mut tx = after_report(0, 30, 11_700);
    assert!((10_500..13_125).contains(&tx.in_flight()));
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
    let tx = after_report(1_000, 30, 11_700);
    assert!(!tx.in_flight_full(Time(150_000)));
}

#[test]
fn the_two_frame_floor_uses_the_same_admission_rate() {
    // 10 fps 下两帧下限决定准入，直接按 RTT 算出的两档窗口都小于这帧。
    let tx = after_report(0, 10, 20_000);
    assert!((15_750..23_624).contains(&tx.in_flight()));
    assert!(tx.in_flight_full(Time(150_000)));
    assert!(!tx.in_flight_full(Time(165_000)));
}

fn first_raise() -> crate::framecc::FrameCc {
    let mut cc = crate::framecc::FrameCc::new(Profile::STABLE, 1_000_000, 100_000, 8_000_000);
    ownership_reported_frame(&mut cc, 1, 3, (0, 0), (25_000, 1_000), 60_000);
    cc.on_report(Time(65_000), &[], 51_000);
    assert_eq!(cc.admission_bps(Time(70_000), IN_FLIGHT_EXTRA_US), 700_000);
    cc
}

#[test]
fn another_burst_only_defers_its_own_increase() {
    let mut cc = first_raise();
    let previous = cc.rate_bps();
    ownership_reported_frame(&mut cc, 2, 3, (70_000, 0), (95_000, 1_000), 125_000);
    assert!(cc.rate_bps() > previous);
    assert_eq!(
        cc.admission_bps(Time(125_000), IN_FLIGHT_EXTRA_US),
        previous
    );
}

#[test]
fn independent_evidence_releases_the_guard_before_timeout() {
    let mut measured = first_raise();
    ownership_reported_frame(
        &mut measured,
        2,
        3,
        (70_000, 1_000),
        (95_000, 1_000),
        125_000,
    );
    assert_eq!(
        measured.admission_bps(Time(125_000), IN_FLIGHT_EXTRA_US),
        measured.rate_bps()
    );
    let mut probe = first_raise();
    probe.on_start_probe(Time(80_000), 2_000_000);
    assert_eq!(
        probe.admission_bps(Time(80_000), IN_FLIGHT_EXTRA_US),
        probe.rate_bps()
    );
    let mut limited = first_raise();
    let before = limited.rate_bps();
    ownership_reported_frame(&mut limited, 2, 3, (70_000, 0), (95_000, 14_000), 150_000);
    assert!(limited.rate_bps() < before);
    assert_eq!(
        limited.admission_bps(Time(150_000), IN_FLIGHT_EXTRA_US),
        limited.rate_bps()
    );
}
