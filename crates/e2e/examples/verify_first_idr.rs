//! 独立实验。只拿本地采集的原图和首个完整 IDR 回解核验，不改变发送或显示。
//! cargo run --release -p peerdesk-e2e --example verify_first_idr > verified.csv
use peerdesk_core::{
    screen::Screen,
    video::{Codec, FrameHeader, VideoDecoder},
};
use peerdesk_e2e::{luma_psnr, RealisticDesktop, SHARP_DB};
use peerdesk_media::{
    annexb::has_idr,
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    soft::OpenH264Backend,
    H264Decoder,
};
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Measure {
    db: f64,
    native: bool,
}

/// 调用方只在有确证时加标记。错误仍交给调用方记录，不降门槛、不拦截原码流。
fn mark(result: &Result<Measure>) -> bool {
    result
        .as_ref()
        .is_ok_and(|m| m.native && m.db.is_finite() && m.db >= SHARP_DB)
}

/// 只接受同一采集时刻的、缩放前的可见像素。没有原图或解码失败时调用方保留原策略。
/// 缩小图按原分辨率量化损失，但不对它发放原尺寸标记。
fn verify(source: Option<&Screen>, payload: &[u8]) -> Result<Measure> {
    let source = source.ok_or("采集没有提供原尺寸 RGB")?;
    let (header, data) = FrameHeader::parse(payload)?;
    if header.codec != Codec::H264 || !header.key || !has_idr(data) {
        return Err("没有独立 H.264 IDR".into());
    }
    let mut decoder = H264Decoder::new()?;
    // 解码器按帧头裁掉编码补边。放大时使用与接收侧同一双线性插值。
    let picture = decoder.decode(&header, data)?.ok_or("首图没有解码输出")?;
    let original = (source.width(), source.height());
    let native = original == (picture.width(), picture.height());
    let up;
    let visible = if native {
        picture
    } else {
        up = picture.upscale(original.0, original.1)?;
        &up
    };
    let db = visible_db(source, visible)?;
    Ok(Measure { db, native })
}

/// 用整数累计 BT.601 亮度差的平方，最后一次性消去 1000 倍比例。
fn visible_db(source: &Screen, visible: &Screen) -> Result<f64> {
    let count = u32::from(source.width()) * u32::from(source.height());
    if count == 0 || (source.width(), source.height()) != (visible.width(), visible.height()) {
        return Err("缺少对应的原始像素".into());
    }
    let luma = |p: u32| 299 * ((p >> 16) & 255) + 587 * ((p >> 8) & 255) + 114 * (p & 255);
    // 每块最大 1,048,576 × 255000²，在 u64 范围内。
    let sum: f64 = source
        .pixels()
        .chunks(1 << 20)
        .zip(visible.pixels().chunks(1 << 20))
        .map(|(a, b)| {
            a.iter()
                .zip(b)
                .map(|(&x, &y)| u64::from(luma(x).abs_diff(luma(y))).pow(2))
                .sum::<u64>() as f64
        })
        .sum();
    Ok(psnr(sum / 1e6, count))
}

fn psnr(sse: f64, count: u32) -> f64 {
    let mse = sse / f64::from(count);
    if mse <= 1e-9 {
        99.0
    } else {
        10.0 * (255.0 * 255.0 / mse).log10()
    }
}

fn encode(input: &Screen, qp: u8) -> Result<Vec<u8>> {
    encode_with(input, qp, OpenH264Backend::new())
}

fn encode_with(input: &Screen, qp: u8, mut encoder: OpenH264Backend) -> Result<Vec<u8>> {
    let (w, h, y, u, v) = screen_to_i420(input);
    encoder.reconfigure(
        (u16::try_from(w)?, u16::try_from(h)?),
        Rates {
            bps: 20_000_000,
            fps: 30,
        },
    )?;
    let ask = FrameAsk {
        token: 1,
        budget: usize::MAX,
        qp: Some(qp),
        keyframe: true,
    };
    let Submitted::Ready(Finished::Frame(frame)) = encoder.submit(
        FrameInput::I420 {
            y: &y,
            u: &u,
            v: &v,
        },
        ask,
    )?
    else {
        return Err("软件首帧编码没有输出".into());
    };
    let header = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: input.width(),
        height: input.height(),
    };
    Ok(header.frame(&frame.data))
}

/// 离线对照。用另一台独立解码器得到现有仿真的 RGB 基准，并检查以编码输入 Y 为参考时的偏差。
type Controls = (f64, Option<(f64, f64)>);
fn controls(source: &Screen, input: &Screen, payload: &[u8]) -> Result<Controls> {
    let (header, data) = FrameHeader::parse(payload)?;
    let mut rgb = H264Decoder::new()?;
    let shown = rgb.decode(&header, data)?.ok_or("没有 RGB 基准")?;
    let reference = luma_psnr(shown, source);
    if !header.width.is_multiple_of(2) || !header.height.is_multiple_of(2) {
        return Ok((reference, None)); // NV12 接口对奇数边向下裁剪，不能代替原图。
    }
    let picture = H264Decoder::new()?
        .decode_picture(&header, data)?
        .ok_or("没有 NV12 基准")?;
    let peerdesk_core::frame::Picture::Nv12(ref nv) = picture else {
        return Err("未返回 NV12 平面".into());
    };
    let (_, _, y, _, _) = screen_to_i420(input);
    let (recon, _) = nv.planes();
    if recon.len() != y.len() || y.is_empty() {
        return Err("Y 平面尺寸不符".into());
    }
    let sse: u64 = y
        .iter()
        .zip(recon)
        .map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2))
        .sum();
    let coded_y = psnr(sse as f64, u32::try_from(y.len())?);
    Ok((
        reference,
        Some((coded_y, luma_psnr(&picture.to_screen()?, source))),
    ))
}

