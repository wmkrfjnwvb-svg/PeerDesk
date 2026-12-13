//! 原尺寸 IDR 的探测实验。只管首帧发送节奏，不把未闭合帧当成容量样本。

use crate::cc::report::{PacketKind, PacketResult};
use crate::Time;

/// 独立实验中的首图控制器。只有两端协商逐包报告时才启用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlightPolicy {
    /// 固定在第一次发现的瓶颈处，供旧实验复验。
    Prefix,
    /// 每一轮只依据新发出的原始分片重新判断。
    Reprobe,
    /// 实测瓶颈降速后，只在剩余字节将超出时间预算时再增速。
    Deadline,
    /// 在首个 IDR 未完成期间，允许修复流量证明链路交付速度，不增加已完成的画面字节。
    Wire,
    /// 连续丢包而接收端没有排队拉伸时，按剩余交付需求小步探测。
    Paced,
    /// 只在还没有量到排队瓶颈的起步阶段采用小步探测。
    ColdLoss,
    /// 即使按当前发送速度不丢包也赶不及时，才用持续丢包证据探测。
    Stalled,
    /// 起步阶段额外按握手 RTT 限定首批探测。
    Windowed,
    /// 独立对照。首次真实回报前按首轮小包串估算节奏，收到包间隔后重定速率。
    ArrivalClock,
    /// 保留三片同批原始数据测量，在收到速率证据前限制额外发送。
    ShortTrain,
    /// 三片起步并用同批原片的后续交付约束尾部重传。
    ShortProgress,
    /// 保留原来的首批大小，单独检验尾部重传。
    ArrivalProgress,
    /// 两片只恢复起步探测。三片实收后按握手窗口允许超出盲发上限。
    Calibrated,
    /// 同样按实收调整上限，保留原有首批，用于分离起步大小的影响。
    CalibratedWide,
    /// 保留原首批，只在当前组帧时限中有余量时根据新到达延长等待。
    BoundedProgress,
    /// 按最后一份新原片的进展重算空闲时间，预留一次补洞往返。
    FreshProgress,
}

impl FlightPolicy {
    fn short_train(self) -> bool {
        matches!(
            self,
            Self::ShortTrain | Self::ShortProgress | Self::Calibrated
        )
    }

    fn calibrated(self) -> bool {
        matches!(self, Self::Calibrated | Self::CalibratedWide)
    }

    fn follows_progress(self) -> bool {
        matches!(
            self,
            Self::ShortProgress
                | Self::ArrivalProgress
                | Self::BoundedProgress
                | Self::FreshProgress
        ) || self.calibrated()
    }

    fn measures_train(self) -> bool {
        self.short_train() || self.follows_progress() || self == Self::ArrivalClock
    }

    fn owns_probe(self) -> bool {
        self.measures_train() || self == Self::Windowed
    }

    fn counts_repairs(self) -> bool {
        self.owns_probe()
            || matches!(
                self,
                Self::Wire | Self::Paced | Self::ColdLoss | Self::Stalled
            )
    }

    fn observes_deadline(self) -> bool {
        self.counts_repairs() || self == Self::Deadline
    }
}

#[derive(Debug, Default)]
pub(super) enum Start {
    #[default]
    Off,
    Armed(FlightPolicy),
    Sending(FirstFlight),
}

impl Start {
    /// 逐包交付已经承担了首图探测，不可再启动独立的填充包探测。
    pub(super) fn owns_probe(&self) -> bool {
        matches!(self, Self::Sending(flight) if flight.policy.owns_probe())
    }
}

#[derive(Debug)]
pub(super) struct FirstFlight {
    pub pace: u64,
    ceiling: u64,
    session_limit: u64,
    policy: FlightPolicy,
    initial_train: bool,
    measured_train: bool,
    handshake_us: u64,
    constrained: bool,
    window_loss: bool,
    loss_without_stretch: bool,
    saw_stretch: bool,
    since: Time,
    remaining: u64,
    deadline: Time,
    newest_ack: Option<Time>,
    report_lag: u64,
    last_arrival: Option<Progress>,
    samples: Vec<(Time, Time, u32)>,
}

/// 对端的到达时间只用于识别新进展。本机报告时刻和预计下一片的时刻同属发送时钟。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Progress {
    received: Time,
    reported: Time,
    expected: Time,
}

impl Progress {
    fn protection(self, policy: FlightPolicy, sent: Time, rtt: u64, room: u64) -> u64 {
        // room 已经扣除正常往返和实测排队。新进展只能使用本次尚可用的时间，
        // 还要保留一次补洞往返。旧进展不能在每次收到 NACK 时被重新计时。
        match policy {
            FlightPolicy::BoundedProgress => self.expected.since(sent).min(room),
            FlightPolicy::FreshProgress if room <= rtt => 0,
            FlightPolicy::FreshProgress => {
                let latest = self.reported.plus(room.saturating_sub(rtt));
                self.expected.min(latest).since(sent)
            }
            _ => self.expected.since(sent),
        }
    }
}

impl FirstFlight {
    pub fn new(wire: u64, start: u64, limit: u64, policy: FlightPolicy) -> Self {
        // 按实际分片量算出 200 ms 发完需要的速率。它只是探测上界。
        let ceiling = wire.saturating_mul(40).min(limit).max(1);
        Self {
            pace: (start.saturating_mul(5) / 4).min(ceiling).max(1),
            ceiling,
            session_limit: limit.max(1),
            policy,
            initial_train: false,
            measured_train: false,
            handshake_us: 0,
            constrained: false,
            window_loss: false,
            loss_without_stretch: false,
            saw_stretch: false,
            since: Time::ZERO,
            remaining: wire,
            deadline: Time::ZERO,
            newest_ack: None,
            report_lag: 0,
            last_arrival: None,
            samples: Vec::new(),
        }
    }

