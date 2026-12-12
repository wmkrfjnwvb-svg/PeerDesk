//! 仅在打开事件跟踪时保存。记录真实发出的包和使画面进入解码的那个包。
//! 丢失的参考帧补齐后，最后一个来包可能属于另一帧。不能把两帧的时钟混用。
use crate::decode_time::DecodeRecord;
use peerdesk_core::{
    cc::report::PacketKind,
    media::{Outgoing, FLAG_PARITY},
    Time,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trigger {
    pub frame: u32,
    pub seq: u32,
    pub retransmit: bool,
    pub parity: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    pub enqueued: Time,
    pub started: Time,
    pub ready: Time,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub captured: Time,
    pub encoded: Time,
    pub key: bool,
    pub first_send: Option<Time>,
    pub last_original: Option<Time>,
    pub first_receive: Option<Time>,
    pub last_retry: Option<Time>,
    pub wire_bytes: u64,
    pub retry_bytes: u64,
    pub received_bytes: u64,
    pub trigger: Option<Trigger>,
    pub decoding: Option<Service>,
    pub change: Option<Time>,
    pub shown: Option<Time>,
}

#[derive(Debug, Clone, Default)]
pub struct Timeline {
    frames: BTreeMap<u32, Frame>,
    pending: BTreeMap<u32, Trigger>,
}

impl Timeline {
    #[must_use]
    pub fn rows(&self) -> &BTreeMap<u32, Frame> {
        &self.frames
    }

    pub(crate) fn encoded(&mut self, id: u32, captured: Time, encoded: Time, key: bool) {
        self.frames.insert(
            id,
            Frame {
                captured,
                encoded,
                key,
                ..Frame::default()
            },
        );
    }

    pub(crate) fn sent(&mut self, now: Time, seq: u32, packet: &Outgoing, bytes: u64) {
        let Some((frame, _)) = packet.fragment else {
            return;
        };
        let Some(row) = self.frames.get_mut(&frame) else {
            return;
        };
        let retransmit = packet.kind == PacketKind::Retransmit;
        let parity = packet.flags & FLAG_PARITY != 0;
        self.pending.insert(
            seq,
            Trigger {
                frame,
                seq,
                retransmit,
                parity,
            },
        );
        row.first_send.get_or_insert(now);
        row.wire_bytes = row.wire_bytes.saturating_add(bytes);
        if retransmit {
            row.last_retry = Some(now);
            row.retry_bytes = row.retry_bytes.saturating_add(bytes);
        } else if !parity {
            row.last_original = Some(now);
        }
    }

    pub(crate) fn received(&mut self, now: Time, seq: u32, bytes: u64) -> Option<Trigger> {
        let packet = self.pending.remove(&seq)?;
        let row = self.frames.get_mut(&packet.frame)?;
        row.first_receive.get_or_insert(now);
        row.received_bytes = row.received_bytes.saturating_add(bytes);
        Some(packet)
    }

    pub(crate) fn released(&mut self, id: u32, packet: Option<Trigger>, now: Time, inline: bool) {
        if let Some(row) = self.frames.get_mut(&id) {
            row.trigger = packet;
            if inline {
                row.decoding = Some(Service {
                    enqueued: now,
                    started: now,
                    ready: now,
                });
            }
        }
    }

    pub(crate) fn displayed(&mut self, id: u32, change: Option<Time>, now: Time) {
        if let Some(row) = self.frames.get_mut(&id) {
            row.change = change;
            row.shown = Some(now);
        }
    }

    pub(crate) fn finish(&mut self, records: &[DecodeRecord]) {
        self.pending.clear();
        for r in records {
            if let Some(f) = self.frames.get_mut(&r.frame_id) {
                f.decoding = Some(Service {
                    enqueued: r.enqueued,
                    started: r.started,
                    ready: r.ready,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_reference_repair_can_release_a_different_frame() {
        let mut trace = Timeline::default();
        let mut packet = Outgoing {
            kind: PacketKind::Retransmit,
            flags: 0,
            fragment: Some((7, 2)),
            body: vec![],
        };
        trace.encoded(7, Time(1), Time(2), true);
        trace.encoded(8, Time(3), Time(4), false);
        trace.sent(Time(6), 51, &packet, 276);
        let trigger = trace.received(Time(9), 51, 276);
        trace.released(8, trigger, Time(9), true);
        assert!(trace.received(Time(10), 51, 276).is_none());
        let old = trace.rows().get(&7).unwrap();
        assert_eq!(old.wire_bytes, 276);
        assert_eq!(old.received_bytes, 276);
        assert_eq!(old.retry_bytes, 276);
        let current = trace.rows().get(&8).unwrap();
        assert_eq!(
            current.trigger,
            Some(Trigger {
                frame: 7,
                seq: 51,
                retransmit: true,
                parity: false
            })
        );
        assert_eq!(current.retry_bytes, 0);
        packet.fragment = None;
        trace.sent(Time(11), 52, &packet, 1200);
        assert!(trace.received(Time(12), 52, 1200).is_none());
    }
}
