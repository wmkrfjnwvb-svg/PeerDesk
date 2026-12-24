//! Optional refinement of a stable scroll surface. A predicted text tile only
//! replaces pixels when the receiver reproduces the exact source luminance.
//! Solid horizontal runs with a constant vertical step need no prediction.
use super::super::Screen;
use super::{apply_inner, rect, Image, Packet, Reader, HEADER};

/// Short packets mainly describe margins. Prefer larger text residuals,
/// then serve background colour from the remaining budget.
pub(in super::super) fn prepare(s: &Screen, tiles: &mut Vec<Packet>) {
    for p in tiles.iter_mut() {
        let _ = p.trim(s);
    }
    tiles.retain(|p| p.bytes.len() > 64);
    tiles.sort_by_key(Packet::detail_density);
    for p in tiles.iter_mut() {
        let _ = p.predict(s);
    }
    ramps(s, tiles);
}

pub(in super::super) fn apply(data: &[u8], width: u16, height: u16, dst: &mut [u32]) -> Option<()> {
    match *data.first()? {
        PREDICT => {
            let (hash, bytes) = data.get(1..)?.split_at_checked(16)?;
            apply_inner(bytes, 1, width, height, dst, Some(hash)).ok()
        }
        RAMP => apply_ramp(data, width, height, dst),
        _ => None,
    }
}

const PREDICT: u8 = 0x73;
const RAMP: u8 = 0x74;
fn ramp(c: [u8; 3], d: i8, j: u16) -> Option<u32> {
    let mut bytes = [0; 4];
    for (x, v) in bytes.iter_mut().zip(c) {
        *x = u8::try_from(i32::from(v) + i32::from(d) * i32::from(j)).ok()?;
    }
    Some(u32::from_le_bytes(bytes))
}
fn apply_ramp(b: &[u8], width: u16, height: u16, dst: &mut [u32]) -> Option<()> {
    let &[RAMP, x1, x2, y1, y2, w1, w2, h1, h2, b, g, r, d] = b else {
        return None;
    };
    let x = u16::from_le_bytes([x1, x2]);
    let y = u16::from_le_bytes([y1, y2]);
    let w = u16::from_le_bytes([w1, w2]);
    let h = u16::from_le_bytes([h1, h2]);
    if x.checked_add(w)? > width || y.checked_add(h)? > height || h == 0 || w == 0 {
        return None;
    }
    // Validate both ends of the progression before writing any pixel.
    if usize::from(width) * usize::from(height) != dst.len() {
        return None;
    }
    ramp([b, g, r], i8::from_le_bytes([d]), h - 1)?;
    for j in 0..h {
        let i = usize::from(y + j) * usize::from(width) + usize::from(x);
        dst.get_mut(i..i + usize::from(w))?
            .fill(ramp([b, g, r], i8::from_le_bytes([d]), j)?);
    }
    Some(())
}
fn ramps(s: &Screen, t: &mut Vec<Packet>) {
    let mut prior = std::collections::BTreeMap::new();
    for y in 0..=s.height() {
        let mut x = 0;
        let mut next = std::collections::BTreeMap::new();
        while y < s.height() && x < s.width() {
            let line = s.row(x, y, s.width() - x);
            let Some(&first) = line.first() else { break };
            let w = u16::try_from(line.iter().take_while(|c| **c == first).count()).unwrap_or(1);
            let [b, g, r, _] = first.to_le_bytes();
            if w >= 96 && !(b == g && g == r) {
                let (start, c, h, d) = prior.remove(&(x, w)).unwrap_or((y, [b, g, r], 0, 0));
                let step = if h == 1 {
                    i8::try_from(i16::from(b) - i16::from(c[0])).unwrap_or(0)
                } else {
                    d
                };
                if ramp(c, step, h) == Some(first) {
                    next.insert((x, w), (start, c, h + 1, step));
                } else {
                    prior.insert((x, w), (start, c, h, d));
                    next.insert((x, w), (y, [b, g, r], 1, 0));
                }
            }
            x += w;
        }
        for ((x, w), (y, c, h, d)) in prior {
            if h < 3 {
                continue;
            }
            if t.len() >= 256 {
                return;
            }
            let mut bytes = vec![RAMP];
            for v in [x, y, w, h] {
                bytes.extend(v.to_le_bytes());
            }
            bytes.extend(c);
            bytes.extend(d.to_le_bytes());
            t.push(Packet {
                #[cfg(test)]
                x,
                #[cfg(test)]
                y,
                w,
                h,
                model_offset: 0,
                bytes,
            });
        }
        prior = next;
    }
}

