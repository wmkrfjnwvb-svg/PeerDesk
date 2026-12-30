//! 可选的完整副本。探测头、原帧、FEC 与交付反馈仍沿用各自原路径。
//! 只有接收端已有紧邻参考、且整份副本可解时才提前出图。
use super::{
    Decoder, Frame, MediaReceiver, MediaSender, Pending, Time, VideoHeader, VIDEO_HEADER_LEN,
};
use crate::media::{planner::Deadline, Kept, PacketKind};
use crate::wire::Reader;

const TAG: &[u8; 4] = b"PCV1";
const HEADER: usize = 24; // 探测 12 字节、标记、帧号、原长与片号
const PIECE: usize =
    crate::cc::probe::PROBE_PACKET_BYTES as usize - crate::proto::HEADER_LEN - HEADER;
const RESERVED: u32 = 16; // 先留出同源文字额度
#[derive(Default, Debug)]
pub(super) struct Copy {
    group: u32,
    id: u32,
    start: u32,
    data: Vec<u8>,
}

impl Copy {
    fn prepare(&mut self, frame: &Kept, group: u32, index: u32, count: u32) -> Option<()> {
        let size = usize::from(u16::try_from(frame.bytes).ok()?);
        let pieces = u32::try_from(size.div_ceil(PIECE)).ok()?;
        if size == 0 || index.checked_add(pieces)? >= count || self.id == frame.frame {
            return None;
        }
        let first = VideoHeader::decode(&mut Reader::new(&frame.packets.first()?.body)).ok()?;
        if first.ref_frame.checked_add(1) != Some(frame.frame) || first.frame_id != frame.frame {
            return None;
        }
        let mut data = Vec::with_capacity(size);
        for o in &frame.packets {
            data.extend_from_slice(o.body.get(VIDEO_HEADER_LEN..)?);
        }
        if data.len() != size {
            return None;
        }
        *self = Self {
            group,
            id: frame.frame,
            start: index,
            data,
        };
        Some(())
    }
    fn fill(&mut self, frame: &Kept, group: u32, body: &mut [u8]) -> Option<()> {
        let (head, rest) = body.split_first_chunk_mut::<12>()?;
        let [_, idx, total] = head.as_chunks::<4>().0 else {
            return None;
        };
        let index = u32::from_le_bytes(*idx);
        if index < RESERVED || rest.iter().any(|v| *v != 0) {
            return None;
        }
        if self.id != frame.frame {
            // 每次起步只给一幅图预支解码，避免连续改变接收节奏。
            if self.id != 0 {
                return None;
            }
            self.prepare(frame, group, index, u32::from_le_bytes(*total))?;
        }
        if self.group != group {
            return None;
        }
        let piece = u16::try_from(index.checked_sub(self.start)?).ok()?;
        let bytes = self.data.chunks(PIECE).nth(usize::from(piece))?;
        let (meta, dst) = rest.split_first_chunk_mut::<12>()?;
        let [tag, id, desc] = meta.as_chunks_mut::<4>().0 else {
            return None;
        };
        *tag = *TAG;
        *id = self.id.to_le_bytes();
        *desc = (u32::from(u16::try_from(self.data.len()).ok()?) | (u32::from(piece) << 16))
            .to_le_bytes();
        dst.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some(())
    }
}
impl MediaSender {
    pub(in crate::media) fn copy_probe_frame(
        &mut self,
        now: Time,
        frame: u32,
        batch: &mut crate::pacer::Dispatch,
    ) {
        if !self.plan_policy.probe_copy
            || self.rtt_us > Deadline::TARGET_US
            // 一组探测已跨过多幅源画面时，沿用原接收合并，避免显示过时帧。
            || crate::media::START_PROBE_SPAN_US * u64::from(self.cfg.fps) >= 4_000_000
            || !self.reports
            || !self.probe_ids
            || self.decode_retry_at(now).is_some()
        {
            return;
        }
        let Some(kept) = self.recent.back().filter(|k| {
            k.frame == frame
                && k.input != crate::estimator::FrameInput::Other
                && k.limit.is_none()
                && now.since(k.published) < Deadline::TARGET_US
        }) else {
            return;
        };
        let Some(copy) = self.preview.as_mut().map(|e| &mut e.copy) else {
            return;
        };
        for packet in &mut batch.packets {
            if let PacketKind::Probe(group) = packet.kind {
                // 短反馈路径上，下一组探测可能紧跟本组，提前展示会把
                // 跨组等待留给下一幅。只在速率到顶、不会再升档时复用。
                if self.start_probe.is_some_and(|p| {
                    p.id == group
                        && p.prev_target_bps != 0
                        && (self.rtt_us >= crate::media::START_PROBE_SPAN_US
                            || p.target_bps == self.cfg.max_bps)
                }) {
                    copy.fill(kept, group, &mut packet.body);
                }
            }
        }
    }
}
#[derive(Default, Debug)]
pub(super) struct Collect {
    start: u32,
    count: u32,
    id: u32,
    group: u32,
    since: Option<Time>,
    seen: u64,
    data: Vec<u8>,
}
impl Collect {
    fn piece(&mut self, now: Time, id: u32, body: &[u8]) -> Option<Frame> {
        let (head, rest) = body.split_first_chunk::<HEADER>()?;
        let [group, idx, total, tag, wire, desc] = head.as_chunks::<4>().0 else {
            return None;
        };
        let group = u32::from_le_bytes(*group);
        let index = u32::from_le_bytes(*idx);
        if tag != TAG
            || group >> 30 != 1
            || u32::from_le_bytes(*wire) != id
            || index >= u32::from_le_bytes(*total)
        {
            return None;
        }
        let [len, n] = desc.as_chunks::<2>().0 else {
            return None;
        };
        let size = usize::from(u16::from_le_bytes(*len));
        let part = usize::from(u16::from_le_bytes(*n));
        let pieces = size.div_ceil(PIECE);
        if part >= pieces || pieces >= 64 || rest.len() != PIECE {
            return None;
        }
        let start = index.checked_sub(u32::try_from(part).ok()?)?;
        let count = u32::from_le_bytes(*total);
        if start < RESERVED || start.checked_add(u32::try_from(pieces).ok()?)? >= count {
            return None;
        }
        if self.id != id {
            *self = Self {
                id,
                group,
                start,
                count,
                since: Some(now),
                seen: 0,
                data: vec![0; size],
            };
        }
        let at = self.since?;
        if self.group != group
            || self.start != start
            || self.count != count
            || self.data.len() != size
            || now.since(at) > Deadline::TARGET_US
            || self.seen & (1 << part) != 0
        {
            return None;
        }
        let dst = self.data.chunks_mut(PIECE).nth(part)?;
        dst.copy_from_slice(rest.get(..dst.len())?);
        self.seen |= 1 << part;
        if self.seen.count_ones() as usize != pieces {
            return None;
        }
        Some(Frame {
            frame_id: id,
            ref_frame: id.checked_sub(1)?,
            data: std::mem::take(&mut self.data),
            first_seen: at,
            completed: now,
        })
    }
}
impl Decoder {
    pub(in crate::media) fn probe_frame(
        &mut self,
        now: Time,
        last: u32,
        body: &[u8],
    ) -> Option<Frame> {
        if !self.early.is_empty() {
            return None;
        }
        let frame = self
            .collect
            .as_mut()?
            .piece(now, last.checked_add(1)?, body)?;
        self.early.insert(
            frame.frame_id,
            Pending {
                bytes: frame.data.clone(),
                decoded: false,
            },
        );
        Some(frame)
    }
}
impl MediaReceiver {
    /// 已交给解码器但尚未按原路径结算的载荷长度。不能作为交付凭据。
    #[must_use]
    pub fn preview_len(&self, frame_id: u32) -> Option<usize> {
        let frame = self.preview.as_ref()?.early.get(&frame_id)?;
        frame.decoded.then_some(frame.bytes.len())
    }

