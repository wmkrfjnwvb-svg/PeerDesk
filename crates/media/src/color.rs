//! RGB 和 YUV 4:2:0 之间的转换。
//!
//! openh264 自带的转换逐像素做浮点运算，而且按列遍历，1080p 一帧要几十毫秒，比编码本身还慢。
//! 这里用同一套 BT.601 有限范围系数（都是 1/256 的整数倍）做整数运算、按行遍历，
//! 与 openh264 的结果逐字节核对。复用输出平面，先确定长度再连续写入，便于编译器并行计算。

#[cfg(target_arch = "x86_64")]
mod avx2;

/// 把 `0x00RRGGBB` 像素（宽高都是偶数）转成 I420 的三个平面，覆盖 `y`、`u`、`v`。
pub fn rgb_to_i420(
    pixels: &[u32],
    width: usize,
    y: &mut Vec<u8>,
    u: &mut Vec<u8>,
    v: &mut Vec<u8>,
) {
    convert_i420::<false>(pixels, width, y, u, v);
}

// 共享采集图已保证整齐的偶数尺寸。持有当前图的只读引用直到本次转换结束。
pub(super) fn capture_i420(pixels: &[u32], width: usize, planes: &mut (Vec<u8>, Vec<u8>, Vec<u8>)) {
    let (y, u, v) = planes;
    convert_i420::<true>(pixels, width, y, u, v);
}

fn convert_i420<const REUSE_ROWS: bool>(
    pixels: &[u32],
    width: usize,
    y: &mut Vec<u8>,
    u: &mut Vec<u8>,
    v: &mut Vec<u8>,
) {
    let pair = width.saturating_mul(2);
    if pair == 0 {
        y.clear();
        u.clear();
        v.clear();
        return;
    }
    let rows = pixels.chunks_exact(pair);
    let chroma_width = width / 2;
    // 首次分配或输出平面长度变化时走通用转换。等面积换尺寸时仍会完整重算。
    #[cfg(target_arch = "x86_64")]
    let reuse =
        y.len() == rows.len() * pair && u.len() == rows.len() * chroma_width && v.len() == u.len();
    y.resize_with(rows.len() * pair, u8::default);
    u.resize_with(rows.len() * chroma_width, u8::default);
    v.resize_with(u.len(), u8::default);

    #[cfg(target_arch = "x86_64")]
    if reuse && avx2::convert::<REUSE_ROWS>(None, pixels, width, y, u, v) {
        return;
    }
    luma(pixels, y);
    if chroma_width == 0 {
        return;
    }
    for ((pair, us), vs) in rows
        .zip(u.chunks_exact_mut(chroma_width))
        .zip(v.chunks_exact_mut(chroma_width))
    {
        let (top, bottom) = pair.split_at(width);
        chroma_line(top, bottom, us, vs);
    }
}

fn luma(pixels: &[u32], y: &mut [u8]) {
    for (dst, &pixel) in y.iter_mut().zip(pixels) {
        let r = (pixel >> 16) & 255;
        let g = (pixel >> 8) & 255;
        let b = pixel & 255;
        *dst = u8::try_from((66 * r + 129 * g + 25 * b + (16 << 8)) >> 8).unwrap_or(u8::MAX);
    }
}

/// 上次输出仍对应 previous 时，只重算确实变过的行对。每个 2×2 色度单元
/// 完整落在一个行对里，绝不按采样估计跳过像素。
pub(super) fn update_i420(
    previous: &[u32],
    pixels: &[u32],
    width: usize,
    planes: &mut (Vec<u8>, Vec<u8>, Vec<u8>),
) {
    let (y, u, v) = planes;
    let two = 2 * width;
    debug_assert!(width >= 2 && width.is_multiple_of(2));
    debug_assert_eq!(pixels.len(), previous.len());
    debug_assert_eq!(y.len(), pixels.len());
    debug_assert_eq!(u.len() * 4, y.len());
    debug_assert_eq!(v.len(), u.len());
    #[cfg(target_arch = "x86_64")]
    if avx2::convert::<false>(Some(previous), pixels, width, y, u, v) {
        return;
    }
    for (((now, old), ys), (us, vs)) in pixels
        .chunks_exact(two)
        .zip(previous.chunks_exact(two))
        .zip(y.chunks_exact_mut(two))
        .zip(
            u.chunks_exact_mut(width / 2)
                .zip(v.chunks_exact_mut(width / 2)),
        )
    {
        if now != old {
            luma(now, ys);
            let (top, bottom) = now.split_at(width);
            chroma_line(top, bottom, us, vs);
        }
    }
}

