//! 到达报告和发送历史：接收端只记每个包什么时候到，发送端对账出“每个包的发送时间、到达时间、大小”。
//!
//! 照 WebRTC 的 transport-wide congestion control（TWCC）：
//! - 接收端（`TransportSequenceNumberFeedbackGenenerator`）只记“序号 → 到达时间”，不做估计；
//! - 发送端（`TransportFeedbackAdapter`）保存“序号 → 发送时间、大小”，收到报告后逐包对上，
//!   交给网络控制器（[`super::NetworkController`]）。所有网络决定都在发送端做。
//!
//! 序号是数据报头里视频通道的序号：链路层每发一个视频通道的数据报加一（画面分片、校验分片、重传、探测都算），
//! 等于 WebRTC 的 transport-wide 序号。发送时间在包交给 QUIC 的那一刻记（QUIC 层不限速，
//! 交过去就发出，见 `peerdesk_net::safety`）。
//!
//! 报告格式（小端无关，按 [`crate::wire`] 的大端）：
//! 起始序号 u32、起始到达时间 u64（接收端时钟，微秒）、包数 u16、收到与否的位图、
//! 每个收到的包和上一个收到的包的到达时间差（250 µs 为单位，zigzag 变长整数；第一个相对起始到达时间）。
//! 时间差用 250 µs 为单位和 TWCC 一样：延迟估计按 5 ms 分组，足够细。

use std::collections::VecDeque;

use crate::time::Time;
use crate::wire::{Reader, Writer};
use crate::Error;

/// 到达时间差的单位（微秒）。
pub const DELTA_UNIT_US: u64 = 250;
/// 一份报告最多报多少个包（再多分到下一份）。
pub const MAX_REPORT_PACKETS: usize = 1024;
/// 发送历史保留多久（微秒）：报告丢了也能在下一份里对上。
const HISTORY_US: u64 = 10_000_000;

/// 一个包的种类（发送端记，报告里不带）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    /// 画面分片或校验分片。
    Media,
    /// 重传的分片。
    Retransmit,
    /// 探测包（填充，接收端丢弃内容）：属于第几个探测组。
    Probe(u32),
}

/// 发出的一个包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentPacket {
    /// 序号。
    pub seq: u32,
    /// 交给 QUIC 的时刻（发送端时钟）。
    pub send_time: Time,
    /// 数据报字节数。
    pub size: u32,
    /// 种类。
    pub kind: PacketKind,
    /// 画面数据分片属于哪一帧（校验分片、重传、探测没有）：按帧测量用（见 [`crate::framecc`]）。
    pub frame: Option<u32>,
}

/// 对账后的一个包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketResult {
    /// 发出的包。
    pub sent: SentPacket,
    /// 到达时刻（接收端时钟，和发送端时钟没有对齐，只能看差值）；`None` 表示报告说没收到。
    pub recv_time: Option<Time>,
}

/// 一份到达报告（解码后）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArrivalReport {
    /// 起始序号。
    pub base_seq: u32,
    /// 从起始序号起每个包的到达时刻（接收端时钟，精度 [`DELTA_UNIT_US`]）；`None` 表示没收到。
    pub arrivals: Vec<Option<Time>>,
}

impl ArrivalReport {
    /// 编码。
    pub fn encode(&self, w: &mut Writer) {
        let first = self
            .arrivals
            .iter()
            .flatten()
            .next()
            .copied()
            .unwrap_or(Time::ZERO);
        w.u32(self.base_seq)
            .u64(first.micros())
            .u16(u16::try_from(self.arrivals.len()).unwrap_or(u16::MAX));
        let mut bits = vec![0u8; self.arrivals.len().div_ceil(8)];
        for (i, a) in self.arrivals.iter().enumerate() {
            if a.is_some() {
                if let Some(b) = bits.get_mut(i / 8) {
                    *b |= 1 << (i % 8);
                }
            }
        }
        w.bytes(&bits);
        let mut prev = first.micros() / DELTA_UNIT_US;
        for at in self.arrivals.iter().flatten() {
            let units = at.micros() / DELTA_UNIT_US;
            let delta =
                i64::try_from(units).unwrap_or(i64::MAX) - i64::try_from(prev).unwrap_or(i64::MAX);
            put_varint(w, zigzag(delta));
            prev = units;
        }
    }

