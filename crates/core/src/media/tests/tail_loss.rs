use super::*;
use crate::pacer::Pacer;

const RTT: u64 = 50_000;

fn sender() -> MediaSender {
    sender_at(8_000_000)
}

fn sender_at(start_bps: u64) -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps,
            deadline_us: 250_000,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_reports(true);
    tx.set_probe_ids(true);
    tx.set_fec(Fec::Rs);
    tx.set_profile(Profile::WIRELESS);
    tx.set_small_copies(true);
    tx.set_tail_probe(true);
    tx
}

/// 编一帧并全部交网，返回发出的包。
fn publish(tx: &mut MediaSender, at: u64, bytes: usize, seq: &mut u32) -> Vec<Outgoing> {
    let at = Time(at);
    tx.screen_changed(at);
    let job = tx.start_frame(at, RTT);
    let key = job.frame_id == 1;
    let payload = closed_service_payload(bytes, key, 24);
    let out = tx.finish_frame(at, &job, Some(payload), false).unwrap();
    for packet in &out {
        tx.on_packet_sent(at, *seq, packet);
        *seq += 1;
    }
    out
}

fn report(tx: &mut MediaSender, at: u64, floor: u32, queue_us: u32, loss: u16) {
    let feedback = Feedback {
        floor,
        delivered: u32::MAX,
        queue_delay_us: queue_us,
        loss_permille: loss,
        recv_bytes_per_s: 125_000,
    };
    let body = encode_feedback_v2(&feedback, &[], None);
    tx.on_feedback_datagram(Time(at), &body).unwrap();
}

/// 第一帧已送达，第二帧是一片的小帧，发出后没有回音。
fn silent() -> (MediaSender, Pacer) {
    let mut tx = sender();
    let mut seq = 0;
    publish(&mut tx, 0, 4_000, &mut seq);
    report(&mut tx, 60_000, 1, 0, 0);
    tx.rtt_us = RTT;
    publish(&mut tx, 100_000, 300, &mut seq);
    (tx, Pacer::new(Time(0)))
}

#[test]
fn a_silent_last_frame_is_resent_once_after_a_round_trip_and_a_report() {
    let (mut tx, pacer) = silent();
    assert!(tx.take_tail_probe(Time(169_999), &pacer).is_none());
    let packet = tx.take_tail_probe(Time(170_000), &pacer).unwrap();
    assert_eq!(packet.kind, PacketKind::Retransmit);
    assert_eq!(packet.fragment, Some((2, 0)));
    assert_eq!((tx.stats().tail_probes, tx.stats().retransmitted), (1, 1));
    tx.on_packet_sent(Time(170_000), 99, &packet);
    for at in [171_000, 300_000, 600_000] {
        assert!(tx.take_tail_probe(Time(at), &pacer).is_none(), "一帧只一次");
    }
    // 一个往返以后才确认：是重发的那份到了
    report(&mut tx, 225_000, 2, 0, 0);
    assert_eq!(tx.stats().tail_rescues, 1);
}

#[test]
fn a_probe_that_was_not_needed_doubles_the_wait_until_one_helps() {
    let (mut tx, pacer) = silent();
    let mut seq = 50;
    let (mut at, mut wait) = (100_000, 20_000);
    for frame in 2..=6 {
        assert!(tx
            .take_tail_probe(Time(at + RTT + wait - 1), &pacer)
            .is_none());
        let sent = at + RTT + wait;
        let packet = tx.take_tail_probe(Time(sent), &pacer).unwrap();
        tx.on_packet_sent(Time(sent), seq, &packet);
        seq += 1;
        // 原片的确认几毫秒后就到了
        report(&mut tx, sent + 5_000, frame, 0, 0);
        wait = (wait * 2).min(160_000);
        at += 1_000_000;
        publish(&mut tx, at, 300, &mut seq);
    }
    assert_eq!((wait, tx.stats().tail_rescues), (160_000, 0));
    let sent = at + RTT + wait;
    let packet = tx.take_tail_probe(Time(sent), &pacer).unwrap();
    tx.on_packet_sent(Time(sent), seq, &packet);
    report(&mut tx, sent + RTT, 7, 0, 0);
    publish(&mut tx, at + 1_000_000, 300, &mut seq);
    let early = at + 1_000_000 + RTT + 20_000;
    assert!(
        tx.take_tail_probe(Time(early), &pacer).is_some(),
        "补上一次就恢复"
    );
}

#[test]
fn queues_pending_work_and_partial_receipts_stop_the_probe() {
    let due = Time(200_000);
    // 在排队
    let (mut tx, pacer) = silent();
    report(&mut tx, 130_000, 1, 30_001, 0);
    assert!(tx.take_tail_probe(Time(400_000), &pacer).is_none());
    // 节奏器里还有东西
    let (mut tx, mut pacer) = silent();
    pacer.push(publish(&mut sender(), 0, 300, &mut 0));
    assert!(tx.take_tail_probe(due, &pacer).is_none());
    // 收端已经来要过
    let (mut tx, pacer) = silent();
    tx.flight.report(Time(150_000), &[], &[(2, 0)]);
    assert!(tx.take_tail_probe(due, &pacer).is_none());
    // 关掉
    let (mut tx, pacer) = silent();
    tx.set_tail_probe(false);
    assert!(tx.take_tail_probe(due, &pacer).is_none());
}

