//! 匿名化的跨国 H.264 会话。重放调度和收据，不把模拟载荷当作真实像素。
use super::*;
use crate::scale::{FULL_PERMILLE, START_PERMILLE};
use crate::video::FRAME_HEADER_LEN;

const ACK: u64 = 2_051_654;
const RATE: u64 = 4_575_253;

fn send(tx: &mut MediaSender, id: u32, at: u64, bytes: usize) {
    let key = id == 1;
    let job = tx.start_frame(Time(at), 175_076);
    assert_eq!(job.frame_id, id);
    assert_eq!(job.scale_permille, START_PERMILLE);
    let header = FrameHeader {
        codec: Codec::H264,
        key,
        width: 720,
        height: 450,
    };
    let encoded = EncodedFrame {
        payload: header.frame(&vec![0; bytes - FRAME_HEADER_LEN]),
        key,
        qp: Some(if key { 51 } else { 12 }),
    };
    let out = tx
        .finish_frame(Time(at), &job, Some(encoded), false)
        .unwrap();
    for (seq, packet) in (id * 100..).zip(&out) {
        tx.on_packet_sent(Time(at), seq, packet);
    }
}

fn replay(rate: u64, bytes: usize, ack: u64, delivered: u32, loss: u16) -> MediaSender {
    let mut tx = MediaSender::new(
        SenderConfig {
            start_bps: rate,
            min_bps: rate,
            max_bps: rate,
            ..SenderConfig::default()
        },
        Box::new(FakeEncoder::default()),
    );
    tx.screen_changed(Time(16_446));
    send(&mut tx, 1, 258_318, 1_582);
    tx.on_feedback(
        Time(652_220),
        &Feedback {
            floor: 1,
            delivered: 1,
            loss_permille: 500,
            ..Feedback::default()
        },
    );
    assert_eq!(tx.scale.permille(), START_PERMILLE);
    // 压缩中间帧，保留第 14 帧的原始长度、发布时间和确认时间。
    send(&mut tx, 2, 1_656_871, bytes);
    tx.on_feedback(
        Time(ack),
        &Feedback {
            floor: 2,
            delivered,
            loss_permille: loss,
            ..Feedback::default()
        },
    );
    tx
}

#[test]
fn later_positive_receipt_releases_an_idle_tiny_key() {
    let tx = replay(RATE, 10_291, ACK, 1, 0);
    assert_eq!(tx.scale.permille(), FULL_PERMILLE);
    assert!(tx.wants_frame());
}

#[test]
fn negative_or_insufficient_evidence_keeps_the_old_gate() {
    for (rate, bytes, ack, delivered, loss) in [
        (RATE, 10_291, ACK, 0, 0),
        (RATE, 10_291, ACK, 1, 100),
        (RATE, 4_745, ACK, 1, 0),
        (RATE, 10_291, 2_156_872, 1, 0),
        (400_000, 10_291, ACK, 1, 0),
    ] {
        assert_eq!(
            replay(rate, bytes, ack, delivered, loss).scale.permille(),
            START_PERMILLE
        );
    }
}

#[test]
fn retransmission_cannot_restart_the_idle_delivery_clock() {
    let mut tx = MediaSender::detached(
        SenderConfig {
            start_bps: RATE,
            min_bps: RATE,
            max_bps: RATE,
            ..SenderConfig::default()
        },
        Codec::H264,
    );
    tx.screen_changed(Time(16_446));
    send(&mut tx, 1, 258_318, 1582);
    tx.on_feedback(
        Time(652_220),
        &Feedback {
            floor: 1,
            delivered: 1,
            loss_permille: 500,
            ..Feedback::default()
        },
    );
    send(&mut tx, 2, 1_656_871, 10_291);
    // 重传请求会延长判丢期限，但不能把一个历时 600 ms 的帧记成 200 ms 送达。
    let nack = encode_feedback(
        &Feedback {
            floor: 1,
            delivered: 1,
            ..Feedback::default()
        },
        &Extension::default(),
        &[(2, 0)],
    );
    let retry = tx.on_feedback_datagram(Time(2_056_871), &nack).unwrap();
    assert!(!retry.is_empty());
    tx.on_feedback(
        Time(2_256_871),
        &Feedback {
            floor: 2,
            delivered: 3,
            ..Feedback::default()
        },
    );
    assert_eq!(tx.scale.permille(), START_PERMILLE);
}
