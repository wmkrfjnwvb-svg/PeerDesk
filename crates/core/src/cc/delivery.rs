//! 独立观察原片送达与未回报数据报。只有已确认的原片能参与速率对照。
use super::report::{PacketKind, PacketResult, SendHistory, DELTA_UNIT_US, MAX_REPORT_PACKETS};
use crate::framecc::{MIN_ARRIVED_TO_RAISE, MIN_LENGTH, MIN_SPAN_US};
use crate::Time;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Empty,
    Stale,
    Sparse,
    Batched,
    Measured { bps: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evidence {
    pub state: State,
    pub packets: usize,
    pub frames: usize,
    pub send_us: u64,
    pub receive_us: u64,
    pub age_us: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
struct Arrival {
    frame: u32,
    received: Time,
    bytes: u64,
}

/// 按发送时间保留至多一份最大报告大小的原包。由已去重的发送历史喂入。
#[derive(Debug, Default)]
pub struct Window {
    path_since: Option<Time>,
    history: BTreeMap<(Time, u32), Arrival>,
}

/// 发送历史中还没有逐包回报的数据报字节。既可能在途，也可能只缺反馈。
/// 旧路径与超出近期窗口的字节各自单列，近期各项均含数据报头。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Unreported {
    pub interval_us: u64,
    pub original: u64,
    /// 没有关联原片帧号的媒体包，含校验片。
    pub other_media: u64,
    pub retry: u64,
    pub probe: u64,
    pub older: u64,
    pub previous_path: u64,
}

impl Window {
    fn previous_path(&self, at: Time) -> bool {
        self.path_since.is_some_and(|t| at <= t)
    }

    pub(crate) fn unreported(
        &self,
        history: &SendHistory,
        now: Time,
        interval_us: u64,
    ) -> Unreported {
        let mut bytes = Unreported {
            interval_us,
            ..Unreported::default()
        };
        for sent in history.pending().filter(|p| p.send_time <= now) {
            let bucket = if self.previous_path(sent.send_time) {
                &mut bytes.previous_path
            } else if now.since(sent.send_time) >= interval_us {
                &mut bytes.older
            } else {
                match (sent.kind, sent.frame) {
                    (PacketKind::Media, Some(_)) => &mut bytes.original,
                    (PacketKind::Media, None) => &mut bytes.other_media,
                    (PacketKind::Retransmit, _) => &mut bytes.retry,
                    (PacketKind::Probe(_), _) => &mut bytes.probe,
                }
            };
            *bucket = bucket.saturating_add(u64::from(sent.size));
        }
        bytes
    }

    /// 与切路同刻的发送无法证明属于新路径，也不拿来估计。
    pub fn change_path(&mut self, now: Time) {
        if self.path_since.is_none_or(|t| t < now) {
            self.history.clear();
            self.path_since = Some(now);
        }
    }

    pub fn reported(&mut self, now: Time, packets: &[PacketResult]) {
        for packet in packets {
            let sent = packet.sent;
            let (PacketKind::Media, Some(frame), Some(received)) =
                (sent.kind, sent.frame, packet.recv_time)
            else {
                continue;
            };
            if sent.send_time > now || self.previous_path(sent.send_time) {
                continue;
            }
            self.history
                .entry((sent.send_time, sent.seq))
                .or_insert(Arrival {
                    frame,
                    received,
                    bytes: u64::from(sent.size),
                });
            if self.history.len() > MAX_REPORT_PACKETS {
                self.history.pop_first();
            }
        }
    }

    /// 在最后有证据的原片之前取一个窗口。使用发送端时间判龄，迟到的 ACK 不能续期。
    #[must_use]
    pub fn snapshot(&self, now: Time, interval_us: u64, fresh_us: u64) -> Evidence {
        let Some((&(last, _), tail)) = self.history.last_key_value() else {
            return Evidence::empty(State::Empty, None);
        };
        let age = now.since(last);
        let Some(remaining) = fresh_us.checked_sub(age) else {
            return Evidence::empty(State::Stale, Some(age));
        };
        let from = Time(last.micros().saturating_sub(interval_us.min(remaining)));
        let mut summary = Summary::new(last, tail);
        for (&(sent, _), packet) in self.history.range((from, 0)..) {
            summary.add(sent, packet);
        }
        summary.evidence(age)
    }
}

struct Summary {
    first: Time,
    last: Time,
    first_recv: Time,
    last_recv: Time,
    first_recv_bytes: u64,
    last_sent_bytes: u64,
    total: u64,
    count: usize,
    frames: BTreeSet<u32>,
}

impl Summary {
    fn new(last: Time, tail: &Arrival) -> Self {
        Self {
            first: last,
            last,
            first_recv: tail.received,
            last_recv: tail.received,
            first_recv_bytes: tail.bytes,
            last_sent_bytes: tail.bytes,
            total: 0,
            count: 0,
            frames: BTreeSet::new(),
        }
    }

    fn add(&mut self, sent: Time, packet: &Arrival) {
        self.first = self.first.min(sent);
        // 同一接收时刻可能有多个包。扣最大的首包，使乱序或批读不会抬高读数。
        if packet.received < self.first_recv
            || (packet.received == self.first_recv && packet.bytes > self.first_recv_bytes)
        {
            self.first_recv = packet.received;
            self.first_recv_bytes = packet.bytes;
        }
        self.last_recv = self.last_recv.max(packet.received);
        if sent == self.last {
            self.last_sent_bytes = self.last_sent_bytes.max(packet.bytes);
        }
        self.count += 1;
        self.frames.insert(packet.frame);
        self.total += packet.bytes;
    }

    fn evidence(self, age: u64) -> Evidence {
        let send_us = self.last.since(self.first);
        let receive_us = self.last_recv.since(self.first_recv);
        Evidence {
            state: self.classify(send_us, receive_us),
            packets: self.count,
            frames: self.frames.len(),
            send_us,
            receive_us,
            age_us: Some(age),
        }
    }

    fn classify(&self, send: u64, recv: u64) -> State {
        if self.count < MIN_ARRIVED_TO_RAISE as usize || self.total < MIN_LENGTH {
            return State::Sparse;
        }
        if send < MIN_SPAN_US || recv < MIN_SPAN_US {
            return State::Batched;
        }
        // 发送从第一包开始计时，末包尚未序列化。接收从第一包抵达计时，首包已经到齐。
        // 报告有一个时钟刻度的跨度误差。保留真实停顿，不假设桌面一定在持续供帧。
        let offered = (self.total - self.last_sent_bytes) * 8_000_000 / send;
        let delivered =
            (self.total - self.first_recv_bytes) * 8_000_000 / recv.saturating_add(DELTA_UNIT_US);
        State::Measured {
            bps: offered.min(delivered),
        }
    }
}

impl Evidence {
    fn empty(state: State, age_us: Option<u64>) -> Self {
        Self {
            state,
            packets: 0,
            frames: 0,
            send_us: 0,
            receive_us: 0,
            age_us,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::SentPacket;

    fn packet(seq: u32, size: u32, at: u64, arrive: u64) -> PacketResult {
        PacketResult {
            sent: SentPacket {
                seq,
                send_time: Time(at),
                size,
                kind: PacketKind::Media,
                frame: Some(seq),
            },
            recv_time: Some(Time(arrive)),
        }
    }

    fn stream() -> [PacketResult; 3] {
        [
            packet(1, 1200, 1000, 60000),
            packet(2, 1000, 11000, 66000),
            packet(3, 200, 21000, 71000),
        ]
    }

    #[test]
    fn small_frames_share_a_window_but_ack_compression_cannot_exceed_offered_load() {
        let mut window = Window::default();
        let [a, b, c] = stream();
        window.reported(Time(80_000), &[c, a, b, a]);
        let got = window.snapshot(Time(100_000), 30_000, 100_000);
        // 发送跨度内的首两包共 2200 B，接收首包之后的两包共 1200 B。
        // 发送 880000 bps；接收 1200 × 8 / (11 ms + 250 µs) = 853333 bps。
        assert_eq!((got.packets, got.frames), (3, 3));
        assert_eq!(got.state, State::Measured { bps: 853333 });
        assert_eq!(got.age_us, Some(79_000));
        let mut close = Window::default();
        close.reported(Time(80_000), &[a, b, packet(3, 200, 21000, 67000)]);
        assert_eq!(
            close.snapshot(Time(80000), 30000, 100000).state,
            State::Measured { bps: 880000 }
        );
    }

    #[test]
    fn late_ack_and_overhead_do_not_refresh_original_bytes_or_cross_a_route_change() {
        let mut window = Window::default();
        let frames = stream();
        window.reported(Time(121_000), &frames);
        let mut probe = packet(4, 1200, 125000, 190000);
        probe.sent.kind = PacketKind::Probe(1);
        let mut retry = probe;
        retry.sent.kind = PacketKind::Retransmit;
        let mut parity = probe;
        parity.sent.kind = PacketKind::Media;
        parity.sent.frame = None;
        let mut lost = packet(5, 1200, 123000, 195000);
        lost.recv_time = None;
        window.reported(Time(200_000), &[retry, probe, parity, lost]);
        assert_eq!(
            window.snapshot(Time(200000), 30000, 100000).state,
            State::Stale
        );
        window.change_path(Time(200000));
        window.reported(Time(201000), &frames);
        assert_eq!(
            window.snapshot(Time(202000), 30000, 1000000).state,
            State::Empty
        );
    }

    #[test]
    fn reject_batch_and_do_not_bridge_an_idle_gap() {
        let mut window = Window::default();
        let [a, mut b, mut c] = stream();
        c.recv_time = a.recv_time;
        b.recv_time = a.recv_time;
        window.reported(Time(80000), &[a, b, c]);
        assert_eq!(
            window.snapshot(Time(80000), 30000, 100000).state,
            State::Batched
        );
        window.reported(Time(100000), &[packet(4, 1200, 99000, 180000)]);
        let got = window.snapshot(Time(100000), 30000, 100000);
        assert_eq!(got.packets, 1);
        assert_eq!(got.state, State::Sparse);
    }
}
