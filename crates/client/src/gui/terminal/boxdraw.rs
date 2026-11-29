//! 画线字符（U+2500–U+257F）和方块字符（U+2580–U+259F）自己画，不用字体里的字形。
//!
//! 为什么（iTerm2、Kitty、WezTerm、Ghostty 都这么做）：字体里的画线字形按字体的行高设计，
//! 终端的行高、格子宽度和字体不一定一致，竖线上下接不上、横线左右有缝，表格（`tmux` 的分隔线、
//! Claude Code 的圆角框）就碎了。自己画的线从格子的边画到中心，相邻格子一定接上。
//!
//! 坐标是格子里的物理像素（左上角 0,0），调用者按格子位置平移、再换算成逻辑点。线宽取整到像素，
//! 线的位置对齐像素，所以是清楚的实线。
//!
//! 简化（和 Kitty 的做法比）：双线的转角和交叉只把两条线画到中心，内侧会有一小段重叠，
//! 不做精确的内角；虚线按 3 段 / 4 段 / 2 段画；阴影字符（░▒▓）画成半透明的整格。

/// 一个图元（物理像素，格子内的坐标）。
#[derive(Debug, Clone, PartialEq)]
pub enum Prim {
    /// 填充矩形：左上、右下，`alpha` 是不透明度（255 实心）。
    Rect {
        /// 左上角。
        min: (f32, f32),
        /// 右下角。
        max: (f32, f32),
        /// 不透明度。
        alpha: u8,
    },
    /// 折线（圆角、斜线），`width` 是线宽。
    Path {
        /// 各点。
        points: Vec<(f32, f32)>,
        /// 线宽。
        width: f32,
    },
}

/// 一条臂的粗细：0 没有，1 细，2 粗，3 双线。
type Arms = [u8; 4];

/// 线条字符的四条臂（上、右、下、左），U+2500 起，按码位顺序。`DASH`、`ARC`、`DIAG` 是特殊字符的占位。
const DASH: Arms = [9, 9, 9, 9];
const ARC: Arms = [8, 8, 8, 8];
const DIAG: Arms = [7, 7, 7, 7];

#[rustfmt::skip]
const LINES: [Arms; 128] = [
    // 2500–250F
    [0,1,0,1], [0,2,0,2], [1,0,1,0], [2,0,2,0], DASH, DASH, DASH, DASH,
    DASH, DASH, DASH, DASH, [0,1,1,0], [0,2,1,0], [0,1,2,0], [0,2,2,0],
    // 2510–251F
    [0,0,1,1], [0,0,1,2], [0,0,2,1], [0,0,2,2], [1,1,0,0], [1,2,0,0], [2,1,0,0], [2,2,0,0],
    [1,0,0,1], [1,0,0,2], [2,0,0,1], [2,0,0,2], [1,1,1,0], [1,2,1,0], [2,1,1,0], [1,1,2,0],
    // 2520–252F
    [2,1,2,0], [2,2,1,0], [1,2,2,0], [2,2,2,0], [1,0,1,1], [1,0,1,2], [2,0,1,1], [1,0,2,1],
    [2,0,2,1], [2,0,1,2], [1,0,2,2], [2,0,2,2], [0,1,1,1], [0,1,1,2], [0,2,1,1], [0,2,1,2],
    // 2530–253F
    [0,1,2,1], [0,1,2,2], [0,2,2,1], [0,2,2,2], [1,1,0,1], [1,1,0,2], [1,2,0,1], [1,2,0,2],
    [2,1,0,1], [2,1,0,2], [2,2,0,1], [2,2,0,2], [1,1,1,1], [1,1,1,2], [1,2,1,1], [1,2,1,2],
    // 2540–254F
    [2,1,1,1], [1,1,2,1], [2,1,2,1], [2,1,1,2], [2,2,1,1], [1,1,2,2], [1,2,2,1], [2,2,1,2],
    [1,2,2,2], [2,1,2,2], [2,2,2,1], [2,2,2,2], DASH, DASH, DASH, DASH,
    // 2550–255F
    [0,3,0,3], [3,0,3,0], [0,3,1,0], [0,1,3,0], [0,3,3,0], [0,0,1,3], [0,0,3,1], [0,0,3,3],
    [1,3,0,0], [3,1,0,0], [3,3,0,0], [1,0,0,3], [3,0,0,1], [3,0,0,3], [1,3,1,0], [3,1,3,0],
    // 2560–256F
    [3,3,3,0], [1,0,1,3], [3,0,3,1], [3,0,3,3], [0,3,1,3], [0,1,3,1], [0,3,3,3], [1,3,0,3],
    [3,1,0,1], [3,3,0,3], [1,3,1,3], [3,1,3,1], [3,3,3,3], ARC, ARC, ARC,
    // 2570–257F
    ARC, DIAG, DIAG, DIAG, [0,0,0,1], [1,0,0,0], [0,1,0,0], [0,0,1,0],
    [0,0,0,2], [2,0,0,0], [0,2,0,0], [0,0,2,0], [0,2,0,1], [1,0,2,0], [0,1,0,2], [2,0,1,0],
];

