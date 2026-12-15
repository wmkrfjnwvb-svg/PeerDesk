use super::*;

const DEADLINE: u64 = 250_000;

fn waiting() -> (MediaReceiver, Vec<VideoPacket>) {
    let mut rx = MediaReceiver::detached(Time::ZERO, DEADLINE);
    rx.set_reports(true);
    rx.set_probe_ids(true);
    rx.set_keyframe_grace(true);
    let parts = fragment(2, 1, &[5; 400], 100).unwrap();
    rx.reassembler.push(Time(0), parts[0].clone()).unwrap();
    (rx, parts)
}

#[test]
fn one_matching_response_keeps_the_next_requested_symbol_alive_without_claiming_progress() {
    // ms-02683/10。原片 1 先到，首个请求的副本随后到达，下一片还在排队。
    let (mut rx, parts) = waiting();
    let _ = rx.feedback_datagram(Time(17_693));
    rx.reassembler.push(Time(51_606), parts[1].clone()).unwrap();
    rx.reassembler
        .push(Time(281_059), parts[1].clone())
        .unwrap();
    assert_eq!(rx.reassembler.progress(1), [(2, PROGRESS | 2)]);
    assert!(rx.settle(Time(317_693)).1.is_empty());
    rx.reassembler
        .push(Time(331_673), parts[2].clone())
        .unwrap();
    let done = rx
        .reassembler
        .push(Time(413_518), parts[3].clone())
        .unwrap()
        .unwrap();
    assert_eq!(done.data, vec![5; 400]);
}

#[test]
fn repeating_one_requested_copy_cannot_rearm_its_own_wait() {
    let (mut rx, parts) = waiting();
    let _ = rx.feedback_datagram(Time(20_000));
    let _ = rx.feedback_datagram(Time(40_000));
    for us in [50_000, 280_000, 400_000, 520_000] {
        rx.reassembler.push(Time(us), parts[1].clone()).unwrap();
    }
    assert!(rx.settle(Time(529_999)).1.is_empty());
    assert_eq!(rx.settle(Time(530_000)).1, [2]);
}

#[test]
fn a_poll_or_a_conflicting_copy_cannot_buy_response_time() {
    for sent in [true, false] {
        let (mut rx, mut parts) = waiting();
        assert!(rx.wants_nack(Time(20_000)));
        if sent {
            let _ = rx.feedback_datagram(Time(20_000));
        }
        rx.reassembler.push(Time(50_000), parts[1].clone()).unwrap();
        if sent {
            parts[1].data[0] ^= 1;
        }
        rx.reassembler
            .push(Time(280_000), parts[1].clone())
            .unwrap();
        assert_eq!(rx.settle(Time(300_000)).1, [2]);
    }
}

#[test]
fn requested_but_already_expired_payload_cannot_renew_the_wait() {
    let (mut rx, parts) = waiting();
    let _ = rx.feedback_datagram(Time(20_000));
    rx.reassembler.push(Time(50_000), parts[1].clone()).unwrap();
    rx.reassembler
        .push(Time(300_000), parts[1].clone())
        .unwrap();
    assert_eq!(rx.settle(Time(300_000)).1, [2]);
}

#[test]
fn a_request_at_the_progress_deadline_cannot_chain_two_response_windows() {
    let (mut rx, parts) = waiting();
    let _ = rx.feedback_datagram(Time(20_000));
    rx.reassembler.push(Time(40_000), parts[1].clone()).unwrap();
    let progress = Time(50_000);
    rx.reassembler.push(progress, parts[2].clone()).unwrap();
    // 副本 1 使该帧仍可接收片 3。原静默期恰好用尽时，请求片 3 不应让副本 2 再续一次。
    let first_copy = Time(280_000);
    rx.reassembler.push(first_copy, parts[1].clone()).unwrap();
    let _ = rx.feedback_datagram(progress.plus(DEADLINE));
    assert_eq!(rx.reassembler.progress(1), [(2, PROGRESS | 3)]);
    rx.reassembler
        .push(Time(400_000), parts[2].clone())
        .unwrap();
    assert_eq!(rx.settle(first_copy.plus(DEADLINE)).1, [2]);
}

#[test]
fn a_live_request_for_the_rest_of_the_batch_can_be_answered_before_settlement() {
    // 首次请求时还缺 1、2、3。收到 1、2 后又请求 3。下一次轮询前收到 2 的副本。
    for renewed in [false, true] {
        let (mut rx, parts) = waiting();
        let _ = rx.feedback_datagram(Time(24_963));
        rx.reassembler.push(Time(52_790), parts[1].clone()).unwrap();
        rx.reassembler
            .push(Time(101_999), parts[2].clone())
            .unwrap();
        if renewed {
            let _ = rx.feedback_datagram(Time(344_963));
        }
        rx.reassembler
            .push(Time(359_162), parts[2].clone())
            .unwrap();
        assert_eq!(rx.reassembler.progress(1), [(2, PROGRESS | 3)]);
        let expired = rx.settle(Time(364_963)).1;
        if renewed {
            assert!(expired.is_empty());
            let full = rx
                .reassembler
                .push(Time(419_472), parts[3].clone())
                .unwrap()
                .unwrap();
            assert_eq!(full.data, vec![5; 400]);
        } else {
            assert_eq!(expired, [2]);
        }
    }
}

#[test]
fn repeating_a_request_alone_does_not_extend_the_reassembly_deadline() {
    let (mut rx, parts) = waiting();
    let _ = rx.feedback_datagram(Time(20_000));
    rx.reassembler.push(Time(50_000), parts[1].clone()).unwrap();
    let _ = rx.feedback_datagram(Time(299_999));
    assert_eq!(rx.settle(Time(300_000)).1, [2]);
    rx.reassembler
        .push(Time(300_001), parts[1].clone())
        .unwrap();
    assert!(rx.reassembler.progress(1).is_empty());
}
