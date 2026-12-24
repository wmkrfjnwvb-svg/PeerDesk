//! Replace only padding in pre-existing probes, preserve all transport timing and media references.
//! This module is only compiled for the e2e experiment. The first twelve
//! bytes of each probe belong to the estimator. No new packet, request,
//! retransmission, or extra media sequence number is allowed.
mod tile;
use super::{Arc, Screen};
const TAG: &[u8; 4] = b"PTS1";
const MARK: usize = 12;
const BEGIN: usize = MARK + 4;
const LIMIT: usize = 256;

pub(super) struct Sender {
    enabled: bool,
    started: bool,
    ready: u64,
    blocks: Vec<tile::Packet>,
    remaining: u64,
}
impl Sender {
    pub(super) fn new(temporal: bool) -> Self {
        Self {
            enabled: temporal,
            started: false,
            ready: u64::MAX,
            blocks: Vec::new(),
            // At most one minimum pacing burst for this session.
            remaining: peerdesk_core::pacer::MIN_BURST_PACKETS,
        }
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
    pub(super) fn fill(&mut self, body: &mut [u8], now: u64) {
        if !self.enabled || self.remaining == 0 || now < self.ready {
            return;
        }
        let Some(padding) = body.get_mut(MARK..) else {
            return;
        };
        if padding.iter().any(|&x| x != 0) {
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
            self.remaining -= 1;
            if self.remaining == 0 {
                self.blocks.clear();
            }
        }
    }
}
#[derive(Default)]
pub(super) struct Receiver {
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
    pub(super) fn receive(&mut self, b: &[u8]) {
        if self.sealed || self.expired || b.get(MARK..BEGIN) != Some(TAG) {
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
                self.expired = true;
                return;
            }
            for row in y..y + h {
                self.rows.push(Line {
                    x,
                    y: row,
                    len: width,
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
    fn stop(&mut self) {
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
        };
        let mut out = Vec::new();
        line.retain((15, 11), 1 << 9, &mut out);
        let kept: Vec<u16> = out.iter().flat_map(|l| l.x..l.x + l.len).collect();
        assert_eq!(kept, vec![0, 1, 2, 7, 8, 9, 10, 11, 12, 13, 14]);
    }
}
