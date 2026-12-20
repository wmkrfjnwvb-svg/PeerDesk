//! 带宽估计的接口和接收端测量。
//!
//! 设计依据见 `docs/research/README.md` 第 3 节和 `docs/research/A-transport.md`。分两半：
//!
//! **接收端测量**（[`ReceiverMetrics`]），随反馈发回（[`Extension`]）：
//! - **延迟趋势**：按帧把包分组（一帧的包是连续发出的），算相邻两组“到达间隔 − 发送间隔”，
//!   累加后对时间做线性回归，斜率为正说明排队在增长。这是 WebRTC 趋势线估计的做法。
//! - **包串速率**：一帧的包背靠背发出，到达端测“字节 ÷ 首尾到达间隔”，就是瓶颈带宽的估计。
//!
//! 产品的码率控制只有一个：frame-v1（[`crate::framecc`]，靠到达报告，不用这里的接收端测量）。
//! 这里的接收端测量和 [`Extension`] 是线上格式（老对端、没有到达报告时的反馈），所以留着。
//!
//! **发送端决策**（[`RateEstimator`]）：以后的 AI 模型也实现它，在同一套端到端测试里和 frame-v1 比较。

use crate::adaptive::{Feedback, Profile};
use crate::cc::report::{PacketResult, SentPacket};
use crate::error::Error;
use crate::time::Time;
use crate::wire::{Reader, Writer};

/// 趋势线回归用的最近分组数。
const TREND_WINDOW: usize = 20;
/// 累加延迟的平滑系数（千分比）。
const SMOOTHING_PERMILLE: i64 = 900;
/// 至少这么多个包的帧才用来测包串速率：包太少时间隔太短，测不准。
const MIN_TRAIN_PACKETS: u32 = 3;
/// 包串首尾到达间隔至少这么久（微秒）才算数。接收端是应用读数据报时打的时间戳，程序忙一下、几十个包
/// 就一次读走，间隔几乎是 0（2026-11-26 用户日志：30 Mbps 的 Wi-Fi 测出 3 420 173 kbps，码率被直接拉到上限）。
/// 1 ms 时一帧 37 个包（44 KB）还能测到约 350 Mbps，足够办公场景。
const MIN_TRAIN_SPAN_US: u64 = 1_000;
/// 探测组还没收完时先报告的结果，首尾间隔至少这么久（微秒）：太短的一段被批量读包压扁就测不准
/// （按速率匀速发的组按发送间隔算，只会说“链路至少有目标速率”）。收完的组按 [`MIN_TRAIN_SPAN_US`]。
const MIN_PARTIAL_PROBE_SPAN_US: u64 = 10_000;
/// 探测组还没收完时先报告，至少要这么多个包：包少时延迟回归被抖动带偏（仿真 20 ms 抖动、5 个包时
/// 30 Mbps 的链路只测出 2.5 Mbps）。
const MIN_PARTIAL_PROBE_PACKETS: u32 = 10;

/// 接收端随反馈发回的扩展测量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Extension {
    /// 延迟趋势：回归斜率 × 分组数 × 4，单位 0.1 毫秒（与 WebRTC 的“修正趋势”同量纲，便于用它的门限）。
    pub trend_tenth_ms: i32,
    /// 参与回归的分组数。
    pub groups: u16,
    /// 这段时间里测到的最大包串速率（字节每秒），0 表示没有测到。
    pub train_bytes_per_s: u32,
}

impl Extension {
    /// 编码后的长度。
    pub const LEN: usize = 10;

    /// 编码。
    pub fn encode(&self, w: &mut Writer) {
        w.u32(u32::from_ne_bytes(self.trend_tenth_ms.to_ne_bytes()))
            .u16(self.groups)
            .u32(self.train_bytes_per_s);
    }

    /// 解码。
    pub fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            trend_tenth_ms: i32::from_ne_bytes(r.u32()?.to_ne_bytes()),
            groups: r.u16()?,
            train_bytes_per_s: r.u32()?,
        })
    }
}

/// 接收端对一组探测的测量结果，带组号随反馈带回（对端支持 [`crate::proto::Caps::PROBE_ID`] 时）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeReport {
    /// 组号。
    pub id: u32,
    /// 测得的速率（字节每秒）；0 表示测不出（包太少）。
    pub bytes_per_s: u32,
    /// 这一组收到了几个包。
    pub packets: u16,
    /// 这一组收完了（收齐，或者再没有包来）；`false` 是收到一半时先报的。
    pub done: bool,
}

impl ProbeReport {
    /// 编码后的长度。
    pub const LEN: usize = 11;

    /// 编码。
    pub fn encode(&self, w: &mut Writer) {
        w.u32(self.id)
            .u32(self.bytes_per_s)
            .u16(self.packets)
            .u8(u8::from(self.done));
    }

    /// 解码。
    pub fn decode(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            id: r.u32()?,
            bytes_per_s: r.u32()?,
            packets: r.u16()?,
            done: r.u8()? != 0,
        })
    }
}

/// 一组包（一帧）的发送和到达时间。
#[derive(Debug, Clone, Copy)]
struct Group {
    frame: u32,
    first_send: Time,
    last_send: Time,
    first_arrival: Time,
    last_arrival: Time,
    packets: u32,
    bytes: u64,
}

/// 正在收的一个探测组。
#[derive(Debug, Clone, Copy)]
struct ProbeGroup {
    id: u32,
    first_send: Time,
    last_send: Time,
    first_arrival: Time,
    last_arrival: Time,
    packets: u32,
    bytes: u64,
    /// 逐包单程延迟对发送时刻的回归累加：x = 发送时刻、d = 到达 − 发送（都相对这一组第一个收到的包，微秒）。
    /// [包数, Σx, Σd, Σx², Σxd]。
    sums: [i128; 5],
    /// 回归的原点：这一组第一个收到的包的发送、到达时刻（之后不变；`first_send` 会被更早发出的乱序包改小）。
    origin: (Time, Time),
}

impl ProbeGroup {
    fn new(id: u32, now: Time, send_time: Time, bytes: u64) -> Self {
        Self {
            id,
            first_send: send_time,
            last_send: send_time,
            first_arrival: now,
            last_arrival: now,
            packets: 1,
            bytes,
            sums: [1, 0, 0, 0, 0],
            origin: (send_time, now),
        }
    }

