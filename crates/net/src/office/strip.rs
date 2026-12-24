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
    encode_with_budget(old, new, None, false)
}

/// Encode additional exact source pixels only in the original strip budget.
/// The sender's old screen can be sharper than the receiver's H.264 anchor.
/// Pixel equality at the sender alone therefore cannot guarantee a clean gap.
pub(super) fn encode_exposed(old: &Screen, new: &Screen, max_len: usize) -> Option<Vec<u8>> {
    encode_with_budget(
        old,
        new,
        Some(max_len.min(usize::from(u16::MAX) - 1)),
        false,
    )
}

#[cfg(feature = "h264-plan-repair")]
pub(super) fn encode_preview(old: &Screen, new: &Screen, room: usize) -> Option<Vec<u8>> {
    encode_with_budget(old, new, Some(room), true)
}

fn encode_with_budget(
    old: &Screen,
    new: &Screen,
    budget: Option<usize>,
    preview: bool,
) -> Option<Vec<u8>> {
    let Visible { motion: m, exclude } = Visible::detect(old, new)?;
    if m.dx != 0 || m.dy == 0 {
        return None;
    }
    let d = u16::try_from(m.dy.unsigned_abs()).ok()?;
    let sy = m.y + if m.dy < 0 { d } else { 0 };
    let ty = m.y + if m.dy > 0 { d } else { 0 };
    let h = m.height.checked_sub(d)?;
    let mut out = Vec::new();
    let (l, mut t, r, b) = exclude.map_or((0, 0, 0, 0), |a| (a.left, a.top, a.right, a.bottom));
    const HEADER: usize = 9 * 2 + 1;
    let y = if m.dy < 0 { ty + h } else { m.y };
    // Visible::detect verifies every overlapping pixel outside the exclusion.
    // Both remaining regions are initially left in place. Encode their
    // differences from the unshifted surface, including any new white gaps.
    let gap = (m.x, y, m.width, d);
    let occlusion = exclude.map(|_| (l, t, r - l, b - t));
    let tight = bounds(old, new, gap);
    let hidden = occlusion.and_then(|rect| bounds(old, new, rect));
    let mut strip = correction(new, tight)?;
    let mut cover = correction(new, hidden)?;
    if let Some(cap) = budget {
        let space = cap.checked_sub(HEADER)?;
        // Preserve all mandatory differences. A larger rectangle is always a
        // superset of the old correction, and fits together with the other one.
        expand(
            new,
            gap,
            tight,
            space.saturating_sub(cover.len()),
            &mut strip,
        );
        if let Some(rect) = occlusion {
            expand(
                new,
                rect,
                hidden,
                space.saturating_sub(strip.len()),
                &mut cover,
            );
        }
        if let (Some((x, y, w, h)), Some((a, c, sw, sh))) = (occlusion, hidden) {
            // Spend only preview headroom on a larger exact correction
            // along the leading edge of the occluder. Extend the exclusion
            // with it so the decoder never scrolls uncovered source pixels.
            if preview && a == x && sw == w && c == y && h >= sh {
                for extra in [256, 128, 64, 32, 16, 8] {
                    let Some(top) = y.checked_sub(extra).filter(|v| *v >= ty) else {
                        continue;
                    };
                    let rect = (x, top, w, sh + extra);
                    if let Some(patch) =
                        correction(new, Some(rect)).filter(|p| p.len() + strip.len() <= space)
                    {
                        t = top;
                        cover = patch;
                        break;
                    }
                }
            }
        }
        if strip.len() + cover.len() > space {
            return None;
        }
    }
    for v in [m.x, sy, ty, m.width, h, l, t, r, b] {
        out.extend(v.to_le_bytes())
    }
    out.push(u8::from(!strip.is_empty()) + u8::from(!cover.is_empty()));
    out.extend(strip);
    out.extend(cover);
    Some(out)
}

