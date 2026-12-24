//! Small non-moving edits while a scroll surface is active. Exact RGB only.
use super::Screen;

pub(super) fn encode(old: &Screen, new: &Screen) -> Option<Vec<u8>> {
    let (width, height) = (old.width(), old.height());
    if (width, height) != (new.width(), new.height()) {
        return None;
    }
    let (mut l, mut t, mut r, mut b) = (width, height, 0, 0);
    for y in 0..height {
        let a = old.row(0, y, width);
        let z = new.row(0, y, width);
        if a == z {
            continue;
        }
        t = t.min(y);
        b = y + 1;
        let mut changed = (0..width)
            .zip(a.iter().zip(z))
            .filter_map(|(x, (i, j))| (i != j).then_some(x));
        let left = changed.next()?;
        l = l.min(left);
        r = r.max(changed.next_back().unwrap_or(left) + 1);
    }
    let (w, h) = (r.checked_sub(l)?, b.checked_sub(t)?);
    if w == 0 || h == 0 || u32::from(w) * u32::from(h) > 4096 {
        return None;
    }
    let mut bytes = vec![0];
    for v in [l, t, w, h] {
        bytes.extend(v.to_le_bytes());
    }
    for y in t..b {
        for pixel in new.row(l, y, w) {
            let [b, g, r, _] = pixel.to_le_bytes();
            bytes.extend([b, g, r])
        }
    }
    Some(bytes)
}
pub(super) fn apply(old: &Screen, data: &[u8]) -> Option<Screen> {
    let (&kind, rest) = data.split_first()?;
    let (head, pixels) = rest.split_first_chunk::<8>()?;
    let [x, y, w, h] = head.as_chunks::<2>().0 else {
        return None;
    };
    let (l, t, w, h) = (
        u16::from_le_bytes(*x),
        u16::from_le_bytes(*y),
        u16::from_le_bytes(*w),
        u16::from_le_bytes(*h),
    );
    let b = t.checked_add(h)?;
    if kind != 0
        || w == 0
        || h == 0
        || l.checked_add(w)? > old.width()
        || b > old.height()
        || pixels.len() != usize::from(w) * usize::from(h) * 3
    {
        return None;
    }
    let mut dst = old.clone();
    let mut values = pixels.as_chunks::<3>().0.iter();
    for y in t..b {
        for v in dst.row_mut(l, y, w) {
            let [b, g, r] = *values.next()?;
            *v = u32::from_le_bytes([b, g, r, 0]);
        }
    }
    Some(dst)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    #[test]
    fn tiny_rgb_is_exact_and_checked() {
        let a = Screen::from_pixels(8, 4, vec![0xffffff; 32]).unwrap();
        let mut b = a.clone();
        b.row_mut(6, 3, 2).copy_from_slice(&[0x030201, 0x0908ff]);
        let mut data = encode(&a, &b).unwrap();
        assert!(apply(&a, &data).as_ref() == Some(&b));
        assert!(apply(&a, &data[..data.len() - 1]).is_none());
        data[1] = 7;
        assert!(apply(&a, &data).is_none());
        assert!(encode(&a, &a).is_none());
    }
}
