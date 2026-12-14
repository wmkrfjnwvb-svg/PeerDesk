//! 只观察已确认的原始视频分片。帧间可交付速率用于对照，不回写 frame-v1。
use super::report::{PacketKind, PacketResult, DELTA_UNIT_US, MAX_REPORT_PACKETS};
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

/// 最短连续收缩区间。只提供判龄起点和接收端持续时间，不报告链路容量。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Drain {
    pub start: Time,
    pub receive_us: u64,
    low: Option<Stamp>,
}

impl Drain {
    pub(crate) fn compressed(start: Time) -> Self {
        Self {
            start,
            receive_us: 0,
            low: None,
        }
    }

    /// 各窗内间距相同，也可能在两窗之间已经重新积压。
    pub(crate) fn sustained(self, originals: &Window, start: Time, span_us: u64) -> bool {
        let Some(low) = self.low else { return true };
        let Some((_, worst)) = originals.steady_tail(start, span_us) else {
            return false;
        };
        low.before(worst)
            && worst.received.since(low.received)
                <= worst.sent.since(low.sent).saturating_add(MIN_SPAN_US)
    }
}

/// 只比较两端各自的时间差。接收时钟的起点可以和发送端完全不同。
#[derive(Clone, Copy, Debug)]
struct Stamp {
    sent: Time,
    received: Time,
}

impl Stamp {
    fn before(self, next: Self) -> bool {
        self.sent < next.sent && self.received < next.received
    }

    fn steadies_by(self, end: Self, span_us: u64) -> bool {
        let send = end.sent.since(self.sent);
        send >= span_us && send.abs_diff(end.received.since(self.received)) <= MIN_SPAN_US
    }

    fn leads_by(self, next: Self, margin_us: u64) -> bool {
        self.before(next)
            && next.sent.since(self.sent)
                > next.received.since(self.received).saturating_add(margin_us)
    }
}

impl Window {
    /// 与切路同刻的发送无法证明属于新路径，也不拿来估计。
    pub fn change_path(&mut self, now: Time) {
        if self.path_since.is_none_or(|t| t < now) {
            self.history.clear();
            self.path_since = Some(now);
        }
    }

    /// 整份开头反馈丢失后，只有新鲜、连续、逐片交网的独立窗口可走原探测。
    /// 这类窗口没有同刻发出的首批，不能获得额外的分段放行。
    pub(crate) fn has_start_or_paced_sample(&self, sample: Evidence, first_seq: u32) -> bool {
        if self.history.len() != sample.packets {
            return false;
        }
        let mut packets = self.history.iter();
        let Some((&(mut sent, mut seq), first)) = packets.next() else {
            return false;
        };
        if seq == first_seq {
            return true;
        }
        let mut arrived = first.received;
        packets.all(|(&(next, id), packet)| {
            let paced = next > sent && seq.checked_add(1) == Some(id) && packet.received > arrived;
            (sent, seq, arrived) = (next, id, packet.received);
            paced
        })
    }

    /// 一个未裁切、原片序号连续的窗口，其最早交网时刻。缺报告不能当成排队消退。
    pub(crate) fn continuous_start(&self, sample: Evidence) -> Option<Time> {
        if self.history.len() != sample.packets || sample.frames != 1 {
            return None;
        }
        let (&(start, first), _) = self.history.first_key_value()?;
        let (&(_, last), _) = self.history.last_key_value()?;
        self.history
            .keys()
            .map(|&(_, seq)| seq)
            .eq(first..=last)
            .then_some(start)
    }

    /// 从最新原片逆推，取能证明收缩的最短连续区间。遇到缺口立即停止。
    pub(crate) fn contraction(
        &self,
        from: Time,
        current_start: Time,
        required_us: u64,
    ) -> Option<Drain> {
        let (&(last, mut expected), tail) = self.history.last_key_value()?;
        let mut later = None;
        for (&(sent, seq), packet) in self.history.range((from, 0)..).rev() {
            if seq != expected || packet.frame != tail.frame {
                return None;
            }
            // 不能靠合批或乱序制造收缩。每一对原片都须在两端严格前进。
            if later.is_some_and(|(s, r)| sent >= s || packet.received >= r) {
                return None;
            }
            later = Some((sent, packet.received));
            let receive_us = tail.received.since(packet.received);
            if sent < current_start
                && receive_us >= MIN_SPAN_US
                && last.since(sent) > receive_us.saturating_add(required_us)
            {
                return Some(Drain {
                    start: sent,
                    receive_us,
                    low: None,
                });
            }
            expected = seq.checked_sub(1)?;
        }
        None
    }