    pub fn with_capture_time(mut self, started: Time) -> Self {
        self.deadline = started.plus(3_000_000);
        self
    }

    fn initial_bytes(mtu: u64) -> u64 {
        (10 * mtu).min((2 * mtu).max(14_720))
    }

    // 按 RFC 9002 §7.2 的初始窗口和 §7.7 的节奏计算。这里只取其数量级作首图原片探测上限，
    // 不增加传输层的拥塞窗口。原速率已能在一次往返送完初始窗口时，保留它直接观察交付。
    pub fn initial_window(mut self, rtt_us: u64, start_bps: u64) -> Self {
        if !self.policy.owns_probe() || rtt_us == 0 {
            return self;
        }
        let mtu = u64::try_from(crate::proto::MAX_DATAGRAM).unwrap_or(1200);
        let window = Self::initial_bytes(mtu);
        // 一个节奏器突发周期内能往返，且整幅图不超过初始两窗口时，
        // 可直接按窗口发送。已经能一次发完的图无须提速。仍遵守会话和探测上限。
        if rtt_us <= crate::pacer::BURST_US
            && self.remaining > mtu * crate::pacer::MIN_BURST_PACKETS
            && self.remaining <= 2 * window
        {
            self.ceiling = self.session_limit;
        }
        let per_rtt = window.saturating_mul(8_000_000) / rtt_us;
        if self.pace < per_rtt {
            let bound = start_bps.saturating_mul(super::START_PROBE_FIRST_SCALE);
            let probe = per_rtt.saturating_mul(2).min(bound).min(self.ceiling);
            self.pace = self.pace.max(probe);
        }
        // 令牌桶按包体扣费且能透支一包。给首轮空出的头部和欠账留出一个包。
        // 仍按正速率发送，首批回报全部丢失也能继续。局域网短往返保留原行为。
        if self.policy.measures_train() && rtt_us > crate::pacer::BURST_US {
            // 三片同时发出后，只再给一个包每 RTT 的额度。没有报告仍会继续发送。
            let packets = if self.policy.short_train() {
                1
            } else {
                crate::pacer::MIN_BURST_PACKETS.saturating_sub(1)
            };
            let refill = mtu.saturating_mul(packets).saturating_mul(8_000_000) / rtt_us;
            self.pace = self.pace.min(refill.max(1));
            self.initial_train = true;
            self.handshake_us = rtt_us;
        }
        self
    }

    // 按同一发送时钟计时。已确认字节之外的部分一律算尚待发送，包含排队、在途和可能丢失的原片。
    // 只用于选择探测动作。未收到回执不视作交付，超时也不能替代实际解码验收。
    pub(super) fn take_ready(
        &self,
        now: Time,
        pacer: &mut crate::pacer::Pacer,
    ) -> Vec<super::Outgoing> {
        if self.initial_train && self.policy.short_train() {
            pacer.pop_train(now, self.pace)
        } else {
            pacer.pop_ready(now, self.pace)
        }
    }

    fn fits(&self, now: Time) -> bool {
        let budget = self.deadline.since(now);
        u128::from(self.remaining) * 8_000_000 <= u128::from(budget) * u128::from(self.pace)
    }

    // 接收端请求所有尚未收到的分片，可能包括仍在路上的尾部。等更晚发的原包
    // 确实到了再补洞。包串实验在没有更晚证据时参考最近实际回报耗时，
    // 其中包括发包排队及反馈聚合。只在观察到原片持续交付的实验中额外等待下一片。
    pub fn resend_delay(&self, sent: Time, rtt: u64, room: u64) -> u64 {
        if self.newest_ack.is_some_and(|at| at > sent) {
            0
        } else if self.policy.measures_train() {
            let delay = self.report_lag.clamp(rtt, rtt.saturating_mul(2));
            let Some(last) = self.last_arrival else {
                return delay;
            };
            let progress = last.protection(self.policy, sent, rtt, room);
            delay.max(progress.min(self.deadline.since(sent).saturating_sub(rtt)))
        } else {
            rtt
        }
    }

    fn observe_delivery(&mut self, now: Time, results: &[PacketResult]) {
        if self.policy.follows_progress() {
            let latest = results
                .iter()
                .filter(|r| r.sent.frame == Some(1) && r.sent.kind == PacketKind::Media)
                .filter_map(|r| r.recv_time)
                .max();
            if let Some(at) = latest {
                if self.last_arrival.is_none_or(|prior| at > prior.received) {
                    // 将等待时限固定在进展发生时。重复或过期的反馈不能修改旧时限。
                    let wire = u64::try_from(crate::proto::MAX_DATAGRAM).unwrap_or(1200);
                    let interval = wire.saturating_mul(8_000_000) / self.pace.max(1);
                    self.last_arrival = Some(Progress {
                        received: at,
                        reported: now,
                        expected: now.plus(interval),
                    });
                }
            }
        }
        let ack = results
            .iter()
            .filter(|r| r.sent.frame == Some(1) && r.recv_time.is_some())
            .map(|r| r.sent.send_time)
            .max();
        if self.policy.measures_train() && ack > self.newest_ack {
            if let Some(at) = ack {
                self.report_lag = now.since(at);
            }
        }
        self.newest_ack = self.newest_ack.max(ack);
    }