    fn add(&mut self, now: Time, send_time: Time, bytes: u64) {
        let signed = |t: Time| i128::from(t.micros());
        let x = signed(send_time) - signed(self.origin.0);
        let d = signed(now) - signed(self.origin.1) - x;
        let [n, sx, sd, sxx, sxd] = self.sums;
        self.sums = [n + 1, sx + x, sd + d, sxx + x * x, sxd + x * d];
        self.last_arrival = now;
        self.first_send = self.first_send.min(send_time);
        self.last_send = self.last_send.max(send_time);
        self.packets = self.packets.saturating_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// 测得的速率（字节每秒）。
    ///
    /// 按速率匀速发出的组（发送跨度够长）：发送速率 ÷（1 + 延迟随发送时刻上涨的斜率）。链路撑得住，排队
    /// 不涨，就是发送速率；撑不住，每发 1 秒排队多涨 s 秒，链路能力 = 发送速率 ÷（1 + s）。斜率用全组所有包
    /// 回归，随机抖动、接收端一次读走一批包都被平均掉。只按首尾到达间隔算时，30 ms 的组碰上 20 ms 的 Wi-Fi
    /// 抖动就只测出六成（仿真 30 Mbps 的链路测出 8.9 Mbps）。
    /// 突发发出的（帧的包、发送跨度太短）：首包到达之后的字节 ÷ 首尾间隔（见 [`ReceiverMetrics::train`]）。
    fn rate(&self) -> Option<u64> {
        if self.packets < MIN_TRAIN_PACKETS {
            return None;
        }
        let send_span = self.last_send.since(self.first_send);
        let after_first =
            self.bytes.saturating_mul(u64::from(self.packets - 1)) / u64::from(self.packets);
        if send_span < MIN_TRAIN_SPAN_US {
            let span = self.last_arrival.since(self.first_arrival).max(send_span);
            return (span >= MIN_TRAIN_SPAN_US)
                .then(|| after_first.saturating_mul(1_000_000) / span);
        }
        let send_rate = after_first.saturating_mul(1_000_000) / send_span;
        let [n, sx, sd, sxx, sxd] = self.sums;
        let den = n * sxx - sx * sx;
        let growth_ppm = if den > 0 {
            ((n * sxd - sx * sd) * 1_000_000 / den).max(0)
        } else {
            0
        };
        let growth = u64::try_from(growth_ppm).unwrap_or(u64::MAX);
        Some(send_rate.saturating_mul(1_000_000) / growth.saturating_add(1_000_000))
    }
}

/// 接收端测量：延迟趋势和包串速率。
#[derive(Debug, Clone, Default)]
pub struct ReceiverMetrics {
    current: Option<Group>,
    previous: Option<Group>,
    /// 累加的延迟变化（微秒）和它的平滑值。
    accumulated: i64,
    smoothed: i64,
    /// 回归用的点：(到达时间毫秒, 平滑后的累加延迟微秒)。
    points: Vec<(i64, i64)>,
    max_train: u32,
    /// 正在收的探测组（探测的填充包，见 [`crate::proto::Caps::PROBE_TRAIN`]）。
    probe: Option<ProbeGroup>,
    /// 这一组报告过结果时有几个包（结束时包数没变就不重复报告）。
    probe_reported: u32,
    /// 上次报告时这一组有几个包，和之后连着几次报告都没有新包（连着两次就结束这一组）。
    probe_seen: u32,
    probe_quiet: u32,
    /// 最近一组探测带组号的结果，等下一份反馈带走（见 [`Self::take_probe_report`]）。
    probe_report: Option<ProbeReport>,
}

impl ReceiverMetrics {
    /// 创建。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            current: None,
            previous: None,
            accumulated: 0,
            smoothed: 0,
            points: Vec::new(),
            max_train: 0,
            probe: None,
            probe_reported: 0,
            probe_seen: 0,
            probe_quiet: 0,
            probe_report: None,
        }
    }

    /// 取走最近一组探测带组号的结果（没有新结果时为 `None`）。在 [`Self::report`] 之后调用。
    pub const fn take_probe_report(&mut self) -> Option<ProbeReport> {
        self.probe_report.take()
    }

    fn tag_probe(&mut self, g: &ProbeGroup, done: bool) {
        self.probe_report = Some(ProbeReport {
            id: g.id,
            bytes_per_s: u32::try_from(g.rate().unwrap_or(0)).unwrap_or(u32::MAX),
            packets: u16::try_from(g.packets).unwrap_or(u16::MAX),
            done,
        });
    }

    /// 收到属于 `frame` 的一个数据报。`send_time` 是发送端打的时间戳。
    pub fn on_packet(&mut self, now: Time, send_time: Time, frame: u32, bytes: usize) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        // 旧帧的包（重传的分片）不算：它带着新的发送时间，却属于早就测过的那一组，
        // 混进来会让“到达间隔 − 发送间隔”出现很大的假负值，趋势线被带偏。
        let newest = self
            .current
            .map(|g| g.frame)
            .or(self.previous.map(|g| g.frame));
        if newest.is_some_and(|f| frame < f) {
            return;
        }
        match self.current.as_mut() {
            Some(g) if g.frame == frame => {
                g.last_arrival = now;
                g.first_send = g.first_send.min(send_time);
                g.last_send = g.last_send.max(send_time);
                g.packets = g.packets.saturating_add(1);
                g.bytes = g.bytes.saturating_add(bytes);
                return;
            }
            Some(_) | None => {}
        }
        // 新的一组：上一组结束了。
        if let Some(done) = self.current.take() {
            self.finish(done);
        }
        self.current = Some(Group {
            frame,
            first_send: send_time,
            last_send: send_time,
            first_arrival: now,
            last_arrival: now,
            packets: 1,
            bytes,
        });
    }

    /// 收到探测组 `id` 的一个填充包（`send_time` 是发送端打的时间戳，`total` 是这一组一共几个包，0 表示不知道）。
    /// 探测包不进延迟趋势，只用来测包串速率。收齐了马上结算（不等之后的报告里没有新包：控制端静止时 1 秒才报一次，
    /// 结果要晚 2 秒）。
    pub fn on_probe(&mut self, now: Time, send_time: Time, id: u32, total: u32, bytes: usize) {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        match self.probe.as_mut() {
            Some(g) if g.id == id => g.add(now, send_time, bytes),
            Some(_) | None => {
                self.finish_probe();
                self.probe = Some(ProbeGroup::new(id, now, send_time, bytes));
            }
        }
        if total > 0 && self.probe.is_some_and(|g| g.packets >= total) {
            self.finish_probe();
        }
    }

    /// 结算正在收的探测组（先报告过同样多的包就不重复报告）。
    fn finish_probe(&mut self) {
        let done = self.probe.take();
        if let Some(g) = done {
            self.tag_probe(&g, true);
        }
        if let Some(rate) = done
            .filter(|g| g.packets != self.probe_reported)
            .and_then(|g| g.rate())
        {
            self.note_train(rate);
        }
        self.probe_reported = 0;
        self.probe_seen = 0;
        self.probe_quiet = 0;
    }

    /// 报告时：探测组不用等整组收完（窄带上一组要传一两百毫秒，反馈每几十毫秒一次），包够多、时间够长就先
    /// 报告，组留着、后面的包接着累计；连着两次报告都没有新包进来（窄带上两个包之间可能隔一次报告），这一组
    /// 就结束了，报告最终结果。
    fn report_probe(&mut self) {
        let Some(g) = self.probe else {
            return;
        };
        if g.packets == self.probe_seen {
            self.probe_quiet = self.probe_quiet.saturating_add(1);
            if self.probe_quiet >= 2 {
                self.finish_probe();
            }
            return;
        }
        self.probe_seen = g.packets;
        self.probe_quiet = 0;
        if g.packets >= MIN_PARTIAL_PROBE_PACKETS
            && g.last_arrival.since(g.first_arrival) >= MIN_PARTIAL_PROBE_SPAN_US
        {
            if let Some(rate) = g.rate() {
                self.note_train(rate);
                self.probe_reported = g.packets;
                self.tag_probe(&g, false);
            }
        }
    }

    /// 包串速率：首包到达之后的字节 ÷ 首尾间隔。间隔取到达和发送（`send_span`）里长的：瓶颈只会把包拉开，
    /// 到达比发送还挤只能是接收端一次读走了一批（或者无线把一批包聚合着送来），那段到达间隔不可信。
    /// 按速率匀速发的探测组因此测不出比发送速率更高的值（照 WebRTC `probe_bitrate_estimator` 取发送、到达速率小的）。
    fn train(&mut self, first: Time, last: Time, send_span: u64, packets: u32, bytes: u64) {
        let span = last.since(first).max(send_span);
        if packets >= MIN_TRAIN_PACKETS && span >= MIN_TRAIN_SPAN_US {
            let after_first = bytes.saturating_mul(u64::from(packets - 1)) / u64::from(packets);
            self.note_train(after_first.saturating_mul(1_000_000) / span);
        }
    }

    /// 记下一个包串速率（字节每秒）：这段时间报告最高的。
    fn note_train(&mut self, rate: u64) {
        self.max_train = self.max_train.max(u32::try_from(rate).unwrap_or(u32::MAX));
    }

    fn finish(&mut self, g: Group) {
        self.train(
            g.first_arrival,
            g.last_arrival,
            g.last_send.since(g.first_send),
            g.packets,
            g.bytes,
        );
        // 延迟趋势：和上一组比较。
        if let Some(prev) = self.previous {
            let signed = |t: Time| i64::try_from(t.micros()).unwrap_or(i64::MAX);
            let arrival_delta = signed(g.last_arrival) - signed(prev.last_arrival);
            let send_delta = signed(g.last_send) - signed(prev.last_send);
            self.accumulated += arrival_delta - send_delta;
            self.smoothed = (SMOOTHING_PERMILLE * self.smoothed
                + (1000 - SMOOTHING_PERMILLE) * self.accumulated)
                / 1000;
            let t_ms = i64::try_from(g.last_arrival.micros() / 1000).unwrap_or(i64::MAX);
            self.points.push((t_ms, self.smoothed));
            if self.points.len() > TREND_WINDOW {
                self.points.remove(0);
            }
        }
        self.previous = Some(g);
    }

    /// 生成这段时间的扩展测量，并开始下一段（包串速率清零，趋势线保留）。
    pub fn report(&mut self) -> Extension {
        self.report_probe();
        let slope_milli = slope_per_mille(&self.points);
        let n = i64::try_from(self.points.len()).unwrap_or(0);
        // 修正趋势 = 斜率 × 分组数（上限 60）× 4，单位毫秒（WebRTC 的定义，斜率无量纲）。
        // 这里斜率是 微秒/毫秒 再 ×1000，即无量纲斜率 ×10⁶；换成 0.1 毫秒要再除以 10⁵。
        let trend = slope_milli * n.min(60) * 4 / 100_000;
        let ext = Extension {
            trend_tenth_ms: i32::try_from(trend).unwrap_or(if trend > 0 {
                i32::MAX
            } else {
                i32::MIN
            }),
            groups: u16::try_from(self.points.len()).unwrap_or(u16::MAX),
            train_bytes_per_s: self.max_train,
        };
        self.max_train = 0;
        ext
    }
}

