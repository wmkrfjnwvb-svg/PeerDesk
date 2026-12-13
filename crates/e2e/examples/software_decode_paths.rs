//! 两条软件解码出口的离线核对。每行只压一次 IDR，不改变 E2E 显示或计分。
//! 不带参数导出逐像素差和原有亮度分数，--cpu 在 Linux 另测预热后的当前线程。
use peerdesk_core::{
    frame::Picture,
    screen::Screen,
    video::{Codec, FrameHeader, VideoDecoder},
};
use peerdesk_e2e::{luma_psnr, RealisticDesktop, BLURRY_DB, SHARP_DB};
use peerdesk_media::{
    annexb::{nal_type, nal_units, NAL_IDR},
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    slice_qp::SliceQp,
    soft::OpenH264Backend,
    H264Decoder,
};
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct Difference {
    changed: usize,
    channels: usize,
    largest: u8,
    signed: i64,
    per_channel: [usize; 3],
}

fn difference(rgb: &Screen, nv12: &Screen) -> Difference {
    assert_eq!((rgb.width(), rgb.height()), (nv12.width(), nv12.height()));
    let mut diff = Difference::default();
    for (&a, &b) in rgb.pixels().iter().zip(nv12.pixels()) {
        if a == b {
            continue;
        }
        diff.changed += 1;
        let [_, ar, ag, ab] = a.to_be_bytes();
        let [_, br, bg, bb] = b.to_be_bytes();
        for (count, (x, y)) in diff
            .per_channel
            .iter_mut()
            .zip([(ar, br), (ag, bg), (ab, bb)])
        {
            *count += usize::from(x != y);
            diff.channels += usize::from(x != y);
            diff.largest = diff.largest.max(x.abs_diff(y));
            diff.signed += i64::from(y) - i64::from(x);
        }
    }
    diff
}

// 沿用 first_frame_cost 的软件 IDR 请求，核对实际码流中的帧型和量化参数。
fn idr(source: &Screen, qp: u8) -> Result<(FrameHeader, Vec<u8>)> {
    let (width, height) = (source.width(), source.height());
    let mut encoder = OpenH264Backend::new();
    encoder.reconfigure(
        (width, height),
        Rates {
            bps: 20_000_000,
            fps: 30,
        },
    )?;
    let (_, _, y, u, v) = screen_to_i420(source);
    let input = FrameInput::I420 {
        y: &y,
        u: &u,
        v: &v,
    };
    let ask = FrameAsk {
        token: 1,
        budget: usize::MAX,
        qp: Some(qp),
        keyframe: true,
    };
    let Submitted::Ready(Finished::Frame(frame)) = encoder.submit(input, ask)? else {
        return Err("软件编码没有输出独立帧".into());
    };
    if !frame.key
        || !nal_units(&frame.data)
            .iter()
            .any(|n| nal_type(n) == NAL_IDR)
        || SliceQp::new().frame(&frame.data).qp != Some(qp)
    {
        return Err("首图不是要求量化参数的 IDR".into());
    }
    Ok((
        FrameHeader {
            codec: Codec::H264,
            key: true,
            width,
            height,
        },
        frame.data,
    ))
}

fn pictures(header: &FrameHeader, data: &[u8]) -> Result<(Screen, Screen)> {
    let rgb = H264Decoder::new()?
        .decode(header, data)?
        .ok_or("没有 RGB")?
        .clone();
    let nv12 = H264Decoder::new()?
        .decode_picture(header, data)?
        .ok_or("没有 NV12")?;
    if !matches!(nv12, Picture::Nv12(_)) {
        return Err("回解没有产生 NV12".into());
    }
    // Picture::to_screen 对 NV12 直接调用 core::frame::nv12_to_rgb。
    Ok((rgb, nv12.to_screen()?))
}

fn row(out: &mut impl Write, kind: &str, seed: u64, source: &Screen, qp: u8) -> Result<()> {
    let (header, data) = idr(source, qp)?;
    let (a, b) = pictures(&header, &data)?;
    let diff = difference(&a, &b);
    let [r, g, blue] = diff.per_channel;
    let (x, y) = (luma_psnr(&a, source), luma_psnr(&b, source));
    let flipped = |threshold| (x >= threshold) != (y >= threshold);
    writeln!(
        out,
        "{kind},{seed},{},{},{qp},{},{},{},{r},{g},{blue},{},{},{x},{y},{},{},{},{}",
        header.width,
        header.height,
        data.len(),
        diff.changed,
        diff.channels,
        diff.largest,
        diff.signed,
        y - x,
        flipped(BLURRY_DB),
        flipped(36.0),
        flipped(SHARP_DB)
    )?;
    Ok(())
}

