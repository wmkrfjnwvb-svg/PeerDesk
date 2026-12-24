//! H.264 同源恢复。仅协商后的两端才可使用紧凑头。
mod detail;
pub mod motion;
mod motion_wire;
mod moved;
mod presentation;
pub(crate) use presentation::Presentation;
mod region;
mod stationary;
use crate::screen::Screen;
use region::Damage;
use stationary::Band;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Proof {
    Whole(u8),
    Adjacent(Damage),
    Moved(motion::Visible, Option<Band>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint {
    proof: Proof,
    qp: u8,
}

/// 每个屏幕和授权代各自持有，边界变化时整份丢弃。只接受同步 RGB 编码。
#[derive(Default, Debug)]
pub struct Source {
    format: ProofFormat,
    previous: Option<(u32, Arc<Screen>)>,
    after_repair: bool,
    original_size: bool,
    span: u8,
}

/// 只在两端已选定同一格式的会话使用。默认只识别原位移语法。
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofFormat {
    #[default]
    Motion,
    StationaryBand,
}

impl Source {
    #[must_use]
    pub fn with_format(format: ProofFormat) -> Self {
        Self {
            format,
            ..Self::default()
        }
    }

    /// 不给无输出或未知 QP 的帧背书。下一次有证据的帧不跨越缺号。
    pub fn for_frame(
        &mut self,
        id: u32,
        rgb: &Arc<Screen>,
        encoded: Option<&crate::video::EncodedFrame>,
    ) -> Option<Hint> {
        let encoded = encoded?;
        let qp = encoded.qp.filter(|&qp| qp <= 51)?;
        if encoded.key {
            self.after_repair = false;
        }
        let mut hint = self.measure(id, Arc::clone(rgb), qp);
        let original_size =
            crate::video::FrameHeader::parse(&encoded.payload).is_ok_and(|(h, _)| {
                h.codec == crate::video::Codec::H264
                    && h.key == encoded.key
                    && (h.width, h.height) == (rgb.width(), rgb.height())
            });
        if matches!(hint.proof, Proof::Moved(..))
            && (!original_size || !self.original_size || encoded.key)
        {
            hint.proof = Proof::Whole(0);
        }
        self.original_size = original_size;
        if encoded.key {
            self.after_repair = hint.same_as_previous();
        }
        Some(hint)
    }

    /// 只计算连续发布且原尺寸像素逐点相等的区间，跳号和回绕均断开。
    fn measure(&mut self, id: u32, rgb: Arc<Screen>, qp: u8) -> Hint {
        let previous = self
            .previous
            .as_ref()
            .and_then(|(last, old)| (last.checked_add(1) == Some(id)).then_some(old));
        let same = previous.is_some_and(|old| Arc::ptr_eq(old, &rgb) || *old == rgb);
        self.span = if same {
            self.span.saturating_add(1).min(127)
        } else {
            0
        };
        let proof = if self.after_repair && !same {
            previous
                .and_then(|old| {
                    motion::Visible::detect(old, &rgb)
                        .map(|m| {
                            let band = match self.format {
                                ProofFormat::Motion => None,
                                ProofFormat::StationaryBand => {
                                    m.exclude.and_then(|rect| Band::prove(rect, old, &rgb))
                                }
                            };
                            Proof::Moved(m, band)
                        })
                        .or_else(|| Damage::measure(old, &rgb).map(Proof::Adjacent))
                })
                .unwrap_or(Proof::Whole(0))
        } else {
            Proof::Whole(self.span)
        };
        self.previous = Some((id, rgb));
        Hint { proof, qp }
    }
}

impl Hint {
    /// Exact lineage of an independent display layer. Bit j of the mask invalidates
    /// grid cell j of a 4×4 grid. A move excludes newly exposed or occluded pixels.
    #[cfg(feature = "h264-probe-text")]
    #[must_use]
    pub fn overlay_proof(self, distance: u32, key: bool) -> Option<(u16, Option<motion::Visible>)> {
        match self.proof {
            Proof::Whole(span) if distance > 0 && distance <= u32::from(span) => Some((0, None)),
            Proof::Adjacent(rect) if !key && distance == 1 => Some((rect.mask(), None)),
            Proof::Moved(m, _) if !key && distance == 1 => Some((0, Some(m))),
            Proof::Whole(_) | Proof::Adjacent(_) | Proof::Moved(..) => None,
        }
    }

    pub(crate) const fn same_as_previous(self) -> bool {
        matches!(self.proof, Proof::Whole(1..))
    }

    /// 双方均显式开启时复用 H.264 帧头的格式与帧型两字节，保留原尺寸和码流。
    /// 1sssssss rqqqqqqk。r=0 表示 s 为同源跨度，r=1 表示相邻增量的变化矩形。
    /// q 为软件 QP，k 为关键帧位。区域格式须双方协商同一版本。
    pub(crate) fn pack(self, frame: &mut [u8]) {
        if let Proof::Moved(proof, band) = self.proof {
            // 非标准起始码、空间不足或不合法的证明一律保留原始帧。
            self.pack_motion(proof, band, frame);
            return;
        }
        if let [codec @ 1, key @ 0..=1, ..] = frame {
            if self.qp <= 51 {
                let code = match self.proof {
                    Proof::Whole(span) => span,
                    Proof::Adjacent(rect) if *key == 0 => {
                        *key |= 0x80;
                        rect.code()
                    }
                    Proof::Adjacent(_) | Proof::Moved(..) => return,
                };
                *codec = 0x80 | code;
                *key |= self.qp << 1;
            }
        }
    }

    pub(crate) fn unpack(frame: &mut [u8]) -> Option<Self> {
        let [codec, key, ..] = frame else { return None };
        let qp = (*key & 0x7f) >> 1;
        if *codec & 0x80 == 0 || qp > 51 {
            return None;
        }
        let code = *codec & 0x7f;
        let proof = if *key & 0x80 == 0 {
            Proof::Whole(code)
        } else if *key & 1 == 0 {
            Proof::Adjacent(Damage::parse(code)?)
        } else {
            return None;
        };
        *codec = 1;
        *key &= 1;
        Some(Self { proof, qp })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Quality {
    qp: u8,
    reference_qp: u8,
}

impl Quality {
    fn new(qp: u8) -> Self {
        Self {
            qp,
            reference_qp: qp,
        }
    }

    /// 返回要混合的量化差。无证明或量化已经追上时，改用本次原始解码。
    fn advance(&mut self, unchanged: bool, key: bool, qp: u8) -> Option<u8> {
        let recovering = key || self.reference_qp > self.qp;
        if unchanged && recovering && qp > self.qp {
            // P 帧可能没有重编这个区域，不能因整帧 QP 下降就撤销原有保护。
            self.reference_qp = self.reference_qp.max(qp);
            return Some(self.reference_qp - self.qp);
        }
        *self = Self::new(qp);
        None
    }
}

#[derive(Debug)]
struct Anchor {
    id: u32,
    quality: [Quality; 16],
    pixel_quality: Option<Vec<moved::Run>>,
    rgb: Arc<Screen>,
}

impl Anchor {
    fn damage(&self, id: u32, key: bool, proof: Proof, rgb: &Screen) -> Option<u16> {
        if (self.rgb.width(), self.rgb.height()) != (rgb.width(), rgb.height()) {
            return None;
        }
        let distance = id.checked_sub(self.id)?;
        match proof {
            Proof::Whole(span) if distance > 0 && distance <= u32::from(span) => Some(0),
            Proof::Adjacent(rect) if !key && distance == 1 => Some(rect.mask()),
            Proof::Moved(..) if !key && distance == 1 => Some(0),
            Proof::Whole(_) | Proof::Adjacent(_) | Proof::Moved(..) => None,
        }
    }

    fn advance(&mut self, id: u32, key: bool, hint: Hint, rgb: &Screen) -> Option<Arc<Screen>> {
        let changed = self.damage(id, key, hint.proof, rgb)?;
        if self.pixel_quality.is_some() || matches!(hint.proof, Proof::Moved(..)) {
            return self.move_pixels(id, key, hint, rgb);
        }
        self.id = id;
        let mut deltas = [None; 16];
        for (index, (quality, delta)) in self.quality.iter_mut().zip(&mut deltas).enumerate() {
            *delta = quality.advance(changed & (1 << index) == 0, key, hint.qp);
        }
        if deltas.iter().all(Option::is_none) {
            self.rgb = Arc::new(rgb.clone());
            return Some(Arc::clone(&self.rgb));
        }
        if let Some(first) = deltas.first().copied().flatten() {
            if deltas.iter().all(|d| *d == Some(first)) {
                return Some(Arc::new(blend(&self.rgb, rgb, first)));
            }
        }
        Some(Arc::new(region::compose(&mut self.rgb, rgb, deltas)))
    }
}

/// 解码器外的实显滤波。每块的参考只来自未经过融合的原始解码。
#[derive(Default, Debug)]
pub struct Filter {
    anchor: Option<Anchor>,
}

impl Filter {
    pub fn present(&mut self, id: u32, key: bool, hint: Option<Hint>, rgb: &Screen) -> Arc<Screen> {
        let Some(hint) = hint else {
            self.anchor = None;
            return Arc::new(rgb.clone());
        };
        if let Some(old) = &mut self.anchor {
            if let Some(shown) = old.advance(id, key, hint, rgb) {
                return shown;
            }
        }
        let shown = Arc::new(rgb.clone());
        self.anchor = Some(Anchor {
            id,
            quality: [Quality::new(hint.qp); 16],
            pixel_quality: None,
            rgb: Arc::clone(&shown),
        });
        shown
    }
}

// H.264 的量化步长每增加 6 QP 翻倍。两次重建的误差可能相关，按步长倒数加权。
// 权重每帧计算一次，像素用定点插值。融合只用于输出，原解码参考不变。
fn blend(old: &Screen, new: &Screen, delta: u8) -> Screen {
    let weight = weight_for(delta);
    let mut out = old.clone();
    let mut incoming = new.pixels().iter();
    for y in 0..out.height() {
        for (a, b) in out.row_mut(0, y, old.width()).iter_mut().zip(&mut incoming) {
            *a = mix_rgb(*a, *b, weight);
        }
    }
    out
}

// 每色的加权和最大为 255 × 1024 + 512 < 2^18。每隔 20 位放一色，
// 三路乘加互不进位，舍入和逐色计算完全一致。最高一色也不会溢出 u64。
fn mix_rgb(old: u32, new: u32, weight: u32) -> u32 {
    let spread = |pixel: u32| {
        u64::from(pixel & 0xff)
            | (u64::from(pixel & 0xff00) << 12)
            | (u64::from(pixel & 0xff0000) << 24)
    };
    let bias = 512 * (1 + (1 << 20) + (1 << 40));
    let mixed =
        (spread(old) * u64::from(1024 - weight) + spread(new) * u64::from(weight) + bias) >> 10;
    let rgb = (mixed & 0xff) | ((mixed >> 12) & 0xff00) | ((mixed >> 24) & 0xff0000);
    u32::try_from(rgb).unwrap_or_default()
}

fn weight_for(delta: u8) -> u32 {
    // 2^(r/6) 的 Q16 表，r 为 QP 差除以 6 的余数。各架构上取整一致。
    let steps = [65_536u32, 73_562, 82_570, 92_682, 104_032, 116_772];
    let base = steps.get(usize::from(delta % 6)).copied().unwrap_or(65_536);
    let denominator = 65_536 + (u64::from(base) << (delta / 6));
    u32::try_from((1024 * 65_536 + denominator / 2) / denominator).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(value: u32) -> Screen {
        Screen::new(2, 2, value * 0x010101)
    }

    #[test]
    fn surface_is_read_only_for_real_repair_and_has_identical_recovered_pixels() {
        use crate::frame::{Nv12, Picture, TestGpuFrame};
        let make = |v| Nv12::new(2, 2, vec![v, v, v, v, 128, 128]).unwrap();
        let a = Arc::new(TestGpuFrame::new(make(100)));
        let b = Arc::new(TestGpuFrame::new(make(190)));
        let fine = Hint {
            proof: Proof::Whole(0),
            qp: 12,
        };
        let coarse = Hint {
            proof: Proof::Whole(1),
            qp: 48,
        };
        let mut direct = Presentation::default();
        let mut cpu = Presentation::default();
        for i in 1..=10 {
            let out = direct.show(i, i == 1, Some(fine), Picture::Gpu(a.clone()));
            assert!(matches!(out, Picture::Gpu(_)));
            cpu.show(i, i == 1, Some(fine), Picture::Nv12(Arc::new(make(100))));
        }
        assert_eq!(a.reads(), 0);
        let actual = direct.show(11, true, Some(coarse), Picture::Gpu(b.clone()));
        let expected = cpu.show(11, true, Some(coarse), Picture::Nv12(Arc::new(make(190))));
        assert!(matches!(actual, Picture::Rgb(_)));
        assert_eq!(actual.to_screen().unwrap(), expected.to_screen().unwrap());
        assert_eq!((a.reads(), b.reads()), (1, 1));
    }

    #[test]
    fn negotiated_display_repairs_a_coarse_key_and_preserves_native_delta() {
        use crate::frame::{Nv12, Picture};
        let picture = |y| {
            Picture::Nv12(Arc::new(
                Nv12::new(2, 2, vec![y, y, y, y, 128, 128]).unwrap(),
            ))
        };
        let mut display = Presentation::default();
        let fine = Hint {
            proof: Proof::Whole(0),
            qp: 12,
        };
        let coarse = Hint {
            proof: Proof::Whole(1),
            qp: 48,
        };
        let first = display.show(1, true, Some(fine), picture(100));
        assert!(matches!(first, Picture::Nv12(_)));
        let repaired = display.show(2, true, Some(coarse), picture(190));
        assert!(matches!(repaired, Picture::Rgb(_)));
        assert!(
            repaired.to_screen().unwrap().pixels()[0]
                < picture(130).to_screen().unwrap().pixels()[0]
        );
        let changed = display.show(3, false, Some(fine), picture(40));
        assert!(matches!(changed, Picture::Nv12(_)));
        let missing = display.show(4, true, None, picture(120));
        assert!(matches!(missing, Picture::Nv12(_)));
        let later = display.show(5, true, Some(coarse), picture(180));
        assert!(matches!(later, Picture::Nv12(_)));
    }

    #[test]
    fn every_component_pair_and_qp_step_matches_scalar_rounding() {
        let rgb = |r, g, b| r << 16 | g << 8 | b;
        let picture = |old| {
            let colors = (0..=65535u32)
                .map(|pair| {
                    let (x, y) = (pair >> 8, pair & 255);
                    if old {
                        rgb(x, y, 255 - x)
                    } else {
                        rgb(y, 255 - x, y)
                    }
                })
                .collect();
            Screen::from_pixels(256, 256, colors).unwrap()
        };
        let (old, new) = (picture(true), picture(false));
        for delta in 1..=51 {
            let weight = weight_for(delta);
            let displayed = blend(&old, &new, delta);
            for ((a, b), pixel) in old
                .pixels()
                .iter()
                .zip(new.pixels())
                .zip(displayed.pixels())
            {
                let channel = |shift: u32| {
                    let left = (*a >> shift) & 255;
                    let right = (*b >> shift) & 255;
                    (left * (1024 - weight) + right * weight + 512) >> 10
                };
                assert_eq!(*pixel, rgb(channel(16), channel(8), channel(0)));
            }
        }
    }

    #[test]
    fn a_new_pixel_invalidates_its_region_without_blurring_unmodified_regions() {
        let mut source = Source::default();
        let mut filter = Filter::default();
        let clean = Arc::new(Screen::new(65, 67, 0x606060));
        let prior = Screen::new(65, 67, 0x626262);
        let decoded = Screen::new(65, 67, 0x888888);
        let mut transfer = |id, rgb, qp, key| {
            let encoded = crate::video::EncodedFrame {
                key,
                payload: Vec::new(),
                qp: Some(qp),
            };
            let hint = source.for_frame(id, rgb, Some(&encoded)).unwrap();
            let mut bytes = [1, u8::from(key)];
            hint.pack(&mut bytes);
            Hint::unpack(&mut bytes).unwrap()
        };
        let original = transfer(1, &clean, 16, true);
        filter.present(1, true, Some(original), &prior);
        let recovery = transfer(2, &clean, 42, true);
        let kept = filter.present(2, true, Some(recovery), &decoded);
        assert_ne!(*kept, decoded);
        let mut changed = (*clean).clone();
        changed.row_mut(64, 66, 1).fill(7);
        let changed = Arc::new(changed);
        let input = transfer(3, &changed, 40, false);
        assert!(!input.same_as_previous());
        let shown = filter.present(3, false, Some(input), &decoded);
        assert_eq!(
            shown.pixels().last(),
            decoded.pixels().last(),
            "变化像素立即替换"
        );
        assert_eq!(
            shown.pixels().first(),
            kept.pixels().first(),
            "未动区域仍有新证明"
        );
        let refinement = transfer(4, &changed, 30, false);
        let next = filter.present(4, false, Some(refinement), &decoded);
        assert_eq!(shown, next, "失效区域不能因细化而复活");
        let _ = transfer(5, &clean, 32, false);
        let skipped = transfer(6, &changed, 32, false);
        assert_eq!(*filter.present(6, false, Some(skipped), &decoded), decoded);
    }

    #[test]
    fn repaired_again_uses_the_latest_unfiltered_decode_in_each_region() {
        let mut filter = Filter::default();
        let screen = |pixel| Screen::new(17, 19, pixel * 0x010101_u32);
        let mut update = |id, key, proof, qp, value| {
            filter.present(id, key, Some(Hint { proof, qp }), &screen(value))
        };
        update(1, true, Proof::Whole(0), 12, 90);
        update(2, true, Proof::Whole(1), 43, 140);
        let rect = Damage::parse(0).unwrap();
        let moving = update(3, false, Proof::Adjacent(rect), 40, 30);
        assert_eq!(moving.pixels().first(), screen(30).pixels().first());
        let fine = update(4, false, Proof::Whole(1), 28, 45);
        assert_eq!(fine.pixels().first(), screen(45).pixels().first());
        assert_eq!(
            fine.pixels().last(),
            blend(&screen(90), &screen(45), 31).pixels().last()
        );
        // 两帧没能显示，跨度仍覆盖最新见到的画面，上次发生变化的区域已经有新的清晰解码。
        let repaired = update(7, true, Proof::Whole(4), 44, 140);
        assert_eq!(
            repaired.pixels().first(),
            blend(&screen(45), &screen(140), 16).pixels().first()
        );
        assert_eq!(
            repaired.pixels().last(),
            blend(&screen(90), &screen(140), 32).pixels().last()
        );
        let other = update(
            8,
            false,
            Proof::Adjacent(Damage::parse(33).unwrap()),
            39,
            177,
        );
        assert_eq!(
            other.pixels().first(),
            blend(&screen(45), &screen(177), 16).pixels().first(),
            "未动部分只用未融合的原始解码作基准"
        );
        assert_eq!(other.pixels().last(), screen(177).pixels().last());
    }

    #[test]
    fn restoring_motion_moves_only_verified_pixels_and_never_moves_the_new_strip() {
        use crate::video::{Codec, EncodedFrame, FrameHeader};
        let mut source = Source::default();
        let mut rx = Filter::default();
        let mut send = |id, key, qp, pixels: &Arc<Screen>| {
            let frame = EncodedFrame {
                key,
                qp: Some(qp),
                payload: FrameHeader {
                    codec: Codec::H264,
                    key,
                    width: 32,
                    height: 16,
                }
                .frame(&[0, 0, 0, 1, 0x41, 5, 8, 3]),
            };
            let proof = source.for_frame(id, pixels, Some(&frame)).unwrap();
            let mut bytes = frame.payload.clone();
            proof.pack(&mut bytes);
            let decoded =
                Hint::unpack_frame(&mut bytes, Some((32, 16)), ProofFormat::Motion).unwrap();
            assert_eq!(bytes, frame.payload, "传给解码器的帧头和码流必须还原");
            decoded
        };
        let old =
            Arc::new(Screen::from_pixels(32, 16, (1..=512).map(|v| v * 16).collect()).unwrap());
        let flat = Screen::new(32, 16, 0xaaaaaa);
        rx.present(1, true, Some(send(1, true, 15, &old)), &old);
        let preview = rx.present(2, true, Some(send(2, true, 44, &old)), &flat);
        let mut moved = Screen::new(32, 16, 0);
        for y in 0..16 {
            moved.row_mut(5, y, 27).copy_from_slice(old.row(0, y, 27));
        }
        let moved = Arc::new(moved);
        let current = rx.present(3, false, Some(send(3, false, 42, &moved)), &flat);
        assert_eq!(current.row(0, 3, 5), flat.row(0, 3, 5));
        assert_eq!(
            current.row(5, 3, 27),
            preview.row(0, 3, 27),
            "只平移已经逐点核对过的内容"
        );
        let again = rx.present(4, false, Some(send(4, false, 34, &moved)), &flat);
        assert_eq!(*current, *again, "连续细化不能让新露出的区域回用旧像素");
    }

    #[test]
    fn higher_qp_on_a_delta_is_not_a_reference_reset() {
        let mut filter = Filter::default();
        filter.present(
            211,
            false,
            Some(Hint {
                proof: Proof::Whole(0),
                qp: 24,
            }),
            &gray(106),
        );
        // 普通 P 帧可以在更高的帧级 QP 下补好局部细节，不能拿前一幅盖回去。
        let delta = filter.present(
            213,
            false,
            Some(Hint {
                proof: Proof::Whole(2),
                qp: 26,
            }),
            &gray(100),
        );
        assert_eq!(*delta, gray(100));
        let repair = filter.present(
            214,
            true,
            Some(Hint {
                proof: Proof::Whole(3),
                qp: 42,
            }),
            &gray(180),
        );
        assert_ne!(*repair, gray(180));
    }

    #[test]
    fn clean_display_shares_pixels_with_anchor_but_a_blend_cannot_modify_it() {
        let mut filter = Filter::default();
        let fine = filter.present(
            1,
            true,
            Some(Hint {
                proof: Proof::Whole(0),
                qp: 20,
            }),
            &gray(100),
        );
        let anchor = filter.anchor.as_ref().unwrap().rgb.pixels().as_ptr();
        assert_eq!(anchor, fine.pixels().as_ptr());
        let repair = filter.present(
            2,
            true,
            Some(Hint {
                proof: Proof::Whole(1),
                qp: 36,
            }),
            &gray(170),
        );
        assert_ne!(anchor, repair.pixels().as_ptr());
        assert_eq!(
            filter.anchor.as_ref().unwrap().rgb.pixels(),
            gray(100).pixels()
        );
        assert_eq!(fine.pixels(), gray(100).pixels());
    }

    #[test]
    fn coarser_repair_uses_both_decodes_only_for_identical_capture() {
        let mut source = Source::default();
        let mut filter = Filter::default();
        let old = source.measure(17, Arc::new(gray(100)), 21);
        filter.present(17, true, Some(old), &gray(102));
        for id in 18..22 {
            source.measure(id, Arc::new(gray(100)), 19);
        }
        let repair = source.measure(22, Arc::new(gray(100)), 51);
        let shown = filter.present(22, true, Some(repair), &gray(180));
        let luma = shown.pixels().first().copied().unwrap() & 255;
        assert!((103..110).contains(&luma), "显示灰度 {luma}");
        let fine = source.measure(23, Arc::new(gray(100)), 18);
        assert_eq!(
            *filter.present(23, false, Some(fine), &gray(101)),
            gray(101)
        );
        let changed = source.measure(24, Arc::new(gray(170)), 51);
        assert_eq!(
            *filter.present(24, true, Some(changed), &gray(168)),
            gray(168)
        );
    }

    #[test]
    fn a_finer_delta_cannot_make_unchanged_blocks_of_a_coarse_repair_worse() {
        let mut filter = Filter::default();
        filter.present(
            37,
            true,
            Some(Hint {
                proof: Proof::Whole(0),
                qp: 28,
            }),
            &gray(110),
        );
        let repair = filter.present(
            44,
            true,
            Some(Hint {
                proof: Proof::Whole(7),
                qp: 47,
            }),
            &gray(160),
        );
        // P 帧的 QP 只作用于重编码部分。整个色块仍沿用关键帧的重建值。
        let skipped = filter.present(
            45,
            false,
            Some(Hint {
                proof: Proof::Whole(8),
                qp: 36,
            }),
            &gray(160),
        );
        assert_eq!(skipped, repair);
    }

    #[test]
    fn skipped_new_content_cannot_be_bridged_by_a_later_match() {
        let mut source = Source::default();
        let mut filter = Filter::default();
        let first = source.measure(1, Arc::new(gray(10)), 12);
        filter.present(1, true, Some(first), &gray(10));
        source.measure(2, Arc::new(gray(100)), 18);
        let back = source.measure(3, Arc::new(gray(10)), 42);
        assert_eq!(*filter.present(3, true, Some(back), &gray(42)), gray(42));
        let gap = source.measure(5, Arc::new(gray(10)), 51);
        assert_eq!(gap.proof, Proof::Whole(0));
    }

    #[test]
    fn compact_format_requires_both_ends_and_preserves_payload() {
        use crate::video::{Codec, FrameHeader};
        for key in [false, true] {
            let header = FrameHeader {
                codec: Codec::H264,
                key,
                width: 1440,
                height: 900,
            };
            for span in [0, 1, 127] {
                for qp in 0..=51 {
                    let hint = Hint {
                        proof: Proof::Whole(span),
                        qp,
                    };
                    let mut bytes = header.frame(&[7, 6, 5]);
                    let old = bytes.clone();
                    assert_eq!(Hint::unpack(&mut bytes), None);
                    hint.pack(&mut bytes);
                    assert!(FrameHeader::parse(&bytes).is_err());
                    assert_eq!(Hint::unpack(&mut bytes), Some(hint));
                    assert_eq!(bytes, old);
                }
            }
        }
        assert_eq!(Hint::unpack(&mut [0xff, 104]), None);
        assert_eq!(Hint::unpack(&mut [0xff]), None);
    }

    #[test]
    fn missing_proof_or_changed_size_discards_old_pixels() {
        let mut filter = Filter::default();
        let fine = Hint {
            proof: Proof::Whole(0),
            qp: 12,
        };
        let rough = Hint {
            proof: Proof::Whole(127),
            qp: 51,
        };
        filter.present(1, true, Some(fine), &gray(5));
        assert_eq!(*filter.present(2, true, None, &gray(90)), gray(90));
        assert_eq!(*filter.present(3, true, Some(rough), &gray(180)), gray(180));
        filter.present(4, true, Some(fine), &gray(5));
        let small = Screen::new(1, 2, 0xff0000);
        assert_eq!(*filter.present(5, true, Some(rough), &small), small);
        filter.present(u32::MAX, true, Some(fine), &gray(5));
        assert_eq!(*filter.present(1, true, Some(rough), &gray(90)), gray(90));
    }
    #[test]
    fn a_translated_strip_needs_only_two_quality_runs_per_row() {
        let (width, height) = (1440, 900);
        let mut anchor = Anchor {
            id: 1,
            quality: [Quality {
                qp: 12,
                reference_qp: 44,
            }; 16],
            pixel_quality: None,
            rgb: Arc::new(Screen::new(width, height, 0x112233)),
        };
        let hint = Hint {
            proof: Proof::Moved(
                motion::Visible {
                    motion: motion::Motion {
                        x: 0,
                        y: 0,
                        width,
                        height,
                        dx: 8,
                        dy: 0,
                    },
                    exclude: None,
                },
                None,
            ),
            qp: 41,
        };
        let new = Screen::new(width, height, 0xaabbcc);
        let display = anchor.advance(2, false, hint, &new).unwrap();
        for y in 0..height {
            assert_eq!(display.row(0, y, 8), new.row(0, y, 8));
            assert!(display
                .row(8, y, width - 8)
                .iter()
                .all(|&p| p == mix_rgb(0x112233, 0xaabbcc, weight_for(32))));
        }
        let entries = anchor.pixel_quality.as_ref().unwrap().len();
        assert!(
            entries <= 2 * usize::from(height),
            "只有两段质量的每行却共存了 {entries} 项"
        );
    }
    #[test]
    fn moving_behind_a_stationary_strip_cannot_erase_verified_detail() {
        let mut old = Screen::new(32, 16, 0);
        for y in 0..16 {
            for x in 0..32 {
                old.row_mut(x, y, 1)
                    .fill((u32::from(x) + u32::from(y) * 32) * 19);
            }
        }
        let mut next = old.clone();
        for y in 0..16 {
            if (4..8).contains(&y) {
                continue;
            }
            next.row_mut(0, y, 2).fill(0xff);
            next.row_mut(2, y, 30).copy_from_slice(old.row(0, y, 30));
        }
        // 第 8 行只有一个新增像素，不能用上一帧覆盖。第 4 到第 7 行逐点未变。
        next.row_mut(12, 8, 1).fill(0xffffff);
        let mut history = Source::with_format(ProofFormat::StationaryBand);
        let fine = history.measure(1, Arc::new(old.clone()), 12);
        let key = history.measure(2, Arc::new(old), 47);
        history.after_repair = true;
        let change = history.measure(3, Arc::new(next), 42);
        let mut filter = Filter::default();
        let sharp = Screen::new(32, 16, 0);
        let coarse = Screen::new(32, 16, 0xffffff);
        filter.present(1, true, Some(fine), &sharp);
        filter.present(2, true, Some(key), &coarse);
        let actual = filter.present(3, false, Some(change), &coarse);
        assert_eq!(actual.row(12, 8, 1), coarse.row(12, 8, 1));
        assert_ne!(actual.row(12, 5, 1), coarse.row(12, 5, 1), "{change:?}");
    }
}
