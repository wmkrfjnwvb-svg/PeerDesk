//! H.264 同源恢复实验。仅协商后的两端才可使用紧凑头。
use crate::screen::Screen;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hint {
    span: u8,
    qp: u8,
}

/// 每个屏幕和授权代各自持有，边界变化时整份丢弃。只接受同步 RGB 编码。
#[derive(Default, Debug)]
pub struct Source {
    previous: Option<(u32, Arc<Screen>)>,
    span: u8,
}

impl Source {
    /// 不给无输出或未知 QP 的帧背书。下一次有证据的帧不跨越缺号。
    pub fn for_frame(
        &mut self,
        id: u32,
        rgb: &Arc<Screen>,
        encoded: Option<&crate::video::EncodedFrame>,
    ) -> Option<Hint> {
        let qp = encoded?.qp.filter(|&qp| qp <= 51)?;
        Some(self.measure(id, Arc::clone(rgb), qp))
    }

    /// 只计算连续发布且原尺寸像素逐点相等的区间，跳号和回绕均断开。
    fn measure(&mut self, id: u32, rgb: Arc<Screen>, qp: u8) -> Hint {
        let same = self.previous.as_ref().is_some_and(|(last, old)| {
            last.checked_add(1) == Some(id) && (Arc::ptr_eq(old, &rgb) || *old == rgb)
        });
        self.span = if same {
            self.span.saturating_add(1).min(127)
        } else {
            0
        };
        self.previous = Some((id, rgb));
        Hint {
            span: self.span,
            qp,
        }
    }
}

impl Hint {
    /// 双方均显式开启时复用 H.264 帧头的格式与帧型两字节，保留原尺寸和码流。
    /// 1sssssss 0qqqqqqk，s 为可回溯帧数，q 为软件 QP，k 为关键帧位。
    pub(crate) fn pack(self, frame: &mut [u8]) {
        if let [codec @ 1, key @ 0..=1, ..] = frame {
            if self.qp <= 51 {
                *codec = 0x80 | self.span;
                *key |= self.qp << 1;
            }
        }
    }

    pub(crate) fn unpack(frame: &mut [u8]) -> Option<Self> {
        let [codec, key, ..] = frame else { return None };
        let qp = *key >> 1;
        if *codec & 0x80 == 0 || qp > 51 {
            return None;
        }
        let span = *codec & 0x7f;
        *codec = 1;
        *key &= 1;
        Some(Self { span, qp })
    }
}

#[derive(Debug)]
struct Anchor {
    id: u32,
    reference_qp: u8,
    qp: u8,
    rgb: Arc<Screen>,
    detail: Option<Detail>,
}

impl Anchor {
    fn needs_blend(&mut self, key: bool, qp: u8, rgb: &Screen) -> bool {
        if qp > self.qp {
            return true;
        }
        // 独立帧没有沿用旧块。修复后的 P 帧即使名义 QP 已经追平，还可能跳过了粗糙区域。
        if key {
            return false;
        }
        let old = self.detail.get_or_insert_with(|| detail(&self.rgb));
        let new = detail(rgb);
        if new.absolute > old.absolute {
            return false;
        }
        // 弱纹理也可能来自粗量化。整体边缘变少，但强边缘恢复且重建差在锚帧
        // 的噪声尺度以内时，不让旧纹理盖过新细节。
        let weaker = new.absolute < old.absolute && new.squared <= old.squared;
        weaker || outside_quantization_noise(&self.rgb, self.qp, rgb)
    }
}

#[derive(Default, Debug)]
struct Detail {
    absolute: u64,
    squared: u64,
}

