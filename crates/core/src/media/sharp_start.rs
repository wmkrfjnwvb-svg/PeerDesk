//! 清晰起步：首帧直接按原尺寸、固定清晰度编一次，用它自己最前面的一串包量链路，
//! 量出来送得完就接着送，送不完就撤掉、退回半分辨率起步。默认关（[`super::MediaSender::set_sharp_start`]）。
//!
//! 为什么：半分辨率起步的首图在 1440×900 静止桌面上只有 16.68 dB，要再等探测、换尺寸、逐档补清
//! 才到 38 dB（20 Mbps、单程 90 ms 实测 1185 ms）。同一条链路上清晰关键帧本身只要传 91 ms。
//!
//! 状态机，每个状态都有出口和时限，每次试探都写一条结论：
//! - 等编码（`Armed`）→ 首个关键帧发布 → 探路；
//! - 探路（`Train`）：背靠背发 [`TRAIN_PACKETS`] 个原片，然后停发等回报。按接收端的到达间隔算速率：
//!   剩下的字节赶得上时限 → 续传（确认）；赶不上 → 退回（否定）；往返加 [`TRAIN_WAIT_US`] 没有样本 → 退回（超时）；
//! - 续传（`Stream`）：按实测速率送，随回报调整。送到 → 完成；预计赶不上，或过了时限还差得多 → 退回；
//! - 画面变了（用户在操作）：不让新画面排在大关键帧后面。续传时剩下的不能马上发完就退回（中止）；
//!   探路时等这一串的结论再退回，最多一个往返：今天的起步也要等首个关键帧的确认才编下一帧，
//!   而没有样本就退回，窄链路上新的关键帧会接在探路串后面挤爆瓶颈队列。
//!
//! 一个信号只有一个含义：探路串是同一时刻交出的，到达间隔只反映链路；续传阶段受自己的节奏限制，
//! 收得和发得一样快只说明链路“至少这么快”，明显更慢才是链路的速率。
use std::collections::VecDeque;

use crate::cc::probe::PROBE_PACKET_BYTES;
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::time::Time;

/// 首帧的固定 QP。补清阶梯在同一画面上 QP 25 得 38.04 dB、227436 字节（清晰门槛 38 dB），
/// QP 26 是 37.60 dB、210874 字节，不够；QP 24 是 38.86 dB、239412 字节，多 5% 字节。
pub(super) const SHARP_QP: u8 = 25;
/// 从会话开始算，清晰首图要在这么久之内到达（微秒）。
const DEADLINE_US: u64 = 1_000_000;
/// 探路串几个包。
const TRAIN_PACKETS: u32 = 12;
/// 探路串最多等多久：往返之外再加这么多（微秒）。
const TRAIN_WAIT_US: u64 = 100_000;
/// 还没有往返估计时按这么久算（微秒）。
const RTT_UNKNOWN_US: u64 = 200_000;
/// 至少到这么多个包才下确认结论。
const CONFIRM_PACKETS: u32 = 8;
/// 实测速率至少是所需的多少（千分比）才确认：刚好够用的链路续传到一半还是会撤，白白多等。
const CONFIRM_PERMILLE: u64 = 1250;
/// 到了这么多个包，速率还不到所需的一半，就不等整串到齐，直接否定。
const REFUTE_PACKETS: u32 = 3;
/// 到达跨度低于这个值（微秒）按这个值算：路径抖动和接收端批量读包会把一串包压在一起，量不出更快的速率。
const MIN_SPAN_US: u64 = 4_000;
/// 续传的节奏是实测速率的多少（千分比），和 frame-v1 的节奏下限相同。
const HEADROOM_PERMILLE: u64 = 1250;
/// 收得和发得一样快时，下一段按多少倍试（千分比）。
const RAISE_PERMILLE: u64 = 1500;
/// 收包跨度超过发包跨度这么多（千分比）才算链路在限速。
const LIMITED_PERMILLE: u64 = 1100;
/// 续传阶段的速率按最近这么久的到达算（微秒），至少这么长的跨度才算数。
const WINDOW_US: u64 = 50_000;
const WINDOW_MIN_US: u64 = 10_000;
/// 剩下的这么久之内能送完就不撤：撤掉重来也要一个往返加半分辨率关键帧的传输。
const FINISH_US: u64 = 100_000;
/// 画面变了之后，没交网的部分这么久之内发得完就让它发完（微秒）。
const YIELD_US: u64 = 50_000;

/// 一段连续原片的收发跨度。第一个包只当起点，不计字节。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Span {
    packets: u32,
    bytes: u64,
    send_us: u64,
    recv_us: u64,
}

