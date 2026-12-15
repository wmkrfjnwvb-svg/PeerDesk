//! 位移重合区中的遮挡可能含有原位不动的前景。仅承认连续逐行相等的完整横带。
//! 图像证明不读 QP、码率、窗口类型或反馈。相等时取上方，保证选择确定。
use super::motion::Exclusion;
use crate::screen::Screen;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Band {
    pub top: u16,
    pub bottom: u16,
}

impl Band {
    pub fn contains(self, y: u16) -> bool {
        (self.top..self.bottom).contains(&y)
    }

    pub fn prove(rect: Exclusion, old: &Screen, new: &Screen) -> Option<Self> {
        let width = rect.right.checked_sub(rect.left)?;
        let same = |y: &u16| old.row(rect.left, *y, width) == new.row(rect.left, *y, width);
        let rows = rect.top..rect.bottom;
        let prefix = rows.clone().take_while(same).count();
        let suffix = rows.rev().take_while(same).count();
        let height = u16::try_from(prefix.max(suffix)).ok().filter(|&n| n > 0)?;
        let top = if prefix >= suffix {
            rect.top
        } else {
            rect.bottom - height
        };
        Some(Self {
            top,
            bottom: top + height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_one_changed_pixel_excludes_its_entire_row() {
        let rect = Exclusion {
            left: 1,
            top: 1,
            right: 9,
            bottom: 8,
        };
        let old = Screen::new(10, 9, 0);
        assert_eq!(
            Band::prove(rect, &old, &old),
            Some(Band { top: 1, bottom: 8 })
        );
        assert_eq!(Band::prove(rect, &old, &Screen::new(10, 9, 1)), None);
        for y in rect.top..rect.bottom {
            for x in rect.left..rect.right {
                let mut new = old.clone();
                new.row_mut(x, y, 1).fill(1);
                let result = Band::prove(rect, &old, &new).unwrap();
                assert!(!result.contains(y));
                assert_eq!(
                    result.bottom - result.top,
                    (y - rect.top).max(rect.bottom - y - 1)
                );
                if y == 4 {
                    assert_eq!(result.top, 1);
                }
            }
        }
    }
}
