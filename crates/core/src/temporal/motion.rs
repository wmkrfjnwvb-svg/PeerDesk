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
    pub fn detect(_old: &Screen, _new: &Screen) -> Option<Self> {
        None
    }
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
