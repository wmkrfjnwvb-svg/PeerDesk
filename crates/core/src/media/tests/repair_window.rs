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
