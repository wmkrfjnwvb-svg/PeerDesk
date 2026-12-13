//! 生成请求与测试有没有缺片分开，同一份请求重报不能无限续期。
use super::*;

fn request(rx: &mut MediaReceiver, at: u64) {
    let (_, wire, _) = decode_feedback_v2(&rx.feedback_datagram(Time(at))).unwrap();
    assert!(wire.contains(&(1, 1)));
}

fn receiver(child: u64, complete: bool) -> MediaReceiver {
    let mut rx = MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
    rx.set_reports(true);
    rx.set_probe_ids(true);
    rx.set_keyframe_grace(true);
    let parent = fragment(1, 0, &[0; 2], 1).unwrap();
    rx.reassembler.push(Time::ZERO, parent[0].clone()).unwrap();
    request(&mut rx, 30_000);
    let packets = fragment(2, 1, &[0; 2], if complete { 2 } else { 1 }).unwrap();
    rx.reassembler
        .push(Time(child), packets[0].clone())
        .unwrap();
    rx
}

#[test]
fn a_request_for_a_blocking_reference_can_still_be_answered() {
    // 02683/4、/6，时刻从参考帧首片起算。
    for (child, report, old_check, repair) in [
        (86_558, 87_364, 267_364, 316_619),
        (50_535, 65_785, 265_785, 278_538),
    ] {
        let mut rx = receiver(child, false);
        request(&mut rx, report);
        let (_, expired) = rx.settle(Time(old_check));
        if cfg!(feature = "h264-dependent-repair") {
            assert!(expired.is_empty());
            let parent = fragment(1, 0, &[0; 2], 1).unwrap();
            assert!(rx
                .reassembler
                .push(Time(repair), parent[1].clone())
                .unwrap()
                .is_some());
        } else {
            assert_eq!(expired, [1]);
        }
    }
}

#[test]
fn a_held_child_is_relevant_but_repeated_reports_do_not_renew_the_window() {
    let mut rx = receiver(80_000, true);
    request(&mut rx, 100_000);
    request(&mut rx, 200_000);
    if cfg!(feature = "h264-dependent-repair") {
        assert!(rx.settle(Time(349_999)).1.is_empty());
    }
    assert_eq!(rx.settle(Time(350_000)).1, [1]);
    assert!(rx.reassembler.take_ready().is_none());
}

#[test]
fn neither_a_prior_unrelated_request_nor_reading_the_holes_is_a_new_request() {
    let mut rx = receiver(80_000, true);
    assert!(rx.wants_nack(Time(100_000)));
    assert_eq!(rx.settle(Time(FRAME_DEADLINE_US)).1, [1]);
}
