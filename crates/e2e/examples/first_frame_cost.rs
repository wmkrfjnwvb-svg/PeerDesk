//! cargo run --release -p peerdesk-e2e --example first_frame_cost > first-frame.csv
//! 固定 1440×900、种子 1、30 fps。各行独立新开编码器，源始终是同一张桌面。
//! resize 只缩放，policy 只改起步容量和编码比例，direct 绕开首帧策略按指定 QP 编 IDR。
//! 只算 H.264 码流的串行化下限，未计协议头、纠错、排队、传播、编解码或实际呈现。

use std::io::{self, Write};

use peerdesk_core::{
    frame::Frame,
    media::{encode_job, FrameJob, MediaSender, SenderConfig},
    scale::{scaled_size, FULL_PERMILLE, START_PERMILLE},
    screen::Screen,
    time::Time,
    video::{Codec, FrameHeader, VideoDecoder},
};
use peerdesk_e2e::{luma_psnr, RealisticDesktop, SHARP_DB};
use peerdesk_media::{
    annexb::{nal_type, nal_units, NAL_IDR},
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    slice_qp::SliceQp,
    soft::OpenH264Backend,
    H264Decoder, H264Encoder,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn first_frame(source: &Screen, start_bps: u64, scale: u16) -> Result<(FrameJob, Vec<u8>)> {
    let cfg = SenderConfig {
        start_bps,
        ..SenderConfig::default()
    };
    let mut encoder = H264Encoder::with_max_bps(cfg.fps, cfg.max_bps)
        .with_policy(&cfg.policy)
        .with_hardware(|_, _, _, _| Err("只测软件".into()));
    let mut tx = MediaSender::detached(cfg, Codec::H264);
    let mut job = tx.start_frame(Time::ZERO, 180_000);
    job.scale_permille = scale;
    let (encoded, _) = encode_job(&mut encoder, &job, &Frame::rgb(source.clone()), true)?;
    Ok((job, encoded.ok_or("没有编码帧")?.payload))
}

fn direct(input: &Screen, qp: u8) -> Result<Vec<u8>> {
    let header = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: input.width(),
        height: input.height(),
    };
    let mut encoder = OpenH264Backend::new();
    encoder.reconfigure(
        (header.width, header.height),
        Rates {
            bps: 20_000_000,
            fps: 30,
        },
    )?;
    let (_, _, y, u, v) = screen_to_i420(input);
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
        return Err("独立编码没有出帧".into());
    };
    Ok(header.frame(&frame.data))
}

// 和 static_refine_pixels 一致，用源图亮度的水平、垂直梯度之和筛选高对比边缘。
fn edge_mse(source: &Screen, shown: &Screen) -> Result<f64> {
    let luma = |s: &Screen, x, y| -> Result<f64> {
        let p = *s.row(x, y, 1).first().ok_or("画面尺寸不符")?;
        Ok(0.299 * f64::from((p >> 16) & 255)
            + 0.587 * f64::from((p >> 8) & 255)
            + 0.114 * f64::from(p & 255))
    };
    let mut sum = 0.0;
    let mut count = 0u32;
    for y in 1..source.height() - 1 {
        for x in 1..source.width() - 1 {
            let dx = luma(source, x + 1, y)? - luma(source, x - 1, y)?;
            let dy = luma(source, x, y + 1)? - luma(source, x, y - 1)?;
            if dx.abs() + dy.abs() > 64.0 {
                sum += (luma(source, x, y)? - luma(shown, x, y)?).powi(2);
                count += 1;
            }
        }
    }
    if count == 0 {
        return Err("没有边缘样本".into());
    }
    Ok(sum / f64::from(count))
}

fn quality(source: &Screen, picture: &Screen) -> Result<(f64, f64)> {
    let full = picture.upscale(source.width(), source.height())?;
    Ok((luma_psnr(&full, source), edge_mse(source, &full)?))
}