/// 这个字符是不是自己画（画线或方块字符）。
#[must_use]
pub const fn handles(c: char) -> bool {
    matches!(c, '\u{2500}'..='\u{259F}')
}

/// 细线的宽度（物理像素）：大约是格子高度的 1/16，至少 1 像素。
#[must_use]
pub fn light_width(cell_h: f32) -> f32 {
    (cell_h / 16.0).round().max(1.0)
}

/// 画这个字符要的图元；不是画线、方块字符时为 `None`。`w`、`h` 是格子的物理像素大小。
#[must_use]
pub fn prims(c: char, w: f32, h: f32) -> Option<Vec<Prim>> {
    let code = u32::from(c);
    if (0x2580..=0x259F).contains(&code) {
        return Some(blocks(code, w, h));
    }
    let arms = *LINES.get(usize::try_from(code.checked_sub(0x2500)?).ok()?)?;
    let light = light_width(h);
    Some(match arms {
        DASH => dashes(code, w, h, light),
        ARC => vec![arc(code, w, h, light)],
        DIAG => diagonals(code, w, h, light),
        arms => lines(arms, w, h, light),
    })
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Prim {
    Prim::Rect {
        min: (x0, y0),
        max: (x1, y1),
        alpha: 255,
    }
}

/// 中心线的位置：线宽为 `t` 时，让线落在整像素上。
fn center(len: f32, t: f32) -> f32 {
    ((len - t) / 2.0).floor()
}

fn lines(arms: Arms, w: f32, h: f32, light: f32) -> Vec<Prim> {
    // 一条臂的线宽；双线是两条细线，中间空一条细线宽。
    let width = |weight: u8| if weight == 2 { light * 2.0 } else { light };
    // 一组线（单线、粗线、双线）横向占多宽：别的臂要伸到它的另一边，拐角和交叉才是满的。
    let extent = |weight: u8| match weight {
        0 => 0.0,
        2 => light * 2.0,
        3 => light * 3.0,
        _ => light,
    };
    let [up, right, down, left] = arms;
    let vertical = extent(up.max(down));
    let horizontal = extent(left.max(right));
    let mut out = Vec::new();
    for (i, weight) in arms.into_iter().enumerate() {
        if weight == 0 {
            continue;
        }
        let t = width(weight);
        let is_vertical = i % 2 == 0;
        // 双线：单线的位置留空，两边各一条
        let offsets: &[f32] = if weight == 3 { &[-1.0, 1.0] } else { &[0.0] };
        for off in offsets {
            if is_vertical {
                let x = center(w, t) + off * light;
                let cy = center(h, horizontal);
                // 上臂：从顶边到中心另一边；下臂：从中心这一边到底边
                let (y0, y1) = if i == 0 {
                    (0.0, cy + horizontal)
                } else {
                    (cy, h)
                };
                out.push(rect(x, y0, x + t, y1));
            } else {
                let y = center(h, t) + off * light;
                let cx = center(w, vertical);
                let (x0, x1) = if i == 1 {
                    (cx, w)
                } else {
                    (0.0, cx + vertical)
                };
                out.push(rect(x0, y, x1, y + t));
            }
        }
    }
    out
}

fn dashes(code: u32, w: f32, h: f32, light: f32) -> Vec<Prim> {
    // (横向?, 粗?, 段数)
    let (horizontal, heavy, n): (bool, bool, u8) = match code {
        0x2504 => (true, false, 3),
        0x2505 => (true, true, 3),
        0x2506 => (false, false, 3),
        0x2507 => (false, true, 3),
        0x2508 => (true, false, 4),
        0x2509 => (true, true, 4),
        0x250A => (false, false, 4),
        0x250B => (false, true, 4),
        0x254C => (true, false, 2),
        0x254D => (true, true, 2),
        0x254E => (false, false, 2),
        _ => (false, true, 2),
    };
    let t = if heavy { light * 2.0 } else { light };
    let len = if horizontal { w } else { h };
    let step = len / f32::from(n);
    (0..n)
        .map(|k| {
            let a = (step * f32::from(k)).round();
            let b = (step * f32::from(k) + step * 0.6).round().max(a + 1.0);
            if horizontal {
                let y = center(h, t);
                rect(a, y, b, y + t)
            } else {
                let x = center(w, t);
                rect(x, a, x + t, b)
            }
        })
        .collect()
}

/// 圆角（╭╮╯╰）：从一条边的中点弯到另一条边的中点（四分之一椭圆）。
fn arc(code: u32, w: f32, h: f32, light: f32) -> Prim {
    let cx = center(w, light) + light / 2.0;
    let cy = center(h, light) + light / 2.0;
    // 圆心在格子的哪个角上：╭ 右下，╮ 左下，╯ 左上，╰ 右上
    let (ox, oy) = match code {
        0x256D => (w, h),
        0x256E => (0.0, h),
        0x256F => (0.0, 0.0),
        _ => (w, 0.0),
    };
    let steps = 12_u8;
    let points = (0..=steps)
        .map(|k| {
            let a = std::f32::consts::FRAC_PI_2 * f32::from(k) / f32::from(steps);
            // 从竖直那一端（x = cx）走到水平那一端（y = cy）
            let x = ox + (cx - ox) * a.cos();
            let y = oy + (cy - oy) * a.sin();
            // 让两头正好落在边上
            let x = if k == steps { ox } else { x };
            let y = if k == 0 { oy } else { y };
            (x, y)
        })
        .collect::<Vec<_>>();
    Prim::Path {
        points,
        width: light,
    }
}

fn diagonals(code: u32, w: f32, h: f32, light: f32) -> Vec<Prim> {
    let rising = Prim::Path {
        points: vec![(w, 0.0), (0.0, h)],
        width: light,
    };
    let falling = Prim::Path {
        points: vec![(0.0, 0.0), (w, h)],
        width: light,
    };
    match code {
        0x2571 => vec![rising],
        0x2572 => vec![falling],
        _ => vec![rising, falling],
    }
}

/// 方块字符：按八分之一格切；阴影用半透明。
fn blocks(code: u32, w: f32, h: f32) -> Vec<Prim> {
    let px = |v: f32, len: f32| (v * len).round();
    let frac =
        |x0: f32, y0: f32, x1: f32, y1: f32| rect(px(x0, w), px(y0, h), px(x1, w), px(y1, h));
    let eighth = |n: u32| f32::from(u8::try_from(n).unwrap_or(8)) / 8.0;
    let shade = |alpha: u8| Prim::Rect {
        min: (0.0, 0.0),
        max: (w, h),
        alpha,
    };
    // 象限：左上、右上、左下、右下
    let quads = |ul: bool, ur: bool, ll: bool, lr: bool| {
        let mut v = Vec::new();
        if ul {
            v.push(frac(0.0, 0.0, 0.5, 0.5));
        }
        if ur {
            v.push(frac(0.5, 0.0, 1.0, 0.5));
        }
        if ll {
            v.push(frac(0.0, 0.5, 0.5, 1.0));
        }
        if lr {
            v.push(frac(0.5, 0.5, 1.0, 1.0));
        }
        v
    };
    match code {
        0x2580 => vec![frac(0.0, 0.0, 1.0, 0.5)],
        0x2581..=0x2588 => vec![frac(0.0, 1.0 - eighth(code - 0x2580), 1.0, 1.0)],
        0x2589..=0x258F => vec![frac(0.0, 0.0, eighth(0x2590 - code), 1.0)],
        0x2590 => vec![frac(0.5, 0.0, 1.0, 1.0)],
        0x2591 => vec![shade(64)],
        0x2592 => vec![shade(128)],
        0x2593 => vec![shade(192)],
        0x2594 => vec![frac(0.0, 0.0, 1.0, 0.125)],
        0x2595 => vec![frac(0.875, 0.0, 1.0, 1.0)],
        0x2596 => quads(false, false, true, false),
        0x2597 => quads(false, false, false, true),
        0x2598 => quads(true, false, false, false),
        0x2599 => quads(true, false, true, true),
        0x259A => quads(true, false, false, true),
        0x259B => quads(true, true, true, false),
        0x259C => quads(true, true, false, true),
        0x259D => quads(false, true, false, false),
        0x259E => quads(false, true, true, false),
        _ => quads(false, true, true, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 9.0;
    const H: f32 = 18.0;

    type Px = (f32, f32);

    fn rects(c: char) -> Vec<(Px, Px, u8)> {
        prims(c, W, H)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| match p {
                Prim::Rect { min, max, alpha } => Some((min, max, alpha)),
                Prim::Path { .. } => None,
            })
            .collect()
    }

    /// 矩形覆盖的像素（整数网格）。
    fn covers(c: char, x: f32, y: f32) -> bool {
        rects(c)
            .iter()
            .any(|(min, max, _)| x >= min.0 && x < max.0 && y >= min.1 && y < max.1)
    }

    #[test]
    fn only_box_and_block_characters_are_drawn_here() {
        assert!(handles('─') && handles('╯') && handles('█') && handles('▟'));
        assert!(!handles('a') && !handles('中') && !handles('\u{25A0}'));
        assert!(prims('a', W, H).is_none());
        assert!(prims('\u{24FF}', W, H).is_none());
        assert_eq!(light_width(18.0), 1.0);
        assert_eq!(light_width(40.0), 3.0);
        assert_eq!(light_width(4.0), 1.0);
        // 每个码位都画得出东西
        for code in 0x2500..=0x259F_u32 {
            let c = char::from_u32(code).unwrap_or(' ');
            let p = prims(c, W, H).unwrap_or_default();
            assert!(!p.is_empty(), "U+{code:04X}");
        }
    }

    #[test]
    fn lines_reach_the_cell_edges_so_neighbours_connect() {
        // 横线左右两头都到边，竖线上下两头都到边
        let h = rects('─');
        let left = h.iter().map(|r| r.0 .0).fold(f32::MAX, f32::min);
        let right = h.iter().map(|r| r.1 .0).fold(f32::MIN, f32::max);
        assert_eq!((left, right), (0.0, W));
        let v = rects('│');
        let top = v.iter().map(|r| r.0 .1).fold(f32::MAX, f32::min);
        let bottom = v.iter().map(|r| r.1 .1).fold(f32::MIN, f32::max);
        assert_eq!((top, bottom), (0.0, H));
        // 竖线在每一行的同一列像素上：上下两格接得上
        let x = v[0].0 .0;
        assert!(v.iter().all(|r| r.0 .0 == x));
        // 十字的中心是满的；拐角 ┌ 只有右边和下边
        assert!(covers('┼', 4.0, 8.0));
        assert!(covers('┌', 8.5, 8.0) && covers('┌', 4.0, 17.5));
        assert!(!covers('┌', 0.0, 8.0) && !covers('┌', 4.0, 0.0));
        // 粗线比细线宽
        let thick = rects('━');
        assert!(thick[0].1 .1 - thick[0].0 .1 > h[0].1 .1 - h[0].0 .1);
        // 双线是两条
        assert_eq!(rects('═').len(), 4);
        assert_eq!(rects('║').len(), 4);
        assert!(!rects('╬').is_empty());
    }

    #[test]
    fn dashes_arcs_and_diagonals() {
        assert_eq!(rects('┄').len(), 3);
        assert_eq!(rects('┋').len(), 4);
        assert_eq!(rects('╌').len(), 2);
        assert_eq!(rects('╏').len(), 2);
        for c in ['┅', '┆', '┇', '┈', '┉', '┊', '╍', '╎'] {
            assert!(!rects(c).is_empty());
        }
        // 圆角的两头正好在两条边的中点附近
        for (c, end_x, start_y) in [('╭', W, H), ('╮', 0.0, H), ('╯', 0.0, 0.0), ('╰', W, 0.0)]
        {
            let Some(Prim::Path { points, width }) =
                prims(c, W, H).and_then(|v| v.into_iter().next())
            else {
                panic!("{c}");
            };
            assert_eq!(width, 1.0);
            let (first, last) = (points[0], points[points.len() - 1]);
            assert_eq!(last.0, end_x, "{c} 水平那一端到边");
            assert_eq!(first.1, start_y, "{c} 竖直那一端到边");
        }
        assert_eq!(prims('╳', W, H).map(|v| v.len()), Some(2));
        assert_eq!(prims('╱', W, H).map(|v| v.len()), Some(1));
        assert_eq!(prims('╲', W, H).map(|v| v.len()), Some(1));
    }

    #[test]
    fn blocks_cover_the_right_part_of_the_cell() {
        assert_eq!(rects('█'), vec![((0.0, 0.0), (W, H), 255)]);
        assert_eq!(rects('▀'), vec![((0.0, 0.0), (W, 9.0), 255)]);
        assert_eq!(rects('▄'), vec![((0.0, 9.0), (W, H), 255)]);
        assert_eq!(rects('▁'), vec![((0.0, 16.0), (W, H), 255)]);
        assert_eq!(rects('▏'), vec![((0.0, 0.0), (1.0, H), 255)]);
        assert_eq!(rects('▌'), vec![((0.0, 0.0), (5.0, H), 255)]);
        assert_eq!(rects('▐'), vec![((5.0, 0.0), (W, H), 255)]);
        assert_eq!(rects('▔'), vec![((0.0, 0.0), (W, 2.0), 255)]);
        assert_eq!(rects('▕'), vec![((8.0, 0.0), (W, H), 255)]);
        assert_eq!(rects('░')[0].2, 64);
        assert_eq!(rects('▒')[0].2, 128);
        assert_eq!(rects('▓')[0].2, 192);
        assert_eq!(rects('▙').len(), 3);
        assert_eq!(rects('▚').len(), 2);
        assert_eq!(rects('▟').len(), 3);
        for c in ['▖', '▗', '▘', '▛', '▜', '▝', '▞'] {
            assert!(!rects(c).is_empty());
        }
    }
}
