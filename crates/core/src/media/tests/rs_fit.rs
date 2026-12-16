use super::*;

fn delta(size: usize) -> (MediaSender, Vec<Outgoing>) {
    queued_delta(size, 0, Some(0))
}

fn queued_delta(
    size: usize,
    queue_delay_us: u32,
    changed: Option<u64>,
) -> (MediaSender, Vec<Outgoing>) {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 826_308,
            min_bps: 826_308,
            max_bps: 826_308,
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_fec(Fec::Rs);
    tx.set_probe_ids(true);
    let job = tx.start_frame(Time::ZERO, 51_000);
    let key = tx
        .finish_frame(
            Time::ZERO,
            &job,
            Some(ownership_key_payload(867, (640, 360))),
            false,
        )
        .unwrap();
    for (seq, packet) in (0..).zip(&key) {
        tx.on_packet_sent(Time::ZERO, seq, packet);
    }
    let ack = Feedback {
        floor: 1,
        queue_delay_us,
        delivered: 1,
        ..Feedback::default()
    };
    if let Some(time) = changed {
        tx.screen_changed(Time(time));
    }
    tx.on_feedback_datagram(Time(60_000), &encode_feedback_v2(&ack, &[], None))
        .unwrap();
    if changed.is_some() {
        tx.screen_changed(Time(199_999));
    }
    let job = tx.start_frame(Time(200_000), 51_000);
    let packets = tx
        .finish_frame(
            Time(200_000),
            &job,
            Some(closed_service_payload(size, false, 24)),
            false,
        )
        .unwrap();
    for (seq, packet) in (20..).zip(&packets) {
        tx.on_packet_sent(Time(201_000), seq, packet);
    }
    (tx, packets)
}

#[test]
fn fit_rs_delta_in_rate_window_without_changing_packet_count_or_recovery() {
    let (tx, packets) = delta(8222);
    assert_eq!(packets.len(), 10);
    assert_eq!(tx.admission(Time(201_000)).rate_window_bytes, 10432);
    assert_eq!(tx.in_flight(), 10410);
    let mut rx = Reassembler::new(250_000, 4);
    rx.set_fec(Fec::Rs);
    let mut display = None;
    for p in packets.iter().skip(2) {
        let mut r = Reader::new(&p.body);
        let header = VideoHeader::decode(&mut r).unwrap();
        display = rx
            .push(
                Time(200_000),
                VideoPacket {
                    header,
                    parity: p.flags & FLAG_PARITY != 0,
                    data: r.rest().to_vec(),
                },
            )
            .unwrap();
    }
    assert_eq!(
        display.unwrap().data,
        closed_service_payload(8222, false, 24).payload
    );
    assert_eq!(rx.stats().recovered, 2);
}

#[test]
fn keep_original_width_if_already_fitting_or_still_too_large() {
    for size in [7538, 10265] {
        let (_, packets) = delta(size);
        assert_eq!(packets[0].body.len(), 1174);
    }
}

#[test]
fn parity_savings_reduce_real_flight_without_creating_new_reference_credit() {
    let (mut tx, _) = delta(8222);
    let at = Time(266_667);
    let before = tx.admission(at);
    assert_eq!(before.recent_bytes, 10410);
    assert_eq!(tx.in_flight(), 10410);
    assert!(before.over_window(), "{before:?}");
    let ack = Feedback {
        floor: 2,
        delivered: 3,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(Time(266_668), &encode_feedback_v2(&ack, &[], None))
        .unwrap();
    assert!(!tx.admission(Time(266_669)).over_window());
    assert_eq!(tx.in_flight(), 0);
}

#[test]
fn keep_a_cheap_tail_if_its_replacement_exceeds_the_current_frame_share() {
    let (tx, packets) = queued_delta(8222, 60_230, Some(0));
    assert!(tx.frame_budget() < 1026);
    assert_eq!(packets[7].body.len(), 100);
    assert_eq!(tx.in_flight(), 10678);
}

#[test]
fn ordinary_refresh_and_fresh_input_have_no_latency_debt() {
    for started in [None, Some(49_001)] {
        let (tx, _) = queued_delta(8222, 0, started);
        assert_eq!(tx.in_flight(), 10678);
    }
    let (tx, _) = queued_delta(8222, 0, Some(49_000));
    assert_eq!(tx.in_flight(), 10410);
}

#[test]
fn encoding_and_reference_credit_have_independent_inclusive_limits() {
    // 8,222 B 均分后每列 1,028 B，末片 1,026 B，两个校验包合计节省 268 B。
    for (window, share, width) in [
        (10409, 1026, 1162),
        (10410, 1025, 1162),
        (10410, 1026, 1028),
        (10677, 1026, 1028),
        (10678, 1026, 1162),
    ] {
        assert_eq!(
            protection::fit_window(8222, 1162, 150, window, share),
            width
        );
    }
    // 两个原片加一个校验片也能按相同原则恢复。单片没有尾片可平衡。
    assert_eq!(protection::fit_window(1200, 1162, 150, 2000, 600), 600);
    assert_eq!(protection::fit_window(400, 1162, 150, 1000, 600), 1162);
    assert_eq!(protection::fit_window(1200, 1162, 0, 2000, 600), 1162);
    assert_eq!(
        protection::fit_window(65536, 65535, 150, 100000, 65535),
        32768
    );
    assert_eq!(
        protection::fit_window(65537, 65536, 150, 100000, 65535),
        65536
    );
}
