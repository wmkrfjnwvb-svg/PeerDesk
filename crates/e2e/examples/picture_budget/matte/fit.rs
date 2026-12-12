//! 固定二倍双线性放大器的对照。用可见点反推半尺寸亮度，
//! 并从同一残差给出任意半尺寸 RGB 图的亮度误差下界，推导见 02-matte.md。
use super::{reduced, Layer, Result, Screen};

fn luma(p: u32) -> i64 {
    299 * i64::from((p >> 16) & 255) + 587 * i64::from((p >> 8) & 255) + 114 * i64::from(p & 255)
}

// 像素中心与 Screen::upscale 对齐。两个横向和两个纵向权重的乘积总和为 16。
fn axis(i: usize, n: usize) -> [(usize, i64); 2] {
    let p = (2 * i).saturating_sub(1);
    let frac = i64::from(p.to_le_bytes()[0] & 3);
    [(p / 4, 4 - frac), ((p / 4 + 1).min(n - 1), frac)]
}

fn fit(src: &Screen, layer: &Layer) -> Result<(Screen, i64)> {
    let half = reduced(src, layer, 2)?;
    let (w, h) = (usize::from(half.width()), usize::from(half.height()));
    if layer.size != (2 * w, 2 * h) || src.pixels().len() != layer.indices.len() {
        return Err("反向拟合仅适用宽高均为四的倍数的图像".into());
    }
    let mut z: Vec<i64> = half.pixels().iter().copied().map(luma).collect();
    let mut correction = vec![0_i64; z.len()];
    let mut weight = vec![0_i64; z.len()];
    let mut best = 0i64;
    // 固定轮数仅用于离线诊断。下界对任意残差成立，不依赖迭代收敛。
    for round in 0..32 {
        correction.fill(0);
        let mut bound = 0;
        for (row, (pixels, mask)) in src
            .pixels()
            .chunks_exact(2 * w)
            .zip(layer.indices.chunks_exact(2 * w))
            .enumerate()
        {
            let vertical = axis(row, h);
            for (x, (&pixel, &code)) in pixels.iter().zip(mask).enumerate() {
                if code != 0 {
                    continue;
                }
                let horizontal = axis(x, w);
                let mut weighted = 0;
                for (v, b) in vertical {
                    for (u, a) in horizontal {
                        weighted += a * b * z.get(v * w + u).ok_or("亮度位置越界")?;
                    }
                }
                let target = luma(pixel);
                let r = target - (weighted + 8) / 16;
                bound += r * (2 * target - r) - 1000 * r.abs();
                for (v, b) in vertical {
                    for (u, a) in horizontal {
                        let i = v * w + u;
                        *correction.get_mut(i).ok_or("残差位置越界")? += a * b * r;
                        if round == 0 {
                            *weight.get_mut(i).ok_or("权重位置越界")? += a * b;
                        }
                    }
                }
            }
        }
        for ((value, &c), &n) in z.iter_mut().zip(&correction).zip(&weight) {
            bound -= (2 * 255_000 / 16) * c.max(0);
            *value = (*value + c / n.max(1)).clamp(0, 255_000);
        }
        best = best.max(bound);
    }
    let mut pixels = Vec::with_capacity(z.len());
    for (&pixel, y) in half.pixels().iter().zip(z) {
        let adjust = (y - luma(pixel) + 500).div_euclid(1000);
        let mut out = 0;
        for shift in [16, 8, 0] {
            let v = (i64::from((pixel >> shift) & 255) + adjust).clamp(0, 255);
            out = (out << 8) | u32::try_from(v)?;
        }
        pixels.push(out);
    }
    Ok((
        Screen::from_pixels(half.width(), half.height(), pixels)?,
        best,
    ))
}

pub(super) fn solve(src: &Screen, layer: &Layer) -> Result<(Screen, f64)> {
    let (image, best) = fit(src, layer)?;
    let upper = if best > 0 {
        10. * (255_000_f64.powi(2) * src.pixels().len() as f64 / best as f64).log10()
    } else {
        f64::INFINITY
    };
    Ok((image, upper))
}

// 只约束有高对比边缘的位置。遮罩内边缘精确恢复，仍计入分母。
pub(super) fn edge_floor(src: &Screen, layer: &Layer, edges: &[usize]) -> Result<f64> {
    if edges.is_empty() {
        return Err("边缘样本为空".into());
    }
    let mut sparse = Layer {
        size: layer.size,
        colors: layer.colors.clone(),
        indices: vec![1; layer.indices.len()],
    };
    for &i in edges {
        *sparse.indices.get_mut(i).ok_or("边缘位置越界")? =
            *layer.indices.get(i).ok_or("遮罩位置越界")?;
    }
    let (_, best) = fit(src, &sparse)?;
    Ok(best as f64 / (1_000_000. * edges.len() as f64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_e2e::luma_psnr;

    #[test]
    fn bound_allows_an_exact_bilinear_image_but_excludes_a_checkerboard() -> Result<()> {
        let low = Screen::from_pixels(2, 2, vec![0, 0xffffff, 0xff8300, 0x00ffff])?;
        let ramp = low.upscale(4, 4)?;
        let (_, layer) = Layer::extract(&ramp, 0, &[])?;
        assert!(solve(&ramp, &layer)?.1.is_infinite());
        let check = Screen::from_pixels(
            4,
            4,
            (0..16)
                .map(|i| if (i + i / 4) % 2 == 0 { 0 } else { 0xffffff })
                .collect(),
        )?;
        let (fit, upper) = solve(&check, &layer)?;
        assert!(upper < 10.0 && luma_psnr(&fit.upscale(4, 4)?, &check) <= upper);
        let all: Vec<_> = (0..16).collect();
        let mse = 255.0_f64.powi(2) / 10.0_f64.powf(upper / 10.);
        assert!((edge_floor(&check, &layer, &all)? - mse).abs() < 1e-8);
        assert_eq!(edge_floor(&check, &layer, &[0])?, 0.);
        Ok(())
    }
}