    /// 解码。
    pub fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        let base_seq = r.u32()?;
        let first = r.u64()?;
        let count = usize::from(r.u16()?);
        if count > MAX_REPORT_PACKETS {
            return Err(Error::TooManyItems {
                len: count,
                max: MAX_REPORT_PACKETS,
            });
        }
        let bits = r.take(count.div_ceil(8))?.to_vec();
        let mut prev = i64::try_from(first / DELTA_UNIT_US).unwrap_or(i64::MAX);
        let mut arrivals = Vec::with_capacity(count);
        for i in 0..count {
            let received = bits.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 == 1);
            if received {
                prev = prev.saturating_add(unzigzag(get_varint(r)?));
                let us = u64::try_from(prev.max(0))
                    .unwrap_or(0)
                    .saturating_mul(DELTA_UNIT_US);
                arrivals.push(Some(Time(us)));
            } else {
                arrivals.push(None);
            }
        }
        Ok(Self { base_seq, arrivals })
    }
}

fn zigzag(v: i64) -> u64 {
    u64::from_ne_bytes(((v << 1) ^ (v >> 63)).to_ne_bytes())
}

fn unzigzag(v: u64) -> i64 {
    i64::from_ne_bytes((v >> 1).to_ne_bytes()) ^ -i64::from_ne_bytes((v & 1).to_ne_bytes())
}

fn put_varint(w: &mut Writer, mut v: u64) {
    loop {
        let byte = u8::try_from(v & 0x7f).unwrap_or(0);
        v >>= 7;
        if v == 0 {
            w.u8(byte);
            return;
        }
        w.u8(byte | 0x80);
    }
}

fn get_varint(r: &mut Reader<'_>) -> Result<u64, Error> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = r.u8()?;
        v |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(Error::Inconsistent("变长整数太长"))
}

/// 接收端：记每个视频通道数据报的到达时间，攒成报告。
#[derive(Debug, Clone, Default)]
pub struct ArrivalRecorder {
    /// 已发布报告之后的下一起始序号；首报告前为 `None`，起点由尚未报告的包派生。
    next_base: Option<u32>,
    /// 尚未报告的包：(原始序号，到达时刻)。
    pending: Vec<(u32, Time)>,
    // 每个序号取低位标记。只有未置位才能跳过查重，冲突时仍查完整序号。
    seen: [u64; MAX_REPORT_PACKETS.div_ceil(64)],
}

impl ArrivalRecorder {
    /// 创建。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_base: None,
            pending: Vec::new(),
            seen: [0; MAX_REPORT_PACKETS.div_ceil(64)],
        }
    }

    /// 收到序号 `seq` 的包。
    pub fn on_packet(&mut self, now: Time, seq: u32) {
        // 只有已发布的报告才固定下界。首报告前乱序到达的更早包仍应参与对账。
        if let Some(base) = self.next_base {
            let offset = seq.wrapping_sub(base);
            if offset >= u32::MAX / 2 {
                return;
            }
        }
        let bit = 1_u64 << (seq & 63);
        let index = usize::try_from(seq >> 6).unwrap_or(0) % self.seen.len();
        let fresh = self.seen.get_mut(index).is_some_and(|word| {
            let fresh = *word & bit == 0;
            *word |= bit;
            fresh
        });
        if fresh || self.pending.iter().all(|(s, _)| *s != seq) {
            self.pending.push((seq, now));
        }
    }

    /// 有没有没报告的包。
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// 取一份报告：从上次报告到最新收到的包；中间没收到的报“没收到”。没有新包时为 `None`。
    pub fn report(&mut self) -> Option<ArrivalReport> {
        let base = self.next_base.or_else(|| {
            self.pending.iter().map(|(seq, _)| *seq).reduce(|a, b| {
                if a.wrapping_sub(b) < (1u32 << 31) {
                    b
                } else {
                    a
                }
            })
        })?;
        let highest = self
            .pending
            .iter()
            .map(|(s, _)| s.wrapping_sub(base))
            .max()?;
        let count = usize::try_from(highest)
            .unwrap_or(usize::MAX)
            .saturating_add(1)
            .min(MAX_REPORT_PACKETS);
        let mut arrivals = vec![None; count];
        // 复用每轮到达记录的缓冲区，只保留超出这份报告的序号。
        self.pending.retain(|&(seq, at)| {
            let offset = usize::try_from(seq.wrapping_sub(base)).unwrap_or(usize::MAX);
            if let Some(slot) = arrivals.get_mut(offset) {
                *slot = Some(at);
                false
            } else {
                true
            }
        });
        if self.pending.is_empty() {
            // 分批结算时留住全部标记，宁可多查一次，也不能漏查下轮的重复包。
            self.seen.fill(0);
            if self.pending.capacity() > MAX_REPORT_PACKETS {
                self.pending = Vec::new();
            }
        }
        self.next_base = Some(base.wrapping_add(u32::try_from(count).unwrap_or(u32::MAX)));
        Some(ArrivalReport {
            base_seq: base,
            arrivals,
        })
    }
}