fn trial(source: &Screen, input: &Screen, qp: u8, seed: u64) -> Result<()> {
    use std::time::Instant;
    let packet = encode(input, qp)?;
    let (header, data) = FrameHeader::parse(&packet)?;
    let mut samples = Vec::new();
    for _ in 0..21 {
        let start = Instant::now();
        let measured = std::hint::black_box(verify(Some(source), &packet));
        let pass = mark(&measured);
        let db = measured?.db;
        samples.push((start.elapsed().as_secs_f64() * 1e3, db, pass));
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let &(median, db, pass) = samples.get(10).ok_or("没有中位数")?;
    let p95 = samples.get(19).ok_or("没有 p95")?.0;
    let (reference, control) = controls(source, input, &packet)?;
    let (coded_y, nv12) = control.map_or_else(
        || ("NA".into(), "NA".into()),
        |(a, b)| (a.to_string(), b.to_string()),
    );
    let actual = peerdesk_media::slice_qp::SliceQp::new()
        .frame(data)
        .qp
        .ok_or("读不到切片 QP")?;
    writeln!(
        io::stdout().lock(),
        "{seed},{},{},{},{},{actual},{},{db},{pass},{reference},{},{coded_y},{nv12},{median},{p95}",
        source.width(),
        source.height(),
        header.width,
        header.height,
        data.len(),
        (db - reference).abs()
    )?;
    Ok(())
}

fn main() -> Result<()> {
    writeln!(io::stdout().lock(),"seed,source_w,source_h,visible_w,visible_h,slice_qp,h264_bytes,verified_db,native_and_38db,rgb_reference_db,abs_error_db,coded_plane_db,nv12_rgb_db,verify_p50_ms,verify_p95_ms")?;
    for seed in 1..=3 {
        let desk = RealisticDesktop::new(1440, 900, seed)?;
        let source = desk.screen();
        for qp in [24, 25, 26] {
            trial(source, source, qp, seed)?;
        }
        if seed == 1 {
            trial(source, &source.downscale(720, 450)?, 12, seed)?;
            trial(source, &source.downscale(720, 450)?, 49, seed)?;
        }
    }
    let odd = RealisticDesktop::new(1439, 899, 1)?;
    trial(odd.screen(), odd.screen(), 25, 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entropy_only_changes_bytes_for_the_three_desktop_sources() -> Result<()> {
        fn pixels(packet: &[u8]) -> Result<Vec<u32>> {
            let (header, data) = FrameHeader::parse(packet)?;
            let mut decoder = H264Decoder::new()?;
            let screen = decoder.decode(&header, data)?.ok_or("缺少解码首帧")?;
            Ok(screen.pixels().to_vec())
        }
        for seed in 1..=3 {
            let desk = RealisticDesktop::new(1440, 900, seed)?;
            for qp in [24, 25, 26] {
                let original = encode(desk.screen(), qp)?;
                let main = encode_with(
                    desk.screen(),
                    qp,
                    OpenH264Backend::experimental_main_cabac(),
                )?;
                assert!(main.len() < original.len(), "seed={seed}, qp={qp}");
                assert!(pixels(&main)? == pixels(&original)?, "seed={seed}, qp={qp}");
            }
        }
        Ok(())
    }

    #[test]
    fn real_idrs_straddle_the_display_threshold() -> Result<()> {
        let desk = RealisticDesktop::new(1440, 900, 1)?;
        let src = desk.screen();
        for (qp, accepted) in [(25, true), (26, false)] {
            let packet = encode(src, qp)?;
            let measured = verify(Some(src), &packet);
            let pass = mark(&measured);
            let db = measured?.db;
            let (header, data) = FrameHeader::parse(&packet)?;
            let mut decoder = H264Decoder::new()?;
            let shown = decoder.decode(&header, data)?.ok_or("无画面")?;
            let reference = luma_psnr(shown, src);
            assert!((db - reference).abs() < 1e-8);
            assert_eq!(pass, reference >= SHARP_DB);
            assert_eq!(pass, accepted);
        }
        Ok(())
    }

    #[test]
    fn check_the_visible_region_and_reject_scaled_input() -> Result<()> {
        let desk = RealisticDesktop::new(639, 359, 1)?;
        let src = desk.screen();
        let measured = verify(Some(src), &encode(src, 12)?);
        assert!(mark(&measured) && measured?.db > SHARP_DB);
        let half = src.downscale(320, 180)?;
        let measured = verify(Some(src), &encode(&half, 12)?);
        assert!(!mark(&measured) && measured?.db < SHARP_DB);
        let flat = Screen::new(640, 360, 0x777777);
        let measured = verify(Some(&flat), &encode(&flat.downscale(320, 180)?, 12)?);
        assert!(
            !mark(&measured) && measured?.db >= SHARP_DB,
            "纯色缩小也不能当成原尺寸首帧"
        );
        Ok(())
    }

    #[test]
    fn malformed_or_missing_idr_cannot_pass() {
        let src = Screen::new(64, 64, 0);
        let h = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 64,
            height: 64,
        };
        for result in [
            verify(None, &[]),
            verify(Some(&src), &[]),
            verify(Some(&src), &h.frame(&[0, 0, 0, 1, 0x61, 0])),
            verify(Some(&src), &h.frame(&[0, 0, 0, 1, 0x65, 0])),
        ] {
            assert!(result.is_err() && !mark(&result));
        }
        assert!(!mark(&Ok(Measure {
            db: f64::NAN,
            native: true
        })));
        assert!(mark(&Ok(Measure {
            db: 38.0,
            native: true
        })));
    }
}
