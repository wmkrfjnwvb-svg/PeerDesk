//! 逐行的小色表索引。0 表示背景，1..=8 表示调用方色表中的颜色。
//! 尺寸由外层提供。首字节标识格式及最大索引，末四字节为尺寸和正文的 CRC32。

#[path = "indices/rows.rs"]
pub(super) mod rows;

const MAX_PIXELS: usize = 3840 * 2160;
const BLOCK: usize = 32;
const CONTEXT_BITS: u32 = 14;
const PACKED: u8 = 0x20;
const RANGE: u8 = 0x10;
const RENORM: u32 = 1 << 24;
const STEP: u16 = 24;

pub(super) fn area(width: usize, height: usize) -> Option<usize> {
    width
        .checked_mul(height)
        .filter(|&n| (1..=MAX_PIXELS).contains(&n))
}

#[derive(Clone, Copy)]
struct Model {
    freq: [u16; 9],
    total: u16,
}

impl Model {
    fn new(max: u8) -> Self {
        let mut freq = [0; 9];
        for count in freq.iter_mut().take(usize::from(max) + 1) {
            *count = 1;
        }
        Self {
            freq,
            total: u16::from(max) + 1,
        }
    }

    fn learn(&mut self, index: usize) -> Option<()> {
        *self.freq.get_mut(index)? += STEP;
        self.total += STEP;
        if self.total >= 32768 {
            self.total = 0;
            for weight in &mut self.freq {
                *weight = weight.div_ceil(2);
                self.total += *weight;
            }
        }
        Some(())
    }
}

// 取前面若干索引，哈希到固定大小的表。冲突只影响预测，编解码拥有相同的历史。
struct Models {
    present: [Model; 16],
    colors: Vec<Model>,
    blocks: usize,
    left: u64,
}

impl Models {
    fn new(max: u8) -> Self {
        Self {
            present: [Model::new(1); 16],
            colors: vec![Model::new(max); 1 << CONTEXT_BITS],
            blocks: 0,
            left: 0,
        }
    }

    fn block(&mut self) -> Option<&mut Model> {
        self.present.get_mut(self.blocks)
    }

    fn advance(&mut self, active: u8) {
        self.blocks = (self.blocks * 2 + usize::from(active)) & 15;
        if active == 0 {
            self.left = 0;
        }
    }

    fn color(&mut self) -> Option<&mut Model> {
        let hash = self.left.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.colors
            .get_mut(usize::try_from(hash >> (64 - CONTEXT_BITS)).ok()?)
    }

    fn remember(&mut self, index: u8) {
        // 每个索引占 4 位，最多保留同一行左边的 10 个索引。
        self.left = (self.left << 4 | u64::from(index)) & ((1 << 40) - 1);
    }
}

// 字节归一化的整数区间编码。每次选择前区间至少 2^24，模型总频数不超过 32768 + STEP，
// 因而每个有效符号至少保留一个单位。结尾写出区间下界，解码后剩余偏移必须是零。
struct Encoder {
    low: u32,
    range: u32,
    bytes: Vec<u8>,
}

impl Encoder {
    fn put(&mut self, model: &mut Model, value: u8) -> Option<()> {
        let i = usize::from(value);
        let unit = self.range / u32::from(model.total);
        let freq = *model.freq.get(i)?;
        if freq == 0 {
            return None;
        }
        let below: u16 = model.freq.get(..i)?.iter().sum();
        let (low, carry) = self.low.overflowing_add(u32::from(below) * unit);
        if carry {
            // 前一字节可能进位，跨过连续的 0xff。
            let (_, prefix) = self.bytes.split_first_mut()?;
            let mut prefix = prefix.iter_mut().rev();
            loop {
                let b = prefix.next()?;
                *b = b.wrapping_add(1);
                if *b != 0 {
                    break;
                }
            }
        }
        self.low = low;
        self.range = u32::from(freq) * unit;
        while self.range < RENORM {
            self.bytes.push(self.low.to_be_bytes()[0]);
            self.low <<= 8;
            self.range <<= 8;
        }
        model.learn(i)
    }
}

struct Decoder<'a> {
    code: u32,
    range: u32,
    rest: std::slice::Iter<'a, u8>,
}

impl Decoder<'_> {
    fn get(&mut self, model: &mut Model) -> Option<u8> {
        let unit = self.range / u32::from(model.total);
        for (i, &freq) in model.freq.iter().enumerate() {
            let width = u32::from(freq) * unit;
            if self.code >= width {
                self.code -= width;
                continue;
            }
            self.range = width;
            while self.range < RENORM {
                self.code = (self.code << 8) | u32::from(*self.rest.next()?);
                self.range <<= 8;
            }
            model.learn(i)?;
            return u8::try_from(i).ok();
        }
        None
    }
}

