//! Optional quiet-frame refinement for smooth, non-gray 8x8 patches.
//! Four luma offsets per RGB center. Reject edges and text at the sender.
use super::Screen;
pub(super) const TAG: u8 = 0xb1;
const SIDE: u16 = 8;
fn encode_block(screen: &Screen, x: u16, y: u16) -> Option<Vec<u8>> {
    let rows = || {
        (y..y + SIDE)
            .flat_map(|j| screen.row(x, j, SIDE))
            .map(|p| p.to_le_bytes())
    };
    let mut sums = [0i32; 3];
    for [b, g, r, _] in rows() {
        if r == g && g == b {
            return None;
        }
        for (sum, c) in sums.iter_mut().zip([b, g, r]) {
            *sum += i32::from(c);
        }
    }
    let center = sums.map(|s| u8::try_from((s + 32) / 64).unwrap_or_default());
    let mut bits = 0u128;
    for (i, p) in rows().enumerate() {
        let [b, g, r, _] = p;
        let [cb, cg, cr] = center;
        let b = i32::from(b) - i32::from(cb);
        let g = i32::from(g) - i32::from(cg);
        let r = i32::from(r) - i32::from(cr);
        let luma = 114 * b + 587 * g + 299 * r;
        let code = match luma {
            ..=-2500 => 0,
            -2499..=-1 => 1,
            0..=2499 => 2,
            _ => 3,
        };
        let offset = offset(code)?;
        if [b, g, r].iter().any(|d| (d - offset).abs() > 4) || (luma - 1000 * offset).abs() > 2500 {
            return None;
        }
        bits |= u128::from(code) << (2 * i);
    }
    let mut packet = vec![TAG];
    packet.extend(x.to_le_bytes());
    packet.extend(y.to_le_bytes());
    packet.extend(center);
    packet.extend(bits.to_le_bytes());
    Some(packet)
}
fn offset(code: u8) -> Option<i32> {
    [-4, -1, 1, 4].get(usize::from(code)).copied()
}
pub(super) fn encode(s: &Screen) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();
    for y in (0..s.height() / SIDE).rev() {
        for x in (0..s.width() / SIDE).rev() {
            if let Some(p) = encode_block(s, x * SIDE, y * SIDE) {
                packets.push(p)
            }
        }
    }
    packets
}
pub(super) fn apply(packet: &[u8], width: u16, height: u16, dst: &mut [u32]) -> Option<()> {
    let (&[TAG, a, b, c, d, blue, green, red], raw) = packet.split_first_chunk::<8>()? else {
        return None;
    };
    let (x, y) = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
    let end = y.checked_add(SIDE)?;
    if x.checked_add(SIDE)? > width || end > height {
        return None;
    }
    let mut bits = u128::from_le_bytes(raw.try_into().ok()?);
    for j in y..end {
        let i = usize::from(width) * usize::from(j) + usize::from(x);
        for pixel in dst.get_mut(i..i + usize::from(SIDE))? {
            let delta = offset(u8::try_from(bits & 3).ok()?)?;
            bits >>= 2;
            let [b, g, r] = [blue, green, red]
                .map(|v| u8::try_from((i32::from(v) + delta).clamp(0, 255)).unwrap_or_default());
            *pixel = u32::from_le_bytes([b, g, r, 0]);
        }
    }
    Some(())
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn color_refinement_rejects_text_edges_and_bad_bounds() {
        let mut s = Screen::new(8, 8, 0x134758);
        let p = encode(&s).pop().unwrap();
        let mut result = [0; 64];
        apply(&p, 8, 8, &mut result).unwrap();
        assert!(result.iter().all(|&v| v == 0x144859));
        assert!(apply(&p, 7, 8, &mut result).is_none());
        assert!(apply(&p[..23], 8, 8, &mut result).is_none());
        for value in [0x303030, 0xe03056] {
            s.fill(0, 0, 1, 1, value);
            assert!(encode(&s).is_empty());
        }
    }
}