    /// 仅在双方明确启用完整探测副本试验后调用。
    pub fn enable_probe_copy(&mut self) {
        if let Some(assist) = self.preview.as_mut() {
            assist.collect = Some(Collect::default());
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use crate::pacer::FLAG_PADDING;
    use crate::transport::{fragment, Fec};
    use crate::video::{Codec, FrameHeader};
    use crate::wire::Writer;
    fn payload() -> Vec<u8> {
        FrameHeader {
            codec: Codec::H264,
            key: false,
            width: 160,
            height: 90,
        }
        .frame(&vec![35; PIECE + 11])
    }
    fn padding(frame: &[u8], part: u32) -> Vec<u8> {
        let mut packet = vec![0; HEADER + PIECE];
        let words = [
            0x4000_0002,
            RESERVED + part,
            32,
            u32::from_le_bytes(*TAG),
            2,
            u32::try_from(frame.len()).unwrap() | (part << 16),
        ];
        for (word, value) in packet.chunks_mut(4).zip(words) {
            word.copy_from_slice(&value.to_le_bytes());
        }
        let chunk = frame.chunks(PIECE).nth(part as usize).unwrap();
        packet[HEADER..HEADER + chunk.len()].copy_from_slice(chunk);
        packet
    }
    fn receiver() -> MediaReceiver {
        let mut rx = MediaReceiver::detached(Time::ZERO, 200_000);
        rx.set_keyframe_grace(true);
        rx.set_fec(Fec::Rs);
        rx.enable_recovery_preview();
        let key = fragment(1, 1, b"key", super::super::WIDTH)
            .unwrap()
            .remove(0);
        rx.reassembler.push(Time::ZERO, key).unwrap().unwrap();
        rx.decoded = Some(1);
        rx.log.delivered(1);
        rx
    }
    #[test]
    fn padding_requires_opt_in_and_never_confirms_an_unreceived_original() {
        for enabled in [false, true] {
            let mut rx = receiver();
            if enabled {
                rx.enable_probe_copy();
            }
            let data = payload();
            let mut presented = Vec::new();
            for (seq, part) in (1..).zip([1, 1, 0, 0]) {
                let jobs = rx
                    .on_datagram_deferred(
                        Time(10),
                        Time(1),
                        seq,
                        FLAG_PADDING,
                        &padding(&data, part),
                    )
                    .unwrap();
                presented.extend(jobs.into_iter().map(|j| j.frame_id));
                assert_eq!(rx.log.snapshot().0, 1);
                assert_eq!(rx.reassembler.floor(), Some(1));
            }
            assert_eq!(presented.len(), usize::from(enabled));
            for (seq, pkt) in (5..).zip(fragment(2, 1, &data, super::super::WIDTH).unwrap()) {
                let mut wire = Writer::new();
                pkt.header.encode(&mut wire);
                wire.bytes(&pkt.data);
                let jobs = rx
                    .on_datagram_deferred(Time(22), Time(11), seq, 0, &wire.into_vec())
                    .unwrap();
                presented.extend(jobs.into_iter().map(|j| j.frame_id));
            }
            assert_eq!(presented, [2]);
            assert_eq!(rx.log.snapshot().0, 2);
            assert_eq!(rx.preview_len(2), None);
        }
    }
    #[test]
    fn fragments_cannot_span_groups_positions_or_deadlines() {
        let data = payload();
        let mut collector = Collect::default();
        let mut end = padding(&data, 1);
        assert!(collector.piece(Time(1), 2, &padding(&data, 0)).is_none());
        for i in [0, 4, 8, 12, 16, 20, 22] {
            end[i] ^= 1;
            assert!(collector.piece(Time(2), 2, &end).is_none());
            end[i] ^= 1;
        }
        assert!(collector.piece(Time(2), 2, &end[..HEADER - 1]).is_none());
        assert!(collector
            .piece(Time(2), 2, &end[..HEADER + PIECE - 1])
            .is_none());
        assert!(collector
            .piece(Time(Deadline::TARGET_US + 2), 2, &end)
            .is_none());
    }
}
