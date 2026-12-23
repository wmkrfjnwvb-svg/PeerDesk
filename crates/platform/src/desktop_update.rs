//! DXGI 桌面复制的增量计划。坐标相对源纹理，右、下端点不含在内。
//! 只在完整校验元数据之后才允许修改缓存。没有计划时整帧复制。

use peerdesk_core::screen::Screen;

pub(crate) const LIMIT: usize = 32;
pub(crate) type Bounds = [i32; 4];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Region {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Region {
    fn checked([x, y, end_x, end_y]: Bounds, width: u16, height: u16) -> Option<Self> {
        if x < 0
            || y < 0
            || end_x <= x
            || end_y <= y
            || end_x > i32::from(width)
            || end_y > i32::from(height)
        {
            return None;
        }
        Some(Self {
            x: u16::try_from(x).ok()?,
            y: u16::try_from(y).ok()?,
            w: u16::try_from(end_x - x).ok()?,
            h: u16::try_from(end_y - y).ok()?,
        })
    }

    fn area(self) -> u64 {
        u64::from(self.w) * u64::from(self.h)
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

#[derive(Debug)]
struct Move {
    src: (u16, u16),
    dst: Region,
}

#[derive(Debug)]
pub(crate) struct Update {
    size: (u16, u16),
    moves: Vec<Move>,
    dirty: Vec<Region>,
    pub moved_pixels: u64,
    pub dirty_pixels: u64,
}

impl Update {
    /// 不猜测非法坐标，不裁切。多个移动的源允许重叠，目标重叠则整屏回退。
    pub fn plan(
        size: (u16, u16),
        moves: impl ExactSizeIterator<Item = ((i32, i32), Bounds)>,
        dirty: impl ExactSizeIterator<Item = Bounds>,
    ) -> Option<Self> {
        let n = moves.len().checked_add(dirty.len())?;
        if !(1..=LIMIT).contains(&n) {
            return None;
        }
        let (w, h) = size;
        let total = u64::from(w) * u64::from(h);
        let mut update = Self {
            size,
            moves: Vec::with_capacity(moves.len()),
            dirty: Vec::with_capacity(dirty.len()),
            moved_pixels: 0,
            dirty_pixels: 0,
        };
        for bounds in dirty {
            let area = Region::checked(bounds, w, h)?;
            update.dirty_pixels += area.area();
            if update.dirty_pixels * 2 > total {
                return None;
            }
            update.dirty.push(area);
        }
        for ((x, y), bounds) in moves {
            let dst = Region::checked(bounds, w, h)?;
            let (x, y) = (u16::try_from(x).ok()?, u16::try_from(y).ok()?);
            if x > w - dst.w || y > h - dst.h || update.moves.iter().any(|m| m.dst.overlaps(dst)) {
                return None;
            }
            update.moved_pixels += dst.area();
            update.moves.push(Move { src: (x, y), dst });
        }
        Some(update)
    }

    /// 显卡上当前桌面已有移动后的正确内容。从独立的当前纹理按目标坐标
    /// 取，避免同一纹理重叠复制或借助临时纹理搬两遍。大面积直接整拷。
    pub fn gpu_partial(&self) -> bool {
        (self.dirty_pixels + self.moved_pixels) * 2
            <= u64::from(self.size.0) * u64::from(self.size.1)
    }

    pub fn copies(&self, cpu: bool) -> impl Iterator<Item = Region> + '_ {
        self.moves
            .iter()
            .filter(move |_| !cpu)
            .map(|m| m.dst)
            .chain(self.dirty.iter().copied())
    }

    /// CPU 回读只依赖脏区的 BGRA 字节。先从同一个不可变前帧复用移动区域，
    /// 再覆盖被重绘的部分。上一帧和可回收缓冲不是同一幅图。
    pub fn rebuild(
        &self,
        old: &Screen,
        spare: Option<Screen>,
        bgra: &[u8],
        pitch: usize,
    ) -> Option<Screen> {
        let (w, h) = self.size;
        if (old.width(), old.height()) != self.size {
            return None;
        }
        let mut dst = spare
            .filter(|s| (s.width(), s.height()) == self.size)
            .unwrap_or_else(|| Screen::new(w, h, 0));
        // 常见的单次垂直滚动按行直接生成结果，避免先复制整帧再覆盖滚动区域。
        if let [m] = self.moves.as_slice() {
            let r = m.dst;
            let end = r.x + r.w;
            for y in 0..h {
                if y >= r.y && y < r.y + r.h {
                    dst.row_mut(0, y, r.x).copy_from_slice(old.row(0, y, r.x));
                    dst.row_mut(r.x, y, r.w).copy_from_slice(old.row(
                        m.src.0,
                        m.src.1 + (y - r.y),
                        r.w,
                    ));
                    dst.row_mut(end, y, w - end)
                        .copy_from_slice(old.row(end, y, w - end));
                } else {
                    dst.row_mut(0, y, w).copy_from_slice(old.row(0, y, w));
                }
            }
        } else {
            for y in 0..h {
                dst.row_mut(0, y, w).copy_from_slice(old.row(0, y, w));
            }
            for m in &self.moves {
                let r = m.dst;
                for j in 0..r.h {
                    dst.row_mut(r.x, r.y + j, r.w).copy_from_slice(old.row(
                        m.src.0,
                        m.src.1 + j,
                        r.w,
                    ));
                }
            }
        }
        for r in &self.dirty {
            if pitch < usize::from(w) * 4 {
                return None;
            }
            for y in r.y..r.y + r.h {
                let offset = pitch
                    .checked_mul(usize::from(y))?
                    .checked_add(usize::from(r.x) * 4)?;
                let row = bgra.get(offset..offset.checked_add(usize::from(r.w) * 4)?)?;
                for (out, &[b, g, red, _]) in dst
                    .row_mut(r.x, y, r.w)
                    .iter_mut()
                    .zip(row.as_chunks::<4>().0)
                {
                    *out = crate::pixel::bgra_to_rgb(b, g, red);
                }
            }
        }
        Some(dst)
    }
}
