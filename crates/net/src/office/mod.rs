//! Shared office representation for negotiated sessions and pixel replay.
//! The first twelve
//! bytes of each probe belong to the estimator. No new packet, request,
//! retransmission, or extra media sequence number is allowed.
#[cfg(feature = "h264-scroll-strip")]
mod background;
#[cfg(feature = "h264-scroll-strip")]
pub(crate) mod delta;
#[cfg(feature = "h264-scroll-strip")]
mod drag;
#[cfg(feature = "h264-scroll-strip")]
mod edit;
#[cfg(feature = "h264-startup-text")]
mod startup;
#[cfg(feature = "h264-scroll-strip")]
mod strip;
mod tile;
use peerdesk_core::screen::Screen;
use std::sync::Arc;
const TAG: &[u8; 4] = b"PTS1";
// Supplemental text held until a real desktop change. This is distinct
// from the initial tag even when probe groups arrive out of order.
#[cfg(feature = "h264-idle-text")]
const HOLD: &[u8; 4] = b"PTI1";
const MARK: usize = 12;
const BEGIN: usize = MARK + 4;
const LIMIT: usize = 256;

#[cfg(feature = "h264-idle-text")]
#[derive(Clone, Copy)]
enum IdleBurst {
    Waiting,
    Active { group: u32, next: u32, count: u32 },
    Closed,
}