fn encode(indices: &[u8], width: usize, max: u8) -> Option<Vec<u8>> {
    let mut models = Models::new(max);
    let mut out = Encoder {
        low: 0,
        range: u32::MAX,
        bytes: vec![RANGE + max],
    };
    let limit = indices.len().div_ceil(2);
    for row in indices.chunks(width) {
        models.left = 0;
        for block in row.chunks(BLOCK) {
            let active = u8::from(![0; BLOCK].starts_with(block));
            out.put(models.block()?, active)?;
            models.advance(active);
            if active != 0 {
                for &v in block {
                    out.put(models.color()?, v)?;
                    models.remember(v);
                }
            }
            if out.bytes.len() + 4 > limit {
                return None;
            }
        }
    }
    out.bytes.extend_from_slice(&out.low.to_be_bytes());
    Some(out.bytes)
}

fn decode(bytes: &[u8], width: usize, max: u8, out: &mut [u8]) -> Option<()> {
    let (prefix, rest) = bytes.split_first_chunk::<4>()?;
    let mut input = Decoder {
        code: u32::from_be_bytes(*prefix),
        range: u32::MAX,
        rest: rest.iter(),
    };
    let mut models = Models::new(max);
    let mut highest = 0;
    for row in out.chunks_mut(width) {
        models.left = 0;
        for block in row.chunks_mut(BLOCK) {
            let active = input.get(models.block()?)?;
            models.advance(active);
            if active != 0 {
                let mut local = 0;
                for v in block {
                    *v = input.get(models.color()?)?;
                    models.remember(*v);
                    local = local.max(*v);
                }
                if local == 0 {
                    return None;
                }
                highest = highest.max(local);
            }
        }
    }
    (highest == max && input.code == 0 && input.rest.len() == 0).then_some(())
}

const CRC32: [u32; 256] = {
    let mut table = [0; 256];
    let mut slots = table.as_mut_slice();
    let mut i = 0_u32;
    while let Some((item, remaining)) = slots.split_first_mut() {
        let mut c = i;
        let mut bits = 8;
        while bits > 0 {
            c = (c >> 1) ^ ((c & 1).wrapping_neg() & 0xedb8_8320);
            bits -= 1;
        }
        *item = c;
        slots = remaining;
        i += 1;
    }
    table
};

pub(super) fn checksum(width: usize, height: usize, data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in (width as u64)
        .to_le_bytes()
        .into_iter()
        .chain((height as u64).to_le_bytes())
        .chain(data.iter().copied())
    {
        crc ^= u32::from(byte);
        crc = (crc >> 8)
            ^ CRC32
                .get(usize::from(crc.to_le_bytes()[0]))
                .copied()
                .unwrap_or_default();
    }
    !crc
}

/// 编码失败返回 None。尺寸必须与输入相符。压缩无益时每个字节保存两个索引。
pub(crate) fn compress(indices: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    if area(width, height)? != indices.len() {
        return None;
    }
    let max = *indices.iter().max()?;
    if max > 8 {
        return None;
    }
    let mut data = if let Some(coded) = encode(indices, width, max) {
        coded
    } else {
        let mut packed = Vec::with_capacity(indices.len().div_ceil(2) + 5);
        packed.push(PACKED);
        for pair in indices.chunks(2) {
            packed.push(*pair.first()? << 4 | pair.get(1).copied().unwrap_or(0));
        }
        packed
    };
    data.extend_from_slice(&checksum(width, height, &data).to_le_bytes());
    Some(data)
}

