//! Copy half a minimum burst into unused startup probe padding. The
//! experimental scroll path reserves a second half for gated presentation.
//! Do not consume the idle queue. Its original order is needed even if
//! these copies are lost or arrive after the first change.
use super::{tile, MARK, TAG};
use peerdesk_core::pacer::MIN_BURST_PACKETS;

#[derive(Default)]
pub(super) struct CopyBurst {
    group: Option<[u8; 4]>,
    used: Vec<usize>,
    sent: u64,
    extension: Option<[u8; 4]>,
    extra: u64,
}
impl CopyBurst {
    pub(super) fn fill(
        &mut self,
        head: &[u8; MARK],
        padding: &mut [u8],
        blocks: &[tile::Packet],
        slots: u64,
    ) {
        let [id, idx, total] = head.as_chunks::<4>().0 else {
            return;
        };
        let i = u32::from_le_bytes(*idx);
        if u32::from_le_bytes(*id) >> 30 != 1
            || i >= u32::from_le_bytes(*total)
            || padding.iter().any(|&x| x != 0)
        {
            return;
        }
        let next_group = self.group.get_or_insert(*id) != id;
        let base = if cfg!(feature = "h264-scroll-strip") {
            MIN_BURST_PACKETS
        } else {
            MIN_BURST_PACKETS / 2
        };
        let extend = next_group || self.sent >= base;
        if extend
            && (self.extra >= slots || (next_group && self.extension.get_or_insert(*id) != id))
        {
            return;
        }
        let Some((tag, mut room)) = padding.split_first_chunk_mut::<4>() else {
            return;
        };
        for (j, b) in blocks.iter().enumerate().rev() {
            if self.used.contains(&j) || b.bytes.len() + 4 > room.len() {
                continue;
            }
            let Ok(n) = u16::try_from(b.bytes.len()) else {
                continue;
            };
            let Some((prefix, rest)) = room.split_first_chunk_mut::<2>() else {
                break;
            };
            let Some((out, tail)) = rest.split_at_mut_checked(b.bytes.len()) else {
                break;
            };
            *prefix = n.to_le_bytes();
            out.copy_from_slice(&b.bytes);
            room = tail;
            self.used.push(j);
            *tag = *TAG;
        }
        if tag == TAG {
            if extend {
                self.extra += 1;
                return;
            }
            #[cfg(feature = "h264-scroll-strip")]
            if self.sent >= MIN_BURST_PACKETS / 2 {
                *tag = *EXTRA;
            }
            self.sent += 1;
        }
    }
}

#[cfg(feature = "h264-scroll-strip")]
use super::{Receiver, BEGIN};
#[cfg(feature = "h264-scroll-strip")]
use peerdesk_core::{proto::VideoHeader, wire::Reader};
#[cfg(feature = "h264-scroll-strip")]
const EXTRA: &[u8; 4] = b"PTX2";
#[cfg(feature = "h264-scroll-strip")]
const DEADLINE: u64 = 3_000_000;
#[cfg(feature = "h264-scroll-strip")]
const MAX_GAP: u64 = 200_000;
#[cfg(feature = "h264-scroll-strip")]
#[derive(Default)]
pub(super) struct Progress {
    held: Vec<Vec<u8>>,
    last: Option<(u32, u64)>,
    large: Option<u32>,
    streak: u64,
    closed: bool,
}
#[cfg(feature = "h264-scroll-strip")]
impl Progress {
    fn consecutive(&mut self, id: u32, now: u64) -> bool {
        let smooth = self.last.is_some_and(|(prev, t)| {
            prev.checked_add(1) == Some(id) && now.saturating_sub(t) <= MAX_GAP
        });
        self.last = Some((id, now));
        if self.large == Some(id) && smooth {
            self.streak += 1
        } else {
            self.streak = 0
        }
        self.streak >= MIN_BURST_PACKETS
    }
}
#[cfg(feature = "h264-scroll-strip")]
impl Receiver {
    #[allow(dead_code)] // Native decoder only.
    pub(crate) fn mark_large(&mut self, id: u32) {
        self.progress.large = Some(id);
    }
    pub(crate) fn startup_packet(&mut self, now: u64, padding: bool, body: &[u8]) {
        if self.expired || self.sealed || self.progress.closed {
            return;
        }
        if now > DEADLINE {
            self.progress.closed = true;
            self.progress.held.clear();
            return;
        }
        if padding {
            if body.get(MARK..BEGIN) == Some(EXTRA)
                && self.progress.held.len() < 4
                && body.len() <= peerdesk_core::proto::MAX_DATAGRAM
            {
                self.progress.held.push(body.to_vec());
            }
        } else if let Ok(h) = VideoHeader::decode(&mut Reader::new(body)) {
            // Require a sustained run of transfers at least as large as
            // a complete sixteen-packet probe train.
            if h.frag_count >= 16 {
                self.progress.large = Some(h.frame_id)
            }
        }
    }
    pub(crate) fn before_present(&mut self, now: u64, id: u32) {
        if self.progress.closed {
            return;
        }
        if self.sealed || self.expired || now > DEADLINE {
            self.progress.closed = true;
            self.progress.held.clear();
            return;
        }
        if self.previous != Some(id) || !self.progress.consecutive(id, now) {
            return;
        }
        self.progress.closed = true;
        for mut b in std::mem::take(&mut self.progress.held) {
            if let Some(dst) = b.get_mut(MARK..BEGIN) {
                dst.copy_from_slice(TAG);
                self.receive(&b);
            }
        }
    }
}

#[cfg(all(test, feature = "h264-scroll-strip"))]
mod tests {
    use super::*;
    #[test]
    fn held_tiles_require_a_new_streak_after_gap_or_loss() {
        let mut seq = Progress::default();
        for (id, t, ready) in [
            (1, 0, false),
            (2, 1, false),
            (3, 2, false),
            (5, 3, false),
            (6, 4, false),
            (7, 5, false),
            (8, 6, false),
            (9, MAX_GAP + 7, false),
            (10, MAX_GAP + 8, false),
            (11, MAX_GAP + 9, false),
            (12, MAX_GAP + 10, false),
            (13, MAX_GAP + 11, true),
        ] {
            seq.large = Some(id);
            assert_eq!(seq.consecutive(id, t), ready);
        }
    }
}
