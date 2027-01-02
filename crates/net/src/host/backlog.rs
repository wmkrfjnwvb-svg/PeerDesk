//! 只观察大帧和下一帧交给 QUIC 时的缓冲占用，不干预分片、发送节奏或反馈。
//! 原始片在节奏器内按帧顺序交网。中途插入的补包、校验和探测都不作为帧边界。
mod gaps;
mod probes;

use std::collections::VecDeque;

use peerdesk_core::cc::report::PacketKind;
use peerdesk_core::media::{Outgoing, FLAG_PARITY};
use peerdesk_core::time::Time;
use peerdesk_core::transport::Fec;

/// 大帧区间与带宽估计的记录一致。
pub(super) const LARGE: usize = 100_000;
const MAX_PENDING: usize = 8;
const MAX_SAMPLES: usize = 64;
const NEXT_US: u64 = 1_000_000;

#[derive(Debug)]
struct Frame {
    id: u32,
    bytes: usize,
    queued: Time,
    last: u16,
    finish_ns: u64,
    parity_parts: usize,
    fec: Fec,
}

#[derive(Debug)]
struct Head {
    frame: Frame,
    at: Time,
    used: usize,
}

#[derive(Debug)]
struct Sample {
    head: Head,
    tail: Time,
    after: usize,
    next: Option<(u32, u64, usize)>,
}

#[derive(Default)]
pub(super) struct Backlog {
    /// 这一场的账。和缓冲占用在同一个地方记：每片交网的那一刻。
    pub(super) ledger: super::ledger::Ledger,
    pub(super) gaps: gaps::Gaps,
    pub(super) trains: probes::Trains,
    pending: VecDeque<Frame>,
    current: Option<Head>,
    samples: VecDeque<Sample>,
    omitted: u32,
}

fn original(o: &Outgoing) -> Option<(u32, u16)> {
    o.fragment
        .filter(|_| o.kind == PacketKind::Media && o.flags & FLAG_PARITY == 0)
}

impl Backlog {
    pub(super) fn queued(
        &mut self,
        bytes: usize,
        queued: Time,
        out: &[Outgoing],
        finish_ns: u64,
        fec: Fec,
    ) {
        if bytes < LARGE {
            return;
        }
        let Some((id, last)) = out.iter().rev().find_map(original) else {
            return;
        };
        if self.pending.len() == MAX_PENDING {
            self.pending.pop_front();
            self.omitted = self.omitted.saturating_add(1);
        }
        self.pending.push_back(Frame {
            id,
            bytes,
            queued,
            last,
            finish_ns,
            // finish_capture 返回同一帧从 0 开始的所有原片，之后才是校验片。
            parity_parts: out.len().saturating_sub(usize::from(last) + 1),
            fec,
        });
    }

    /// 返回 true 表示本片是正在跟踪的大帧末片，交网后需要再读一次。
    pub(super) fn before(&mut self, o: &Outgoing, read: impl FnOnce() -> (Time, usize)) -> bool {
        let Some((id, index)) = original(o) else {
            return false;
        };
        if index == 0 {
            // 下一帧已经开始，缺尾片的旧帧不能再结算。
            if self.current.take().is_some() {
                self.omitted = self.omitted.saturating_add(1);
            }
            let slot = self.pending.iter().position(|f| f.id == id);
            let previous = self.samples.back_mut().filter(|s| s.next.is_none());
            if previous.is_none() && slot.is_none() {
                return false;
            }
            // 连续两帧都是大帧时，一次查询同时作为前帧的后继和本帧的起点。
            let (at, used) = read();
            if let Some(s) = previous {
                let gap = at.since(s.tail);
                if gap <= NEXT_US {
                    s.next = Some((id, gap, used));
                }
            }
            if let Some(i) = slot {
                // 此前排队但没发出首片的帧已经被撤销。
                self.pending.drain(..i);
                self.current = self
                    .pending
                    .pop_front()
                    .map(|frame| Head { frame, at, used });
            }
        }
        self.current
            .as_ref()
            .is_some_and(|h| (h.frame.id, h.frame.last) == (id, index))
    }

    pub(super) fn after(&mut self, tail: Time, after: usize) {
        let Some(head) = self.current.take() else {
            return;
        };
        if self.samples.len() == MAX_SAMPLES {
            self.omitted = self.omitted.saturating_add(1);
            return;
        }
        self.samples.push_back(Sample {
            head,
            tail,
            after,
            next: None,
        });
    }

