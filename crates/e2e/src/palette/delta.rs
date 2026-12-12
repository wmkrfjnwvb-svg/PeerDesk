//! 按水平块引用上一幅索引图。偏移以源行减目标行表示。
//! 格式为 i32 偏移、u32 模式流字节数、模式流、可选新索引流、引用校验，均小端。
use super::indices;

const BLOCK: usize = 32;
const SAME: u8 = 0;
const SCROLL: u8 = 1;
const CLEAR: u8 = 2;
const NEW: u8 = 3;

fn blocks(pixels: &[u8], width: usize) -> impl Iterator<Item = &[u8]> + Clone {
    pixels.chunks_exact(width).flat_map(|row| row.chunks(BLOCK))
}

fn shifted(previous: &[u8], w: usize, i: usize, dy: i32) -> Option<&[u8]> {
    let cols = w.div_ceil(BLOCK);
    let y = (i / cols).checked_add_signed(dy as isize)?;
    if y >= previous.len() / w {
        return None;
    }
    let x = i % cols * BLOCK;
    let start = y * w + x;
    previous.get(start..start + BLOCK.min(w - x))
}

// 固定小端八字节一组。奇数乘和旋转均可逆，单个字变化一定会传到最终指纹。
// 用于快速查找与发现引用错误，不提供身份认证。
fn fingerprint(seed: u64, data: &[u8]) -> u64 {
    let mix = |v: u64, word: u64| {
        (v ^ word)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(27)
    };
    let (words, tail) = data.as_chunks::<8>();
    let hash = words
        .iter()
        .fold(seed, |v, word| mix(v, u64::from_le_bytes(*word)));
    tail.iter().fold(hash, |v, &b| mix(v, u64::from(b)))
}

// 仅对发生变化的非空块在同列查找一个候选。哈希冲突可能漏报，不能造成错误复制。
fn motion(previous: &[u8], current: &[u8], w: usize, h: usize) -> Option<i32> {
    if h <= 1 || h > usize::from(u16::MAX) {
        return Some(0);
    }
    let cols = w.div_ceil(BLOCK);
    const SLOTS: usize = 1 << 15;
    let mut rows = vec![u16::MAX; SLOTS];
    let mut votes = vec![0u32; 2 * h];
    let mut best = h;
    let mut peak = 0;
    let changed = blocks(previous, w)
        .zip(blocks(current, w))
        .enumerate()
        .filter(|(_, (a, b))| a != b);
    let slot = |i: usize, block: &[u8]| {
        let hash = fingerprint((i % cols) as u64, block);
        usize::try_from(hash % SLOTS as u64).ok()
    };
    for (i, (old, _)) in changed.clone() {
        if ![0; BLOCK].starts_with(old) {
            *rows.get_mut(slot(i, old)?)? = u16::try_from(i / cols).ok()?;
        }
    }
    for (i, (_, now)) in changed {
        if [0; BLOCK].starts_with(now) {
            continue;
        }
        let y = usize::from(*rows.get(slot(i, now)?)?);
        if y >= h {
            continue;
        }
        let bin = h + y - i / cols;
        let dy = i32::try_from(bin).ok()? - i32::try_from(h).ok()?;
        if shifted(previous, w, i, dy) == Some(now) {
            let count = votes.get_mut(bin)?;
            *count += 1;
            if *count > peak {
                best = bin;
                peak = *count;
            }
        }
    }
    Some(i32::try_from(best).ok()? - i32::try_from(h).ok()?)
}

fn tag(previous: &[u8], body: &[u8], w: usize, h: usize) -> u64 {
    fingerprint(u64::from(indices::checksum(w, h, body)), previous)
}

