//! 对相邻两次采集做精确比较。4×4 网格每轴有十个非空连续区间，
//! 两轴的笛卡尔积可用七位表示。扩大变化区只会放弃细节，不会回用变化的像素。
use crate::screen::Screen;
use std::sync::Arc;

// 先按长度，再按起点。取能覆盖所有变化块的最短区间。
const INTERVALS: [u8; 10] = [1, 2, 4, 8, 3, 6, 12, 7, 14, 15];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Damage(u8);

fn edge(size: u16, index: u16) -> u16 {
    u16::try_from(u32::from(size) * u32::from(index) / 4).unwrap_or(size)
}

fn covering(bits: u8) -> Option<u8> {
    let index = INTERVALS.iter().position(|m| m & bits == bits)?;
    u8::try_from(index).ok()
}

impl Damage {
    pub(super) fn measure(old: &Screen, new: &Screen) -> Option<Self> {
        let (w, h) = (new.width(), new.height());
        if (w, h) != (old.width(), old.height()) || w < 4 || h < 4 {
            return None;
        }
        let (mut cols, mut rows) = (0, 0);
        for y in 0..4 {
            for x in 0..4 {
                let start = edge(w, x);
                let len = edge(w, x + 1) - start;
                if (edge(h, y)..edge(h, y + 1))
                    .any(|line| old.row(start, line, len) != new.row(start, line, len))
                {
                    cols |= 1 << x;
                    rows |= 1 << y;
                }
            }
        }
        if cols == 0 {
            return None;
        }
        Self::parse(covering(rows)? * 10 + covering(cols)?)
    }

    pub(super) fn parse(code: u8) -> Option<Self> {
        // 99 代表整屏，无可保留的区域。其余未定义输入也不接收。
        (code < 99).then_some(Self(code))
    }

    pub(super) const fn code(self) -> u8 {
        self.0
    }

    pub(super) fn mask(self) -> u16 {
        let cols = INTERVALS
            .get(usize::from(self.0 % 10))
            .copied()
            .unwrap_or(15);
        let rows = INTERVALS
            .get(usize::from(self.0 / 10))
            .copied()
            .unwrap_or(15);
        let mut mask = 0;
        for y in 0..4 {
            if rows & (1 << y) != 0 {
                mask |= u16::from(cols) << (4 * y);
            }
        }
        mask
    }
}

/// 仅更新没有沿用旧证明的块。写回的是未融合的像素，和本次呈现分开保存。
pub(super) fn compose(
    anchor: &mut Arc<Screen>,
    decoded: &Screen,
    deltas: [Option<u8>; 16],
) -> Screen {
    let (w, h) = (decoded.width(), decoded.height());
    let mut output = decoded.clone();
    for (block, delta) in (0u16..).zip(deltas) {
        let (x, y) = (block % 4, block / 4);
        let start = edge(w, x);
        let len = edge(w, x + 1) - start;
        let lines = edge(h, y)..edge(h, y + 1);
        if let Some(diff) = delta {
            let weight = super::weight_for(diff);
            for line in lines {
                let new = output.row_mut(start, line, len);
                for (target, old) in new.iter_mut().zip(anchor.row(start, line, len)) {
                    *target = super::mix_rgb(*old, *target, weight);
                }
            }
        } else {
            let stored = Arc::make_mut(anchor);
            for line in lines {
                stored
                    .row_mut(start, line, len)
                    .copy_from_slice(decoded.row(start, line, len));
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protect_verified_contrast_when_a_coarse_reconstruction_loses_the_edge() {
        // 一个四像素宽的块，亮暗笔画等量。受损重建保留均值，完全失去对比。
        let mut fine = Screen::new(16, 16, 0x404040);
        for y in 0..16 {
            for x in (1..16).step_by(2) {
                fine.row_mut(x, y, 1).fill(0xc0c0c0);
            }
        }
        let mut anchor = Arc::new(fine);
        let decoded = Screen::new(16, 16, 0x808080);
        let mut deltas = [Some(18); 16];
        deltas[0] = None;
        let shown = compose(&mut anchor, &decoded, deltas);
        assert_eq!(shown.row(0, 0, 4), decoded.row(0, 0, 4));
        // QP 差 18，步长八倍。交流误差按方差比 64:1，64 级偏差最多损失一级。
        assert_eq!(shown.row(4, 0, 2), &[0x414141, 0xbfbfbf]);
        assert_eq!(anchor.row(4, 0, 2), &[0x404040, 0xc0c0c0]);
    }

    #[test]
    fn constant_offset_keeps_legacy_rounding_even_at_incomplete_edges() {
        let mut old = Arc::new(Screen::new(19, 23, 0xa05010));
        let new = Screen::new(19, 23, 0x23ff60);
        let expected = super::super::blend(&old, &new, 17);
        let actual = compose(&mut old, &new, [Some(17); 16]);
        assert_eq!(actual, expected);
    }
}