/// 最小二乘斜率 ×1000（y 的单位每 x 的单位，再乘 1000）。点少于 2 个或 x 全相同时为 0。
fn slope_per_mille(points: &[(i64, i64)]) -> i64 {
    let n = i64::try_from(points.len()).unwrap_or(0);
    if n < 2 {
        return 0;
    }
    let (sx, sy) = points
        .iter()
        .fold((0i64, 0i64), |(a, b), (x, y)| (a + x, b + y));
    let (mx, my) = (sx / n, sy / n);
    let (num, den) = points.iter().fold((0i64, 0i64), |(num, den), (x, y)| {
        let dx = x - mx;
        (num + dx * (y - my), den + dx * dx)
    });
    if den == 0 {
        return 0;
    }
    num.saturating_mul(1000) / den
}

/// 发送端看到的一次反馈及其上下文。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    /// 基本反馈。
    pub feedback: Feedback,
    /// 扩展测量（对端旧版本没有时为默认值）。
    pub ext: Extension,
    /// 当前的往返时间估计（微秒）。
    pub rtt_us: u64,
    /// 还没确认的字节数。
    pub in_flight: u64,
    /// 发送量现在是被谁限制的（发送端按原因判，见 [`SendLimit`]）。只进诊断记录，frame-v1 不看它。
    pub limit: SendLimit,
}

/// 发送量被网络限制的原因（发送端记下最近一次，见 [`crate::media::MediaSender`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetCause {
    /// 不知道（老的调用方不报原因）：一律当成网络受限，行为和没有状态机时一样。
    #[default]
    Unknown,
    /// 会话刚开始，还没观察够。
    Start,
    /// 该编帧时被拦下：在途数据满了，或者节奏器里上一帧还没发完。
    FrameBlocked,
    /// 关键帧还没确认，之后的帧先不发。
    KeyPending,
    /// 编出的帧用掉了预算的八成以上：编码器是被码率卡着的。
    FrameNearBudget,
    /// 内容装不进预算，帧率在降档。
    FpsReduced,
    /// 编码分辨率低于原尺寸。
    ScaleReduced,
    /// 重传被额度截断：有要补的分片这一轮没发出去。
    ResendCapped,
    /// 硬件编码器的码控把帧丢了：预算放不下一帧。有东西要发、是码率不让发。
    EncoderDropped,
    /// 发出的量接近码率（预算桶没有判成受限）。
    UsingRate,
}

