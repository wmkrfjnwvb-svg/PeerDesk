//! 仅供仿真。精确颜色索引，0 表示使用 H.264 的解码结果。
use super::indices;
use std::collections::BTreeMap;

use peerdesk_core::{screen::Screen, Error};

type IndexCodec = fn(&[u8], usize, usize) -> Option<Vec<u8>>;

const MAX_COLORS: usize = 8;
const MAX_PIXELS: usize = 3840 * 2160;
const INVALID: Error = Error::Inconsistent("首图颜色层不完整或超限");

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Layer {
    pub(super) colors: Vec<u64>,
    pub(super) indices: Vec<u8>,
    pub(super) size: (usize, usize),
}

// 普通项低 32 位保留全部原色。渐变项高 32 位按 RGB 分量记录每行增量，
// 以第 0 行为截距。各分量独立按模 256 运算，不影响像素的高字节。
const RAMP: u8 = 0x80;

fn value(entry: u64, y: usize) -> u32 {
    let [_, dr, dg, db, a, r, g, b] = entry.to_be_bytes();
    let y = y.to_le_bytes()[0];
    let at = |origin: u8, delta: u8| origin.wrapping_add(delta.wrapping_mul(y));
    u32::from_be_bytes([a, at(r, dr), at(g, dg), at(b, db)])
}

fn ramp(pixels: &[u32], i: usize, width: usize) -> Option<u64> {
    let a = *pixels.get(i)?;
    let b = *pixels.get(i + width)?;
    if a == b || a >> 24 != b >> 24 {
        return None;
    }
    let y = i / width;
    let mut key = 0_u64;
    for (v, next) in a.to_be_bytes().into_iter().zip(b.to_be_bytes()) {
        let delta = next.wrapping_sub(v);
        let origin = v.wrapping_sub(delta.wrapping_mul(y.to_le_bytes()[0]));
        key = (key << 8) | (u64::from(delta) << 32) | u64::from(origin);
    }
    (value(key, y + 2) == *pixels.get(i + 2 * width)?).then_some(key)
}

fn palette(pixels: &[u32], width: usize, ramps: bool) -> Option<(u32, Vec<u64>)> {
    // 每个采样点至多投两票。仅当同列三点符合一条直线时考虑该渐变。
    let stride = (pixels.len() / 32_768) | 1;
    let mut frequencies = BTreeMap::new();
    for (i, &color) in pixels.iter().enumerate().step_by(stride) {
        *frequencies.entry(u64::from(color)).or_insert(0usize) += 1;
        if let Some(key) = ramps.then(|| ramp(pixels, i, width)).flatten() {
            *frequencies.entry(key).or_insert(0usize) += 1;
        }
    }
    let samples = pixels.len().div_ceil(stride);
    let mut ranked: Vec<_> = frequencies
        .into_iter()
        .filter(|&(_, count)| count * 1000 >= samples * 3)
        .map(|(color, count)| (std::cmp::Reverse(count), color))
        .collect();
    ranked.sort_unstable();
    let base = ranked
        .iter()
        .find_map(|&(_, key)| u32::try_from(key).ok())?;
    let colors = ranked
        .into_iter()
        .map(|(_, key)| key)
        .filter(|&key| key != u64::from(base))
        .take(MAX_COLORS)
        .collect();
    Some((base, colors))
}

fn row_colors(colors: &[u64], y: usize) -> [u32; MAX_COLORS] {
    let mut row = [0; MAX_COLORS];
    for (v, &entry) in row.iter_mut().zip(colors) {
        *v = value(entry, y);
    }
    row
}

impl Layer {
    pub(super) fn split(
        source: &Screen,
        ramps: bool,
    ) -> Result<Option<(Screen, Self, u32)>, Error> {
        let pixels = source.pixels();
        if pixels.is_empty() || pixels.len() > MAX_PIXELS {
            return Ok(None);
        }
        let Some((base, colors)) = palette(pixels, usize::from(source.width()), ramps) else {
            return Ok(None);
        };
        if colors.is_empty() {
            return Ok(None);
        }
        let (image, layer) = Self::extract(source, base, &colors)?;
        let replaced = layer.indices.iter().filter(|&&code| code != 0).count();
        Ok((replaced * 100 >= pixels.len()).then_some((image, layer, base)))
    }

