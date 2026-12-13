//! 相邻 H.264 增量帧的宽高和 Annex B 单个起始码可由已知参考与格式恢复。
//! 用等长的 9 字节保存位移和遮挡，不碰切片内容。两端必须显式选择同一实验版本。
use super::motion::{Exclusion, Motion, Visible};
use super::{Hint, Proof};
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
        self.value += self.unit * u128::from(value);
        self.unit *= u128::from(range);
        Some(())
    }

    fn take(&mut self, range: u16) -> Option<u16> {
        let range = u128::from(range);
        let value = self.value.checked_rem(range)?;
        self.value /= range;
        self.unit *= range;
        u16::try_from(value).ok()
    }

    fn grid(&self) -> Option<u16> {
        // 四个边各占一个格号，零单独表示没有遮挡。
        let states = (LIMIT / self.unit).checked_sub(1)?;
        Some(u16::try_from(states.isqrt().isqrt()).unwrap_or(u16::MAX))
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

    fn steps(self, grid: u16) -> Option<(u16, u16)> {
        if grid == 0 {
            return None;
        }
        Some((self.width.div_ceil(grid), self.height.div_ceil(grid)))
    }

    fn exclusion_code(self, r: Exclusion, grid: u16) -> Option<u128> {
        let (sx, sy) = self.steps(grid)?;
        if r.left >= r.right
            || r.top >= r.bottom
            || r.right > self.x.checked_add(self.width)?
            || r.bottom > self.y.checked_add(self.height)?
        {
            return None;
        }
        let mut fields = Fields { value: 0, unit: 1 };
        fields.push(r.left.checked_sub(self.x)? / sx, grid)?;
        fields.push(r.top.checked_sub(self.y)? / sy, grid)?;
        fields.push((r.right - self.x - 1) / sx, grid)?;
        fields.push((r.bottom - self.y - 1) / sy, grid)?;
        Some(1 + fields.value)
    }

    // 只向外取整遮挡矩形。宁可放弃额外的旧像素，不能把遮挡的内容再次搬回。
    fn exclusion(self, code: u128, grid: u16) -> Option<Exclusion> {
        let (sx, sy) = self.steps(grid)?;
        let mut fields = Fields {
            value: code.checked_sub(1)?,
            unit: 1,
        };
        let left = fields.take(grid)?.checked_mul(sx)?;
        let top = fields.take(grid)?.checked_mul(sy)?;
        let end_x = fields.take(grid)?.checked_mul(sx)?;
        let end_y = fields.take(grid)?.checked_mul(sy)?;
        if fields.value != 0
            || left > end_x
            || top > end_y
            || end_x >= self.width
            || end_y >= self.height
        {
            return None;
        }
        Some(Exclusion {
            left: self.x + left,
            top: self.y + top,
            right: self.x + end_x.saturating_add(sx).min(self.width),
            bottom: self.y + end_y.saturating_add(sy).min(self.height),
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
        let grid = f.grid()?;
        if let Some(patch) = self.exclude {
            f.value += m.exclusion_code(patch, grid)? * f.unit;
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
        let grid = f.grid()?;
        let exclude = if f.value == 0 {
            None
        } else {
            Some(motion.exclusion(f.value, grid)?)
        };
        Some(Self { motion, exclude })
    }
}

impl Hint {
    pub(super) fn pack_motion(self, proof: Visible, frame: &mut [u8]) -> Option<()> {
        let (header, data) = FrameHeader::parse(frame).ok()?;
        let &[0, 0, 0, 1, nal, _, ..] = data else {
            return None;
        };
        // 仅无 forbidden_zero_bit 的非 IDR 切片。保留 nal_ref_idc。
        if header.codec != Codec::H264 || header.key || nal & 0x9f != 1 || self.qp > 51 {
            return None;
        }
        let (axis, value) = proof.encode(header.width, header.height)?;
        let code = FIRST + (nal >> 5) * 4 + axis;
        let bytes = value.to_be_bytes();
        let prefix = frame.get_mut(..PREFIX)?;
        prefix.get_mut(2..)?.copy_from_slice(bytes.get(7..)?);
        prefix
            .get_mut(..2)?
            .copy_from_slice(&[0x80 | code, 0x80 | self.qp << 1]);
        Some(())
    }

    pub(crate) fn unpack_frame(frame: &mut [u8], reference: Option<(u16, u16)>) -> Option<Self> {
        let &[codec, key, ..] = &*frame else {
            return None;
        };
        let code = codec & 0x7f;
        if codec & 0x80 == 0 || key & 0x80 == 0 || code < FIRST {
            return Self::unpack(frame);
        }
        let tag = code - FIRST;
        let qp = (key & 0x7f) >> 1;
        if tag >= 16 || key & 1 != 0 || qp > 51 || frame.len() <= PREFIX {
            return None;
        }
        let (w, h) = reference?;
        let mut bytes = [0u8; 16];
        bytes.get_mut(7..)?.copy_from_slice(frame.get(2..PREFIX)?);
        let visible = Visible::decode(u128::from_be_bytes(bytes), tag & 3, (w, h))?;
        let [a, b] = w.to_be_bytes();
        let [c, d] = h.to_be_bytes();
        let nal = ((tag >> 2) << 5) | 1;
        frame
            .get_mut(..PREFIX)?
            .copy_from_slice(&[1, 0, a, b, c, d, 0, 0, 0, 1, nal]);
        Some(Self {
            qp,
            proof: Proof::Moved(visible),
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
            proof: Proof::Moved(Visible { motion, exclude }),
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
                let decoded = Hint::unpack_frame(&mut bytes, Some((320, 241))).unwrap();
                assert_eq!(bytes, payload());
                assert_eq!(decoded.qp, hint.qp);
                match (decoded.proof, hint.proof) {
                    (Proof::Moved(a), Proof::Moved(b)) => {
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
            assert_eq!(Hint::unpack_frame(&mut bytes, reference), None);
            assert_eq!(bytes, original);
        }
    }
}
