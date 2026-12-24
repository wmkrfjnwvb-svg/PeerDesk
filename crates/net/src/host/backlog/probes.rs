//! 用交给 QUIC 后的本地时钟观测探测包与原片的相对顺序。
//! 不复制包体，不用反馈到达时刻推算发送或显示耗时。
use super::{original, Outgoing, PacketKind, Time, VecDeque, NEXT_US};
use peerdesk_core::cc::probe::ProbeCluster;
use peerdesk_core::pacer::Credit;

const MAX_TRAINS: usize = 16;

#[derive(Default)]
pub(in crate::host) struct Trains {
    pending: VecDeque<Train>,
    // 完整组已等到下一原片后，在窗口刷新前也不用再访问队列。
    watching: bool,
    omitted: u32,
}

struct Train {
    cluster: ProbeCluster,
    sent: u32,
    first: Time,
    last: Time,
    queued_first: usize,
    queued_last: usize,
    with_credit: u32,
    ready: Option<(u32, Time)>,
    next: Option<(u32, u16, Time)>,
}

impl Train {
    fn complete(&self) -> bool {
        self.sent == self.cluster.packets
    }

    fn line(&self) -> String {
        let ready = self.ready.map_or_else(
            || "NA".to_owned(),
            |(id, at)| format!("{id}/{}", at.micros()),
        );
        let next = self.next.map_or_else(
            || "NA".to_owned(),
            |(id, index, at)| format!("{id}/{index}/{}", at.micros()),
        );
        format!(
            "探测交网 group={} target_bps={} packets={} first_us={} last_us={} queued_first={} queued_last={} with_credit={} ready={ready} next={next}",
            self.cluster.id, self.cluster.target_bps, self.sent, self.first.micros(),
            self.last.micros(), self.queued_first, self.queued_last, self.with_credit,
        )
    }
}

