//! 仅供仿真。精确颜色索引，0 表示使用 H.264 的解码结果。
use super::indices;
use std::collections::BTreeMap;

use peerdesk_core::{screen::Screen, Error};

const MAX_COLORS: usize = 8;
const MAX_PIXELS: usize = 3840 * 2160;
const INVALID: Error = Error::Inconsistent("首图颜色层不完整或超限");

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Layer {
    pub(super) colors: Vec<u32>,
    pub(super) indices: Vec<u8>,
    pub(super) size: (usize, usize),
}

fn palette(pixels: &[u32]) -> Vec<u32> {
    // 候选表有界。相同频次按 RGB 排序，保证各平台与同场重放结果相同。
    let stride = (pixels.len() / 32_768) | 1;
    let mut frequencies = BTreeMap::new();
    for &color in pixels.iter().step_by(stride) {
        *frequencies.entry(color).or_insert(0usize) += 1;
    }
    let samples = pixels.len().div_ceil(stride);
    let mut ranked: Vec<_> = frequencies
        .into_iter()
        .filter(|&(_, count)| count * 1000 >= samples * 3)
        .map(|(color, count)| (std::cmp::Reverse(count), color))
        .collect();
    ranked.sort_unstable();
    ranked
        .into_iter()
        .take(MAX_COLORS + 1)
        .map(|(_, color)| color)
        .collect()
}

impl Layer {
    pub(super) fn split(source: &Screen) -> Result<Option<(Screen, Self, u32)>, Error> {
        let pixels = source.pixels();
        if pixels.is_empty() || pixels.len() > MAX_PIXELS {
            return Ok(None);
        }
        let ranked = palette(pixels);
        let Some((&base, colors)) = ranked.split_first() else {
            return Ok(None);
        };
        if colors.is_empty() {
            return Ok(None);
        }
        let (image, layer) = Self::extract(source, base, colors)?;
        let replaced = layer.indices.iter().filter(|&&code| code != 0).count();
        Ok((replaced * 100 >= pixels.len()).then_some((image, layer, base)))
    }

    pub(super) fn extract(
        source: &Screen,
        base: u32,
        colors: &[u32],
    ) -> Result<(Screen, Self), Error> {
        let pixels = source.pixels();
        if pixels.is_empty() || pixels.len() > MAX_PIXELS {
            return Err(INVALID);
        }
        let mut indices = Vec::with_capacity(pixels.len());
        let mut background = Vec::with_capacity(pixels.len());

        for &pixel in pixels {
            if let Some(slot) = colors.iter().position(|&c| c == pixel) {
                indices.push(u8::try_from(slot + 1).map_err(|_| INVALID)?);
                background.push(base);
            } else {
                indices.push(0);
                background.push(pixel);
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
        let mut bytes = vec![u8::try_from(self.colors.len()).map_err(|_| INVALID)?];
        for color in &self.colors {
            bytes.extend_from_slice(&color.to_be_bytes());
        }
        let data = indices::compress(&self.indices, self.size.0, self.size.1).ok_or(INVALID)?;
        bytes.extend_from_slice(&data);
        Ok(bytes)
    }

    pub(super) fn read(bytes: &[u8], decoded: &Screen) -> Result<Self, Error> {
        let pixels = decoded.pixels();
        if pixels.is_empty() || pixels.len() > MAX_PIXELS {
            return Err(INVALID);
        }
        let (&count, bytes) = bytes.split_first().ok_or(INVALID)?;
        if !(1..=MAX_COLORS).contains(&usize::from(count)) {
            return Err(INVALID);
        }
        let (palette, compressed) = bytes
            .split_at_checked(usize::from(count) * 4)
            .ok_or(INVALID)?;
        let colors: Vec<_> = palette
            .chunks_exact(4)
            .map(|a| Ok(u32::from_be_bytes(a.try_into().map_err(|_| INVALID)?)))
            .collect::<Result<_, Error>>()?;
        let indices = indices::decompress(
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
        if self.size != (usize::from(decoded.width()), usize::from(decoded.height()))
            || self.indices.len() != decoded.pixels().len()
        {
            return Err(INVALID);
        }
        let mut image = decoded.pixels().to_vec();
        for (pixel, &code) in image.iter_mut().zip(&self.indices) {
            if let Some(n) = code.checked_sub(1) {
                *pixel = *self.colors.get(usize::from(n)).ok_or(INVALID)?;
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
        let (background, layer, _) = Layer::split(&original)?.ok_or(INVALID)?;
        let encoded = layer.compress()?;
        let restored = restore(&encoded, &background)?;
        assert_eq!(restored.pixels(), original.pixels());
        assert!(Layer::split(&background)?.is_none());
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
}