    pub(super) fn extract(
        source: &Screen,
        base: u32,
        colors: &[u64],
    ) -> Result<(Screen, Self), Error> {
        let pixels = source.pixels();
        if pixels.is_empty() || pixels.len() > MAX_PIXELS {
            return Err(INVALID);
        }
        if colors.len() > MAX_COLORS {
            return Err(INVALID);
        }
        let mut indices = Vec::with_capacity(pixels.len());
        let mut background = Vec::with_capacity(pixels.len());

        let width = usize::from(source.width());
        for (y, row) in pixels.chunks_exact(width).enumerate() {
            let palette = row_colors(colors, y);
            for &pixel in row {
                // 固定长度有利于展开比较。尾部补零的槽位不能命中黑色。
                let slot = palette
                    .iter()
                    .position(|&c| c == pixel)
                    .filter(|&i| i < colors.len());
                if let Some(slot) = slot {
                    indices.push(u8::try_from(slot + 1).map_err(|_| INVALID)?);
                    background.push(base);
                } else {
                    indices.push(0);
                    background.push(pixel);
                }
            }
        }
        let image = Screen::from_pixels(source.width(), source.height(), background)?;
        Ok((
            image,
            Self {
                colors: colors.to_vec(),
                indices,
                size: (usize::from(source.width()), usize::from(source.height())),
            },
        ))
    }

    pub(super) fn compress(&self) -> Result<Vec<u8>, Error> {
        self.compress_with(indices::compress)
    }

    /// 仅在两端都选择了行复制实验时调用。
    pub(super) fn compress_rows(&self) -> Result<Vec<u8>, Error> {
        self.compress_with(indices::rows::compress_rows)
    }

    fn compress_with(&self, encode: IndexCodec) -> Result<Vec<u8>, Error> {
        if !(1..=MAX_COLORS).contains(&self.colors.len())
            || self.colors.iter().any(|&c| c >> 56 != 0)
        {
            return Err(INVALID);
        }
        let extended = self.colors.iter().any(|&key| key > u64::from(u32::MAX));
        let count = u8::try_from(self.colors.len()).map_err(|_| INVALID)?;
        let mut bytes = vec![if extended { RAMP | count } else { count }];
        for &color in &self.colors {
            if extended {
                bytes.extend_from_slice(&color.to_be_bytes());
            } else {
                bytes.extend_from_slice(&u32::try_from(color).map_err(|_| INVALID)?.to_be_bytes());
            }
        }
        let data = encode(&self.indices, self.size.0, self.size.1).ok_or(INVALID)?;
        bytes.extend_from_slice(&data);
        Ok(bytes)
    }

    pub(super) fn read(bytes: &[u8], decoded: &Screen) -> Result<Self, Error> {
        Self::read_with(bytes, decoded, indices::decompress)
    }

    pub(super) fn read_rows(bytes: &[u8], decoded: &Screen) -> Result<Self, Error> {
        let layer = Self::read_with(bytes, decoded, indices::rows::decompress_rows)?;
        if layer
            .indices
            .iter()
            .any(|&v| usize::from(v) > layer.colors.len())
        {
            return Err(INVALID);
        }
        Ok(layer)
    }

    fn read_with(bytes: &[u8], decoded: &Screen, decode: IndexCodec) -> Result<Self, Error> {
        let pixels = decoded.pixels();
        if pixels.is_empty() || pixels.len() > MAX_PIXELS {
            return Err(INVALID);
        }
        let (&flag, bytes) = bytes.split_first().ok_or(INVALID)?;
        let count = usize::from(flag & !RAMP);
        let extended = flag & RAMP != 0;
        let size = if extended { 8 } else { 4 };
        if !(1..=MAX_COLORS).contains(&count) {
            return Err(INVALID);
        }
        let (palette, compressed) = bytes.split_at_checked(count * size).ok_or(INVALID)?;
        let mut colors = Vec::with_capacity(count);
        for chunk in palette.chunks_exact(size) {
            let mut word = [0; 8];
            word.get_mut(8 - size..)
                .ok_or(INVALID)?
                .copy_from_slice(chunk);
            let key = u64::from_be_bytes(word);
            if key >> 56 != 0 {
                return Err(INVALID);
            }
            colors.push(key);
        }
        if extended && colors.iter().all(|&c| c <= u64::from(u32::MAX)) {
            return Err(INVALID);
        }
        let indices = decode(
            compressed,
            usize::from(decoded.width()),
            usize::from(decoded.height()),
        )
        .ok_or(INVALID)?;
        Ok(Self {
            colors,
            indices,
            size: (usize::from(decoded.width()), usize::from(decoded.height())),
        })
    }