#[test]
fn small_frames_get_one_more_copy_only_after_a_recent_loss_without_a_queue() {
    let (mut tx, _) = silent();
    let mut seq = 50;
    let mut count = |tx: &mut MediaSender, at, bytes| publish(tx, at, bytes, &mut seq).len();
    assert_eq!(count(&mut tx, 300_000, 300), 2, "没丢过包");
    report(&mut tx, 320_000, 3, 0, 100);
    report(&mut tx, 340_000, 3, 0, 100);
    assert_eq!(count(&mut tx, 350_000, 300), 2, "偶尔丢一两次不算");
    report(&mut tx, 360_000, 4, 0, 100);
    assert_eq!(count(&mut tx, 400_000, 300), 3);
    assert_eq!(tx.stats().small_copies, 1);
    let many = count(&mut tx, 500_000, 2_000);
    assert_eq!(many, 3, "两片原片加一片校验，不多发");
    report(&mut tx, 560_000, 6, 30_001, 100);
    assert_eq!(count(&mut tx, 600_000, 300), 2, "在排队");
    report(&mut tx, 660_000, 7, 0, 0);
    assert_eq!(count(&mut tx, 700_000, 300), 3);
    assert_eq!(count(&mut tx, 10_400_000, 300), 2, "十秒内不到三次");
}

#[test]
fn a_narrow_link_does_not_pay_for_copies() {
    for (bps, packets) in [(8_000_000, 3), (700_000, 2)] {
        let mut tx = sender_at(bps);
        let mut seq = 0;
        for k in 1..=3 {
            publish(&mut tx, k * 100_000, 300, &mut seq);
            report(
                &mut tx,
                k * 100_000 + 50_000,
                u32::try_from(k).unwrap(),
                0,
                100,
            );
        }
        assert_eq!(
            publish(&mut tx, 400_000, 300, &mut seq).len(),
            packets,
            "{bps}"
        );
    }
}

fn ack_sender() -> MediaSender {
    let mut tx = sender();
    tx.set_ack_probe(true);
    tx.rtt_us = RTT;
    tx
}

/// 第一个关键帧一直没有回音，返回催了的时刻。每次催的那一片都马上交网。
fn asked_times(tx: &mut MediaSender, from: u64, until: u64, seq: &mut u32) -> Vec<u64> {
    let pacer = Pacer::new(Time(0));
    let mut times = Vec::new();
    for at in (from..until).step_by(5_000) {
        if let Some(packet) = tx.take_ack_probe(Time(at), &pacer) {
            assert_eq!(packet.kind, PacketKind::Retransmit);
            tx.on_packet_sent(Time(at), *seq, &packet);
            *seq += 1;
            times.push(at);
        }
    }
    times
}

#[test]
fn an_unconfirmed_key_frame_is_asked_about_with_doubling_gaps() {
    let mut tx = ack_sender();
    let mut seq = 0;
    publish(&mut tx, 0, 4_000, &mut seq);
    tx.rtt_us = RTT;
    assert!(tx.key_pending());
    // 一个往返、20 毫秒、再加这一帧的传输时间，量到 75 毫秒；之后约两倍、四倍
    let times = asked_times(&mut tx, 0, 600_000, &mut seq);
    assert_eq!(times, [75_000, 225_000, 520_000]);
    assert_eq!(tx.stats().ack_probes, 3);
    report(&mut tx, 610_000, 1, 0, 0);
    assert!(!tx.key_pending());
    assert!(asked_times(&mut tx, 615_000, 2_000_000, &mut seq).is_empty());
}

#[test]
fn a_partial_receipt_restarts_the_wait_and_the_switch_turns_it_off() {
    let mut tx = ack_sender();
    let mut seq = 0;
    publish(&mut tx, 0, 4_000, &mut seq);
    tx.rtt_us = RTT;
    assert_eq!(
        asked_times(&mut tx, 0, 100_000, &mut seq),
        [75_000],
        "先催一次"
    );
    tx.flight.report(Time(120_000), &[(1, 2)], &[]);
    let times = asked_times(&mut tx, 120_000, 400_000, &mut seq);
    assert_eq!(times, [195_000, 345_000], "有新进展就从头等");
    tx.set_ack_probe(false);
    assert!(asked_times(&mut tx, 400_000, 1_000_000, &mut seq).is_empty());
}

#[test]
fn a_lost_receipt_does_not_make_the_link_look_slow() {
    let mut tx = ack_sender();
    let mut seq = 0;
    publish(&mut tx, 0, 4_000, &mut seq);
    tx.rtt_us = RTT;
    asked_times(&mut tx, 0, 300_000, &mut seq);
    let sent = Time(0);
    assert_eq!(tx.delivery_us(Time(300_000), 1, sent), 75_000);
    assert_eq!(
        tx.delivery_us(Time(100_000), 1, sent),
        100_000,
        "催完不到一个往返就来的是原来的回报"
    );
    assert_eq!(tx.delivery_us(Time(300_000), 2, sent), 300_000);
}

#[test]
fn a_slow_link_is_given_time_to_carry_the_picture() {
    let first = |bytes| {
        let mut tx = ack_sender();
        let mut seq = 0;
        publish(&mut tx, 0, bytes, &mut seq);
        tx.rtt_us = RTT;
        let times = asked_times(&mut tx, 0, 2_000_000, &mut seq);
        let extra = 36_000 * 8_000_000 / tx.pacing_bps(false);
        (times.first().copied().unwrap_or(u64::MAX), extra)
    };
    let ((small, _), (large, extra)) = (first(4_000), first(40_000));
    // 多等的就是多出来的 36 KB 的传输时间；每 5 毫秒问一次
    assert!(
        (large - small).abs_diff(extra) <= 5_000,
        "{small} {large} {extra}"
    );
}
