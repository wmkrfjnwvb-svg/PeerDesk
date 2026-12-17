// 只重放采集时点。控制任务每次用 100 B，固定 100 µs 返回，1 ms 后确认。
// 不重放原场码流、算力与网络。标准输入是 motion 下解压的 confirmed-opportunities.csv。
use peerdesk_core::{
    adaptive::Feedback,
    media::{MediaSender, SenderConfig},
    policy::{
        presentation::{Devices, Presentation},
        Scene,
    },
    time::Time,
    video::{Codec, EncodedFrame, FrameHeader, FRAME_HEADER_LEN},
};
use std::{io, num::NonZeroU16};

fn main() {
    let mut args = std::env::args().skip(1).map(|n| n.parse::<u16>().unwrap());
    let (source, target) = (args.next().unwrap(), args.next().unwrap());
    let settings = Presentation {
        target_fps: NonZeroU16::new(target),
        ..Presentation::default()
    };
    let cfg = SenderConfig {
        fps: u32::from(source),
        ..Default::default()
    };
    let devices = Devices {
        capture: NonZeroU16::new(source),
        ..Devices::default()
    };
    let plan = settings.plan(cfg, Some(Scene::Game), devices).unwrap();
    let mut tx = MediaSender::detached_with_plan(plan, Codec::H264);
    tx.set_reports(true);
    for line in io::stdin().lines().skip(1) {
        let line = line.unwrap();
        let mut fields = line.split(',');
        let at = Time(fields.next().unwrap().parse().unwrap());
        assert_eq!(fields.next(), Some("true"));
        tx.screen_changed(at);
        if !tx.frame_gate(at, true, false) {
            continue;
        }
        let job = tx.start_frame(at, 1_000);
        let key = job.frame_id == 1;
        let header = FrameHeader {
            codec: Codec::H264,
            key,
            width: 640,
            height: 360,
        };
        let frame = EncodedFrame {
            payload: header.frame(&[0; 100 - FRAME_HEADER_LEN]),
            key,
            qp: Some(30),
        };
        let packets = tx
            .finish_frame(at.plus(100), &job, Some(frame), false)
            .unwrap();
        tx.on_packet_sent(at.plus(101), job.frame_id, packets.first().unwrap());
        tx.on_feedback(
            at.plus(1_000),
            &Feedback {
                floor: job.frame_id,
                delivered: u32::MAX,
                ..Feedback::default()
            },
        );
        println!(
            "{},{},{}",
            job.frame_id,
            at.micros(),
            job.control.ceiling_fps
        );
    }
}
