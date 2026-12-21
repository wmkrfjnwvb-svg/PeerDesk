//! Fixed, independently scored text for **additional** office scenarios.
//! Do not silently overlay it on the legacy synthetic desktop or compare that
//! desktop's whole-frame PSNR with this text-only measurement.
//!
//! The decoder is a closed-set, fixed-cell classifier. Report the uncompressed
//! baseline, rejects and key errors alongside CER. This is repeatable pixel
//! evidence for the specified fonts, not general OCR or a human reading test.
mod glyph;
mod pixels;
mod score;
#[cfg(test)]
mod tests;

use glyph::Bank;
use peerdesk_core::Error;
use pixels::Pixels;
pub use score::{TextRow, TextScore};

const TOP: u16 = 48; // Reserved for the independent visual source/input marker.
const LINE_STEP: u16 = 24;
const ROW_HEIGHT: usize = 22;
const ROW_WIDTH: usize = 302;
const PANEL_HEIGHT: u16 = 7 * LINE_STEP;
const CJK: &[u8] = include_bytes!("../../../client/assets/fonts/noto-sans-sc-regular.otf");
const LATIN: &[u8] = include_bytes!("../../../client/assets/fonts/inter-regular.otf");
const MONO: &[u8] = include_bytes!("../../../client/assets/fonts/jetbrains-mono-regular.ttf");

// Six CJK cells, five Latin cells and eight decimal cells. The last CJK pair
// deliberately uses visually similar characters. All text is synthetic.
const SPECIMENS: [(u8, bool, &str, &str); 6] = [
    (12, false, "订单金额未末", "Order"),
    (12, true, "安全口令日目", "Il1O0"),
    (14, false, "支付金额土士", "Total"),
    (14, true, "登录口令己已", "B8S52"),
    (16, false, "项目总额口回", "Price"),
    (16, true, "操作口令由田", "Pin01"),
];

/// A revision changes the field value. Scrolling only changes its position.
/// Repeated captures and refinements must keep the same identity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextPhase {
    pub revision: u64,
    pub scroll_px: u32,
}

#[derive(Debug)]
struct Specimen {
    px: u8,
    dark: bool,
    han: &'static str,
    latin: &'static str,
    cjk_bank: Bank,
    latin_bank: Bank,
    digits_bank: Bank,
}

#[derive(Debug)]
struct Line<'a> {
    specimen: &'a Specimen,
    y: u16,
    digits: String,
}

impl Line<'_> {
    fn groups(&self) -> [(&Bank, usize, &str); 3] {
        let s = self.specimen;
        [
            (&s.cjk_bank, 0, s.han),
            (&s.latin_bank, 112, s.latin),
            (&s.digits_bank, 206, &self.digits),
        ]
    }

    fn reference(&self) -> Result<Vec<u8>, Error> {
        let dark = self.specimen.dark;
        let mut row = vec![glyph::color(dark, 0); ROW_WIDTH * ROW_HEIGHT];
        for (bank, start, text) in self.groups() {
            let mut cell = vec![0; bank.width * ROW_HEIGHT];
            for (i, ch) in text.chars().enumerate() {
                bank.paint(ch, dark, &mut cell)?;
                let x = start + i * bank.width;
                for (output, src) in row
                    .chunks_exact_mut(ROW_WIDTH)
                    .zip(cell.chunks_exact(bank.width))
                {
                    output
                        .get_mut(x..x + bank.width)
                        .ok_or(Error::Inconsistent("文字超出测量区域"))?
                        .copy_from_slice(src);
                }
            }
        }
        Ok(row)
    }

    fn recognize(&self, observation: &[u8]) -> Result<String, Error> {
        let mut recognized = String::new();
        for ((bank, start, _), cells) in self.groups().into_iter().zip([6, 5, 8]) {
            let mut cell = Vec::with_capacity(bank.width * ROW_HEIGHT);
            for i in 0..cells {
                let x = start + i * bank.width;
                cell.clear();
                for scan in observation.chunks_exact(ROW_WIDTH) {
                    cell.extend_from_slice(
                        scan.get(x..x + bank.width)
                            .ok_or(Error::Inconsistent("显示字格被截断"))?,
                    );
                }
                recognized.push(bank.read(self.specimen.dark, &mut cell).unwrap_or('?'));
            }
        }
        Ok(recognized)
    }
}

/// A fixed-size overlay, independent of window resolution and texture scaling.
#[derive(Debug)]
pub struct TextProbe {
    width: u16,
    height: u16,
    seed: u64,
    specimens: Vec<Specimen>,
}