impl Span {
    fn of<'a>(packets: impl Iterator<Item = &'a (Time, Time, u32)>) -> Self {
        let mut span = Self::default();
        let mut edge: Option<(Time, Time, Time, Time)> = None;
        for &(sent, recv, size) in packets {
            span.packets = span.packets.saturating_add(1);
            edge = Some(match edge {
                None => (sent, sent, recv, recv),
                Some((s0, s1, r0, r1)) => {
                    span.bytes = span.bytes.saturating_add(u64::from(size));
                    (s0.min(sent), s1.max(sent), r0.min(recv), r1.max(recv))
                }
            });
        }
        if let Some((s0, s1, r0, r1)) = edge {
            span.send_us = s1.since(s0);
            span.recv_us = r1.since(r0);
        }
        span
    }

    /// 较慢的一侧。发得比收得慢时它只是下界。
    fn bps(self, floor_us: u64) -> u64 {
        self.bytes.saturating_mul(8_000_000) / self.send_us.max(self.recv_us).max(floor_us).max(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Armed,
    /// 探路串发了几个包、第一个什么时候发的。
    Train {
        sent: u32,
        at: Option<Time>,
    },
    /// 链路速率的最新估计、现在的节奏、这个节奏从什么时候开始。
    Stream {
        rate: u64,
        pace: u64,
        since: Time,
    },
    Done,
}

/// 每次试探的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Confirmed,
    Refuted,
    TimedOut,
    Aborted,
}

impl Verdict {
    const fn name(self) -> &'static str {
        match self {
            Self::Confirmed => "确认",
            Self::Refuted => "否定",
            Self::TimedOut => "超时",
            Self::Aborted => "中止",
        }
    }

    /// 只有确认不需要撤掉首帧。
    pub const fn gives_up(self) -> bool {
        match self {
            Self::Confirmed => false,
            Self::Refuted | Self::TimedOut | Self::Aborted => true,
        }
    }
}

/// 一次判定：结论和依据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Ruling {
    pub verdict: Verdict,
    pub text: String,
    /// 探路串量到的链路速率（bit/s）和到达跨度（微秒）。退回时交给码率控制，
    /// 半分辨率首帧就按真实链路定大小，不再按 1 Mbps 猜。
    pub link: Option<(u64, u64)>,
}