pub(super) struct Sender {
    enabled: bool,
    started: bool,
    ready: u64,
    blocks: Vec<tile::Packet>,
    remaining: u64,
    #[cfg(feature = "h264-startup-text")]
    copies: startup::CopyBurst,
    #[cfg(feature = "h264-idle-text")]
    idle: IdleBurst,
}
impl Sender {
    pub(super) fn new(temporal: bool) -> Self {
        Self {
            enabled: temporal,
            started: false,
            ready: u64::MAX,
            blocks: Vec::new(),
            // One minimum pacing burst, optionally followed by one idle burst.
            remaining: peerdesk_core::pacer::MIN_BURST_PACKETS,
            #[cfg(feature = "h264-startup-text")]
            copies: startup::CopyBurst::default(),
            #[cfg(feature = "h264-idle-text")]
            idle: IdleBurst::Waiting,
        }
    }
    // Pacer::pop_probes stamps three little-endian words. Follow the group
    // even on occupied packets so unused slots cannot spill into another one.
    #[cfg(feature = "h264-idle-text")]
    fn observe_probe(&mut self, header: &[u8; MARK]) {
        let [id, index, total] = header.as_chunks::<4>().0 else {
            return;
        };
        let group = u32::from_le_bytes(*id);
        let index = u32::from_le_bytes(*index);
        let count = u32::from_le_bytes(*total);
        match self.idle {
            IdleBurst::Waiting => {
                if group & 0x8000_0000 == 0 {
                    return;
                }
                if self.remaining != 0 {
                    // This idle group already contributes to the initial burst.
                    self.idle = IdleBurst::Closed;
                    return;
                }
                if index != 0 || count == 0 {
                    return;
                }
                self.remaining = peerdesk_core::pacer::MIN_BURST_PACKETS;
            }
            IdleBurst::Active {
                group: prior,
                next,
                count: size,
            } => {
                if group != prior || index != next || count != size || index >= count {
                    self.idle = IdleBurst::Closed;
                    self.remaining = 0;
                    self.blocks.clear();
                    return;
                }
            }
            IdleBurst::Closed => return,
        }
        self.idle = IdleBurst::Active {
            group,
            next: index + 1,
            count,
        };
    }
    pub(super) fn changed(&mut self) {
        if self.started {
            self.enabled = false;
            self.blocks.clear()
        }
    }
    pub(super) fn prepare(&mut self, id: u32, now: u64, s: &Screen) {
        if !self.enabled || self.started || id != 1 {
            return;
        }
        self.started = true;
        let w = s.width();
        let h = s.height();
        if u64::from(w) * u64::from(h) > 8_400_000 {
            return;
        }
        let Ok(mut blocks) = tile::encode_priority(u64::from(id), w, h, s.pixels()) else {
            return;
        };
        blocks.reverse();
        self.blocks = blocks;
        // Isolated worker assumption, not hardware wall time. Ignore probes
        // in the first two nominal 30 fps intervals.
        self.ready = now.saturating_add(66_667);
    }
    pub(super) fn fill_planned(
        &mut self,
        body: &mut [u8],
        now: peerdesk_core::Time,
        tx: &peerdesk_core::media::MediaSender,
    ) {
        let slots = body
            .first_chunk::<4>()
            .map_or(0, |id| tx.probe_detail_slots(now, u32::from_le_bytes(*id)));
        self.fill_with_slots(body, now.micros(), slots);
    }
    #[cfg(test)]
    fn fill(&mut self, body: &mut [u8], now: u64) {
        self.fill_with_slots(body, now, 0);
    }
    fn fill_with_slots(&mut self, body: &mut [u8], now: u64, _slots: u64) {
        if !self.enabled || self.blocks.is_empty() || now < self.ready {
            return;
        }
        let Some((_header, padding)) = body.split_first_chunk_mut::<MARK>() else {
            return;
        };
        #[cfg(feature = "h264-idle-text")]
        self.observe_probe(_header);
        #[cfg(feature = "h264-startup-text")]
        if self.remaining == 0 && matches!(self.idle, IdleBurst::Waiting) {
            self.copies.fill(_header, padding, &self.blocks, _slots);
            return;
        }
        if self.remaining == 0 || padding.iter().any(|&x| x != 0) {
            return;
        }
        let Some((tag, mut room)) = padding.split_first_chunk_mut::<4>() else {
            return;
        };
        let mut filled = false;
        // Leave a zero length after the last complete block.
        while let Some(index) = self
            .blocks
            .iter()
            .rposition(|p| p.bytes.len() + 4 <= room.len())
        {
            let b = self.blocks.remove(index);
            let Ok(len) = u16::try_from(b.bytes.len()) else {
                continue;
            };
            let Some((prefix, rest)) = room.split_first_chunk_mut::<2>() else {
                break;
            };
            let Some((data, tail)) = rest.split_at_mut_checked(b.bytes.len()) else {
                break;
            };
            *prefix = len.to_le_bytes();
            data.copy_from_slice(&b.bytes);
            room = tail;
            filled = true;
        }
        if filled {
            *tag = *TAG;
            // Do not flash an entire second layer right before scrolling.
            // Spend just one idle packet on static text. The rest can help
            // retain detail when the user resumes interacting.
            #[cfg(feature = "h264-idle-text")]
            if matches!(self.idle, IdleBurst::Active { .. })
                && self.remaining < peerdesk_core::pacer::MIN_BURST_PACKETS
            {
                *tag = *HOLD;
            }
            self.remaining -= 1;
            if self.remaining == 0 {
                #[cfg(feature = "h264-idle-text")]
                if matches!(self.idle, IdleBurst::Waiting) {
                    return;
                }
                self.blocks.clear();
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Receiver {
    #[cfg(feature = "h264-scroll-strip")]
    progress: startup::Progress,
    src: u32,
    image: Vec<u32>,
    size: (u16, u16),
    rows: Vec<Line>,
    received: usize,
    previous: Option<u32>,
    sealed: bool,
    expired: bool,
}
impl Receiver {
    #[allow(dead_code)] // Native presentation can avoid a surface readback.
    pub(super) fn has_overlay(&self) -> bool {
        !self.expired && !self.rows.is_empty()
    }
    pub(super) fn receive(&mut self, b: &[u8]) {
        #[cfg(feature = "h264-idle-text")]
        let deferred = b.get(MARK..BEGIN) == Some(HOLD);
        #[cfg(not(feature = "h264-idle-text"))]
        let deferred = false;
        if self.sealed || self.expired || (!deferred && b.get(MARK..BEGIN) != Some(TAG)) {
            return;
        }
        let Some(mut payload) = b.get(BEGIN..) else {
            return;
        };
        while let Some((pair, rest)) = payload.split_first_chunk::<2>() {
            let n = usize::from(u16::from_le_bytes(*pair));
            if n == 0 || self.received >= LIMIT {
                return;
            }
            let Some((v, tail)) = rest.split_at_checked(n) else {
                return;
            };
            payload = tail;
            let Ok(r) = tile::rect(v) else { return };
            let Some(&[w0, w1, h0, h1]) = v.get(10..14) else {
                return;
            };
            let w = u16::from_le_bytes([w0, w1]);
            let h = u16::from_le_bytes([h0, h1]);
            if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 8_400_000 {
                return;
            }
            if self.image.is_empty() {
                self.size = (w, h);
                // Version one only upgrades the first capture of this session.
                self.src = 1;
                self.image = vec![0; usize::from(w) * usize::from(h)];
            }
            if self.size != (w, h)
                || tile::apply(v, u64::from(self.src), w, h, &mut self.image).is_err()
            {
                return;
            }
            self.received += 1;
            let (x, y, width, h) = r;
            if self.rows.len() + usize::from(h) > 16384 {
                self.stop();
                return;
            }
            for row in y..y + h {
                self.rows.push(Line {
                    x,
                    y: row,
                    len: width,
                    #[cfg(feature = "h264-idle-text")]
                    deferred,
                    off: usize::from(row) * usize::from(w) + usize::from(x),
                });
            }
        }
    }
    pub(super) fn advance(
        &mut self,
        id: u32,
        proof: (bool, Option<peerdesk_core::temporal::Hint>),
        dims: (u16, u16),
    ) {
        if self.expired || self.rows.is_empty() {
            return;
        }
        let (key, hint) = proof;
        let distance = id.checked_sub(self.previous.unwrap_or(self.src));
        let change = distance.and_then(|gap| hint?.overlay_proof(gap, key));
        let Some((damage, motion)) = change else {
            self.stop();
            return;
        };
        if self.size != dims {
            self.stop();
            return;
        }
        self.previous = Some(id);
        if damage != 0 || motion.is_some() {
            self.sealed = true;
            let mut next = Vec::with_capacity(self.rows.len());
            for row in &self.rows {
                if let Some(v) = motion {
                    row.moved(v, &mut next)
                } else {
                    row.retain(self.size, damage, &mut next)
                }
                if next.len() > 16384 {
                    self.stop();
                    return;
                }
            }
            self.rows = next;
            if self.rows.is_empty() {
                self.stop();
            }
        }
    }
    pub(super) fn compose(&mut self, id: u32, mut base: Arc<Screen>) -> Arc<Screen> {
        if self.expired
            || self.rows.is_empty()
            || self.previous != Some(id)
            || self.size != (base.width(), base.height())
        {
            return base;
        }
        let dst = Arc::make_mut(&mut base);

        for r in &self.rows {
            // Sealing happens after an overlay proof. The rows left at
            // that point exclude every uncovered or overwritten pixel.
            #[cfg(feature = "h264-idle-text")]
            if r.deferred && !self.sealed {
                continue;
            }
            let Some(src) = self.image.get(r.off..r.off + usize::from(r.len)) else {
                continue;
            };
            let row = dst.row_mut(r.x, r.y, r.len);
            if row.len() == src.len() {
                row.copy_from_slice(src);
            }
        }
        base
    }
    pub(super) fn stop(&mut self) {
        self.expired = true;
        self.image = Vec::new();
        self.rows.clear();
    }
}
#[derive(Clone, Copy, Debug)]
struct Line {
    x: u16,
    y: u16,
    len: u16,
    off: usize,
    #[cfg(feature = "h264-idle-text")]
    deferred: bool,
}
impl Line {
    fn intersect(self, left: u16, right: u16) -> Option<Self> {
        let x = self.x.max(left);
        let len = (self.x.checked_add(self.len)?.min(right)).checked_sub(x)?;
        if len == 0 {
            return None;
        }
        Some(Self {
            x,
            y: self.y,
            len,
            off: self.off + usize::from(x - self.x),
            #[cfg(feature = "h264-idle-text")]
            deferred: self.deferred,
        })
    }
    fn retain(self, (w, h): (u16, u16), mask: u16, out: &mut Vec<Self>) {
        let edge = |s: u16, i: u32| u16::try_from(u32::from(s) * i / 4).unwrap_or(s);
        let Some(row) = (0..4).find(|&r| self.y < edge(h, r + 1)) else {
            return;
        };
        for c in 0..4 {
            if (mask & (1 << (row * 4 + c))) == 0 {
                out.extend(self.intersect(edge(w, c), edge(w, c + 1)));
            }
        }
    }
    fn moved(self, v: peerdesk_core::temporal::motion::Visible, out: &mut Vec<Self>) {
        let m = v.motion;
        let (Some(end), Some(bottom)) = (m.x.checked_add(m.width), m.y.checked_add(m.height))
        else {
            return;
        };
        if self.y < m.y || self.y >= bottom {
            out.push(self);
            return;
        }
        out.extend(self.intersect(0, m.x));
        out.extend(self.intersect(end, u16::MAX));
        let Some(src) = self.intersect(m.x, end) else {
            return;
        };
        let Some(y) = i32::from(src.y)
            .checked_add(m.dy)
            .and_then(|v| u16::try_from(v).ok())
        else {
            return;
        };
        if y < m.y || y >= bottom {
            return;
        }
        let Some(dest_x) = i32::from(src.x).checked_add(m.dx) else {
            return;
        };
        let left = dest_x.max(i32::from(m.x));
        let right = dest_x
            .saturating_add(i32::from(src.len))
            .min(i32::from(end));
        if left >= right {
            return;
        }
        let (Ok(x), Ok(len), Ok(skip)) = (
            u16::try_from(left),
            u16::try_from(right - left),
            usize::try_from(left - dest_x),
        ) else {
            return;
        };
        let line = Self {
            x,
            y,
            len,
            off: src.off + skip,
            #[cfg(feature = "h264-idle-text")]
            deferred: src.deferred,
        };
        if let Some(ex) = v.exclude.filter(|r| y >= r.top && y < r.bottom) {
            out.extend(line.intersect(0, ex.left));
            out.extend(line.intersect(ex.right, u16::MAX));
        } else {
            out.push(line)
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use peerdesk_core::temporal::motion::{Exclusion, Motion, Visible};

    fn start() -> Sender {
        let desk = crate::RealisticDesktop::new(1440, 900, 1).unwrap();
        let mut s = Sender::new(true);
        s.prepare(1, 0, desk.screen());
        s
    }

    fn blank() -> Vec<u8> {
        let mut b = vec![0; 1180];
        b[..MARK].fill(0xa5);
        b
    }

    fn probe(s: &mut Sender, group: u32, index: u32, occupied: bool) -> Vec<u8> {
        let mut b = blank();
        for (word, value) in b[..MARK].chunks_exact_mut(4).zip([group, index, 8]) {
            word.copy_from_slice(&value.to_le_bytes());
        }
        b[MARK] = u8::from(occupied);
        let old = b.clone();
        s.fill(&mut b, 2_500_000);
        assert_eq!(&b[..MARK], &old[..MARK]);
        if occupied || b[MARK..BEGIN] == [0; 4] {
            assert_eq!(b, old);
        }
        b
    }

    fn initial(group: u32) -> Sender {
        let mut s = start();
        for i in 0..4 {
            assert_eq!(&probe(&mut s, group, i, false)[MARK..BEGIN], TAG);
        }
        s
    }

    #[cfg(feature = "h264-startup-text")]
    #[test]
    fn copies_are_bounded_and_do_not_consume_the_idle_queue() {
        let group = 0x4000_0001;
        let mut sender = initial(group);
        let mut control = initial(group);
        assert_eq!(probe(&mut sender, group, 4, true)[MARK], 1);
        for i in [5, 6] {
            let copy = probe(&mut sender, group, i, false);
            let idle = probe(&mut control, 0x8000_0001, i - 5, false);
            assert_eq!(&copy[MARK..BEGIN], TAG);
            assert_eq!(&copy[BEGIN..], &idle[BEGIN..]);
        }
        #[cfg(not(feature = "h264-scroll-strip"))]
        assert_eq!(probe(&mut sender, group, 7, false)[MARK], 0);
        #[cfg(feature = "h264-scroll-strip")]
        {
            assert_eq!(&probe(&mut sender, group, 7, false)[MARK..BEGIN], b"PTX2");
            let mut full = initial(group);
            for i in 4..8 {
                let b = probe(&mut full, group, i, false);
                assert_eq!(&b[MARK..BEGIN], if i < 6 { TAG } else { b"PTX2" });
            }
            assert_eq!(probe(&mut full, group, 7, false)[MARK], 0);
        }
        let mut other = initial(group);
        for i in 0..4 {
            assert_eq!(
                probe(&mut sender, 0x8000_0001, i, false),
                probe(&mut other, 0x8000_0001, i, false)
            );
        }
        let mut cancelled = initial(group);
        cancelled.changed();
        assert_eq!(probe(&mut cancelled, group, 4, false)[MARK], 0);
    }

    #[cfg(feature = "h264-scroll-strip")]
    #[test]
    fn planned_detail_only_uses_blank_slots_of_one_later_train() {
        let first = 0x4000_0001;
        let mut sender = initial(first);
        let mut control = initial(first);
        for i in 4..8 {
            assert_eq!(
                probe(&mut sender, first, i, false),
                probe(&mut control, first, i, false)
            );
        }
        let mut fill = |group: u32, index: u32, occupied: bool, slots: u64| {
            let mut b = blank();
            for (word, value) in b[..MARK].chunks_exact_mut(4).zip([group, index, 8]) {
                word.copy_from_slice(&value.to_le_bytes());
            }
            b[MARK] = u8::from(occupied);
            let before = b.clone();
            sender.fill_with_slots(&mut b, 300_000, slots);
            assert_eq!(before[..MARK], b[..MARK]);
            if occupied || b[MARK..BEGIN] != *TAG {
                assert_eq!(before, b);
                return false;
            }
            true
        };
        assert!(!fill(first + 1, 0, false, 0));
        assert!(!fill(first + 1, 1, true, 2));
        assert!(fill(first + 1, 2, false, 2));
        assert!(fill(first + 1, 3, false, 2));
        assert!(!fill(first + 1, 4, false, 2));
        assert!(!fill(first + 2, 0, false, 4));
        for i in 0..4 {
            assert_eq!(
                probe(&mut sender, 0x8000_0001, i, false),
                probe(&mut control, 0x8000_0001, i, false)
            );
        }
    }

    #[test]
    fn only_one_later_idle_group_can_extend_the_initial_burst() {
        let mut s = initial(0x4000_0001);
        let sent = |b: Vec<u8>| b[MARK..BEGIN] != [0; 4];
        assert!(!sent(probe(&mut s, 0x2000_0002, 0, false)));
        assert!(!sent(probe(&mut s, 0x8000_0002, 1, false)));
        for i in 0..8 {
            assert_eq!(
                sent(probe(&mut s, 0x8000_0003, i, false)),
                cfg!(feature = "h264-idle-text") && i < 4
            );
        }
        assert!(s.blocks.is_empty());
        assert!(!sent(probe(&mut s, 0x8000_0004, 0, false)));
        let mut s = initial(0x8000_0001);
        assert!(s.blocks.is_empty());
        assert!(!sent(probe(&mut s, 0x8000_0002, 0, false)));
    }

    #[cfg(feature = "h264-idle-text")]
    #[test]
    fn occupied_idle_padding_and_interrupted_groups_are_not_reused() {
        for next in [0x8000_0001, 0x8000_0002, 0x4000_0002] {
            let mut s = initial(0x4000_0001);
            let _ = probe(&mut s, 0x8000_0001, 0, true);
            assert_eq!(&probe(&mut s, 0x8000_0001, 1, false)[MARK..BEGIN], TAG);
            assert_eq!(probe(&mut s, next, 0, false)[MARK], 0);
            assert!(s.blocks.is_empty());
        }
    }

    #[cfg(feature = "h264-idle-text")]
    #[test]
    fn pending_idle_text_is_cancelled_and_cannot_revive_an_expired_overlay() {
        let mut s = initial(0x4000_0001);
        let mut rx = Receiver::default();
        let one = probe(&mut s, 0x8000_0001, 0, false);
        rx.receive(&one);
        assert!(!rx.rows.is_empty());
        rx.rows.resize(16384, rx.rows[0]);
        rx.receive(&one);
        assert!(rx.expired && rx.rows.is_empty() && rx.image.is_empty());
        rx.receive(&probe(&mut s, 0x8000_0001, 1, false));
        assert!(rx.image.is_empty());
        s.changed();
        assert!(s.blocks.is_empty());
        assert_eq!(probe(&mut s, 0x8000_0001, 2, false)[MARK], 0);
    }

    #[cfg(feature = "h264-idle-text")]
    #[test]
    fn deferred_text_waits_for_a_proven_change_even_when_it_arrives_first() {
        let mut s = initial(0x4000_0001);
        let first = probe(&mut s, 0x8000_0001, 0, false);
        let second = probe(&mut s, 0x8000_0001, 1, false);
        assert_eq!(&first[MARK..BEGIN], TAG);
        assert_eq!(&second[MARK..BEGIN], HOLD);
        let mut rx = Receiver::default();
        rx.receive(&second);
        assert!(!rx.rows.is_empty());
        rx.previous = Some(3);
        let blank = Arc::new(Screen::new(1440, 900, 0xff0000));
        assert_eq!(rx.compose(3, blank.clone()).pixels(), blank.pixels());
        rx.receive(&first);
        let mut control = Receiver::default();
        control.receive(&first);
        control.previous = Some(3);
        assert_eq!(
            rx.compose(3, blank.clone()).pixels(),
            control.compose(3, blank.clone()).pixels()
        );
        rx.sealed = true;
        assert_ne!(
            rx.compose(3, blank.clone()).pixels(),
            control.compose(3, blank.clone()).pixels()
        );
        rx.advance(4, (false, None), (1440, 900));
        assert!(rx.expired && rx.rows.is_empty());
    }

    #[test]
    fn does_not_spend_reserved_bytes_or_add_another_batch() {
        let mut s = start();
        let mut body = blank();
        s.fill(&mut body, 66_666);
        assert_eq!(body, blank());
        let mut occupied = blank();
        occupied[25] = 1;
        let old = occupied.clone();
        s.fill(&mut occupied, 225_000);
        assert_eq!(occupied, old);
        for _ in 0..peerdesk_core::pacer::MIN_BURST_PACKETS {
            let mut body = blank();
            s.fill(&mut body, 225_000);
            assert_eq!(&body[..MARK], &blank()[..MARK]);
            assert_eq!(&body[MARK..BEGIN], TAG);
        }
        s.fill(&mut body, 250_000);
        assert_eq!(body, blank());
    }

    #[test]
    fn source_change_cancels_unsent_data_and_gap_expires_received_tiles() {
        let mut s = start();
        let mut body = blank();
        s.fill(&mut body, 225_000);
        s.changed();
        let mut next = blank();
        s.fill(&mut next, 226_000);
        assert_eq!(next, blank());
        let mut rx = Receiver::default();
        rx.receive(&body);
        assert!(!rx.rows.is_empty());
        rx.advance(3, (false, None), (1440, 900));
        assert!(rx.expired && rx.rows.is_empty());
        rx.receive(&body);
        assert!(rx.rows.is_empty());
    }

    #[test]
    fn horizontal_motion_excludes_the_hole_and_the_exposed_edge() {
        let r = Line {
            x: 0,
            y: 2,
            len: 14,
            off: 50,
            #[cfg(feature = "h264-idle-text")]
            deferred: false,
        };
        let v = Visible {
            motion: Motion {
                x: 2,
                y: 1,
                width: 10,
                height: 5,
                dx: -2,
                dy: 0,
            },
            exclude: Some(Exclusion {
                left: 4,
                top: 1,
                right: 6,
                bottom: 5,
            }),
        };
        let mut out = Vec::new();
        r.moved(v, &mut out);
        let mut map = [None; 14];
        for line in out {
            for i in 0..line.len {
                map[usize::from(line.x + i)] = Some(line.off + usize::from(i));
            }
        }
        assert_eq!(
            map,
            [
                Some(50),
                Some(51),
                Some(54),
                Some(55),
                None,
                None,
                Some(58),
                Some(59),
                Some(60),
                Some(61),
                None,
                None,
                Some(62),
                Some(63)
            ]
        );
    }
    #[test]
    fn damage_removes_only_affected_cells_in_odd_dimensions() {
        let line = Line {
            x: 0,
            y: 7,
            len: 15,
            off: 105,
            #[cfg(feature = "h264-idle-text")]
            deferred: false,
        };
        let mut out = Vec::new();
        line.retain((15, 11), 1 << 9, &mut out);
        let kept: Vec<u16> = out.iter().flat_map(|l| l.x..l.x + l.len).collect();
        assert_eq!(kept, vec![0, 1, 2, 7, 8, 9, 10, 11, 12, 13, 14]);
    }
}
