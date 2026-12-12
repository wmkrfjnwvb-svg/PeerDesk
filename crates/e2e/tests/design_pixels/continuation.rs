//! 只在离线副本中续编。每张原尺寸帧的完整 H.264 和显示像素都必须匹配。
use super::{
    low_rate::{BPS, STEP},
    pipe, play, Chart, Result, Screen, UsageMode, HEIGHT, HZ, STOP, WIDTH,
};
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use peerdesk_media::{
    annexb::has_idr,
    backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    qp::MIN_QP,
    screen_to_i420,
    slice_qp::SliceQp,
    soft::OpenH264Backend,
    H264Decoder,
};
use std::io::Write;

#[test]
fn low_rate_continuation() -> Result<()> {
    for mode in [UsageMode::Everyday, UsageMode::Design] {
        measure(mode)?;
    }
    Ok(())
}

fn measure(mode: UsageMode) -> Result<()> {
    let mut enc = OpenH264Backend::new();
    enc.reconfigure(
        (WIDTH, HEIGHT),
        Rates {
            bps: BPS,
            fps: mode.sending_fps(u32::from(HZ)),
        },
    )?;
    let mut dec = H264Decoder::new()?;
    let mut reader = SliceQp::new();
    let mut token = 0;
    let budget = usize::try_from(STEP)?;
    let mut encode = |src: &Screen, qp: u8, key: bool| -> Result<(Vec<u8>, Screen)> {
        token += 1;
        let (_, _, y, u, v) = screen_to_i420(src);
        let input = FrameInput::I420 {
            y: &y,
            u: &u,
            v: &v,
        };
        let ask = FrameAsk {
            token,
            budget,
            qp: Some(qp),
            keyframe: key,
        };
        let Submitted::Ready(Finished::Frame(frame)) = enc.submit(input, ask)? else {
            return Err("离线同步编码缺帧".into());
        };
        assert_eq!(frame.token, token);
        assert_eq!(frame.key, key);
        assert_eq!(has_idr(&frame.data), key);
        assert_eq!(reader.frame(&frame.data).qp, Some(qp));
        let header = FrameHeader {
            codec: Codec::H264,
            key,
            width: WIDTH,
            height: HEIGHT,
        };
        let shown = dec
            .decode_picture(&header, &frame.data)?
            .ok_or("离线回解缺帧")?
            .to_screen()?;
        Ok((frame.data, shown))
    };

    let mut matched = 0;
    let mut last = None;
    let source = play(mode, BPS, None, |tick, src, shown, pipe| {
        if (shown.width(), shown.height()) != (WIDTH, HEIGHT) {
            assert_eq!(matched, 0, "原尺寸参考链中断");
            return Ok(());
        }
        let qp = pipe.slice_qp.ok_or("缺少原尺寸片头 QP")?;
        assert_eq!(pipe.key, matched == 0, "预期一张原尺寸 IDR 后全为 P 帧");
        let (data, decoded) = encode(src, qp, pipe.key)?;
        if data != pipe.payload || decoded != shown {
            return Err(format!("{mode:?} 第 {tick} 拍重演不一致，拒绝续编").into());
        }
        matched += 1;
        if tick >= STOP {
            last = Some(qp);
        }
        Ok(())
    })?;
    let last = last.ok_or("没有编辑后的原尺寸画面")?;
    let chart = Chart::at(STOP);
    let (idr, _) = pipe::reference(&source, MIN_QP)?;
    let reference = chart.compare(&source, &idr);
    writeln!(
        std::io::stdout().lock(),
        "{mode:?} matched={matched} last_qp={last} reference={}",
        reference.csv()
    )?;

    let mut total = 0;
    let mut within_budget = true;
    for qp in (MIN_QP..last).rev() {
        let (data, shown) = encode(&source, qp, false)?;
        let errors = chart.compare(&source, &shown);
        total += data.len();
        // 超额帧已进入离线参考链，此后即使单步够小也不能把这条路径记作可行。
        within_budget &= data.len() <= budget;
        writeln!(std::io::stdout().lock(),
            "{mode:?} offline_qp={qp} h264={} total={total} within_budget={within_budget} within_reference={} mse={}",
            data.len(), errors.within(reference), errors.csv())?;
    }
    Ok(())
}

#[path = "feedback.rs"]
mod feedback;
