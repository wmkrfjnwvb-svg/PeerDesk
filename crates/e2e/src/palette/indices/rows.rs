//! 仅供显式启用的首图实验。复用旧区间编码器，块可复制同一图像的上一行。
//! 默认为旧流。试编只有严格更短才采用，旧读端会拒绝 ROWS 标识。
use super::{area, checksum, Decoder, Encoder, Model, BLOCK, CONTEXT_BITS};

const ROWS: u8 = 0x30;
const EMPTY: u8 = 0;
const NEW: u8 = 1;
const COPY: u8 = 2;

struct Context {
    flags: [Model; 64],
    above: Vec<u8>,
    recent: usize,
    colors: Vec<Model>,
}

impl Context {
    fn new(w: usize, max: u8) -> Self {
        Self {
            flags: [Model::new(COPY); 64],
            above: vec![0; w.div_ceil(BLOCK)],
            recent: 0,
            colors: vec![Model::new(max); 1 << CONTEXT_BITS],
        }
    }

    // 前两个块的模式及上方块的模式。
    fn flag(&mut self, j: usize) -> Option<&mut Model> {
        self.flags
            .get_mut(self.recent * 4 + usize::from(*self.above.get(j)?))
    }

    fn advance(&mut self, j: usize, kind: u8) -> Option<()> {
        self.recent = (self.recent * 4 + usize::from(kind)) & 15;
        *self.above.get_mut(j)? = kind;
        Some(())
    }

    // 本行左四点和上一行左、中、右三点，每点四位。边界补零。
    fn color(&mut self, left: u16, prev: &[u8], x: usize) -> Option<&mut Model> {
        let at = |i| u64::from(prev.get(i).copied().unwrap_or(0));
        let key = (u64::from(left) << 12)
            | (x.checked_sub(1).map_or(0, at) << 8)
            | (at(x) << 4)
            | at(x + 1);
        let hash = key.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.colors
            .get_mut(usize::try_from(hash >> (64 - CONTEXT_BITS)).ok()?)
    }
}

fn mode(block: &[u8], prev: &[u8], x: usize) -> u8 {
    if prev.get(x..x + block.len()) == Some(block) {
        COPY
    } else if [0; BLOCK].starts_with(block) {
        EMPTY
    } else {
        NEW
    }
}

fn suffix(block: &[u8]) -> u16 {
    block
        .iter()
        .rev()
        .take(4)
        .rev()
        .fold(0, |left, &v| (left << 4) | u16::from(v))
}

pub(crate) fn compress_rows(indices: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let baseline = super::compress(indices, width, height)?;
    if height == 1 || baseline.len() <= 9 {
        return Some(baseline);
    }
    let max = *indices.iter().max()?;
    let mut ctx = Context::new(width, max);
    let mut out = Encoder {
        low: 0,
        range: u32::MAX,
        bytes: vec![ROWS + max],
    };
    let mut prev: &[u8] = &[];
    for row in indices.chunks_exact(width) {
        let mut left = 0;
        for (j, block) in row.chunks(BLOCK).enumerate() {
            let start = j * BLOCK;
            let kind = mode(block, prev, start);
            out.put(ctx.flag(j)?, kind)?;
            ctx.advance(j, kind)?;
            if kind == NEW {
                for (dx, &v) in block.iter().enumerate() {
                    out.put(ctx.color(left, prev, start + dx)?, v)?;
                    left = (left << 4) | u16::from(v);
                }
            } else {
                left = suffix(block);
            }
            // 终止区间和 CRC 还要八字节。已输出字节的个数不会减少。
            if out.bytes.len() + 8 >= baseline.len() {
                return Some(baseline);
            }
        }
        prev = row;
    }
    out.bytes.extend_from_slice(&out.low.to_be_bytes());
    out.bytes
        .extend_from_slice(&checksum(width, height, &out.bytes).to_le_bytes());
    Some(out.bytes)
}