fn encoded_row(out: &mut impl Write, source: &Screen, label: &str, payload: &[u8]) -> Result<()> {
    let (header, data) = FrameHeader::parse(payload)?;
    if !header.key || !nal_units(data).iter().any(|n| nal_type(n) == NAL_IDR) {
        return Err("首图不是 IDR".into());
    }
    let qp = SliceQp::new().frame(data).qp.ok_or("读不到切片 QP")?;
    // 与零解码时钟的 E2E 路径一致，直接解到 RGB。NV12 再转 RGB 的舍入不同。
    let mut decoder = H264Decoder::new()?;
    let picture = decoder.decode(&header, data)?.ok_or("没有解码画面")?;
    let (db, mse) = quality(source, picture)?;
    let bytes = data.len();
    let ms = |bps| bytes as f64 * 8000.0 / bps;
    writeln!(
        out,
        "{label},{},{},{qp},{bytes},{db},{mse},{},{},{}",
        header.width,
        header.height,
        db >= SHARP_DB,
        ms(20_000_000.0),
        ms(700_000.0)
    )?;
    Ok(())
}

fn main() -> Result<()> {
    let desk = RealisticDesktop::new(1440, 900, 1)?;
    let src = desk.screen();
    let mut out = io::stdout().lock();
    writeln!(out, "method,start_bps,encoder_bps,frame_budget_bytes,key_allowance_bytes,requested_qp,width,height,slice_qp,h264_bytes,luma_psnr_db,edge_mse,at_least_38db,h264_ms_20mbps,h264_ms_700kbps")?;
    for scale in [START_PERMILLE, FULL_PERMILLE] {
        let (w, h) = scaled_size(src.width(), src.height(), scale);
        let input = src.downscale(w, h)?;
        let (db, mse) = quality(src, &input)?;
        writeln!(
            out,
            "resize,NA,NA,NA,NA,NA,{w},{h},NA,NA,{db},{mse},NA,NA,NA"
        )?;

        for start in [1_000_000, 4_000_000, 10_000_000, 20_000_000, 30_000_000] {
            let (job, payload) = first_frame(src, start, scale)?;
            let allowance = job.rate_bps * peerdesk_media::BIG_FRAME_US / 8_000_000;
            let label = format!(
                "policy,{start},{},{},{allowance},NA",
                job.rate_bps, job.budget
            );
            encoded_row(&mut out, src, &label, &payload)?;
        }

        for qp in peerdesk_media::qp::MIN_QP..=peerdesk_media::qp::MAX_QP {
            let payload = direct(&input, qp)?;
            encoded_row(&mut out, src, &format!("direct,NA,NA,NA,NA,{qp}"), &payload)?;
        }
    }
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_e2e::world::World;
    use std::path::Path;

    #[test]
    fn baseline_matches_the_startup_world() -> Result<()> {
        let mut world = World::load(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("bench/user-startup-2026-12-10/worlds/570d3221b31545d8.world"),
        )?;
        // 只需等到首图。
        world.scenario.phases.first_mut().ok_or("没有阶段")?.frames = 12;
        let s = &world.scenario;
        let desk = RealisticDesktop::new(s.width, s.height, s.seed)?;
        let (_, bytes) = first_frame(desk.screen(), s.start_bps, START_PERMILLE)?;
        let mut row = Vec::new();
        encoded_row(&mut row, desk.screen(), "baseline", &bytes)?;
        let csv = String::from_utf8(row)?;
        let fields = csv.split(',').collect::<Vec<_>>();
        let [_, "720", "450", _, _, db, ..] = fields.as_slice() else {
            return Err("首图尺寸不符".into());
        };
        assert_eq!(Some(db.parse::<f64>()?), world.run()?.first_shown_psnr);
        Ok(())
    }

    #[test]
    fn direct_qp_is_read_from_the_bitstream() -> Result<()> {
        let desk = RealisticDesktop::new(1440, 900, 1)?;
        let bytes = direct(desk.screen(), 25)?;
        let (_, data) = FrameHeader::parse(&bytes)?;
        assert_eq!(SliceQp::new().frame(data).qp, Some(25));
        Ok(())
    }
}