/// 发送端：发出的包（等报告对账）。
#[derive(Debug, Clone, Default)]
pub struct SendHistory {
    packets: VecDeque<(SentPacket, Option<(u32, u16)>)>,
    latest_original_gap: Option<(Time, u32)>,
}

impl SendHistory {
    /// 创建。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            packets: VecDeque::new(),
            latest_original_gap: None,
        }
    }

    /// 记一个发出的包（序号递增）。太老的丢掉。
    pub fn on_sent(&mut self, packet: SentPacket) {
        self.on_sent_for(packet, None);
    }

    /// 可选的原片身份与包一起过期。包种类和估计器看到的原片帧号保持不变。
    pub(crate) fn on_sent_for(&mut self, packet: SentPacket, fragment: Option<(u32, u16)>) {
        while self
            .packets
            .front()
            .is_some_and(|(p, _)| packet.send_time.since(p.send_time) > HISTORY_US)
        {
            self.packets.pop_front();
        }
        self.packets.push_back((packet, fragment));
    }

    /// 帧确认只证明画面已解出。交网后还没对账的副本仍会影响下一批的服务时间。
    pub(crate) fn unreported_retries(&self, start: Time) -> impl Iterator<Item = u32> + '_ {
        self.packets
            .iter()
            .rev()
            .take_while(move |(packet, _)| packet.send_time >= start)
            .filter(|(packet, _)| packet.kind == PacketKind::Retransmit)
            .filter_map(|(_, fragment)| fragment.map(|(frame, _)| frame))
    }

    /// 按交网次序取最新原片缺口。未覆盖、重复报告和无原片身份的包都不能更新它。
    #[must_use]
    pub const fn latest_original_gap(&self) -> Option<(Time, u32)> {
        self.latest_original_gap
    }

    /// 对账一份报告：报告里每个能在历史里找到的包，按序号顺序交出。报告过的包从历史里去掉。
    pub fn resolve(&mut self, report: &ArrivalReport) -> Vec<PacketResult> {
        self.resolve_with(report, |_, _| {})
    }

    pub(crate) fn resolve_with(
        &mut self,
        report: &ArrivalReport,
        mut record: impl FnMut(Option<(u32, u16)>, &PacketResult),
    ) -> Vec<PacketResult> {
        let len = report.arrivals.len();
        let mut out = Vec::with_capacity(len);
        let mut push = |(sent, fragment): (SentPacket, _), recv_time| {
            if let (None, Some(frame)) = (recv_time, sent.frame) {
                self.latest_original_gap =
                    self.latest_original_gap.max(Some((sent.send_time, frame)));
            }
            let result = PacketResult { sent, recv_time };
            record(fragment, &result);
            out.push(result);
        };
        // 回报丢失后，较早的包会留在队首。至少四个包才检查连续区间，
        // 避免每个包反复查找和搬移同一段旧记录。
        let mut base = report.base_seq;
        if (4..=MAX_REPORT_PACKETS).contains(&len)
            && self.packets.front().is_some_and(|(p, _)| p.seq != base)
        {
            // 用相对序号找报告内的首个匹配项，跨 u32 回绕也保留先后关系。
            let count = u32::try_from(len).unwrap_or(u32::MAX);
            let Some(start) = self
                .packets
                .iter()
                .position(|(p, _)| p.seq.wrapping_sub(base) < count)
            else {
                return out;
            };
            if len <= self.packets.len() - start
                && self
                    .packets
                    .range(start..start + len)
                    .zip(0u32..)
                    .all(|((p, _), i)| p.seq == base.wrapping_add(i))
            {
                for (entry, &at) in self.packets.drain(start..start + len).zip(&report.arrivals) {
                    push(entry, at);
                }
                return out;
            }
        }
        // 顺序报告直接从队首取。重叠、跳号或部分过期时，按原顺序逐包查找。
        for &at in &report.arrivals {
            let entry = if self.packets.front().is_some_and(|(p, _)| p.seq == base) {
                self.packets.pop_front()
            } else {
                self.packets
                    .iter()
                    .position(|(p, _)| p.seq == base)
                    .and_then(|pos| self.packets.remove(pos))
            };
            if let Some(entry) = entry {
                push(entry, at);
            }
            base = base.wrapping_add(1);
        }
        out
    }

    /// 已发出、还没有报告的字节数（在途量）。
    #[must_use]
    pub fn in_flight(&self) -> u64 {
        self.packets.iter().map(|(p, _)| u64::from(p.size)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(seq: u32, us: u64) -> SentPacket {
        SentPacket {
            seq,
            send_time: Time(us),
            size: 1200,
            kind: PacketKind::Media,
            frame: None,
        }
    }

    #[test]
    fn a_later_report_can_drain_across_wrap_before_the_older_report_arrives() {
        let mut h = SendHistory::new();
        let first = u32::MAX - 4;
        for n in 0..11u32 {
            let mut packet = sent(first.wrapping_add(n), u64::from(n));
            packet.frame = Some(n + 1);
            h.on_sent_for(packet, Some((n + 1, 0)));
        }
        let middle = ArrivalReport {
            base_seq: u32::MAX - 2,
            arrivals: vec![
                Some(Time(10)),
                None,
                Some(Time(11)),
                None,
                Some(Time(12)),
                Some(Time(13)),
            ],
        };
        let mut seen = Vec::new();
        let rows = h.resolve_with(&middle, |id, r| seen.push((id, r.sent.seq, r.recv_time)));
        assert_eq!(rows.len(), 6);
        for (n, (fragment, seq, at)) in (2..8u32).zip(seen) {
            assert_eq!(fragment, Some((n + 1, 0)));
            assert_eq!(seq, first.wrapping_add(n));
            assert_eq!(at, middle.arrivals[(n - 2) as usize]);
        }
        assert_eq!(h.latest_original_gap(), Some((Time(5), 6)));
        assert!(h.resolve(&middle).is_empty());
        assert_eq!(h.in_flight(), 5 * 1200);
        let rest = h.resolve(&ArrivalReport {
            base_seq: first,
            arrivals: vec![Some(Time(14)); 11],
        });
        assert_eq!(
            rest.iter()
                .map(|v| v.sent.frame.unwrap())
                .collect::<Vec<_>>(),
            [1, 2, 9, 10, 11]
        );
        assert_eq!(h.in_flight(), 0);
    }

    #[test]
    fn batched_resolution_matches_individual_reports_with_holes_and_overlaps() {
        let mut batched = SendHistory::new();
        let mut state = 1234567u32;
        let mut draw = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            state >> 12
        };
        let mut seq = u32::MAX - 92;
        for round in 0..160u64 {
            for i in 0..(draw() % 15 + 1) {
                seq = seq.wrapping_add(if draw() % 7 == 0 { 2 } else { 1 });
                let t = round * 100_000 + u64::from(i);
                let frame = u32::try_from(round + 1).unwrap();
                let mut packet = sent(seq, t);
                packet.frame = Some(frame);
                batched.on_sent_for(packet, Some((frame, u16::try_from(i).unwrap())));
            }
            let report = ArrivalReport {
                base_seq: seq.wrapping_sub(draw() % 48),
                arrivals: (0..draw() % 35)
                    .map(|_| (draw() % 4 != 0).then_some(Time(u64::from(draw()))))
                    .collect(),
            };
            let mut reference = batched.clone();
            let mut expected = Vec::new();
            for (&at, offset) in report.arrivals.iter().zip(0u32..) {
                expected.extend(reference.resolve(&ArrivalReport {
                    base_seq: report.base_seq.wrapping_add(offset),
                    arrivals: vec![at],
                }));
            }
            assert_eq!(batched.resolve(&report), expected);
            assert_eq!(batched.packets, reference.packets);
            assert_eq!(
                batched.latest_original_gap(),
                reference.latest_original_gap()
            );
        }
    }

    #[test]
    fn unreported_copies_belong_to_their_publication_even_at_the_same_tick() {
        let mut history = SendHistory::new();
        let copy = SentPacket {
            kind: PacketKind::Retransmit,
            ..sent(3, 20)
        };
        history.on_sent_for(copy, Some((7, 0)));
        history.on_sent_for(sent(4, 21), Some((7, 1)));
        assert_eq!(history.unreported_retries(Time(21)).next(), None);
        assert_eq!(
            history.unreported_retries(Time(20)).collect::<Vec<_>>(),
            [7]
        );
        history.resolve(&ArrivalReport {
            base_seq: 3,
            arrivals: vec![None],
        });
        assert_eq!(history.unreported_retries(Time(20)).next(), None);
    }

    #[test]
    fn reports_round_trip() {
        let report = ArrivalReport {
            base_seq: 7,
            arrivals: vec![
                Some(Time(1_000_000)),
                None,
                Some(Time(1_003_000)),
                Some(Time(1_002_000)), // 乱序：时间差为负
                None,
                Some(Time(1_900_000)), // 大跳
            ],
        };
        let mut w = Writer::new();
        report.encode(&mut w);
        let bytes = w.into_vec();
        let back = ArrivalReport::decode(&mut Reader::new(&bytes)).unwrap();
        assert_eq!(back, report);
        // 全没收到
        let empty = ArrivalReport {
            base_seq: 1,
            arrivals: vec![None, None],
        };
        let mut w = Writer::new();
        empty.encode(&mut w);
        let bytes = w.into_vec();
        assert_eq!(
            ArrivalReport::decode(&mut Reader::new(&bytes)).unwrap(),
            empty
        );
        // 太长、截断
        let mut w = Writer::new();
        w.u32(0)
            .u64(0)
            .u16(u16::try_from(MAX_REPORT_PACKETS + 1).unwrap());
        let bytes = w.into_vec();
        assert!(ArrivalReport::decode(&mut Reader::new(&bytes)).is_err());
        let mut w = Writer::new();
        w.u32(0).u64(0).u16(1).u8(1).u8(0x80);
        let bytes = w.into_vec();
        assert!(ArrivalReport::decode(&mut Reader::new(&bytes)).is_err());
        let mut w = Writer::new();
        w.u32(0).u64(0).u16(1).u8(1);
        for _ in 0..10 {
            w.u8(0xff);
        }
        let bytes = w.into_vec();
        assert!(
            ArrivalReport::decode(&mut Reader::new(&bytes)).is_err(),
            "变长整数太长"
        );
        for v in [0i64, 1, -1, 63, -64, i64::MAX / 4, i64::MIN / 4] {
            assert_eq!(unzigzag(zigzag(v)), v);
        }
    }

    #[test]
    fn bootstrap_reordering_before_the_first_report_resolves_every_sent_packet() {
        let mut r = ArrivalRecorder::new();
        for (at, seq) in [
            (203_843, 1),
            (204_252, 0),
            (206_554, 3),
            (206_892, 4),
            (206_894, 2),
        ] {
            r.on_packet(Time(at), seq);
        }
        let report = r.report().unwrap();
        assert_eq!(
            report.base_seq, 0,
            "首到 seq1 不是已发布下界；晚409us的seq0仍在首报告内"
        );
        assert_eq!(
            report.arrivals,
            vec![
                Some(Time(204_252)),
                Some(Time(203_843)),
                Some(Time(206_894)),
                Some(Time(206_554)),
                Some(Time(206_892))
            ]
        );
        let mut h = SendHistory::new();
        for seq in 0..5 {
            h.on_sent(SentPacket {
                seq,
                send_time: Time(112_650),
                size: 1200,
                kind: PacketKind::Media,
                frame: Some(1),
            });
        }
        let resolved = h.resolve(&report);
        assert_eq!(
            resolved.len(),
            5,
            "接收端完整收到的首Key不能永久留下未报告的发送包"
        );
        assert!(resolved.iter().all(|p| p.recv_time.is_some()));
        assert_eq!(h.in_flight(), 0);
    }

    #[test]
    fn bootstrap_reordering_works_across_sequence_wraparound() {
        let mut r = ArrivalRecorder::new();
        r.on_packet(Time(1000), 0);
        r.on_packet(Time(1200), u32::MAX);
        r.on_packet(Time(1400), 1);
        let report = r.report().unwrap();
        assert_eq!(report.base_seq, u32::MAX);
        assert_eq!(
            report.arrivals,
            vec![Some(Time(1200)), Some(Time(1000)), Some(Time(1400))]
        );
        assert!(!r.has_pending() && r.report().is_none());
    }

    #[test]
    fn a_published_report_never_moves_back_for_late_packets() {
        let mut r = ArrivalRecorder::new();
        r.on_packet(Time(1000), 41);
        let first = r.report().unwrap();
        assert_eq!((first.base_seq, first.arrivals.len()), (41, 1));
        r.on_packet(Time(1200), 40);
        r.on_packet(Time(1300), 41);
        assert!(
            !r.has_pending() && r.report().is_none(),
            "已发布后不能重复报旧包或补写此前未覆盖的旧序号"
        );
        r.on_packet(Time(1400), 42);
        let next = r.report().unwrap();
        assert_eq!((next.base_seq, next.arrivals), (42, vec![Some(Time(1400))]));
    }

    #[test]
    fn bootstrap_report_keeps_the_existing_finite_window_and_remaining_packets() {
        let n = u32::try_from(MAX_REPORT_PACKETS).unwrap();
        let mut r = ArrivalRecorder::new();
        for seq in 1..n + 5 {
            r.on_packet(Time(u64::from(seq)), seq);
        }
        r.on_packet(Time(9000), 0);
        let first = r.report().unwrap();
        assert_eq!(first.base_seq, 0);
        assert_eq!(first.arrivals.len(), MAX_REPORT_PACKETS);
        assert!(first.arrivals.iter().all(Option::is_some));
        let rest = r.report().unwrap();
        assert_eq!((rest.base_seq, rest.arrivals.len()), (n, 5));
        assert!(rest.arrivals.iter().all(Option::is_some));
        assert!(!r.has_pending() && r.report().is_none());
    }

    #[test]
    fn bootstrap_uses_received_sequence_numbers_instead_of_inventing_a_zero_prefix() {
        let mut r = ArrivalRecorder::new();
        r.on_packet(Time(1000), 600);
        r.on_packet(Time(1100), 599);
        let report = r.report().unwrap();
        assert_eq!((report.base_seq, report.arrivals.len()), (599, 2));
        assert!(report.arrivals.iter().all(Option::is_some));
    }

    /// 合法 serial 跨度 half-1：报告分段有界，不要求扫描整个稀疏序号空间。
    fn assert_bootstrap_near_half_range(first: u32, second: u32) {
        let mut r = ArrivalRecorder::new();
        r.on_packet(Time(1000), first);
        r.on_packet(Time(1200), second);
        let report = r.report().unwrap();
        assert_eq!(report.base_seq, 0, "合法跨度2^31-1的起点不能取决于到达顺序");
        assert_eq!(
            report.arrivals.len(),
            MAX_REPORT_PACKETS,
            "稀疏大跨度仍只分配一个有限报告窗口"
        );
        assert_eq!(
            report.arrivals[0],
            Some(Time(if first == 0 { 1000 } else { 1200 }))
        );
        assert!(r.has_pending(), "远端序号留给后续有限窗口，不能丢掉");
    }

    #[test]
    fn bootstrap_half_minus_one_span_rebases_when_high_sequence_arrives_first() {
        assert_bootstrap_near_half_range((1u32 << 31) - 1, 0);
    }

    #[test]
    fn bootstrap_half_minus_one_span_keeps_low_base_when_low_sequence_arrives_first() {
        assert_bootstrap_near_half_range(0, (1u32 << 31) - 1);
    }

    #[test]
    fn recorder_keeps_first_arrival_across_collisions_wrap_and_report_boundaries() {
        let mut rec = ArrivalRecorder::new();
        let base = u32::MAX - 20;
        let next = base.wrapping_add(u32::try_from(MAX_REPORT_PACKETS).unwrap());
        rec.on_packet(Time(1), next);
        rec.on_packet(Time(2), base);
        rec.on_packet(Time(3), next);
        rec.on_packet(Time(4), base);
        let first = rec.report().unwrap();
        assert_eq!(first.base_seq, base);
        assert_eq!(first.arrivals.len(), MAX_REPORT_PACKETS);
        assert_eq!(first.arrivals.first(), Some(&Some(Time(2))));
        assert_eq!(first.arrivals.iter().flatten().count(), 1);
        assert!(rec.has_pending());
        rec.on_packet(Time(5), next);
        rec.on_packet(Time(6), base);
        rec.on_packet(Time(7), next + 1);
        let second = rec.report().unwrap();
        assert_eq!(second.base_seq, next);
        assert_eq!(second.arrivals, [Some(Time(1)), Some(Time(7))]);
        assert!(!rec.has_pending());
        assert_eq!(rec.report(), None);
        rec.on_packet(Time(8), next + 2);
        rec.on_packet(Time(9), next + 2);
        assert_eq!(rec.report().unwrap().arrivals, [Some(Time(8))]);
    }

    #[test]
    fn recorder_reports_gaps_and_skips_late_packets() {
        let mut r = ArrivalRecorder::new();
        assert!(r.report().is_none(), "还没收到过");
        r.on_packet(Time(1000), 10);
        r.on_packet(Time(2000), 12);
        r.on_packet(Time(2000), 12); // 重复的只记一次
        assert!(r.has_pending());
        let rep = r.report().unwrap();
        assert_eq!(rep.base_seq, 10);
        assert_eq!(rep.arrivals, vec![Some(Time(1000)), None, Some(Time(2000))]);
        assert!(r.report().is_none(), "没有新包");
        // 11 迟到：已经报过“没收到”，不再报
        r.on_packet(Time(3000), 11);
        r.on_packet(Time(3000), 13);
        let rep = r.report().unwrap();
        assert_eq!(rep.base_seq, 13);
        assert_eq!(rep.arrivals, vec![Some(Time(3000))]);
        // 太多的分到下一份
        let mut big = ArrivalRecorder::new();
        let n = u32::try_from(MAX_REPORT_PACKETS).unwrap();
        for s in 0..n + 5 {
            big.on_packet(Time(u64::from(s)), s);
        }
        assert_eq!(big.report().unwrap().arrivals.len(), MAX_REPORT_PACKETS);
        let rest = big.report().unwrap();
        assert_eq!((rest.base_seq, rest.arrivals.len()), (n, 5));
        // 序号回绕
        let mut wrap = ArrivalRecorder::new();
        wrap.on_packet(Time(1), u32::MAX);
        wrap.on_packet(Time(2), 0);
        assert_eq!(wrap.report().unwrap().arrivals.len(), 2);
    }

    #[test]
    fn history_resolves_reports_and_tracks_in_flight() {
        let mut h = SendHistory::new();
        for seq in 0..4 {
            h.on_sent(sent(seq, u64::from(seq) * 1000));
        }
        assert_eq!(h.in_flight(), 4800);
        let res = h.resolve(&ArrivalReport {
            base_seq: 1,
            arrivals: vec![Some(Time(50_000)), None, Some(Time(52_000)), Some(Time(9))],
        });
        assert_eq!(res.len(), 3, "序号 4 不在历史里");
        assert_eq!(res[0].sent.seq, 1);
        assert_eq!(res[1].recv_time, None);
        assert_eq!(h.in_flight(), 1200, "报告过的不再算在途");
        // 太老的丢掉
        h.on_sent(sent(9, HISTORY_US + 10_000));
        assert_eq!(h.in_flight(), 1200, "序号 0 太老，换成 9");
        assert!(h
            .resolve(&ArrivalReport {
                base_seq: 0,
                arrivals: vec![Some(Time(0))]
            })
            .is_empty());
    }

    #[test]
    fn missing_original_tracks_departure_order_not_report_order() {
        let mut history = SendHistory::new();
        for (seq, frame) in [(1, Some(10)), (2, Some(11)), (3, None), (4, Some(12))] {
            history.on_sent(SentPacket {
                frame,
                ..sent(seq, u64::from(seq) * 10)
            });
        }
        assert_eq!(history.latest_original_gap(), None);
        for (base_seq, arrival) in [
            (2, None),
            (1, None),
            (3, None),
            (4, Some(Time(60))),
            (4, None),
        ] {
            let report = ArrivalReport {
                base_seq,
                arrivals: vec![arrival],
            };
            history.resolve(&report);
            assert_eq!(history.latest_original_gap(), Some((Time(20), 11)));
        }
    }
}