impl NetCause {
    /// 写进日志的说明。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Unknown => "发送端没报原因",
            Self::Start => "会话刚开始",
            Self::FrameBlocked => "该编帧时在途数据满了或上一帧没发完",
            Self::KeyPending => "关键帧还没确认",
            Self::FrameNearBudget => "编出的帧用掉了预算的八成以上",
            Self::FpsReduced => "内容装不进预算，帧率在降档",
            Self::ScaleReduced => "编码分辨率低于原尺寸",
            Self::ResendCapped => "重传被额度截断",
            Self::EncoderDropped => "编码器因为预算放不下把帧丢了",
            Self::UsingRate => "发出的量接近码率",
        }
    }
}

/// 发送量是被谁限制的。**按原因判，不按“发出量 ÷ 码率”判**：发出量本身被拥塞信号节流（每帧预算随排队缩小、
/// 在途满了整帧不发），越拥塞发出量占码率的比例越低；按比例判会把真拥塞判成“没用满”。
/// 2026-11-26 实测，1 Mbps 链路上排队超过 30 ms 的反馈里 44% 发出量低于码率的 60%、35% 低于 25%，
/// 按比例放宽拥塞判断的五个版本窄带卡顿都变多（`docs/research/L-framework.md` 6.5、6.6）。
/// BBR / Linux 的定义也是按原因：没有数据要发、没被拥塞窗口拦着、丢的都重传了，才算应用受限。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendLimit {
    /// 网络受限：最近有网络这边的原因在限制发送量。
    Network(NetCause),
    /// 应用受限：一段时间里没有任何网络受限的原因，发出的量也明显少于码率——发送端只是没那么多要发。
    App,
}

impl Default for SendLimit {
    fn default() -> Self {
        Self::Network(NetCause::Unknown)
    }
}

/// 码率控制所处的状态。状态机是已经删掉的 classic-v1 的；frame-v1 没有显式状态机，发送端一律报告
/// [`RateState::Tracking`]（[`crate::media::MediaSender::rate_state`]）。类型留着：会话记录的格式里有这一列
/// （老版本录的记录里有别的状态），量尺的状态占比也还在读它。下一步连同记录格式一起处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RateState {
    /// 起步：会话开头的探测还没出结论。
    Startup,
    /// 跟踪：发送量被网络限制，按拥塞信号降、按送达速率升。
    #[default]
    Tracking,
    /// 排空（跟踪）：网络受限时刚降过码率，等队列排掉。只是标记：升降规则和跟踪完全相同（不变量 I3）。
    Drain,
    /// 排空（应用受限）：应用受限时降过码率，等队列排掉；不升，一个往返内不再降。
    DrainApp,
    /// 应用受限：发送端没那么多要发，送达速率不代表链路能力。
    AppLimited,
    /// 核实：应用受限时降过码率，等探测结论。
    Verify,
}

impl RateState {
    /// 全部状态，按固定顺序（统计表的列顺序）。
    pub const ALL: [Self; 6] = [
        Self::Startup,
        Self::Tracking,
        Self::Drain,
        Self::DrainApp,
        Self::AppLimited,
        Self::Verify,
    ];

    /// 名字（日志和报告用）。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Startup => "起步",
            Self::Tracking => "跟踪",
            Self::Drain => "排空（跟踪）",
            Self::DrainApp => "排空（应用受限）",
            Self::AppLimited => "应用受限",
            Self::Verify => "核实",
        }
    }

    /// 在 [`RateState::ALL`] 里的下标。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Startup => 0,
            Self::Tracking => 1,
            Self::Drain => 2,
            Self::DrainApp => 3,
            Self::AppLimited => 4,
            Self::Verify => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeVerdict {
    /// 证实：链路承载得了目标速率（结果 ≥ 目标的七成），码率按结果升。
    Confirmed,
    /// 否定：链路承载不了，记下测得的容量，码率不升。
    Denied,
    /// 超时：结论未知。
    TimedOut,
    /// 中止。
    Aborted,
}

impl ProbeVerdict {
    /// 全部结论，按固定顺序（统计用）。
    pub const ALL: [Self; 4] = [Self::Confirmed, Self::Denied, Self::TimedOut, Self::Aborted];

    /// 名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Confirmed => "证实",
            Self::Denied => "否定",
            Self::TimedOut => "超时",
            Self::Aborted => "中止",
        }
    }

    /// 在 [`ProbeVerdict::ALL`] 里的下标。
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Confirmed => 0,
            Self::Denied => 1,
            Self::TimedOut => 2,
            Self::Aborted => 3,
        }
    }
}

/// 一帧（或一个探测组）测完的记录：码率控制把它的包和到达报告对账之后产生，不管有没有被用作样本。
/// 只供会话记录（[`crate::record::Measure`]）观察用，不参与任何决定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMeasure {
    /// 对账完成的时刻（发送端时钟）。
    pub at: Time,
    /// 探测组（`true`）还是画面帧（`false`）。
    pub probe: bool,
    /// 帧号或探测组号。
    pub id: u32,
    /// 发出的包数。
    pub sent: u32,
    /// 到达的包数。
    pub arrived: u32,
    /// 报告里没到的包数。
    pub lost: u32,
    /// 发出的字节数（每个包含包头）。
    pub bytes: u64,
    /// 第一个、最后一个包交给 QUIC 的时刻（发送端时钟）。
    pub first_send: Option<Time>,
    /// 见 `first_send`。
    pub last_send: Option<Time>,
    /// 第一个、最后一个到达的包的到达时刻（接收端时钟，原样）。
    pub first_recv: Option<Time>,
    /// 见 `first_recv`。
    pub last_recv: Option<Time>,
    /// 第一批原片实际出队时的节奏上限（bit/s）。探测和无批次信息的交网为 None。
    pub dispatch_bps: Option<u64>,
    /// 首片交网后选出的试发上限（字节/秒）。只用于调速，不是发送实测。
    pub trial_limit_bytes_per_s: Option<u64>,
    /// 已到达字节在这些包的本地发送跨度上的速率。跨度不足时未知。
    pub matched_send_bps: Option<u64>,
    /// 本次实际发布的原片证据，可能只有接收侧速率。与调速选用的值分别记录。
    pub observation: Option<FrameObservation>,
    /// 对账时的路径抖动（微秒）。
    pub jitter_us: u64,
    /// 结论。
    pub verdict: crate::record::MeasureVerdict,
    /// 控制器采用的值（比特每秒），未采用时为收包速率。是否有独立证据见 observation。
    pub sample_bps: u64,
    /// 被拉长了多少（微秒）。
    pub stretch_us: u64,
    /// 处理之前的容量估计（比特每秒）。
    pub capacity_before_bps: u64,
    /// 处理之后的容量估计（比特每秒）。
    pub capacity_after_bps: u64,
    /// 处理之后的码率（比特每秒）。
    pub rate_after_bps: u64,
}