    /// 在现有统计时钟上合并写日志，避免在交网循环中做字符串格式化。
    pub(super) fn flush(&mut self, now: Time, closing: bool) {
        self.trains.flush(now, closing);
        if let Some(line) = self.gaps.take_line() {
            crate::note!(info, target: "peerdesk::stats", "{line}");
        }
        while let Some(s) = self.samples.front() {
            if s.next.is_none() && !closing && now.since(s.tail) <= NEXT_US {
                break;
            }
            crate::note!(info, target: "peerdesk::stats",
                "大帧发送缓冲 frame={} payload_bytes={} first_us={} pacer_us={} submit_us={} before_bytes={} after_bytes={} next={} finish_ns={} data_parts={} parity_parts={} fec={}",
                s.head.frame.id, s.head.frame.bytes, s.head.at.micros(), s.head.at.since(s.head.frame.queued),
                s.tail.since(s.head.at), s.head.used, s.after,
                s.next.map_or_else(|| "NA".to_string(), |(id, gap, bytes)| format!("{id}/{gap}/{bytes}")),
                s.head.frame.finish_ns, usize::from(s.head.frame.last) + 1, s.head.frame.parity_parts,
                match s.head.frame.fec { Fec::Rs => "rs", Fec::Xor => "xor" });
            self.samples.pop_front();
        }
        if self.omitted != 0 {
            crate::note!(info, target: "peerdesk::stats", "大帧发送缓冲 采样未完成 omitted={}", std::mem::take(&mut self.omitted));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(id: u32, index: u16) -> Outgoing {
        Outgoing {
            flags: 0,
            body: vec![],
            fragment: Some((id, index)),
            kind: PacketKind::Media,
        }
    }

    #[test]
    fn only_sample_original_boundaries_and_reuse_the_next_head() {
        let mut watch = Backlog::default();
        let mut parity = packet(4, 0);
        parity.flags = FLAG_PARITY;
        let mut repair = packet(4, 1);
        repair.kind = PacketKind::Retransmit;
        let mut probe = packet(4, 0);
        probe.fragment = None;
        probe.kind = PacketKind::Probe(2);
        watch.queued(LARGE - 1, Time(2), &[packet(3, 0)], 0, Fec::Xor);
        assert!(!watch.before(&packet(3, 0), || panic!()));
        watch.queued(
            LARGE,
            Time(4),
            &[packet(4, 0), packet(4, 1), parity.clone()],
            789,
            Fec::Rs,
        );
        watch.queued(
            LARGE + 2,
            Time(6),
            &[packet(5, 0), packet(5, 1)],
            0,
            Fec::Xor,
        );
        assert!(!watch.before(&packet(4, 0), || (Time(10), 0)));
        for o in [&parity, &repair, &probe] {
            assert!(!watch.before(o, || panic!()));
        }
        assert!(watch.before(&packet(4, 1), || panic!()));
        watch.after(Time(22), 558);
        watch.flush(Time(24), false);
        assert!(!watch.before(&packet(5, 0), || (Time(30), 230)));
        assert_eq!(watch.samples.front().unwrap().next, Some((5, 8, 230)));
        let sample = &watch.samples.front().unwrap().head.frame;
        assert_eq!(
            (sample.finish_ns, sample.parity_parts, sample.fec),
            (789, 1, Fec::Rs)
        );
        let next = watch.current.as_ref().unwrap();
        assert_eq!(next.used, 230);
        assert_eq!(
            (
                next.frame.finish_ns,
                next.frame.parity_parts,
                next.frame.fec
            ),
            (0, 0, Fec::Xor)
        );
        assert!(watch.before(&packet(5, 1), || panic!()));
        watch.after(Time(32), 250);
        assert!(!watch.before(&packet(6, 0), || (Time(37), 0)));
        assert!(!watch.before(&packet(7, 0), || panic!()));
        assert_eq!(watch.samples.back().unwrap().next, Some((6, 5, 0)));
        watch.flush(Time(38), false);
        assert!(watch.samples.is_empty());
    }

    #[test]
    fn cancelled_packets_and_idle_time_do_not_create_a_successor() {
        let mut watch = Backlog::default();
        watch.queued(LARGE, Time(1), &[packet(1, 0), packet(1, 1)], 0, Fec::Xor);
        assert!(!watch.before(&packet(1, 0), || (Time(5), 10)));
        watch.queued(LARGE, Time(6), &[packet(2, 0), packet(2, 1)], 0, Fec::Xor);
        watch.queued(LARGE, Time(7), &[packet(3, 0), packet(3, 1)], 0, Fec::Xor);
        assert!(!watch.before(&packet(3, 0), || (Time(8), 11)));
        assert_eq!(watch.omitted, 1);
        assert!(watch.pending.is_empty());
        assert!(watch.before(&packet(3, 1), || panic!()));
        watch.after(Time(10), 12);
        assert!(!watch.before(&packet(4, 0), || (Time(11 + NEXT_US), 0)));
        assert_eq!(watch.samples.front().unwrap().next, None);
        watch.flush(Time(12 + NEXT_US), false);
        assert!(watch.samples.is_empty());
    }
}

#[cfg(test)]
mod loopback {
    use peerdesk_core::{crypto::Policy, proto::Channel};
    use std::time::Duration;

    use crate::{Identity, Node};

    /// 单线程执行器交回控制前连接驱动无法取包，能确定检查“已提交但未组包”的状态。
    #[tokio::test(flavor = "current_thread")]
    async fn queued_datagrams_have_a_zero_baseline_and_clear_on_drain() {
        let addr = ([127, 0, 0, 1], 0).into();
        let policy = Policy::recommended();
        let a = Node::bind(addr, &Identity::generate().unwrap(), &policy).unwrap();
        let b = Node::bind(addr, &Identity::generate().unwrap(), &policy).unwrap();
        let (tx, rx) = tokio::join!(b.connect(a.local_addr().unwrap(), None), a.accept());
        let tx = tx.unwrap();
        let rx = rx.unwrap().unwrap();
        assert_eq!(tx.datagram_queue_bytes(), 0);
        tx.send(Channel::Video, &[8; 1000]).unwrap();
        let one = tx.datagram_queue_bytes();
        assert!(one >= 1000);
        tx.send(Channel::Control, &[9; 1000]).unwrap();
        assert_eq!(tx.datagram_queue_bytes(), 2 * one);
        tokio::time::timeout(Duration::from_secs(3), async {
            rx.recv().await.unwrap();
            rx.recv().await.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(tx.datagram_queue_bytes(), 0);
        tx.close("done");
        a.close();
        b.close();
    }
}

#[cfg(test)]
mod benchmark;