    pub fn report(&mut self, now: Time, results: &[PacketResult]) {
        self.observe_delivery(now, results);
        if self.policy == FlightPolicy::Prefix && self.pace >= self.ceiling {
            return;
        }
        for result in results {
            // 只在首个 IDR 未闭合时存在。此时重传也经过同一节奏器和路径。
            // 每个发送序号由历史结算一次。重传只提供速度证据，不消除未确认的原图字节。
            let original = result.sent.frame == Some(1);
            let repair = self.policy.counts_repairs() && result.sent.kind == PacketKind::Retransmit;
            if !original && !repair {
                continue;
            }
            if original && self.policy.observes_deadline() && result.recv_time.is_some() {
                self.remaining = self.remaining.saturating_sub(u64::from(result.sent.size));
            }
            if result.sent.send_time < self.since {
                continue;
            }
            let Some(arrived) = result.recv_time else {
                if self.policy != FlightPolicy::Prefix {
                    // 缺包与队列增长分开处理。只在取得有效跨度后重估，避免同一轮连续减半。
                    self.window_loss = true;
                    continue;
                }
                self.pace = (self.pace / 2).max(1);
                self.ceiling = self.pace;
                return;
            };
            self.samples
                .push((result.sent.send_time, arrived, result.sent.size));
        }
        if self.initial_train {
            if let Some(rate) = self.train_rate(3, 0) {
                if self.policy.calibrated() {
                    self.accept_window();
                }
                // 令牌桶按包体付费，首图速率按数据报长度测量，须扣去外层头。
                let mtu = u64::try_from(crate::proto::MAX_DATAGRAM).unwrap_or(1200);
                let header = u64::try_from(super::HEADER_LEN).unwrap_or_default();
                self.pace = (rate.saturating_mul(mtu.saturating_sub(header)) / mtu)
                    .min(self.ceiling)
                    .max(1);
                self.measured_train = true;
                self.initial_train = false;
                self.since = now;
                self.window_loss = false;
                self.samples.clear();
                return;
            }
            if self.policy == FlightPolicy::Calibrated {
                self.reopen_probe();
            }
        }
        let Some((sent, received, bps)) = self.window() else {
            return;
        };
        // 单程时钟不对齐，只比较跨度。确认瓶颈后，只有下一轮实际发送的包可证明恢复。
        self.initial_train = false;
        let stretched = received > sent.saturating_mul(11) / 10;
        let steady_loss = self.window_loss && !stretched;
        let persistent_loss = self.loss_without_stretch && steady_loss;
        self.loss_without_stretch = steady_loss;
        self.saw_stretch |= stretched;
        let can_probe = self.policy == FlightPolicy::Paced
            || (self.policy == FlightPolicy::ColdLoss && !self.saw_stretch)
            || ((self.policy.owns_probe() || self.policy == FlightPolicy::Stalled)
                && !self.saw_stretch
                && !self.fits(now));
        if stretched {
            self.pace = self.pace.min(bps.saturating_mul(95) / 100).max(1);
            self.constrained = true;
            if self.policy == FlightPolicy::Prefix {
                self.ceiling = self.pace;
            }
        } else if self.measured_train {
            // 满速交付只能证明能维持，不足以证明链路还能接住三倍突发。
            // 若截止时间确实紧张，每次在干净的观测窗只增一个包的余量。
            if !self.window_loss && !self.fits(now) {
                let n = u64::try_from(self.samples.len()).unwrap_or(u64::MAX);
                self.pace = self
                    .pace
                    .saturating_add(bps.min(self.pace) / n)
                    .min(self.ceiling);
            }
        } else if can_probe && persistent_loss {
            self.probe_after_loss(now, bps);
        } else if !self.policy.observes_deadline() || !self.constrained || !self.fits(now) {
            self.grow(bps);
        }
        self.samples.clear();
        self.window_loss = false;
        self.since = now;
    }

    // 丢包使有效交付率低于发送速率。两个独立窗口都没有被拉长时，
    // 若照此交付率会超时，只提升 1/8。下一轮重新判断，不能用缺包量反推带宽。
    fn probe_after_loss(&mut self, now: Time, delivered: u64) {
        let time = self.deadline.since(now);
        let need = u128::from(self.remaining) * 8_000_000;
        if time != 0 && need > u128::from(delivered) * u128::from(time) {
            self.pace = self.pace.saturating_add(self.pace / 8).min(self.ceiling);
        }
    }

    fn grow(&mut self, delivered: u64) {
        let proven = delivered.min(self.pace);
        // 瓶颈刚消退时先探 1/4。丢包但没有持续排队时只用有效交付量小步探测，
        // 保留原有起步上界，不发额外填充包，也不直接修改稳态容量估计。
        let target = if self.constrained && self.policy.observes_deadline() && !self.window_loss {
            // 正常的新窗口已经排除了持续拉长，当前速度又赶不上截止时间。
            // 探测倍率仍不超过起步时的三倍。
            proven.saturating_mul(3)
        } else if self.constrained {
            proven.saturating_mul(5) / 4
        } else if self.window_loss {
            proven.saturating_mul(3) / 2
        } else {
            proven.saturating_mul(3)
        };
        self.constrained = false;
        self.pace = self.pace.max(target).min(self.ceiling);
    }

    // 三片实收给出了两个间隔，允许恢复按初始窗口探测。最终仍只按实收速率发送，
    // 绝不超过会话上限。即使反馈瞬间压缩，也不凭这一次读数放开全部带宽。
    fn accept_window(&mut self) {
        let mtu = u64::try_from(crate::proto::MAX_DATAGRAM).unwrap_or(1200);
        let two_windows =
            Self::initial_bytes(mtu).saturating_mul(16_000_000) / self.handshake_us.max(1);
        self.ceiling = self.ceiling.max(two_windows).min(self.session_limit);
    }

