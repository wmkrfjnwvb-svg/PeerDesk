//! 两端显式选择同一实验版时，表明一份已核验的平移。
//! 尾部 10 或 18 B 在分片之前写入，参与纠错、重发、排队与字节统计。
use super::motion::{Exclusion, Motion, Visible};
use super::{Hint, Proof};
use crate::video::FRAME_HEADER_LEN;
use crate::wire::Reader;

const FIRST: u8 = 100;
const EXCLUSION: u8 = 4;

impl Visible {
    pub(super) fn code(self) -> u8 {
        let m = self.motion;
        let axis = if m.dx > 0 {
            0
        } else if m.dx < 0 {
            1
        } else if m.dy > 0 {
            2
        } else {
            3
        };
        FIRST + axis + if self.exclude.is_some() { EXCLUSION } else { 0 }
    }

    fn append(self, payload: &mut Vec<u8>) {
        let m = self.motion;
        let distance =
            u16::try_from(m.dx.unsigned_abs().max(m.dy.unsigned_abs())).unwrap_or_default();
        for v in [m.x, m.y, m.width, m.height, distance] {
            payload.extend(v.to_be_bytes());
        }
        if let Some(bad) = self.exclude {
            for v in [bad.left, bad.top, bad.right, bad.bottom] {
                payload.extend(v.to_be_bytes());
            }
        }
    }

    fn read(frame: &[u8], code: u8) -> Option<(Self, usize)> {
        let tag = code.checked_sub(FIRST)?;
        if tag > 7 {
            return None;
        }
        let clipped = tag & EXCLUSION != 0;
        let end = frame.len().checked_sub(if clipped { 18 } else { 10 })?;
        if end <= FRAME_HEADER_LEN {
            return None;
        }
        let mut size = Reader::new(frame.get(2..FRAME_HEADER_LEN)?);
        let w = size.u16().ok()?;
        let h = size.u16().ok()?;
        let mut tail = Reader::new(frame.get(end..)?);
        let x = tail.u16().ok()?;
        let y = tail.u16().ok()?;
        let width = tail.u16().ok()?;
        let height = tail.u16().ok()?;
        let amount = tail.u16().ok()?;
        let right = x.checked_add(width)?;
        let bottom = y.checked_add(height)?;
        let horizontal = tag & 2 == 0;
        if amount == 0
            || width == 0
            || height == 0
            || right > w
            || bottom > h
            || amount >= if horizontal { width } else { height }
        {
            return None;
        }
        let shift = if tag & 1 == 0 {
            i32::from(amount)
        } else {
            -i32::from(amount)
        };
        let (dx, dy) = if horizontal { (shift, 0) } else { (0, shift) };
        let exclude = if clipped {
            let r = Exclusion {
                left: tail.u16().ok()?,
                top: tail.u16().ok()?,
                right: tail.u16().ok()?,
                bottom: tail.u16().ok()?,
            };
            if r.left < x
                || r.top < y
                || r.right > right
                || r.bottom > bottom
                || r.left >= r.right
                || r.top >= r.bottom
            {
                return None;
            }
            Some(r)
        } else {
            None
        };
        Some((
            Self {
                motion: Motion {
                    x,
                    y,
                    width,
                    height,
                    dx,
                    dy,
                },
                exclude,
            },
            end,
        ))
    }
}

impl Hint {
    pub(crate) fn append_motion(self, payload: &mut Vec<u8>) {
        if let Proof::Moved(proof) = self.proof {
            proof.append(payload);
        }
    }

    pub(crate) fn unpack_frame(frame: &mut Vec<u8>) -> Option<Self> {
        let &[codec, key, ..] = frame.as_slice() else {
            return None;
        };
        let code = codec & 0x7f;
        if codec & 0x80 == 0 || key & 0x80 == 0 || code < FIRST {
            return Self::unpack(frame);
        }
        let qp = (key & 0x7f) >> 1;
        if key & 1 != 0 || qp > 51 {
            return None;
        }
        let (visible, end) = Visible::read(frame, code)?;
        frame.truncate(end);
        frame.get_mut(..2)?.copy_from_slice(&[1, 0]);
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
        hint.append_motion(&mut bytes);
        hint.pack(&mut bytes);
        (bytes, hint)
    }

    #[test]
    fn adjacent_annex_b_motion_preserves_the_fragment_budget() {
        let (bytes, _) = encoded(12, 0, None);
        assert_eq!(bytes.len(), payload().len(), "相邻增量帧的证明不能改变分片预算");
    }

    #[test]
    fn both_lengths_keep_the_original_bitstream_in_each_direction() {
        let patch = Exclusion {
            left: 23,
            top: 44,
            right: 27,
            bottom: 111,
        };
        for (dx, dy) in [(17, 0), (-1, 0), (0, 35), (0, -27)] {
            for exclude in [None, Some(patch)] {
                let (mut bytes, hint) = encoded(dx, dy, exclude);
                assert_eq!(
                    bytes.len(),
                    payload().len() + if exclude.is_some() { 18 } else { 10 }
                );
                assert_eq!(Hint::unpack_frame(&mut bytes), Some(hint));
                assert_eq!(bytes, payload());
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
        let (valid, _) = encoded(12, 0, None);
        let mut key = valid.clone();
        *key.get_mut(1).unwrap() |= 1;
        let mut truncated = valid.clone();
        truncated.truncate(FRAME_HEADER_LEN + 10);
        for mut bytes in [
            key,
            truncated,
            encoded(0, 0, None).0,
            encoded(310, 0, None).0,
            encoded(0, -236, None).0,
            encoded(12, 0, Some(reversed)).0,
        ] {
            let original = bytes.clone();
            assert_eq!(Hint::unpack_frame(&mut bytes), None);
            assert_eq!(bytes, original);
        }
    }
}
