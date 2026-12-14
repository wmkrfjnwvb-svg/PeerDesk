//! 相邻 H.264 增量帧的宽高和 Annex B 单个起始码可由已知参考与格式恢复。
//! 用等长的 9 字节保存位移和遮挡，不碰切片内容。两端必须显式选择同一实验版本。
mod band;
use super::motion::{Exclusion, Motion, Visible};
use super::{Band, Hint, Proof, ProofFormat};
use crate::video::{Codec, FrameHeader};

const FIRST: u8 = 108;
const PREFIX: usize = 11;
const LIMIT: u128 = 1 << 72;

// 小的坐标放在低位。位置确定后，剩余宽高就是当前矩形可用的进制。
// 线上的上限是 72 位。中间乘积最多为五个 u16 的积。
struct Fields {
    value: u128,
    unit: u128,
}

impl Fields {
    fn push(&mut self, value: u16, range: u16) -> Option<()> {
        if value >= range {
            return None;
        }
        self.value = self
            .value
            .checked_add(self.unit.checked_mul(u128::from(value))?)?;
        self.unit = self.unit.checked_mul(u128::from(range))?;
        Some(())
    }

    fn take(&mut self, range: u16) -> Option<u16> {
        let range = u128::from(range);
        let value = self.value.checked_rem(range)?;
        self.value /= range;
        self.unit = self.unit.checked_mul(range)?;
        u16::try_from(value).ok()
    }

    fn axis_states(&self) -> Option<u128> {
        // 剩余空间均分为横纵两个区间号。零保留给无遮挡。
        Some((LIMIT / self.unit).checked_sub(1)?.isqrt())
    }
}

// 贴边的遮挡只需记录长度和方向。剩余空间保存内部区间的两个格号。
// 只有内部区间或空间不足时才向外取整，绝不复用被遮挡的像素。
struct Interval {
    start: u16,
    end: u16,
    edge_codes: u128,
    grid: u16,
    step: u16,
}

impl Interval {
    fn new(start: u16, end: u16, states: u128) -> Option<Self> {
        let length = end.checked_sub(start)?;
        if length == 0 || states == 0 {
            return None;
        }
        let edges = 2 * u128::from(length);
        let edge_codes = if states > edges { edges } else { 0 };
        let grid = u16::try_from((states - edge_codes).isqrt()).unwrap_or(u16::MAX);
        Some(Self {
            start,
            end,
            edge_codes,
            grid,
            step: length.div_ceil(grid),
        })
    }

    fn encode(&self, a: u16, b: u16) -> Option<u128> {
        if a < self.start || b > self.end || a >= b {
            return None;
        }
        if self.edge_codes != 0 && (a == self.start || b == self.end) {
            return Some(2 * u128::from(b - a - 1) + u128::from(a != self.start));
        }
        let left = (a - self.start) / self.step;
        let right = (b - self.start - 1) / self.step;
        Some(self.edge_codes + u128::from(left) + u128::from(right) * u128::from(self.grid))
    }

    fn decode(&self, code: u128) -> Option<(u16, u16)> {
        if code < self.edge_codes {
            let len = u16::try_from(code / 2).ok()? + 1;
            return Some(if code & 1 == 0 {
                (self.start, self.start + len)
            } else {
                (self.end - len, self.end)
            });
        }
        let pair = code - self.edge_codes;
        let grid = u128::from(self.grid);
        let offset = |v: u128| {
            self.start
                .checked_add(u16::try_from(v).ok()?.checked_mul(self.step)?)
        };
        let left = offset(pair % grid)?;
        let last = offset(pair / grid)?;
        if left > last || last >= self.end {
            return None;
        }
        Some((left, last.saturating_add(self.step).min(self.end)))
    }
}

impl Motion {
    fn extent(self) -> u16 {
        if self.dx == 0 {
            self.height
        } else {
            self.width
        }
    }

