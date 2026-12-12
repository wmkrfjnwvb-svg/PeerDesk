//! 参考帧消失，后继的校验包先到。按已有反馈拍取包，不额外发送反馈。
use super::*;

fn pair(id: u32) -> Vec<Outgoing> {
    let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
    tx.last_frame = id - 1;
    tx.set_profile(Profile::WIRELESS);
    tx.set_fec(Fec::Rs);
    let job = tx.start_frame(Time::ZERO, 51_000);
    let header = FrameHeader {
        codec: Codec::H264,
        key: id == 1,
        width: 320,
        height: 180,
    };
    let frame = EncodedFrame {
        payload: header.frame(&[1; 200]),
        key: header.key,
        qp: Some(30),
    };
    tx.finish_frame(Time::ZERO, &job, Some(frame), false)
        .unwrap()
}

fn receive(rx: &mut MediaReceiver, now: u64, seq: u32, p: &Outgoing) -> usize {
    rx.on_datagram_deferred(Time(now), Time::ZERO, seq, p.flags, &p.body)
        .unwrap()
        .len()
}

fn blocked(first: u32, both: bool) -> MediaReceiver {
    let mut rx = MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
    rx.set_keyframe_grace(true);
    rx.set_fec(Fec::Rs);
    rx.set_reports(true);
    assert_eq!(receive(&mut rx, 2_294_965, 513, &pair(1)[0]), 1);
    let _ = rx.feedback_datagram(Time(2_300_000));
    let next = pair(3);
    assert_eq!(receive(&mut rx, 2_493_422, first + 1, &next[1]), 0);
    if both {
        assert_eq!(receive(&mut rx, 2_494_376, first, &next[0]), 0);
    }
    rx
}

#[test]
fn request_only_the_blocking_reference_in_the_existing_report() {
    let mut rx = blocked(516, true);
    assert!(!rx.wants_nack(Time(2_500_000)));
    let (ack, nacks, report) = decode_feedback_v2(&rx.feedback_datagram(Time(2_500_000))).unwrap();
    assert_eq!(ack.floor, 1);
    assert_eq!(
        report.unwrap().arrivals,
        vec![None, None, Some(Time(2_494_250)), Some(Time(2_493_250))]
    );
    let expected = if cfg!(feature = "held-nack") {
        vec![(2, WHOLE_FRAME)]
    } else {
        vec![]
    };
    assert_eq!(nacks, expected);
    assert_eq!(
        rx.stats().nacks_sent,
        u32::from(cfg!(feature = "held-nack"))
    );
    // 首次反馈丢失，正常请求仍在。参考帧到达后一次交出两帧。
    assert_eq!(
        decode_feedback_v2(&rx.feedback_datagram(Time(2_520_000)))
            .unwrap()
            .1,
        vec![(2, WHOLE_FRAME)]
    );
    assert_eq!(receive(&mut rx, 2_554_805, 518, &pair(2)[0]), 2);
    assert!(!rx.wants_nack(Time(2_560_000)));
}

#[test]
fn no_early_request_for_reordering_a_single_hole_or_an_unconfirmed_gap() {
    for mut rx in [blocked(515, true), blocked(516, false), blocked(514, true)] {
        assert!(decode_feedback_v2(&rx.feedback_datagram(Time(2_500_000)))
            .unwrap()
            .1
            .is_empty());
    }
    let mut rx = blocked(516, true);
    assert_eq!(receive(&mut rx, 2_499_000, 514, &pair(2)[0]), 2);
    let (ack, nacks, _) = decode_feedback_v2(&rx.feedback_datagram(Time(2_500_000))).unwrap();
    assert_eq!(ack.floor, 3);
    assert!(nacks.is_empty());
}
