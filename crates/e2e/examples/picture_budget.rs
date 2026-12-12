//! 首图背景实验。传入宽、高、种子。每行独立编码首幅和一次滚动。
//! 整包大小含现有颜色层外封，缩放另计原宽高。不推断 FEC、排队或网络达标。
#[path = "../src/palette/delta.rs"]
mod delta;
#[path = "../src/palette/indices.rs"]
mod indices;
#[path = "../src/palette/map.rs"]
mod map;
#[path = "picture_budget/matte.rs"]
mod matte;
use map::Layer;
use peerdesk_core::{
    proto::{HEADER_LEN, MAX_DATAGRAM, VIDEO_HEADER_LEN},
    screen::Screen,
    transport::RS_PARITY_PREFIX,
    video::{Codec, FrameHeader, VideoDecoder, FRAME_HEADER_LEN},
};
use peerdesk_e2e::{luma_psnr, Action, RealisticDesktop, SHARP_DB};
use peerdesk_media::{
    backend::{EncodedOut, EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted},
    screen_to_i420,
    slice_qp::SliceQp,
    soft::OpenH264Backend,
    H264Decoder,
};
use std::{
    io::{self, Write},
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const LIMIT: usize = 34_966;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    Base,
    Soft,
    Chroma,
    ThreeQuarters,
    Half,
}

fn original_bytes(n: usize) -> usize {
    let overhead = HEADER_LEN + VIDEO_HEADER_LEN;
    let max = MAX_DATAGRAM - overhead - RS_PARITY_PREFIX;
    n + n.div_ceil(max) * overhead
}

fn smooth(data: &mut [u8], w: usize, limit: u8, strength: i32) -> Result<()> {
    if w == 0 || !data.len().is_multiple_of(w) {
        return Err("平面尺寸不符".into());
    }
    let before = data.to_vec();
    let h = data.len() / w;
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let i = y * w + x;
            let a = *before.get(i).ok_or("中心点缺失")?;
            let mut diff = 0;
            for j in [i - w, i - 1, i + 1, i + w] {
                let b = *before.get(j).ok_or("邻点缺失")?;
                if a.abs_diff(b) <= limit {
                    diff += i32::from(b) - i32::from(a);
                }
            }
            *data.get_mut(i).ok_or("缺失输出")? =
                u8::try_from((i32::from(a) * 32 + strength * diff + 16) / 32)?;
        }
    }
    Ok(())
}

