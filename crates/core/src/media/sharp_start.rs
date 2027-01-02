//! 清晰起步的发送端。首帧照今天的样子出半分辨率，它自己的包背靠背发出，当量链路的包串；
//! 接收端量出速率、决定要不要先不显示、等清晰帧（见 [`super::start_hold`]），结论随反馈带回。
//! 默认关（[`super::MediaSender::set_sharp_start`]）。
//!
//! 为什么：半分辨率首图在 1440×900 静止桌面上只有 16.68 dB，要再等探测、换尺寸、逐档补清才到
//! 38 dB（20 Mbps、单程 90 ms 实测 1185 ms），而清晰关键帧在这条链路上只要传 91 ms。
//! 窄链路上清晰关键帧送不动，首图必须和今天一样快，所以先发的总是半分辨率。
//!
//! 显卡采集的真机首帧本来就是原尺寸（[`super::MediaSender::align_first_capture`]）。这时首帧最前
//! [`TRAIN`] 个包当包串，其余照常匀速；包串的到达报告一回来就按量到的速率送剩下的，不等首帧送完
//! （2027-01-01 真机日志：首帧约 105 KB 按 1750 kbps 匀速，光发就用 450–920 ms，链路其实有 20–30 Mbps）。
//! 首帧本身已经够清楚时只量速率，不附预告、不等结论。
//!
//! 对端不支持清晰起步（手机）但会回到达报告时，只用包串这一半（[`SharpStart::only_train`]）：首帧最前 [`TRAIN`] 个包背靠背发，
//! 量到速率剩下的就按它送，不附预告、不等结论、不挡下一帧。出口：量到了；首帧不够 [`TRAIN`] 个包，不量；
//! 首帧确认了或者往返加 [`VERDICT_WAIT_US`] 还没量出来 → 照旧按起步码率送。
//! 业内做法：QUIC 起步头 10 个包不匀速（quiche `pacing_sender.cc` 的 `kInitialUnpacedBurst`），WebRTC 起步就按
//! 3 倍、6 倍码率探（`probe_controller.cc`）；这里 8 个包在窄链路上不多占瓶颈的缓冲，见 [`TRAIN`]。
//!
//! 状态机，每个状态都有出口和时限，每次试探都写一条结论：
//! - 等编码（`Armed`）→ 半分辨率首帧发布 → 等结论；
//! - 等结论（`Offered`）：接收端说“等” → 准备清晰帧；说“先显示” → 走今天的路径，量到的速率交给码率控制；
//!   往返加 [`VERDICT_WAIT_US`]、或首帧确认后 [`VERDICT_LAG_US`] 还没有结论 → 走今天的路径（超时）；
//! - 准备（`Granted`）：下一帧按原尺寸、[`SHARP_QP`] 编一次 → 续传；[`DEADLINE_US`] 还没编出来
//!   （例如硬件编码器把它丢了）→ 走今天的路径（超时）；
//! - 续传（`Stream`）：按实测速率送，随回报调整。送到 → 完成；预计赶不上，或过了时限还差得多 → 撤掉退回；
//! - 用户真的操作了（按键、文本、点击引起的画面变化）→ 剩下的不能马上发完就让路（中止）。
//!   光标闪烁、动画这类源变化不中止。
//!
//! 一个信号只有一个含义：等不等只听接收端的结论，发送端不自己重算；包串的到达报告只用来定速率。续传阶段受自己的节奏限制，
//! 收得和发得一样快只说明链路“至少这么快”，明显更慢才是链路的速率。
use std::collections::VecDeque;

use crate::cc::probe::PROBE_PACKET_BYTES;
use crate::cc::report::{PacketKind, PacketResult, SentPacket};
use crate::time::Time;