    // 三片缺一时，保留首次实收时差，扣除到达报告量化误差。它只能支撑恢复原来的
    // 每轮三片探测，不能作为可持续容量，也不能因空反馈重复增长。
    fn reopen_probe(&mut self) {
        let Some(proof) = self.train_rate(2, crate::cc::report::DELTA_UNIT_US) else {
            return;
        };
        let mtu = u64::try_from(crate::proto::MAX_DATAGRAM).unwrap_or(1200);
        let one_packet = mtu.saturating_mul(8_000_000) / self.handshake_us.max(1);
        let bound = one_packet.saturating_mul(3).min(self.ceiling);
        self.pace = self.pace.max(proof.min(bound));
    }

    // 首批至少三份数据报同时交给网络。只量同一接收时钟的间隔，不把跨端
    // 时差当作传输时间。首包之前的序列化未被观测，故不得计入字节。
    fn train_rate(&self, needed: usize, margin: u64) -> Option<u64> {
        let sent = self.samples.iter().map(|s| s.0).min()?;
        let batch = self.samples.iter().filter(|s| s.0 == sent);
        if batch.clone().count() < needed {
            return None;
        }
        let begin = batch.clone().map(|s| s.1).min()?;
        let span = batch.clone().map(|s| s.1).max()?.since(begin);
        let bytes = batch
            .filter(|s| s.1 > begin)
            .map(|s| u64::from(s.2))
            .sum::<u64>();
        bytes
            .saturating_mul(8_000_000)
            .checked_div(span.saturating_add(margin))
    }

    fn window(&self) -> Option<(u64, u64, u64)> {
        if self.samples.len() < 6 {
            return None;
        }
        // 起点一批的字节没有占用该时钟的后续跨度。发包可能同刻，但收包逐个串行，
        // 收发必须各自扣除起点字节。
        let span = |time: fn(&(Time, Time, u32)) -> Time| {
            let first = self.samples.iter().map(time).min()?;
            let us = self.samples.iter().map(time).max()?.since(first);
            let bytes = self
                .samples
                .iter()
                .filter(|s| time(s) > first)
                .map(|s| u64::from(s.2))
                .sum::<u64>();
            Some((us, bytes.saturating_mul(8_000_000).checked_div(us)?))
        };
        let (sent, send_bps) = span(|s| s.0)?;
        let (received, recv_bps) = span(|s| s.1)?;
        (sent >= 30_000 && received >= 4_000).then_some((sent, received, send_bps.min(recv_bps)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::report::{PacketKind, SentPacket};

    fn report(spacing: u64) -> Vec<PacketResult> {
        (0..8)
            .map(|n| PacketResult {
                sent: SentPacket {
                    seq: n,
                    frame: Some(1),
                    kind: PacketKind::Media,
                    send_time: Time(u64::from(n) * 10_000),
                    size: 1200,
                },
                recv_time: Some(Time(2_000_000 + u64::from(n) * spacing)),
            })
            .collect()
    }

    #[test]
    fn short_lan_flight_can_use_the_initial_rtt_window() {
        // 320×240 的已核验首图。编码完成后只剩 20.682 ms，旧的 200 ms 目标把发送卡在 531240。
        let initial = |rtt, limit, mode| {
            FirstFlight::new(13_281, 700_000, limit, mode)
                .initial_window(rtt, 1_000_000)
                .pace
        };
        let mode = FlightPolicy::Windowed;
        assert_eq!(initial(600, 30_000_000, mode), 4_000_000);
        assert_eq!(initial(600, 150_000, mode), 150_000);
        assert_eq!(initial(600, 0, mode), 1);
        assert_eq!(initial(0, 30_000_000, mode), 531_240);
        assert_eq!(initial(180_000, 30_000_000, mode), 531_240);
        assert_eq!(initial(600, 30_000_000, FlightPolicy::Stalled), 531_240);
        assert_eq!(
            FirstFlight::new(24_001, 700_000, 30_000_000, mode)
                .initial_window(600, 1_000_000)
                .pace,
            960_040
        );
    }

    #[test]
    fn only_new_delivery_can_raise_the_pace() {
        let mut f = FirstFlight::new(240_000, 700_000, 2_000_000, FlightPolicy::Prefix);
        let initial = f.pace;
        let mut ignored = report(10_000);
        for p in &mut ignored {
            p.sent.frame = None;
        }
        f.report(Time(180_000), &ignored);
        assert_eq!(f.pace, initial);
        let delivered = report(10_000);
        f.report(Time(190_000), &delivered);
        assert!(f.pace > initial && f.pace <= 2_000_000);
        let raised = f.pace;
        f.report(Time(220_000), &delivered);
        assert_eq!(f.pace, raised);
    }

    #[test]
    fn a_burst_does_not_inflate_the_send_span_or_prove_tail_loss() {
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000, FlightPolicy::Prefix);
        let initial = f.pace;
        let mut sample = report(10_000);
        for p in &mut sample {
            p.sent.send_time = Time(p.sent.send_time.micros().saturating_sub(30_000));
            p.recv_time = Some(p.sent.send_time.plus(800_000));
        }
        f.report(Time(200_000), &sample);
        assert_eq!(f.pace, 3 * 960_000.min(initial));
        assert_eq!(f.resend_delay(Time(30_000), 180_000, u64::MAX), 0);
        assert_eq!(f.resend_delay(Time(40_000), 180_000, u64::MAX), 180_000);
    }

    #[test]
    fn a_send_burst_can_arrive_as_separate_packets() {
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000, FlightPolicy::Prefix);
        let mut sample = report(15_000);
        for p in &mut sample {
            p.sent.send_time = Time(p.sent.send_time.micros().saturating_sub(30_000));
        }
        f.report(Time(200_000), &sample);
        // 接收跨度 105 ms 含七个 1200 B 包，不是四个。
        assert_eq!(f.pace, 640_000 * 95 / 100);
    }

    #[test]
    fn a_clean_later_window_reopens_a_shrunken_path_without_replaying_old_reports() {
        let mut flight = FirstFlight::new(240_000, 700_000, 30_000_000, FlightPolicy::Reprobe);
        let slow = report(40_000);
        flight.report(Time(400_000), &slow);
        let low = flight.pace;
        assert!(low <= 240_000);
        flight.report(Time(500_000), &slow);
        assert_eq!(flight.pace, low);
        let mut next = report(42_000);
        for (i, p) in next.iter_mut().enumerate() {
            let offset = u64::try_from(i).unwrap() * 42_000;
            p.sent.send_time = Time(600_000 + offset);
            p.recv_time = Some(Time(3_000_000 + offset));
            p.sent.seq += 8;
        }
        flight.report(Time(1_100_000), &next);
        assert!(flight.pace > low);
        let reopened = flight.pace;
        flight.report(Time(1_200_000), &next);
        assert_eq!(flight.pace, reopened);
    }

    #[test]
    fn loss_does_not_create_capacity_and_a_full_speed_sender_still_detects_a_drop() {
        let mut f = FirstFlight::new(240_000, 700_000, 875_000, FlightPolicy::Reprobe);
        let mut lost = report(10_000);
        for p in &mut lost {
            p.recv_time = None;
        }
        f.report(Time(200_000), &lost);
        assert_eq!(f.pace, 875_000);
        let mut stretched = report(40_000);
        for p in &mut stretched {
            p.sent.send_time = p.sent.send_time.plus(200_000);
            p.sent.seq += 8;
        }
        f.report(Time(600_000), &stretched);
        assert_eq!(f.pace, 228_000);
        assert!(!f.window_loss);
    }

    #[test]
    fn random_loss_bounds_growth_using_only_delivered_bytes() {
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000, FlightPolicy::Reprobe);
        let mut sample = report(10_000);
        sample.get_mut(2).unwrap().recv_time = None;
        f.report(Time(300_000), &sample);
        let delivered = 6_u64 * 1200 * 8_000_000 / 70_000;
        assert_eq!(f.pace, delivered * 3 / 2);
    }

