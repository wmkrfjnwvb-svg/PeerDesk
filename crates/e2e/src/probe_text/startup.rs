//! Copy at most half a minimum burst into unused startup probe padding.
//! Do not consume the idle queue. Its original order is needed even if
//! these copies are lost or arrive after the first change.
use super::{tile, MARK, TAG};
use peerdesk_core::pacer::MIN_BURST_PACKETS;

#[derive(Default)]
pub(super) struct CopyBurst {
    group: Option<[u8; 4]>,
    used: Vec<usize>,
    sent: u64,
}
impl CopyBurst {
    pub(super) fn fill(&mut self, head: &[u8; MARK], padding: &mut [u8], blocks: &[tile::Packet]) {
        let [id, idx, total] = head.as_chunks::<4>().0 else {
            return;
        };
        let i = u32::from_le_bytes(*idx);
        if u32::from_le_bytes(*id) >> 30 != 1
            || i >= u32::from_le_bytes(*total)
            || self.sent >= MIN_BURST_PACKETS / 2
            || padding.iter().any(|&x| x != 0)
            || self.group.get_or_insert(*id) != id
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
            self.sent += 1;
        }
    }
}
