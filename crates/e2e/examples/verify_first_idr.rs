//! 用发送端的可选接口核验整张原图；缩放行只报告离线参考值，核验值与误差记 NA。
//! cargo run --release -p peerdesk-e2e --example verify_first_idr > verified.csv
use peerdesk_core::{
    screen::Screen,
    video::{Codec, FrameHeader, VideoDecoder},
};
use peerdesk_e2e::{luma_psnr, RealisticDesktop};
use peerdesk_media::{
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    soft::OpenH264Backend,
    verified_idr::verify_first_idr,
    H264Decoder,
};
use std::io::{self, Write};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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
        let measured = std::hint::black_box(verify_first_idr(source, &packet));
        let ms = start.elapsed().as_secs_f64() * 1e3;
        let result = if (header.width, header.height) == (source.width(), source.height()) {
            Some(measured?)
        } else {
            if measured.is_ok() {
                return Err("缩放画面不应获得核验值".into());
            }
            None
        };
        samples.push((ms, result));
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let &(median, measured) = samples.get(10).ok_or("没有中位数")?;
    let p95 = samples.get(19).ok_or("没有 p95")?.0;
    let (reference, control) = controls(source, input, &packet)?;
    let (db, pass, error) = measured.map_or_else(
        || ("NA".to_owned(), false, "NA".to_owned()),
        |result| {
            (
                result.luma_psnr().to_string(),
                result.is_sharp(),
                (result.luma_psnr() - reference).abs().to_string(),
            )
        },
    );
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
        "{seed},{},{},{},{},{actual},{},{db},{pass},{reference},{error},{coded_y},{nv12},{median},{p95}",
        source.width(),
        source.height(),
        header.width,
        header.height,
        data.len()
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
    use peerdesk_e2e::SHARP_DB;
    use peerdesk_media::verified_idr;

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
                assert_eq!(
                    verify_first_idr(desk.screen(), &main)?.luma_psnr(),
                    verify_first_idr(desk.screen(), &original)?.luma_psnr()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn real_idrs_straddle_the_display_threshold() -> Result<()> {
        assert_eq!(SHARP_DB, verified_idr::SHARP_DB);
        for (w, h, qp, accepted) in [
            (1440, 900, 25, true),
            (1440, 900, 26, false),
            (1439, 899, 25, false),
            (639, 359, 12, true),
        ] {
            let desk = RealisticDesktop::new(w, h, 1)?;
            let source = desk.screen();
            let packet = encode(source, qp)?;
            let measured = verify_first_idr(source, &packet)?;
            let (reference, _) = controls(source, source, &packet)?;
            assert_eq!(measured.luma_psnr(), reference);
            assert_eq!(measured.is_sharp(), reference >= SHARP_DB);
            assert_eq!(measured.is_sharp(), accepted);
        }
        Ok(())
    }

    #[test]
    fn reject_scaled_even_when_the_reference_is_sharp() -> Result<()> {
        let flat = Screen::new(640, 360, 0x777777);
        let half = flat.downscale(320, 180)?;
        let packet = encode(&half, 12)?;
        let (reference, _) = controls(&flat, &half, &packet)?;
        assert!(reference >= SHARP_DB);
        assert!(verify_first_idr(&flat, &packet).is_err());
        Ok(())
    }
}