    #[test]
    fn measured_service_that_fits_the_budget_does_not_need_another_burst() {
        let mut f = FirstFlight::new(200_000, 700_000, 30_000_000, FlightPolicy::Deadline)
            .with_capture_time(Time(5_000_000));
        f.constrained = true;
        f.pace = 640_000;
        assert!(f.fits(Time(5_500_000)));
        assert!(!f.fits(Time(5_500_001)));
        let mut sample = report(15_000);
        for p in &mut sample {
            p.sent.send_time = Time(5_000_000 + u64::from(p.sent.seq) * 15_000);
        }
        f.report(Time(5_620_000), &sample);
        assert_eq!(f.remaining, 190_400);
        assert_eq!(f.pace, 640_000);
        assert!(f.constrained);
        for p in &mut sample {
            p.sent.seq += 8;
            p.sent.send_time = p.sent.send_time.plus(900_000);
            p.recv_time = p.recv_time.map(|t| t.plus(900_000));
        }
        f.report(Time(6_100_000), &sample);
        assert_eq!(f.remaining, 180_800);
        assert!(f.pace > 640_000);
    }

    #[test]
    fn the_budget_only_removes_delivered_original_bytes() {
        let mut f = FirstFlight::new(50_000, 700_000, 30_000_000, FlightPolicy::Deadline)
            .with_capture_time(Time(10_000_000));
        let mut sample = report(15_000);
        for p in &mut sample {
            p.sent.frame = None;
        }
        f.report(Time(10_200_000), &sample);
        assert_eq!(f.remaining, 50_000);
        for p in &mut sample {
            p.sent.frame = Some(1);
            p.recv_time = None;
        }
        f.report(Time(10_400_000), &sample);
        assert_eq!(f.remaining, 50_000);
        assert!(!f.fits(Time(13_000_000)));
    }

