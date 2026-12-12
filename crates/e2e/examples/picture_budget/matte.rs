//! 首图及滚动一帧的独立对照。完整颜色层和滚动索引均经压缩、再解码后才允许叠加。
#[path = "matte/fit.rs"]
mod fit;
use super::{
    decode, delta, io, luma_psnr, original_bytes, rgb_db, Filter, H264Decoder, Layer,
    OpenH264Backend, Planes, Result, Samples, Screen, SliceQp, VideoDecoder, Write,
    FRAME_HEADER_LEN, LIMIT, SHARP_DB,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Base,
    Exact,
    Half,
    MatteHalf,
    MatteFull,
    MatteSoft,
    FitHalf,
}

#[derive(Default)]
struct Mean {
    rgb: [u32; 3],
    n: u32,
}

impl Mean {
    fn add(&mut self, p: u32) {
        for (v, shift) in self.rgb.iter_mut().zip([16, 8, 0]) {
            *v += (p >> shift) & 255;
        }
        self.n += 1;
    }

    fn pixel(self) -> Option<u32> {
        (self.n > 0).then(|| {
            self.rgb
                .into_iter()
                .fold(0, |p, c| (p << 8) | ((c + self.n / 2) / self.n))
        })
    }
}

// 只平均 H.264 负责的点。完全被覆盖的格子向内延拓相邻底图两圈，
// 使 4:2:0 采色与双线性放大少混入底色。更深处固定中灰，避免引入纹理。
fn reduced(src: &Screen, layer: &Layer, factor: u16) -> Result<Screen> {
    let width = (src.width() / factor) & !1;
    let height = (src.height() / factor) & !1;
    let (w, h) = (usize::from(width), usize::from(height));
    let (sw, sh) = layer.size;
    let mut cells = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let mut color = Mean::default();
            for row in y * sh / h..(y + 1) * sh / h {
                for col in x * sw / w..(x + 1) * sw / w {
                    let i = row * sw + col;
                    if layer.indices.get(i) == Some(&0) {
                        color.add(*src.pixels().get(i).ok_or("背景尺寸错误")?);
                    }
                }
            }
            cells.push(color.pixel());
        }
    }
    for _ in 0..2 {
        let old = cells.clone();
        for (i, dst) in cells.iter_mut().enumerate().filter(|(_, p)| p.is_none()) {
            let (x, y) = (i % w, i / w);
            let mut color = Mean::default();
            for row in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for col in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    if let Some(Some(p)) = old.get(row * w + col) {
                        color.add(*p);
                    }
                }
            }
            *dst = color.pixel();
        }
    }
    Ok(Screen::from_pixels(
        width,
        height,
        cells.into_iter().map(|p| p.unwrap_or(0x808080)).collect(),
    )?)
}

fn planes(src: &Screen, mask: &Layer, mode: Mode) -> Result<Planes> {
    match mode {
        Mode::Base | Mode::Exact => Planes::prepare(src, Filter::Base),
        Mode::Half => Planes::prepare(src, Filter::Half),
        Mode::MatteHalf => Planes::prepare(&reduced(src, mask, 2)?, Filter::Base),
        Mode::FitHalf => Planes::prepare(src, Filter::Base),
        Mode::MatteFull => Planes::prepare(&reduced(src, mask, 1)?, Filter::Base),
        Mode::MatteSoft => Planes::prepare(&reduced(src, mask, 1)?, Filter::Soft),
    }
}

// 与 first_frame_cost 同一原图梯度口径，文字以外的高对比边缘也计入。
fn y(p: u32) -> f64 {
    0.299 * f64::from((p >> 16) & 255)
        + 0.587 * f64::from((p >> 8) & 255)
        + 0.114 * f64::from(p & 255)
}

fn edges(src: &Screen) -> Result<Vec<usize>> {
    let w = usize::from(src.width());
    let mut points = Vec::new();
    let at = |i: usize| src.pixels().get(i).copied().map(y).ok_or("缺少原稿像素");
    for i in w..src.pixels().len() - w {
        if i % w != 0
            && i % w != w - 1
            && (at(i + 1)? - at(i - 1)?).abs() + (at(i + w)? - at(i - w)?).abs() > 64.
        {
            points.push(i);
        }
    }
    if points.is_empty() {
        return Err("没有高对比边缘".into());
    }
    Ok(points)
}

fn edge_mse(src: &Screen, shown: &Screen, points: &[usize]) -> Result<f64> {
    let mut sum = 0.;
    for &i in points {
        let a = *src.pixels().get(i).ok_or("缺少原稿像素")?;
        let b = *shown.pixels().get(i).ok_or("缺少回解像素")?;
        sum += (y(a) - y(b)).powi(2);
    }
    Ok(sum / points.len() as f64)
}

struct Pair {
    first: Layer,
    next: Layer,
    layer_bytes: [usize; 2],
    first_bg: Screen,
    next_bg: Screen,
}

