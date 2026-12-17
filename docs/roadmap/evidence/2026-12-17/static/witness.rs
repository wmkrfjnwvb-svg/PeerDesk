//! 静止到移动的像素、H.264 字节和线程时间采样。仅供 Linux 离线复核。
//! 虚拟时刻只推进补帧状态。网络、设备处理和显示延迟另验。
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use peerdesk_core::screen::Screen;
use peerdesk_core::time::Time;
use peerdesk_core::video::{Codec, FrameHeader, Pace, VideoDecoder, VideoEncoder};
use peerdesk_e2e::{luma_psnr, RealisticDesktop, SHARP_DB};
use peerdesk_media::annexb::{nal_type, nal_units, NAL_IDR};
use peerdesk_media::backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted};
use peerdesk_media::slice_qp::SliceQp;
use peerdesk_media::soft::OpenH264Backend;
use peerdesk_media::{screen_to_i420, H264Decoder, H264Encoder, HardwareEncoder};

const FPS: u32 = 60;
const BPS: u64 = 20_000_000;
const INITIAL_QP: u8 = 26;
const REFERENCE_QP: u8 = 12;

fn software_only(_: u32, _: u32, _: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
    Err("像素回归只测真实软件后端".into())
}

/// 和既有硬件画质量尺相同：源RGB亮度的水平/垂直梯度和超过64的像素为边缘。
fn edge_mse(source: &Screen, shown: &Screen) -> f64 {
    assert_eq!(
        (source.width(), source.height()),
        (shown.width(), shown.height())
    );
    let luma = |p: &u32| {
        0.299 * f64::from((p >> 16) & 0xff)
            + 0.587 * f64::from((p >> 8) & 0xff)
            + 0.114 * f64::from(p & 0xff)
    };
    let source_y: Vec<f64> = source.pixels().iter().map(luma).collect();
    let shown_y: Vec<f64> = shown.pixels().iter().map(luma).collect();
    let (w, h) = (usize::from(source.width()), usize::from(source.height()));
    let (mut error, mut count) = (0.0, 0u32);
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let i = y * w + x;
            let gradient = (source_y[i + 1] - source_y[i - 1]).abs()
                + (source_y[i + w] - source_y[i - w]).abs();
            if gradient > 64.0 {
                error += (source_y[i] - shown_y[i]).powi(2);
                count += 1;
            }
        }
    }
    assert!(count > 0, "固定源必须包含高对比边缘");
    error / f64::from(count)
}

/// 绕过上层fresh首帧策略：独立后端真正编码QP12 IDR，并由独立解码器重建。
fn independent_low_qp_reference(source: &Screen) -> Screen {
    let (w, h, y, u, v) = screen_to_i420(source);
    assert_eq!(
        (w, h),
        (usize::from(source.width()), usize::from(source.height()))
    );
    let mut backend = OpenH264Backend::new();
    backend
        .reconfigure(
            (source.width(), source.height()),
            Rates { bps: BPS, fps: FPS },
        )
        .unwrap();
    let output = backend
        .submit(
            FrameInput::I420 {
                y: &y,
                u: &u,
                v: &v,
            },
            FrameAsk {
                token: 1,
                budget: usize::MAX,
                qp: Some(REFERENCE_QP),
                keyframe: true,
            },
        )
        .unwrap();
    let frame = match output {
        Submitted::Ready(Finished::Frame(frame)) => frame,
        Submitted::Ready(Finished::Dropped { .. }) | Submitted::Pending => {
            panic!("同步参考编码必须真正出帧")
        }
    };
    assert!(frame.key);
    assert!(nal_units(&frame.data)
        .iter()
        .any(|nal| nal_type(nal) == NAL_IDR));
    assert_eq!(SliceQp::new().frame(&frame.data).qp, Some(REFERENCE_QP));
    let header = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: source.width(),
        height: source.height(),
    };
    H264Decoder::new()
        .unwrap()
        .decode_picture(&header, &frame.data)
        .unwrap()
        .unwrap()
        .to_screen()
        .unwrap()
}

