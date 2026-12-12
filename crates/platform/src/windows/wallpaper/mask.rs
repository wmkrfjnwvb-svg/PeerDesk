//! 在共享副本中仅清除远离窗口、与系统绘制的参考背景逐像素相同的纹理块。

use peerdesk_core::screen::Screen;

const TILE: u16 = 32;
const MIN_TILES: usize = 16;

#[derive(Clone, Copy)]
pub(super) struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn inside(self, work: Self) -> bool {
        self.left >= work.left
            && self.top >= work.top
            && self.right <= work.right
            && self.bottom <= work.bottom
    }

    fn overlaps(self, other: Self) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }
}

#[derive(Default, Clone, Copy)]
struct Tile {
    detailed: bool,
    same: bool,
    clear: bool,
}

pub(super) struct Mask {
    reference: Screen,
    grid: Vec<Tile>,
    verified: bool,
}

impl Mask {
    pub(super) fn new(reference: Screen) -> Self {
        // 外圈空格保证不处理边缘残块以及其相邻区域。
        let cols = usize::from(reference.width() / TILE) + 2;
        let rows = usize::from(reference.height() / TILE) + 2;
        let mut grid = vec![Tile::default(); cols * rows];
        for ((x, y), tile) in cells(&reference).zip(inner_mut(&mut grid, cols)) {
            let first = reference.row(x, y, 1).first().copied();
            tile.detailed = (y..y + TILE).any(|line| {
                reference
                    .row(x, line, TILE)
                    .iter()
                    .any(|p| Some(*p) != first)
            });
        }
        Self {
            reference,
            grid,
            verified: false,
        }
    }

    /// 首次必须有明确的纹理证据。已验证后允许前台应用覆盖桌面。
    pub(super) fn apply(&mut self, frame: &mut Screen, work: Rect, windows: &[Rect]) -> bool {
        let src = &self.reference;
        if (src.width(), src.height()) != (frame.width(), frame.height()) {
            return false;
        }
        let cols = usize::from(src.width() / TILE) + 2;
        self.compare(frame, work, windows, cols);
        let src = &self.reference;
        let mut visible = 0;
        let mut covered = 0;
        for ((x, y), i) in cells(src).zip(indices(cols, self.grid.len() / cols)) {
            let around = |condition: fn(&Tile) -> bool| {
                [i - cols, i, i + cols].into_iter().all(|j| {
                    self.grid
                        .get(j - 1..=j + 1)
                        .is_some_and(|row| row.iter().all(condition))
                })
            };
            if !self.grid.get(i).is_some_and(|t| t.detailed) || !around(|t| t.clear) {
                continue;
            }
            visible += 1;
            if around(|t| t.same) {
                frame.fill(x, y, TILE, TILE, 0);
                covered += 1;
            }
        }
        if !self.verified {
            self.verified = covered >= MIN_TILES;
        }
        self.verified && (covered > 0 || visible == 0)
    }

    fn compare(&mut self, frame: &Screen, work: Rect, windows: &[Rect], cols: usize) {
        let src = &self.reference;
        for ((x, y), tile) in cells(src).zip(inner_mut(&mut self.grid, cols)) {
            let area = Rect {
                left: x.into(),
                top: y.into(),
                right: (x + TILE).into(),
                bottom: (y + TILE).into(),
            };
            let clear = area.inside(work) && !windows.iter().any(|r| area.overlaps(*r));
            tile.clear = clear;
            tile.same = clear
                && (y..y + TILE).all(|line| src.row(x, line, TILE) == frame.row(x, line, TILE));
        }
    }
}

fn cells(src: &Screen) -> impl Iterator<Item = (u16, u16)> {
    let width = src.width() / TILE;
    (0..src.height() / TILE).flat_map(move |y| (0..width).map(move |x| (x * TILE, y * TILE)))
}

fn indices(cols: usize, rows: usize) -> impl Iterator<Item = usize> {
    (1..rows - 1).flat_map(move |y| (1..cols - 1).map(move |x| y * cols + x))
}

fn inner_mut(grid: &mut [Tile], cols: usize) -> impl Iterator<Item = &mut Tile> {
    let height = grid.len() / cols - 2;
    grid.chunks_exact_mut(cols)
        .skip(1)
        .take(height)
        .flat_map(move |row| row.iter_mut().skip(1).take(cols - 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    const WORK: Rect = Rect {
        left: 0,
        top: 0,
        right: 512,
        bottom: 448,
    };

    fn desktop() -> Screen {
        let mut img = Screen::new(512, 512, 0x993311);
        for x in (0..512).step_by(2) {
            img.fill(x, 0, 1, 512, 0xdd6655);
        }
        img
    }

    #[test]
    fn wallpaper_preserves_same_texture_popup_and_taskbar() {
        let original = desktop();
        let mut shared = original.clone();
        let mut mask = Mask::new(original.clone());
        let popup = Rect {
            left: 124,
            top: 95,
            right: 241,
            bottom: 260,
        };
        assert!(mask.apply(&mut shared, WORK, &[popup]));
        assert_eq!(shared.row(130, 101, 90), original.row(130, 101, 90));
        assert_eq!(shared.row(0, 460, 512), original.row(0, 460, 512));
        assert_eq!(shared.row(350, 320, 32), &[0; 32]);
        assert_eq!(original, desktop());
    }

    #[test]
    fn wallpaper_one_changed_bit_keeps_the_whole_tile_and_neighbors() {
        let original = desktop();
        let mut shared = original.clone();
        shared.fill(208, 206, 1, 1, 0xdd6654);
        let mut mask = Mask::new(original.clone());
        assert!(mask.apply(&mut shared, WORK, &[]));
        assert_eq!(shared.row(208, 206, 1), &[0xdd6654]);
        assert_eq!(shared.row(192, 211, 32), original.row(192, 211, 32));
        assert_eq!(shared.row(224, 220, 32), original.row(224, 220, 32));
        assert_eq!(shared.row(336, 211, 32), &[0; 32]);
    }

    #[test]
    fn wallpaper_requires_visible_texture_and_rechecks_geometry() {
        let original = desktop();
        let mut mask = Mask::new(original.clone());
        assert!(!mask.apply(&mut original.clone(), WORK, &[WORK]));
        let mut solid = Screen::new(512, 512, 0x123456);
        assert!(!Mask::new(solid.clone()).apply(&mut solid, WORK, &[]));
        assert!(!mask.apply(&mut solid, WORK, &[]));
        assert!(mask.apply(&mut original.clone(), WORK, &[]));
        assert!(mask.apply(&mut original.clone(), WORK, &[WORK]));
        // 窄条露在窗口外，但没有足够的安全邻域，不应让已验证的会话中断。
        let narrow = Rect { left: 64, ..WORK };
        let mut almost_covered = original.clone();
        assert!(mask.apply(&mut almost_covered, WORK, &[narrow]));
        assert_eq!(almost_covered, original);
        assert!(!mask.apply(&mut solid, WORK, &[]));
        assert!(!mask.apply(&mut Screen::new(510, 512, 0), WORK, &[]));
        assert_eq!(solid, Screen::new(512, 512, 0x123456));
    }
}
