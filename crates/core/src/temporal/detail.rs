//! 在有效区域内分开处理局部均值与细节。均值沿用步长权重。
//! 假设交流量化误差独立、方差正比于步长平方，故细节使用两倍 QP 差。
//! 每个 4×4 块在区域边界截断，不从已变化的部分取样。
use crate::screen::Screen;
use std::ops::Range;

fn component(pixel: u32, shift: u32) -> i32 {
    i32::try_from((pixel >> shift) & 255).unwrap_or_default()
}

struct Weights {
    mean: i32,
    detail: i32,
}

impl Weights {
    fn block(&self, old: &Screen, out: &mut Screen, left: u16, width: u16, rows: Range<u16>) {
        let count = i32::from(width) * i32::from(rows.end - rows.start);
        let correction = [0, 8, 16].map(|shift| {
            let mut sum = 0;
            for line in rows.clone() {
                let before = old.row(left, line, width);
                for (a, b) in before.iter().zip(out.row(left, line, width)) {
                    sum += component(*b, shift) - component(*a, shift);
                }
            }
            // 每个通道最多 16 样本，偏移量最多 255 × 16 × 1024，保留定点精度。
            (self.mean - self.detail) * sum / count
        });
        for line in rows {
            let before = old.row(left, line, width);
            for (a, b) in before.iter().zip(out.row_mut(left, line, width)) {
                let mut rgb = 0;
                for (shift, offset) in [0, 8, 16].into_iter().zip(correction) {
                    let prior = component(*a, shift);
                    let delta = component(*b, shift) - prior;
                    let v = prior + ((delta * self.detail + offset + 512) >> 10);
                    rgb |= u32::try_from(v.clamp(0, 255)).unwrap_or_default() << shift;
                }
                *b = rgb;
            }
        }
    }
}

pub(super) fn blend(
    old: &Screen,
    out: &mut Screen,
    columns: Range<u16>,
    rows: Range<u16>,
    difference: u8,
) {
    let weights = Weights {
        mean: i32::try_from(super::weight_for(difference)).unwrap_or_default(),
        detail: i32::try_from(super::weight_for(difference.saturating_mul(2))).unwrap_or_default(),
    };
    for top in rows.clone().step_by(4) {
        let end = rows.end.min(top.saturating_add(4));
        for x in columns.clone().step_by(4) {
            weights.block(old, out, x, (columns.end - x).min(4), top..end);
        }
    }
}
