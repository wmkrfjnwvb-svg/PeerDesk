//! Vertical move from the preceding surface, followed by exact corrections
//! for the exposed strip and any occluder. Never changes codec references.
use super::{tile, Screen};
use peerdesk_core::temporal::motion::Visible;

type Rect = (u16, u16, u16, u16);

fn word(input: &mut &[u8]) -> Option<u16> {
    let (v, rest) = input.split_first_chunk::<2>()?;
    *input = rest;
    Some(u16::from_le_bytes(*v))
}

fn bounds(old: &Screen, new: &Screen, (x, y, w, h): Rect) -> Option<Rect> {
    let (mut l, mut t, mut r, mut b) = (x + w, y + h, x, y);
    for line in y..y + h {
        let a = old.row(x, line, w);
        let z = new.row(x, line, w);
        if a == z {
            continue;
        }
        let mut differences = (x..x + w)
            .zip(a.iter().zip(z))
            .filter_map(|(i, (s, d))| (s != d).then_some(i));
        let first = differences.next()?;
        l = l.min(first);
        r = r.max(differences.next_back().unwrap_or(first) + 1);
        t = t.min(line);
        b = line + 1;
    }
    (t < b).then(|| (l, t, r - l, b - t))
}

pub(super) fn encode(old: &Screen, new: &Screen) -> Option<Vec<u8>> {
    let Visible { motion: m, exclude } = Visible::detect(old, new)?;
    if m.dx != 0 || m.dy == 0 {
        return None;
    }
    let d = u16::try_from(m.dy.unsigned_abs()).ok()?;
    let sy = m.y + if m.dy < 0 { d } else { 0 };
    let ty = m.y + if m.dy > 0 { d } else { 0 };
    let h = m.height.checked_sub(d)?;
    let mut out = Vec::new();
    let (l, t, r, b) = exclude.map_or((0, 0, 0, 0), |a| (a.left, a.top, a.right, a.bottom));
    for v in [m.x, sy, ty, m.width, h, l, t, r, b] {
        out.extend(v.to_le_bytes())
    }
    let y = if m.dy < 0 { ty + h } else { m.y };
    // Visible::detect verifies every overlapping pixel outside the exclusion.
    // Both remaining regions are initially left in place. Encode their
    // differences from the unshifted surface, including any new white gaps.
    let mut fixes = [bounds(old, new, (m.x, y, m.width, d)), None];
    if exclude.is_some() {
        fixes[1] = bounds(old, new, (l, t, r - l, b - t))
    }
    out.push(u8::try_from(fixes.iter().flatten().count()).ok()?);
    for rect in fixes.into_iter().flatten() {
        let (x, y, w, h) = rect;
        if let Some(bytes) = tile::pack_strip(new.width(), new.height(), new.pixels(), rect) {
            // The strip already fixes the tile codec, reference and canvas.
            // Retain just the period, rectangle, palette and bitstream.
            let tail = bytes.get(14..)?;
            out.extend(u16::try_from(tail.len() + 1).ok()?.to_le_bytes());
            out.push(*bytes.get(1)?);
            out.extend(tail);
        } else {
            let color = *new.row(x, y, 1).first()?;
            if !(y..y + h).all(|line| new.row(x, line, w).iter().all(|&v| v == color)) {
                return None;
            }
            for v in [0, x, y, w, h] {
                out.extend(v.to_le_bytes())
            }
            out.extend(color.to_le_bytes());
        }
    }
    Some(out)
}