impl TextProbe {
    pub fn new(width: u16, height: u16, seed: u64) -> Result<Self, Error> {
        if width < 320 || height < 240 {
            return Err(Error::InvalidArgument("文字测量至少需要 320×240 桌面"));
        }
        // Identical dictionaries for all rows of a font. Never restrict a
        // row's candidates to its own expected letters or current digits.
        let chinese: String = SPECIMENS.iter().map(|s| s.2).collect();
        let mut specimens = Vec::with_capacity(SPECIMENS.len());
        for (px, dark, han, latin) in SPECIMENS {
            specimens.push(Specimen {
                px,
                dark,
                han,
                latin,
                cjk_bank: Bank::new(CJK, px, 18, &chinese)?,
                latin_bank: Bank::new(
                    LATIN,
                    px,
                    18,
                    "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                )?,
                digits_bank: Bank::new(MONO, px, 12, "0123456789OlISB")?,
            });
        }
        Ok(Self {
            width,
            height,
            seed,
            specimens,
        })
    }

    /// Bounding box of all possible text pixels, in the original viewport.
    #[must_use]
    pub fn roi(&self) -> (u16, u16, u16, u16) {
        let width = u16::try_from(ROW_WIDTH).unwrap_or_default();
        ((self.width - width) / 2, TOP, width, PANEL_HEIGHT)
    }

    fn area(&self) -> usize {
        usize::from(self.width) * usize::from(self.height)
    }

    fn lines(&self, phase: TextPhase) -> impl Iterator<Item = Line<'_>> {
        let offset = u16::try_from(phase.scroll_px % u32::from(LINE_STEP)).unwrap_or_default();
        let first = TOP + LINE_STEP - 1 - offset;
        let skip = usize::try_from(phase.scroll_px / u32::from(LINE_STEP)).unwrap_or_default()
            % SPECIMENS.len();
        self.specimens
            .iter()
            .enumerate()
            .cycle()
            .skip(skip)
            .take(SPECIMENS.len())
            .zip(0u16..)
            .map(move |((index, specimen), line)| {
                let number = self
                    .seed
                    .wrapping_add(phase.revision.wrapping_mul(104_729))
                    .wrapping_add(u64::try_from(index).unwrap_or_default() * 1_000_003);
                Line {
                    specimen,
                    y: first + line * LINE_STEP,
                    digits: format!("{:08}", number % 100_000_000),
                }
            })
    }

    /// Draw in the same 0x00RRGGBB format as peerdesk_core::screen::Screen.
    /// The marker and the desktop outside the panel are left intact.
    pub fn render(&self, phase: TextPhase, bgra: &mut [u32]) -> Result<(), Error> {
        if bgra.len() != self.area() {
            return Err(Error::InvalidArgument("文字源像素长度与桌面不符"));
        }
        let (left, top, _, height) = self.roi();
        let x = usize::from(left);
        let stride = usize::from(self.width);
        for scan in bgra
            .chunks_exact_mut(stride)
            .skip(usize::from(top))
            .take(usize::from(height))
        {
            scan.get_mut(x..x + ROW_WIDTH)
                .ok_or(Error::Inconsistent("源画面测量区域被截断"))?
                .fill(0x0080_8080);
        }
        for line in self.lines(phase) {
            let reference = line.reference()?;
            for (scan, row) in bgra
                .chunks_exact_mut(stride)
                .skip(usize::from(line.y))
                .zip(reference.chunks_exact(ROW_WIDTH))
            {
                let dest = scan
                    .get_mut(x..x + ROW_WIDTH)
                    .ok_or(Error::Inconsistent("源行被截断"))?;
                for (dst, &y) in dest.iter_mut().zip(row) {
                    *dst = u32::from(y) * 0x0001_0101;
                }
            }
        }
        Ok(())
    }

    /// Actual displayed full-range BT.601 brightness, restored to the source
    /// viewport. The caller retains source identity and presentation time.
    pub fn score(&self, phase: TextPhase, luma: &[u8]) -> Result<TextScore, Error> {
        if luma.len() != self.area() {
            return Err(Error::InvalidArgument("显示亮度长度与桌面不符"));
        }
        self.measure(phase, Some(luma))
    }

    /// Preserve the whole expected denominator when no screen is visible.
    pub fn missing(&self, phase: TextPhase) -> Result<TextScore, Error> {
        self.measure(phase, None)
    }

    fn measure(&self, phase: TextPhase, luma: Option<&[u8]>) -> Result<TextScore, Error> {
        let (left, _, _, _) = self.roi();
        let x = usize::from(left);
        let mut rows = Vec::with_capacity(SPECIMENS.len());
        let mut total = Pixels::default();
        let mut observation = Vec::with_capacity(ROW_WIDTH * ROW_HEIGHT);
        for line in self.lines(phase) {
            let mut metrics = Pixels::default();
            let recognized = if let Some(frame) = luma {
                observation.clear();
                for scan in frame
                    .chunks_exact(usize::from(self.width))
                    .skip(usize::from(line.y))
                    .take(ROW_HEIGHT)
                {
                    observation.extend_from_slice(
                        scan.get(x..x + ROW_WIDTH)
                            .ok_or(Error::Inconsistent("显示区域被截断"))?,
                    );
                }
                let reference = line.reference()?;
                if reference.len() != observation.len() {
                    return Err(Error::Inconsistent("实际显示文字不完整"));
                }
                metrics.accumulate(&reference, &observation);
                total.merge(&metrics);
                line.recognize(&observation)?
            } else {
                String::new()
            };
            rows.push(TextRow::new(&line, recognized, &metrics));
        }
        Ok(TextScore::new(rows, &total))
    }
}
