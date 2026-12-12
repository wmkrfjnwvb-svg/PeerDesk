//! 离线分区。用本条链刚回解的像素填充暂不分配细节的区域，试测是否能省出低 QP 的成本。
use super::{
    feedback::{adjust, Strategy},
    Result, Screen,
};
use peerdesk_core::frame::Nv12;

// 静止、双色文字和图标通常集中在亮度两端。仅以输入块自身范围判定。
fn two_tone(block: &[u8]) -> bool {
    let (low, high) = block
        .iter()
        .fold((255_u8, 0_u8), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    high.saturating_sub(low) >= 64
        && block
            .iter()
            .filter(|&&x| x - low <= 16 || high - x <= 16)
            .count()
            * 8
            >= block.len() * 7
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Region {
    Split,
    Tones,
    Hybrid,
    Neutral,
}

impl Region {
    fn chroma(self, source: u8, last: u8, take: bool, color: u8, phase: usize) -> u8 {
        // 只在两个源色度分量精确中性时尝试。第一步向残差方向改 1 级，第二步恢复原稿。
        if matches!(self, Self::Neutral) && color == 0 {
            return if phase == 0 {
                source
            } else {
                source.saturating_add_signed(match last.cmp(&source) {
                    std::cmp::Ordering::Less => 1,
                    std::cmp::Ordering::Greater => -1,
                    std::cmp::Ordering::Equal => 0,
                })
            };
        }
        if take && !(matches!(self, Self::Tones) && (5..64).contains(&color)) {
            source
        } else {
            last
        }
    }
}

pub(super) fn select(
    y: &mut [u8],
    u: &mut [u8],
    v: &mut [u8],
    previous: &Nv12,
    phase: usize,
    region: Region,
) -> Result<usize> {
    let w = usize::from(previous.width());
    let h = usize::from(previous.height());
    let original = y.to_vec();
    adjust(y, u, v, previous, Strategy::One)?;
    let (last, uv) = previous.planes();
    let mut changed = 0;
    let mut block = Vec::with_capacity(256);
    for row in (0..h).step_by(16) {
        for col in (0..w).step_by(16) {
            let take = (row / 16 + col / 16) % 2 == phase;
            let width = 16.min(w - col);
            let height = 16.min(h - row);
            let range = |r: usize| r * w + col..r * w + col + width;
            let mut edge = false;
            block.clear();
            for r in row..row + height {
                let pixels = original.get(range(r)).ok_or("缺少原稿")?;
                block.extend_from_slice(pixels);
                edge |= Some(pixels) != y.get(range(r));
            }
            if take && edge && (matches!(region, Region::Split) || two_tone(&block)) {
                changed += 1;
            } else {
                for r in row..row + height {
                    y.get_mut(range(r))
                        .ok_or("缺少输入")?
                        .copy_from_slice(last.get(range(r)).ok_or("缺少回解")?);
                }
            }
            for r in row / 2..(row + height) / 2 {
                for c in col / 2..(col + width) / 2 {
                    let i = r * (w / 2) + c;
                    let a = u.get_mut(i).ok_or("缺少输入 U")?;
                    let b = v.get_mut(i).ok_or("缺少输入 V")?;
                    let color = a.abs_diff(128).max(b.abs_diff(128));
                    *a = region.chroma(*a, *uv.get(2 * i).ok_or("缺少回解 U")?, take, color, phase);
                    *b = region.chroma(
                        *b,
                        *uv.get(2 * i + 1).ok_or("缺少回解 V")?,
                        take,
                        color,
                        phase,
                    );
                }
            }
        }
    }
    Ok(changed)
}

pub(super) fn clipped_rgb(src: &Screen, shown: &Screen) -> Result<f64> {
    let mut sum = 0u64;
    let mut n = 0u32;
    for (a, b) in src.pixels().iter().zip(shown.pixels()) {
        let [_, r, g, b1] = a.to_be_bytes();
        if r.min(g).min(b1) <= 4 || r.max(g).max(b1) >= 251 {
            let [_, x, y, z] = b.to_be_bytes();
            for d in [r.abs_diff(x), g.abs_diff(y), b1.abs_diff(z)] {
                sum += u64::from(d).pow(2);
            }
            n += 3;
        }
    }
    if n == 0 {
        return Err("没有接近饱和的颜色".into());
    }
    Ok(sum as f64 / f64::from(n))
}

pub(super) fn scroll(src: &Screen, reverse: bool) -> Result<Screen> {
    let mut pixels = src.pixels().to_vec();
    let n = 8 * usize::from(src.width());
    if reverse {
        pixels.rotate_right(n);
    } else {
        pixels.rotate_left(n);
    }
    Ok(Screen::from_pixels(src.width(), src.height(), pixels)?)
}

#[test]
fn selection_uses_only_its_half_and_treats_chroma_separately() -> Result<()> {
    let mut y = vec![32; 32 * 16];
    for row in y.chunks_exact_mut(16) {
        row.split_at_mut(8).1.fill(194);
    }
    let mut u = vec![128; 128];
    *u.get_mut(1).ok_or("缺少彩色点")? = 96;
    *u.get_mut(2).ok_or("缺少彩色点")? = 204;
    let mut v = vec![128; 128];
    let last = Nv12::new(32, 16, vec![90; 32 * 24])?;
    assert_eq!(select(&mut y, &mut u, &mut v, &last, 0, Region::Tones)?, 1);
    assert_eq!(y.get(8), Some(&195));
    assert_eq!(y.get(24), Some(&90));
    assert_eq!(u.get(..3), Some([128, 90, 204].as_slice()));
    assert_eq!(v.get(8), Some(&90));
    assert!(!two_tone(&[16, 48, 64, 96, 128, 160, 192, 220]));
    Ok(())
}

#[test]
fn neutral_feedback_is_bounded_and_returns_to_source() {
    for previous in [0, 127, 128, 129, 255] {
        let pulse = Region::Neutral.chroma(128, previous, false, 0, 1);
        assert!(pulse.abs_diff(128) <= 1);
        assert_eq!(pulse.cmp(&128), 128u8.cmp(&previous));
        assert_eq!(Region::Neutral.chroma(128, previous, false, 0, 0), 128);
        assert_eq!(Region::Neutral.chroma(128, previous, false, 1, 1), previous);
        assert_eq!(Region::Neutral.chroma(128, previous, true, 1, 1), 128);
    }
}
