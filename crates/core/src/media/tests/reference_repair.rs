//! 只验证真实分片、节奏和恢复出的解码任务，不用测试载荷推断画质。
use super::*;
use crate::pacer::Pacer;

const RATE: u64 = 8_000_000;

fn frame(tx: &mut MediaSender, now: Time, key: bool, data: &[u8]) -> Vec<Outgoing> {
    let job = tx.start_frame(now, 50_000);
    let header = FrameHeader {
        codec: Codec::H264,
        key,
        width: 640,
        height: 480,
    };
    let encoded = EncodedFrame {
        payload: header.frame(data),
        key,
        qp: None,
    };
    tx.finish_frame(now, &job, Some(encoded), false).unwrap()
}

fn sender() -> MediaSender {
    let mut tx = MediaSender::detached(
        SenderConfig {
            profile: Profile::WIRELESS,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.set_fec(Fec::Rs);
    tx
}

#[test]
fn a_single_burst_loss_does_not_hide_the_last_change_until_another_frame() {
    let mut tx = sender();
    let mut rx = MediaReceiver::detached(Time::ZERO, FRAME_DEADLINE_US);
    rx.set_fec(Fec::Rs);
    let mut pacer = Pacer::new(Time::ZERO);
    pacer.push(frame(&mut tx, Time::ZERO, true, &[1; 256]));
    let key = pacer.pop_ready(Time::ZERO, RATE);
    assert_eq!(key.len(), 2, "关键帧保持原节奏");
    for (seq, packet) in (0..).zip(&key) {
        rx.on_datagram_deferred(Time(25_000), Time::ZERO, seq, packet.flags, &packet.body)
            .unwrap();
    }
    let at = Time(80_000);
    let data = [7; 512];
    let pair = frame(&mut tx, at, false, &data);
    assert_eq!(pair.len(), 2);
    pacer.push(pair.clone());
    // 整批未达。接收端收不到任何头，静止期间也没有其他画面可以触发整帧请求。
    let lost = pacer.pop_ready(at, RATE);
    assert_eq!(lost.len(), 1, "校验不能和唯一的原片同一批丢掉");
    assert_eq!(lost[0].body, pair[0].body);
    let due = pacer.next_due(at, RATE).unwrap();
    assert_eq!(due, at.plus(20_000));
    assert!(pacer.pop_ready(at.plus(19_999), RATE).is_empty());
    let repair = pacer.pop_ready(due, RATE);
    assert_eq!(repair.len(), 1);
    assert_eq!(repair[0].body, pair[1].body);
    assert!(pacer.is_empty());
    let jobs = rx
        .on_datagram_deferred(due.plus(25_000), due, 3, repair[0].flags, &repair[0].body)
        .unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!((jobs[0].frame_id, jobs[0].ref_frame), (2, 1));
    assert_eq!(jobs[0].data, data);
}

fn held_parity() -> (Pacer, Vec<Outgoing>) {
    let mut tx = sender();
    let _key = frame(&mut tx, Time::ZERO, true, &[1; 256]);
    let pair = frame(&mut tx, Time(80_000), false, &[2; 512]);
    let mut pacer = Pacer::new(Time(80_000));
    pacer.push(pair.clone());
    assert_eq!(pacer.pop_ready(Time(80_000), RATE), pair[..1]);
    (pacer, pair)
}

#[test]
fn new_data_or_a_retry_never_waits_for_the_parity_timer() {
    let now = Time(81_000);
    let (mut pacer, pair) = held_parity();
    let key = frame(&mut sender(), now, true, &[1; 256]);
    pacer.push(key.clone());
    assert_eq!(pacer.next_due(now, RATE), Some(now));
    let mut expected = vec![pair[1].clone()];
    expected.extend(key);
    assert_eq!(pacer.pop_ready(now, RATE), expected);

    let (mut pacer, pair) = held_parity();
    let retry = Outgoing {
        kind: PacketKind::Retransmit,
        ..pair[0].clone()
    };
    pacer.push_front(vec![retry.clone()]);
    assert_eq!(pacer.next_due(now, RATE), Some(now));
    assert_eq!(pacer.pop_ready(now, RATE), [retry, pair[1].clone()]);
}

#[test]
fn settled_parity_is_cancelled_and_larger_frames_keep_their_pacing() {
    let (mut pacer, _) = held_parity();
    assert_eq!(pacer.retain(|_| false), 1);
    let now = Time(82_000);
    assert_eq!(pacer.next_due(now, RATE), None);
    let mut tx = sender();
    let _key = frame(&mut tx, Time::ZERO, true, &[1; 256]);
    let large = frame(&mut tx, now, false, &[2; 2048]);
    assert!(large.len() > 2);
    pacer.push(large.clone());
    assert_eq!(pacer.pop_ready(now, RATE), large);
    assert!(pacer.pop_ready(now.plus(20_000), RATE).is_empty());
}

#[test]
fn delayed_parity_still_obeys_token_debt() {
    let mut pacer = Pacer::new(Time::ZERO);
    let mut tx = sender();
    // 先耗掉大部分突发额度，增量原片发出后，令牌恢复需要超过一个反馈周期。
    let rate = 10_000;
    for _ in 0..2 {
        pacer.push(frame(&mut tx, Time::ZERO, true, &[1; 1100]));
    }
    let pair = frame(&mut tx, Time::ZERO, false, &[2; 512]);
    pacer.push(pair.clone());
    let burst = pacer.pop_ready(Time::ZERO, rate);
    assert_eq!(burst.last(), pair.first());
    let due = pacer.next_due(Time::ZERO, rate).unwrap();
    assert!(due > Time(20_000));
    assert!(pacer.pop_ready(Time(20_000), rate).is_empty());
    assert_eq!(pacer.pop_ready(due, rate), pair[1..]);
}
