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
