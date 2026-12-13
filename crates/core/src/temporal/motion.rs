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
        let area = Self::changes(old, new)?;
        let mut best = None;
        let mut most = 0;
        for axis in [Axis::Rows, Axis::Columns] {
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
            let pairs = a.iter().zip(b);
            let left = pairs.clone().position(|(p, q)| p != q)?;
            let margin = pairs.rev().position(|(p, q)| p != q)?;
            x = x.min(u16::try_from(left).ok()?);
            y = y.min(line);
            right = right.max(w - u16::try_from(margin).ok()?);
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
    let mut links = vec![0];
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
}
