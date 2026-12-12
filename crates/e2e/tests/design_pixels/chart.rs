//! 所有掩码只由未压缩的原稿决定，防止糊掉的边缘从统计中消失。
use super::{Screen, STOP};

const W: u16 = 1024;
const TOP: u16 = 256;
const BAND: u16 = 96;
const RED: u32 = 0xd02c44;
const TEAL: u32 = 0x00888f;
const PAPER: u32 = 0xf8f8f8;
const INK: u32 = 0x181818;

// 5×7 像素的 R、G、B，不依赖系统字体或缩放。
const GLYPHS: [[u8; 7]; 3] = [
    [30, 17, 17, 30, 20, 18, 17],
    [14, 17, 16, 23, 17, 17, 14],
    [30, 17, 17, 30, 17, 17, 30],
];

pub(super) struct Chart {
    x: u16,
    edited: bool,
}

impl Chart {
    pub fn at(tick: u16) -> Self {
        Self {
            x: 248 + 3 * tick.min(STOP),
            edited: tick >= STOP,
        }
    }

    pub fn paint(&self, image: &mut Screen) {
        let (paper, ink, base, stroke) = if self.edited {
            (INK, PAPER, RED, TEAL)
        } else {
            (PAPER, INK, TEAL, RED)
        };
        image.fill(self.x, TOP, W, BAND, paper);
        for y in (TOP + 3..TOP + BAND - 7).step_by(12) {
            for x in (self.x + 4..self.x + W - 24).step_by(28) {
                for (left, glyph) in (x..).step_by(8).zip(GLYPHS) {
                    for (row, mask) in (y..).zip(glyph) {
                        for col in 0..5 {
                            if mask & (16 >> col) != 0 {
                                image.fill(left + col, row, 1, 1, ink);
                            }
                        }
                    }
                }
            }
        }
        image.fill(self.x, TOP + BAND, W, 2 * BAND, base);
        // 左右两半分别观察竖向、横向。线条宽 1px，色块宽 16px。
        for (y, width) in [(TOP + BAND, 1), (TOP + 2 * BAND, 16)] {
            let step = if width == 1 { 8 } else { 32 };
            for x in (self.x..self.x + W / 2).step_by(step) {
                image.fill(x, y, width, BAND, stroke);
            }
            for row in (y..y + BAND).step_by(step) {
                image.fill(self.x + W / 2, row, W / 2, width, stroke);
            }
        }
        for level in 0..256u16 {
            let gray = if self.edited { 255 - level } else { level };
            image.fill(
                self.x + 4 * level,
                TOP + 3 * BAND,
                4,
                BAND,
                u32::from(gray) * 0x010101,
            );
        }
    }

    pub fn erase_color(&self, image: &mut Screen) {
        image.fill(self.x, TOP + BAND, W, 2 * BAND, 0x606060);
    }

    pub fn tint_gray(&self, image: &mut Screen) {
        image.fill(self.x + W / 2, TOP + 3 * BAND, 4, BAND, 0x807090);
    }

    pub fn compare(&self, source: &Screen, shown: &Screen) -> Errors {
        assert_eq!(
            (source.width(), source.height()),
            (shown.width(), shown.height())
        );
        let (text, _) = self.band(source, shown, 0, |_, _, _, _| {});
        let (_, line) = self.band(source, shown, 1, |_, _, _, _| {});
        let (_, edge) = self.band(source, shown, 2, |_, _, _, _| {});
        let (gray, tint) = self.band(source, shown, 3, |_, _, _, _| {});
        Errors {
            text,
            line,
            edge,
            gray,
            tint,
        }
    }

    // 沿用验收掩码和亮度误差，额外访问边缘的源坐标和解码颜色。
    pub fn text_edges(&self, src: &Screen, dst: &Screen, visit: impl FnMut(usize, u16, u32, f64)) {
        self.band(src, dst, 0, visit);
    }

    // 双侧一像素边缘，跳过各区交界。灰阶包含平坦区域，保留完整 0..255。
    fn band(
        &self,
        src: &Screen,
        dst: &Screen,
        band: u16,
        mut visit: impl FnMut(usize, u16, u32, f64),
    ) -> (f64, f64) {
        let (mut luma, mut chroma, mut count) = (0.0, 0.0, 0u32);
        let top = TOP + BAND * band;
        for y in top + 2..top + BAND - 2 {
            let row = src.row(self.x, y, W);
            let above = src.row(self.x, y - 1, W);
            let below = src.row(self.x, y + 1, W);
            for (x, (&a, &pixel)) in row.iter().zip(dst.row(self.x, y, W)).enumerate() {
                if band != 3
                    && (x < 2
                        || x + 2 >= row.len()
                        || (row.get(x - 1) == Some(&a)
                            && row.get(x + 1) == Some(&a)
                            && above.get(x) == Some(&a)
                            && below.get(x) == Some(&a)))
                {
                    continue;
                }
                // BT.601 满量程码值差。直接对 RGB 差做线性变换，两个色差分量独立于亮度。
                let diff =
                    |shift: u32| f64::from((a >> shift) & 255) - f64::from((pixel >> shift) & 255);
                let (r, g, b) = (diff(16), diff(8), diff(0));
                let dy = g + 0.299 * (r - g) + 0.114 * (b - g);
                visit(usize::from(self.x) + x, y, pixel, dy * dy);
                luma += dy * dy;
                chroma += (((b - dy) / 1.772).powi(2) + ((r - dy) / 1.402).powi(2)) / 2.0;
                count += 1;
            }
        }
        assert!(count > 0);
        (luma / f64::from(count), chroma / f64::from(count))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Errors {
    pub text: f64,
    pub line: f64,
    pub edge: f64,
    pub gray: f64,
    pub tint: f64,
}

impl Errors {
    pub fn mean(frames: impl Iterator<Item = Self>) -> Self {
        let mut sum = Self::default();
        let mut n = 0.0;
        for r in frames {
            sum.text += r.text;
            sum.line += r.line;
            sum.edge += r.edge;
            sum.gray += r.gray;
            sum.tint += r.tint;
            n += 1.0;
        }
        assert!(n > 0.0);
        Self {
            text: sum.text / n,
            line: sum.line / n,
            edge: sum.edge / n,
            gray: sum.gray / n,
            tint: sum.tint / n,
        }
    }

    pub fn within(self, reference: Self) -> bool {
        self.text <= 2.0 * reference.text
            && self.line <= 2.0 * reference.line
            && self.edge <= 2.0 * reference.edge
            && self.gray <= 2.0 * reference.gray
            && self.tint <= 2.0 * reference.tint
    }

    pub fn csv(self) -> String {
        let Self {
            text,
            line,
            edge,
            gray,
            tint,
        } = self;
        format!("{text:.6},{line:.6},{edge:.6},{gray:.6},{tint:.6}")
    }
}
