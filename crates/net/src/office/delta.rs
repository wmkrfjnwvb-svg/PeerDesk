//! Experimental alternate representation inside the original datagram budget.
//! A shadow encoder supplies lengths and timing, never receiver pixels.
use super::{background, strip, tile, Arc, Screen};
use peerdesk_core::{
    video::{EncodedFrame, FrameHeader, VideoDecoder, FRAME_HEADER_LEN},
    Error,
};
use std::sync::Mutex;
pub(crate) const TAG: &[u8; 4] = b"PDX1";
const BAD: Error = Error::Inconsistent("invalid strip frame");

#[derive(Default)]
pub(crate) struct Sender {
    last: Option<Arc<Screen>>,
    active: bool,
    tiles: Option<Vec<tile::Packet>>,
    stable: u64,
    colors: Option<Vec<Vec<u8>>>,
}
impl Sender {
    #[allow(dead_code)] // Native encoder only.
    pub(crate) fn active(&self) -> bool {
        self.active
    }
    pub(crate) fn adapt(&mut self, rgb: &Arc<Screen>, f: &mut EncodedFrame, now: u64) -> bool {
        let Some(old) = self.last.replace(rgb.clone()) else {
            return true;
        };
        if f.key {
            self.active = false;
            self.tiles = None;
            self.colors = None;
            self.stable = now;
            return true;
        }
        let same = Arc::ptr_eq(&old, rgb) || old == *rgb;
        let quiet = now.saturating_sub(self.stable);
        if !same {
            self.stable = now;
        }
        if !self.active && (same || quiet < 2_000_000 || now > 3_200_000) {
            return true;
        }
        let Some(payload) = f.payload.get_mut(FRAME_HEADER_LEN..) else {
            return false;
        };
        let Some((tag, rest)) = payload.split_first_chunk_mut::<4>() else {
            return !self.active;
        };
        let Some((size, body)) = rest.split_first_chunk_mut::<2>() else {
            return !self.active;
        };
        if same {
            *size = [0, 0];
            let tiles = self.tiles.get_or_insert_with(|| {
                let mut t = tile::encode_priority(1, rgb.width(), rgb.height(), rgb.pixels())
                    .unwrap_or_default();
                t.reverse();
                t
            });
            let mut dst = &mut *body;
            dst.fill(0);
            while let Some(i) = tiles.iter().rposition(|p| p.bytes.len() + 2 <= dst.len()) {
                let packet = tiles.remove(i);
                let Some((len, tail)) = dst.split_first_chunk_mut::<2>() else {
                    return false;
                };
                let Some((data, next)) = tail.split_at_mut_checked(packet.bytes.len()) else {
                    return false;
                };
                let Ok(n) = u16::try_from(data.len()) else {
                    return false;
                };
                *len = n.to_le_bytes();
                data.copy_from_slice(&packet.bytes);
                dst = next;
            }
            if tiles.is_empty() && dst.len() >= 26 {
                let colors = self.colors.get_or_insert_with(|| background::encode(rgb));
                while let Some((block, next)) = dst.split_first_chunk_mut::<26>() {
                    let Some(packet) = colors.pop() else { break };
                    let (len, content) = block.split_at_mut(2);
                    len.copy_from_slice(&24u16.to_le_bytes());
                    content.copy_from_slice(&packet);
                    dst = next;
                }
            }
        } else {
            let change = strip::encode(&old, rgb).map(|b| (1, b)).or_else(|| {
                self.active
                    .then(|| super::edit::encode(&old, rgb))
                    .flatten()
                    .map(|b| (2, b))
                    .or_else(|| {
                        self.active
                            .then(|| super::drag::encode(&old, rgb))
                            .flatten()
                            .map(|b| (3, b))
                    })
            });
            let Some((kind, bytes)) = change else {
                return !self.active;
            };
            let Some((code, body)) = body.split_first_mut() else {
                return !self.active;
            };
            let Ok(n) = u16::try_from(bytes.len() + 1) else {
                return !self.active;
            };
            let Some((head, tail)) = body.split_at_mut_checked(bytes.len()) else {
                return !self.active;
            };
            *code = kind;
            *size = n.to_le_bytes();
            head.copy_from_slice(&bytes);
            tail.fill(0);
            self.tiles = None;
            self.colors = None;
        }
        *tag = *TAG;
        self.active = true;
        true
    }
}
#[derive(Clone, Default)]
pub(crate) struct Display(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    anchor: Option<Arc<Screen>>,
    active: bool,
}
impl Display {
    pub(crate) fn wrap(&self, inner: Box<dyn VideoDecoder>, on: bool) -> Box<dyn VideoDecoder> {
        if on {
            Box::new(Decoder {
                inner,
                view: self.clone(),
                output: None,
            })
        } else {
            inner
        }
    }
    pub(crate) fn update(&self, s: &Arc<Screen>) {
        if let Ok(mut v) = self.0.lock() {
            v.anchor = Some(s.clone())
        }
    }
    pub(crate) fn active(&self) -> bool {
        self.0.lock().is_ok_and(|v| v.active)
    }
}
struct Decoder {
    inner: Box<dyn VideoDecoder>,
    view: Display,
    // The display anchor, decoder and GUI all read the same immutable pixels.
    output: Option<Arc<Screen>>,
}
impl VideoDecoder for Decoder {
    fn backend(&self) -> String {
        self.inner.backend()
    }
    fn synchronous_pixels(&self) -> bool {
        !self.view.active() && self.inner.synchronous_pixels()
    }
    fn decode_picture(
        &mut self,
        h: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<peerdesk_core::frame::Picture>, Error> {
        if !h.key && data.starts_with(TAG) {
            if self.decode(h, data)?.is_none() {
                return Ok(None);
            }
            return Ok(self.output.clone().map(peerdesk_core::frame::Picture::Rgb));
        }
        {
            let mut v = self.view.0.lock().map_err(|_| BAD)?;
            if v.active && !h.key {
                return Err(BAD);
            }
            v.active = false;
            v.anchor = None;
            self.output = None;
        }
        self.inner.decode_picture(h, data)
    }
    fn screen(&self) -> Option<&Screen> {
        self.output.as_deref().or_else(|| self.inner.screen())
    }
    fn decode(&mut self, h: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        let mut v = self.view.0.lock().map_err(|_| BAD)?;
        if h.key || !data.starts_with(TAG) {
            if v.active && !h.key {
                return Err(BAD);
            }
            self.output = None;
            v.active = false;
            return self.inner.decode(h, data);
        }
        let old = v.anchor.as_ref().ok_or(BAD)?;
        if (h.width, h.height) != (old.width(), old.height()) {
            return Err(BAD);
        }
        let (len, mut rest) = data
            .get(4..)
            .and_then(|v| v.split_first_chunk::<2>())
            .ok_or(BAD)?;
        let n = usize::from(u16::from_le_bytes(*len));
        let out = if n > 0 {
            let (&kind, bytes) = rest.get(..n).and_then(|s| s.split_first()).ok_or(BAD)?;
            match kind {
                1 => strip::apply(old, bytes),
                2 if v.active => super::edit::apply(old, bytes),
                3 if v.active => super::drag::apply(old, bytes),
                _ => None,
            }
            .ok_or(BAD)?
        } else {
            if !v.active {
                return Err(BAD);
            }
            let mut dst = old.pixels().to_vec();
            while let Some((len, tail)) = rest.split_first_chunk::<2>() {
                let n = usize::from(u16::from_le_bytes(*len));
                if n == 0 {
                    break;
                }
                let (patch, next) = tail.split_at_checked(n).ok_or(BAD)?;
                if patch.first() == Some(&background::TAG) {
                    background::apply(patch, h.width, h.height, &mut dst).ok_or(BAD)?;
                } else {
                    tile::apply(patch, 1, h.width, h.height, &mut dst).map_err(|_| BAD)?;
                }
                rest = next;
            }
            Screen::from_pixels(h.width, h.height, dst)?
        };
        v.active = true;
        let out = Arc::new(out);
        v.anchor = Some(Arc::clone(&out));
        self.output = Some(out);
        Ok(self.output.as_deref())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;
    use peerdesk_core::{
        frame::Picture,
        video::{Codec, TileDecoder},
    };

    #[test]
    fn shared_anchor_survives_a_bad_patch_and_held_frames_stay_immutable() {
        let display = Display::default();
        let mut decoder = display.wrap(Box::new(TileDecoder::new()), true);
        display.update(&Arc::new(Screen::new(8, 8, 0)));
        display.0.lock().unwrap().active = true;
        let h = FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 8,
            height: 8,
        };
        let patch = |color| {
            let block = background::encode(&Screen::new(8, 8, color)).pop().unwrap();
            let mut body = TAG.to_vec();
            body.extend([0, 0, 24, 0]);
            body.extend(block);
            body
        };
        let Some(Picture::Rgb(first)) = decoder.decode_picture(&h, &patch(0x134758)).unwrap()
        else {
            panic!("expected RGB output");
        };
        let is_anchor =
            |s: &Arc<Screen>| Arc::ptr_eq(display.0.lock().unwrap().anchor.as_ref().unwrap(), s);
        assert!(is_anchor(&first));
        assert!(std::ptr::eq(decoder.screen().unwrap(), first.as_ref()));

        let mut truncated = patch(0x246879);
        truncated.pop();
        assert!(decoder.decode_picture(&h, &truncated).is_err());
        assert!(is_anchor(&first));
        let Some(Picture::Rgb(second)) = decoder.decode_picture(&h, &patch(0x246879)).unwrap()
        else {
            panic!("expected RGB output");
        };
        assert!(is_anchor(&second));
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(*first, Screen::new(8, 8, 0x144859));
        assert_eq!(*second, Screen::new(8, 8, 0x25697a));
    }
}
