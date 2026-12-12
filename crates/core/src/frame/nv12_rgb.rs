/// NV12 转成 `0x00RRGGBB` 像素，写进 `out`（先清空）。
///
/// `y`、`uv` 是两个平面，每行 `pitch` 字节（显卡对齐，常大于宽度）；只取左上角 `width`×`height`。
/// 系数是 BT.601 有限范围（×256 的整数），和编码端的 RGB → YUV 互逆、和软件解码出来的颜色一致。
/// 平面不够长时缺的分量使用黑色的对应分量。尺寸溢出或无法预留空间时清空输出。
pub fn nv12_to_rgb(
    y: &[u8],
    uv: &[u8],
    pitch: usize,
    width: usize,
    height: usize,
    out: &mut Vec<u32>,
) {
    let count = width.checked_mul(height).unwrap_or_default();
    if count == 0 || out.try_reserve(count.saturating_sub(out.len())).is_err() {
        out.clear();
        return;
    }
    out.resize(count, 0);
    for (row, dst) in out.chunks_exact_mut(width).enumerate() {
        let luma = y.get(row.saturating_mul(pitch)..).unwrap_or_default();
        let chroma = uv
            .get((row / 2).saturating_mul(pitch)..)
            .unwrap_or_default();
        if let (Some(y), Some(uv)) = (luma.get(..width), chroma.get(..width)) {
            if width.is_multiple_of(2) {
                convert_row(y, uv, dst);
                continue;
            }
        }
        convert_partial_row(luma, chroma, dst);
    }
}

// 常见的完整偶数行一次处理共享色度的两个像素。长度和行距只在外层核对。
fn convert_row(y: &[u8], uv: &[u8], dst: &mut [u32]) {
    for (([a, b], [u, v]), pair) in y
        .as_chunks::<2>()
        .0
        .iter()
        .zip(uv.as_chunks::<2>().0)
        .zip(dst.as_chunks_mut::<2>().0)
    {
        let tint = Tint::new(*u, *v);
        *pair = [tint.pixel(*a), tint.pixel(*b)];
    }
}

fn convert_partial_row(y: &[u8], uv: &[u8], dst: &mut [u32]) {
    for (col, pixel) in dst.iter_mut().enumerate() {
        let pair = col & !1;
        let tint = Tint::new(
            uv.get(pair).copied().unwrap_or(128),
            uv.get(pair + 1).copied().unwrap_or(128),
        );
        *pixel = tint.pixel(y.get(col).copied().unwrap_or(16));
    }
}

struct Tint {
    red: i32,
    green: i32,
    blue: i32,
}

impl Tint {
    fn new(u: u8, v: u8) -> Self {
        let d = i32::from(u) - 128;
        let e = i32::from(v) - 128;
        Self {
            red: 409 * e,
            green: -100 * d - 208 * e,
            blue: 516 * d,
        }
    }

    fn pixel(&self, y: u8) -> u32 {
        let c = 298 * (i32::from(y) - 16) + 128;
        let channel = |offset: i32| u32::try_from(((c + offset) >> 8).clamp(0, 255)).unwrap_or(0);
        (channel(self.red) << 16) | (channel(self.green) << 8) | channel(self.blue)
    }
}

#[cfg(test)]
mod tests {
    use super::nv12_to_rgb;
    use std::{hint::black_box, time::Instant};

    // 冻结 3e06e44 中逐像素转换的路径，作为独立的逐位对照。
    fn original(
        y: &[u8],
        uv: &[u8],
        pitch: usize,
        width: usize,
        height: usize,
        out: &mut Vec<u32>,
    ) {
        out.clear();
        out.reserve(width * height);
        let clamp = |v: i32| u32::try_from((v >> 8).clamp(0, 255)).unwrap_or(0);
        for row in 0..height {
            let luma = y.get(row * pitch..).unwrap_or_default();
            let chroma = uv.get((row / 2) * pitch..).unwrap_or_default();
            for col in 0..width {
                let c = 298 * (i32::from(luma.get(col).copied().unwrap_or(16)) - 16) + 128;
                let pair = col & !1;
                let d = i32::from(chroma.get(pair).copied().unwrap_or(128)) - 128;
                let e = i32::from(chroma.get(pair + 1).copied().unwrap_or(128)) - 128;
                let r = clamp(c + 409 * e);
                let g = clamp(c - 100 * d - 208 * e);
                let b = clamp(c + 516 * d);
                out.push((r << 16) | (g << 8) | b);
            }
        }
    }