fn chroma_line(top: &[u32], bottom: &[u32], us: &mut [u8], vs: &mut [u8]) {
    let above = top.as_chunks::<2>().0;
    let below = bottom.as_chunks::<2>().0;
    for (([a, b], [c, d]), (u, v)) in above.iter().zip(below).zip(us.iter_mut().zip(vs)) {
        // 同一通道四个像素的和最多 1020。红、蓝相隔 16 位，可一起求和且不会互相进位。
        let sum = |mask| (a & mask) + (b & mask) + (c & mask) + (d & mask);
        let rb: u32 = sum(0x00ff_00ff);
        let r = rb >> 16;
        let g = sum(0x0000_ff00) >> 8;
        let b = rb & 0xffff;
        // BT.601 有限范围。负系数项的绝对值之和最多 112 × 1020，偏置在除以 1024 前加。
        *u = u8::try_from(((128 << 10) + 112 * b - 38 * r - 74 * g) >> 10).unwrap_or_default();
        *v = u8::try_from(((128 << 10) + 112 * r - 94 * g - 18 * b) >> 10).unwrap_or_default();
    }
}

#[cfg(test)]
mod conversion_tests {
    use super::rgb_to_i420;

    #[test]
    fn packed_channels_do_not_carry_into_neighbors_or_use_alpha() {
        // 相邻色度样本分别为纯红、纯蓝、纯绿，像素最高字节不参与转换。
        let row = [
            0xffff_0000,
            0x00ff_0000,
            0x0000_00ff,
            0xff00_00ff,
            0x0000_ff00,
            0xa500_ff00,
        ];
        let (mut y, mut u, mut v) = (vec![0; 30], vec![255; 7], vec![255; 15]);
        rgb_to_i420(&row.repeat(2), 6, &mut y, &mut u, &mut v);
        assert_eq!(y, [81, 81, 40, 40, 144, 144].repeat(2));
        assert_eq!(u, [90, 239, 54]);
        assert_eq!(v, [239, 110, 34]);

        // 缩小后所有旧字节都应覆盖。四个像素参与同一点的色度计算。
        rgb_to_i420(
            &[0xff0000, 0x00ff00, 0x0000ff, 0xffffff],
            2,
            &mut y,
            &mut u,
            &mut v,
        );
        assert_eq!(y, [81, 144, 40, 235]);
        assert_eq!(u, [128]);
        assert_eq!(v, [128]);
    }