/// policy年龄窗口内的历史已完成服务观测；不是当前容量硬保证或另一套容量估计。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosedService {
    /// 事实所属的画面或探测组；两个序号域不混用。
    pub source: ServiceSource,
    /// 已确认到达的原包线字节，包含第一个；不含lost/parity/RTX/重复。
    pub arrived_bytes: u64,
    /// 同一组最早实际发送时刻，作为保守本地窗口起点。
    pub first_send: Time,
    /// 已确认到达的原包中，最后实际发送的本地时刻；未确认发送不能刷新年龄。
    pub last_arrived_send: Time,
    /// 只有本份报告确实新增arrived原包才更新的本地可用时刻。
    pub available_at: Time,
    /// 已确认原包最后的对端接收时刻；仅用于同一对端时钟域内排序。
    pub last_recv: Time,
}

impl ClosedService {
    /// 只算已经确认的原包，分母保留排队、往返和等待报告的完整本地窗口。
    /// 使用宽整数，历史服务的选择顺序和预算读取共用同一精度。
    pub(crate) fn delivered_bps(self) -> u128 {
        let elapsed = self.available_at.since(self.first_send).max(1);
        u128::from(self.arrived_bytes) * 8_000_000 / u128::from(elapsed)
    }
}

/// 画面与探测组分别拥有原始包身份。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceSource {
    /// 原始画面分片。
    Frame(u32),
    /// 探测组。
    Probe(u32),
}

/// 已采纳的原片观测。只有独立收发窗口才能给出容量或下界。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameEvidence {
    /// 收包明显慢于发包，采纳的是收包速率。
    Capacity,
    /// 原片全到且本地发送跨度可测。H.264 在计算下界时计入既有路径抖动。
    LowerBound,
    /// 降速时只有接收跨度。可核对另一帧的交付，不能单独证明可用容量。
    ReceiverOnly,
    /// 试发时本地跨度不足或只有部分原片到达。只记录接收侧的速率。
    Unconfirmed,
}

impl FrameEvidence {
    /// 只有独立的收发测量才能为媒体预算提供速率证据。
    #[must_use]
    pub const fn independent(self) -> bool {
        match self {
            Self::Capacity | Self::LowerBound => true,
            Self::ReceiverOnly | Self::Unconfirmed => false,
        }
    }
}

/// 一条采纳事实。报告和交网用发送端本地时钟，速率未做平滑或利用率折扣。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameObservation {
    /// 原始画面帧号，不含探测或补发。
    pub frame: u32,
    /// 已确认原片的最晚交网时刻。
    pub sent_at: Time,
    /// 首次可以使用该测量的本地时刻。
    pub available_at: Time,
    /// 这条证据支持的速率（比特每秒）。调速取值另见 [`FrameMeasure::sample_bps`]。
    pub bps: u64,
    /// 证据的性质。
    pub kind: FrameEvidence,
}

impl FrameObservation {
    /// 反馈只决定何时可见，不能把等待反馈的时间加到有效期上。
    pub(crate) fn valid_at(self, now: Time, age: u64) -> bool {
        self.sent_at <= self.available_at
            && self.available_at <= now
            && now.since(self.sent_at) <= age
    }
}

/// 采集时已经知道的画面变化和码率证据，后到的回报不能改变这一帧的上下文。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrameInput {
    #[default]
    Other,
    Changed,
    ChangedAfterExpiry,
}

/// 码率估计器：产品只有 [`EstimatorKind::FrameV1`]；以后的 AI 模型也实现它，在同一套端到端测试里和它比较。
pub trait RateEstimator: Send + std::fmt::Debug {
    /// 名字，用在报告和特征记录里。
    fn name(&self) -> &'static str;
    /// 当前码率（比特每秒）。
    fn rate_bps(&self) -> u64;

    /// 评估反馈是否足够新鲜的参考码率，不能包含为了排空或保护短时画质临时放出的预算。
    fn evidence_bps(&self) -> u64 {
        self.rate_bps()
    }
    /// 仅在可持续容量已被配置上限截住时，才考虑原片的短时出队余量。
    fn at_capacity_ceiling(&self) -> bool {
        false
    }

    /// 指定时刻可分配给新画面的目标，读取不推进估计器时钟。
    fn encoding_bps_at(&self, _now: Time) -> u64 {
        self.rate_bps()
    }

    /// 办公控制按路径隔离容量证据，协议上的确认仍可正常结算。
    fn set_path_control(&mut self, _enabled: bool) {}

    /// 同一反馈已报告正向压力，禁止由其中的快样本反向上调。
    fn suspend_growth(&mut self, _now: Time) {}

    /// 切路后，旧对账仍可完成，不能继续授权等待。
    fn reset_delivery_proof(&mut self, _now: Time) {}

    /// 近期独立原片和探测都已证实有服务，不能据此结算某个具体分片。
    fn confirmed_delivery(&self, _now: Time) -> bool {
        false
    }