impl Trains {
    pub(in crate::host) fn enqueue(&mut self, cluster: ProbeCluster) {
        if cluster.packets == 0 || self.pending.len() >= MAX_TRAINS {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        self.pending.push_back(Train {
            cluster,
            sent: 0,
            first: Time::ZERO,
            last: Time::ZERO,
            queued_first: 0,
            queued_last: 0,
            with_credit: 0,
            ready: None,
            next: None,
        });
        self.watching = true;
    }

    /// 只在首包已发且末包未发时读一次时钟。已在队列里的帧不能补造入队时间。
    pub(in crate::host) fn ready(&mut self, frame: u32, now: impl FnOnce() -> Time) {
        if !self.watching {
            return;
        }
        if let Some(t) = self
            .pending
            .iter_mut()
            .find(|t| t.sent != 0 && !t.complete() && t.ready.is_none())
        {
            t.ready = Some((frame, now()));
        }
    }

    pub(in crate::host) fn submitted(&mut self, packet: &Outgoing, at: Time, credit: Credit) {
        if !self.watching {
            return;
        }
        if let PacketKind::Probe(id) = packet.kind {
            if let Some(t) = self
                .pending
                .iter_mut()
                .find(|t| t.cluster.id == id && !t.complete())
            {
                if t.sent == 0 {
                    t.first = at;
                    t.queued_first = credit.queued_packets;
                }
                t.sent += 1;
                t.last = at;
                t.queued_last = credit.queued_packets;
                if credit.queued_packets > 0 && credit.ready > 0 {
                    t.with_credit += 1;
                }
            }
        } else if let Some((frame, index)) = original(packet) {
            self.watching = false;
            for t in &mut self.pending {
                if !t.complete() {
                    self.watching = true;
                } else if t.next.is_none() && at.since(t.last) <= NEXT_US {
                    t.next = Some((frame, index, at));
                }
            }
        }
    }

    pub(in crate::host) fn flush(&mut self, now: Time, closing: bool) {
        while let Some(t) = self.pending.front() {
            if !closing && (!t.complete() || t.next.is_none() && now.since(t.last) <= NEXT_US) {
                break;
            }
            if t.complete() {
                crate::note!(info, target: "peerdesk::stats", "{}", t.line());
            } else {
                self.omitted = self.omitted.saturating_add(1);
            }
            self.pending.pop_front();
        }
        if self.pending.is_empty() {
            self.watching = false;
        }
        if self.omitted != 0 {
            crate::note!(info, target: "peerdesk::stats", "探测交网 采样未完成 omitted={}", std::mem::take(&mut self.omitted));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::media::FLAG_PARITY;

    fn cluster(id: u32) -> ProbeCluster {
        ProbeCluster {
            id,
            target_bps: 4_200_000,
            packets: 2,
        }
    }

    fn packet(kind: PacketKind) -> Outgoing {
        Outgoing {
            kind,
            flags: 0,
            fragment: if matches!(kind, PacketKind::Probe(_)) {
                None
            } else {
                Some((2, 0))
            },
            body: vec![],
        }
    }

    fn credit(queued_packets: usize, ready: i64) -> Credit {
        Credit {
            queued_packets,
            before: 0,
            ready,
            after: 0,
        }
    }

    #[test]
    fn tracks_the_first_new_frame_and_first_original_after_a_train() {
        let mut trains = Trains::default();
        trains.ready(1, || panic!());
        trains.enqueue(cluster(7));
        trains.ready(1, || panic!());
        let probe = packet(PacketKind::Probe(7));
        trains.submitted(&probe, Time(10), credit(0, 100));
        trains.ready(2, || Time(12));
        trains.ready(3, || panic!());
        trains.flush(Time(15), false);
        trains.submitted(&probe, Time(19), credit(3, 1));
        trains.ready(4, || panic!());
        let mut parity = packet(PacketKind::Media);
        parity.flags = FLAG_PARITY;
        trains.submitted(&parity, Time(20), credit(3, 0));
        trains.submitted(&packet(PacketKind::Retransmit), Time(20), credit(3, 0));
        trains.flush(Time(20), false);
        assert!(trains.pending[0].next.is_none());
        trains.submitted(&packet(PacketKind::Media), Time(21), credit(1, 10));
        assert_eq!(trains.pending[0].line(), "探测交网 group=7 target_bps=4200000 packets=2 first_us=10 last_us=19 queued_first=0 queued_last=3 with_credit=1 ready=2/12 next=2/0/21");
        assert!(!trains.watching);
        trains.flush(Time(21), false);
        assert!(trains.pending.is_empty());
    }

    #[test]
    fn adjacent_groups_do_not_share_ready_times_or_count_stale_media() {
        let mut trains = Trains::default();
        trains.enqueue(cluster(7));
        trains.enqueue(cluster(8));
        for id in [7, 8] {
            let probe = packet(PacketKind::Probe(id));
            let at = 10 * u64::from(id);
            trains.submitted(&probe, Time(at), credit(1, -1));
            trains.ready(id, || Time(at + 1));
            trains.submitted(&probe, Time(at + 2), credit(1, 0));
        }
        let at = Time(NEXT_US + 82);
        trains.submitted(&packet(PacketKind::Media), at, credit(1, 1));
        let first = &trains.pending[0];
        assert_eq!(first.ready, Some((7, Time(71))));
        assert!(first.next.is_none());
        assert_eq!(first.with_credit, 0);
        let second = &trains.pending[1];
        assert_eq!(second.ready, Some((8, Time(81))));
        assert_eq!(second.next, Some((2, 0, at)));
        trains.flush(at, false);
        assert!(trains.pending.is_empty());
    }

    #[test]
    fn bound_partial_groups_and_close_without_fabricating_samples() {
        let mut trains = Trains::default();
        for id in 1..=MAX_TRAINS + 1 {
            trains.enqueue(cluster(u32::try_from(id).unwrap_or(u32::MAX)));
        }
        assert_eq!(trains.pending.len(), MAX_TRAINS);
        assert_eq!(trains.omitted, 1);
        trains.submitted(&packet(PacketKind::Probe(1)), Time(4), credit(3, 1));
        assert!(!trains.pending[0].complete());
        trains.flush(Time(5), true);
        assert!(!trains.watching);
        assert!(trains.pending.is_empty());
        assert_eq!(trains.omitted, 0);
    }
}
