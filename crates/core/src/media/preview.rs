//! Negotiated cross-frame repair for H.264.
//! The encoder only changes two existing 1+1 RS protection packets. Each
//! contains its usual duplicate XOR half of an independent RS row for
//! a static reference. A full field keeps the original row-zero fallback.
//! The 6 redundant length bytes describe the older row. Sequence positions,
//! lengths and the primary reassembler's ordinary delivery schedule stay put.
mod probe;
use super::{DeliveryLog, MediaReceiver, MediaSender};
use crate::proto::{VideoHeader, HEADER_LEN, MAX_DATAGRAM, VIDEO_HEADER_LEN};
use crate::transport::{Frame, Reassembler, VideoPacket, RS_PARITY_PREFIX};
use crate::{Error, Time};
use std::collections::BTreeMap;

pub(super) const FLAG: u8 = 0x40;
const WIDTH: usize = MAX_DATAGRAM - HEADER_LEN - VIDEO_HEADER_LEN - RS_PARITY_PREFIX;
const HALF: usize = WIDTH / 2;
const MAX_DATA: u8 = 128;
const INVALID: Error = Error::Inconsistent("跨帧恢复数据不一致");

impl MediaSender {
    /// Requires explicit peer support for the v2 repair format.
    pub fn enable_recovery_preview(&mut self) {
        self.preview = Some(Encoder::default());
    }
}
impl MediaSender {
    /// 旧增量的直接参考必须已明确作废。不能从一个 NACK、未确认或超时推断。
    pub(super) fn reassign_for_key(
        &mut self,
        old: &super::Outgoing,
        feedback: super::Feedback,
    ) -> Option<super::Outgoing> {
        use crate::wire::Reader;
        let target = self.reference.anchor();
        let original = old.fragment?;
        if self.codec != super::Codec::H264
            || self.fec != crate::transport::Fec::Rs
            || !self.reports
            || self.independent_tile
            || self.rtt_us <= self.cfg.deadline_us
            || original.0 >= target
            || self.last_frame != target
            || !self.key_pending()
            || self.flight.protection(target) != 0
            || self
                .preview
                .as_ref()?
                .diverted
                .is_some_and(|row| row.key == target)
            || old.kind != super::PacketKind::Retransmit
            || feedback.floor == 0
            || feedback.floor.checked_add(1) != Some(original.0)
            || feedback.confirms(feedback.floor)
        {
            return None;
        }
        let header = VideoHeader::decode(&mut Reader::new(&old.body)).ok()?;
        if header.ref_frame != feedback.floor || header.frame_id != original.0 {
            return None;
        }
        // 原片刚交网时仍可能在正常传播。只有整帧已发满一个重组期限，
        // 尚未看到任何收片或缺片证据，才允许转用已失效旧链的额度。
        let sent = self.network.attempts.last_complete(target)?;
        if self.clock.since(sent) < self.cfg.deadline_us
            || !self
                .pending_frames()
                .any(|p| p.id == target && p.progress.is_none() && p.requested.is_none())
        {
            return None;
        }
        let key = self.recent.back()?;
        let parts = &key.packets;
        let first = parts.first()?;
        if key.frame != target
            || !(2..=usize::from(MAX_DATA)).contains(&parts.len())
            || first.body.len() != old.body.len()
            || first.body.len() != WIDTH + VIDEO_HEADER_LEN
        {
            return None;
        }
        // 复用首片头，帧号等于参考号，片数字段仍是原片总数。只补有尾长证据的缺口。
        let mut row = first.clone();
        row.flags = FLAG | super::FLAG_PARITY;
        let payload = row.body.get_mut(VIDEO_HEADER_LEN..)?;
        for part in parts.iter().skip(1) {
            combine(payload, part.body.get(VIDEO_HEADER_LEN..)?);
        }
        self.preview.as_mut()?.diverted = Some(Diversion {
            key: target,
            source: original,
            queued: Some(self.clock),
        });
        Some(row)
    }
}

impl MediaReceiver {
    /// 双方显式试验开启才接受使用旧补片额度发送的紧凑关键帧行。
    pub fn enable_key_preview(&mut self) {
        if let Some(preview) = self.preview.as_mut() {
            preview.allow_key = true;
        }
    }

