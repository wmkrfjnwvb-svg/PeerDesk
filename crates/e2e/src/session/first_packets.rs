//! 只观察第一个画面在仿真网络入口的发送尝试。网络真值不能从这里返回发送端。
use peerdesk_core::{
    cc::report::PacketKind,
    media::{Outgoing, FLAG_PARITY},
    sim::NetStats,
    Time,
};

#[derive(Default)]
pub(super) struct FirstPackets {
    original: Counts,
    parity: Counts,
    repair: Counts,
    last: Option<Time>,
    first_drop: Option<Time>,
}

#[derive(Default)]
struct Counts {
    packets: u64,
    bytes: u64,
    queue: u64,
    lost: u64,
}

impl Counts {
    fn line(&self) -> String {
        format!(
            "{}/{}/{}/{}",
            self.packets, self.bytes, self.queue, self.lost
        )
    }
}

impl FirstPackets {
    pub(super) fn sent(
        &mut self,
        now: Time,
        outgoing: &Outgoing,
        bytes: usize,
        before: NetStats,
        after: NetStats,
    ) {
        if !matches!(outgoing.fragment, Some((1, _))) {
            return;
        }
        let bin = match outgoing.kind {
            PacketKind::Media if outgoing.flags & FLAG_PARITY == 0 => &mut self.original,
            PacketKind::Media => &mut self.parity,
            PacketKind::Retransmit => &mut self.repair,
            PacketKind::Probe(_) => return,
        };
        bin.packets += 1;
        bin.bytes += u64::try_from(bytes).unwrap_or_default();
        if before.queue_dropped < after.queue_dropped {
            bin.queue += 1;
            self.first_drop.get_or_insert(now);
        }
        if before.lost < after.lost {
            bin.lost += 1;
        }
        self.last = Some(now);
    }

    pub(super) fn append(&self, lines: &mut Vec<String>) {
        let Some(last) = self.last else { return };
        let first = self
            .first_drop
            .map_or_else(|| "NA".to_owned(), |t| t.micros().to_string());
        lines.push(format!(
            "首图网络入口（包/B/队满/链路丢失） 原片 {} 校验 {} 重传 {} 首次队满 {} us 最后发出 {} us",
            self.original.line(), self.parity.line(), self.repair.line(), first, last.micros()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_frame_ingress_separates_repair_parity_and_immediate_loss() {
        let mut tally = FirstPackets::default();
        let mut lines = Vec::new();
        let zero = NetStats::default();
        let full = NetStats {
            queue_dropped: 1,
            ..zero
        };
        let down = NetStats { lost: 1, ..zero };
        let mut packet = Outgoing {
            flags: 0,
            body: vec![],
            kind: PacketKind::Media,
            fragment: Some((2, 1)),
        };
        tally.sent(Time(10), &packet, 700, zero, full);
        packet.fragment = Some((1, 1));
        packet.kind = PacketKind::Probe(4);
        tally.sent(Time(11), &packet, 600, zero, down);
        tally.append(&mut lines);
        assert!(lines.is_empty());
        packet.kind = PacketKind::Media;
        tally.sent(Time(12), &packet, 550, zero, full);
        tally.sent(Time(13), &packet, 500, full, full);
        packet.flags = FLAG_PARITY;
        tally.sent(Time(14), &packet, 300, zero, down);
        packet.kind = PacketKind::Retransmit;
        tally.sent(Time(15), &packet, 450, zero, full);
        tally.append(&mut lines);
        assert_eq!(lines, ["首图网络入口（包/B/队满/链路丢失） 原片 2/1050/1/0 校验 1/300/0/1 重传 1/450/1/0 首次队满 12 us 最后发出 15 us"]);
    }
}