    /// 本地交网时间最新的逐帧原始观测。无观测时不能据此证明容量。
    fn frame_observation(&self) -> Option<FrameObservation> {
        None
    }
    /// 只读查询policy年龄窗口内保留的历史已完成服务，不保证当前容量。
    /// 资格要求available_at <= now、last_arrived_send <= now，年龄为now-last_arrived_send；
    /// 精确max_age_us边界有效，完整本地窗口available_at-first_send必须为正。
    /// 多来源由FrameCc唯一选择：最高整数closed_bps=bytes*8e6/完整本地窗，同值优先更近last_arrived_send。
    /// 再同值按(Frame先于Probe、source id、first_send、available_at、last_recv、arrived_bytes)升序选首项；
    /// 完全相同的事实等价。查询不改变事实，Scale不能另挑来源或另建预算缓存。
    /// 默认未提供此能力；None不构成Legacy/Unmeasured/Stale授权，接Scale须另行有类型区分。
    fn closed_service(&self, _now: Time, _max_age_us: u64) -> Option<ClosedService> {
        None
    }
    /// 网络画像（决定纠错比例、预算折扣）。
    fn profile(&self) -> &Profile;
    /// 换一套网络画像。
    fn set_profile(&mut self, profile: Profile);
    /// 取走最近的码率变化说明（诊断日志用：真实会话里码率掉下来、升上去时要知道为什么）。
    fn take_notes(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// 取走最近测完的帧和探测组（会话记录用，只观察）。没有这个概念的估计器返回空。
    fn take_measures(&mut self) -> Vec<FrameMeasure> {
        Vec::new()
    }

    /// 发出了一个包（含重传、探测）。
    fn on_sent(&mut self, _now: Time, _packet: &SentPacket) {}

    /// 实际交网事件，附本批令牌回填速率。不按帧测量的估计器只消费交网事实。
    fn on_dispatch(&mut self, now: Time, packet: &SentPacket, _dispatch_bps: Option<u64>) {
        self.on_sent(now, packet);
    }

    /// 已交网原片对应新变化画面。未证实、细化和独立帧不能产生新变化证据。
    fn on_frame_input(&mut self, _frame: u32, _input: FrameInput) {}

    /// 组内校验按测量计划单独出队。只有随后收到匹配回报才可结算。
    fn on_measured_parity(&mut self, _frame: u32) {}

    /// 已有原始数据包发出的一帧，其分片总数；不含校验/重传，不表示全部已发完。
    /// 在 on_sent 之后通知；旧估计器不使用这份身份信息。
    fn on_frame_packet_count(&mut self, _frame: u32, _total: std::num::NonZeroU32) {}

    /// 仍需关闭对应的在途窗口，但汇总不具备新路径测量资格。
    /// 不独立消费回报间隔的估计器沿用逐包结算。
    fn reconcile_report(&mut self, now: Time, packets: &[PacketResult], rtt_us: u64) {
        self.on_report(now, packets, rtt_us);
    }

    /// 一份到达报告（已对账）。
    fn on_report(&mut self, _now: Time, _packets: &[PacketResult], _rtt_us: u64) {}

    /// 定时调用（发送端的定时任务，约 25 ms）：按时间要做的结算（见 [`crate::framecc`] 的探测组）。
    fn on_tick(&mut self, _now: Time) {}

    /// 节奏器的发送速率；`None` 表示按老规则（见 [`crate::pacer::rate_for`]）。
    fn pacing_bps(&self) -> Option<u64> {
        None
    }

    /// 已确认的修复流量可用的排空速率。普通分片和带宽测量不使用它。
    fn repair_pacing_bps(&self, _now: Time) -> Option<u64> {
        None
    }

    /// 要不要起步探测、画面静止时定期探测链路（见 [`crate::media::MediaSender::set_idle_probe`]）：
    /// 起步时估计还小、帧也小，测不出链路多宽；静止时没有帧，链路变了不知道。
    fn wants_idle_probe(&self) -> bool {
        false
    }

    /// 取走一个按到达报告测出来的探测组结果 `(组号, 收包速率 bps)`（起步探测靠它判断要不要接着往上探）。
    fn take_probe_result(&mut self) -> Option<(u32, u64)> {
        None
    }

    /// 取走最大的起探候选（比特每秒）。单批可以触发探测，不能给像素预算证明下界。
    /// 起步探测靠它决定探不探（见 [`crate::media::MediaSender::set_start_probe`]）。
    fn take_frame_bound(&mut self) -> Option<u64> {
        None
    }

    /// 只读核对未收齐报告的帧。缺报原片不计字节，不能以此结算帧或改变码率。
    fn partial_probe_bound(&self, _frame: u32, _min_span_us: u64) -> Option<u64> {
        None
    }

    /// 起步探测测得链路容量至少 `capacity_bps`：码率直接定到它的安全比例（升降都按它）。
    fn on_start_probe(&mut self, _now: Time, _capacity_bps: u64) {}

    /// 一行状态（诊断日志用）。
    fn state_line(&self) -> Option<String> {
        None
    }
}

/// 选哪个估计器。现在只有一个：产品的码率控制只有 frame-v1，旧的（Legacy、ClassicV1、GccV1）都删了。
/// 留着这个枚举，是为了实验开关（`PEERDESK_ESTIMATOR`）和世界文件里的 `estimator` 行以后能接别的估计器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EstimatorKind {
    /// 按帧的码率控制（[`crate::framecc`]）：每个够大的帧就是一次测量。
    FrameV1,
}

impl EstimatorKind {
    /// 产品用的估计器。
    pub const PRODUCT: Self = Self::FrameV1;