impl Ruling {
    fn new(verdict: Verdict, why: &str) -> Self {
        Self {
            verdict,
            text: format!("清晰起步结论 {}：{why}", verdict.name()),
            link: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct SharpStart {
    state: State,
    origin: Time,
    frame: u32,
    rtt_us: u64,
    /// 原片的数据报字节数：总共、已交网、已确认到达。
    total: u64,
    sent: u64,
    arrived: u64,
    /// 最近到达的原片（发出时刻、到达时刻、字节数）。
    window: VecDeque<(Time, Time, u32)>,
    /// 续传阶段的全部到达，完成时算这一帧的交付速率。
    stream: Vec<(Time, Time, u32)>,
    train_bps: u64,
    resolved: u32,
    /// 探路期间画面变了：有了样本就让路。
    yielding: bool,
}

impl SharpStart {
    pub const fn new(origin: Time) -> Self {
        Self {
            state: State::Armed,
            origin,
            frame: 0,
            rtt_us: RTT_UNKNOWN_US,
            total: 0,
            sent: 0,
            arrived: 0,
            window: VecDeque::new(),
            stream: Vec::new(),
            train_bps: 0,
            resolved: 0,
            yielding: false,
        }
    }

    /// 首帧编好了，要发 `bytes` 字节的原片（含数据报头）。
    pub fn begin(&mut self, frame: u32, bytes: u64, rtt_us: u64) -> String {
        self.frame = frame;
        self.total = bytes;
        if rtt_us > 0 {
            self.rtt_us = rtt_us;
        }
        self.state = State::Train { sent: 0, at: None };
        format!(
            "清晰起步：原尺寸首帧 {bytes} 字节，先背靠背发 {TRAIN_PACKETS} 个包量链路，往返按 {} ms",
            self.rtt_us / 1000
        )
    }

    /// 这一帧还由清晰起步管着。
    pub fn owns(&self, frame: u32) -> bool {
        match self.state {
            State::Train { .. } | State::Stream { .. } => self.frame == frame,
            State::Armed | State::Done => false,
        }
    }

    pub const fn frame(&self) -> u32 {
        self.frame
    }

    pub const fn finish(&mut self) {
        self.state = State::Done;
    }

    /// 节奏器此刻用的速率。探路串一批发完，之后停到有结论为止。
    pub fn pace_bps(&self) -> Option<u64> {
        match self.state {
            State::Train { sent, .. } if sent < TRAIN_PACKETS => {
                // 节奏器一批最多放 10 ms 的量，按略小于一个包长折算，正好放出整串
                let left = u64::from(TRAIN_PACKETS - sent);
                Some(left.saturating_mul(1_100 * 8_000_000) / crate::pacer::BURST_US)
            }
            // 停发：再往里塞只会在窄链路上排得更长，宽链路上省不下多少
            State::Train { .. } => Some(1),
            State::Stream { pace, .. } => Some(pace),
            State::Armed | State::Done => None,
        }
    }

    pub fn on_sent(&mut self, packet: &SentPacket) {
        if packet.kind != PacketKind::Media || packet.frame != Some(self.frame) {
            return;
        }
        self.sent = self.sent.saturating_add(u64::from(packet.size));
        if let State::Train { sent, at } = &mut self.state {
            *sent = sent.saturating_add(1);
            at.get_or_insert(packet.send_time);
        }
    }

    const fn deadline(&self) -> Time {
        self.origin.plus(DEADLINE_US)
    }

    fn left(&self) -> u64 {
        self.total.saturating_sub(self.arrived)
    }

    fn drain_us(bytes: u64, bps: u64) -> u64 {
        bytes.saturating_mul(8_000_000) / bps.max(1)
    }

    pub fn on_report(&mut self, now: Time, results: &[PacketResult]) -> Option<Ruling> {
        for r in results {
            let original = r.sent.kind == PacketKind::Media && r.sent.frame == Some(self.frame);
            if !original && r.sent.kind != PacketKind::Retransmit {
                continue;
            }
            if original {
                self.resolved = self.resolved.saturating_add(1);
            }
            let Some(recv) = r.recv_time else { continue };
            self.arrived = self.arrived.saturating_add(u64::from(r.sent.size));
            if original {
                self.window.push_back((r.sent.send_time, recv, r.sent.size));
                if matches!(self.state, State::Stream { since, .. } if r.sent.send_time >= since) {
                    self.stream.push((r.sent.send_time, recv, r.sent.size));
                }
            }
        }
        match self.state {
            State::Train { sent, .. } => self.judge_train(now, sent),
            State::Stream { rate, pace, since } => self.steer(now, rate, pace, since),
            State::Armed | State::Done => None,
        }
    }

    /// 链路要多快才赶得上时限：剩下的字节除以剩下的时间（扣掉最后一片的单程）。
    fn needed_bps(&self, now: Time) -> u64 {
        let time = self
            .deadline()
            .since(now)
            .saturating_sub(self.rtt_us / 2)
            .max(1);
        self.left().saturating_mul(8_000_000) / time
    }

    fn judge_train(&mut self, now: Time, sent: u32) -> Option<Ruling> {
        let span = Span::of(self.window.iter());
        let bps = span.bps(MIN_SPAN_US);
        let needed = self.needed_bps(now);
        let whole = self.resolved >= sent && sent > 0;
        let settled = whole || span.packets >= CONFIRM_PACKETS;
        let hopeless = span.packets >= REFUTE_PACKETS && bps.saturating_mul(2) < needed;
        if !settled && !hopeless {
            return None;
        }
        Some(self.conclude_train(now, span, bps, needed))
    }

    fn conclude_train(&mut self, now: Time, span: Span, bps: u64, needed: u64) -> Ruling {
        let why = format!(
            "探路到了 {} 个包、跨 {} µs，链路约 {} kbps，按时送完剩下 {} 字节要 {} kbps，用时 {} ms",
            span.packets,
            span.recv_us,
            bps / 1000,
            self.left(),
            needed / 1000,
            now.since(self.origin) / 1000
        );
        if span.packets < REFUTE_PACKETS
            || bps.saturating_mul(1000) < needed.saturating_mul(CONFIRM_PERMILLE)
        {
            return Ruling {
                link: (span.packets >= 2).then_some((bps, span.recv_us)),
                ..Ruling::new(Verdict::Refuted, &why)
            };
        }
        if self.yielding {
            return Ruling {
                link: Some((bps, span.recv_us)),
                ..Ruling::new(Verdict::Aborted, &format!("画面变了，让路。{why}"))
            };
        }
        self.train_bps = bps;
        self.window.clear();
        self.state = State::Stream {
            rate: bps,
            pace: bps.saturating_mul(HEADROOM_PERMILLE) / 1000,
            since: now,
        };
        Ruling::new(Verdict::Confirmed, &why)
    }

    /// 续传阶段：只用现在这个节奏下发出的包，够长才改节奏。
    fn steer(&mut self, now: Time, rate: u64, pace: u64, since: Time) -> Option<Ruling> {
        let newest = self.window.iter().map(|p| p.1).max()?;
        self.window.retain(|p| p.0 >= since);
        // 链路突然变窄时 50 ms 里只到得了几个包，至少留够下结论的个数
        let least = usize::try_from(CONFIRM_PACKETS).unwrap_or(usize::MAX);
        while self.window.len() > least
            && self
                .window
                .front()
                .is_some_and(|p| newest.since(p.1) > WINDOW_US)
        {
            self.window.pop_front();
        }
        let span = Span::of(self.window.iter());
        let mut rate = rate;
        if span.packets >= CONFIRM_PACKETS && span.recv_us >= WINDOW_MIN_US {
            rate = span.bps(1);
            let limited =
                span.recv_us.saturating_mul(1000) > span.send_us.saturating_mul(LIMITED_PERMILLE);
            let next = if limited {
                rate
            } else {
                rate.saturating_mul(RAISE_PERMILLE) / 1000
            };
            self.state = State::Stream {
                rate,
                pace: next,
                since: if next == pace { since } else { now },
            };
        }
        self.late(now, rate)
    }

    /// 预计赶不上时限，而且剩下的不是马上就能送完。
    fn late(&self, now: Time, rate: u64) -> Option<Ruling> {
        let drain = Self::drain_us(self.left(), rate);
        (drain > self.deadline().since(now) && drain > FINISH_US).then(|| {
            Ruling::new(
                Verdict::Refuted,
                &format!(
                    "续传降到 {} kbps，还差 {} 字节要 {} ms，赶不上时限，用时 {} ms",
                    rate / 1000,
                    self.left(),
                    drain / 1000,
                    now.since(self.origin) / 1000
                ),
            )
        })
    }

    /// 定时检查每个状态的时限。
    pub fn on_tick(&mut self, now: Time) -> Option<Ruling> {
        match self.state {
            State::Train { at: Some(at), .. } => {
                let waited = now.since(at);
                if waited < self.rtt_us.saturating_add(TRAIN_WAIT_US) {
                    return None;
                }
                let span = Span::of(self.window.iter());
                Some(if span.packets >= 2 {
                    let needed = self.needed_bps(now);
                    self.conclude_train(now, span, span.bps(MIN_SPAN_US), needed)
                } else {
                    Ruling::new(
                        Verdict::TimedOut,
                        &format!("探路串等了 {} ms 没有样本", waited / 1000),
                    )
                })
            }
            State::Stream { rate, .. } => {
                let limit = self.deadline().plus(self.rtt_us.saturating_add(FINISH_US));
                if now >= limit {
                    return Some(Ruling::new(
                        Verdict::TimedOut,
                        &format!("过了时限还差 {} 字节没确认", self.left()),
                    ));
                }
                self.late(now, rate)
            }
            State::Train { at: None, .. } | State::Armed | State::Done => None,
        }
    }

    /// 画面变了。没交网的部分很快发得完就留着，否则让路。
    pub fn on_change(&mut self, now: Time) -> Option<Ruling> {
        let unsent = self.total.saturating_sub(self.sent);
        let (rate, pace) = match self.state {
            State::Armed | State::Done => return None,
            State::Train { .. } => {
                self.yielding = true;
                return None;
            }
            State::Stream { rate, pace, .. } => (rate, pace),
        };
        (Self::drain_us(unsent, pace) > YIELD_US).then(|| Ruling {
            link: Some((rate, WINDOW_MIN_US)),
            ..Ruling::new(
                Verdict::Aborted,
                &format!(
                    "画面变了，还有 {unsent} 字节没发，让路，用时 {} ms",
                    now.since(self.origin) / 1000
                ),
            )
        })
    }

    /// 首帧送到：这一帧的交付速率。续传太短量不出来时用探路串的。两者都只当链路的下界。
    pub fn delivered_bps(&self) -> u64 {
        let span = Span::of(self.stream.iter());
        if span.packets >= CONFIRM_PACKETS && span.bytes >= 4 * u64::from(PROBE_PACKET_BYTES) {
            span.bps(MIN_SPAN_US)
        } else {
            self.train_bps
        }
    }

    pub const fn elapsed_ms(&self, now: Time) -> u64 {
        now.since(self.origin) / 1000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: u32 = 1200;

    fn sent(seq: u32, at: u64) -> SentPacket {
        SentPacket {
            seq,
            send_time: Time(at),
            size: SIZE,
            kind: PacketKind::Media,
            frame: Some(1),
        }
    }

    fn arrivals(from: u32, count: u32, at: u64, gap: u64) -> Vec<PacketResult> {
        (0..count)
            .map(|i| PacketResult {
                sent: sent(from + i, at),
                recv_time: Some(Time(7_000_000 + u64::from(from + i) * gap)),
            })
            .collect()
    }

    fn started() -> SharpStart {
        let mut s = SharpStart::new(Time(0));
        assert_eq!(s.pace_bps(), None);
        s.begin(1, 227_000, 180_000);
        for i in 0..TRAIN_PACKETS {
            assert!(s.pace_bps().unwrap() > 1);
            s.on_sent(&sent(i, 0));
        }
        assert_eq!(s.pace_bps(), Some(1));
        s
    }

    #[test]
    fn a_fast_train_is_confirmed_and_sets_the_pace() {
        let mut s = started();
        // 5 Mbps：每包 1920 µs
        let r = s
            .on_report(Time(210_000), &arrivals(0, 12, 0, 1_920))
            .unwrap();
        assert_eq!(r.verdict, Verdict::Confirmed);
        let pace = s.pace_bps().unwrap();
        assert!((6_000_000..6_500_000).contains(&pace), "{pace}");
        assert!(s.owns(1));
    }

    #[test]
    fn a_narrow_link_is_refuted_before_the_whole_train_arrives() {
        let mut s = started();
        // 300 kbps：每包 32 ms，到两个还不下结论
        assert_eq!(s.on_report(Time(220_000), &arrivals(0, 2, 0, 32_000)), None);
        let r = s
            .on_report(Time(260_000), &arrivals(2, 1, 0, 32_000))
            .unwrap();
        assert_eq!(r.verdict, Verdict::Refuted);
    }

    #[test]
    fn silence_times_out_after_one_round_trip_and_the_margin() {
        let mut s = started();
        assert_eq!(s.on_tick(Time(279_999)), None);
        assert_eq!(s.on_tick(Time(280_000)).unwrap().verdict, Verdict::TimedOut);
    }

    #[test]
    fn a_collapse_while_streaming_gives_up_but_a_short_rest_is_finished() {
        let mut s = started();
        s.on_report(Time(210_000), &arrivals(0, 12, 0, 1_920));
        let slow: Vec<_> = (0..10u32)
            .map(|i| PacketResult {
                sent: sent(20 + i, 210_000 + u64::from(i) * 1_500),
                recv_time: Some(Time(7_300_000 + u64::from(i) * 20_000)),
            })
            .collect();
        let r = s.on_report(Time(420_000), &slow).unwrap();
        assert_eq!(r.verdict, Verdict::Refuted);
        let mut s = started();
        s.on_report(Time(210_000), &arrivals(0, 12, 0, 1_920));
        s.arrived = s.total - 5_000;
        assert_eq!(s.on_tick(Time(1_050_000)), None);
        assert_eq!(
            s.on_tick(Time(1_280_000)).unwrap().verdict,
            Verdict::TimedOut
        );
    }

    #[test]
    fn a_change_yields_unless_the_rest_leaves_soon() {
        let mut s = started();
        assert_eq!(s.on_change(Time(100_000)), None, "探路时等样本");
        let r = s
            .on_report(Time(210_000), &arrivals(0, 12, 0, 1_920))
            .unwrap();
        assert_eq!(r.verdict, Verdict::Aborted);
        assert!(r.link.is_some());
        let mut s = started();
        s.on_report(Time(210_000), &arrivals(0, 12, 0, 1_920));
        assert!(s.on_change(Time(220_000)).is_some());
        s.sent = s.total - 10_000;
        assert_eq!(s.on_change(Time(220_000)), None);
        s.finish();
        s.sent = 0;
        assert_eq!(s.on_change(Time(220_000)), None);
    }

    #[test]
    fn delivery_uses_the_slower_side_and_falls_back_to_the_train() {
        let mut s = started();
        s.on_report(Time(210_000), &arrivals(0, 12, 0, 1_920));
        let train = s.delivered_bps();
        assert!((4_900_000..5_100_000).contains(&train), "{train}");
        let stream: Vec<_> = (0..10u32)
            .map(|i| PacketResult {
                sent: sent(20 + i, 210_000 + u64::from(i) * 4_000),
                recv_time: Some(Time(7_300_000 + u64::from(i) * 1_000)),
            })
            .collect();
        s.on_report(Time(420_000), &stream);
        assert_eq!(s.delivered_bps(), 2_400_000);
    }
}