/// 首帧的固定 QP。补清阶梯在同一画面上 QP 25 得 38.04 dB、227436 字节（清晰门槛 38 dB），
/// QP 26 是 37.60 dB、210874 字节，不够；QP 24 是 38.86 dB、239412 字节，多 5% 字节。
pub const SHARP_QP: u8 = 25;
/// 清晰帧从发布算起最多送这么久（微秒）。接收端等到上限就先显示半分辨率，再晚一点送到仍比逐档补清早。
const DEADLINE_US: u64 = 1_000_000;
/// 结论最多等多久：往返之外再加这么多（微秒）。300 kbps 上首帧自己要传约 150 ms；等的时候只停起步探测。
const VERDICT_WAIT_US: u64 = 500_000;
/// 首帧确认了、结论还没来，再等这么久（微秒）：接收端凑样本加一次反馈间隔。
const VERDICT_LAG_US: u64 = 45_000;
/// 还没有往返估计时按这么久算（微秒）。
pub(super) const RTT_UNKNOWN_US: u64 = 200_000;
/// 至少到这么多个包才改续传的节奏。
const CONFIRM_PACKETS: u32 = 8;
/// 到达跨度低于这个值（微秒）按这个值算：路径抖动和接收端批量读包会把一串包压在一起，量不出更快的速率。
pub(super) const MIN_SPAN_US: u64 = 4_000;
/// 续传的节奏是实测速率的多少（千分比），和 frame-v1 的节奏下限相同。
const HEADROOM_PERMILLE: u64 = 1250;
/// 收得和发得一样快时，下一段按多少倍试（千分比）。
const RAISE_PERMILLE: u64 = 1500;
/// 收包跨度超过发包跨度这么多（千分比）才算链路在限速。
pub(super) const LIMITED_PERMILLE: u64 = 1100;
/// 续传阶段的速率按最近这么久的到达算（微秒），至少这么长的跨度才算数。
const WINDOW_US: u64 = 50_000;
const WINDOW_MIN_US: u64 = 10_000;
/// 剩下的这么久之内能送完就不撤：撤掉重来也要一个往返加半分辨率关键帧的传输。
const FINISH_US: u64 = 100_000;
/// 画面变了之后，没交网的部分这么久之内发得完就让它发完（微秒）。
const YIELD_US: u64 = 50_000;
/// 清晰帧按量到的速率这么久之内送得完，就算链路够快（微秒）。
const BRISK_US: u64 = 150_000;

/// 首帧最前这么多个包背靠背发（约 10 KB），后面的包把提前用掉的额度还上，窄链路上整帧送完的时刻和平常一样。
/// 试过 16 个：700 kbps、排队上限 200 ms 的链路只装得下 17.5 KB，一批 18 个包的最后 4 个被丢，
/// 要多一个来回重传，首图从 339 ms 晚到 525 ms。按到达跨度下限 [`MIN_SPAN_US`] 算，8 个包最多量到约 17 Mbps，
/// 够判断等不等；更快的由首帧剩下的包和之后的探测接着量。
pub(super) const TRAIN: u32 = 8;
/// 包串丢了几个、后面的包已经到了：至少还有这么多个才量。
const TRAIN_LEAST: u32 = 6;

/// 会话首帧是哪一种。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum First {
    /// 半分辨率：整帧都是包串，附预告。
    Half,
    /// 原尺寸、还不清楚：最前一串当包串，附预告。
    Native,
    /// 原尺寸、已经够清楚：只量速率。
    Sharp,
    /// 对端不支持清晰起步：只量速率。
    Plain,
}

/// 一段连续原片的收发跨度。第一个包只当起点，不计字节。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Span {
    pub packets: u32,
    pub bytes: u64,
    pub send_us: u64,
    pub recv_us: u64,
}