fn samples(out: &mut impl Write) -> Result<()> {
    writeln!(out,"kind,seed,width,height,qp,h264_bytes,changed_pixels,changed_channels,red,green,blue,max_abs,signed_sum,rgb_db,nv12_cpu_db,delta_db,flip32,flip36,flip38")?;
    for w in [320u16, 322, 328] {
        for color in [false, true] {
            let mut pixels = Vec::new();
            for y in 0..240u32 {
                for x in 0..u32::from(w) {
                    let l = x * 256 / u32::from(w);
                    let pixel = if color {
                        (l << 16) | ((y & !1) << 8) | ((x / 2 + y / 2) * 9 % 256)
                    } else {
                        l * 0x010101
                    };
                    pixels.push(pixel);
                }
            }
            let source = Screen::from_pixels(w, 240, pixels)?;
            row(out, if color { "color" } else { "gray" }, 0, &source, 28)?;
        }
        for seed in 1..=4 {
            let desk = RealisticDesktop::new(w, 240, seed)?;
            for qp in 12..=45 {
                row(out, "desktop", seed, desk.screen(), qp)?;
            }
        }
    }
    for (w, h) in [(1440, 900), (720, 450), (1280, 720), (1366, 768)] {
        let desk = RealisticDesktop::new(w, h, 1)?;
        for qp in 12..=45 {
            row(out, "desktop", 1, desk.screen(), qp)?;
        }
    }
    // 单列追加的近阈值核对，以第一轮最接近各线的 QP 换种子。不能并作总体发生率。
    for (w, h, first, qps) in [(322, 240, 5, [26, 29, 35]), (1366, 768, 2, [25, 28, 34])] {
        for seed in first..first + 8 {
            let desk = RealisticDesktop::new(w, h, seed)?;
            for qp in qps {
                row(out, "boundary", seed, desk.screen(), qp)?;
            }
        }
    }
    Ok(())
}
// Linux 当前线程实际运行时间，避开并发构建造成的调度等待。整批计时，不给单帧计时打点。
fn thread_ns() -> Result<u64> {
    let s = std::fs::read_to_string("/proc/thread-self/schedstat")?;
    Ok(s.split_whitespace()
        .next()
        .ok_or("内核不提供线程调度时间")?
        .parse()?)
}

#[derive(Debug, Clone, Copy)]
enum Path {
    Rgb,
    Nv12,
    Convert,
    Fallback,
}

fn cpu(out: &mut impl Write) -> Result<()> {
    use std::{hint::black_box, time::Instant};
    writeln!(
        out,
        "width,height,qp,h264_bytes,path,round,count,thread_ns,wall_ns"
    )?;
    for (width, height, count) in [
        (320, 240, 240u32),
        (322, 240, 240),
        (1280, 720, 20),
        (1366, 768, 20),
        (1440, 900, 20),
    ] {
        let desktop = RealisticDesktop::new(width, height, 1)?;
        let qp = 28;
        let (header, data) = idr(desktop.screen(), qp)?;
        let picture = H264Decoder::new()?
            .decode_picture(&header, &data)?
            .ok_or("没有 NV12")?;
        if !matches!(picture, Picture::Nv12(_)) {
            return Err("回解没有产生 NV12".into());
        }
        let mut paths = [Path::Rgb, Path::Nv12, Path::Convert, Path::Fallback];
        for round in 1..=8 {
            for path in paths {
                let mut decoder = H264Decoder::new()?;
                let mut one = || -> Result<()> {
                    match path {
                        Path::Rgb => {
                            black_box(decoder.decode(&header, &data)?.ok_or("没有 RGB")?);
                        }
                        Path::Nv12 => {
                            black_box(decoder.decode_picture(&header, &data)?.ok_or("没有 NV12")?);
                        }
                        Path::Convert => {
                            black_box(picture.to_screen()?);
                        }
                        Path::Fallback => {
                            black_box(
                                decoder
                                    .decode_picture(&header, &data)?
                                    .ok_or("没有 NV12")?
                                    .to_screen()?,
                            );
                        }
                    }
                    Ok(())
                };
                for _ in 0..3 {
                    one()?;
                }
                let cpu = thread_ns()?;
                let wall = Instant::now();
                for _ in 0..count {
                    one()?;
                }
                let wall = wall.elapsed().as_nanos();
                let elapsed = thread_ns()?.saturating_sub(cpu);
                if elapsed == 0 {
                    return Err("内核没有更新线程调度时间".into());
                }
                writeln!(
                    out,
                    "{width},{height},{qp},{},{path:?},{round},{count},{elapsed},{wall}",
                    data.len()
                )?;
            }
            paths.rotate_left(1);
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut out = io::stdout().lock();
    match std::env::args().nth(1).as_deref() {
        None => samples(&mut out)?,
        Some("--cpu") => cpu(&mut out)?,
        Some(_) => return Err("仅接受 --cpu，或不带参数核对画面".into()),
    }
    out.flush()?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_changed_pixels_once_and_keep_the_sign_of_nv12_minus_rgb() -> Result<()> {
        let a = Screen::from_pixels(2, 1, vec![0x102030, 0x112233])?;
        let b = Screen::from_pixels(2, 1, vec![0x11202e, 0x112233])?;
        let d = difference(&a, &b);
        assert_eq!((d.changed, d.channels, d.largest, d.signed), (1, 2, 2, -1));
        Ok(())
    }

    #[test]
    fn same_idr_uses_the_real_nv12_planes_even_with_an_unaligned_width() -> Result<()> {
        let desktop = RealisticDesktop::new(322, 240, 1)?;
        let (header, data) = idr(desktop.screen(), 29)?;
        let (rgb, shown) = pictures(&header, &data)?;
        let Some(Picture::Nv12(frame)) = H264Decoder::new()?.decode_picture(&header, &data)? else {
            return Err("预期软件回解交出 NV12".into());
        };
        let (y, uv) = frame.planes();
        let mut explicit = Vec::new();
        peerdesk_core::frame::nv12_to_rgb(y, uv, 322, 322, 240, &mut explicit);
        assert!(shown.pixels() == explicit);
        assert_eq!(rgb.pixels().len(), explicit.len());
        assert!(luma_psnr(&rgb, desktop.screen()).is_finite());
        Ok(())
    }
}
