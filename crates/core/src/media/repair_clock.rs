//! 首图期间收到的实际路径回报，仅用于判断是否还要等。重传不能证明原片已收到。
use crate::cc::report::{PacketKind, PacketResult};
use crate::Time;

#[derive(Debug, Default)]
pub(super) struct RepairClock(Option<Progress>);

impl RepairClock {
    pub fn observe(&mut self, now: Time, p: &PacketResult, frame: u32, first: Option<u32>) {
        // 路径切换和首图替换均重建时钟。晚到的旧副本不能为新首图背书。
        let active = match p.sent.kind {
            PacketKind::Media => p.sent.frame == Some(frame),
            PacketKind::Retransmit => first.is_some_and(|seq| p.sent.seq > seq),
            PacketKind::Probe(_) => false,
        };
        if active && p.recv_time.is_some() && p.sent.send_time <= now {
            Progress::record(&mut self.0, now, p);
        }
    }

    pub fn turn(&self, now: Time, sent: Time, rtt: u64) -> Option<u64> {
        let p = self.0.as_ref()?;
        (p.sent <= sent && now <= p.reported.plus(rtt)).then(|| p.reported.since(p.sent))
    }
}

/// 首图在途片的回报时钟，所有时刻均来自发送端。只用于推迟重复修复。
#[derive(Debug)]
struct Progress {
    sent: Time,
    seq: u32,
    reported: Time,
}

impl Progress {
    fn record(last: &mut Option<Self>, now: Time, p: &PacketResult) {
        let sent = p.sent.send_time;
        let seq = p.sent.seq;
        if last
            .as_ref()
            .is_none_or(|old| (sent, seq) > (old.sent, old.seq))
        {
            *last = Some(Self {
                sent,
                seq,
                reported: now,
            });
        }
    }
}
