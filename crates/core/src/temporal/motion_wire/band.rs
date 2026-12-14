//! 只传可以无损表示的矩形与横带。坐标共同的低位零用一次移位数表示。
//! 移动、遮挡和横带共用一个单位，任一坐标都不向外取整。
use super::{Band, Exclusion, Fields, Motion, Visible, LIMIT};

impl Fields {
    fn put_interval(&mut self, start: u16, end: u16, lo: u16, hi: u16, unit: u16) -> Option<()> {
        self.push(start.checked_sub(lo)? / unit, hi.checked_sub(lo)? / unit)?;
        self.push(
            (end.checked_sub(start)? / unit).checked_sub(1)?,
            hi.checked_sub(start)? / unit,
        )
    }

    fn interval(&mut self, lo: u16, hi: u16, unit: u16) -> Option<(u16, u16)> {
        let start = lo + self.take(hi.checked_sub(lo)? / unit)? * unit;
        let end = start + (self.take((hi - start) / unit)? + 1) * unit;
        Some((start, end))
    }
}

impl Band {
    pub(super) fn encode(self, visible: Visible, (w, h): (u16, u16)) -> Option<u128> {
        let r = visible.exclude?;
        if self.top < r.top
            || self.bottom > r.bottom
            || (self.top != r.top && self.bottom != r.bottom)
        {
            return None;
        }
        let m = visible.motion;
        let distance = u16::try_from(m.dx.unsigned_abs().max(m.dy.unsigned_abs())).ok()?;
        let common = m.x
            | m.y
            | m.width
            | m.height
            | distance
            | r.left
            | r.right
            | r.top
            | r.bottom
            | self.top
            | self.bottom;
        let bits = u16::try_from(common.trailing_zeros()).ok()?;
        let unit = 1_u16.checked_shl(u32::from(bits))?;
        let mut f = Fields { value: 0, unit: 1 };
        f.push(bits, 16)?;
        f.put_interval(m.x, m.x.checked_add(m.width)?, 0, w, unit)?;
        f.put_interval(m.y, m.y.checked_add(m.height)?, 0, h, unit)?;
        f.push(
            (distance / unit).checked_sub(1)?,
            (m.extent() / unit).checked_sub(1)?,
        )?;
        let span = m.overlap()?;
        f.put_interval(r.left, r.right, span.left, span.right, unit)?;
        f.put_interval(r.top, r.bottom, span.top, span.bottom, unit)?;
        f.push(u16::from(self.top != r.top), 2)?;
        f.push(
            (self.bottom.checked_sub(self.top)? / unit).checked_sub(1)?,
            r.bottom.checked_sub(r.top)? / unit,
        )?;
        (f.value < LIMIT).then_some(f.value)
    }

    pub(super) fn decode(shape: (u16, u16), axis: u8, word: u128) -> Option<(Visible, Self)> {
        let (w, h) = shape;
        let mut f = Fields {
            value: word,
            unit: 1,
        };
        let unit = 1_u16.checked_shl(u32::from(f.take(16)?))?;
        let (x, end_x) = f.interval(0, w, unit)?;
        let (y, end_y) = f.interval(0, h, unit)?;
        let width = end_x - x;
        let height = end_y - y;
        let size = if axis < 2 { width } else { height };
        let amount = i32::from((f.take((size / unit).checked_sub(1)?)? + 1) * unit);
        let shift = if axis & 1 == 0 { amount } else { -amount };
        let (dx, dy) = if axis < 2 { (shift, 0) } else { (0, shift) };
        let motion = Motion {
            x,
            y,
            width,
            height,
            dx,
            dy,
        };
        let span = motion.overlap()?;
        let (left, right) = f.interval(span.left, span.right, unit)?;
        let (top, bottom) = f.interval(span.top, span.bottom, unit)?;
        let exclude = Some(Exclusion {
            left,
            right,
            top,
            bottom,
        });
        let suffix = f.take(2)? != 0;
        let count = (f.take((bottom - top) / unit)? + 1) * unit;
        let start = if suffix { bottom - count } else { top };
        let band = Self {
            top: start,
            bottom: start + count,
        };
        let visible = Visible { motion, exclude };
        // 未消费的高位、非规范的坐标单位和反向全幅横带均拒绝。
        (f.value == 0 && band.encode(visible, shape) == Some(word)).then_some((visible, band))
    }
}