    pub(super) fn apply(&self, decoded: &Screen) -> Result<Screen, Error> {
        if self.size.0 == 0
            || self.size != (usize::from(decoded.width()), usize::from(decoded.height()))
            || self.indices.len() != decoded.pixels().len()
        {
            return Err(INVALID);
        }
        let mut image = decoded.pixels().to_vec();
        for (y, (row, codes)) in image
            .chunks_exact_mut(self.size.0)
            .zip(self.indices.chunks_exact(self.size.0))
            .enumerate()
        {
            let palette = row_colors(&self.colors, y);
            let active = palette.get(..self.colors.len()).ok_or(INVALID)?;
            for (pixel, &code) in row.iter_mut().zip(codes) {
                if let Some(n) = code.checked_sub(1) {
                    *pixel = *active.get(usize::from(n)).ok_or(INVALID)?;
                }
            }
        }
        Screen::from_pixels(decoded.width(), decoded.height(), image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn restore(bytes: &[u8], decoded: &Screen) -> Result<Screen, Error> {
        Layer::read(bytes, decoded)?.apply(decoded)
    }

    #[test]
    fn restored_pixels_match_every_color_and_a_single_copy_has_no_layer() -> Result<(), Error> {
        let pixels = (0..1024)
            .map(|i| {
                if i % 4 == 0 {
                    0x101010
                } else if i % 7 == 0 {
                    0x206010
                } else {
                    0xfffffe
                }
            })
            .collect();
        let original = Screen::from_pixels(32, 32, pixels)?;
        let (background, layer, _) = Layer::split(&original, false)?.ok_or(INVALID)?;
        let encoded = layer.compress()?;
        let restored = restore(&encoded, &background)?;
        assert_eq!(restored.pixels(), original.pixels());
        assert!(Layer::split(&background, false)?.is_none());
        Ok(())
    }

    #[test]
    fn rejects_truncation_padding_wrong_size_and_unknown_color() -> Result<(), Error> {
        let image = Screen::new(16, 16, 0);
        let mut layer = Layer {
            colors: vec![0],
            indices: vec![1; 256],
            size: (16, 16),
        };
        let mut encoded = layer.compress()?;
        for end in 0..encoded.len() {
            assert!(restore(encoded.get(..end).ok_or(INVALID)?, &image).is_err());
        }
        assert!(restore(&encoded, &Screen::new(16, 15, 0)).is_err());
        assert!(restore(&encoded, &Screen::new(16, 17, 0)).is_err());
        encoded.push(0);
        assert!(restore(&encoded, &image).is_err());
        layer.indices.fill(2);
        assert!(restore(&layer.compress()?, &image).is_err());
        Ok(())
    }

    fn stripes(channel_steps: [u8; 3], nonlinear: bool) -> Result<Screen, Error> {
        let mut pixels = Vec::new();
        for y in 0..64_u8 {
            let [r, g, b] = channel_steps.map(|s| {
                let offset = if nonlinear { y.wrapping_mul(y) } else { y };
                213_u8.wrapping_add(s.wrapping_mul(offset))
            });
            pixels.extend(std::iter::repeat_n(0xff40_6080, 64));
            pixels.extend(std::iter::repeat_n(0x8066_0077, 32));
            pixels.extend(std::iter::repeat_n(u32::from_be_bytes([0xa4, r, g, b]), 32));
        }
        Screen::from_pixels(128, 64, pixels)
    }

    #[test]
    fn positive_negative_and_mixed_channel_ramps_keep_exact_rgb() -> Result<(), Error> {
        let mut seed = 42_u32;
        for _ in 0..12 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let [_, a, b, c] = seed.to_be_bytes();
            for step in [[a, b, c], [1, 23, 7], [249, 253, 251]] {
                let src = stripes(step, false)?;
                let (bg, layer, base) = Layer::split(&src, true)?.ok_or(INVALID)?;
                let packed = layer.compress()?;
                assert!(*packed.first().ok_or(INVALID)? > 8);
                assert!(bg.pixels().iter().all(|&p| p == base));
                assert_eq!(restore(&packed, &bg)?, src);
                let (_, again) = Layer::extract(&src, base, &layer.colors)?;
                assert_eq!(again, layer);
            }
        }
        Ok(())
    }

    #[test]
    fn nonlinear_and_constant_colors_need_no_extension() -> Result<(), Error> {
        for src in [stripes([1, 3, 5], true)?, stripes([0; 3], false)?] {
            let (bg, layer, _) = Layer::split(&src, true)?.ok_or(INVALID)?;
            let packed = layer.compress()?;
            assert!(*packed.first().ok_or(INVALID)? <= 8);
            assert_eq!(restore(&packed, &bg)?, src);
        }
        Ok(())
    }

    #[test]
    fn reject_unknown_extended_counts_and_malformed_steps() -> Result<(), Error> {
        let src = stripes([1, 2, 3], false)?;
        let (bg, layer, _) = Layer::split(&src, true)?.ok_or(INVALID)?;
        let mut packed = layer.compress()?;
        for end in 0..packed.len() {
            assert!(restore(packed.get(..end).ok_or(INVALID)?, &bg).is_err());
        }
        for v in [0, 0x80, 0x89, 0x42, 0xff] {
            let mut bad = packed.clone();
            *bad.first_mut().ok_or(INVALID)? = v;
            assert!(restore(&bad, &bg).is_err());
        }
        *packed.get_mut(1).ok_or(INVALID)? = 1;
        assert!(restore(&packed, &bg).is_err());
        Ok(())
    }

    #[test]
    fn black_is_not_a_padding_entry_and_legacy_colors_use_four_bytes() -> Result<(), Error> {
        let image = Screen::from_pixels(2, 1, vec![0, 0x8080_7070])?;
        // Screen 的入口统一丢弃高字节，外来旧色表中的同一字节仍须原样保留。
        assert_eq!(image.pixels(), &[0, 0x80_7070]);
        let (bg, layer) = Layer::extract(&image, 1, &[0x80_7070])?;
        assert_eq!(layer.indices, [0, 1]);
        let mut legacy = vec![1, 0, 0x80, 0x70, 0x70];
        legacy.extend(indices::compress(&[0, 1], 2, 1).ok_or(INVALID)?);
        assert_eq!(layer.compress()?, legacy);
        assert_eq!(restore(&legacy, &bg)?, image);
        *legacy.get_mut(1).ok_or(INVALID)? = 0x80;
        let foreign = Layer::read(&legacy, &bg)?;
        assert_eq!(foreign.compress()?, legacy);
        assert_eq!(foreign.apply(&bg)?, image);
        assert_eq!(value(0x0001_0203_8080_7070, 1), 0x8081_7273);
        assert!(ramp(&[0xf001_0203, 0x0002_0304, 0x0003_0405], 0, 1).is_none());
        Ok(())
    }

    #[test]
    fn row_packets_are_opt_in_and_validate_the_palette() -> Result<(), Error> {
        let original = stripes([1, 23, 237], false)?;
        let gradient = ramp(original.pixels(), 96, 128).ok_or(INVALID)?;
        let (bg, mut layer) = Layer::extract(&original, 0x406080, &[0x660077, gradient])?;
        let old = layer.compress()?;
        let rows = layer.compress_rows()?;
        assert!(rows.len() < old.len());
        assert!(Layer::read(&rows, &bg).is_err());
        for packet in [&rows, &old] {
            assert_eq!(Layer::read_rows(packet, &bg)?.apply(&bg)?, original);
        }
        layer.colors.truncate(1);
        layer.indices.fill(8);
        assert!(Layer::read_rows(&layer.compress_rows()?, &bg).is_err());
        Ok(())
    }
}