struct Planes {
    size: (u16, u16),
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl Planes {
    fn prepare(bg: &Screen, filter: Filter) -> Result<Self> {
        let resized;
        let src = match filter {
            Filter::ThreeQuarters | Filter::Half => {
                let factor = if filter == Filter::Half { 2_u32 } else { 3 };
                let scale = |n| u16::try_from((u32::from(n) * factor / 4) & !1);
                resized = bg.downscale(scale(bg.width())?, scale(bg.height())?)?;
                &resized
            }
            Filter::Base | Filter::Soft | Filter::Chroma => bg,
        };
        let (w, _, mut y, mut u, mut v) = screen_to_i420(src);
        if matches!(filter, Filter::Soft | Filter::Chroma) {
            // 同一套有限范围系数，Y 从截断改为就近取整，随后仅平滑亮度相近的点。
            for (&p, value) in src.pixels().iter().zip(&mut y) {
                let luma = 66 * ((p >> 16) & 255) + 129 * ((p >> 8) & 255) + 25 * (p & 255);
                *value = u8::try_from(16 + ((luma + 128) >> 8))?;
            }
            let chroma = filter == Filter::Chroma;
            smooth(&mut y, w, if chroma { 10 } else { 9 }, 4)?;
            if chroma {
                for _ in 0..2 {
                    smooth(&mut u, w / 2, 255, 6)?;
                    smooth(&mut v, w / 2, 255, 6)?;
                }
            }
        }
        Ok(Self {
            size: (src.width(), src.height()),
            y,
            u,
            v,
        })
    }

    fn encode(&self, encoder: &mut OpenH264Backend, qp: u8, token: u64) -> Result<EncodedOut> {
        let keyframe = encoder.size() != Some(self.size);
        if keyframe {
            encoder.reconfigure(
                self.size,
                Rates {
                    bps: 20_000_000,
                    fps: 30,
                },
            )?;
        }
        let ask = FrameAsk {
            token,
            budget: usize::MAX,
            qp: Some(qp),
            keyframe,
        };
        let input = FrameInput::I420 {
            y: &self.y,
            u: &self.u,
            v: &self.v,
        };
        let Submitted::Ready(Finished::Frame(frame)) = encoder.submit(input, ask)? else {
            return Err("未出帧".into());
        };
        if keyframe && !frame.key {
            return Err("新尺寸缺少独立帧".into());
        }
        Ok(frame)
    }
}

struct Samples {
    source: Screen,
    first: Screen,
    first_layer: Vec<u8>,
    moved: Screen,
    next: Planes,
    next_layer: Vec<u8>,
}

impl Samples {
    fn new(w: u16, h: u16, seed: u64) -> Result<Self> {
        if !w.is_multiple_of(2)
            || !h.is_multiple_of(2)
            || !(320..=3840).contains(&w)
            || !(240..=2160).contains(&h)
        {
            return Err("实验限偶数宽高，宽 320 至 3840、高 240 至 2160".into());
        }
        let mut desk = RealisticDesktop::new(w, h, seed)?;
        let source = desk.screen().clone();
        let (first, layer, base) = Layer::split(&source)?.ok_or("此实验需要首图色层")?;
        let first_layer = layer.compress_rows()?;
        desk.step(Action::Scrolling)?;
        let moved = desk.screen().clone();
        let (next_bg, next_mask) = Layer::extract(&moved, base, &layer.colors)?;
        let next_layer = next_mask.compress()?;
        let next = Planes::prepare(&next_bg, Filter::Base)?;
        Ok(Self {
            source,
            first,
            first_layer,
            moved,
            next,
            next_layer,
        })
    }
}

fn decode(dec: &mut H264Decoder, f: &EncodedOut, size: (u16, u16)) -> Result<Screen> {
    let header = FrameHeader {
        codec: Codec::H264,
        key: f.key,
        width: size.0,
        height: size.1,
    };
    Ok(dec.decode(&header, &f.data)?.ok_or("未解出画面")?.clone())
}

fn rgb_db(a: &Screen, b: &Screen) -> f64 {
    let mut sum = 0.;
    for (&p, &q) in a.pixels().iter().zip(b.pixels()) {
        for shift in [0, 8, 16] {
            sum += f64::from(((p >> shift) & 255).abs_diff((q >> shift) & 255)).powi(2);
        }
    }
    if sum == 0. {
        return f64::INFINITY;
    }
    10. * (255. * 255. * 3. * a.pixels().len() as f64 / sum).log10()
}

struct Measurement {
    total: usize,
    db: f64,
    rgb: f64,
    prep_us: u128,
    next_size: usize,
    next_key: bool,
    next_db: f64,
}

fn run(images: &Samples, filter: Filter, qp: u8) -> Result<Measurement> {
    let mut encoder = OpenH264Backend::experimental_main_cabac();
    let start = Instant::now();
    let input = Planes::prepare(&images.first, filter)?;
    let prep_us = start.elapsed().as_micros();
    let key = input.encode(&mut encoder, qp, 1)?;
    if SliceQp::new().frame(&key.data).qp != Some(qp) {
        return Err("实际切片 QP 不符".into());
    }

    let mut decoder = H264Decoder::new()?;
    let mut reference = H264Decoder::new()?;
    let raw = decode(&mut decoder, &key, input.size)?;
    let untouched = decode(&mut reference, &key, input.size)?;
    let (w, h) = (images.source.width(), images.source.height());
    let scaled = input.size != (w, h);
    let background = if scaled { raw.upscale(w, h)? } else { raw };
    let shown = Layer::read_rows(&images.first_layer, &background)?.apply(&background)?;
    if decoder.screen() != Some(&untouched) {
        return Err("显示叠加污染了解码参考".into());
    }
    let db = luma_psnr(&shown, &images.source);
    let rgb = rgb_db(&shown, &images.source);
    // 5 字节标记、4 字节层长、4 字节帧号、1 字节全层标记。
    let total = FRAME_HEADER_LEN
        + 14
        + images.first_layer.len()
        + key.data.len()
        + if scaled { 4 } else { 0 };

    // 恢复原尺寸与原始转换。参考解码器从未做过显示叠加。
    let next = images.next.encode(&mut encoder, 30, 2)?;
    let decoded = decode(&mut decoder, &next, (w, h))?;
    if decoded != decode(&mut reference, &next, (w, h))? {
        return Err("后续帧参考不一致".into());
    }
    let displayed = Layer::read(&images.next_layer, &decoded)?.apply(&decoded)?;
    Ok(Measurement {
        total,
        db,
        rgb,
        prep_us,
        next_size: next.data.len(),
        next_key: next.key,
        next_db: luma_psnr(&displayed, &images.moved),
    })
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [mode, width, height, seed] = args.as_slice() {
        if mode == "matte" {
            return matte::measure(width.parse()?, height.parse()?, seed.parse()?);
        }
    }
    let [width, height, seed] = args.as_slice() else {
        return Err("用法为 picture_budget 宽 高 种子".into());
    };
    let images = Samples::new(width.parse()?, height.parse()?, seed.parse()?)?;
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "width,height,seed,filter,slice_qp,packet_b,original_datagrams_b,y_db,rgb_db,raw_38,raw_36,prep_us,next_h264_b,next_key,next_y_db"
    )?;
    for (filter, qp) in [
        (Filter::Base, 30),
        (Filter::Base, 33),
        (Filter::Soft, 30),
        (Filter::Chroma, 30),
        (Filter::Chroma, 32),
        (Filter::ThreeQuarters, 30),
        (Filter::Half, 30),
    ] {
        let m = run(&images, filter, qp)?;
        let meets = |threshold| m.total <= LIMIT && m.db.is_finite() && m.db >= threshold;
        writeln!(
            out,
            "{width},{height},{seed},{filter:?},{qp},{},{},{},{},{},{},{},{},{},{}",
            m.total,
            original_bytes(m.total),
            m.db,
            m.rgb,
            meets(SHARP_DB),
            meets(36.),
            m.prep_us,
            m.next_size,
            m.next_key,
            m.next_db
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_preserves_border_and_strong_edges() -> Result<()> {
        let mut y = [100; 9];
        *y.get_mut(4).ok_or("无中心点")? = 108;
        smooth(&mut y, 3, 9, 4)?;
        assert_eq!(y, [100, 100, 100, 100, 104, 100, 100, 100, 100]);
        *y.get_mut(4).ok_or("无中心点")? = 200;
        let previous = y;
        smooth(&mut y, 3, 9, 4)?;
        assert_eq!(y, previous);
        assert!(smooth(&mut y, 0, 9, 4).is_err());
        Ok(())
    }

    #[test]
    fn packet_ceiling_does_not_include_datagram_headers() {
        assert_eq!(original_bytes(33_634), 34_562);
        assert_eq!(original_bytes(34_014), 34_974);
        assert!(original_bytes(LIMIT) > LIMIT);
    }

    #[test]
    fn full_resolution_and_resized_background_both_leave_a_decodable_next_frame() -> Result<()> {
        let images = Samples::new(320, 240, 1)?;
        for filter in [Filter::Soft, Filter::ThreeQuarters] {
            let measured = run(&images, filter, 30)?;
            assert!(measured.next_size > 0);
            if filter == Filter::ThreeQuarters {
                assert!(measured.next_key);
            }
        }
        Ok(())
    }
}