pub(super) fn compress(
    previous: &[u8],
    current: &[u8],
    width: usize,
    height: usize,
) -> Option<Vec<u8>> {
    let n = indices::area(width, height)?;
    if previous.len() != n
        || current.len() != n
        || *previous.iter().max()? > 8
        || *current.iter().max()? > 8
    {
        return None;
    }
    let dy = motion(previous, current, width, height)?;
    let cols = width.div_ceil(BLOCK);
    let mut modes = Vec::with_capacity(cols * height);
    let mut new = Vec::new();
    for (i, (old, now)) in blocks(previous, width)
        .zip(blocks(current, width))
        .enumerate()
    {
        // 空白和重复区域可能同时匹配两种引用，延续已有的滚动段。
        let scroll = dy != 0 && shifted(previous, width, i, dy) == Some(now);
        modes.push(if scroll && (old != now || modes.last() == Some(&SCROLL)) {
            SCROLL
        } else if old == now {
            SAME
        } else if [0; BLOCK].starts_with(now) {
            CLEAR
        } else {
            new.extend_from_slice(now);
            NEW
        });
    }
    let map = indices::compress(&modes, cols, height)?;
    let mut out = dy.to_le_bytes().to_vec();
    out.extend_from_slice(&u32::try_from(map.len()).ok()?.to_le_bytes());
    out.extend(map);
    if !new.is_empty() {
        out.extend(indices::compress(&new, new.len(), 1)?);
    }
    out.extend_from_slice(&tag(previous, &out, width, height).to_le_bytes());
    Some(out)
}