    /// Requires matching wire format and ordered decode submission.
    pub fn enable_recovery_preview(&mut self) {
        if self.reassembler.accepts_preview() {
            self.preview = Some(Decoder::default());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
    k: u8,
    m: u8,
    tail: u16,
}

impl Shape {
    fn valid(self) -> bool {
        (2..=MAX_DATA).contains(&self.k)
            && (1..=self.k).contains(&self.m)
            && self.tail != 0
            && usize::from(self.tail) <= WIDTH
    }
    fn row(self, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        if bytes.len() != (usize::from(self.k) - 1) * WIDTH + usize::from(self.tail) {
            return Err(INVALID);
        }
        Ok(crate::rs::preview_row(
            bytes.chunks(WIDTH),
            WIDTH,
            usize::from(self.m),
        ))
    }
    fn header(self, pos: u8) -> [u8; 6] {
        let [hi, lo] = self.tail.to_be_bytes();
        [self.k, self.m, hi, lo, pos, 2]
    }
}

fn half(data: &[u8], pos: u8) -> Option<&[u8]> {
    let start = usize::from(pos) * HALF;
    data.get(start..start + HALF)
}

fn combine(out: &mut [u8], src: &[u8]) {
    for (a, b) in out.iter_mut().zip(src) {
        *a ^= *b;
    }
}

// 单次转用持有自己的排队时钟，不能把它登记成任意原片的补发。
#[derive(Debug, Clone, Copy)]
pub(super) struct Diversion {
    pub(super) key: u32,
    pub(super) source: (u32, u16),
    pub(super) queued: Option<Time>,
}

impl super::Outgoing {
    pub(super) fn key_preview_id(&self) -> Option<u32> {
        if self.flags != (FLAG | super::FLAG_PARITY) || self.kind != super::PacketKind::Media {
            return None;
        }
        let h = VideoHeader::decode(&mut crate::wire::Reader::new(&self.body)).ok()?;
        (h.frame_id == h.ref_frame && self.fragment == Some((h.frame_id, 0))).then_some(h.frame_id)
    }
}

impl MediaSender {
    pub(super) fn finish_key_row(&mut self, packet: &super::Outgoing) {
        if let Some(id) = packet.key_preview_id() {
            if let Some(state) = self.preview.as_mut().and_then(|p| p.diverted.as_mut()) {
                if state.key == id {
                    state.queued = None;
                }
            }
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Encoder {
    pub(super) diverted: Option<Diversion>,
    copy: probe::Copy,
    next: Option<(u32, Shape, Vec<u8>)>,
}

impl Encoder {
    pub fn protect(
        &mut self,
        originals: &[VideoPacket],
        parity: &mut [VideoPacket],
        same: bool,
    ) -> bool {
        let old = self.next.take();
        let Some(first) = originals.first() else {
            return false;
        };
        let h = first.header;
        if h.ref_frame.checked_add(1) != Some(h.frame_id) || h.ref_frame == 0 {
            return false;
        }
        if same {
            let (Some(row), Some(last)) = (parity.first(), originals.last()) else {
                return false;
            };
            let (Ok(k), Ok(m), Ok(tail)) = (
                u8::try_from(originals.len()),
                u8::try_from(parity.len()),
                u16::try_from(last.data.len()),
            ) else {
                return false;
            };
            let shape = Shape { k, m, tail };
            if shape.valid()
                && first.data.len() == WIDTH
                && row.data.len() == WIDTH + RS_PARITY_PREFIX
            {
                let extra = crate::rs::preview_row(
                    originals.iter().map(|p| p.data.as_slice()),
                    WIDTH,
                    usize::from(m),
                );
                self.next = Some((h.frame_id, shape, extra));
            }
            return false;
        }
        let (Some((base, shape, data)), [packet]) = (old, parity) else {
            return false;
        };
        if originals.len() != 1
            || !(HALF..=WIDTH).contains(&first.data.len())
            || packet.data.len() != RS_PARITY_PREFIX + first.data.len()
        {
            return false;
        }
        let pos = match h.frame_id.checked_sub(base) {
            Some(1) => 0,
            Some(2) => 1,
            _ => return false,
        };
        let (Some((prefix, payload)), Some(piece)) =
            (packet.data.split_first_chunk_mut::<6>(), half(&data, pos))
        else {
            return false;
        };
        *prefix = shape.header(pos);
        combine(payload, piece);
        if pos == 0 {
            self.next = Some((base, shape, data));
        }
        true
    }
}

#[derive(Debug)]
struct Mixed {
    base: u32,
    shape: Shape,
    pos: u8,
    bytes: Vec<u8>,
}
impl Mixed {
    fn parse(packet: &mut VideoPacket) -> Result<Self, Error> {
        let h = packet.header;
        if !packet.parity
            || h.frag_count != 1
            || h.frag_index != 0
            || h.ref_frame.checked_add(1) != Some(h.frame_id)
        {
            return Err(INVALID);
        }
        let (prefix, data) = packet.data.split_first_chunk_mut::<6>().ok_or(INVALID)?;
        let [k, m, hi, lo, pos, ver] = *prefix;
        let shape = Shape {
            k,
            m,
            tail: u16::from_be_bytes([hi, lo]),
        };
        if ver != 2 || pos > 1 || !shape.valid() || !(HALF..=WIDTH).contains(&data.len()) {
            return Err(INVALID);
        }
        let base = h
            .ref_frame
            .checked_sub(u32::from(pos))
            .filter(|id| *id > 1)
            .ok_or(INVALID)?;
        // The ordinary single-symbol parity reconstructs an opaque symbol.
        // If it arrives first, undo the transform only once its parent is ready.
        let [a, b] = u16::try_from(data.len())
            .map_err(|_| INVALID)?
            .to_be_bytes();
        *prefix = [0, 1, a, b, a, b];
        Ok(Self {
            base,
            shape,
            pos,
            bytes: data.to_vec(),
        })
    }
}

#[derive(Debug, Default)]
struct Record {
    single: Option<Vec<u8>>,
    joint: Option<Mixed>,
    coded_first: bool,
    // An already delivered static reference can unmask either successor.
    reference: Option<Vec<u8>>,
}

#[derive(Debug)]
struct Pending {
    bytes: Vec<u8>,
    decoded: bool,
}

#[derive(Default, Debug)]
pub(super) struct Decoder {
    allow_key: bool,
    collect: Option<probe::Collect>,
    records: BTreeMap<u32, Record>,
    early: BTreeMap<u32, Pending>,
    skipped: std::collections::BTreeSet<u32>,
}

impl Decoder {
    pub fn waiting(&self, id: u32) -> bool {
        self.early.contains_key(&id)
    }
    // Normal delivery removed the matched entries already. If expiration
    // or eviction moves the floor past a pending entry, the preview cannot
    // establish a new reference for the transport's decode chain.
    pub fn abandoned(&mut self, floor: u32) -> bool {
        self.records.retain(|&id, _| id.saturating_add(2) >= floor);
        if self.early.keys().any(|&id| id <= floor) {
            self.early.clear();
            return true;
        }
        false
    }

    pub fn unavailable(&mut self, id: u32) -> bool {
        self.skipped.remove(&id)
    }

    pub fn decoded(&mut self, id: u32) -> bool {
        if let Some(receipt) = self.early.get_mut(&id) {
            receipt.decoded = true;
            true
        } else {
            false
        }
    }

    // A second complete copy of each dependent symbol is proof of the
    // corresponding half. Never treat a single copy as both equations.
    fn equation(&self, base: u32) -> Option<VideoPacket> {
        let mut row = Vec::with_capacity(WIDTH + 6);
        let mut shape = None;
        for pos in 0..=1u8 {
            let id = base.checked_add(u32::from(pos) + 1)?;
            let entry = self.records.get(&id)?;
            let mix = entry.joint.as_ref()?;
            let raw = entry.single.as_ref()?;
            if mix.base != base
                || mix.pos != pos
                || raw.len() != mix.bytes.len()
                || shape.is_some_and(|s| s != mix.shape)
            {
                return None;
            }
            if pos == 0 {
                shape = Some(mix.shape);
                row.extend(u16::from(mix.shape.k).to_be_bytes());
                row.extend(u16::try_from(WIDTH).ok()?.to_be_bytes());
                row.extend(mix.shape.tail.to_be_bytes());
            }
            row.extend(raw.iter().zip(&mix.bytes).take(HALF).map(|(a, b)| a ^ b));
        }
        Some(VideoPacket {
            parity: true,
            header: VideoHeader {
                frame_id: base,
                ref_frame: base.checked_sub(1)?,
                frag_index: 0,
                frag_count: u16::from(shape?.m),
            },
            data: row,
        })
    }

    fn restore(&self, fr: &mut Frame) -> Result<(), Error> {
        let Some(record) = self.records.get(&fr.frame_id).filter(|r| r.coded_first) else {
            return Ok(());
        };
        if let Some(raw) = &record.single {
            fr.data.clone_from(raw);
            return Ok(());
        }
        let joint = record.joint.as_ref().ok_or(INVALID)?;
        let reference = self
            .records
            .get(&joint.base)
            .and_then(|r| r.reference.as_deref())
            .ok_or(INVALID)?;
        let row = joint.shape.row(reference)?;
        combine(&mut fr.data, half(&row, joint.pos).ok_or(INVALID)?);
        Ok(())
    }

    pub fn receive(
        &mut self,
        now: Time,
        rx: &mut Reassembler,
        mut packet: VideoPacket,
        mixed: bool,
        log: &mut DeliveryLog,
        decoded: Option<u32>,
    ) -> Result<Vec<Frame>, Error> {
        let id = packet.header.frame_id;
        if mixed && packet.header.ref_frame == id && self.allow_key {
            if !self.early.is_empty() || decoded.is_some_and(|v| v >= id) {
                return Ok(Vec::new());
            }
            let Some(frame) = rx.try_key_preview(now, packet) else {
                return Ok(Vec::new());
            };
            self.early.insert(
                id,
                Pending {
                    bytes: frame.data.clone(),
                    decoded: false,
                },
            );
            return Ok(vec![frame]);
        }
        if rx.floor().is_some_and(|f| id <= f) {
            if mixed {
                Mixed::parse(&mut packet)?;
            }
            rx.push(now, packet)?;
            return Ok(Vec::new());
        }
        if self.records.len() >= 64 && !self.records.contains_key(&id) {
            return Err(INVALID);
        }
        if mixed {
            let joint = Mixed::parse(&mut packet)?;
            let track = self.records.entry(id).or_default();
            if track.joint.is_none() {
                track.coded_first = track.single.is_none();
                track.joint = Some(joint);
            }
        } else if !packet.parity && packet.header.frag_count == 1 && packet.data.len() <= WIDTH {
            self.records
                .entry(id)
                .or_default()
                .single
                .get_or_insert_with(|| packet.data.clone());
        }
        let mut out = Vec::new();
        if let Some(first) = rx.push(now, packet)? {
            let released: Vec<_> = std::iter::once(first)
                .chain(std::iter::from_fn(|| rx.take_ready()))
                .collect();
            for mut fr in released {
                // A dependency can expire before an orphan arrives. Its
                // opaque symbol must follow the ordinary missing-reference
                // path; never parse those bytes as a video header.
                if self.records.get(&fr.frame_id).is_some_and(|r| {
                    r.coded_first
                        && r.single.is_none()
                        && r.joint.as_ref().is_some_and(|j| {
                            self.records
                                .get(&j.base)
                                .and_then(|x| x.reference.as_ref())
                                .is_none()
                        })
                }) {
                    self.skipped.insert(fr.frame_id);
                    out.push(fr);
                    continue;
                }
                self.restore(&mut fr)?;
                if (WIDTH + 1..=WIDTH * usize::from(MAX_DATA)).contains(&fr.data.len()) {
                    self.records.entry(fr.frame_id).or_default().reference = Some(fr.data.clone());
                }
                if let Some(p) = self.early.remove(&fr.frame_id) {
                    if p.bytes != fr.data {
                        return Err(INVALID);
                    }
                    if p.decoded {
                        log.delivered(fr.frame_id);
                    } else {
                        log.advance(fr.frame_id);
                    }
                } else {
                    out.push(fr);
                }
            }
        }
        if out.is_empty() && self.early.is_empty() && rx.floor() == decoded {
            if let Some(base) = decoded
                .and_then(|f| f.checked_add(1))
                // Only a foreground carrier may trigger a preview. A late
                // background retry should drive normal reassembly instead.
                .filter(|&n| id > n && id <= n.saturating_add(2))
            {
                if let Some(frames) = self
                    .equation(base)
                    .and_then(|repair| rx.try_preview(now, repair))
                {
                    for mut fr in frames {
                        self.restore(&mut fr)?;
                        self.early.insert(
                            fr.frame_id,
                            Pending {
                                bytes: fr.data.clone(),
                                decoded: false,
                            },
                        );
                        out.push(fr);
                    }
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]
    use super::*;
    use crate::transport::{fragment, rs_parity_for, Fec};

    fn packets() -> (Vec<Vec<u8>>, Vec<(VideoPacket, bool)>) {
        let mut tx = Encoder::default();
        let mut data = Vec::new();
        let mut wire = Vec::new();
        for (id, n) in [(2u32, 2 * WIDTH + 67), (3, HALF + 22), (4, WIDTH - 1)] {
            let mut bytes = (0..n)
                .map(|x| x.to_le_bytes()[0].wrapping_add(id.to_le_bytes()[0]))
                .collect::<Vec<_>>();
            let header = crate::video::FrameHeader {
                codec: crate::video::Codec::H264,
                key: false,
                width: 160,
                height: 90,
            };
            bytes[..crate::video::FRAME_HEADER_LEN].copy_from_slice(&header.frame(&[]));
            let parts = fragment(id, id - 1, &bytes, WIDTH).unwrap();
            let mut par = rs_parity_for(&parts, 150);
            let original = par.clone();
            let mixed = tx.protect(&parts, &mut par, id == 2);
            assert_eq!(mixed, id != 2);
            assert_eq!(par[0].data.len(), original[0].data.len());
            wire.extend(parts.into_iter().map(|p| (p, false)));
            wire.extend(par.into_iter().map(|p| (p, mixed)));
            data.push(bytes);
        }
        (data, wire)
    }

    #[test]
    fn reordered_or_lost_copies_do_not_change_payloads_or_forge_receipts() {
        let (data, packets) = packets();
        assert_eq!(packets.len(), 8);
        let mut helped = 0;
        for order in [
            [0, 1, 2, 3, 4, 5, 6, 7],
            [7, 6, 5, 4, 0, 2, 1, 3],
            [4, 0, 1, 7, 5, 3, 6, 2],
            [3, 1, 0, 5, 7, 6, 4, 2],
        ] {
            for mask in 0..256 {
                let mut rx = Reassembler::new(200_000, 16);
                rx.set_fec(Fec::Rs);
                rx.set_keyframe_grace(true);
                let key = fragment(1, 1, b"test", WIDTH).unwrap().remove(0);
                rx.push(Time::ZERO, key).unwrap().unwrap();
                let mut log = DeliveryLog::new();
                log.delivered(1);
                let mut assist = Decoder::default();
                let mut last = 1;
                let mut observed = false;
                let mut now = 0;
                // Replay all originals at the end to force a join on every path.
                for i in order
                    .into_iter()
                    .filter(|i| mask & (1 << i) == 0)
                    .chain([0, 1, 2, 4, 6])
                {
                    now += 1;
                    let (pkt, joint) = packets[i].clone();
                    let output = assist
                        .receive(Time(now), &mut rx, pkt, joint, &mut log, Some(last))
                        .unwrap();
                    for fr in output {
                        assert_eq!(fr.frame_id, last + 1);
                        assert_eq!(fr.data, data[usize::try_from(last - 1).unwrap()]);
                        last = fr.frame_id;
                        if !assist.decoded(last) {
                            log.delivered(last)
                        } else {
                            observed = true;
                        }
                    }
                    assert_eq!(Some(log.snapshot().0), rx.floor());
                }
                assert_eq!(last, 4);
                assert!(assist.early.is_empty());
                if observed {
                    helped += 1;
                }
            }
        }
        assert!(helped > 0);
    }

    #[test]
    fn expired_dependency_is_skipped_instead_of_decoding_a_masked_packet() {
        let (_, packets) = packets();
        let mut rx = Reassembler::new(10, 16);
        rx.set_fec(Fec::Rs);
        rx.set_keyframe_grace(true);
        let mut assist = Decoder::default();
        let mut log = DeliveryLog::new();
        let key = fragment(1, 1, b"test", WIDTH).unwrap().remove(0);
        rx.push(Time::ZERO, key).unwrap().unwrap();
        assist
            .receive(
                Time(1),
                &mut rx,
                packets[0].0.clone(),
                false,
                &mut log,
                Some(1),
            )
            .unwrap();
        assert_eq!(rx.expire(Time(1000)), vec![2]);
        let out = assist
            .receive(
                Time(1001),
                &mut rx,
                packets[5].0.clone(),
                true,
                &mut log,
                Some(1),
            )
            .unwrap();
        assert_eq!(out.len(), 1);
        assert!(assist.unavailable(out[0].frame_id));
    }

    #[test]
    fn deferred_preview_only_confirms_on_matching_original() {
        let (_, parts) = packets();
        let mut media = MediaReceiver::detached(Time::ZERO, 200_000);
        media.set_keyframe_grace(true);
        media.set_fec(Fec::Rs);
        media.enable_recovery_preview();
        let key = fragment(1, 1, b"test", WIDTH).unwrap().remove(0);
        media.reassembler.push(Time::ZERO, key).unwrap().unwrap();
        media.decoded = Some(1);
        media.log.delivered(1);
        let mut submitted = Vec::new();
        for (seq, i) in (1..).zip([0, 1, 4, 5, 6, 7, 2]) {
            let (pkt, mixed) = &parts[i];
            let mut w = crate::wire::Writer::new();
            pkt.header.encode(&mut w);
            w.bytes(&pkt.data);
            let flags = if *mixed {
                FLAG | super::super::FLAG_PARITY
            } else {
                0
            };
            let jobs = media
                .on_datagram_deferred(Time(10), Time(1), seq, flags, &w.into_vec())
                .unwrap();
            submitted.extend(jobs.iter().map(|j| j.frame_id));
            if i == 7 {
                assert_eq!(submitted, [2, 3, 4]);
                assert_eq!(media.log.snapshot().0, 1);
            }
        }
        assert_eq!(submitted, [2, 3, 4]);
        assert_eq!(media.log.snapshot().0, 4);
    }

    #[test]
    fn preview_expiry_does_not_confirm_the_following_frame() {
        let (_, parts) = packets();
        let mut media = MediaReceiver::detached(Time::ZERO, 10);
        media.preview = Some(Decoder::default());
        media.set_keyframe_grace(true);
        media.set_fec(Fec::Rs);
        let key = fragment(1, 1, b"test", WIDTH).unwrap().remove(0);
        media.reassembler.push(Time::ZERO, key).unwrap().unwrap();
        media.decoded = Some(1);
        media.log.delivered(1);
        for i in [0, 1, 4, 5, 6, 7] {
            let (pkt, mixed) = parts[i].clone();
            let assist = media.preview.as_mut().unwrap();
            let frames = assist
                .receive(
                    Time(1),
                    &mut media.reassembler,
                    pkt,
                    mixed,
                    &mut media.log,
                    media.decoded,
                )
                .unwrap();
            for f in frames {
                assert!(assist.decoded(f.frame_id));
                media.decoded = Some(f.frame_id);
            }
        }
        assert_eq!(media.decoded, Some(4));
        assert_eq!(media.log.snapshot().0, 1);
        media.settle(Time(1000));
        assert_eq!(media.decoded, None);
        assert!(media.preview.as_ref().unwrap().early.is_empty());
        assert_eq!(media.log.snapshot().1 & 7, 0);
    }

    #[test]
    fn late_background_retry_cannot_present_an_obsolete_intermediate_frame() {
        let (_, packets) = packets();
        let mut rx = Reassembler::new(200_000, 16);
        rx.set_keyframe_grace(true);
        rx.set_fec(Fec::Rs);
        let mut assist = Decoder::default();
        let mut log = DeliveryLog::new();
        let key = fragment(1, 1, b"test", WIDTH).unwrap().remove(0);
        rx.push(Time::ZERO, key).unwrap().unwrap();
        for i in [0, 4, 5, 6, 7] {
            let (p, m) = packets[i].clone();
            assert!(assist
                .receive(Time(10), &mut rx, p, m, &mut log, Some(1))
                .unwrap()
                .is_empty());
        }
        let next = fragment(5, 4, b"newest", WIDTH).unwrap().remove(0);
        assert!(assist
            .receive(Time(11), &mut rx, next, false, &mut log, Some(1))
            .unwrap()
            .is_empty());
        let delayed = packets[1].0.clone();
        assert!(assist
            .receive(Time(12), &mut rx, delayed, false, &mut log, Some(1))
            .unwrap()
            .is_empty());
        assert!(rx
            .try_preview(Time(12), assist.equation(2).unwrap())
            .is_none());
        let end = assist
            .receive(
                Time(13),
                &mut rx,
                packets[2].0.clone(),
                false,
                &mut log,
                Some(1),
            )
            .unwrap();
        assert_eq!(
            end.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            vec![2, 3, 4, 5]
        );
        assert!(assist.early.is_empty());
    }

    #[test]
    fn independent_row_works_when_the_original_first_parity_is_present() {
        // One missing data symbol beyond the ordinary protection budget.
        // Exercise zero, one, and multiple missing parity rows, including a short tail.
        for lost in [
            &[2usize, 5, 7, 8, 11][..],
            &[2, 5, 7, 26, 27],
            &[2, 5, 7, 25, 27],
            &[2, 24, 26, 27, 28],
        ] {
            let mut encoder = Encoder::default();
            let mut wire = Vec::new();
            let mut expected = Vec::new();
            for (id, n) in [(2u32, 24 * WIDTH + 307), (3, 699), (4, 1090)] {
                let bytes = (0..n)
                    .map(|i| (i * 173 + i / 19 + usize::try_from(id).unwrap()).to_le_bytes()[0])
                    .collect::<Vec<_>>();
                let orig = fragment(id, id - 1, &bytes, WIDTH).unwrap();
                let mut parity = rs_parity_for(&orig, 150);
                let before = parity.clone();
                let mixed = encoder.protect(&orig, &mut parity, id == 2);
                if id == 2 {
                    assert_eq!(before, parity);
                    assert_eq!(parity.len(), 4);
                }
                expected.push(bytes);
                wire.extend(orig.into_iter().map(|x| (x, false)));
                wire.extend(parity.into_iter().map(|x| (x, mixed)));
            }
            let mut rx = Reassembler::new(200_000, 16);
            rx.set_keyframe_grace(true);
            rx.set_fec(Fec::Rs);
            let key = fragment(1, 1, b"start", WIDTH).unwrap().remove(0);
            rx.push(Time::ZERO, key).unwrap().unwrap();
            let mut assist = Decoder::default();
            let mut log = DeliveryLog::new();
            log.delivered(1);
            let mut decoded = 1;
            let mut delivered = 0;
            for (i, (packet, mixed)) in wire.iter().enumerate() {
                if lost.contains(&i) {
                    continue;
                }
                for frame in assist
                    .receive(
                        Time(1),
                        &mut rx,
                        packet.clone(),
                        *mixed,
                        &mut log,
                        Some(decoded),
                    )
                    .unwrap()
                {
                    delivered += 1;
                    decoded += 1;
                    assert_eq!(frame.frame_id, decoded);
                    assert_eq!(frame.data, expected[delivered - 1]);
                    assert!(assist.decoded(decoded));
                }
            }
            assert_eq!(delivered, 3);
            assert_eq!(rx.floor(), Some(1));
            assert_eq!(log.snapshot(), (1, 1));
            assert!(assist
                .receive(
                    Time(2),
                    &mut rx,
                    wire[lost[0]].0.clone(),
                    false,
                    &mut log,
                    Some(decoded)
                )
                .unwrap()
                .is_empty());
            assert_eq!(rx.floor(), Some(4));
            assert_eq!(log.snapshot(), (4, 15));
        }
    }

    #[test]
    fn malformed_joint_is_rejected_before_it_can_advance_the_floor() {
        let (_, packets) = packets();
        for (i, bad) in [(0, 0), (1, 0), (2, 255), (4, 2), (5, 1)] {
            let mut p = packets[5].0.clone();
            p.data[i] = bad;
            let mut rx = Reassembler::new(200_000, 16);
            rx.set_fec(Fec::Rs);
            let mut assist = Decoder::default();
            let mut log = DeliveryLog::new();
            assert!(assist
                .receive(Time(1), &mut rx, p, true, &mut log, None)
                .is_err());
            assert_eq!(rx.floor(), None);
            assert_eq!(rx.pending(), 0);
            assert!(assist.records.is_empty());
        }
    }
}