pub(crate) fn decompress_rows(data: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let &tag = data.first()?;
    if tag < ROWS {
        return super::decompress(data, width, height);
    }
    let n = area(width, height)?;
    let max = tag - ROWS;
    if max > 8 || height == 1 || data.len() >= n.div_ceil(2) + 5 {
        return None;
    }
    let (body, crc) = data.split_last_chunk::<4>()?;
    if checksum(width, height, body) != u32::from_le_bytes(*crc) {
        return None;
    }
    let (prefix, rest) = body.get(1..)?.split_first_chunk::<4>()?;
    let mut input = Decoder {
        code: u32::from_be_bytes(*prefix),
        range: u32::MAX,
        rest: rest.iter(),
    };
    let mut ctx = Context::new(width, max);
    let mut out = vec![0; n];
    let mut highest = 0;
    let mut prev: &[u8] = &[];
    for row in out.chunks_exact_mut(width) {
        let mut left = 0;
        for (j, block) in row.chunks_mut(BLOCK).enumerate() {
            let start = j * BLOCK;
            let kind = input.get(ctx.flag(j)?)?;
            ctx.advance(j, kind)?;
            match kind {
                NEW => {
                    for (dx, v) in block.iter_mut().enumerate() {
                        *v = input.get(ctx.color(left, prev, start + dx)?)?;
                        left = (left << 4) | u16::from(*v);
                        highest = highest.max(*v);
                    }
                }
                COPY => {
                    block.copy_from_slice(prev.get(start..start + block.len())?);
                    left = suffix(block);
                }
                EMPTY => left = 0,
                _ => return None,
            }
            if mode(block, prev, start) != kind {
                return None;
            }
        }
        prev = row;
    }
    (highest == max && input.code == 0 && input.rest.len() == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn seal(body: &[u8], width: usize, height: usize) -> Vec<u8> {
        let mut data = body.to_vec();
        data.extend_from_slice(&checksum(width, height, body).to_le_bytes());
        data
    }

    #[test]
    fn repeated_rows_use_new_format_only_with_explicit_reader() {
        let w = 193;
        let h = 73;
        let mut data: Vec<_> = (0..w * h)
            .map(|i| u8::try_from((i % w * 13 + i % w / 7) % 9).unwrap())
            .collect();
        *data.get_mut(25 * w + 32).unwrap() = 7;
        data.get_mut(30 * w..31 * w).unwrap().fill(0);
        let baseline = super::super::compress(&data, w, h).unwrap();
        let packet = compress_rows(&data, w, h).unwrap();
        assert!(packet.len() < baseline.len());
        assert!(super::super::decompress(&packet, w, h).is_none());
        assert_eq!(decompress_rows(&baseline, w, h).unwrap(), data);
        assert_eq!(decompress_rows(&packet, w, h).unwrap(), data);
        assert!(decompress_rows(&packet, h, w).is_none());
        for (x, y) in [(0, 1), (1, 0), (usize::MAX, 3), (3840, 2161), (w, h + 1)] {
            assert!(decompress_rows(&packet, x, y).is_none());
            assert!(compress_rows(&data, x, y).is_none());
        }
        for i in 0..packet.len() {
            let mut bad = packet.clone();
            *bad.get_mut(i).unwrap() ^= 1;
            assert!(decompress_rows(&bad, w, h).is_none());
        }
        let (body, _) = packet.split_last_chunk::<4>().unwrap();
        for i in 0..body.len() {
            let short = seal(body.get(..i).unwrap(), w, h);
            assert!(decompress_rows(&short, w, h).is_none());
        }
        let mut padded = body.to_vec();
        padded.push(0);
        assert!(decompress_rows(&seal(&padded, w, h), w, h).is_none());
    }

    #[test]
    fn bad_first_copy_impossible_max_or_forged_range_are_rejected() {
        let (w, h) = (64, 8);
        for body in [
            [ROWS, 0xaa, 0xaa, 0xaa, 0xaa],
            [ROWS + 9, 0, 0, 0, 0],
            [ROWS + 8, 0, 0, 0, 0],
            [ROWS + 1, 0xff, 0xff, 0xff, 0xff],
        ] {
            assert!(decompress_rows(&seal(&body, w, h), w, h).is_none());
        }
        assert!(compress_rows(&[9], 1, 1).is_none());
    }

    #[test]
    fn tiny_odd_and_random_inputs_are_never_larger() {
        let mut seed = 9_u32;
        for w in [1, 3, 31, 32, 33, 70, 127] {
            for h in [1, 2, 3, 63] {
                let mut raw = vec![0; w * h];
                for x in &mut raw {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *x = u8::try_from(seed % 9).unwrap();
                }
                for _ in 0..2 {
                    let baseline = super::super::compress(&raw, w, h).unwrap();
                    let coded = compress_rows(&raw, w, h).unwrap();
                    assert!(coded.len() <= baseline.len());
                    if coded.len() == baseline.len() {
                        assert_eq!(coded, baseline);
                    }
                    assert_eq!(decompress_rows(&coded, w, h).unwrap(), raw);
                    for i in w..raw.len() {
                        *raw.get_mut(i).unwrap() = *raw.get(i % w).unwrap();
                    }
                }
            }
        }
    }
}
