//! 对相邻两次采集做精确比较。4×4 网格每轴有十个非空连续区间，
//! 两轴的笛卡尔积可用七位表示。扩大变化区只会放弃细节，不会回用变化的像素。
use crate::screen::Screen;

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

/// 发生过变化的区域永远只从当前解码取像素。连续变化的掩码取并集。
pub(super) fn copy_changed(mask: u16, decoded: &Screen, output: &mut Screen) {
    let (w, h) = (decoded.width(), decoded.height());
    for y in 0..4 {
        for x in 0..4 {
            if mask & (1 << (4 * y + x)) == 0 {
                continue;
            }
            let start = edge(w, x);
            let len = edge(w, x + 1) - start;
            for line in edge(h, y)..edge(h, y + 1) {
                output
                    .row_mut(start, line, len)
                    .copy_from_slice(decoded.row(start, line, len));
            }
        }
    }
}