fn expand(new: &Screen, full: Rect, tight: Option<Rect>, room: usize, packet: &mut Vec<u8>) {
    if room < 14 || tight == Some(full) {
        return;
    }
    // A full-width band may exceed the tile codec's area limit. Retain its
    // changed columns and extend them vertically through the whitespace.
    let columns = tight.map(|(x, _, w, _)| (x, full.1, w, full.3));
    let alternate = columns.filter(|r| *r != full && Some(*r) != tight);
    for rect in [Some(full), alternate].into_iter().flatten() {
        if let Some(candidate) = correction(new, Some(rect)).filter(|bytes| bytes.len() <= room) {
            *packet = candidate;
            break;
        }
    }
}

fn correction(new: &Screen, area: Option<Rect>) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if let Some(rect) = area {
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
    fn an_unchanged_margin_in_the_new_gap_replaces_lossy_reference_pixels() {
        let mut old = Screen::new(48, 20, 0xffffff);
        for y in 0..16 {
            old.fill(0, y, 48, 1, u32::from(y) * 0x010101);
        }
        old.fill(8, 16, 10, 4, 0);
        let mut new = Screen::new(48, 20, 0xffffff);
        for y in 0..16 {
            new.row_mut(0, y, 48).copy_from_slice(old.row(0, y + 4, 48));
        }
        let mut lossy = old.clone();
        lossy.fill(0, 16, 8, 4, 0xeeeeee);
        let legacy = encode(&old, &new).unwrap();
        let full = encode_exposed(&old, &new, legacy.len()).unwrap();
        assert_eq!(full.len(), legacy.len());
        assert!(encode_exposed(&old, &new, full.len() - 1).is_none());
        let old_view = apply(&lossy, &legacy).unwrap();
        let view = apply(&lossy, &full).unwrap();
        for y in 16..20 {
            assert_ne!(old_view.row(0, y, 48), new.row(0, y, 48));
            assert_eq!(view.row(0, y, 48), new.row(0, y, 48));
        }
    }

    #[test]
    fn extra_corrections_do_not_displace_required_pixels_or_exceed_the_budget() {
        let mut desk = crate::content::RealisticDesktop::new(1440, 900, 1).unwrap();
        for step in [1, 3, 2] {
            let old = desk.screen().clone();
            for _ in 0..step {
                desk.step(crate::content::Action::Scrolling).unwrap();
            }
            let new = desk.screen();
            let legacy = encode(&old, new).unwrap();
            let mut lossy = old.clone();
            lossy.fill(0, 0, old.width(), old.height(), 0xdddddd);
            let reference = apply(&lossy, &legacy).unwrap();
            for cap in [legacy.len(), 2048] {
                let payload = encode_exposed(&old, new, cap).unwrap();
                assert!(payload.len() <= cap);
                assert_eq!(apply(&old, &payload).unwrap().diff(new), 0);
                let view = apply(&lossy, &payload).unwrap();
                assert!(view
                    .pixels()
                    .iter()
                    .zip(reference.pixels())
                    .zip(new.pixels())
                    .all(|((got, before), source)| got == before || got == source));
            }
        }
    }

    #[cfg(feature = "h264-plan-repair")]
    #[test]
    fn preview_requires_the_displayed_base_and_complete_corrections() {
        use super::super::delta::draw_scroll;
        let mut desk = crate::content::RealisticDesktop::new(1440, 900, 1).unwrap();
        let old = desk.screen().clone();
        for _ in 0..2 {
            desk.step(crate::content::Action::Scrolling).unwrap();
        }
        let bytes = encode_preview(&old, desk.screen(), 1100).unwrap();
        assert!(bytes.len() <= 1100);
        let mut body = 9u32.to_le_bytes().to_vec();
        body.extend(bytes);
        assert!(draw_scroll(8, &old, &body).is_none());
        assert_eq!(draw_scroll(9, &old, &body).unwrap().diff(desk.screen()), 0);
        body.pop();
        assert!(draw_scroll(9, &old, &body).is_none());
        assert!(encode_preview(&old, desk.screen(), 1).is_none());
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
