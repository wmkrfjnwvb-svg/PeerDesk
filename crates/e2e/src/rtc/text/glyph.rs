//! The decoder sees a font, a cell and pixels. It cannot inspect the expected
//! word, the source version, a dictionary of valid codes or any media metadata.
use ab_glyph::{Font, FontRef, ScaleFont};
use peerdesk_core::Error;

use super::ROW_HEIGHT;

const PAPER: u8 = 239;
const INK: u8 = 16;
const RANGE: u8 = PAPER - INK;

pub(super) const fn color(dark: bool, coverage: u8) -> u8 {
    if dark {
        INK + coverage
    } else {
        PAPER - coverage
    }
}

#[derive(Debug)]
struct Glyph {
    ch: char,
    ink: Vec<u8>,
    energy: u32,
}

#[derive(Debug)]
pub(super) struct Bank {
    pub width: usize,
    templates: Vec<Glyph>,
}

fn squared_distance(a: &[u8], b: &[u8]) -> u32 {
    a.iter()
        .zip(b)
        .map(|(x, y)| u32::from(x.abs_diff(*y)).pow(2))
        .sum()
}

impl Bank {
    pub fn new(bytes: &'static [u8], px: u8, width: usize, alphabet: &str) -> Result<Self, Error> {
        let font = FontRef::try_from_slice(bytes)
            .map_err(|_| Error::Inconsistent("无法读取内置文字测量字体"))?;
        let mut templates = Vec::new();
        for ch in alphabet.chars() {
            if !templates.iter().any(|g: &Glyph| g.ch == ch) {
                templates.push(rasterize(&font, px, width, ch)?);
            }
        }
        Ok(Self { width, templates })
    }

    pub fn paint(&self, ch: char, dark: bool, cell: &mut [u8]) -> Result<(), Error> {
        let template = self
            .templates
            .iter()
            .find(|t| t.ch == ch)
            .ok_or(Error::Inconsistent("字符不在固定测量字库内"))?;
        for (dst, &coverage) in cell.iter_mut().zip(&template.ink) {
            *dst = color(dark, coverage);
        }
        Ok(())
    }

    /// Closed-set nearest template, with an explicit reject class. The accepted
    /// cell must be closer to a clean glyph than the midpoint to blank paper,
    /// and distinguishable from the runner-up. A blank or tied cell never wins.
    pub fn read(&self, dark: bool, cell: &mut [u8]) -> Option<char> {
        for y in &mut *cell {
            *y = if dark {
                y.saturating_sub(INK)
            } else {
                PAPER.saturating_sub(*y)
            };
        }
        let (mut first, mut second) = (u32::MAX, u32::MAX);
        let mut best = None;
        for glyph in &self.templates {
            let distance = squared_distance(cell, &glyph.ink);
            if distance < first {
                second = first;
                first = distance;
                best = Some(glyph);
            } else {
                second = second.min(distance);
            }
        }
        let glyph = best?;
        (first < second && first * 4 < glyph.energy).then_some(glyph.ch)
    }
}

// ab_glyph reports integral pixel bounds in f32. Both dimensions are checked
// against the fixed cell before drawing. Coverage is clamped to one byte.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn rasterize(font: &FontRef<'_>, px: u8, width: usize, ch: char) -> Result<Glyph, Error> {
    if font.glyph_id(ch).0 == 0 {
        return Err(Error::Config(format!("测量字体缺字 {ch}")));
    }
    // CSS font-size measures the em, while PxScale measures ascent - descent.
    let em = font
        .units_per_em()
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or(Error::Inconsistent("字体 em 无效"))?;
    let scaled = font.as_scaled(f32::from(px) * font.height_unscaled() / em);
    let glyph = scaled
        .outline_glyph(scaled.scaled_glyph(ch))
        .ok_or(Error::Inconsistent("测量字符没有轮廓"))?;
    let bounds = glyph.px_bounds();
    let w = bounds.width() as usize;
    let h = bounds.height() as usize;
    let baseline = (ROW_HEIGHT / 2) + usize::from(px) * 3 / 8;
    let y = baseline as f32 + bounds.min.y;
    if w == 0 || w > width || h == 0 || y < 0.0 || y as usize + h > ROW_HEIGHT {
        return Err(Error::Config(format!("{px}px 字符 {ch} 超出测量格")));
    }
    let (left, top) = ((width - w) / 2, y as usize);
    let mut ink = vec![0; width * ROW_HEIGHT];
    glyph.draw(|x, y, coverage| {
        let index = (top + y as usize) * width + left + x as usize;
        if let Some(pixel) = ink.get_mut(index) {
            *pixel = (coverage.clamp(0.0, 1.0) * f32::from(RANGE)).round() as u8;
        }
    });
    let energy = ink.iter().map(|&y| u32::from(y).pow(2)).sum::<u32>();
    if energy == 0 {
        return Err(Error::Inconsistent("测量字形为空"));
    }
    Ok(Glyph { ch, ink, energy })
}