    #[test]
    fn full_and_partial_row_pairs_agree_with_scalar_conversion() {
        let mut seed = 71_u32;
        for width in [6, 8, 10, 14, 16, 18, 30, 32, 34, 1366] {
            let mut current: Vec<_> = (0..width * 6)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    seed
                })
                .collect();
            let mut planes = (vec![], vec![], vec![]);
            let mut expected = (
                vec![0; width * 6],
                vec![0; width * 6 / 4],
                vec![0; width * 6 / 4],
            );
            for step in 0..5 {
                if step == 0 || step == 4 {
                    if step == 4 {
                        // 复用完整平面，不能保留上一幅画面的任何像素。
                        current.rotate_left(3);
                    }
                    rgb_to_i420(&current, width, &mut planes.0, &mut planes.1, &mut planes.2);
                } else {
                    let old = current.clone();
                    // 只改一对行里的一个像素，覆盖整块、行尾以及最高字节。
                    let offset = match step {
                        1 => 0,
                        2 => 4 * width - 1,
                        _ => 5 * width,
                    };
                    if let Some(px) = current.get_mut(offset) {
                        *px ^= if step == 3 { 0xff00_0000 } else { 0xff72_e41a };
                    }
                    super::update_i420(&old, &current, width, &mut planes);
                }
                super::luma(&current, &mut expected.0);
                for ((rows, u), v) in current
                    .chunks_exact(2 * width)
                    .zip(expected.1.chunks_exact_mut(width / 2))
                    .zip(expected.2.chunks_exact_mut(width / 2))
                {
                    let (top, bottom) = rows.split_at(width);
                    super::chroma_line(top, bottom, u, v);
                }
                assert_eq!(planes, expected, "width={width} step={step}");
            }
        }
    }

    #[test]
    fn capture_reuses_only_equal_full_row_pairs() {
        let mut capture = (vec![], vec![], vec![]);
        let mut regular = capture.clone();
        for w in [2, 14, 16, 18, 64, 66, 1366] {
            let pair: Vec<u32> = (0..w * 2)
                .map(|i| {
                    u32::try_from(i)
                        .unwrap_or_default()
                        .wrapping_mul(0x9e37_79b9)
                })
                .collect();
            for changed in [0, w - 1, w, 2 * w - 1] {
                let mut other = pair.clone();
                if let Some(px) = other.get_mut(changed) {
                    *px ^= 0x0055_ffff;
                }
                let rows = [pair.repeat(2), other.repeat(3), pair.clone()].concat();
                super::capture_i420(&rows, w, &mut capture);
                rgb_to_i420(&rows, w, &mut regular.0, &mut regular.1, &mut regular.2);
                assert_eq!(capture, regular, "width={w}, changed={changed}");
            }
        }
    }

    #[test]
    fn incomplete_row_pairs_never_reuse_old_chroma() {
        let (mut y, mut u, mut v) = (vec![0; 12], vec![255; 3], vec![255; 3]);
        rgb_to_i420(&[0; 3], 1, &mut y, &mut u, &mut v);
        assert_eq!(y, [16, 16]);
        assert!(u.is_empty() && v.is_empty());
        for width in [0, 2, usize::MAX / 2 + 1] {
            y.push(1);
            u.push(2);
            v.push(3);
            rgb_to_i420(&[0; 3], width, &mut y, &mut u, &mut v);
            assert!(y.is_empty() && u.is_empty() && v.is_empty());
        }
    }
}

/// RGB 字节（每像素 3 字节）打包成 `0x00RRGGBB`，追加到 `out` 后面。
#[cfg(feature = "soft")]
pub fn pack_rgb(rgb: &[u8], out: &mut Vec<u32>) {
    out.extend(
        rgb.chunks_exact(3)
            .map(|p| p.iter().fold(0u32, |acc, c| acc << 8 | u32::from(*c))),
    );
}

#[cfg(all(test, feature = "soft"))]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use openh264::formats::{ArgbSliceU32, YUVBuffer, YUVSource};

    #[test]
    fn matches_openh264_byte_for_byte() {
        let (w, h) = (64usize, 34usize);
        let mut seed = 5u64;
        let pixels: Vec<u32> = (0..w * h)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                u32::try_from(seed >> 40).unwrap() & 0x00ff_ffff
            })
            .collect();
        let reference = YUVBuffer::from_rgb_source(ArgbSliceU32::new(&pixels, (w, h)));
        let (mut y, mut u, mut v) = (Vec::new(), Vec::new(), Vec::new());
        rgb_to_i420(&pixels, w, &mut y, &mut u, &mut v);
        assert_eq!(y.as_slice(), reference.y());
        assert_eq!(u.as_slice(), reference.u());
        assert_eq!(v.as_slice(), reference.v());
        // 极端颜色
        rgb_to_i420(&[0x00ff_ffff; 4], 2, &mut y, &mut u, &mut v);
        assert_eq!((y[0], u[0], v[0]), (235, 128, 128));
        rgb_to_i420(&[], 0, &mut y, &mut u, &mut v);
        assert!(y.is_empty());
        let mut out = vec![7];
        pack_rgb(&[1, 2, 3, 4, 5, 6], &mut out);
        assert_eq!(out, vec![7, 0x0001_0203, 0x0004_0506]);
    }
}

/// I420（Y、U、V 三个平面）转成 NV12（Y 平面加 U、V 交错的一个平面），硬件编码器要这种格式。
/// 复用输出缓冲区。色度平面长度不同时只写完整的 U、V 对。
pub fn i420_to_nv12(y: &[u8], u: &[u8], v: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let len = y.len() + 2 * u.len().min(v.len());
    out.reserve(len);
    out.extend_from_slice(y);
    out.resize(len, 0);
    let (_, chroma) = out.split_at_mut(y.len());
    for ((&cb, &cr), pair) in u.iter().zip(v).zip(chroma.as_chunks_mut::<2>().0) {
        *pair = [cb, cr];
    }
}