/// 四邻域亮度拉普拉斯。只比较尺寸一致、原始像素相同的两次重建。
fn detail(screen: &Screen) -> Detail {
    let width = usize::from(screen.width());
    let rows = screen.pixels().chunks_exact(width.max(1));
    let triples = rows.clone().zip(rows.clone().skip(1)).zip(rows.skip(2));
    let mut sum = Detail::default();
    for ((above, middle), below) in triples {
        let sides = above.iter().zip(below).skip(1);
        for (line, (&up, &down)) in middle.windows(3).zip(sides) {
            if let &[left, center, right] = line {
                let around = luma(left) + luma(right) + luma(up) + luma(down);
                let edge = u64::from((4 * luma(center)).abs_diff(around));
                sum.absolute += edge;
                sum.squared += edge * edge;
            }
        }
    }
    sum
}

fn luma(p: u32) -> u32 {
    ((p >> 16 & 255) * 2 + (p >> 8 & 255) * 5 + (p & 255)) / 8
}

/// H.264 量化步长乘 16。同一输入的误差可能相关，只取锚帧均匀量化的方差作为差异尺度。
/// 只比较已经解码的同源画面，无法据此知道任何一幅相对采集源的实际误差。
fn outside_quantization_noise(old: &Screen, anchor_qp: u8, new: &Screen) -> bool {
    fn step(qp: u8) -> u64 {
        let step = match qp % 6 {
            0 => 10,
            1 => 11,
            2 => 13,
            3 => 14,
            4 => 16,
            _ => 18,
        };
        step << (qp / 6)
    }
    let bound = step(anchor_qp).pow(2) * old.pixels().len() as u64 / (12 * 16 * 16);
    let mut error = 0;
    for (&left, &right) in old.pixels().iter().zip(new.pixels()) {
        error += u64::from(luma(left).abs_diff(luma(right)).pow(2));
        if error > bound {
            return true;
        }
    }
    false
}