    /// 在两个稳定窗口之间可能有乱序的突发。突发区间只核对连续性，不计交付速率。
    /// 新窗最慢的原片也要比旧窗最快的原片降得足够多，才允许请求一次独立复查。
    pub(crate) fn lower_transit(
        &self,
        from: Time,
        start: Time,
        margin_us: u64,
        span_us: u64,
    ) -> Option<Drain> {
        if from >= start {
            return None;
        }
        let (first, worst) = self.steady_tail(start, span_us)?;
        let (&(_, mut seq), head) = self.history.range((start, 0)..).next()?;
        let mut later = first;
        let mut end: Option<Stamp> = None;
        let mut count = 0;
        for (&(sent, id), packet) in self.history.range((from, 0)..(start, 0)).rev() {
            let stamp = Stamp {
                sent,
                received: packet.received,
            };
            if id.checked_add(1)? != seq || packet.frame != head.frame || !stamp.before(first) {
                return None;
            }
            seq = id;
            // 乱序或突发边缘打断旧窗口。在它之前重新寻找稳定段。
            let slower = stamp.leads_by(worst, margin_us);
            if !slower || !stamp.before(later) || !stamp.steadies_by(later, 0) {
                end = None;
                count = 0;
            }
            later = stamp;
            if !slower {
                continue;
            }
            count += 1;
            if stamp.steadies_by(*end.get_or_insert(stamp), span_us)
                && count >= MIN_ARRIVED_TO_RAISE
            {
                return Some(Drain {
                    start: sent,
                    receive_us: 0,
                    low: Some(worst),
                });
            }
        }
        None
    }

    fn steady_tail(&self, start: Time, span_us: u64) -> Option<(Stamp, Stamp)> {
        let mut recent = self.history.range((start, 0)..);
        let (&(sent, mut seq), head) = recent.next()?;
        let first = Stamp {
            sent,
            received: head.received,
        };
        let mut worst = first;
        let mut prev = first;
        for (&(sent, id), packet) in recent {
            let stamp = Stamp {
                sent,
                received: packet.received,
            };
            if !prev.before(stamp) || seq.checked_add(1)? != id || packet.frame != head.frame {
                return None;
            }
            // 收到的时间差比交网时的时间差长，意味着这片比上一候选更慢。
            if stamp.received.since(worst.received) > sent.since(worst.sent) {
                worst = stamp;
            }
            prev = stamp;
            seq = id;
        }
        first.steadies_by(prev, span_us).then_some((first, worst))
    }

    /// 向前再取一段同样长的发送时间。只合并同帧连续原片，不跨丢失、合批和乱序。
    pub(crate) fn adjacent_service(&self, now: Time, sample: Evidence, fresh: u64) -> Option<u64> {
        let mut packets = self.history.iter().rev();
        let (&(last, mut seq), tail) = packets.next()?;
        if sample.age_us != Some(now.since(last)) {
            return None;
        }
        let mut summary = Summary::new(last, tail);
        summary.add(last, tail);
        let mut newer = Stamp {
            sent: last,
            received: tail.received,
        };
        for (&(sent, id), packet) in packets {
            let stamp = Stamp {
                sent,
                received: packet.received,
            };
            if now.since(sent) > fresh
                || !stamp.before(newer)
                || id.checked_add(1)? != seq
                || packet.frame != tail.frame
            {
                return None;
            }
            summary.add(sent, packet);
            if last.since(sent) >= sample.send_us.saturating_mul(2) {
                return match summary.evidence(now.since(last)).state {
                    State::Measured { bps } => Some(bps),
                    State::Empty | State::Stale | State::Sparse | State::Batched => None,
                };
            }
            newer = stamp;
            seq = id;
        }
        None
    }

