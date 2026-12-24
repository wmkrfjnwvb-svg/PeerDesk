//! 只读对照。仅根据前后两次 RGB 采集判断一个矩形能否沿单轴平移。
use crate::screen::Screen;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Motion {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub dx: i32,
    pub dy: i32,
}

impl Motion {
    #[must_use]
    pub fn detect(old: &Screen, new: &Screen) -> Option<Self> {
        Self::changes(old, new)?.translation(old, new, &[Axis::Rows, Axis::Columns])
    }

    fn translation(self, old: &Screen, new: &Screen, axes: &[Axis]) -> Option<Self> {
        let area = self;
        let mut best = None;
        let mut most = 0;
        for &axis in axes {
            let (length, across) = match axis {
                Axis::Columns => (area.width, area.height),
                Axis::Rows => (area.height, area.width),
            };
            for (prefix, suffix, sign) in [(new, old, -1), (old, new, 1)] {
                let overlap = longest_overlap(length, |offset, line, border| {
                    let from = if border { prefix } else { suffix };
                    area.equal(axis, (prefix, offset), (from, line))
                });
                let verified = u32::from(overlap) * u32::from(across);
                if verified > most {
                    most = verified;
                    let distance = sign * i32::from(length - overlap);
                    best = Some(match axis {
                        Axis::Columns => Self {
                            dx: distance,
                            ..area
                        },
                        Axis::Rows => Self {
                            dy: distance,
                            ..area
                        },
                    });
                }
            }
        }
        best
    }

    fn changes(old: &Screen, new: &Screen) -> Option<Self> {
        let (w, h) = (old.width(), old.height());
        if (w, h) != (new.width(), new.height()) {
            return None;
        }
        let (mut x, mut y, mut right, mut bottom) = (w, h, 0, 0);
        for line in 0..h {
            let a = old.row(0, line, w);
            let b = new.row(0, line, w);
            if a == b {
                continue;
            }
            extend_bounds(a, b, &mut x, &mut right)?;
            y = y.min(line);
            bottom = line + 1;
        }
        (bottom > y).then(|| Self {
            x,
            y,
            width: right - x,
            height: bottom - y,
            dx: 0,
            dy: 0,
        })
    }

    fn equal(&self, axis: Axis, (a, i): (&Screen, u16), (b, j): (&Screen, u16)) -> bool {
        match axis {
            Axis::Rows => {
                a.row(self.x, self.y + i, self.width) == b.row(self.x, self.y + j, self.width)
            }
            Axis::Columns => (self.y..self.y + self.height)
                .all(|line| a.row(self.x + i, line, 1) == b.row(self.x + j, line, 1)),
        }
    }
}

#[derive(Clone, Copy)]
enum Axis {
    Columns,
    Rows,
}

// KMP 的模式和文本分别是两幅图的行列序列。先求模式的前后缀表，再求严格短于整段
// 的最长重合部分。直接比较整行或整列，不把采样相似度、哈希相等当成像素相同。
fn longest_overlap(length: u16, equal: impl Fn(u16, u16, bool) -> bool) -> u16 {
    let mut links = Vec::with_capacity(usize::from(length));
    links.push(0);
    let advance = |links: &[u16], mut matched: u16, i, border| loop {
        if equal(matched, i, border) {
            return matched + 1;
        }
        if matched == 0 {
            return 0;
        }
        matched = links
            .get(usize::from(matched - 1))
            .copied()
            .unwrap_or_default();
    };
    let mut matched = 0;
    for i in 1..length {
        matched = advance(&links, matched, i, true);
        links.push(matched);
    }
    (1..length).fold(0, |n, i| advance(&links, n, i, false))
}

/// 移动的目标区域中，遮挡或新增细节必须由本次解码提供。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exclusion {
    pub left: u16,
    pub top: u16,
    pub right: u16,
    pub bottom: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Visible {
    pub motion: Motion,
    pub exclude: Option<Exclusion>,
}