fn thread_cpu() -> u64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn desktop() {
    let seed: u64 = std::env::var("SEED")
        .unwrap_or_else(|_| "1".into())
        .parse()
        .unwrap();
    let measure = std::env::var_os("MEASURE").is_some();
    let mut desk = RealisticDesktop::new(1440, 900, seed).unwrap();
    let source = desk.screen();
    let reference = independent_low_qp_reference(source);
    let reference_error = edge_mse(source, &reference);
    assert!(reference_error.is_finite() && reference_error > 0.0);

    let mut encoder = H264Encoder::new(FPS).with_hardware(software_only);
    let mut decoder = H264Decoder::new().unwrap();
    let mut slice = SliceQp::new();
    let (mut frames, mut idrs, mut last) = (0u32, 0u32, None);
    // fresh全尺寸默认首帧的真实场景，随后完全走产品R0；没有直接强制12补帧。
    encoder.coarse_next(INITIAL_QP);
    if std::env::var_os("BASE").is_some() {
        encoder.set_burst_limit(Some(usize::MAX));
    }
    let mut total = 0;
    let mut last_tick = 0;
    let mut cpu = 0;
    let mut actual = 0;
    let process = std::time::Instant::now();
    for tick in 0..600u64 {
        encoder.set_pace(Pace {
            at: Time(tick * 16_667),
            rate_bps: BPS,
            link_bps: BPS,
        });
        let begin = thread_cpu();
        if let Some(frame) = encoder
            .encode(
                frames + 1,
                source,
                tick == 0,
                usize::try_from(BPS / 8 / u64::from(FPS)).unwrap(),
            )
            .unwrap()
        {
            let us = thread_cpu() - begin;
            actual += us;
            let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
            frames += 1;
            total += data.len();
            last_tick = tick;
            cpu += encoder.timing().encode_us;
            let qp = slice.frame(data).qp.unwrap();
            println!(
                "still {seed} {tick} {frames} {} {qp} {} {}",
                data.len(),
                encoder.timing().encode_us,
                us / 1000
            );
            if frames == 1 {
                assert_eq!(qp, INITIAL_QP);
            }
            idrs += u32::from(nal_units(data).iter().any(|nal| nal_type(nal) == NAL_IDR));
            last = Some(decoder.decode_picture(&header, data).unwrap().unwrap());
        }
        if tick >= 12 && !encoder.wants_refine() {
            break;
        }
    }
    assert!(!encoder.wants_refine(), "补帧必须在有界调用内结束");
    let shown = last.unwrap().to_screen().unwrap();
    assert!(luma_psnr(&shown, source) >= SHARP_DB, "保留既有L1清晰门槛");
    let actual_error = edge_mse(source, &shown);

    println!("elapsed {}", process.elapsed().as_micros());
    println!("cpu {seed} static {actual}");
    println!("summary {seed} {frames} {idrs} {total} {last_tick} {cpu} {actual_error:.6} {reference_error:.6} {:.6}",luma_psnr(&shown,source));
    if measure {
        return;
    }
    for tick in 600u64..690 {
        let action = match tick {
            600..=629 => peerdesk_e2e::Action::Pointer,
            630..=659 => peerdesk_e2e::Action::Scrolling,
            _ => peerdesk_e2e::Action::Video,
        };
        let changed = desk.step(action).unwrap();
        encoder.set_pace(Pace {
            at: Time(tick * 16667),
            rate_bps: BPS,
            link_bps: BPS,
        });
        let begin = thread_cpu();
        if let Some(frame) = encoder
            .encode(frames + 1, desk.screen(), changed, 41666)
            .unwrap()
        {
            println!("cpu {seed} {action:?} {}", thread_cpu() - begin);
            frames += 1;
            let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
            let shown = decoder
                .decode_picture(&header, data)
                .unwrap()
                .unwrap()
                .to_screen()
                .unwrap();
            println!(
                "motion {seed} {tick} {action:?} {} {} {} {} {:.6}",
                u8::from(header.key),
                data.len(),
                slice.frame(data).qp.unwrap(),
                encoder.timing().encode_us,
                luma_psnr(&shown, desk.screen())
            );
        }
    }
}

#[test]
fn resume() {
    for cut in 11..=26u64 {
        for old in [true, false] {
            let mut desk = RealisticDesktop::new(1440, 900, 1).unwrap();
            let mut encoder = H264Encoder::new(FPS).with_hardware(software_only);
            if old {
                encoder.set_burst_limit(Some(usize::MAX));
            }
            encoder.coarse_next(26);
            let mut decoder = H264Decoder::new().unwrap();
            let (mut n, mut bytes, mut latest, mut busy) = (0u32, 0u64, 0usize, 0u64);
            for tick in 0..=cut + 1 {
                let moved = if tick == cut + 1 {
                    desk.step(peerdesk_e2e::Action::Pointer).unwrap()
                } else {
                    tick == 0
                };
                encoder.set_pace(Pace {
                    at: Time(tick * 16667),
                    rate_bps: BPS,
                    link_bps: BPS,
                });
                if let Some(out) = encoder.encode(n + 1, desk.screen(), moved, 41666).unwrap() {
                    n += 1;
                    let (header, data) = FrameHeader::parse(&out.payload).unwrap();
                    let pic = decoder.decode_picture(&header, data).unwrap().unwrap();
                    busy = busy.max(tick * 16667)
                        + (u64::try_from(out.payload.len()).unwrap() * 8_000_000).div_ceil(BPS);
                    bytes += data.len() as u64;
                    if moved && tick != 0 {
                        let image = pic.to_screen().unwrap();
                        println!(
                            "resume {cut} {old} {n} {bytes} {latest} {} {} {} {:.5} {:.5}",
                            data.len(),
                            busy - tick * 16667,
                            out.qp.unwrap(),
                            edge_mse(desk.screen(), &image),
                            luma_psnr(&image, desk.screen())
                        );
                    }
                    latest = data.len();
                }
            }
        }
    }
}