    #[test]
    fn bottleneck_or_loss_ends_acceleration() {
        for lost in [false, true] {
            let mut f = FirstFlight::new(240_000, 700_000, 30_000_000, FlightPolicy::Prefix);
            let initial = f.pace;
            let mut sample = report(if lost { 10_000 } else { 15_000 });
            if lost {
                if let Some(p) = sample.last_mut() {
                    p.recv_time = None;
                }
            }
            f.report(Time(200_000), &sample);
            assert!(f.pace < initial);
        }
    }
    // ms24-00098 第 50 到 56 号包。瓶颈消退后，重传在 1094 ms 已证实链路重新流动，
    // 而首批新原包 2 秒之后才发出。重传不得冒充已交付的原图或尾部进度。
    #[test]
    fn repair_service_can_restart_a_blocked_flight_without_claiming_image_progress() {
        let mut flight = FirstFlight::new(254_131, 700_000, 30_000_000, FlightPolicy::Wire)
            .with_capture_time(Time::ZERO);
        flight.constrained = true;
        flight.since = Time(604_442);
        flight.pace = 221_326;
        let events = [
            (609_756, None),
            (652_350, Some(944_000)),
            (694_873, Some(959_500)),
            (737_435, Some(965_500)),
            (780_000, Some(972_500)),
            (822_558, Some(976_250)),
            (865_108, Some(982_500)),
        ];
        let repairs: Vec<_> = events
            .into_iter()
            .zip(50..)
            .map(|((sent, arrival), seq)| PacketResult {
                sent: SentPacket {
                    seq,
                    send_time: Time(sent),
                    kind: PacketKind::Retransmit,
                    frame: None,
                    size: 1194,
                },
                recv_time: arrival.map(Time),
            })
            .collect();
        let mut control = FirstFlight::new(254_131, 700_000, 30_000_000, FlightPolicy::Deadline)
            .with_capture_time(Time::ZERO);
        control.pace = flight.pace;
        control.constrained = true;
        control.report(Time(1_094_377), &repairs);
        assert_eq!(control.pace, 221_326);
        flight.report(Time(1_052_788), &repairs[..3]);
        flight.report(Time(1_072_084), &repairs[3..6]);
        assert_eq!(flight.pace, 221_326);
        flight.report(Time(1_094_377), &repairs[6..]);
        assert_eq!(flight.pace, 276_657);
        assert_eq!(flight.remaining, 254_131);
        assert_eq!(flight.newest_ack, None);
        flight.report(Time(1_140_000), &repairs);
        assert_eq!(flight.pace, 276_657);
    }
    /// 按 07984 的首批到达顺序构造两组原包，间隔均取 10.74 ms。
    /// 丢包造成有效速率很低。单独一次报告不能授权加速，连续两个无拉伸窗口可以小步试探。
    #[test]
    fn sustained_losses_without_queue_growth_can_probe_before_the_deadline() {
        let mut flight = FirstFlight::new(254_131, 700_000, 30_000_000, FlightPolicy::ColdLoss)
            .with_capture_time(Time::ZERO);
        let mut sample: Vec<_> = (0..16u32)
            .map(|seq| {
                let sent = Time(197_628 + u64::from(seq) * 10_740);
                PacketResult {
                    sent: SentPacket {
                        seq,
                        send_time: sent,
                        size: 1194,
                        kind: PacketKind::Media,
                        frame: Some(1),
                    },
                    recv_time: matches!(seq, 0 | 6 | 7 | 10 | 13 | 15).then(|| sent.plus(100_000)),
                }
            })
            .collect();
        flight.report(Time(553_992), &sample);
        assert_eq!(flight.pace, 875_000);
        for p in &mut sample {
            p.sent.send_time = p.sent.send_time.plus(400_000);
            p.sent.seq += 16;
            p.recv_time = p.recv_time.map(|t| t.plus(400_000));
        }
        flight.report(Time(953_992), &sample);
        assert!(flight.pace > 875_000 && flight.pace <= 984_375);
    }
    #[test]
    fn consecutive_loss_does_not_displace_a_recent_bottleneck_measurement() {
        let mut flight = FirstFlight::new(254_131, 700_000, 30_000_000, FlightPolicy::ColdLoss)
            .with_capture_time(Time::ZERO);
        let mut sample = report(20_000);
        flight.report(Time(300_000), &sample);
        let low = flight.pace;
        assert!(flight.constrained);
        sample.extend(report(20_000).into_iter().map(|mut p| {
            p.sent.seq += 8;
            p
        }));
        // 拉长后的两个窗口仍有损失，已知瓶颈要检查有效交付，不能按上轮速度盲目抬高。
        for round in 1..=2u64 {
            for p in &mut sample {
                p.sent.seq += 16;
                let late = u64::from(p.sent.seq % 16) * 21_000;
                p.sent.send_time = Time(round * 600_000 + late);
                p.recv_time = (p.sent.seq % 2 == 0).then_some(p.sent.send_time.plus(90_000));
            }
            flight.report(Time(round * 600_000 + 500_000), &sample);
        }
        assert_eq!(flight.pace, low);
    }

    #[test]
    fn losses_do_not_replace_delivery_evidence_until_even_the_nominal_pace_is_late() {
        let mut flight = FirstFlight::new(254_131, 700_000, 30_000_000, FlightPolicy::Stalled)
            .with_capture_time(Time::ZERO);
        for round in 0..3u32 {
            let mut packets = report(10_000);
            for packet in &mut packets {
                let seq = packet.sent.seq;
                packet.sent.seq += round * 8;
                packet.sent.send_time = Time(u64::from(round) * 400_000 + u64::from(seq) * 20_000);
                packet.recv_time =
                    (seq != 1 && seq != 4).then(|| packet.sent.send_time.plus(90_000));
            }
            let now = Time(250_000 + 400_000 * u64::from(round));
            flight.report(now, &packets);
            if round < 2 {
                assert!(flight.fits(now));
                assert_eq!(flight.pace, 875_000);
            }
        }
        assert_eq!(flight.pace, 984_375);
    }

    #[test]
    fn first_window_uses_rtt_and_is_bounded_by_picture_and_session() {
        let pace = |wire, limit, rtt, policy| {
            FirstFlight::new(wire, 700_000, limit, policy)
                .initial_window(rtt, 1_000_000)
                .pace
        };
        let large = 199_439;
        let policy = FlightPolicy::Windowed;
        assert_eq!(pace(large, 30_000_000, 0, policy), 875_000);
        assert_eq!(pace(large, 30_000_000, 180_000, policy), 875_000);
        assert_eq!(pace(large, 30_000_000, 50_000, policy), 3_840_000);
        assert_eq!(pace(large, 30_000_000, 5_000, policy), 4_000_000);
        assert_eq!(pace(large, 2_000_000, 5_000, policy), 2_000_000);
        assert_eq!(pace(1_000, 30_000_000, 5_000, policy), 40_000);
        assert_eq!(
            pace(large, 30_000_000, 50_000, FlightPolicy::Stalled),
            875_000
        );
    }