impl Pair {
    fn new(images: &Samples, exact: bool) -> Result<Self> {
        let (_, old, base) = Layer::split(&images.source)?.ok_or("缺少色层")?;
        let mut colors = old.colors;
        // 不替换现有槽。色表已满时保留原表。
        if exact && colors.len() < 8 {
            colors.push(u64::from(base));
        }
        let (first_bg, first) = Layer::extract(&images.source, base, &colors)?;
        let (next_bg, next) = Layer::extract(&images.moved, base, &colors)?;
        let bytes = first.compress_rows()?;
        let (w, h) = first.size;
        let decoded = Layer::read_rows(&bytes, &first_bg)?;
        let diff =
            delta::compress(&decoded.indices, &next.indices, w, h).ok_or("滚动差分编码失败")?;
        let moved = Layer {
            colors: decoded.colors.clone(),
            size: decoded.size,
            indices: delta::decompress(&decoded.indices, &diff, w, h).ok_or("滚动差分解码失败")?,
        };
        if decoded != first
            || moved != next
            || decoded.apply(&first_bg)? != images.source
            || moved.apply(&next_bg)? != images.moved
        {
            return Err("无损色层不一致".into());
        }
        Ok(Self {
            first: decoded,
            next: moved,
            layer_bytes: [bytes.len(), diff.len()],
            first_bg,
            next_bg,
        })
    }
}

// 仅核对索引代价。以最后一个底色槽与 0 交换后压缩，再反向交换；另计每帧 1 B 标记。
fn reordered(pair: &Pair) -> Result<[usize; 2]> {
    let slot = u8::try_from(pair.first.colors.len())?;
    let swap = |values: &[u8]| -> Vec<u8> {
        values
            .iter()
            .map(|&v| if v == 0 || v == slot { v ^ slot } else { v })
            .collect()
    };
    let first = Layer {
        colors: pair.first.colors.clone(),
        size: pair.first.size,
        indices: swap(&pair.first.indices),
    };
    let bytes = first.compress_rows()?;
    let (w, h) = first.size;
    let decoded = Layer::read_rows(&bytes, &pair.first_bg)?;
    let moved = swap(&pair.next.indices);
    let diff = delta::compress(&decoded.indices, &moved, w, h).ok_or("重排差分编码失败")?;
    let restored = delta::decompress(&decoded.indices, &diff, w, h).ok_or("重排差分解码失败")?;
    if decoded.colors != pair.first.colors
        || swap(&decoded.indices) != pair.first.indices
        || swap(&restored) != pair.next.indices
    {
        return Err("重排损坏索引".into());
    }
    Ok([bytes.len() + 1, diff.len() + 1])
}

struct Scores {
    h264: usize,
    wire: usize,
    db: f64,
    rgb: f64,
    edge: f64,
}

impl Scores {
    fn csv(&self) -> String {
        format!(
            "{},{},{:.6},{:.6},{:.6}",
            self.h264, self.wire, self.db, self.rgb, self.edge
        )
    }

    fn matches(&self, base: &Self) -> bool {
        self.db >= base.db && self.db >= SHARP_DB && self.rgb >= base.rgb && self.edge <= base.edge
    }
}

fn trial(
    images: &Samples,
    pair: &Pair,
    mode: Mode,
    qp: u8,
    edges: &[Vec<usize>; 2],
) -> Result<[Scores; 2]> {
    let [first_edges, next_edges] = edges;
    let mut enc = OpenH264Backend::experimental_main_cabac();
    let mut decoder = H264Decoder::new()?;
    let mut control = H264Decoder::new()?;
    let mut slice = SliceQp::new();
    let mut frame = |src: &Screen,
                     bg: &Screen,
                     layer: &Layer,
                     cost: usize,
                     token,
                     desired,
                     points: &[usize]|
     -> Result<Scores> {
        let input = planes(bg, layer, mode)?;
        let encoded = input.encode(&mut enc, desired, token)?;
        if encoded.key != (token == 1) || slice.frame(&encoded.data).qp != Some(desired) {
            return Err("关键帧或实际片头 QP 不符".into());
        }
        let raw = decode(&mut decoder, &encoded, input.size)?;
        let untouched = decode(&mut control, &encoded, input.size)?;
        let scaled = input.size != (src.width(), src.height());
        let background = if scaled {
            raw.upscale(src.width(), src.height())?
        } else {
            raw
        };
        let shown = layer.apply(&background)?;
        if decoder.screen() != Some(&untouched) {
            return Err("叠加污染了内部参考".into());
        }
        let h264 = encoded.data.len();
        // 沿用 picture_budget 的封装，缩放时每帧另算原宽高。
        let wire = original_bytes(h264 + cost + FRAME_HEADER_LEN + 14 + if scaled { 4 } else { 0 });
        Ok(Scores {
            h264,
            wire,
            db: luma_psnr(&shown, src),
            rgb: rgb_db(&shown, src),
            edge: edge_mse(src, &shown, points)?,
        })
    };
    let [first, next] = pair.layer_bytes;
    Ok([
        frame(
            &images.source,
            &pair.first_bg,
            &pair.first,
            first,
            1,
            qp,
            first_edges,
        )?,
        frame(
            &images.moved,
            &pair.next_bg,
            &pair.next,
            next,
            2,
            30,
            next_edges,
        )?,
    ])
}