/// NV12（亮度后面接交错的色度，每行按宽度紧排）拆成 I420 的三个平面（软件编码器要这种）：只是搬字节，不算颜色。
pub fn nv12_to_i420(
    nv12: &[u8],
    width: usize,
    height: usize,
    y: &mut Vec<u8>,
    u: &mut Vec<u8>,
    v: &mut Vec<u8>,
) {
    let (luma, chroma) = nv12.split_at((width * height).min(nv12.len()));
    y.clear();
    y.extend_from_slice(luma);
    let pairs = chroma.as_chunks::<2>().0;
    u.resize(pairs.len(), 0);
    v.resize(pairs.len(), 0);
    for (&[cb, cr], (a, b)) in pairs.iter().zip(u.iter_mut().zip(v)) {
        *a = cb;
        *b = cr;
    }
}

/// NV12（硬件解码器的输出）转成 `0x00RRGGBB` 像素：和采集端读回检查用的是同一个函数（BT.601 有限范围）。
// Windows、Linux 的硬件解码用（macOS 的 VideoToolbox 直接出 RGB）
#[cfg_attr(not(any(windows, target_os = "linux")), allow(unused_imports))]
pub use peerdesk_core::frame::nv12_to_rgb;

#[cfg(test)]
mod nv12_tests {
    #[test]
    fn nv12_back_to_rgb_matches_the_source() {
        // 渐变色块：RGB → I420 → NV12 → RGB，误差在有限范围量化之内
        let (w, h) = (16usize, 8usize);
        let pixels: Vec<u32> = (0..w * h)
            .map(|i| {
                let (x, y) = (u32::try_from(i % w).unwrap(), u32::try_from(i / w).unwrap());
                ((x * 15) << 16) | ((y * 30) << 8) | (255 - x * 10)
            })
            .collect();
        let (mut yp, mut up, mut vp, mut nv12) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        super::rgb_to_i420(&pixels, w, &mut yp, &mut up, &mut vp);
        super::i420_to_nv12(&yp, &up, &vp, &mut nv12);
        // 模拟显卡对齐：每行补到 32 字节
        let pitch = 32;
        let pad = |plane: &[u8], rows: usize| -> Vec<u8> {
            plane
                .chunks(w)
                .take(rows)
                .flat_map(|r| r.iter().copied().chain(std::iter::repeat_n(0, pitch - w)))
                .collect()
        };
        let (luma, chroma) = nv12.split_at(w * h);
        let mut back = Vec::new();
        super::nv12_to_rgb(&pad(luma, h), &pad(chroma, h / 2), pitch, w, h, &mut back);
        assert_eq!(back.len(), w * h);
        for (a, b) in pixels.iter().zip(&back) {
            for shift in [0, 8, 16] {
                let (x, y) = ((a >> shift) & 0xff, (b >> shift) & 0xff);
                assert!(x.abs_diff(y) <= 40, "{a:06x} → {b:06x}");
            }
        }
        // 平面太短：缺的部分是黑色，不越界
        super::nv12_to_rgb(&[], &[], 4, 2, 2, &mut back);
        assert_eq!(back, [0, 0, 0, 0]);
    }

    #[test]
    fn chroma_reuse_drops_incomplete_pairs_and_old_values() {
        let mut out = vec![0; 32];
        super::i420_to_nv12(&[1, 2, 3, 4], &[21, 22, 23], &[31, 32], &mut out);
        assert_eq!(out, [1, 2, 3, 4, 21, 31, 22, 32]);
        out.push(99);
        let (mut y, mut u, mut v) = (vec![8; 9], vec![7; 10], vec![6; 5]);
        super::nv12_to_i420(&out, 2, 2, &mut y, &mut u, &mut v);
        assert_eq!(y, [1, 2, 3, 4]);
        assert_eq!(u, [21, 22]);
        assert_eq!(v, [31, 32]);
        super::nv12_to_i420(&[1, 2], 2, 2, &mut y, &mut u, &mut v);
        assert_eq!(y, [1, 2]);
        assert!(u.is_empty() && v.is_empty());
        super::i420_to_nv12(&y, &u, &[24], &mut out);
        assert_eq!(out, y);
    }

    #[test]
    fn interleaves_chroma() {
        let mut out = vec![9; 3];
        super::i420_to_nv12(&[1, 2, 3, 4], &[10], &[20], &mut out);
        assert_eq!(out, [1, 2, 3, 4, 10, 20]);
    }
}