    fn axes(self, states: u128) -> Option<(Interval, Interval)> {
        let r = self.overlap()?;
        Some((
            Interval::new(r.left, r.right, states)?,
            Interval::new(r.top, r.bottom, states)?,
        ))
    }

    fn exclusion_code(self, r: Exclusion, states: u128) -> Option<u128> {
        let (x, y) = self.axes(states)?;
        Some(1 + x.encode(r.left, r.right)? + states * y.encode(r.top, r.bottom)?)
    }

    fn exclusion(self, code: u128, states: u128) -> Option<Exclusion> {
        let (x, y) = self.axes(states)?;
        let index = code.checked_sub(1)?;
        if index >= states * states {
            return None;
        }
        let (left, right) = x.decode(index % states)?;
        let (top, bottom) = y.decode(index / states)?;
        Some(Exclusion {
            left,
            top,
            right,
            bottom,
        })
    }
}

impl Visible {
    fn encode(self, width: u16, height: u16) -> Option<(u8, u128)> {
        let m = self.motion;
        let axis = match (m.dx, m.dy) {
            (1.., 0) => 0,
            (..=-1, 0) => 1,
            (0, 1..) => 2,
            (0, ..=-1) => 3,
            _ => return None,
        };
        let distance = u16::try_from(m.dx.unsigned_abs().max(m.dy.unsigned_abs())).ok()?;
        let mut f = Fields { value: 0, unit: 1 };
        f.push(m.x, width)?;
        f.push(m.y, height)?;
        f.push(m.width.checked_sub(1)?, width - m.x)?;
        f.push(m.height.checked_sub(1)?, height - m.y)?;
        f.push(distance - 1, m.extent() - 1)?;
        let states = f.axis_states()?;
        if let Some(patch) = self.exclude {
            f.value += m.exclusion_code(patch, states)? * f.unit;
        }
        (f.value < LIMIT).then_some((axis, f.value))
    }

    fn decode(value: u128, axis: u8, (w, h): (u16, u16)) -> Option<Self> {
        let mut f = Fields { value, unit: 1 };
        let x = f.take(w)?;
        let y = f.take(h)?;
        let width = f.take(w - x)? + 1;
        let height = f.take(h - y)? + 1;
        let horizontal = axis < 2;
        let length = if horizontal { width } else { height };
        let amount = i32::from(f.take(length - 1)?) + 1;
        let signed = if axis & 1 == 0 { amount } else { -amount };
        let (dx, dy) = if horizontal { (signed, 0) } else { (0, signed) };
        let motion = Motion {
            x,
            y,
            width,
            height,
            dx,
            dy,
        };
        let states = f.axis_states()?;
        let exclude = if f.value == 0 {
            None
        } else {
            Some(motion.exclusion(f.value, states)?)
        };
        Some(Self { motion, exclude })
    }
}

// 原相邻矩形占 0..=98，原位移占 108..=123。新格式只为有参考的切片分配保留号。
// key 位保持为 0。旧格式遇到新号拒绝，禁止当作普通 H.264 或关键帧解释。
#[derive(Clone, Copy)]
struct Tag {
    nal: u8,
    axis: u8,
    band: bool,
}

impl Tag {
    fn extended(nal: u8, axis: u8) -> Option<u8> {
        let first = match nal >> 5 {
            1 => 99,
            2 => 103,
            3 => 124,
            _ => return None,
        };
        Some(first + axis)
    }

    fn read(code: u8, format: ProofFormat) -> Option<Self> {
        let code = code.checked_sub(0x80)?;
        let (reference, axis, band) = match code {
            108..=123 => ((code - FIRST) / 4, (code - FIRST) % 4, false),
            99..=106 if format == ProofFormat::StationaryBand => {
                (1 + (code - 99) / 4, (code - 99) % 4, true)
            }
            124..=127 if format == ProofFormat::StationaryBand => (3, code - 124, true),
            _ => return None,
        };
        Some(Self {
            nal: reference << 5 | 1,
            axis,
            band,
        })
    }
}

