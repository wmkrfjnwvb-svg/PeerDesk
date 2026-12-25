//! Experimental alternate representation. Unless the scheduler assigns an
//! explicit static refinement budget, a shadow encoder supplies the lengths.
//! Receiver pixels always come from the delivered payloads.
use super::{background, strip, tile, Arc, Screen};
use peerdesk_core::{
    video::{EncodedFrame, FrameHeader, VideoDecoder, FRAME_HEADER_LEN},
    Error,
};
use std::sync::Mutex;
pub(crate) const TAG: &[u8; 4] = b"PDX1";
// 可选的临时底帧号只占用原有填充，不改变普通帧或纠错包的尺寸。
const PREVIEW_BASE: &[u8; 4] = b"PDP1";
const BAD: Error = Error::Inconsistent("invalid strip frame");

#[derive(Default)]
pub(crate) struct Sender {
    last: Option<Arc<Screen>>,
    active: bool,
    pub(crate) bridge: Option<u32>,
    tiles: Option<Vec<tile::Packet>>,
    stable: u64,
    colors: Option<Vec<Vec<u8>>>,
    predict: bool,
    tapered: bool,
    detail_priority: bool,
    exposed: bool,
    refine_budget: usize,
}
impl Sender {
    pub(crate) fn plan(&mut self, plan: peerdesk_core::media::planner::Tiles) {
        self.set_detail_priority(plan.detail);
        self.predict = plan.predict;
        self.tapered = plan.tapered;
        self.set_exposed(plan.exposed);
        self.set_refine_budget(plan.refine_budget);
    }
    #[allow(dead_code)]
    pub(crate) fn set_detail_priority(&mut self, enabled: bool) {
        self.detail_priority = enabled;
    }
    #[allow(dead_code)]
    pub(crate) fn set_exposed(&mut self, enabled: bool) {
        self.exposed = enabled;
    }
    #[allow(dead_code)]
    pub(crate) fn set_refine_budget(&mut self, bytes: usize) {
        self.refine_budget = bytes;
    }
    #[allow(dead_code)] // Native encoder only.
    pub(crate) fn active(&self) -> bool {
        self.active
    }
    #[cfg(feature = "h264-plan-repair")]
    pub(crate) fn scroll(&self, new: &Screen, room: usize) -> Option<Vec<u8>> {
        if self.active {
            return None;
        }
        strip::encode_preview(self.last.as_deref()?, new, room)
    }
    pub(crate) fn adapt(&mut self, rgb: &Arc<Screen>, f: &mut EncodedFrame, now: u64) -> bool {
        // 此次机会只能供本次任务使用。关键帧、回退与没有余量时也要清除。
        let bridge = self.bridge.take();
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
        if !self.active && (same || quiet < 2_000_000 || (now > 3_200_000 && bridge.is_none())) {
            return true;
        }
        let original = f.payload.len();
        let header = FRAME_HEADER_LEN + TAG.len() + 2;
        let budgeted = self.active && same && self.refine_budget > 0 && original >= header;
        if budgeted {
            let background_only = self.tiles.as_ref().is_some_and(Vec::is_empty);
            let cap = if self.tapered {
                // 变化刚停，前半秒给文字三分之一包，背景四分之一包。随后再用足补清额度。
                let limit = if quiet >= 500_000 {
                    self.refine_budget
                } else if background_only {
                    header + 288
                } else {
                    384
                };
                self.refine_budget.min(limit)
            } else if self.predict && background_only {
                // Leave room for a single background block after text drains.
                self.refine_budget.min(header + 26)
            } else {
                self.refine_budget
            };
            f.payload.resize(cap.max(header), 0);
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
        let mut compact = None;
        if same {
            *size = [0, 0];
            let tiles = self.tiles.get_or_insert_with(|| {
                let mut t = tile::encode_priority(1, rgb.width(), rgb.height(), rgb.pixels())
                    .unwrap_or_default();
                t.reverse();
                #[cfg(feature = "h264-plan-repair")]
                if self.predict {
                    tile::refine::prepare(rgb, &mut t);
                    return t;
                }
                if self.detail_priority {
                    // Startup favours large areas. On a stable screen, try the
                    // densest residuals first and break ties in startup order.
                    t.sort_by_key(tile::Packet::detail_density);
                }
                t
            });
            let capacity = body.len();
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
            let mut used = capacity - dst.len();
            if (self.detail_priority || tiles.is_empty()) && dst.len() >= 26 {
                let colors = self.colors.get_or_insert_with(|| background::encode(rgb));
                for block in dst.chunks_exact_mut(26) {
                    let Some(packet) = colors.pop() else { break };
                    let (len, content) = block.split_at_mut(2);
                    len.copy_from_slice(&24u16.to_le_bytes());
                    content.copy_from_slice(&packet);
                    used += 26;
                }
            }
            if budgeted {
                // A patch list may end exactly at the last complete patch.
                // Keep the shadow frame length for empty lists.
                *tag = *TAG;
                f.payload
                    .resize(if used == 0 { original } else { header + used }, 0);
                return true;
            }
        } else {
            let motion = if self.exposed {
                strip::encode_exposed(&old, rgb, body.len().saturating_sub(1))
            } else {
                strip::encode(&old, rgb)
            };
            let change = motion.map(|b| (1, b)).or_else(|| {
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
            if self.predict && kind == 1 {
                compact = Some(header + usize::from(n));
            } else {
                tail.fill(0);
                if let Some(bridge) = bridge.filter(|_| kind == 1) {
                    if let Some((head, _)) = tail.split_first_chunk_mut::<8>() {
                        let (marker, id) = head.split_at_mut(4);
                        marker.copy_from_slice(PREVIEW_BASE);
                        id.copy_from_slice(&bridge.to_le_bytes());
                    }
                }
            }
            self.tiles = None;
            self.colors = None;
        }
        *tag = *TAG;
        if let Some(length) = compact {
            f.payload.truncate(length);
        }
        self.active = true;
        true
    }
}
#[cfg(feature = "h264-plan-repair")]
/// 只投影一个经过接收端检查的完整原片。普通解码器继续等正式参考。
/// 后续只接受紧邻的滚动增量，任一缺口都会停止推演。
pub(crate) fn bridge(
    packet: &[u8],
    presented: u32,
    preview: Option<u32>,
    old: &Screen,
) -> Option<(u32, Screen)> {
    let mut r = peerdesk_core::wire::Reader::new(packet);
    let h = peerdesk_core::proto::VideoHeader::decode(&mut r).ok()?;
    if h.frag_count != 1 || h.frag_index != 0 {
        return None;
    }
    if h.ref_frame.checked_add(1) != Some(h.frame_id) {
        return None;
    }
    let (frame, data) = FrameHeader::parse(r.rest()).ok()?;
    if frame.key
        || frame.codec != peerdesk_core::video::Codec::H264
        || (frame.width, frame.height) != (old.width(), old.height())
    {
        return None;
    }
    let data = data.strip_prefix(TAG)?;
    let (size, rest) = data.split_first_chunk::<2>()?;
    let (motion, tail) = rest.split_at_checked(usize::from(u16::from_le_bytes(*size)))?;
    let patch = motion.strip_prefix(&[1])?;
    if let Some(previous) = preview {
        if previous.checked_add(1)? != h.frame_id {
            return None;
        }
    } else {
        let (id, _) = tail.strip_prefix(PREVIEW_BASE)?.split_first_chunk::<4>()?;
        if u32::from_le_bytes(*id) != presented || presented.checked_add(2)? != h.frame_id {
            return None;
        }
    }
    Some((h.frame_id, strip::apply(old, patch)?))
}
#[cfg(feature = "h264-plan-repair")]
pub(crate) fn draw_scroll(base: u32, old: &Screen, body: &[u8]) -> Option<Screen> {
    let (id, rest) = body.split_first_chunk::<4>()?;
    if u32::from_le_bytes(*id) != base {
        return None;
    }
    strip::apply(old, rest)
}

#[derive(Clone, Default)]
pub(crate) struct Display(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    #[cfg(feature = "h264-plan-repair")]
    scroll: bool,
    anchor: Option<Arc<Screen>>,
    active: bool,
}
impl Display {
    #[cfg(all(feature = "h264-plan-repair", feature = "h264-plan-clock"))]
    pub(crate) fn enable_scroll(&self) {
        if let Ok(mut state) = self.0.lock() {
            state.scroll = true;
        }
    }
    #[cfg(feature = "h264-plan-repair")]
    pub(crate) fn scroll_enabled(&self) -> bool {
        self.0.lock().is_ok_and(|s| s.scroll)
    }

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
                    #[cfg(feature = "h264-plan-repair")]
                    if v.scroll && patch.first() != Some(&tile::TAG) {
                        tile::refine::apply(patch, h.width, h.height, &mut dst).ok_or(BAD)?;
                        rest = next;
                        continue;
                    }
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
mod shared_picture_tests {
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

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]
    use super::*;

    const HEADER: usize = FRAME_HEADER_LEN + TAG.len() + 2;

    fn shadow(len: usize) -> EncodedFrame {
        EncodedFrame {
            payload: vec![0xcc; len],
            key: false,
            qp: None,
        }
    }

    fn active(screen: &Arc<Screen>) -> Sender {
        Sender {
            active: true,
            last: Some(screen.clone()),
            ..Sender::default()
        }
    }

    #[cfg(feature = "h264-plan-repair")]
    #[test]
    fn preview_needs_a_complete_strip_and_the_right_displayed_base() {
        use peerdesk_core::{proto::VideoHeader, video::Codec, wire::Writer};
        let mut old = Screen::new(48, 20, 0xffffff);
        for y in 0..16 {
            old.fill(0, y, 48, 1, u32::from(y) * 0x010101);
        }
        old.fill(8, 16, 10, 4, 0);
        let mut new = Screen::new(48, 20, 0xffffff);
        for y in 0..16 {
            new.row_mut(0, y, 48).copy_from_slice(old.row(0, y + 4, 48));
        }
        let mut tx = Sender {
            last: Some(Arc::new(old.clone())),
            bridge: Some(9),
            ..Default::default()
        };
        let mut frame = shadow(512);
        let header = FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 48,
            height: 20,
        };
        frame.payload = header.frame(&vec![0; 512 - FRAME_HEADER_LEN]);
        assert!(tx.adapt(&Arc::new(new.clone()), &mut frame, 5_000_000));
        assert_eq!(frame.payload.len(), 512);
        let make = |count, reference| {
            let mut w = Writer::new();
            VideoHeader {
                frame_id: 11,
                frag_index: 0,
                frag_count: count,
                ref_frame: reference,
            }
            .encode(&mut w);
            w.bytes(&frame.payload);
            w.into_vec()
        };
        let packet = make(1, 10);
        let (id, out) = bridge(&packet, 9, None, &old).unwrap();
        assert_eq!(id, 11);
        assert_eq!(out.diff(&new), 0);
        assert!(bridge(&packet, 8, None, &old).is_none());
        assert!(bridge(&packet, 9, Some(11), &old).is_none());
        assert!(bridge(&packet, 8, Some(10), &old).is_some());
        assert!(bridge(&packet, 8, Some(9), &old).is_none());
        assert!(bridge(&make(2, 10), 9, None, &old).is_none());
        assert!(bridge(&make(1, 8), 9, None, &old).is_none());
        let at = packet.windows(4).position(|w| w == PREVIEW_BASE).unwrap();
        for n in 0..at + 8 {
            assert!(bridge(&packet[..n], 9, None, &old).is_none());
        }
    }

    #[test]
    fn static_budget_keeps_whole_patches_and_empty_shadow_length() {
        let screen = Arc::new(Screen::new(16, 8, 0x134758));
        let mut tx = active(&screen);
        tx.set_refine_budget(HEADER + 26 + 20);
        for len in [HEADER + 8, HEADER + 96] {
            let mut frame = shadow(len);
            assert!(tx.adapt(&screen, &mut frame, 1));
            assert_eq!(frame.payload.len(), HEADER + 26);
            assert_eq!(
                &frame.payload[..FRAME_HEADER_LEN],
                &[0xcc; FRAME_HEADER_LEN]
            );
            assert_eq!(&frame.payload[FRAME_HEADER_LEN..HEADER], b"PDX1\0\0");
            assert_eq!(&frame.payload[HEADER..HEADER + 2], &24u16.to_le_bytes());
            let mut dst = vec![0; 16 * 8];
            background::apply(&frame.payload[HEADER + 2..], 16, 8, &mut dst).unwrap();
            assert_eq!(dst.iter().filter(|&&v| v != 0).count(), 64);
        }
        for len in [HEADER + 8, HEADER + 96] {
            let mut empty = shadow(len);
            assert!(tx.adapt(&screen, &mut empty, 2));
            assert_eq!(empty.payload.len(), len);
            assert!(empty.payload[HEADER..].iter().all(|&v| v == 0));
        }
    }

    #[test]
    fn inactive_and_key_payloads_ignore_static_budget() {
        let screen = Arc::new(Screen::new(8, 8, 0x134758));
        let mut tx = Sender::default();
        tx.set_refine_budget(HEADER + 80);
        let mut f = shadow(HEADER + 32);
        assert!(tx.adapt(&screen, &mut f, 0));
        assert!(tx.adapt(&screen, &mut f, 1));
        tx.active = true;
        f.key = true;
        assert!(tx.adapt(&screen, &mut f, 2));
        assert_eq!(f.payload, vec![0xcc; HEADER + 32]);
        assert!(!tx.active());
    }

    #[test]
    fn detail_priority_fills_only_unused_space_while_text_waits() {
        let mut screen = Screen::new(32, 40, 0x134758);
        screen.fill(0, 0, 32, 32, 0xffffff);
        screen.fill(8, 0, 8, 32, 0x333333);
        let screen = Arc::new(screen);
        for enabled in [false, true] {
            let mut tx = active(&screen);
            tx.set_detail_priority(enabled);
            let mut f = shadow(HEADER + 26);
            assert!(tx.adapt(&screen, &mut f, 1));
            assert_eq!(f.payload.len(), HEADER + 26);
            assert_eq!(tx.tiles.as_ref().unwrap().len(), 1);
            assert_eq!(
                f.payload[HEADER + 2],
                if enabled { background::TAG } else { 0 }
            );
            let mut larger = shadow(HEADER + 1300);
            assert!(tx.adapt(&screen, &mut larger, 2));
            assert_eq!(larger.payload.len(), HEADER + 1300);
            assert_eq!(larger.payload[HEADER + 2], tile::TAG);
            assert!(tx.tiles.as_ref().unwrap().is_empty());
        }
    }
}
