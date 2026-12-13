//! 同一份报告中，已覆盖的中间缺口与尚未覆盖的尾片不具备同等信息。
//! 使用实际发送回调登记原片。接收时钟刻意与发送时钟错开。
use super::*;

fn sender(base: u32) -> MediaSender {
    let mut tx = MediaSender::new(cfg(), Box::new(FakeEncoder::default()));
    tx.set_reports(true);
    let packets = tx
        .on_frame(Time::ZERO, &Screen::new(16, 16, 1), true, 40_000)
        .unwrap();
    let mut count = 0;
    for (i, p) in (0u32..).zip(packets.iter().filter(|p| p.flags & FLAG_PARITY == 0)) {
        tx.on_packet_sent(Time::ZERO, base.wrapping_add(i), p);
        count += 1;
    }
    assert!(count >= 6);
    tx
}

fn request(base: u32, arrived: &[bool], missing: &[u16]) -> Vec<u8> {
    let report = ArrivalReport {
        base_seq: base,
        arrivals: arrived
            .iter()
            .zip(0u64..)
            .map(|(&ok, i)| ok.then_some(Time(9_000_000 + i * 250)))
            .collect(),
    };
    let nacks: Vec<_> = missing.iter().map(|&i| (1, i)).collect();
    encode_feedback_v2(&Feedback::default(), &nacks, Some(&report))
}

fn answer(tx: &mut MediaSender, now: u64, msg: &[u8]) -> Vec<u16> {
    tx.on_feedback_datagram(Time(now), msg)
        .unwrap()
        .iter()
        .map(|p| p.fragment.unwrap().1)
        .collect()
}

#[test]
fn mixed_first_repair_serves_the_hole_then_rechecks_the_tail_even_without_new_progress() {
    for base in [10, u32::MAX - 2] {
        let mut tx = sender(base);
        let msg = request(base, &[true, false, true], &[1, 3, 4]);
        assert_eq!(answer(&mut tx, 60_000, &msg), [1]);
        assert_eq!(tx.stats().nack_requests, 3);
        assert_eq!(tx.stats().resend_capped, 0);
        assert_eq!(tx.stats().resend_unsent, 0);
        assert_eq!(tx.stats().resend_skipped, 0);
        // 1 还在补发队列，未覆盖的两片不得被再次延后。
        assert_eq!(answer(&mut tx, 80_000, &msg), [3, 4]);
    }
}

#[test]
fn next_mixed_request_cannot_defer_the_same_tail_twice() {
    let mut tx = sender(10);
    let msg = request(10, &[true, false, true], &[1, 3, 5]);
    assert_eq!(answer(&mut tx, 60_000, &msg), [1]);
    let next = request(13, &[false, true], &[3, 5]);
    assert_eq!(answer(&mut tx, 80_000, &next), [3, 5]);
}

#[test]
fn a_suffix_without_an_eligible_hole_still_gets_immediate_service() {
    let mut tx = sender(10);
    let tail = request(10, &[true, true, true], &[3, 4]);
    assert_eq!(answer(&mut tx, 60_000, &tail), [3, 4]);
    let mut tx = sender(10);
    let prior = encode_feedback_v2(&Feedback::default(), &[(1, 1)], None);
    assert_eq!(answer(&mut tx, 55_000, &prior), [1]);
    let mixed = request(10, &[true, false, true], &[1, 3, 4]);
    assert_eq!(answer(&mut tx, 60_000, &mixed), [3, 4]);
}

#[test]
fn a_late_report_must_not_rewind_the_observed_boundary() {
    let mut tx = sender(10);
    let newer = request(13, &[false, true], &[]);
    assert!(answer(&mut tx, 50_000, &newer).is_empty());
    let older = request(10, &[true, false, true], &[1, 3, 5]);
    assert_eq!(answer(&mut tx, 60_000, &older), [1, 3, 5]);
}

#[test]
fn whole_frame_and_unreported_requests_keep_their_original_coverage() {
    let mut tx = sender(10);
    let all = request(10, &[true, false, true], &[WHOLE_FRAME]);
    let before = tx.recent.back().unwrap().packets.len();
    assert_eq!(answer(&mut tx, 60_000, &all).len(), before);
    let mut tx = sender(10);
    let empty = encode_feedback_v2(&Feedback::default(), &[(1, 1), (1, 3)], None);
    assert_eq!(answer(&mut tx, 60_000, &empty), [1, 3]);
}