    /// 按名字选（`frame`、`frame-v1`），实验开关用。认不出的名字（包括已经删掉的 `v1`、`classic-v1`、`gcc`、
    /// `gcc-v1`、`legacy`）返回错误，写明认得哪些：不悄悄换成别的估计器。
    ///
    /// # Errors
    /// 名字不认识，或者是已经删掉的旧估计器。
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "frame" | "frame-v1" => Ok(Self::FrameV1),
            "legacy" | "v1" | "classic-v1" | "gcc" | "gcc-v1" => Err(format!(
                "估计器 {name} 已经删除：产品的码率控制只有 frame-v1，请改用 frame 或 frame-v1"
            )),
            _ => Err(format!("不认识的估计器 {name}：只有 frame、frame-v1")),
        }
    }

    /// 创建估计器。
    #[must_use]
    pub fn build(
        self,
        profile: Profile,
        start_bps: u64,
        min_bps: u64,
        max_bps: u64,
    ) -> Box<dyn RateEstimator> {
        self.build_for_stream(false, profile, start_bps, min_bps, max_bps)
    }

    pub(crate) fn build_for_stream(
        self,
        h264: bool,
        profile: Profile,
        start_bps: u64,
        min_bps: u64,
        max_bps: u64,
    ) -> Box<dyn RateEstimator> {
        match self {
            Self::FrameV1 => Box::new(
                crate::framecc::FrameCc::new(profile, start_bps, min_bps, max_bps)
                    .for_h264_stream(h264),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn kinds_parse_and_build() {
        assert_eq!(EstimatorKind::parse("frame"), Ok(EstimatorKind::FrameV1));
        assert_eq!(EstimatorKind::parse("frame-v1"), Ok(EstimatorKind::FrameV1));
        assert_eq!(EstimatorKind::PRODUCT, EstimatorKind::FrameV1);
        // 旧的名字不再悄悄换成 frame：报错，并说明改用什么
        for old in ["legacy", "v1", "classic-v1", "gcc", "gcc-v1"] {
            let err = EstimatorKind::parse(old).unwrap_err();
            assert!(
                err.contains("已经删除") && err.contains("frame-v1"),
                "{err}"
            );
        }
        let err = EstimatorKind::parse("x").unwrap_err();
        assert!(err.contains("不认识"), "{err}");
        let e = EstimatorKind::FrameV1.build(Profile::STABLE, 1_000_000, 1, 2_000_000);
        assert_eq!(e.name(), "frame-v1");
        assert_eq!(e.rate_bps(), 700_000, "码率是起步容量的 70%");
    }

    #[test]
    fn extension_round_trip() {
        let e = Extension {
            trend_tenth_ms: -1234,
            groups: 20,
            train_bytes_per_s: 9_000_000,
        };
        let mut w = Writer::new();
        e.encode(&mut w);
        let bytes = w.into_vec();
        assert_eq!(bytes.len(), Extension::LEN);
        assert_eq!(Extension::decode(&mut Reader::new(&bytes)).unwrap(), e);
        assert!(Extension::decode(&mut Reader::new(&bytes[..5])).is_err());
    }

    /// 每帧 `packets` 个包、每包 1000 字节，发送端每 `gap_us` 发一帧；链路每包需要 `per_packet_us`，
    /// 外加 `extra_us` 的固定额外排队（每帧递增时模拟队列在涨）。
    fn feed(
        m: &mut ReceiverMetrics,
        frames: u32,
        packets: u32,
        gap_us: u64,
        per_packet_us: u64,
        grow_us: u64,
    ) {
        for f in 0..frames {
            let send = Time(u64::from(f) * gap_us);
            let queue = u64::from(f) * grow_us;
            for p in 0..packets {
                let arrival = send.plus(10_000 + queue + u64::from(p + 1) * per_packet_us);
                m.on_packet(arrival, send, f, 1000);
            }
        }
    }

    #[test]
    fn packet_trains_measure_the_bottleneck() {
        let mut m = ReceiverMetrics::new();
        // 8 Mbps 的瓶颈：1000 字节要 1 毫秒
        feed(&mut m, 10, 10, 33_000, 1_000, 0);
        let ext = m.report();
        assert!(
            (900_000..=1_100_000).contains(&ext.train_bytes_per_s),
            "{ext:?}"
        );
        // 报告之后清零
        assert_eq!(m.report().train_bytes_per_s, 0);
        // 包太少的帧不测
        let mut few = ReceiverMetrics::new();
        feed(&mut few, 5, 2, 33_000, 1_000, 0);
        assert_eq!(few.report().train_bytes_per_s, 0);
    }

    #[test]
    fn probe_trains_are_measured_per_cluster_even_before_they_finish() {
        let mut m = ReceiverMetrics::new();
        // 起步探测按 9.6 Mbps 匀速发（1 ms 一个包），4 Mbps 的瓶颈（1200 字节 2.4 ms）：排队一直在涨，
        // 按斜率算出瓶颈。报告时还没收完、够 10 个包和 10 ms 就先报
        for i in 0..9u64 {
            m.on_probe(Time(1_000 + i * 2_400), Time(i * 1_000), 9, 0, 1200);
        }
        assert_eq!(m.report().train_bytes_per_s, 0, "9 个包，还不够");
        m.on_probe(Time(1_000 + 9 * 2_400), Time(9_000), 9, 0, 1200);
        let ext = m.report();
        assert!(
            (450_000..=550_000).contains(&ext.train_bytes_per_s),
            "{ext:?}"
        );
        // 后面的包接着累计；连着两次没有新包，这一组结束（包数和上次报告时一样，不重复报）
        m.on_probe(Time(1_000 + 10 * 2_400), Time(10_000), 9, 0, 1200);
        assert!(m.report().train_bytes_per_s > 0);
        assert_eq!(m.report().train_bytes_per_s, 0);
        assert_eq!(m.report().train_bytes_per_s, 0);
        assert!(m.probe.is_none(), "这一组结束了");
        // 窄带：8 个包、每 24 ms 到一个，报告 20 ms 一次（中间偶尔有一次没有新包）：收完之后报最终结果
        let mut narrow = ReceiverMetrics::new();
        let mut reported = 0;
        for i in 0..8u64 {
            narrow.on_probe(Time(i * 24_000), Time(i * 7_000), 3, 0, 1200);
            reported += narrow.report().train_bytes_per_s;
            if i % 2 == 1 {
                reported += narrow.report().train_bytes_per_s;
            }
        }
        assert_eq!(reported, 0, "收完之前不报（包少，时间也不够长）");
        let rate = narrow.report().train_bytes_per_s;
        assert!((45_000..=55_000).contains(&rate), "{rate}");
        // 包里写了一共几个：收齐马上结算，下一次报告就有最终结果（不等“之后没有新包”）
        let mut counted = ReceiverMetrics::new();
        for i in 0..8u64 {
            counted.on_probe(Time(i * 24_000), Time(i * 7_000), 4, 8, 1200);
        }
        let rate = counted.report().train_bytes_per_s;
        assert!((45_000..=55_000).contains(&rate), "{rate}");
        assert!(counted.probe.is_none());
        // 换了组：上一组先结算；包太少的组不测
        m.on_probe(Time(50_000), Time(0), 1, 0, 1200);
        m.on_probe(Time(51_000), Time(0), 1, 0, 1200);
        m.on_probe(Time(60_000), Time(0), 2, 0, 1200);
        assert_eq!(m.report().train_bytes_per_s, 0);
        // 探测包不进延迟趋势
        assert_eq!(m.report().groups, 0);
    }

    /// 匀速发的探测组按“延迟随发送时刻上涨的斜率”算速率：Wi-Fi 抖动、接收端一次读走一批都不影响。
    #[test]
    fn paced_probes_measure_through_jitter_and_batched_reads() {
        // 按 10 Mbps 匀速发 30 ms（32 个包，0.96 ms 一个），链路 30 Mbps（撑得住）
        let feed = |m: &mut ReceiverMetrics, bottleneck_us: u64, jitter: &dyn Fn(u64) -> u64| {
            let mut free = 0u64;
            for i in 0..32u64 {
                let send = i * 960;
                // 瓶颈：前一个包走完才轮到这个
                free = free.max(send) + bottleneck_us;
                m.on_probe(Time(10_000 + free + jitter(i)), Time(send), 5, 0, 1200);
            }
            m.finish_probe();
            m.report().train_bytes_per_s
        };
        let in_range = |rate: u32, bps: u32| {
            let got = rate.saturating_mul(8);
            got >= bps / 100 * 85 && got <= bps / 100 * 115
        };
        // 0–20 ms 的随机抖动（确定的伪随机）：按首尾间隔算只有六成，按斜率还是 10 Mbps
        let jitter = |i: u64| (i * 7_919) % 20_000;
        let rate = feed(&mut ReceiverMetrics::new(), 320, &jitter);
        assert!(in_range(rate, 10_000_000), "{rate}");
        // 接收端每 8 ms 才读一次（读之前到的包都打成读的时刻）
        let batched = |i: u64| {
            let at = 10_000 + i * 960 + 320;
            at.div_ceil(8_000) * 8_000 - at
        };
        let rate = feed(&mut ReceiverMetrics::new(), 320, &batched);
        assert!(in_range(rate, 10_000_000), "{rate}");
        // 瓶颈只有 5 Mbps（1200 字节 1.92 ms）：测出 5 Mbps，抖动也一样
        let rate = feed(&mut ReceiverMetrics::new(), 1_920, &jitter);
        assert!(in_range(rate, 5_000_000), "{rate}");
    }

    #[test]
    fn trend_rises_when_the_queue_grows_and_stays_flat_otherwise() {
        let mut flat = ReceiverMetrics::new();
        feed(&mut flat, 30, 3, 33_000, 500, 0);
        let e = flat.report();
        assert!(e.trend_tenth_ms.abs() < 3, "{e:?}");
        assert!(e.groups >= 2);
        let mut growing = ReceiverMetrics::new();
        // 每帧多排队 2 毫秒
        feed(&mut growing, 30, 3, 33_000, 500, 2_000);
        let g = growing.report();
        // 每 33 毫秒多排队 2 毫秒：斜率约 0.06，× 20 组 × 4 ≈ 4.8 毫秒 = 48 个 0.1 毫秒
        assert!((35..=60).contains(&g.trend_tenth_ms), "{g:?}");
        let mut draining = ReceiverMetrics::new();
        feed(&mut draining, 30, 3, 33_000, 500, 0);
        for f in 30..60u32 {
            let send = Time(u64::from(f) * 33_000);
            let queue = 60_000u64.saturating_sub(u64::from(f - 30) * 2_000);
            draining.on_packet(send.plus(10_000 + queue), send, f, 1000);
        }
        assert!(draining.report().trend_tenth_ms < 0);
        assert_eq!(slope_per_mille(&[(1, 1), (1, 5)]), 0, "x 都相同");
    }

    #[test]
    fn retransmitted_fragments_do_not_bend_the_trend() {
        let mut m = ReceiverMetrics::new();
        for f in 0..30u32 {
            let send = Time(u64::from(f) * 33_000);
            for p in 0..3u64 {
                m.on_packet(send.plus(10_000 + p * 500), send, f, 1000);
            }
            // 每帧之后都有一个旧帧的分片被重传：新的发送时间、旧的帧号
            if f > 2 {
                let resend = send.plus(20_000);
                m.on_packet(resend.plus(10_000), resend, f - 2, 1000);
            }
        }
        let e = m.report();
        assert!(e.trend_tenth_ms.abs() < 3, "重传不应影响趋势：{e:?}");
    }

    /// 接收端一次读走一批包时间隔不可信（到达跨度也不到 1 ms），就报“测不出”，不能编一个速率。
    #[test]
    fn a_burst_probe_is_measured_by_arrivals_and_a_too_tight_one_is_not_measured() {
        let mut m = ReceiverMetrics::new();
        // 5 个包同一时刻发出，每 1 ms 到一个：首包之后 4 个包 4800 字节、跨度 4 ms，1.2 MB/s
        for i in 0..5u64 {
            m.on_probe(Time(10_000 + i * 1_000), Time(0), 11, 5, 1200);
        }
        assert_eq!(m.report().train_bytes_per_s, 1_200_000);
        // 同样的包每 200 µs 到一个，全在 1 ms 内到齐（接收端一次读走了一批）：不可信
        let mut tight = ReceiverMetrics::new();
        for i in 0..5u64 {
            tight.on_probe(Time(10_000 + i * 200), Time(0), 12, 5, 1200);
        }
        assert_eq!(
            tight.report().train_bytes_per_s,
            0,
            "到达跨度不到 1 ms：测不出"
        );
    }

    /// 只实现必须的几个方法的估计器：测量、说明这类“只观察”的取法默认是空的，不影响别的估计器。
    #[derive(Debug)]
    struct Bare(Profile);

    impl RateEstimator for Bare {
        fn name(&self) -> &'static str {
            "bare"
        }
        fn rate_bps(&self) -> u64 {
            1_000_000
        }
        fn profile(&self) -> &Profile {
            &self.0
        }
        fn set_profile(&mut self, profile: Profile) {
            self.0 = profile;
        }
    }

    #[test]
    fn observation_hooks_default_to_nothing() {
        let mut e = Bare(Profile::STABLE);
        assert!(e.take_measures().is_empty());
        assert!(e.take_notes().is_empty());
        assert_eq!(e.take_frame_bound(), None);
        assert_eq!(e.take_probe_result(), None);
        assert_eq!(e.pacing_bps(), None);
        assert!(!e.wants_idle_probe());
        e.reset_delivery_proof(Time(1));
        assert!(!e.confirmed_delivery(Time(2)));
        assert_eq!(e.state_line(), None);
        e.on_tick(Time(1));
        e.on_start_probe(Time(1), 5);
        e.set_profile(Profile::WIRELESS);
        assert_eq!(e.profile().name, Profile::WIRELESS.name);
        assert_eq!(e.name(), "bare");
        assert_eq!(e.rate_bps(), 1_000_000);
    }

    /// 默认的 `on_sent`、`on_report` 什么都不做：喂进去之后估计器的状态不变。
    #[test]
    fn default_sent_and_report_hooks_change_nothing() {
        let mut e = Bare(Profile::STABLE);
        let sent = SentPacket {
            seq: 1,
            send_time: Time(0),
            size: 1200,
            kind: crate::cc::report::PacketKind::Media,
            frame: Some(3),
        };
        e.on_sent(Time(1), &sent);
        e.on_report(
            Time(2),
            &[PacketResult {
                sent,
                recv_time: Some(Time(1_500)),
            }],
            20_000,
        );
        assert_eq!(e.rate_bps(), 1_000_000);
        assert_eq!(e.profile().name, Profile::STABLE.name);
        assert!(e.take_measures().is_empty());
    }

    /// 每个原因、状态、结论都有互不相同的非空说明，下标和 `ALL` 的顺序一致。
    #[test]
    fn enum_names_are_distinct_and_indexes_follow_all() {
        let causes = [
            NetCause::Unknown,
            NetCause::Start,
            NetCause::FrameBlocked,
            NetCause::KeyPending,
            NetCause::FrameNearBudget,
            NetCause::FpsReduced,
            NetCause::ScaleReduced,
            NetCause::ResendCapped,
            NetCause::EncoderDropped,
            NetCause::UsingRate,
        ];
        let names: std::collections::HashSet<_> = causes.iter().map(|c| c.name()).collect();
        assert_eq!(names.len(), causes.len());
        assert!(names.iter().all(|n| !n.is_empty()));

        let states: std::collections::HashSet<_> =
            RateState::ALL.iter().map(|s| s.name()).collect();
        assert_eq!(states.len(), RateState::ALL.len());
        for (i, s) in RateState::ALL.iter().enumerate() {
            assert_eq!(s.index(), i);
        }
        assert_eq!(RateState::default(), RateState::Tracking);

        for (i, v) in ProbeVerdict::ALL.iter().enumerate() {
            assert_eq!(v.index(), i);
        }
        assert_eq!(ProbeVerdict::Denied.index(), 1);
    }

    /// 没有任何说明时发送受限的默认值是“网络受限、原因未知”（保守：按拥塞处理）。
    #[test]
    fn send_limit_defaults_to_network_unknown() {
        assert_eq!(SendLimit::default(), SendLimit::Network(NetCause::Unknown));
    }
}
