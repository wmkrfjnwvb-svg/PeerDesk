//! Horizontal move, stationary occlusion, exact text and bounded background.
//! Only newly uncovered non-gray, low-contrast patches can use a flat color.
use super::{tile, Screen};
use peerdesk_core::temporal::motion::Visible;
const STEP: u16 = 16;
const LIMIT: u8 = 10;

fn gray(p: u32) -> bool {
    p == (p & 255) * 0x10101
}

fn patch(new: &Screen, x: u16, y: u16, w: u16, h: u16) -> Option<[u8; 3]> {
    let mut low = [255u8; 3];
    let mut high = [0u8; 3];
    for j in y..y + h {
        for &v in new.row(x, j, w) {
            if gray(v) {
                return None;
            }
            for ((a, b), s) in low.iter_mut().zip(&mut high).zip(v.to_le_bytes()) {
                *a = (*a).min(s);
                *b = (*b).max(s);
            }
        }
    }
    let mut result = [0; 3];
    for ((a, b), c) in low.into_iter().zip(high).zip(&mut result) {
        if b - a > 2 * LIMIT {
            return None;
        }
        *c = a + (b - a) / 2;
    }
    Some(result)
}

pub(super) fn encode(old: &Screen, new: &Screen) -> Option<Vec<u8>> {
    let Visible { motion: m, exclude } = Visible::detect(old, new)?;
    if m.dx == 0 || m.dy != 0 {
        return None;
    }
    let d = u16::try_from(m.dx.unsigned_abs()).ok()?;
    let sx = m.x + if m.dx < 0 { d } else { 0 };
    let tx = m.x + if m.dx > 0 { d } else { 0 };
    let width = m.width.checked_sub(d)?;
    let gap = if m.dx < 0 { tx + width } else { m.x };
    if d > 64 {
        return None;
    }
    let (l, t, r, b) = exclude.map_or((0, 0, 0, 0), |a| (a.left, a.top, a.right, a.bottom));
    let mut out = Vec::new();
    for v in [sx, tx, m.y, width, m.height, l, t, r, b] {
        out.extend(v.to_le_bytes())
    }

    // Each column of the uncovered strip has an optional contiguous
    // background prefix. Group adjacent columns sharing the same edge.
    let bottom = m.y + m.height;
    let mut left = m.x + m.width;
    let mut top = bottom;
    let (mut right, mut end) = (0, 0);
    let mut residual = |x: u16, y: u16| {
        left = left.min(x);
        top = top.min(y);
        right = right.max(x + 1);
        end = end.max(y + 1);
    };
    let mut start = gap;
    let mut edge = m.y;
    for i in 0..=d {
        let x = gap + i;
        let mut stop = m.y;
        if i < d {
            for y in m.y..bottom {
                let curr = *new.row(x, y, 1).first()?;
                if old.row(x, y, 1) == new.row(x, y, 1) {
                    continue;
                }
                if y == stop && !gray(curr) {
                    stop += 1
                } else {
                    residual(x, y)
                }
            }
        }
        if i > 0 && (stop != edge || i == d) {
            out.push(u8::try_from(x - start).ok()?);
            out.extend((edge - m.y).to_le_bytes());
            for y in (m.y..edge).step_by(usize::from(STEP)) {
                for a in (start..x).step_by(usize::from(STEP)) {
                    out.extend(patch(new, a, y, (x - a).min(STEP), (edge - y).min(STEP))?);
                }
            }
            start = x;
        }
        edge = stop;
    }
    for y in t..b {
        let a = old.row(l, y, r - l);
        let z = new.row(l, y, r - l);
        if a == z {
            continue;
        }
        for (x, (u, v)) in (l..r).zip(a.iter().zip(z)) {
            if u != v {
                residual(x, y)
            }
        }
    }
    if left < right {
        let rect = (left, top, right - left, end - top);
        let bytes = if (top..end).all(|j| {
            new.row(left, j, right - left)
                .iter()
                .all(|&v| v == 0xffffff)
        }) {
            [left, top, right - left, end - top]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect()
        } else {
            tile::pack_strip(new.width(), new.height(), new.pixels(), rect)?
        };
        out.extend(u16::try_from(bytes.len()).ok()?.to_le_bytes());
        out.extend(bytes);
    } else {
        out.extend(0u16.to_le_bytes())
    }
    Some(out)
}
fn word(input: &mut &[u8]) -> Option<u16> {
    let (v, rest) = input.split_first_chunk::<2>()?;
    *input = rest;
    Some(u16::from_le_bytes(*v))
}
pub(super) fn apply(old: &Screen, mut data: &[u8]) -> Option<Screen> {
    let (width, height) = (old.width(), old.height());
    let sx = word(&mut data)?;
    let tx = word(&mut data)?;
    let y = word(&mut data)?;
    let w = word(&mut data)?;
    let h = word(&mut data)?;
    let l = word(&mut data)?;
    let t = word(&mut data)?;
    let r = word(&mut data)?;
    let b = word(&mut data)?;
    let right = tx.checked_add(w)?;
    let bottom = y.checked_add(h)?;
    let d = tx.abs_diff(sx);
    if w == 0
        || h == 0
        || sx.checked_add(w)? > width
        || right > width
        || bottom > height
        || !(1..=64).contains(&d)
    {
        return None;
    }
    if (l, t, r, b) != (0, 0, 0, 0)
        && (l < tx || r > right || t < y || b > bottom || t >= b || l >= r)
    {
        return None;
    }
    let mut px = old.pixels().to_vec();
    let off = |x: u16, j: u16| usize::from(j) * usize::from(width) + usize::from(x);
    for j in y..bottom {
        let mut copy = |a: u16, z: u16| -> Option<()> {
            px.get_mut(off(a, j)..off(z, j))?
                .copy_from_slice(old.row(sx + (a - tx), j, z - a));
            Some(())
        };
        if (t..b).contains(&j) {
            copy(tx, l)?;
            copy(r, right)?
        } else {
            copy(tx, right)?
        }
    }
    let mut x = if sx < tx { sx } else { right };
    let end = x.checked_add(d)?;
    while x < end {
        let (&n, tail) = data.split_first()?;
        let next = x.checked_add(u16::from(n))?;
        data = tail;
        let edge = y.checked_add(word(&mut data)?)?;
        if n == 0 || next > end || edge > bottom {
            return None;
        }
        for j in (y..edge).step_by(usize::from(STEP)) {
            for a in (x..next).step_by(usize::from(STEP)) {
                let (&[blue, green, red], tail) = data.split_first_chunk::<3>()?;
                data = tail;
                for row in j..edge.min(j.saturating_add(STEP)) {
                    px.get_mut(off(a, row)..off(next.min(a.saturating_add(STEP)), row))?
                        .fill(u32::from_le_bytes([blue, green, red, 0]));
                }
            }
        }
        x = next;
    }
    let n = usize::from(word(&mut data)?);
    if data.len() != n {
        return None;
    }
    if n > 0 {
        let (a, c, sw, sh) = if n == 8 {
            (
                word(&mut data)?,
                word(&mut data)?,
                word(&mut data)?,
                word(&mut data)?,
            )
        } else {
            tile::rect(data).ok()?
        };
        if a < tx.min(sx)
            || a.checked_add(sw)? > tx.max(sx) + w
            || c < y
            || c.checked_add(sh)? > bottom
        {
            return None;
        }
        if n == 8 {
            for row in c..c + sh {
                px.get_mut(off(a, row)..off(a + sw, row))?.fill(0xffffff);
            }
        } else {
            tile::apply(data, 0, width, height, &mut px).ok()?;
        }
    }
    Screen::from_pixels(width, height, px).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::content::{Action, RealisticDesktop};

    #[test]
    fn moving_after_scroll_preserves_gray_text_and_bounds_color_error() {
        let mut d = RealisticDesktop::new(1440, 900, 1).unwrap();
        for _ in 0..6 {
            d.step(Action::Scrolling).unwrap();
        }
        for (count, budget) in [(1, 664), (2, 881), (2, 755), (1, 664)] {
            let before = d.screen().clone();
            for _ in 0..count {
                d.step(Action::Dragging).unwrap();
            }
            let current = d.screen();
            let mut data = encode(&before, current).unwrap();
            assert!(data.len() <= budget);
            let after = apply(&before, &data).unwrap();
            for (&src, &out) in current.pixels().iter().zip(after.pixels()) {
                if gray(src) {
                    assert_eq!(src, out);
                }
                assert!(src
                    .to_le_bytes()
                    .into_iter()
                    .zip(out.to_le_bytes())
                    .all(|(a, b)| a.abs_diff(b) <= LIMIT));
            }
            data.pop();
            assert!(apply(&before, &data).is_none());
        }
    }

    #[test]
    fn color_blocks_reject_text_and_out_of_tolerance_pixels() {
        let mut screen = Screen::new(16, 16, 0x102080);
        screen.fill(3, 7, 1, 1, 0x102095);
        assert!(patch(&screen, 0, 0, 16, 16).is_none());
        screen.fill(0, 0, 16, 16, 0x808081);
        screen.fill(4, 9, 1, 1, 0x808080);
        assert!(patch(&screen, 0, 0, 16, 16).is_none());
    }
}