    #[test]
    fn advancing_train_does_not_resend_the_tail_while_each_original_is_arriving() {
        // ms-02683，51 ms 往返。186 kbps 上仅一片的串行化就需约 52 ms。
        let mut flight = FirstFlight::new(35_709, 700_000, 30_000_000, FlightPolicy::ShortProgress)
            .with_capture_time(Time::ZERO)
            .initial_window(51_000, 1_000_000);
        let mut packets = report(52_000);
        for packet in &mut packets[..3] {
            packet.sent.send_time = Time::ZERO;
        }
        flight.report(Time(118_000), &packets[..1]);
        flight.report(Time(170_000), &packets[1..2]);
        // 两次有效进展。第三片尚在路上，当前不能重复排队。
        let grace = flight.resend_delay(Time::ZERO, 51_000, u64::MAX);
        assert!(51_000 + grace > 222_000, "额外等待只有 {grace} us");
        // 重复反馈不能无限延长等待。见到后发原片后立即恢复补洞。
        flight.report(Time(300_000), &packets[1..2]);
        assert_eq!(flight.resend_delay(Time::ZERO, 51_000, u64::MAX), grace);
        assert!(grace < 300_000);
        flight.report(Time(310_000), &packets[3..4]);
        assert_eq!(flight.resend_delay(Time::ZERO, 51_000, u64::MAX), 0);
    }

    #[test]
    fn tail_clock_rejects_repair_samples_and_does_not_extend_the_start_budget() {
        let mut flight =
            FirstFlight::new(35_709, 700_000, 30_000_000, FlightPolicy::ArrivalProgress)
                .with_capture_time(Time::ZERO)
                .initial_window(51_000, 1_000_000);
        let mut batch = report(52_000);
        batch[0].sent.kind = PacketKind::Retransmit;
        flight.report(Time(190_000), &batch[..1]);
        assert_eq!(flight.last_arrival, None);
        flight.report(Time(2_996_000), &batch[1..2]);
        assert_eq!(
            flight.resend_delay(Time(10_000), 51_000, u64::MAX),
            2_939_000
        );
        assert_eq!(
            flight.resend_delay(Time(3_000_000), 51_000, u64::MAX),
            102_000
        );
        assert_eq!(
            flight.resend_delay(Time(10_000), u64::MAX, u64::MAX),
            u64::MAX
        );
    }

    #[test]
    fn assembly_budget_limits_only_the_extra_wait_granted_for_progress() {
        // 首次实收反映的是对端在发送后迟来的反馈。长往返已经耗尽组帧余量，
        // 不应再以进展为由延后原本要发的重传。
        let grace = |rtt: u64, at, queue| {
            let mut flight =
                FirstFlight::new(51_987, 700_000, 30_000_000, FlightPolicy::BoundedProgress)
                    .with_capture_time(Time::ZERO)
                    .initial_window(rtt, 1_000_000);
            flight.report(Time(at), &simultaneous(52_000)[..2]);
            flight.resend_delay(
                Time::ZERO,
                rtt,
                super::super::FRAME_DEADLINE_US.saturating_sub(rtt.saturating_add(queue)),
            )
        };
        assert_eq!(grace(180_000, 480_000, 0), 360_000);
        assert_eq!(grace(51_000, 230_000, 0), 199_000);
        assert!(grace(51_000, 170_000, 0) > 102_000);
        assert_eq!(grace(51_000, 230_000, 39_000), 160_000);
        assert_eq!(grace(51_000, 230_000, u64::MAX), 102_000);
    }

    #[test]
    fn a_new_original_restarts_the_inactivity_clock_without_spending_the_repair_round() {
        // 累计发送已超过 250 ms，接收端仍持续取得新原片。不能把整个组帧期
        // 锚定在发送 t=0 的第一片，也不能侵占最后一次补洞所需的往返。
        let mut flight = FirstFlight::new(35_709, 700_000, 30_000_000, FlightPolicy::FreshProgress)
            .with_capture_time(Time::ZERO)
            .initial_window(51_000, 1_000_000);
        let batch = simultaneous(52_000);
        flight.report(Time(282_000), &batch[..2]);
        let extra = |room| flight.resend_delay(Time::ZERO, 51_000, room);
        assert!(extra(199_000) >= 298_000);
        assert_eq!(extra(55_000), 286_000);
        assert_eq!(extra(51_000), 102_000);
        assert_eq!(extra(0), 102_000);
    }

    fn calibrated_flight(limit: u64) -> FirstFlight {
        FirstFlight::new(35_709, 700_000, limit, FlightPolicy::Calibrated)
            .with_capture_time(Time::ZERO)
            .initial_window(51_000, 1_000_000)
    }

    fn simultaneous(spacing: u64) -> Vec<PacketResult> {
        let mut packets = report(spacing);
        for packet in &mut packets {
            packet.sent.send_time = Time::ZERO;
        }
        packets
    }

    #[test]
    fn calibrated_pair_can_restore_the_probe_but_cannot_claim_a_completed_train() {
        // 首批只回两片。不能继续用 188 kbps 走完一个窗口，也不能以一对包定容。
        let mut f = calibrated_flight(30_000_000);
        let batch = simultaneous(1_250);
        let start = f.pace;
        f.report(Time(67_000), &batch[..2]);
        assert!(f.initial_train && !f.measured_train);
        assert!(f.pace > start && f.pace <= 3 * start);
        let next = f.pace;
        f.report(Time(77_000), &[]);
        assert_eq!(f.pace, next);
        let mut narrow = calibrated_flight(30_000_000);
        narrow.report(Time(170_000), &simultaneous(52_000)[..2]);
        assert_eq!(narrow.pace, start);
        let mut tied = calibrated_flight(30_000_000);
        tied.report(Time(67_000), &simultaneous(0)[..2]);
        assert_eq!(tied.pace, start);
        let mut limited = calibrated_flight(250_000);
        limited.report(Time(67_000), &batch[..2]);
        assert_eq!(limited.pace, 250_000);
    }

