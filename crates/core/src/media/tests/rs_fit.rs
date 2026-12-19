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

#[test]
fn large_delta_pacing_stays_with_originals_and_leaves_repairs_alone() {
    use crate::pacer::Pacer;
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: 30_000_000,
            max_bps: 30_000_000,
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_fec(Fec::Rs);
    let ack = Feedback {
        queue_delay_us: 26_500,
        ..Feedback::default()
    };
    tx.on_feedback_datagram(Time(60_000), &encode_feedback_v2(&ack, &[], None))
        .unwrap();
    let now = Time(70_000);
    let mut job = tx.start_frame(now, 50_000);
    job.rate_bps = 7_896_000;
    job.link_bps = 21_000_000;
    let out = tx
        .finish_frame(
            now,
            &job,
            Some(closed_service_payload(337_893, false, 22)),
            false,
        )
        .unwrap();
    assert!(out.len() >= 256 && out.iter().all(|p| p.flags & FLAG_PARITY == 0));
    let mut retry = out[0].clone();
    retry.kind = PacketKind::Retransmit;
    let mut pacer = Pacer::new(now);
    pacer.push(out);
    let normal = tx.pacing_bps(false);
    assert!(normal > job.rate_bps);
    let expected = if cfg!(feature = "h264-large-frame-pacing") {
        job.rate_bps
    } else {
        normal
    };
    assert_eq!(tx.dispatch_bps(now, &pacer, false), expected);
    let first = pacer.pop_ready(now, expected);
    assert!(!first.is_empty());
    assert_eq!(tx.dispatch_bps(now, &pacer, false), expected);
    pacer.push_front(vec![retry]);
    assert_eq!(tx.dispatch_bps(now, &pacer, false), normal);
}

#[cfg(feature = "h264-large-frame-pacing")]
#[test]
fn original_pacing_requires_fresh_pressure_and_an_unprotected_delta() {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.set_reports(true);
    tx.set_fec(Fec::Rs);
    let now = Time(10_000);
    let mut job = tx.start_frame(now, 20_000);
    job.link_bps = 20_000_000;
    job.rate_bps = 8_000_000;
    let limit = |s: &MediaSender, job: &FrameJob| s.large_frame_pace(now, job, false, 291, 347_205);
    assert_eq!(limit(&tx, &job), None);
    for delay in [0, 26_500] {
        let ack = Feedback {
            queue_delay_us: delay,
            ..Feedback::default()
        };
        tx.on_feedback_datagram(now, &encode_feedback_v2(&ack, &[], None))
            .unwrap();
        assert_eq!(limit(&tx, &job), (delay > 0).then_some(8_000_000));
    }
    assert_eq!(tx.large_frame_pace(now, &job, true, 291, 347_205), None);
    assert_eq!(tx.large_frame_pace(now, &job, false, 255, 347_205), None);
    assert_eq!(tx.large_frame_pace(now, &job, false, 291, 250_000), None);
    assert_eq!(tx.large_frame_pace(now, &job, false, 291, 1_000_001), None);
    assert_eq!(
        tx.large_frame_pace(now.plus(tx.cfg.deadline_us + 1), &job, false, 291, 347_205),
        None
    );
    job.rate_stale = true;
    assert_eq!(limit(&tx, &job), None);
    job.rate_stale = false;
    job.rate_bps = 10_000_001;
    assert_eq!(limit(&tx, &job), None);
    job.rate_bps = 8_000_000;
    tx.set_fec(Fec::Xor);
    assert_eq!(limit(&tx, &job), None);
    tx.set_fec(Fec::Rs);
    tx.set_reports(false);
    assert_eq!(limit(&tx, &job), None);
}