pub(super) fn decompress(
    previous: &[u8],
    data: &[u8],
    width: usize,
    height: usize,
) -> Option<Vec<u8>> {
    let n = indices::area(width, height)?;
    let cols = width.div_ceil(BLOCK);
    // 两段索引流上界为每两项一个字节，另有各五字节封装和十六字节差分头尾。
    if previous.len() != n
        || data.len() > 26 + (cols * height).div_ceil(2) + n.div_ceil(2)
        || *previous.iter().max()? > 8
    {
        return None;
    }
    let (body, check) = data.split_last_chunk::<8>()?;
    let (offset, rest) = body.split_first_chunk::<4>()?;
    let (length, payload) = rest.split_first_chunk::<4>()?;
    let dy = i32::from_le_bytes(*offset);
    let (map, literals) =
        payload.split_at_checked(usize::try_from(u32::from_le_bytes(*length)).ok()?)?;
    if usize::try_from(dy.unsigned_abs()).ok()? >= height
        || u64::from_le_bytes(*check) != tag(previous, body, width, height)
    {
        return None;
    }
    let modes = indices::decompress(map, cols, height)?;
    if modes.contains(&SCROLL) != (dy != 0) {
        return None;
    }
    let count = modes
        .iter()
        .zip(blocks(previous, width))
        .filter(|(m, _)| **m == NEW)
        .map(|(_, block)| block.len())
        .sum::<usize>();
    let values = if count == 0 && literals.is_empty() {
        Vec::new()
    } else {
        indices::decompress(literals, count, 1)?
    };
    let mut remaining = values.as_slice();
    let mut out = Vec::with_capacity(n);
    for (i, (m, old)) in modes.into_iter().zip(blocks(previous, width)).enumerate() {
        match m {
            SAME => out.extend_from_slice(old),
            SCROLL => out.extend_from_slice(shifted(previous, width, i, dy)?),
            CLEAR => out.resize(out.len() + old.len(), 0),
            NEW => {
                let (block, rest) = remaining.split_at_checked(old.len())?;
                out.extend_from_slice(block);
                remaining = rest;
            }
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn noise(n: usize) -> Vec<u8> {
        let mut s = 17u32;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                u8::try_from(s % 9).unwrap()
            })
            .collect()
    }

    #[test]
    fn local_scroll_in_both_directions_with_an_overlay() {
        let (w, h) = (433, 91);
        let old = noise(w * h);
        for dy in [-13i32, 17] {
            let mut now = old.clone();
            for y in 20..70usize {
                let src = y.checked_add_signed(dy as isize).unwrap();
                now.get_mut(y * w + 57..y * w + 352)
                    .unwrap()
                    .copy_from_slice(old.get(src * w + 57..src * w + 352).unwrap());
            }
            now.get_mut(42 * w..42 * w + 63).unwrap().fill(0);
            let bytes = compress(&old, &now, w, h).unwrap();
            assert_eq!(bytes.get(..4), Some(dy.to_le_bytes().as_slice()));
            assert_eq!(decompress(&old, &bytes, w, h).unwrap(), now);
            assert!(bytes.len() < indices::compress(&now, w, h).unwrap().len() / 3);
        }
    }

    #[test]
    fn arbitrary_pairs_including_narrow_and_partial_blocks() {
        for w in [1, 7, 31, 32, 33, 127] {
            let h = 31;
            let mut now = noise(w * h);
            let old = now.clone();
            for _ in 0..3 {
                let bytes = compress(&old, &now, w, h).unwrap();
                assert_eq!(decompress(&old, &bytes, w, h).unwrap(), now);
                now.reverse();
                for v in &mut now {
                    *v = (*v + 1) % 9;
                }
            }
        }
    }

    #[test]
    fn bad_dimensions_indices_references_and_mutations() {
        let old = noise(65 * 8);
        let current = vec![0; old.len()];
        let bytes = compress(&old, &current, 65, 8).unwrap();
        assert!(decompress(&current, &bytes, 65, 8).is_none());
        for (w, h) in [(0, 8), (65, 0), (8, 65), (usize::MAX, 4)] {
            assert!(decompress(&old, &bytes, w, h).is_none());
        }
        assert!(compress(&old, &current, 65, 7).is_none());
        assert!(compress(&[9], &[0], 1, 1).is_none());
        assert!(compress(&[0], &[9], 1, 1).is_none());
        for i in 0..bytes.len() {
            assert!(decompress(&old, bytes.get(..i).unwrap(), 65, 8).is_none());
            let mut bad = bytes.clone();
            *bad.get_mut(i).unwrap() ^= 1;
            assert!(decompress(&old, &bad, 65, 8).is_none());
        }
        let mut extra = bytes;
        extra.push(0);
        assert!(decompress(&old, &extra, 65, 8).is_none());
    }

    #[test]
    fn valid_checksums_do_not_authorize_out_of_bounds_copy_or_invalid_modes() {
        let old = [1, 2, 3];
        for (dy, modes) in [
            (i32::MIN, [SAME, SCROLL, SAME]),
            (i32::MAX, [SAME, SCROLL, SAME]),
            (1, [SAME, SAME, SCROLL]),
            (-1, [SCROLL, SAME, SAME]),
            (1, [SAME, SAME, SAME]),
            (0, [SCROLL, SAME, SAME]),
            (0, [SAME, 4, SAME]),
            (0, [SAME, NEW, SAME]),
        ] {
            let coded = indices::compress(&modes, 1, 3).unwrap();
            let mut packet = dy.to_le_bytes().to_vec();
            packet.extend_from_slice(&u32::try_from(coded.len()).unwrap().to_le_bytes());
            packet.extend(coded);
            packet.extend_from_slice(&tag(&old, &packet, 1, 3).to_le_bytes());
            assert!(decompress(&old, &packet, 1, 3).is_none());
        }
    }

    #[test]
    fn reference_check_includes_tail_even_when_nothing_is_copied() {
        let old = noise(35);
        let packet = compress(&old, &[0; 35], 7, 5).unwrap();
        for i in 0..old.len() {
            let mut wrong = old.clone();
            let v = wrong.get_mut(i).unwrap();
            *v = (*v + 1) % 9;
            assert!(decompress(&wrong, &packet, 7, 5).is_none());
        }
    }

    #[test]
    fn tall_strips_can_fall_back_to_no_motion_search() {
        let h = usize::from(u16::MAX) + 1;
        let old = vec![0; h];
        let mut current = old.clone();
        *current.last_mut().unwrap() = 8;
        let data = compress(&old, &current, 1, h).unwrap();
        assert_eq!(decompress(&old, &data, 1, h).unwrap(), current);
    }
}