    #[test]
    fn calibrated_train_can_exceed_the_blind_budget_only_inside_the_window_and_session_limit() {
        let batch = simultaneous(1_250);
        let mut f = calibrated_flight(30_000_000);
        let blind = f.ceiling;
        f.report(Time(67_000), &batch[..3]);
        assert!(f.measured_train && !f.initial_train);
        assert!(f.pace > blind, "仍然按空链路预算 {} bps 发送", f.pace);
        assert!(f.pace <= 2 * 12_000 * 8_000_000 / 51_000);
        let mut capped = calibrated_flight(1_700_000);
        capped.report(Time(67_000), &batch[..3]);
        assert_eq!(capped.pace, 1_700_000);
        let mut narrow = calibrated_flight(30_000_000);
        narrow.report(Time(233_000), &simultaneous(52_000)[..3]);
        assert_eq!(narrow.pace, 181_538);
    }

    #[test]
    fn short_train_keeps_a_measurable_group_without_spending_two_extra_packets_at_zero() {
        // ms-02683 种子 4 的首图。每个完整原片 1194 字节，首批第三片到达前不再攒整组额度。
        let mut first = FirstFlight::new(35_709, 700_000, 30_000_000, FlightPolicy::ShortTrain)
            .initial_window(51_000, 1_000_000);
        let mut pacer = crate::pacer::Pacer::new(Time::ZERO);
        let packets = (0..26)
            .map(|i| super::super::Outgoing {
                flags: 0,
                kind: PacketKind::Media,
                fragment: Some((1, i)),
                body: vec![0; 1194 - super::super::HEADER_LEN],
            })
            .collect();
        pacer.push(packets);
        assert_eq!(first.take_ready(Time::ZERO, &mut pacer).len(), 3);
        assert!(first.take_ready(Time(10_000), &mut pacer).is_empty());
        assert_eq!(first.take_ready(Time(51_000), &mut pacer).len(), 1);
        assert!(pacer.next_due(Time(51_000), first.pace).unwrap() > Time(51_000));
        let mut batch = report(48_000);
        for packet in &mut batch {
            packet.sent.send_time = Time::ZERO;
        }
        first.report(Time(208_000), &batch[..3]);
        assert!(first.measured_train);
        assert_eq!(first.pace, 196_666);
    }

    #[test]
    fn arrival_clock_waits_for_serialization_evidence_then_refills_at_receiver_rate() {
        let init = |limit| {
            FirstFlight::new(63000, 700000, limit, FlightPolicy::ArrivalClock)
                .initial_window(180000, 1000000)
        };
        let mut s = init(30000000);
        assert_eq!(s.pace, 160000);
        let mut batch = report(48000);
        for packet in &mut batch {
            packet.sent.send_time = Time(160);
        }
        s.report(Time(200000), &batch[..2]);
        assert_eq!(s.pace, 160000);
        s.report(Time(300000), &batch[2..3]);
        assert_eq!(s.pace, 196666);
        assert!(!s.initial_train);
        assert_eq!(s.remaining, 63000 - 3 * 1200);
        s.report(Time(400000), &batch[3..]);
        assert_eq!(s.pace, 196666);
        let mut cap = init(130000);
        cap.report(Time(300000), &batch);
        assert_eq!(cap.pace, 130000);
        let mut later = report(48_000);
        for (i, r) in later.iter_mut().enumerate() {
            r.sent.send_time = Time(400_000 + 48_000 * i as u64);
        }
        s.report(Time(950_000), &later);
        assert!(s.pace < 230_000, "已知包间距之后不许三倍加速");
    }

    #[test]
    fn missing_or_coalesced_reports_cannot_create_capacity_or_block_fallback() {
        let mut s = FirstFlight::new(63000, 700000, 30000000, FlightPolicy::ArrivalClock)
            .initial_window(180000, 1000000);
        let mut same = report(0);
        for packet in &mut same {
            packet.sent.send_time = Time::ZERO;
        }
        s.report(Time(300000), &same);
        assert_eq!(s.pace, 160000);
        assert!(s.initial_train);
        let later = report(20000);
        s.report(Time(500000), &later);
        assert!(!s.initial_train);
        assert!(s.pace > 0);
        assert!(
            FirstFlight::new(63000, 700000, 30000000, FlightPolicy::ArrivalClock)
                .initial_window(u64::MAX, 1000000)
                .pace
                > 0
        );
    }

    #[test]
    fn an_unconfirmed_tail_observes_report_lag_but_an_actual_hole_does_not_wait() {
        let mut s = FirstFlight::new(63000, 700000, 30000000, FlightPolicy::ArrivalClock);
        let batch = report(48000);
        assert_eq!(s.resend_delay(Time::ZERO, 180000, u64::MAX), 180000);
        s.report(Time(400000), &batch[..3]);
        assert_eq!(s.resend_delay(Time(20000), 180000, u64::MAX), 360000);
        assert_eq!(s.resend_delay(Time(10000), 180000, u64::MAX), 0);
        s.report(Time(410000), &batch[7..8]);
        assert_eq!(s.resend_delay(Time(70000), 180000, u64::MAX), 340000);
        s.report(Time(510000), &batch[..2]);
        assert_eq!(s.resend_delay(Time(70000), 180000, u64::MAX), 340000);
        assert_eq!(s.resend_delay(Time(70000), u64::MAX, u64::MAX), u64::MAX);
    }
}
