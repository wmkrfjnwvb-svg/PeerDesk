//! x86-64 AVX2 颜色转换。所有乘加只按字节解释通道，忽略最高字节。
//! 内部只处理上下各 16 个像素的整块，其余列使用通用路径。
use std::arch::x86_64::*;

#[inline]
#[allow(unsafe_code)]
fn lanes(words: [u32; 16]) -> [__m256i; 2] {
    // SAFETY: 两边都是无填充的 512 位值，所有位型都有效，按值转换不要求输入对齐。
    unsafe { std::mem::transmute(words) }
}

#[inline]
#[allow(unsafe_code)]
fn rows(x: __m256i) -> ([u8; 16], [u8; 16]) {
    // SAFETY: 向量和两个字节数组同为 256 位，所有位型均有效。
    let [a, b]: [[u8; 16]; 2] = unsafe { std::mem::transmute(x) };
    (a, b)
}

#[inline]
#[allow(unsafe_code)]
fn channels(x: __m128i) -> ([u8; 8], [u8; 8]) {
    // SAFETY: 同样按值转换 128 位向量。
    let [u, v]: [[u8; 8]; 2] = unsafe { std::mem::transmute(x) };
    (u, v)
}

/// 不满足指令集或尺寸要求时，输出保持原状，由调用方执行通用实现。
#[allow(unsafe_code)]
pub(super) fn convert<const REUSE_ROWS: bool>(
    previous: Option<&[u32]>,
    pixels: &[u32],
    width: usize,
    y: &mut [u8],
    u: &mut [u8],
    v: &mut [u8],
) -> bool {
    if width < 16 || !std::is_x86_feature_detected!("avx2") {
        return false;
    }
    // SAFETY: 仅在检测到 AVX2 的 x86-64 处理器上进入。各平面均按完整行分块。
    unsafe { blocks::<REUSE_ROWS>(previous, pixels, width, y, u, v) }
    true
}

#[target_feature(enable = "avx2")]
fn blocks<const REUSE_ROWS: bool>(
    previous: Option<&[u32]>,
    pixels: &[u32],
    width: usize,
    y: &mut [u8],
    u: &mut [u8],
    v: &mut [u8],
) {
    let pair = width.saturating_mul(2);
    let mut old = previous.unwrap_or_default().chunks_exact(pair);
    let weights = |b: i8, g: i8, r: i8| {
        i32::from_le_bytes([b.cast_unsigned(), g.cast_unsigned(), r.cast_unsigned(), 0])
    };
    let luma = _mm256_set1_epi32(i32::from_le_bytes([25, 129, 66, 0]));
    let cb = _mm256_set1_epi32(weights(56, -37, -19));
    let cr = _mm256_set1_epi32(weights(-9, -47, 56));
    let sign = _mm256_set1_epi8(i8::MIN);
    let offset = _mm256_set1_epi16(126);
    let center = _mm256_set1_epi16(128);
    let ones = _mm256_set1_epi16(1);
    // 水平加法和压缩各自在两个 128 位半区工作。按 32 位组交替取回，
    // 使上下行（或 U、V）各自连续，并保持每一行从左到右的像素顺序。
    let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
    let order_lanes = |x| _mm256_permutevar8x32_epi32(x, order);
    // 色度依赖一整对行。仅当这两行逐像素相同才可复用已写出的三块，
    // 包括非整向量的行尾。各个 chunks_exact_mut 的目标互不重叠。
    type Converted<'a> = (&'a [u32], &'a [u8], &'a [u8], &'a [u8]);
    let mut saved: Option<Converted<'_>> = None;
    for ((row, ys), (us, vs)) in pixels.chunks_exact(pair).zip(y.chunks_exact_mut(pair)).zip(
        u.chunks_exact_mut(width / 2)
            .zip(v.chunks_exact_mut(width / 2)),
    ) {
        if old.next() == Some(row) {
            continue;
        }
        if let Some((_, luma, cb, cr)) = saved.filter(|(prior, ..)| *prior == row) {
            ys.copy_from_slice(luma);
            us.copy_from_slice(cb);
            vs.copy_from_slice(cr);
            continue;
        }
        let (top, bottom) = row.split_at(width);
        let (yt, yb) = ys.split_at_mut(width);
        let (t, tr) = top.as_chunks::<16>();
        let (b, br) = bottom.as_chunks::<16>();
        let (y0, y0r) = yt.as_chunks_mut::<16>();
        let (y1, y1r) = yb.as_chunks_mut::<16>();
        let (uu, ur) = us.as_chunks_mut::<8>();
        let (vv, vr) = vs.as_chunks_mut::<8>();
        for (((((a, b), y0), y1), dst_u), dst_v) in t.iter().zip(b).zip(y0).zip(y1).zip(uu).zip(vv)
        {
            let [p, q] = lanes(*a);
            let [r, s] = lanes(*b);
            // 每个通道减 128，带符号点积范围 -28160..27940。偏置补回 110 加原有 16。
            let brightness = |lo, hi| {
                let value = _mm256_hadd_epi16(
                    _mm256_maddubs_epi16(luma, _mm256_xor_si256(lo, sign)),
                    _mm256_maddubs_epi16(luma, _mm256_xor_si256(hi, sign)),
                );
                _mm256_add_epi16(_mm256_srai_epi16::<8>(value), offset)
            };
            (*y0, *y1) = rows(order_lanes(_mm256_packus_epi16(
                brightness(p, q),
                brightness(r, s),
            )));
            // 色度系数同时除 2。两行同列点积绝对值 ≤ 28560，横向两列相加扩成 32 位。
            let chroma = |coefficients| {
                let left = _mm256_add_epi16(
                    _mm256_maddubs_epi16(p, coefficients),
                    _mm256_maddubs_epi16(r, coefficients),
                );
                let right = _mm256_add_epi16(
                    _mm256_maddubs_epi16(q, coefficients),
                    _mm256_maddubs_epi16(s, coefficients),
                );
                _mm256_srai_epi32::<9>(_mm256_madd_epi16(_mm256_hadd_epi16(left, right), ones))
            };
            let value = _mm256_add_epi16(_mm256_packs_epi32(chroma(cb), chroma(cr)), center);
            let ordered = order_lanes(value);
            (*dst_u, *dst_v) = channels(_mm_packus_epi16(
                _mm256_castsi256_si128(ordered),
                _mm256_extracti128_si256::<1>(ordered),
            ));
        }

        super::luma(tr, y0r);
        super::luma(br, y1r);
        super::chroma_line(tr, br, ur, vr);
        if REUSE_ROWS {
            saved = Some((row, ys, us, vs));
        }
    }
}