    fn compare(y: &[u8], uv: &[u8], pitch: usize, width: usize, height: usize) {
        let mut expected = vec![0xff00_ff00; 11];
        let mut actual = expected.clone();
        original(y, uv, pitch, width, height, &mut expected);
        nv12_to_rgb(y, uv, pitch, width, height, &mut actual);
        assert_eq!(
            actual,
            expected,
            "pitch {pitch}, {width}×{height}, planes {} / {}",
            y.len(),
            uv.len()
        );
    }

    #[test]
    fn invalid_sizes_clear_a_reused_buffer_and_pitch_cannot_wrap() {
        let mut pixels = vec![123; 6];
        nv12_to_rgb(&[], &[], 0, usize::MAX, 2, &mut pixels);
        assert!(pixels.is_empty());
        pixels.push(123);
        nv12_to_rgb(&[], &[], 0, usize::MAX, 1, &mut pixels);
        assert!(pixels.is_empty());
        nv12_to_rgb(&[235, 235], &[128, 128], usize::MAX, 2, 3, &mut pixels);
        assert_eq!(pixels, [0x00ff_ffff, 0x00ff_ffff, 0, 0, 0, 0]);
    }

    #[test]
    fn row_boundaries_odd_sizes_short_planes_and_padding() {
        let y: Vec<u8> = (0u8..=255).map(|n| n.wrapping_mul(71)).collect();
        let uv: Vec<u8> = (0u8..=255).rev().map(|n| n.wrapping_mul(47)).collect();
        for width in [0, 1, 2, 3, 6, 15, 16, 31, 32] {
            for height in [0, 1, 2, 3, 4, 5] {
                for pitch in [0, 1, width, width + 7, 48] {
                    for n in [0, 1, 2, 17, 32, 47, 84, 255] {
                        for m in [0, 1, 2, 13, 32, 255] {
                            compare(&y[..n], &uv[..m], pitch, width, height);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn exhaustive_luma_and_chroma_in_both_rows() {
        let y: Vec<_> = (0u8..=255).flat_map(|v| [v; 256]).collect();
        let mut uv: Vec<_> = (0u8..=255)
            .flat_map(|_| (0u8..=127).flat_map(|u| [u, 0]))
            .collect();
        for v in 0u8..=255 {
            for pair in uv.chunks_exact_mut(2) {
                pair[1] = v;
            }
            compare(&y, &uv, 256, 256, 256);
            for pair in uv.chunks_exact_mut(2) {
                pair[0] ^= 128;
            }
            compare(&y, &uv, 256, 256, 256);
        }
    }

    #[test]
    fn padded_desktop_reuses_both_buffers_with_fresh_pixels() {
        // 笔记本常见的 1366 像素宽度，色度行和亮度行都带填充。
        // 两条路径交替先跑，每帧都改变源像素，防止沿用旧输出也能通过。
        let samples = paired_frames(1366, 768, 1408, 3, true);
        assert_eq!(samples.map(|lane| lane.len()), [3, 3]);
    }

    #[test]
    #[ignore = "release only, compare identical pixels on the same CPU"]
    fn paired_cost() {
        for (w, h, pitch) in [
            (1280, 720, 1280),
            (1440, 900, 1536),
            (1920, 1080, 2048),
            (3840, 2160, 3840),
        ] {
            let samples = paired_frames(w, h, pitch, 25, false);
            eprintln!("{w}x{h} median_us {} -> {}", samples[0][12], samples[1][12]);
        }
    }

    fn paired_frames(
        w: usize,
        h: usize,
        pitch: usize,
        count: usize,
        change: bool,
    ) -> [Vec<u128>; 2] {
        type Converter = fn(&[u8], &[u8], usize, usize, usize, &mut Vec<u32>);
        let mut s = 127u32;
        let mut y: Vec<u8> = (0..pitch * h)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                s.to_be_bytes()[0]
            })
            .collect();
        let mut a = Vec::new();
        let mut b = Vec::new();
        let mut samples = [vec![], vec![]];
        for round in 0..count + 2 {
            if change {
                for row in y.chunks_exact_mut(pitch) {
                    row[w - 1] = if round % 2 == 0 { 16 } else { 235 };
                }
            }
            let uv = &y[..pitch * h / 2];
            for index in [round % 2, 1 - round % 2] {
                let (convert, out): (Converter, _) = if index == 0 {
                    (original, &mut a)
                } else {
                    (nv12_to_rgb, &mut b)
                };
                let start = Instant::now();
                convert(black_box(y.as_slice()), black_box(uv), pitch, w, h, out);
                if round > 1 {
                    samples[index].push(start.elapsed().as_micros());
                }
            }
            assert_eq!(a, b);
        }
        for lane in &mut samples {
            lane.sort_unstable();
        }
        samples
    }
}
