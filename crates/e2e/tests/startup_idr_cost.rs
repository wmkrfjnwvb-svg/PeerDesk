//! 软件 H.264 首图和丢参考后同源 IDR 的独立对照，只输出数值。
#![allow(clippy::unwrap_used)]

use peerdesk_core::video::{FrameHeader, Pace, VideoDecoder, VideoEncoder};
use peerdesk_core::Time;
use peerdesk_e2e::{luma_psnr, world::World, RealisticDesktop};
use peerdesk_media::{with_h264_encode_log, H264Decoder, H264Encoder, HardwareEncoder};
use std::path::Path;

#[test]
fn narrow_clean_link_does_not_retransmit_the_first_picture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/user-startup-2026-12-10/worlds/9d01761e1ce7a25d.world");
    let result = World::load(&path).unwrap().run().unwrap();
    assert_eq!(result.bad, 0);
    assert_eq!(result.net.queue_dropped, 0);
    assert_eq!(result.retransmitted, 0);
    assert!(result
        .first_shown_psnr
        .is_some_and(|db| db.is_finite() && db >= 38.0));
}

fn software(_: u32, _: u32, _: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Err("只测软件编码".to_owned())
}

#[test]
#[ignore = "独立回解 72 个软件 IDR，手动运行时加 --nocapture"]
fn measure_native_and_repair_idrs() {
    println!("width,height,seed,native,same_qp,repair_bps,frame_id,qp,payload_bytes,db");
    for (width, height, seed) in [
        (1440, 900, 1),
        (1440, 900, 2),
        (1439, 899, 1),
        (640, 360, 7),
    ] {
        let desktop = RealisticDesktop::new(width, height, seed).unwrap();
        let screen = desktop.screen();
        for (native, same_qp) in [(false, false), (true, false), (true, true)] {
            for repair_bps in [629_760, 2_000_000, 8_000_000] {
                let mut encoder = H264Encoder::new(30).with_hardware(software);
                if native {
                    encoder = encoder.with_native_start();
                }
                let mut first_qp = None;
                for id in 1..=2 {
                    if id == 2 {
                        encoder.on_lost(1);
                        // 仅量一次同 QP 修复的实际成本，不改变生产修复策略。
                        if same_qp {
                            encoder.coarse_next(first_qp.unwrap());
                        }
                    }
                    let bps = if id == 1 { 629_760 } else { repair_bps };
                    encoder.set_pace(Pace {
                        at: Time(u64::from(id) * 100_000),
                        rate_bps: bps,
                        link_bps: bps,
                    });
                    let budget = usize::try_from(bps / (30 * 8)).unwrap();
                    let (frame, log) = with_h264_encode_log(|| {
                        encoder
                            .encode(id, screen, id == 1, budget)
                            .unwrap()
                            .unwrap()
                    });
                    eprint!("{log}");
                    assert!(frame.key);
                    if id == 1 {
                        first_qp = frame.qp;
                    } else if same_qp {
                        assert_eq!(frame.qp, first_qp);
                    }
                    assert_eq!(log.contains("source=native"), native && id == 1);
                    let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
                    let mut decoder = H264Decoder::new().unwrap();
                    let rgb = decoder.decode(&header, data).unwrap().unwrap();
                    let db = luma_psnr(screen, rgb);
                    if native && id == 1 {
                        assert!(db.is_finite() && db >= 38.0);
                        assert!(log.contains(&format!("verified_db={db}")));
                    }
                    println!(
                        "{width},{height},{seed},{native},{same_qp},{repair_bps},{id},{},{},{db}",
                        frame.qp.unwrap(),
                        frame.payload.len()
                    );
                }
            }
        }
    }
}
