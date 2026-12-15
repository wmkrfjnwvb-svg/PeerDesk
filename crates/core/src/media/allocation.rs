//! 统一按数据报包体核算，并单列外层头。出队和交网是两种事件。
//! 节奏器持有未派发的实物，发送端只累计已经交网的费用。
use super::{Outgoing, PacketKind, FLAG_PARITY};
use crate::cc::probe::PROBE_PACKET_BYTES;
use crate::proto::HEADER_LEN;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    pub original: u64,
    pub parity: u64,
    pub repair: u64,
    pub probe: u64,
    headers: u64,
}

impl Traffic {
    pub(crate) fn packets<'a>(packets: impl IntoIterator<Item = &'a Outgoing>) -> Self {
        let mut result = Self::default();
        for packet in packets {
            result.add(packet);
        }
        result
    }

    pub(crate) fn add(&mut self, packet: &Outgoing) {
        let entry = match packet.kind {
            PacketKind::Probe(_) => &mut self.probe,
            PacketKind::Retransmit => &mut self.repair,
            PacketKind::Media if packet.flags & FLAG_PARITY != 0 => &mut self.parity,
            PacketKind::Media => &mut self.original,
        };
        *entry = entry.saturating_add(packet.body_bytes());
        self.headers = self.headers.saturating_add(header());
    }

    pub(crate) fn reserve_probes(&mut self, count: u32) {
        let n = u64::from(count);
        let body = u64::from(PROBE_PACKET_BYTES).saturating_sub(header());
        self.probe = self.probe.saturating_add(n.saturating_mul(body));
        self.headers = self.headers.saturating_add(n.saturating_mul(header()));
    }

    /// 由媒体令牌支付的包体。探测按获批的包串速度单独派发。
    #[must_use]
    pub fn media_bytes(self) -> u64 {
        self.original
            .saturating_add(self.parity)
            .saturating_add(self.repair)
    }

    /// 全部数据报的实际字节，含探测和外层头。
    #[must_use]
    pub fn wire_bytes(self) -> u64 {
        self.media_bytes()
            .saturating_add(self.probe)
            .saturating_add(self.headers)
    }
}

fn header() -> u64 {
    u64::try_from(HEADER_LEN).unwrap_or(u64::MAX)
}

impl Outgoing {
    pub(crate) fn body_bytes(&self) -> u64 {
        u64::try_from(self.body.len()).unwrap_or(u64::MAX)
    }
}