    /// 窗口内必须全是试发原片，尾部的任一可测区间都能收紧速度上限。
    /// 对合批、乱序、缺号或混入试发结束后的原片不作推断。
    pub(crate) fn trial_service(&self, sample: Evidence, through: Time) -> Option<u64> {
        self.continuous_start(sample)?;
        let (&(last, _), tail) = self.history.last_key_value()?;
        if last > through {
            return None;
        }
        let mut previous = None;
        let mut summary = Summary::new(last, tail);
        let mut floor: Option<u64> = None;
        for (&(sent, _), arrival) in self.history.iter().rev() {
            if previous.is_some_and(|(s, r)| sent >= s || arrival.received >= r) {
                return None;
            }
            previous = Some((sent, arrival.received));
            summary.add(sent, arrival);
            if let State::Measured { bps } =
                summary.classify(last.since(sent), tail.received.since(arrival.received))
            {
                floor = Some(floor.map_or(bps, |old| old.min(bps)));
            }
        }
        floor
    }

    /// 首批同刻交网时，把批内序列化和之后原包的接收跨度分开计。
    /// 两段都扣掉已经到达的首包，只取两者较慢的实测速率，不推算空闲容量。
    pub(crate) fn initial_service(&self, sample: Evidence) -> Option<u64> {
        if self.history.len() != sample.packets || sample.frames != 1 {
            return None;
        }
        let mut packets = self.history.iter();
        let (&(first_send, mut seq), first) = packets.next()?;
        let mut end = first.received;
        let mut head = first.received;
        let mut early = (1_u32, 0_u64);
        let mut late = (1_u32, 0_u64);
        for (&(sent, id), arrival) in packets {
            if id != seq.checked_add(1)? || arrival.received <= end {
                return None;
            }
            seq = id;
            end = arrival.received;
            let (count, bytes) = if sent == first_send {
                head = end;
                &mut early
            } else {
                &mut late
            };
            *count += 1;
            *bytes += arrival.bytes;
        }
        let rate = |span: u64, (count, bytes): (u32, u64)| {
            (span >= MIN_SPAN_US && count >= MIN_ARRIVED_TO_RAISE && bytes >= MIN_LENGTH)
                .then(|| bytes * 8_000_000 / span.saturating_add(DELTA_UNIT_US))
        };
        Some(rate(head.since(first.received), early)?.min(rate(end.since(head), late)?))
    }

    pub fn reported(&mut self, now: Time, packets: &[PacketResult]) {
        for packet in packets {
            let sent = packet.sent;
            let (PacketKind::Media, Some(frame), Some(received)) =
                (sent.kind, sent.frame, packet.recv_time)
            else {
                continue;
            };
            if sent.send_time > now || self.path_since.is_some_and(|t| sent.send_time <= t) {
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

    /// 最近确认的原始分片总字节。仍按交网时间判龄，不能用确认时刻续期。
    pub(crate) fn recent_bytes(&self, now: Time, span_us: u64) -> u64 {
        let from = Time(now.micros().saturating_sub(span_us));
        self.history.range((from, 0)..).map(|(_, a)| a.bytes).sum()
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

    #[test]
    fn adjacent_delivery_cannot_bridge_a_gap_reordering_or_stale_history() {
        let measure = |first: PacketResult, fresh| {
            let mut w = Window::default();
            let now = Time(200_000);
            let current = [
                packet(3, 1200, 30_000, 130_000),
                packet(4, 1200, 40_000, 140_000),
                packet(5, 1200, 50_000, 150_000),
            ];
            let previous = [first, packet(2, 1200, 20_000, 120_000)];
            for mut p in current.into_iter().chain(previous) {
                p.sent.frame = Some(1);
                w.reported(now, &[p]);
            }
            let sample = w.snapshot(now, 20_000, fresh);
            w.adjacent_service(now, sample, fresh)
        };
        let head = packet(1, 1200, 10_000, 110_000);
        assert!(measure(head, 190_000).is_some());
        assert!(measure(head, 189_999).is_none());
        assert!(measure(packet(0, 1200, 10_000, 110_000), 190_000).is_none());
        assert!(measure(packet(1, 1200, 10_000, 120_000), 190_000).is_none());
        assert!(measure(packet(1, 1200, 10_000, 125_000), 190_000).is_none());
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
