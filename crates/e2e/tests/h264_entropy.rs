//! 固定像素、参考顺序和请求 QP，分开验证独立 IDR 和连续的 H.264 增量帧。
#![cfg(feature = "h264-main-lab")]
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use peerdesk_core::proto::{HEADER_LEN, MAX_DATAGRAM, VIDEO_HEADER_LEN};
use peerdesk_core::transport::RS_PARITY_PREFIX;
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use peerdesk_e2e::{luma_psnr, Action, RealisticDesktop};
use peerdesk_media::backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted};
use peerdesk_media::{screen_to_i420, soft::OpenH264Backend, H264Decoder};
use std::time::Instant;

#[test]
#[ignore = "逐像素对比真实软件编码，仅手动测量"]
fn matched_qp_and_references() {
    println!("task,seed,action,frame,mode,qp,key,payload,wire,db,diff_pixels,setup_us,encode_us,decode_us");
    for seed in [1, 7, 29] {
        for action in [
            Action::Switching,
            Action::Idle,
            Action::Typing,
            Action::Scrolling,
            Action::Dragging,
            Action::Video,
        ] {
            measure(seed, action, "sweep", &[22, 23, 24, 25, 26, 27, 28, 29, 30]);
            measure(seed, action, "chain", &[25, 24, 23, 22, 25, 27, 30, 34]);
        }
    }
}

fn measure(seed: u64, action: Action, task: &str, qps: &[u8]) {
    let mut desktop = RealisticDesktop::new(1440, 900, seed).unwrap();
    desktop.step(Action::Idle).unwrap();
    let still = task == "sweep";
    if still {
        for _ in 0..4 {
            desktop.step(action).unwrap();
        }
    }
    let mut pair = [
        ("low", OpenH264Backend::new(), H264Decoder::new().unwrap()),
        (
            "main",
            OpenH264Backend::main_for_lab(),
            H264Decoder::new().unwrap(),
        ),
    ];
    for (_, enc, _) in &mut pair {
        enc.reconfigure(
            (1440, 900),
            Rates {
                bps: 629_760,
                fps: 30,
            },
        )
        .unwrap();
    }
    for (index, &qp) in qps.iter().enumerate() {
        if !still && index > 0 {
            desktop.step(action).unwrap();
        }
        let (_, _, y, u, v) = screen_to_i420(desktop.screen());
        let mut reference = None;
        let ask = FrameAsk {
            token: u64::try_from(index).unwrap(),
            budget: usize::MAX,
            qp: Some(qp),
            keyframe: still || index == 0,
        };
        for (mode, enc, decoder) in &mut pair {
            let input = FrameInput::I420 {
                y: &y,
                u: &u,
                v: &v,
            };
            let frame = match enc.submit(input, ask).unwrap() {
                Submitted::Ready(Finished::Frame(f)) => Some(f),
                Submitted::Ready(Finished::Dropped { .. }) | Submitted::Pending => None,
            }
            .unwrap();
            assert_eq!(frame.qp, Some(qp));
            assert_eq!(frame.key, ask.keyframe);
            let header = FrameHeader {
                codec: Codec::H264,
                key: frame.key,
                width: 1440,
                height: 900,
            };
            if still {
                *decoder = H264Decoder::new().unwrap();
            }
            let now = Instant::now();
            let shown = decoder.decode(&header, &frame.data).unwrap().unwrap();
            let decode_us = now.elapsed().as_micros();
            let db = luma_psnr(desktop.screen(), shown);
            let payload = header.frame(&frame.data).len();
            // 仅计算没有 FEC 和重传的原片链路字节。
            let header_bytes = HEADER_LEN + VIDEO_HEADER_LEN;
            let max_payload = MAX_DATAGRAM - header_bytes - RS_PARITY_PREFIX;
            let wire = payload + header_bytes * payload.div_ceil(max_payload);
            let base = reference.get_or_insert_with(|| shown.pixels().to_vec());
            assert_eq!(base.len(), shown.pixels().len());
            let diff = base
                .iter()
                .zip(shown.pixels())
                .filter(|(a, b)| a != b)
                .count();
            println!("{task},{seed},{action:?},{index},{mode},{qp},{},{payload},{wire},{db},{diff},{},{},{decode_us}",frame.key,frame.timing.setup_us,frame.timing.compute_us);
            assert_eq!(diff, 0);
        }
    }
}