impl Hint {
    pub(super) fn pack_motion(
        self,
        proof: Visible,
        band: Option<Band>,
        frame: &mut [u8],
    ) -> Option<()> {
        let (header, data) = FrameHeader::parse(frame).ok()?;
        let &[0, 0, 0, 1, nal, _, ..] = data else {
            return None;
        };
        if header.codec != Codec::H264 || header.key || nal & 0x9f != 1 || self.qp > 51 {
            return None;
        }
        let (axis, original) = proof.encode(header.width, header.height)?;
        let extended = band.and_then(|b| {
            Some((
                Tag::extended(nal, axis)?,
                b.encode(proof, (header.width, header.height))?,
            ))
        });
        // 横带不能无损表示时，只发送原位移证明。旧证明允许向外扩大遮挡。
        let (code, value) = extended.unwrap_or((FIRST + (nal >> 5) * 4 + axis, original));
        let bytes = value.to_be_bytes();
        let prefix = frame.get_mut(..PREFIX)?;
        prefix.get_mut(2..)?.copy_from_slice(bytes.get(7..)?);
        prefix
            .get_mut(..2)?
            .copy_from_slice(&[0x80 | code, 0x80 | self.qp << 1]);
        Some(())
    }

    fn motion_tag(frame: &[u8], format: ProofFormat) -> Option<(Tag, u8)> {
        let &[codec, key, ..] = frame else {
            return None;
        };
        let qp = (key & 0x7f) >> 1;
        let tag = Tag::read(codec, format)?;
        (key & 0x81 == 0x80 && qp <= 51 && frame.len() > PREFIX).then_some((tag, qp))
    }

    pub(crate) fn needs_reference_size(frame: &[u8], format: ProofFormat) -> bool {
        Self::motion_tag(frame, format).is_some()
    }