/// 校验外部尺寸和压缩数据后才分配输出。CRC 仅检测传输错误，身份认证由上层完成。
pub(crate) fn decompress(data: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let n = area(width, height)?;
    let raw = n.div_ceil(2);
    if data.len() > raw + 5 {
        return None;
    }
    let (body, crc) = data.split_last_chunk::<4>()?;
    let (&kind, bytes) = body.split_first()?;
    if checksum(width, height, body) != u32::from_le_bytes(*crc) {
        return None;
    }
    if kind == PACKED {
        if bytes.len() != raw || (n % 2 != 0 && *bytes.last()? & 15 != 0) {
            return None;
        }
        let mut out = Vec::with_capacity(n);
        for &byte in bytes {
            if byte >> 4 > 8 || byte & 15 > 8 {
                return None;
            }
            out.push(byte >> 4);
            if out.len() < n {
                out.push(byte & 15);
            }
        }
        return Some(out);
    }
    let max = kind.checked_sub(RANGE)?;
    if max > 8 || bytes.len() >= raw {
        return None;
    }
    let mut out = vec![0; n];
    decode(bytes, width, max, &mut out)?;
    Some(out)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn round_trip_edges_and_random_indices() {
        let mut state = 42_u32;
        for w in [1, 2, 9, 31, 32, 33, 61, 4096] {
            for colors in 1..=9 {
                for sparse in [false, true] {
                    let pixels: Vec<u8> = (0..w * 17)
                        .map(|_| {
                            state ^= state << 13;
                            state ^= state >> 17;
                            state ^= state << 5;
                            if sparse && state & 255 != 0 {
                                0
                            } else {
                                u8::try_from(state % colors).unwrap()
                            }
                        })
                        .collect();
                    let coded = compress(&pixels, w, 17).unwrap();
                    assert!(coded.len() <= pixels.len().div_ceil(2) + 5);
                    assert_eq!(decompress(&coded, w, 17).unwrap(), pixels);
                }
            }
        }
    }

    #[test]
    fn reject_invalid_sizes_values_and_corruption() {
        for (w, h) in [(0, 1), (1, 0), (3840, 2161), (usize::MAX, 2)] {
            assert!(compress(&[], w, h).is_none());
            assert!(decompress(&[0; 8], w, h).is_none());
        }
        assert!(compress(&[1], 2, 1).is_none());
        assert!(compress(&[9], 1, 1).is_none());
        for pixels in [vec![7; 8192], vec![1, 2, 3, 4, 5, 6, 7, 8, 0]] {
            let n = pixels.len();
            let data = compress(&pixels, n, 1).unwrap();
            assert!(decompress(&data, 1, n).is_none());
            for i in 0..data.len() {
                assert!(decompress(data.get(..i).unwrap(), n, 1).is_none());
                for bit in 0..8 {
                    let mut bad = data.clone();
                    *bad.get_mut(i).unwrap() ^= 1 << bit;
                    assert!(decompress(&bad, n, 1).is_none());
                }
            }
            let mut extra = data;
            extra.push(0);
            assert!(decompress(&extra, n, 1).is_none());
        }
    }

    fn sealed(body: &[u8], width: usize) -> Vec<u8> {
        let mut stream = body.to_vec();
        stream.extend_from_slice(&checksum(width, 1, body).to_le_bytes());
        stream
    }

    #[test]
    fn valid_checksum_does_not_authorize_invalid_symbols_padding_or_tail() {
        for body in [[PACKED, 0x90], [PACKED, 0x11], [PACKED, 0x19], [0xff, 0]] {
            assert!(decompress(&sealed(&body, 1), 1, 1).is_none());
        }
        let n = 4096;
        let data = compress(&vec![8; n], n, 1).unwrap();
        let (body, _) = data.split_last_chunk::<4>().unwrap();
        assert_eq!(body.first(), Some(&(RANGE + 8)));
        let mut bad = body.to_vec();
        bad.push(0);
        assert!(decompress(&sealed(&bad, n), n, 1).is_none());
        for len in 1..body.len() {
            let partial = body.get(..len).unwrap();
            assert!(decompress(&sealed(partial, n), n, 1).is_none());
        }
        for body in [
            [RANGE + 9, 0, 0, 0, 0],
            [RANGE + 1, 0, 0, 0, 0],
            [RANGE, 255, 255, 255, 255],
        ] {
            assert!(decompress(&sealed(&body, 32), 32, 1).is_none());
        }
    }

    #[test]
    fn empty_and_solid_blocks_round_trip_after_rescaling() {
        for value in [0, 1, 8] {
            let pixels = vec![value; 1024 * 192];
            let stream = compress(&pixels, 1024, 192).unwrap();
            assert!(stream.len() < 100);
            assert_eq!(decompress(&stream, 1024, 192).unwrap(), pixels);
        }
    }

    #[test]
    fn odd_packed_row_has_a_zero_pad_and_dimension_bound_crc() {
        let data = [0x20, 0x12, 0x38, 0x00, 0x26, 0x63, 0xf5, 0x17];
        let pixels = [1, 2, 3, 8, 0];
        assert_eq!(compress(&pixels, 5, 1).unwrap(), data);
        assert_eq!(decompress(&data, 5, 1).unwrap(), pixels);
    }

    #[test]
    fn malformed_range_payloads_are_bounded_even_with_a_valid_crc() {
        let mut seed = 19_u32;
        for i in 0..512 {
            let mut body = vec![RANGE + u8::try_from(i % 9).unwrap()];
            for _ in 0..4 + i % 60 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                body.push(seed.to_be_bytes()[0]);
            }
            let stream = sealed(&body, 256);
            if let Some(pixels) = decompress(&stream, 256, 1) {
                assert_eq!(compress(&pixels, 256, 1).unwrap(), stream);
            }
        }
    }
}