pub(super) fn apply(old: &Screen, mut data: &[u8]) -> Option<Screen> {
    let (width, height) = (old.width(), old.height());
    let x = word(&mut data)?;
    let sy = word(&mut data)?;
    let ty = word(&mut data)?;
    let w = word(&mut data)?;
    let h = word(&mut data)?;
    let l = word(&mut data)?;
    let t = word(&mut data)?;
    let r = word(&mut data)?;
    let b = word(&mut data)?;
    let right = x.checked_add(w)?;
    if w == 0
        || h == 0
        || right > width
        || sy.checked_add(h)? > height
        || ty.checked_add(h)? > height
        || sy == ty
    {
        return None;
    }
    if (l, t, r, b) != (0, 0, 0, 0)
        && (l < x || l >= r || r > right || t < ty || t >= b || b > ty + h)
    {
        return None;
    }
    let (&n, mut input) = data.split_first()?;
    if n > 2 {
        return None;
    }
    let mut pixels = old.pixels().to_vec();
    for j in 0..h {
        let row = ty + j;
        let mut copy = |left: u16, end: u16| -> Option<()> {
            let start = usize::from(row) * usize::from(width) + usize::from(left);
            let len = end - left;
            pixels
                .get_mut(start..start + usize::from(len))?
                .copy_from_slice(old.row(left, sy + j, len));
            Some(())
        };
        if (t..b).contains(&row) {
            copy(x, l)?;
            copy(r, right)?
        } else {
            copy(x, right)?
        }
    }
    let valid = |(a, c, sw, sh): Rect| {
        let gap = if sy < ty { sy } else { ty + h };
        let end = if sy < ty { ty } else { sy + h };
        sw > 0
            && sh > 0
            && a.checked_add(sw)
                .zip(c.checked_add(sh))
                .is_some_and(|(ex, ey)| {
                    (a >= x && ex <= right && c >= gap && ey <= end)
                        || (a >= l && ex <= r && c >= t && ey <= b)
                })
    };
    for _ in 0..n {
        let size = usize::from(word(&mut input)?);
        if size == 0 {
            let a = word(&mut input)?;
            let c = word(&mut input)?;
            let sw = word(&mut input)?;
            let sh = word(&mut input)?;
            let (value, rest) = input.split_first_chunk::<4>()?;
            input = rest;
            if !valid((a, c, sw, sh)) || value.last() != Some(&0) {
                return None;
            }
            for y in c..c + sh {
                let start = usize::from(y) * usize::from(width) + usize::from(a);
                pixels
                    .get_mut(start..start + usize::from(sw))?
                    .fill(u32::from_le_bytes(*value));
            }
        } else {
            let (bytes, rest) = input.split_at_checked(size)?;
            input = rest;
            let (&period, tail) = bytes.split_first()?;
            let mut packet = vec![tile::TAG, period];
            packet.extend(0u64.to_le_bytes());
            packet.extend(width.to_le_bytes());
            packet.extend(height.to_le_bytes());
            packet.extend(tail);
            let bytes = packet.as_slice();
            if !valid(tile::rect(bytes).ok()?) {
                return None;
            }
            tile::apply(bytes, 0, width, height, &mut pixels).ok()?;
        }
    }
    if !input.is_empty() {
        return None;
    }
    Screen::from_pixels(width, height, pixels).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn scrolling_with_occlusion_rebuilds_every_pixel() {
        for step in [1, 2, 3] {
            let mut desk = crate::content::RealisticDesktop::new(1440, 900, 1).unwrap();
            for change in 0..6 / step {
                let old = desk.screen().clone();
                for _ in 0..step {
                    desk.step(crate::content::Action::Scrolling).unwrap();
                }
                let bytes = encode(&old, desk.screen()).unwrap();
                assert!(bytes.len() < 512);
                if step == 3 && change == 0 {
                    // The three-step exposure must fit a 398-byte frame.
                    assert!(bytes.len() + 7 + peerdesk_core::video::FRAME_HEADER_LEN <= 398);
                }
                assert_eq!(apply(&old, &bytes).unwrap().diff(desk.screen()), 0);
            }
        }
    }

    #[test]
    fn blank_exposure_is_explicit_and_truncation_is_rejected() {
        let mut old = Screen::new(48, 20, 0);
        for y in 0..20u16 {
            old.fill(0, y, 48, 1, u32::from(y) * 0x010101);
        }
        for up in [true, false] {
            let mut new = Screen::new(48, 20, 0xffffff);
            for y in 0..16 {
                let (src, dst) = if up { (y + 4, y) } else { (y, y + 4) };
                new.row_mut(0, dst, 48).copy_from_slice(old.row(0, src, 48));
            }
            let mut bytes = encode(&old, &new).unwrap();
            assert_eq!(apply(&old, &bytes), Some(new));
            for n in 0..bytes.len() {
                assert!(apply(&old, bytes.get(..n).unwrap()).is_none());
            }
            bytes.push(0);
            assert!(apply(&old, &bytes).is_none());
        }
    }
}