impl Span {
    pub fn of<'a>(packets: impl Iterator<Item = &'a (Time, Time, u32)>) -> Self {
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

    /// 到达中间停过一次：两个挨着的包，到达的间隔比发送的间隔多出来的部分占了跨度的一半以上，
    /// 那是链路停了一下，不是它传得慢，去掉多出来的这一段再算速率。匀速慢的链路每个间隔都多一点，不受影响。
    ///
    /// 2027-01-02 真机 25665523：停了 260 毫秒，前后 8 个包被当成 314 kbps，据此预计还要 7.7 秒，把已经确认的清晰起步否定了。
    /// 只看到达的间隔不行：中间丢了一段包，收发两侧都空着，那不是停（ms-09235/0：3.2 Mbps 算成 5.5 Mbps，发得太快，清晰晚 139 毫秒）。
    fn without_stall<'a>(self, packets: impl Iterator<Item = &'a (Time, Time, u32)>) -> Self {
        let mut at: Vec<(Time, Time)> = packets.map(|p| (p.1, p.0)).collect();
        at.sort_unstable();
        let stalled = at
            .iter()
            .zip(at.iter().skip(1))
            .map(|(a, b)| b.0.since(a.0).saturating_sub(b.1.since(a.1)))
            .max()
            .unwrap_or(0);
        if stalled.saturating_mul(2) <= self.recv_us {
            return self;
        }
        Self {
            recv_us: self.recv_us.saturating_sub(stalled),
            ..self
        }
    }

    /// 较慢的一侧。发得比收得慢时它只是下界。
    pub fn bps(self, floor_us: u64) -> u64 {
        self.bytes.saturating_mul(8_000_000) / self.send_us.max(self.recv_us).max(floor_us).max(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Armed,
    /// 包串还剩几个没交网、第一个什么时候发的、首帧什么时候确认的。
    Offered {
        left: u32,
        at: Option<Time>,
        acked: Option<Time>,
    },
    /// 接收端在等清晰帧；它量到的速率。
    Granted {
        rate: u64,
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
    /// 清晰帧什么时候发布的；发布之前是接收端的结论什么时候到的。
    published: Time,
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
    /// 包串之后还有包：发送端自己也量，好按链路的速率送剩下的。
    measures: bool,
    /// 预告的清晰帧大小（字节）。
    expected: u32,
    first: First,
    offer_bytes: u64,
    /// 原尺寸首帧的包串：最后一个什么时候发的、已经到达的。
    train_end: Option<Time>,
    train: Vec<(Time, Time, u32)>,
    /// 包串量到的速率，调用方还没取走。
    link: Option<(u64, u64)>,
    /// 清晰帧已经用另一个编码器提前在编，等结论再决定发不发。
    rehearsing: bool,
    /// 对端不支持清晰起步，只拿首帧当包串量速率。
    only_train: bool,
}

/// 提前编的清晰帧现在怎么办。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rehearsal {
    /// 结论还没来。
    Wait,
    /// 接收端在等：编好就发，之后用那个编码器。
    Publish,
    /// 不用了。
    Discard,
}

impl SharpStart {
    pub const fn new(origin: Time) -> Self {
        Self {
            state: State::Armed,
            origin,
            published: origin,
            frame: 0,
            rtt_us: RTT_UNKNOWN_US,
            total: 0,
            sent: 0,
            arrived: 0,
            window: VecDeque::new(),
            stream: Vec::new(),
            train_bps: 0,
            measures: false,
            expected: 0,
            first: First::Half,
            offer_bytes: 0,
            train_end: None,
            train: Vec::new(),
            link: None,
            rehearsing: false,
            only_train: false,
        }
    }

    /// 只量速率，见模块说明。
    pub fn train_only(origin: Time) -> Self {
        Self {
            only_train: true,
            ..Self::new(origin)
        }
    }

    pub const fn only_train(&self) -> bool {
        self.only_train
    }

    pub fn armed(&self) -> bool {
        self.state == State::Armed
    }

    pub fn granted(&self) -> bool {
        matches!(self.state, State::Granted { .. })
    }

    /// 首帧发过了、清晰帧还没发：这期间的增量帧都是粗的。
    pub const fn before_sharp(&self) -> bool {
        matches!(self.state, State::Offered { .. } | State::Granted { .. })
            && !matches!(self.first, First::Sharp | First::Plain)
    }

    pub const fn rehearsing(&self) -> bool {
        self.rehearsing
    }

    pub const fn set_rehearsing(&mut self, on: bool) {
        self.rehearsing = on;
    }

    pub const fn rehearsal(&self) -> Rehearsal {
        match self.state {
            State::Offered { .. } if self.rehearsing => Rehearsal::Wait,
            State::Granted { .. } if self.rehearsing => Rehearsal::Publish,
            State::Offered { .. }
            | State::Granted { .. }
            | State::Armed
            | State::Stream { .. }
            | State::Done => Rehearsal::Discard,
        }
    }

    /// 首帧发布了，共 `packets` 个包（含校验）、`bytes` 字节。最前 [`TRAIN`] 个背靠背发。
    pub fn offer(&mut self, frame: u32, packets: u32, bytes: u64, rtt_us: u64, first: First) {
        self.frame = frame;
        self.first = first;
        self.offer_bytes = bytes;
        if rtt_us > 0 {
            self.rtt_us = rtt_us;
        }
        self.measures = first != First::Half || packets > TRAIN;
        // 量不出来还占着，只会推迟起步探测
        if first == First::Plain && packets < TRAIN {
            self.state = State::Done;
            return;
        }
        self.state = State::Offered {
            left: packets.min(TRAIN),
            at: None,
            acked: None,
        };
    }

    /// 接收端的结论。返回要写进日志的话；不在等结论时不认（已经按没有结论处理了）。
    pub fn on_verdict(&mut self, now: Time, hold: bool, bps: u64) -> Option<Ruling> {
        if !matches!(self.state, State::Offered { .. }) {
            return None;
        }
        let why = format!(
            "接收端{}，量到 {} kbps，用时 {} ms",
            if hold {
                "等清晰帧"
            } else {
                "先显示首帧"
            },
            bps / 1000,
            now.since(self.origin) / 1000
        );
        if hold {
            self.train_bps = bps;
            self.published = now;
            self.state = State::Granted { rate: bps };
            return Some(Ruling::new(Verdict::Confirmed, &why));
        }
        Some(Ruling {
            // 原尺寸首帧的包串已经按到达报告量过、交过一次
            link: (bps > 0 && self.train_bps == 0).then_some((bps, MIN_SPAN_US)),
            ..Ruling::new(Verdict::Refuted, &why)
        })
    }

    /// 清晰帧编好了，要发 `bytes` 字节的原片（含数据报头），按接收端量到的速率送。
    pub fn begin(&mut self, now: Time, frame: u32, bytes: u64) -> String {
        let rate = self.train_bps;
        self.frame = frame;
        self.total = bytes;
        self.published = now;
        self.rehearsing = false;
        let pace = rate.saturating_mul(HEADROOM_PERMILLE) / 1000;
        self.state = State::Stream {
            rate,
            pace,
            since: now,
        };
        format!(
            "清晰起步：原尺寸关键帧 {bytes} 字节，按 {} kbps 送",
            pace / 1000
        )
    }

    /// 清晰帧由清晰起步管着。
    pub fn owns(&self, frame: u32) -> bool {
        matches!(self.state, State::Stream { .. }) && self.frame == frame
    }

    pub const fn frame(&self) -> u32 {
        self.frame
    }

    pub const fn finish(&mut self) {
        self.state = State::Done;
    }

    /// 结论未到、清晰帧未送完时不启动起步探测：探测的填充包会和清晰帧抢链路。
    pub fn holds_probe(&self) -> bool {
        match self.state {
            State::Offered { acked, .. } => !self.only_train || acked.is_none(),
            State::Granted { .. } | State::Stream { .. } => true,
            State::Armed | State::Done => false,
        }
    }

    /// 先不编下一帧：首帧确认了、结论还没来（它会让接收端提前结束等待，[`Self::on_tick`] 里有时限），
    /// 或者提前编的清晰帧马上要发。
    pub fn blocks_next(&self) -> bool {
        match self.state {
            State::Offered { acked, .. } => acked.is_some() && !self.only_train,
            State::Granted { .. } => self.rehearsing,
            State::Armed | State::Stream { .. } | State::Done => false,
        }
    }

    /// 半分辨率首帧有了定论。
    pub fn on_offer_settled(&mut self, now: Time, frame: u32, delivered: bool) {
        if let State::Offered { acked, .. } = &mut self.state {
            if self.frame == frame && delivered {
                acked.get_or_insert(now);
            }
        }
    }

    /// 首帧的包串还有几个没交网：一批发完（见 [`crate::pacer::Pacer::dispatch_train`]）。
    pub fn train_left(&self) -> Option<(u32, usize)> {
        match self.state {
            State::Offered { left, .. } if left > 0 => {
                Some((self.frame, usize::try_from(left).unwrap_or(usize::MAX)))
            }
            State::Offered { .. }
            | State::Granted { .. }
            | State::Armed
            | State::Stream { .. }
            | State::Done => None,
        }
    }

    /// 节奏器此刻用的速率，只管清晰帧。
    pub fn pace_bps(&self) -> Option<u64> {
        match self.state {
            State::Stream { pace, .. } => Some(pace),
            State::Offered { .. } | State::Granted { .. } | State::Armed | State::Done => None,
        }
    }

    /// 这一帧的一个包交网了；`frame` 是它属于的帧（校验包也算）。
    pub fn on_sent(&mut self, packet: &SentPacket, frame: Option<u32>) {
        if packet.kind != PacketKind::Media || frame != Some(self.frame) {
            return;
        }
        if let State::Offered { left, at, .. } = &mut self.state {
            if *left > 0 {
                self.train_end = Some(packet.send_time);
            }
            *left = left.saturating_sub(1);
            at.get_or_insert(packet.send_time);
        } else if packet.frame.is_some() {
            self.sent = self.sent.saturating_add(u64::from(packet.size));
        }
    }

    const fn deadline(&self) -> Time {
        self.published.plus(DEADLINE_US)
    }

    fn left(&self) -> u64 {
        self.total.saturating_sub(self.arrived)
    }

    fn drain_us(bytes: u64, bps: u64) -> u64 {
        bytes.saturating_mul(8_000_000) / bps.max(1)
    }

    /// 首帧不止一串：从到达报告里挑出包串，到齐了（或者后面的包已经到了）就量速率。
    fn weigh_train(&mut self, now: Time, results: &[PacketResult]) -> Option<String> {
        let State::Offered { left: 0, .. } = self.state else {
            return None;
        };
        if !self.measures || self.train_bps > 0 {
            return None;
        }
        let end = self.train_end?;
        let mut passed = false;
        for r in results.iter().filter(|r| r.sent.kind == PacketKind::Media) {
            let Some(recv) = r.recv_time else { continue };
            if r.sent.send_time <= end {
                self.train.push((r.sent.send_time, recv, r.sent.size));
            } else {
                passed = true;
            }
        }
        let span = Span::of(self.train.iter());
        let all = span.packets >= TRAIN;
        if !all && !(passed && span.packets >= TRAIN_LEAST) {
            return None;
        }
        self.train_bps = span.bps(MIN_SPAN_US);
        self.link = Some((self.train_bps, span.send_us.max(span.recv_us)));
        if matches!(self.first, First::Sharp | First::Plain) {
            self.state = State::Done;
        }
        Some(format!(
            "{}：首帧最前 {} 个包发 {} µs、收 {} µs，链路约 {} kbps，剩下的按它送，用时 {} ms",
            if self.only_train {
                "起步量链路"
            } else {
                "清晰起步"
            },
            span.packets,
            span.send_us,
            span.recv_us,
            self.train_bps / 1000,
            now.since(self.origin) / 1000
        ))
    }

    /// 首帧的包串量到了速率：（速率、跨度、写进日志的话），只给一次。
    pub fn take_train(
        &mut self,
        now: Time,
        results: &[PacketResult],
    ) -> Option<(u64, u64, String)> {
        let text = self.weigh_train(now, results)?;
        let (bps, span) = self.link.take()?;
        Some((bps, span, text))
    }

    pub fn on_report(&mut self, now: Time, results: &[PacketResult]) -> Option<Ruling> {
        let State::Stream { rate, pace, since } = self.state else {
            return None;
        };
        for r in results {
            let original = r.sent.kind == PacketKind::Media && r.sent.frame == Some(self.frame);
            if !original && r.sent.kind != PacketKind::Retransmit {
                continue;
            }
            let Some(recv) = r.recv_time else { continue };
            self.arrived = self.arrived.saturating_add(u64::from(r.sent.size));
            if original {
                self.window.push_back((r.sent.send_time, recv, r.sent.size));
                self.stream.push((r.sent.send_time, recv, r.sent.size));
            }
        }
        self.steer(now, rate, pace, since)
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
        let span = span.without_stall(self.window.iter());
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
            State::Offered {
                at: Some(at),
                acked,
                ..
            } => {
                let waited = now.since(at);
                // 首帧要整帧到了才有结论，包串之外的传输时间按包串量到的速率另算
                let transfer = if self.train_bps == 0 {
                    0
                } else {
                    Self::drain_us(self.offer_bytes, self.train_bps)
                };
                let limit = self
                    .rtt_us
                    .saturating_add(VERDICT_WAIT_US)
                    .saturating_add(transfer);
                // 没有结论要等的，首帧确认了就不会再有新的到达时间
                let lag = if self.only_train { 0 } else { VERDICT_LAG_US };
                (waited >= limit || acked.is_some_and(|t| now.since(t) >= lag)).then(|| {
                    Ruling::new(
                        Verdict::TimedOut,
                        &if self.only_train {
                            format!("等了 {} ms 没量出链路速率，照旧按起步码率送", waited / 1000)
                        } else {
                            format!("等了 {} ms 没有接收端的结论，照旧起步", waited / 1000)
                        },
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
            State::Granted { .. } if now >= self.deadline() => Some(Ruling::new(
                Verdict::TimedOut,
                &format!(
                    "编码器 {} ms 没交出清晰帧",
                    now.since(self.published) / 1000
                ),
            )),
            State::Offered { at: None, .. }
            | State::Granted { .. }
            | State::Armed
            | State::Done => None,
        }
    }

    /// 首帧里预告的清晰帧大小（字节）。
    pub const fn expect(&mut self, sharp_bytes: u32) {
        self.expected = sharp_bytes;
    }

    /// 用户操作让画面变了。清晰帧没交网的部分很快发得完就留着，否则让路。
    /// 接收端确认过链路够快、整幅清晰帧也能在 [`BRISK_US`] 内送完时，把量到的速率一起交出去：
    /// 操作这一帧不用从起步码率编起。慢一点的链路不交：交了，这一帧会编得更大、更晚才显示。
    pub fn on_operation(&mut self, now: Time) -> Option<Ruling> {
        if self.only_train {
            return None;
        }
        let unsent = self.total.saturating_sub(self.sent);
        let goes = match self.state {
            State::Armed | State::Done => false,
            State::Offered { .. } | State::Granted { .. } => true,
            State::Stream { pace, .. } => Self::drain_us(unsent, pace) > YIELD_US,
        };
        let brisk = match self.state {
            State::Granted { rate } => {
                self.expected > 0 && Self::drain_us(u64::from(self.expected), rate) <= BRISK_US
            }
            State::Armed | State::Offered { .. } | State::Stream { .. } | State::Done => false,
        };
        goes.then(|| Ruling {
            link: (brisk && self.train_bps > 0).then_some((self.train_bps, MIN_SPAN_US)),
            ..Ruling::new(
                Verdict::Aborted,
                &format!(
                    "用户在操作，还有 {unsent} 字节没发，让路，用时 {} ms",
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

    fn offered() -> SharpStart {
        let mut s = SharpStart::new(Time(0));
        assert!(s.armed() && s.train_left().is_none());
        s.offer(1, 3, 3_600, 180_000, First::Half);
        for i in 0..3 {
            assert_eq!(s.train_left().unwrap().1 + usize::try_from(i).unwrap(), 3);
            s.on_sent(&sent(i, 0), Some(1));
        }
        assert!(s.train_left().is_none() && s.pace_bps().is_none());
        s
    }

    fn streaming() -> SharpStart {
        let mut s = offered();
        let r = s.on_verdict(Time(200_000), true, 5_000_000).unwrap();
        assert!(r.verdict == Verdict::Confirmed && s.granted() && s.holds_probe());
        assert_eq!(s.on_tick(Time(1_199_999)), None);
        assert_eq!(
            s.clone().on_tick(Time(1_200_000)).unwrap().verdict,
            Verdict::TimedOut,
            "编不出来也有时限"
        );
        s.begin(Time(210_000), 1, 227_000);
        assert_eq!(s.pace_bps(), Some(6_250_000));
        s
    }

    #[test]
    fn a_plain_train_only_measures_and_never_holds_anything_back() {
        let started = || {
            let mut s = SharpStart::train_only(Time(0));
            s.offer(1, 90, 108_000, 40_000, First::Plain);
            for i in 0..TRAIN {
                s.on_sent(&sent(i, 0), Some(1));
            }
            s
        };
        let mut s = started();
        assert!(s.on_operation(Time(5_000)).is_none(), "没有清晰帧可让");
        assert!(!s.before_sharp() && s.rehearsal() == Rehearsal::Discard);
        let arrived: Vec<_> = (0..TRAIN)
            .map(|i| PacketResult {
                sent: sent(i, 0),
                recv_time: Some(Time(20_000 + u64::from(i) * 960)),
            })
            .collect();
        let (bps, _, _) = s.take_train(Time(45_000), &arrived).unwrap();
        assert_eq!(bps, 10_000_000);
        assert!(!s.holds_probe() && s.on_tick(Time(9_000_000)).is_none());
        // 首帧确认了还没量出来：不挡下一帧，到时间就算了
        let mut s = started();
        s.on_offer_settled(Time(50_000), 1, true);
        assert!(!s.blocks_next());
        assert!(!s.holds_probe(), "不再挡着起步探测");
        let r = s.on_tick(Time(50_000)).unwrap();
        assert!(r.verdict == Verdict::TimedOut && r.link.is_none());
        // 包太少，量不出来：一开始就不占着
        let mut s = SharpStart::train_only(Time(0));
        s.offer(1, TRAIN - 1, 8_000, 40_000, First::Plain);
        assert!(!s.holds_probe() && s.train_left().is_none());
        // 一个回音都没有：往返加时限
        assert!(started().on_tick(Time(539_999)).is_none());
        assert!(started().on_tick(Time(540_000)).is_some());
    }

    #[test]
    fn the_receivers_verdict_is_final_and_only_heard_once() {
        let mut s = offered();
        let r = s.on_verdict(Time(200_000), false, 900_000).unwrap();
        assert_eq!(r.verdict, Verdict::Refuted);
        assert_eq!(r.link, Some((900_000, MIN_SPAN_US)));
        let mut s = streaming();
        assert_eq!(s.on_verdict(Time(220_000), false, 900_000), None);
        assert!(s.owns(1));
    }

    #[test]
    fn silence_ends_the_offer_after_a_round_trip_or_soon_after_the_ack() {
        let mut s = offered();
        assert_eq!(s.on_tick(Time(679_999)), None);
        assert_eq!(s.on_tick(Time(680_000)).unwrap().verdict, Verdict::TimedOut);
        let mut s = offered();
        s.on_offer_settled(Time(190_000), 1, true);
        assert!(s.blocks_next());
        assert_eq!(s.on_tick(Time(234_999)), None);
        assert_eq!(s.on_tick(Time(235_000)).unwrap().verdict, Verdict::TimedOut);
    }

    #[test]
    fn a_collapse_while_streaming_gives_up_but_a_short_rest_is_finished() {
        let mut s = streaming();
        let slow: Vec<_> = (0..10u32)
            .map(|i| PacketResult {
                sent: sent(20 + i, 210_000 + u64::from(i) * 1_500),
                recv_time: Some(Time(7_300_000 + u64::from(i) * 20_000)),
            })
            .collect();
        let r = s.on_report(Time(420_000), &slow).unwrap();
        assert_eq!(r.verdict, Verdict::Refuted);
        let mut s = streaming();
        s.arrived = s.total - 5_000;
        assert_eq!(s.on_tick(Time(1_250_000)), None);
        assert_eq!(
            s.on_tick(Time(1_490_000)).unwrap().verdict,
            Verdict::TimedOut
        );
    }

    /// 到达中间断了 250 毫秒，前后都很快：不当成链路只有几百 kbps。匀速慢的照旧认得出来。
    #[test]
    fn a_pause_in_arrivals_is_not_a_slow_link() {
        let run = |at: fn(u64) -> u64| {
            let mut s = streaming();
            let results: Vec<_> = (0..10u32)
                .map(|i| PacketResult {
                    sent: sent(20 + i, 210_000 + u64::from(i) * 1_500),
                    recv_time: Some(Time(400_000 + at(u64::from(i)))),
                })
                .collect();
            let verdict = s.on_report(Time(700_000), &results).map(|r| r.verdict);
            (verdict, s.pace_bps())
        };
        // 收发一样快，节奏照样往上加，和没停过一样
        let steady = run(|i| i * 1_500);
        assert!(
            steady.0.is_none() && steady.1 > Some(6_250_000),
            "{steady:?}"
        );
        let paused = run(|i| i * 1_500 + if i >= 5 { 250_000 } else { 0 });
        assert!(paused.0.is_none() && paused.1 >= steady.1, "{paused:?}");
        assert_eq!(run(|i| i * 28_000).0, Some(Verdict::Refuted));
    }

    /// 中间丢了一段包，收发两侧都空着：那一段算在内，不当成停了一下。
    #[test]
    fn a_hole_left_by_lost_packets_is_not_a_pause() {
        let packets: Vec<_> = (0..8u64)
            .map(|i| {
                let hole = if i >= 4 { 10_000 } else { 0 };
                let at = i * 1_500 + hole;
                (Time(at), Time(30_000 + at + hole / 4), SIZE)
            })
            .collect();
        let span = Span::of(packets.iter());
        assert_eq!(span.without_stall(packets.iter()).recv_us, span.recv_us);
    }

    #[test]
    fn an_operation_yields_unless_the_rest_leaves_soon() {
        assert_eq!(
            offered().on_operation(Time(1)).unwrap().verdict,
            Verdict::Aborted
        );
        let mut s = streaming();
        assert!(s.on_operation(Time(220_000)).is_some());
        s.sent = s.total - 10_000;
        assert_eq!(s.on_operation(Time(220_000)), None);
        s.finish();
        s.sent = 0;
        assert_eq!(s.on_operation(Time(220_000)), None);
    }

    #[test]
    fn an_operation_gets_the_measured_rate_only_on_a_brisk_link() {
        for (rate, link) in [(20_000_000, true), (5_000_000, false)] {
            let mut s = offered();
            s.expect(226_000);
            s.train_bps = rate;
            assert_eq!(s.on_operation(Time(1)).unwrap().link, None, "还没结论");
            s.state = State::Granted { rate };
            let ruling = s.on_operation(Time(1)).unwrap();
            assert_eq!(ruling.link.map(|l| l.0), link.then_some(rate));
        }
    }

    fn arrivals(from: u32, n: u32, sent_gap: u64, recv: u64, recv_gap: u64) -> Vec<PacketResult> {
        (from..from + n)
            .map(|i| PacketResult {
                sent: sent(i, u64::from(i) * sent_gap),
                recv_time: Some(Time(recv + u64::from(i) * recv_gap)),
            })
            .collect()
    }

    #[test]
    fn a_native_first_key_is_measured_by_its_first_packets() {
        for (first, holds) in [(First::Native, true), (First::Sharp, false)] {
            let mut s = SharpStart::new(Time(0));
            s.offer(1, 90, 108_000, 10_000, first);
            for i in 0..TRAIN {
                assert!(s.train_left().is_some());
                s.on_sent(&sent(i, 0), Some(1));
            }
            assert!(s.train_left().is_none(), "其余的照常匀速");
            // 前一半先报告：不够，也不知道后面的到没到
            let half = arrivals(0, 4, 0, 7_000_000, 600);
            assert!(s.take_train(Time(15_000), &half).is_none());
            let rest = arrivals(4, 4, 0, 7_000_000, 600);
            let (bps, _, text) = s.take_train(Time(20_000), &rest).unwrap();
            assert_eq!(bps, 16_000_000, "{text}");
            assert!(s.take_train(Time(21_000), &rest).is_none(), "只量一次");
            assert_eq!(s.holds_probe(), holds);
        }
    }

    #[test]
    fn a_native_key_on_a_narrow_link_waits_for_its_own_transfer() {
        let mut s = SharpStart::new(Time(0));
        s.offer(1, 90, 108_000, 10_000, First::Native);
        for i in 0..TRAIN {
            s.on_sent(&sent(i, 0), Some(1));
        }
        let train = arrivals(0, 16, 0, 7_000_000, 9_600);
        let (bps, _, _) = s.take_train(Time(160_000), &train).unwrap();
        assert_eq!(bps, 1_000_000);
        // 传输 864 ms 加往返和 500 ms
        assert_eq!(s.on_tick(Time(1_373_000)), None);
        assert!(s.on_tick(Time(1_374_000)).is_some());
        // 结论来了不再交第二次速率
        let mut s = SharpStart::new(Time(0));
        s.offer(1, 90, 108_000, 10_000, First::Native);
        (0..16).for_each(|i| s.on_sent(&sent(i, 0), Some(1)));
        s.take_train(Time(160_000), &train).unwrap();
        let r = s.on_verdict(Time(900_000), false, 1_000_000).unwrap();
        assert_eq!(r.link, None);
    }

    #[test]
    fn delivery_uses_the_slower_side_and_falls_back_to_the_train() {
        let mut s = streaming();
        assert_eq!(s.delivered_bps(), 5_000_000);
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
