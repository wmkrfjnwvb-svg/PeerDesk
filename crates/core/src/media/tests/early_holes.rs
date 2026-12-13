//! 验证真实反馈报文中的原有请求和附加中洞，不触发额外反馈。
use super::*;
use crate::transport::{fragment, rs_parity_for};

fn receiver() -> MediaReceiver {
    let mut rx = MediaReceiver::detached(Time::ZERO, 200_000);
    rx.set_probe_ids(true);
    rx.set_reports(true);
    rx.set_keyframe_grace(true);
    rx.set_fec(Fec::Rs);
    rx
}

fn receive(rx: &mut MediaReceiver, data: &[VideoPacket], at: u64, ids: &[usize]) {
    for &i in ids {
        assert!(rx
            .reassembler
            .push(Time(at), data[i].clone())
            .unwrap()
            .is_none());
    }
}

fn requests(rx: &mut MediaReceiver, at: u64) -> Vec<(u32, u16)> {
    let (_, wire, _) = decode_feedback_v2(&rx.feedback_datagram(Time(at))).unwrap();
    wire
}

#[test]
fn a_later_original_exposes_a_hole_but_never_the_unseen_tail() {
    let mut rx = receiver();
    let data = fragment(1, 1, &[0; 6], 1).unwrap();
    receive(&mut rx, &data, 0, &[0, 0]);
    assert_eq!(requests(&mut rx, 1), [(1, PROGRESS | 1)]);
    receive(&mut rx, &data, 2, &[2, 3]);
    assert!(!rx.wants_nack(Time(3)));
    let mut expected = vec![(1, PROGRESS | 3)];
    if cfg!(feature = "h264-early-holes") {
        expected.push((1, 1));
    }
    assert_eq!(requests(&mut rx, NACK_AFTER_US - 1), expected);
    assert_eq!(
        requests(&mut rx, NACK_AFTER_US),
        [(1, PROGRESS | 3), (1, 1), (1, 4), (1, 5)]
    );
}

#[test]
fn duplicate_parity_never_inflates_the_number_of_independent_symbols() {
    let mut rx = receiver();
    let data = fragment(1, 1, &[0; 6], 1).unwrap();
    receive(&mut rx, &data, 0, &[0, 2, 3]);
    receive(&mut rx, &rs_parity_for(&data, 200), 1, &[0, 0]);
    let mut expected = vec![(1, PROGRESS | 4)];
    if cfg!(feature = "h264-early-holes") {
        expected.extend([(1, 1), (1, 4)]);
    }
    assert_eq!(requests(&mut rx, 2), expected);
    assert_eq!(
        requests(&mut rx, NACK_AFTER_US),
        [(1, PROGRESS | 4), (1, 1), (1, 4), (1, 5)]
    );
}

#[test]
fn the_oldest_tails_keep_every_available_slot() {
    let mut rx = receiver();
    let old = fragment(1, 1, &[0; MAX_NACKS + 1], 1).unwrap();
    let young = fragment(2, 1, &[0; 6], 1).unwrap();
    receive(&mut rx, &old, 0, &[0]);
    receive(&mut rx, &young, NACK_AFTER_US - 1, &[3]);
    let mut expected = vec![(2, PROGRESS | 1), (1, PROGRESS | 1)];
    expected.extend((1u16..).take(MAX_NACKS - 2).map(|i| (1, i)));
    assert_eq!(requests(&mut rx, NACK_AFTER_US), expected);
}

#[test]
fn other_codecs_and_xor_keep_the_old_guard() {
    let data = fragment(1, 1, &[0; 6], 1).unwrap();
    for (grace, fec) in [(false, Fec::Rs), (true, Fec::Xor)] {
        let mut rx = receiver();
        rx.set_keyframe_grace(grace);
        rx.set_fec(fec);
        receive(&mut rx, &data, 0, &[0, 3]);
        assert_eq!(requests(&mut rx, 1), [(1, PROGRESS | 2)]);
    }
}