impl Visible {
    /// 变化最多的行列只用来提出位移。实际复用前逐像素核对整个重合区。
    #[must_use]
    pub fn detect(old: &Screen, new: &Screen) -> Option<Self> {
        let area = Motion::changes(old, new)?;
        let (row, column) = area.representatives(old, new);
        let mut best = None;
        let mut most = 0;
        for axis in [Axis::Rows, Axis::Columns] {
            let strip = match axis {
                Axis::Rows => Motion {
                    x: column,
                    width: 1,
                    ..area
                },
                Axis::Columns => Motion {
                    y: row,
                    height: 1,
                    ..area
                },
            };
            if let Some(line) = strip.translation(old, new, &[axis]) {
                let movement = Motion {
                    dx: line.dx,
                    dy: line.dy,
                    ..area
                };
                let (exclude, verified) = movement.verify(old, new)?;
                if verified > most {
                    most = verified;
                    best = Some(Self {
                        motion: movement,
                        exclude,
                    });
                }
            }
        }
        best
    }
}

impl Motion {
    fn representatives(self, old: &Screen, new: &Screen) -> (u16, u16) {
        let mut columns = vec![0_u16; usize::from(self.width)];
        let mut best = (0_u16, self.y);
        for y in self.y..self.y + self.height {
            let before = old.row(self.x, y, self.width);
            let after = new.row(self.x, y, self.width);
            if before == after {
                continue;
            }
            let count = changes_per_row(before, after, &mut columns);
            if count > best.0 {
                best = (count, y);
            }
        }
        let column = (self.x..).zip(columns).max_by_key(|pair| pair.1);
        (best.1, column.map_or(self.x, |(x, _)| x))
    }

    pub(super) fn overlap(self) -> Option<Exclusion> {
        let left = self.x + u16::try_from(self.dx.max(0)).ok()?;
        let right = self.x + self.width - u16::try_from((-self.dx).max(0)).ok()?;
        let top = self.y + u16::try_from(self.dy.max(0)).ok()?;
        let bottom = self.y + self.height - u16::try_from((-self.dy).max(0)).ok()?;
        Some(Exclusion {
            left,
            top,
            right,
            bottom,
        })
    }

    fn verify(self, old: &Screen, new: &Screen) -> Option<(Option<Exclusion>, u32)> {
        let Exclusion {
            left,
            top,
            right,
            bottom,
        } = self.overlap()?;
        let x = u16::try_from(i32::from(left) - self.dx).ok()?;
        // 横坐标先以重合区左缘为原点。最终只在返回遮挡矩形时转回屏幕坐标。
        let mut bad = Exclusion {
            left: right - left,
            top: bottom,
            right: 0,
            bottom: top,
        };
        let area = u32::from(right - left) * u32::from(bottom - top);
        for y in top..bottom {
            let from = u16::try_from(i32::from(y) - self.dy).ok()?;
            let a = old.row(x, from, right - left);
            let b = new.row(left, y, right - left);
            if a == b {
                continue;
            }
            extend_bounds(a, b, &mut bad.left, &mut bad.right)?;
            bad.top = bad.top.min(y);
            bad.bottom = y + 1;
        }
        if bad.left >= bad.right {
            return Some((None, area));
        }
        bad.left += left;
        bad.right += left;
        let excluded = u32::from(bad.right - bad.left) * u32::from(bad.bottom - bad.top);
        Some((Some(bad), area - excluded))
    }
}

// 已知两行长度相等且内容不同。只有原矩形之外的差异才能扩大左右边界。
// 先整段比较，未扩展时跳过逐像素查找。首行的左右搜索范围可以重叠。
fn extend_bounds(a: &[u32], b: &[u32], left: &mut u16, right: &mut u16) -> Option<()> {
    let start = usize::from(*left);
    let (x, y) = (a.get(..start)?, b.get(..start)?);
    if x != y {
        *left = u16::try_from(x.iter().zip(y).position(|(p, q)| p != q)?).ok()?;
    }
    let end = usize::from(*right);
    let (x, y) = (a.get(end..)?, b.get(end..)?);
    if x != y {
        let margin = x.iter().zip(y).rev().position(|(p, q)| p != q)?;
        *right = u16::try_from(a.len() - margin).ok()?;
    }
    Some(())
}