/// 解码器外的实显滤波。保留同源中量化最轻的一幅原始解码，不对合成图递归滤波。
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
            let covered = id
                .checked_sub(old.id)
                .is_some_and(|n| n > 0 && n <= u32::from(hint.span));
            let same_size = old.rgb.width() == rgb.width() && old.rgb.height() == rgb.height();
            // 只有独立帧重建参考图。普通增量更新不能单凭 QP 抬高就回用旧图。
            let recovering = key || old.reference_qp > old.qp;
            if recovering && covered && same_size && old.needs_blend(key, hint.qp, rgb) {
                // P 帧只重编部分区域。接收端没有块级 QP 图，尚未追上锚帧前，
                // 只有量化更粗的新证据可以降低新图权重，避免未更新的块反复变糊。
                old.reference_qp = old.reference_qp.max(hint.qp);
                return Arc::new(blend(&old.rgb, rgb, old.reference_qp - old.qp));
            }
        }
        let shown = Arc::new(rgb.clone());
        self.anchor = Some(Anchor {
            id,
            qp: hint.qp,
            reference_qp: hint.qp,
            rgb: Arc::clone(&shown),
            detail: None,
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
    let denominator = 65_536 + (base << (delta / 6));
    (1024 * 65_536 + denominator / 2) / denominator
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(value: u32) -> Screen {
        Screen::new(2, 2, value * 0x010101)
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
    fn higher_qp_on_a_delta_is_not_a_reference_reset() {
        let mut filter = Filter::default();
        filter.present(211, false, Some(Hint { span: 0, qp: 24 }), &gray(106));
        // 普通 P 帧可以在更高的帧级 QP 下补好局部细节，不能拿前一幅盖回去。
        let delta = filter.present(213, false, Some(Hint { span: 2, qp: 26 }), &gray(100));
        assert_eq!(*delta, gray(100));
        let repair = filter.present(214, true, Some(Hint { span: 3, qp: 42 }), &gray(180));
        assert_ne!(*repair, gray(180));
    }

    #[test]
    fn clean_display_shares_pixels_with_anchor_but_a_blend_cannot_modify_it() {
        let mut filter = Filter::default();
        let fine = filter.present(1, true, Some(Hint { span: 0, qp: 20 }), &gray(100));
        let anchor = filter.anchor.as_ref().unwrap().rgb.pixels().as_ptr();
        assert_eq!(anchor, fine.pixels().as_ptr());
        let repair = filter.present(2, true, Some(Hint { span: 1, qp: 36 }), &gray(170));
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
        filter.present(37, true, Some(Hint { span: 0, qp: 28 }), &gray(110));
        let repair = filter.present(44, true, Some(Hint { span: 7, qp: 47 }), &gray(160));
        // P 帧的 QP 只作用于重编码部分。整个色块仍沿用关键帧的重建值。
        let skipped = filter.present(45, false, Some(Hint { span: 8, qp: 36 }), &gray(160));
        assert_eq!(skipped, repair);
    }

    #[test]
    fn matching_frame_qp_cannot_certify_that_skipped_blocks_have_recovered() {
        for qp in [25, 24] {
            let mut filter = Filter::default();
            filter.present(1, true, Some(Hint { span: 0, qp: 25 }), &gray(102));
            let repair = filter.present(3, true, Some(Hint { span: 2, qp: 51 }), &gray(160));
            let skipped = filter.present(4, false, Some(Hint { span: 3, qp }), &gray(160));
            assert_eq!(skipped, repair);
            let clean = filter.present(5, false, Some(Hint { span: 4, qp }), &gray(101));
            assert_eq!(*clean, gray(101));
        }
    }

    #[test]
    fn a_small_global_residual_cannot_hide_lost_edge_detail_after_repair() {
        let lines = |contrast: u32| {
            let pixels = [
                100 - contrast,
                100 + contrast,
                100 - contrast,
                100 + contrast,
            ]
            .into_iter()
            .cycle()
            .take(16)
            .map(|v: u32| v * 0x010101)
            .collect();
            Screen::from_pixels(4, 4, pixels).unwrap()
        };
        let mut f = Filter::default();
        f.present(1, true, Some(Hint { span: 0, qp: 25 }), &lines(3));
        let repaired = f.present(2, true, Some(Hint { span: 1, qp: 51 }), &lines(0));
        assert_ne!(*repaired, lines(0));
        let blurred = f.present(3, false, Some(Hint { span: 2, qp: 24 }), &lines(0));
        assert_eq!(blurred, repaired);
        let finer = f.present(4, false, Some(Hint { span: 3, qp: 22 }), &lines(8));
        assert_eq!(*finer, lines(8));
    }

    #[test]
    fn isolated_edges_can_recover_while_weak_quantization_texture_falls() {
        let lines = |values: [u32; 8]| {
            let pixels = values
                .into_iter()
                .cycle()
                .take(32)
                .map(|y| y * 0x010101)
                .collect();
            Screen::from_pixels(8, 4, pixels).unwrap()
        };
        let mut f = Filter::default();
        let noisy = lines([97, 103, 97, 103, 97, 103, 97, 103]);
        let sharp = lines([100, 100, 100, 114, 100, 100, 100, 100]);
        f.present(1, false, Some(Hint { span: 0, qp: 36 }), &noisy);
        f.present(2, true, Some(Hint { span: 1, qp: 50 }), &lines([100; 8]));
        let shown = f.present(3, false, Some(Hint { span: 2, qp: 28 }), &sharp);
        assert_eq!(*shown, sharp);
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
        assert_eq!(gap.span, 0);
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
                    let hint = Hint { span, qp };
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
        let fine = Hint { span: 0, qp: 12 };
        let rough = Hint { span: 127, qp: 51 };
        filter.present(1, true, Some(fine), &gray(5));
        assert_eq!(*filter.present(2, true, None, &gray(90)), gray(90));
        assert_eq!(*filter.present(3, true, Some(rough), &gray(180)), gray(180));
        filter.present(4, true, Some(fine), &gray(5));
        let small = Screen::new(1, 2, 0xff0000);
        assert_eq!(*filter.present(5, true, Some(rough), &small), small);
        filter.present(u32::MAX, true, Some(fine), &gray(5));
        assert_eq!(*filter.present(1, true, Some(rough), &gray(90)), gray(90));
    }
}