    pub(crate) fn unpack_frame(
        frame: &mut [u8],
        reference: Option<(u16, u16)>,
        format: ProofFormat,
    ) -> Option<Self> {
        let Some((tag, qp)) = Self::motion_tag(frame, format) else {
            return Self::unpack(frame);
        };
        let (w, h) = reference?;
        let mut bytes = [0u8; 16];
        bytes.get_mut(7..)?.copy_from_slice(frame.get(2..PREFIX)?);
        let word = u128::from_be_bytes(bytes);
        let (visible, band) = if tag.band {
            let (visible, band) = Band::decode((w, h), tag.axis, word)?;
            (visible, Some(band))
        } else {
            (Visible::decode(word, tag.axis, (w, h))?, None)
        };
        let [a, b] = w.to_be_bytes();
        let [c, d] = h.to_be_bytes();
        let nal = tag.nal;
        frame
            .get_mut(..PREFIX)?
            .copy_from_slice(&[1, 0, a, b, c, d, 0, 0, 0, 1, nal]);
        Some(Self {
            qp,
            proof: Proof::Moved(visible, band),
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::{Codec, FrameHeader};

    fn payload() -> Vec<u8> {
        FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 320,
            height: 241,
        }
        .frame(&[0, 0, 0, 1, 0x61, 7])
    }

    fn encoded(dx: i32, dy: i32, exclude: Option<Exclusion>) -> (Vec<u8>, Hint) {
        let mut bytes = payload();
        let motion = Motion {
            x: 3,
            y: 5,
            width: 310,
            height: 235,
            dx,
            dy,
        };
        let hint = Hint {
            qp: 35,
            proof: Proof::Moved(Visible { motion, exclude }, None),
        };
        hint.pack(&mut bytes);
        (bytes, hint)
    }

    #[test]
    fn corner_occlusion_keeps_its_exact_edges_on_a_scroll() {
        // 00309 的第 43 帧，遮挡正好贴着重合区左下角。
        let view = Visible {
            motion: Motion {
                x: 732,
                y: 116,
                width: 622,
                height: 604,
                dx: 0,
                dy: -4,
            },
            exclude: Some(Exclusion {
                left: 732,
                top: 446,
                right: 756,
                bottom: 716,
            }),
        };
        let (axis, word) = view.encode(1440, 900).unwrap();
        assert_eq!(Visible::decode(word, axis, (1440, 900)), Some(view));
    }

    #[test]
    fn adjacent_annex_b_motion_preserves_the_fragment_budget() {
        let (bytes, _) = encoded(12, 0, None);
        assert_eq!(
            bytes.len(),
            payload().len(),
            "相邻增量帧的证明不能改变分片预算"
        );
    }

    #[test]
    fn conservative_mask_and_bit_exact_annex_b_in_each_direction() {
        let patch = Exclusion {
            left: 23,
            top: 44,
            right: 27,
            bottom: 111,
        };
        for (dx, dy) in [(17, 0), (-1, 0), (0, 35), (0, -27)] {
            for exclude in [None, Some(patch)] {
                let (mut bytes, hint) = encoded(dx, dy, exclude);
                assert_eq!(bytes.len(), payload().len());
                let decoded =
                    Hint::unpack_frame(&mut bytes, Some((320, 241)), ProofFormat::Motion).unwrap();
                assert_eq!(bytes, payload());
                assert_eq!(decoded.qp, hint.qp);
                match (decoded.proof, hint.proof) {
                    (Proof::Moved(a, None), Proof::Moved(b, None)) => {
                        assert_eq!(a.motion, b.motion);
                        if let Some(excluded) = b.exclude {
                            let safe = a.exclude.unwrap();
                            assert!(safe.left <= excluded.left && safe.top <= excluded.top);
                            assert!(safe.right >= excluded.right && safe.bottom >= excluded.bottom);
                        } else {
                            assert_eq!(a.exclude, None);
                        }
                    }
                    _ => panic!("位移必须保留"),
                }
            }
        }
    }

    #[test]
    fn invalid_proof_never_alters_decoder_input() {
        let reversed = Exclusion {
            left: 29,
            top: 8,
            right: 16,
            bottom: 12,
        };
        for bytes in [
            encoded(0, 0, None).0,
            encoded(310, 0, None).0,
            encoded(0, -236, None).0,
            encoded(12, 0, Some(reversed)).0,
        ] {
            assert_eq!(bytes, payload());
        }
        let (valid, _) = encoded(12, 0, None);
        let mut key = valid.clone();
        *key.get_mut(1).unwrap() |= 1;
        let mut truncated = valid.clone();
        truncated.truncate(PREFIX);
        let mut corrupt = valid.clone();
        corrupt.get_mut(2..PREFIX).unwrap().fill(255);
        for (mut bytes, reference) in [
            (key, Some((320, 241))),
            (truncated, Some((320, 241))),
            (corrupt, Some((320, 241))),
            (valid.clone(), None),
            (valid, Some((0, 3))),
        ] {
            let original = bytes.clone();
            assert_eq!(
                Hint::unpack_frame(&mut bytes, reference, ProofFormat::Motion),
                None
            );
            assert_eq!(bytes, original);
        }
    }

    fn stationary(dx: i32, dy: i32, band: Band) -> Hint {
        let motion = Motion {
            x: 8,
            y: 8,
            width: 128,
            height: 128,
            dx,
            dy,
        };
        let exclude = Some(Exclusion {
            left: 32,
            top: 32,
            right: 96,
            bottom: 96,
        });
        Hint {
            qp: 42,
            proof: Proof::Moved(Visible { motion, exclude }, Some(band)),
        }
    }

    #[test]
    fn opt_in_header_round_trips_each_axis_and_reference_without_changing_length() {
        for (dx, dy) in [(8, 0), (-8, 0), (0, 8), (0, -8)] {
            for nal in [0x21, 0x41, 0x61] {
                for band in [
                    Band {
                        top: 32,
                        bottom: 80,
                    },
                    Band {
                        top: 72,
                        bottom: 96,
                    },
                    Band {
                        top: 32,
                        bottom: 96,
                    },
                ] {
                    let original = FrameHeader {
                        codec: Codec::H264,
                        key: false,
                        width: 320,
                        height: 241,
                    }
                    .frame(&[0, 0, 0, 1, nal, 7]);
                    let mut wire = original.clone();
                    let hint = stationary(dx, dy, band);
                    hint.pack(&mut wire);
                    assert_eq!(wire.len(), original.len());
                    assert!(Hint::needs_reference_size(
                        &wire,
                        ProofFormat::StationaryBand
                    ));
                    assert!(!Hint::needs_reference_size(&wire, ProofFormat::Motion));
                    let packed = wire.clone();
                    for (size, format) in [
                        (None, ProofFormat::StationaryBand),
                        (Some((0, 1)), ProofFormat::StationaryBand),
                        (Some((320, 241)), ProofFormat::Motion),
                    ] {
                        assert_eq!(Hint::unpack_frame(&mut wire, size, format), None);
                        assert_eq!(wire, packed);
                    }
                    assert_eq!(
                        Hint::unpack_frame(
                            &mut wire,
                            Some((320, 241)),
                            ProofFormat::StationaryBand
                        ),
                        Some(hint)
                    );
                    assert_eq!(wire, original);
                }
            }
        }
    }

    #[test]
    fn unrepresentable_detail_keeps_only_the_conservative_motion() {
        let hint = stationary(
            8,
            0,
            Band {
                top: 32,
                bottom: 80,
            },
        );
        let mut wire = FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 320,
            height: 241,
        }
        .frame(&[0, 0, 0, 1, 1, 7]);
        hint.pack(&mut wire);
        let decoded =
            Hint::unpack_frame(&mut wire, Some((320, 241)), ProofFormat::StationaryBand).unwrap();
        assert!(matches!(decoded.proof, Proof::Moved(_, None)));
        let (mut legacy, _) = encoded(12, 0, None);
        assert!(
            Hint::unpack_frame(&mut legacy, Some((320, 241)), ProofFormat::StationaryBand)
                .is_some()
        );
        let mut invalid = payload();
        hint.pack(&mut invalid);
        invalid.get_mut(2..PREFIX).unwrap().fill(255);
        let before = invalid.clone();
        assert_eq!(
            Hint::unpack_frame(&mut invalid, Some((320, 241)), ProofFormat::StationaryBand),
            None
        );
        assert_eq!(invalid, before);
    }

    #[test]
    fn unknown_prefix_and_non_slice_leave_the_input_untouched() {
        let hint = stationary(
            -8,
            0,
            Band {
                top: 32,
                bottom: 64,
            },
        );
        for body in [[0, 0, 1, 0, 0x61, 7], [0, 0, 0, 1, 0x65, 7]] {
            let mut original = FrameHeader {
                codec: Codec::H264,
                key: false,
                width: 320,
                height: 241,
            }
            .frame(&body);
            let before = original.clone();
            hint.pack(&mut original);
            assert_eq!(before, original);
        }
        assert!(!Hint::needs_reference_size(
            &[],
            ProofFormat::StationaryBand
        ));
        for band in [
            Band {
                top: 40,
                bottom: 72,
            },
            Band {
                top: 24,
                bottom: 96,
            },
            Band {
                top: 32,
                bottom: 104,
            },
        ] {
            let mut frame = payload();
            stationary(8, 0, band).pack(&mut frame);
            let decoded =
                Hint::unpack_frame(&mut frame, Some((320, 241)), ProofFormat::Motion).unwrap();
            assert!(matches!(decoded.proof, Proof::Moved(_, None)));
            assert_eq!(frame, payload());
        }
    }
}