impl Packet {
    // A broad projection can merge blank lines and clip the top of a
    // neighbouring glyph. Only repack sparse blocks. Stop at a colour boundary.
    fn trim(&mut self, s: &Screen) -> Option<()> {
        let (x, y, w, h) = rect(&self.bytes).ok()?;
        let nonuniform = |j| {
            s.row(x, j, w)
                .first()
                .is_some_and(|c| s.row(x, j, w).iter().any(|v| v != c))
        };
        let bottom = (y..y + h).rev().find(|&j| nonuniform(j))? + 1;
        let mut top = (y..bottom).find(|&j| nonuniform(j))?;
        if bottom - top >= h / 2 {
            return None;
        }
        let gray = |j| s.row(x, j, w).iter().all(|c| *c == (*c & 255) * 0x10101);
        for row in (top.saturating_sub(16)..top).rev().take_while(|&j| gray(j)) {
            if nonuniform(row) {
                top = row;
            }
        }
        let img = Image {
            source: 1,
            width: s.width(),
            height: s.height(),
            px: s.pixels(),
        };
        *self = img.pack((x, top, w, bottom - top))?;
        Some(())
    }
    // Keep the palette, neighbour model and corrections. The two outer
    // columns supply context only. They are neither hashed nor overwritten.
    fn predict(&mut self, s: &Screen) -> Option<()> {
        let (x, y, w, h) = rect(&self.bytes).ok()?;
        let (head, input) = self.bytes.split_first_chunk::<HEADER>()?;
        let p = usize::from(head[1] & 0x7f);
        let input = input.get(self.model_offset / 8..)?;
        let mut rd = Reader {
            input,
            buf: 0,
            count: 0,
        };
        rd.take(self.model_offset % 8).ok()?;
        let src = (y..y + h)
            .flat_map(|j| s.row(x + 1, j, w - 2).iter().map(|v| v.to_le_bytes()[0]))
            .collect::<Vec<_>>();
        let mut data = vec![PREDICT];
        data.extend(peerdesk_core::kv::content_hash(&src).as_bytes());
        data.extend(head);
        for _ in 0..p {
            data.push(u8::try_from(rd.take(8).ok()?).ok()?);
        }
        data.extend(rd.input);
        if data.len() < self.bytes.len() {
            self.bytes = data;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn prediction_is_atomic_and_keeps_context_columns() {
        let mut screen = Screen::new(96, 32, 0xffffff);
        for x in (3..96).step_by(6) {
            screen.fill(x, 0, 1, 32, 0x121212);
        }
        let mut tile = Image {
            source: 1,
            width: 96,
            height: 32,
            px: screen.pixels(),
        }
        .pack((0, 0, 96, 32))
        .unwrap();
        tile.predict(&screen).unwrap();
        assert_eq!(tile.bytes.first(), Some(&PREDICT));
        let mut wrong = vec![0xcccccc; 96 * 32];
        let before = wrong.clone();
        apply(&tile.bytes, 96, 32, &mut wrong).unwrap();
        assert_eq!(wrong, before);
        let mut dst: Vec<_> = screen.pixels().iter().map(|&c| c - 0x010101).collect();
        apply(&tile.bytes, 96, 32, &mut dst).unwrap();
        for (i, (got, want)) in dst.iter().zip(screen.pixels()).enumerate() {
            if matches!(i % 96, 0 | 95) {
                assert_eq!(*got, *want - 0x010101);
            } else {
                assert_eq!(got, want);
            }
        }
        tile.bytes.pop();
        assert!(apply(&tile.bytes, 96, 32, &mut dst).is_none());
    }

    #[test]
    fn exact_colour_runs_reach_the_bottom_and_reject_overflow_before_writing() {
        let mut screen = Screen::new(120, 10, 0);
        for y in 0..10 {
            screen.fill(0, y, 120, 1, 0x553311 - u32::from(y) * 0x010101);
        }
        let mut tiles = Vec::new();
        ramps(&screen, &mut tiles);
        let mut bytes = tiles.pop().unwrap().bytes;
        let mut dst = vec![0; 1200];
        apply(&bytes, 120, 10, &mut dst).unwrap();
        assert_eq!(dst, screen.pixels());
        *bytes.last_mut().unwrap() = 127;
        assert!(apply(&bytes, 120, 10, &mut dst).is_none());
        assert_eq!(dst, screen.pixels());
        assert!(apply(&bytes, 119, 10, &mut dst).is_none());
    }
}