pub(super) fn measure(w: u16, h: u16, seed: u64) -> Result<()> {
    let images = Samples::new(w, h, seed)?;
    let points = [edges(&images.source)?, edges(&images.moved)?];
    let old = Pair::new(&images, false)?;
    let exact = Pair::new(&images, true)?;
    let mut out = io::stdout().lock();
    writeln!(out,"width,height,seed,mode,qp,layer_b,delta_b,h264_b,wire_b,y_db,rgb_db,edge_mse,next_h264_b,next_wire_b,next_y_db,next_rgb_db,next_edge_mse,pass")?;
    let mut reference = None;
    let mut record = |mode: Mode, qp: u8, pair: &Pair, upper: f64| -> Result<()> {
        let result = trial(&images, pair, mode, qp, &points)?;
        let [first, next] = &result;
        assert!(first.db <= upper + 1e-9);
        let [layer, delta] = pair.layer_bytes;
        let pass = reference.as_ref().is_some_and(|[a, b]: &[Scores; 2]| {
            first.wire <= LIMIT
                && first.matches(a)
                && next.matches(b)
                && next.h264 <= b.h264
                && next.wire <= b.wire
        });
        writeln!(
            out,
            "{w},{h},{seed},{mode:?},{qp},{layer},{delta},{},{},{pass}",
            first.csv(),
            next.csv()
        )?;
        reference.get_or_insert(result);
        Ok(())
    };
    for (mode, qp) in [
        (Mode::Base, 30),
        (Mode::Exact, 30),
        (Mode::Half, 30),
        (Mode::MatteHalf, 30),
        (Mode::MatteHalf, 24),
        (Mode::MatteHalf, 20),
        (Mode::MatteFull, 30),
        (Mode::MatteSoft, 30),
        (Mode::MatteSoft, 32),
    ] {
        let pair = if mode == Mode::Base { &old } else { &exact };
        record(mode, qp, pair, f64::INFINITY)?;
    }
    if exact.first.colors.len() > old.first.colors.len() {
        let [first, next] = reordered(&exact)?;
        writeln!(
            io::stderr().lock(),
            "底色索引重排含模式位，首层 {first} B，次层 {next} B"
        )?;
    }
    if w.is_multiple_of(4) && h.is_multiple_of(4) {
        let mut fit = exact;
        let (first, upper) = fit::solve(&fit.first_bg, &fit.first)?;
        let (next, _) = fit::solve(&fit.next_bg, &fit.next)?;
        let shown = fit.first.apply(&first.upscale(w, h)?)?;
        let ideal = luma_psnr(&shown, &images.source);
        assert!(ideal <= upper + 1e-9);
        writeln!(
            io::stderr().lock(),
            "半尺寸不压缩拟合 {ideal:.6} dB，固定遮罩与双线性放大的亮度上界 {upper:.6} dB"
        )?;
        let edge = points.first().ok_or("无首图边缘位置")?;
        let minimum = fit::edge_floor(&images.source, &fit.first, edge)?;
        let uncompressed = edge_mse(&images.source, &shown, edge)?;
        assert!(uncompressed + 1e-9 >= minimum);
        writeln!(
            io::stderr().lock(),
            "首图边缘 {} 点，不压缩拟合边缘误差 {uncompressed:.6}，任意半尺寸背景边缘误差下界 {minimum:.6}",
            edge.len()
        )?;
        fit.first_bg = first;
        fit.next_bg = next;
        for qp in [24, 28] {
            record(Mode::FitHalf, qp, &fit, upper)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masked_pixels_do_not_contribute_to_a_mixed_cell() -> Result<()> {
        let mut src = Screen::new(4, 4, 0xffffff);
        src.fill(0, 0, 1, 1, 0x102030);
        src.fill(1, 0, 1, 1, 0x203040);
        let (_, layer) = Layer::extract(&src, 0xffffff, &[0xffffff])?;
        let half = reduced(&src, &layer, 2)?;
        assert_eq!(half.pixels(), &[0x182838; 4]);
        Ok(())
    }

    #[test]
    fn empty_cells_have_a_defined_background() -> Result<()> {
        let src = Screen::new(4, 4, 0xfefefe);
        let (_, layer) = Layer::extract(&src, 0xfefefe, &[0xfefefe])?;
        let half = reduced(&src, &layer, 2)?;
        assert_eq!(layer.apply(&half.upscale(4, 4)?)?, src);
        Ok(())
    }
}
