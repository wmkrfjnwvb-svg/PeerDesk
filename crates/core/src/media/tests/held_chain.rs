//! 参考的缺口、依赖它的帧是否完整，两条证据均来自重组器。
use super::*;

fn receive(rx: &mut MediaReceiver, id: u32, parent: u32, parts: usize, at: u64) {
    let packets = fragment(id, parent, &vec![0; parts], 1).unwrap();
    rx.reassembler.push(Time(at), packets[0].clone()).unwrap();
}

fn partial(parts: usize, child: usize) -> MediaReceiver {
    let mut rx = MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
    rx.set_reports(true);
    rx.set_probe_ids(true);
    rx.set_keyframe_grace(true);
    rx.set_fec(Fec::Rs);
    receive(&mut rx, 1, 0, parts, 0);
    receive(&mut rx, 2, 1, child, 80_000);
    rx
}

fn request(rx: &mut MediaReceiver, at: u64) {
    let (_, wire, _) = decode_feedback_v2(&rx.feedback_datagram(Time(at))).unwrap();
    assert!(wire.contains(&(1, 1)));
}

#[test]
fn a_held_grandchild_is_blocked_by_its_grandparent() {
    let mut rx = partial(2, 3);
    request(&mut rx, 100_000);
    receive(&mut rx, 3, 2, 1, 200_000);
    assert_eq!(rx.reassembly().held, 1);
    let expired = rx.settle(Time(267_364)).1;
    if cfg!(feature = "h264-held-chain") {
        assert!(expired.is_empty());
        let retry = fragment(1, 0, &[0; 2], 1).unwrap();
        assert!(rx
            .reassembler
            .push(Time(316_619), retry[1].clone())
            .unwrap()
            .is_some());
        assert!(
            rx.reassembler.take_ready().is_none(),
            "直接后继仍在等自己的片"
        );
    } else {
        assert_eq!(expired, [1]);
    }
}

#[test]
fn multiple_missing_symbols_or_no_complete_picture_do_not_qualify() {
    for (count, child) in [(3, 1), (2, 5)] {
        let mut rx = partial(count, child);
        request(&mut rx, 100_000);
        assert_eq!(rx.settle(Time(FRAME_DEADLINE_US)).1, [1]);
    }
    let mut rx = partial(2, 3);
    request(&mut rx, 100_000);
    receive(&mut rx, 5, 4, 1, 200_000);
    assert_eq!(rx.reassembly().held, 1);
    assert_eq!(rx.settle(Time(FRAME_DEADLINE_US)).1, [1]);
}

#[test]
fn only_an_actual_request_counts_and_repeats_do_not_move_the_deadline() {
    let mut rx = partial(2, 1);
    assert!(rx.wants_nack(Time(100_000)));
    assert_eq!(rx.settle(Time(FRAME_DEADLINE_US)).1, [1]);
    let mut rx = partial(2, 1);
    request(&mut rx, 100_000);
    request(&mut rx, 200_000);
    if cfg!(feature = "h264-held-chain") {
        assert!(rx.settle(Time(349_999)).1.is_empty());
    }
    assert_eq!(rx.settle(Time(350_000)).1, [1]);
}

#[test]
fn grace_report_keeps_progress_after_the_last_normal_request() {
    let mut rx = partial(2, 1);
    request(&mut rx, 100_000);
    request(&mut rx, FRAME_DEADLINE_US - 1);
    let (_, expired) = rx.settle(Time(FRAME_DEADLINE_US));
    let (_, wire, _) = decode_feedback_v2(&rx.feedback_datagram(Time(FRAME_DEADLINE_US))).unwrap();
    if cfg!(feature = "h264-grace-report") {
        assert!(expired.is_empty());
        assert_eq!(wire, [(1, PROGRESS | 1)]);
        let retry = fragment(1, 0, &[0; 2], 1).unwrap();
        let restored = rx
            .reassembler
            .push(Time(260_000), retry[1].clone())
            .unwrap()
            .unwrap();
        assert_eq!(restored.frame_id, 1);
        assert_eq!(rx.reassembler.take_ready().unwrap().frame_id, 2);
    } else if cfg!(feature = "h264-held-chain") {
        assert_eq!(wire, [(1, PROGRESS | 1), (1, 1)]);
    } else {
        assert_eq!(expired, [1]);
    }
}

#[test]
fn grace_report_preserves_the_requests_for_other_live_frames() {
    let mut rx = partial(2, 3);
    request(&mut rx, 100_000);
    receive(&mut rx, 3, 2, 1, 200_000);
    rx.settle(Time(FRAME_DEADLINE_US));
    let (_, wire, _) = decode_feedback_v2(&rx.feedback_datagram(Time(FRAME_DEADLINE_US))).unwrap();
    assert!(wire.ends_with(&[(2, 1), (2, 2)]));
    if cfg!(feature = "h264-grace-report") {
        assert_eq!(wire, [(2, PROGRESS | 1), (1, PROGRESS | 1), (2, 1), (2, 2)]);
    }
}