// 四个独立计数一起更新，仍逐点比较 RGB，行末不足四个像素单独统计。
// 行列计数最多分别等于宽和高，均可用 u16 表示。
fn changes_per_row(before: &[u32], after: &[u32], columns: &mut [u16]) -> u16 {
    let (a, tail_a) = before.as_chunks::<4>();
    let (b, tail_b) = after.as_chunks::<4>();
    let (groups, tail) = columns.as_chunks_mut::<4>();
    let mut count = 0;
    for (([a0, a1, a2, a3], [b0, b1, b2, b3]), [c0, c1, c2, c3]) in a.iter().zip(b).zip(groups) {
        let d0 = u16::from(a0 != b0);
        let d1 = u16::from(a1 != b1);
        let d2 = u16::from(a2 != b2);
        let d3 = u16::from(a3 != b3);
        *c0 += d0;
        *c1 += d1;
        *c2 += d2;
        *c3 += d3;
        count += d0 + d1 + d2 + d3;
    }
    for ((p, q), column) in tail_a.iter().zip(tail_b).zip(tail) {
        let step = u16::from(p != q);
        *column += step;
        count += step;
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(dx: i32, dy: i32) -> (Screen, Screen) {
        let old = Screen::from_pixels(41, 39, (1..=41 * 39).collect()).unwrap();
        let mut new = old.clone();
        for y in 7..34 {
            for x in 3..38 {
                let (a, b) = (i32::from(x) - dx, i32::from(y) - dy);
                let pixel = if (3..38).contains(&a) && (7..34).contains(&b) {
                    u32::try_from(41 * b + a + 1).unwrap()
                } else {
                    0
                };
                new.row_mut(x, y, 1).fill(pixel);
            }
        }
        (old, new)
    }

    #[test]
    fn prove_all_four_directions_from_pixels_alone() {
        for (dx, dy) in [(5, 0), (-7, 0), (0, 9), (0, -3)] {
            let (a, b) = pair(dx, dy);
            assert_eq!(
                Motion::detect(&a, &b),
                Some(Motion {
                    x: 3,
                    y: 7,
                    width: 35,
                    height: 27,
                    dx,
                    dy
                })
            );
        }
    }

    #[test]
    fn a_single_changed_pixel_in_the_overlap_revokes_the_move() {
        let (a, mut b) = pair(-7, 0);
        b.row_mut(16, 27, 1).fill(0);
        assert_eq!(Motion::detect(&a, &b), None);
        assert_eq!(Motion::detect(&a, &a), None);
        assert_eq!(Motion::detect(&a, &Screen::new(41, 38, 0)), None);
    }

    #[test]
    fn bounds_can_expand_on_either_side_and_leave_interior_changes_alone() {
        let a = [0; 13];
        let (mut left, mut right) = (13, 0);
        for (begin, end, expected) in [
            (5, 8, (5, 8)),
            (6, 7, (5, 8)),
            (9, 10, (5, 10)),
            (2, 4, (2, 10)),
            (0, 13, (0, 13)),
            (1, 12, (0, 13)),
        ] {
            let mut b = a;
            b[begin..end].fill(1);
            extend_bounds(&a, &b, &mut left, &mut right).unwrap();
            assert_eq!((left, right), expected);
        }
    }

    #[test]
    fn partial_groups_and_equal_lines_keep_representative_tie_breaks() {
        for width in 1..=19 {
            let a = Screen::new(width, 6, 0);
            let mut b = a.clone();
            for y in [1, 4] {
                b.fill(0, y, width, 1, 1);
            }
            let area = Motion::changes(&a, &b).unwrap();
            assert_eq!(area.representatives(&a, &b), (1, width - 1));
            b.fill(0, 3, 1, 1, 1);
            let best_row = 1;
            assert_eq!(area.representatives(&a, &b), (best_row, 0));
        }
    }

    #[test]
    fn overlap_exclusion_uses_screen_coordinates_after_translation() {
        let mut a = Screen::new(29, 14, 0);
        a.fill(3, 4, 15, 5, 4);
        let mut b = Screen::new(29, 14, 0);
        b.fill(6, 4, 15, 5, 4);
        b.fill(12, 4, 1, 1, 7);
        b.fill(16, 5, 1, 1, 7);
        b.fill(7, 7, 1, 1, 7);
        let m = Motion {
            x: 3,
            y: 4,
            width: 18,
            height: 5,
            dx: 3,
            dy: 0,
        };
        let (bad, count) = m.verify(&a, &b).unwrap();
        assert_eq!(
            bad,
            Some(Exclusion {
                left: 7,
                right: 17,
                top: 4,
                bottom: 8
            })
        );
        assert_eq!(count, 15 * 5 - 10 * 4);
    }
}
