//! 只计算示意图，不改变协议顺序，也不参与输入坐标换算。

#[derive(Debug, PartialEq)]
pub(super) struct Tile {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub(super) struct Layout {
    pub spatial: bool,
    pub tiles: Vec<Tile>,
}

/// 入参为系统原点和采集尺寸。先用整数平移到桌面左上角，保留极端坐标附近的小间距。
pub(super) fn layout(screens: &[(i32, i32, u32, u32)], width: f32, height: f32) -> Layout {
    if screens.is_empty() {
        return Layout {
            spatial: false,
            tiles: Vec::new(),
        };
    }
    let mut bounds = Vec::with_capacity(screens.len());
    let (mut x0, mut y0, mut x1, mut y1) = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for &(x, y, w, h) in screens {
        let (l, t) = (i64::from(x), i64::from(y));
        let (r, b) = (l + i64::from(w), t + i64::from(h));
        // 共边仍是两块独立屏幕，只有面积相交才会挡住另一块屏幕。
        if w == 0
            || h == 0
            || bounds
                .iter()
                .any(|&(left, top, right, bottom)| l < right && r > left && t < bottom && b > top)
        {
            return numbered(screens.len(), width, height);
        }
        bounds.push((l, t, r, b));
        x0 = x0.min(l);
        y0 = y0.min(t);
        x1 = x1.max(r);
        y1 = y1.max(b);
    }
    let (w, h) = ((x1 - x0) as f32, (y1 - y0) as f32);
    let scale = (width / w).min(height / h);
    let dx = (width - w * scale) * 0.5;
    let dy = (height - h * scale) * 0.5;
    let tiles: Vec<_> = bounds
        .into_iter()
        .map(|(l, t, r, b)| Tile {
            x: dx + (l - x0) as f32 * scale,
            y: dy + (t - y0) as f32 * scale,
            width: (r - l) as f32 * scale,
            height: (b - t) as f32 * scale,
        })
        .collect();
    // 预留内缩边线和两位数。列表保留原始尺寸和坐标，不拉伸真实布局。
    if tiles.iter().any(|tile| tile.width.min(tile.height) < 24.) {
        return numbered(screens.len(), width, height);
    }
    Layout {
        spatial: true,
        tiles,
    }
}

// 至多 16 个编号，最小窗口也能用两排容纳。
fn numbered(count: usize, width: f32, height: f32) -> Layout {
    let rows = count.div_ceil(8);
    let columns = count.div_ceil(rows);
    let side = (width / columns as f32).min(height / rows as f32).min(44.);
    let dx = (width - side * columns as f32) * 0.5;
    let dy = (height - side * rows as f32) * 0.5;
    let tiles = (0..count)
        .map(|i| Tile {
            x: dx + (i % columns) as f32 * side,
            y: dy + (i / columns) as f32 * side,
            width: side,
            height: side,
        })
        .collect();
    Layout {
        spatial: false,
        tiles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portrait_left_of_primary_and_touching_edges_keep_their_positions_and_numbers() {
        let map = layout(&[(0, 0, 200, 100), (-100, -50, 100, 200)], 320., 120.);
        assert!(map.spatial);
        assert!(matches!(map.tiles.as_slice(), [main, portrait] if
            (main.x - 130.).abs() < 0.001 && (main.y - 30.).abs() < 0.001
            && (portrait.x - 70.).abs() < 0.001 && portrait.y.abs() < 0.001
            && portrait.height > portrait.width && main.width > main.height
            && (portrait.x + portrait.width - main.x).abs() < 0.001));
    }

    #[test]
    fn vertically_touching_screens_remain_spatial_at_the_readability_limit() {
        let screens = [(0, 0, 50, 24), (0, -24, 50, 24)];
        assert!(layout(&screens, 50., 48.).spatial);
        assert!(!layout(&screens, 50., 47.).spatial);
    }

    #[test]
    fn projections_keep_small_offsets_even_next_to_signed_limits() {
        let x = i32::MAX - 32;
        let y = i32::MIN;
        let a = layout(&[(x, y, 32, 36), (x + 32, y, 32, 36)], 256., 144.);
        let b = layout(&[(0, 0, 32, 36), (32, 0, 32, 36)], 256., 144.);
        assert!(a.spatial);
        assert_eq!(a.tiles, b.tiles);
    }

    #[test]
    fn overlaps_extreme_gaps_and_unreadable_numbers_use_the_number_key() {
        let empty = layout(&[], 288., 60.);
        assert!(empty.tiles.is_empty() && !empty.spatial);
        for screens in [
            [(0, 0, 0, 900), (1920, 0, 1600, 900)],
            [(0, 0, 1600, 900), (0, 0, 1600, 900)],
            [(0, 0, 1600, 900), (1599, 0, 1600, 900)],
            [(i32::MIN, -1, 1, 1), (i32::MAX, 0, u32::MAX, u32::MAX)],
            [(0, 0, 1600, 900), (0, 901, 1, 1)],
        ] {
            let map = layout(&screens, 288., 60.);
            assert!(!map.spatial);
            assert_key_fits(&map.tiles, screens.len());
        }
    }

    fn assert_key_fits(tiles: &[Tile], count: usize) {
        assert_eq!(tiles.len(), count);
        for (i, tile) in tiles.iter().enumerate() {
            assert!(tile.width >= 24. && tile.height >= 24.);
            assert!(tile.x >= 0. && tile.x + tile.width <= 288.001);
            assert!(tile.y >= 0. && tile.y + tile.height <= 60.001);
            for other in tiles.iter().skip(i + 1) {
                assert!(
                    tile.x + tile.width <= other.x + 0.001
                        || tile.y + tile.height <= other.y + 0.001
                );
            }
        }
    }

    #[test]
    fn compact_preview_keeps_all_sixteen_numbers_without_changing_the_snapshot_order() {
        for count in 2..=16 {
            let map = layout(&vec![(0, 0, 1920, 1080); count], 288., 60.);
            assert!(!map.spatial);
            assert_key_fits(&map.tiles, count);
            // 每排最多八个，避免密集两位数在同一条长行上。
            assert!(map.tiles.iter().filter(|tile| tile.y < 30.).count() <= 8);
        }
        let grid = (0..16)
            .map(|i| (i % 4 * 1920, i / 4 * 1080, 1920, 1080))
            .collect::<Vec<_>>();
        let map = layout(&grid, 344., 120.);
        assert!(map.spatial);
        assert_eq!(map.tiles.len(), grid.len());
    }
}
