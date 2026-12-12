//! 重放 12 月 8 日 23:25 半尺寸阶段的 14 帧，覆盖真实分片、发送记账、反馈和下一次编码请求。
//! 使用日志中的帧长、完成时间和首次推进 floor 的收据。控制端确认前 14 帧全显示。
//! 不含原始载荷和逐包节奏，固定末次确认的估计码率，单独检验尺寸控制。
#![allow(clippy::unwrap_used)]
use peerdesk_core::{
    adaptive::Feedback,
    media::{MediaSender, SenderConfig},
    time::Time,
    video::{Codec, EncodedFrame, FrameHeader, FRAME_HEADER_LEN},
};

const RATE: u64 = 4_575_253;
const HALF: (u16, u16) = (720, 450);
const NATIVE: (u16, u16) = (1440, 900);

// 编码完成时刻（微秒）、字节、QP
const FRAMES: [(u64, usize, u8); 14] = [
    (258_318, 1582, 51),
    (745_783, 2412, 45),
    (931_114, 4702, 39),
    (976_408, 3777, 36),
    (1_031_573, 5675, 33),
    (1_155_970, 6075, 29),
    (1_235_884, 5593, 26),
    (1_310_659, 3505, 24),
    (1_371_379, 5750, 22),
    (1_436_162, 5170, 20),
    (1_503_169, 5933, 18),
    (1_552_425, 5531, 16),
    (1_601_878, 4755, 14),
    (1_656_871, 10291, 12),
];

// 反馈时刻（微秒）、最后确认帧、丢包千分比、排队微秒、接收字节每秒
const RECEIPTS: [(u64, u32, u16, u32, u32); 12] = [
    (652_220, 1, 500, 6017, 59388),
    (1_152_371, 3, 0, 0, 258533),
    (1_172_732, 4, 0, 6517, 125407),
    (1_233_250, 5, 333, 5114, 113434),
    (1_351_866, 6, 250, 1697, 179245),
    (1_431_732, 7, 0, 3608, 228817),
    (1_492_574, 8, 0, 996, 97173),
    (1_552_795, 9, 0, 226, 97116),
    (1_632_029, 10, 200, 3308, 201588),
    (1_691_839, 11, 0, 3543, 140267),
    (1_931_723, 13, 0, 650, 122502),
    (2_051_654, 14, 0, 9732, 123319),
];

fn publish(tx: &mut MediaSender, now: Time, bytes: usize, qp: u8, seq: &mut u32) {
    let job = tx.start_frame(now, 175_076);
    let header = FrameHeader {
        codec: Codec::H264,
        key: job.frame_id == 1,
        width: HALF.0,
        height: HALF.1,
    };
    let frame = EncodedFrame {
        payload: header.frame(&vec![0; bytes - FRAME_HEADER_LEN]),
        key: header.key,
        qp: Some(qp),
    };
    let packets = tx.finish_frame(now, &job, Some(frame), qp > 12).unwrap();
    for packet in packets {
        tx.on_packet_sent(now, *seq, &packet);
        *seq += 1;
    }
}

#[test]
fn desktop_recovers_without_the_next_mouse_move() {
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
    let mut frames = FRAMES.into_iter().peekable();
    let mut seq = 0;
    for (at, floor, loss_permille, queue_delay_us, recv_bytes_per_s) in RECEIPTS {
        while let Some((done, bytes, qp)) = frames.next_if(|f| f.0 <= at) {
            if done == 745_783 {
                tx.screen_changed(Time(667_487));
            }
            publish(&mut tx, Time(done), bytes, qp, &mut seq);
        }
        assert_eq!(tx.encode_size(NATIVE), HALF);
        tx.on_feedback(
            Time(at),
            &Feedback {
                floor,
                delivered: (1 << floor) - 1,
                loss_permille,
                queue_delay_us,
                recv_bytes_per_s,
            },
        );
    }
    assert!(frames.next().is_none());
    assert!(tx.wants_frame());
    assert_eq!(tx.encode_size(NATIVE), NATIVE);
    assert!(tx.frame_gate(Time(2_100_000), true, false));
    let job = tx.start_frame(Time(2_100_000), 174_128);
    assert_eq!((job.frame_id, job.scale_permille), (15, 1000));
}
