//! 原尺寸首帧的发送节奏。只管首帧发送节奏，不把未闭合帧当成容量样本。

use crate::cc::report::{PacketKind, PacketResult};
use crate::Time;

#[derive(Debug, Default)]
pub(super) enum Start {
    #[default]
    Off,
    Armed,
    Sending(FirstFlight),
    Delivered,
    Draining(Time),
}

// 长窗记录首图期间实际交付的字节。与短窗一样，接收端最早同刻的一批
// 没有占用其后的跨度。乱序到达的更早包会让原起点变成普通交付。
#[derive(Debug)]
struct Delivery {
    first: Time,
    last: Time,
    initial_bytes: u64,
    bytes: u64,
}

impl Delivery {
    fn new(at: Time) -> Self {
        Self {
            first: at,
            last: at,
            initial_bytes: 0,
            bytes: 0,
        }
    }

    fn add(&mut self, at: Time, size: u32) {
        if at < self.first {
            self.first = at;
            self.initial_bytes = 0;
        }
        if at == self.first {
            self.initial_bytes = self.initial_bytes.saturating_add(u64::from(size));
        }
        self.last = self.last.max(at);
        self.bytes = self.bytes.saturating_add(u64::from(size));
    }

    fn bps(&self) -> Option<u64> {
        self.bytes
            .saturating_sub(self.initial_bytes)
            .saturating_mul(8_000_000)
            .checked_div(self.last.since(self.first))
    }
}

#[derive(Debug)]
pub(super) struct FirstFlight {
    pub pace: u64,
    pub last_wire: Option<Time>,
    steady_rate: Option<u64>,
    missing: bool,
    first_send: Option<Time>,
    wire: u64,
    initial_pace: u64,
    one_way_us: u64,
    delivery: Option<Delivery>,
    ceiling: u64,
    constrained: bool,
    window_loss: bool,
    loss_without_stretch: bool,
    saw_stretch: bool,
    since: Time,
    remaining: u64,
    deadline: Time,
    newest_ack: Option<Time>,
    samples: Vec<(Time, Time, u32)>,
}

impl FirstFlight {
    pub fn new(wire: u64, start: u64, limit: u64) -> Self {
        // 按实际分片量算出 200 ms 发完需要的速率。它只是探测上界。
        let ceiling = wire.saturating_mul(40).min(limit).max(1);
        let pace = (start.saturating_mul(5) / 4).min(ceiling).max(1);
        Self {
            pace,
            ceiling,
            last_wire: None,
            steady_rate: None,
            missing: false,
            first_send: None,
            wire,
            initial_pace: pace,
            one_way_us: 0,
            delivery: None,
            constrained: false,
            window_loss: false,
            loss_without_stretch: false,
            saw_stretch: false,
            since: Time::ZERO,
            remaining: wire,
            deadline: Time::ZERO,
            newest_ack: None,
            samples: Vec::new(),
        }
    }

    pub fn with_capture_time(mut self, started: Time) -> Self {
        self.deadline = started.plus(3_000_000);
        self
    }

    // 按 RFC 9002 §7.2 的初始窗口和 §7.7 的节奏计算。这里只取其数量级作首图原片探测上限，
    // 不增加传输层的拥塞窗口。原速率已能在一次往返送完初始窗口时，保留它直接观察交付。
    pub fn initial_window(mut self, rtt_us: u64, start_bps: u64) -> Self {
        self.one_way_us = rtt_us / 2;
        if rtt_us == 0 {
            return self;
        }
        let mtu = u64::try_from(crate::proto::MAX_DATAGRAM).unwrap_or(1200);
        let window = (10 * mtu).min((2 * mtu).max(14_720));
        let per_rtt = window.saturating_mul(8_000_000) / rtt_us;
        if self.pace < per_rtt {
            let bound = start_bps.saturating_mul(super::START_PROBE_FIRST_SCALE);
            let probe = per_rtt.saturating_mul(2).min(bound).min(self.ceiling);
            self.pace = self.pace.max(probe);
        }
        self.initial_pace = self.pace;
        self
    }

    // 按同一发送时钟计时。已确认字节之外的部分一律算尚待发送，包含排队、在途和可能丢失的原片。
    // 只用于选择探测动作。未收到回执不视作交付，超时也不能替代实际解码验收。
    fn fits(&self, now: Time) -> bool {
        let budget = self.deadline.since(now);
        u128::from(self.remaining) * 8_000_000 <= u128::from(budget) * u128::from(self.pace)
    }

    // 接收端请求所有尚未收到的分片，可能包括仍在路上的尾部。等更晚发的原包
    // 确实到了再补洞。尾包没有更晚的证据，最多多等一个往返。
    pub fn resend_delay(&self, sent: Time, rtt: u64) -> u64 {
        if self.newest_ack.is_some_and(|at| at > sent) {
            0
        } else {
            rtt
        }
    }

    pub fn report(&mut self, now: Time, results: &[PacketResult]) {
        let ack = results
            .iter()
            .filter(|r| r.sent.frame == Some(1) && r.recv_time.is_some())
            .map(|r| r.sent.send_time)
            .max();
        self.newest_ack = self.newest_ack.max(ack);
        for result in results {
            // 只在首个 IDR 未闭合时存在。此时重传也经过同一节奏器和路径。
            // 每个发送序号由历史结算一次。重传只提供速度证据，不消除未确认的原图字节。
            let original = result.sent.frame == Some(1);
            let repair = result.sent.kind == PacketKind::Retransmit;
            if !original && !repair {
                continue;
            }
            let sent = result.sent.send_time;
            self.first_send = Some(self.first_send.map_or(sent, |first| first.min(sent)));
            if result.recv_time.is_none() {
                self.missing = true;
                self.steady_rate = None;
            }
            if original && result.recv_time.is_some() {
                self.remaining = self.remaining.saturating_sub(u64::from(result.sent.size));
            }
            // 旧节奏下的包仍属于本张图。发送历史只会结算每个序号一次。
            if let Some(at) = result.recv_time {
                self.delivery
                    .get_or_insert_with(|| Delivery::new(at))
                    .add(at, result.sent.size);
            }
            if result.sent.send_time < self.since {
                continue;
            }
            let Some(arrived) = result.recv_time else {
                // 等收发跨度有效后再判断拥塞，避免同一轮连续减半。
                self.window_loss = true;
                continue;
            };
            self.samples
                .push((result.sent.send_time, arrived, result.sent.size));
        }
        let Some((sent, received, bps)) = self.window() else {
            return;
        };
        // 单程时钟不对齐，只比较跨度。确认瓶颈后，只有下一轮实际发送的包可证明恢复。
        let stretched = received > sent.saturating_mul(11) / 10;
        let steady_loss = self.window_loss && !stretched;
        let persistent_loss = self.loss_without_stretch && steady_loss;
        self.loss_without_stretch = steady_loss;
        self.saw_stretch |= stretched;
        self.steady_rate = self.steady_delivery(bps);
        let can_probe = !self.saw_stretch && !self.fits(now);
        if stretched {
            self.pace = self.pace.min(bps.saturating_mul(95) / 100).max(1);
            self.constrained = true;
        } else if can_probe && persistent_loss {
            self.probe_after_loss(now, bps);
        } else if !self.constrained || !self.fits(now) {
            self.grow(now, bps);
        }
        self.samples.clear();
        self.window_loss = false;
        self.since = now;
    }

    // 只在实测交付低于起步节奏、且足够按期交付整图时保护当前发送。
    // 首次发送扣除了采集和编码，另预留半个往返。时钟不同步，只比较本端时差。
    // 长短窗偏差超过已有拉长阈值或报告缺片时，保留原来的恢复策略。
    fn steady_delivery(&self, short_bps: u64) -> Option<u64> {
        if self.missing || !self.saw_stretch {
            return None;
        }
        let long_bps = self.delivery.as_ref()?.bps()?;
        let budget = self
            .deadline
            .since(self.first_send?)
            .saturating_sub(self.one_way_us);
        (long_bps < self.initial_pace
            && short_bps.abs_diff(long_bps) <= long_bps / 10
            && u128::from(long_bps) * u128::from(budget) >= u128::from(self.wire) * 8_000_000)
            .then_some(long_bps)
    }

    pub fn idle_deadline(&self, gap_us: u64) -> Option<Time> {
        self.steady_rate?;
        Some(self.last_wire?.plus(gap_us))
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

    fn grow(&mut self, now: Time, delivered: u64) {
        let proven = delivered.min(self.pace);
        // 已过首图期限、曾经拉长又有缺包时，短窗平稳可能只是排队消退。
        // 仍允许按实测交付探测恢复，沿用受限时的增幅，不再按首次起步加速。
        let late_recovery = now >= self.deadline && self.saw_stretch && self.missing;
        let target = if late_recovery || (self.window_loss && self.constrained) {
            proven.saturating_mul(5) / 4
        } else if self.window_loss {
            proven.saturating_mul(3) / 2
        } else {
            proven.saturating_mul(3)
        };
        let mut next = self.pace.max(target);
        if let Some(bps) = self.steady_rate {
            // 刚解除限速时允许试回前次预留的 5% 余量。之后按连续交付修正。
            let recover = if self.constrained {
                proven.saturating_mul(100) / 95
            } else {
                0
            };
            next = next.min(bps.max(recover)).max(1);
        }
        self.constrained = false;
        self.pace = next.min(self.ceiling);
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

    #[test]
    fn reordered_first_batch_has_no_duration_on_the_delivery_clock() {
        let mut d = Delivery::new(Time(5_000));
        d.add(Time(5_000), 800);
        d.add(Time(5_000), 400);
        assert_eq!(d.bps(), None);
        d.add(Time(1_000), 1_200);
        d.add(Time(1_000), 1_200);
        assert_eq!(d.bps(), Some(2_400_000));
        d.add(Time(9_000), 800);
        assert_eq!(d.bps(), Some(2_000_000));
    }

    #[test]
    fn one_quiet_interval_cannot_triple_the_rate_after_queue_growth() {
        let mut f = FirstFlight::new(233_714, 700_000, 30_000_000).with_capture_time(Time::ZERO);
        f.saw_stretch = true;
        f.constrained = true;
        f.pace = 665_000;
        let mut d = Delivery::new(Time(0));
        d.add(Time(0), 1_200);
        d.add(Time(400_000), 35_000);
        f.delivery = Some(d);
        f.first_send = Some(Time(112_650));
        f.one_way_us = 90_000;
        f.steady_rate = f.steady_delivery(675_635);
        assert_eq!(f.steady_rate, Some(700_000));
        f.grow(Time(700_000), 675_635);
        assert_eq!(f.pace, 700_000);
        f.grow(Time(800_000), 712_000);
        assert_eq!(f.pace, 700_000);
    }

    #[test]
    fn loss_changed_service_and_impossible_deadline_keep_the_recovery_path() {
        let mut f = FirstFlight::new(210_000, 700_000, 30_000_000)
            .with_capture_time(Time::ZERO)
            .initial_window(180_000, 1_000_000);
        let mut d = Delivery::new(Time(0));
        d.add(Time(1_000_000), 87_500);
        f.delivery = Some(d);
        f.first_send = Some(Time(510_000));
        assert_eq!(f.steady_delivery(700_000), None);
        f.saw_stretch = true;
        assert_eq!(f.steady_delivery(630_000), Some(700_000));
        assert_eq!(f.steady_delivery(770_001), None);
        f.first_send = Some(Time(510_001));
        assert_eq!(f.steady_delivery(700_000), None);
        f.first_send = Some(Time(0));
        f.initial_pace = 700_000;
        assert_eq!(f.steady_delivery(700_000), None);
        f.initial_pace = 875_000;
        f.steady_rate = f.steady_delivery(700_000);
        f.last_wire = Some(Time(910_000));
        assert_eq!(f.idle_deadline(2_000_000), Some(Time(2_910_000)));
        let mut lost = report(10_000);
        lost[0].recv_time = None;
        f.report(Time(1_200_000), &lost[..1]);
        assert_eq!(f.idle_deadline(2_000_000), None);
        assert_eq!(f.steady_delivery(700_000), None);
    }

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
    fn only_new_delivery_can_raise_the_pace() {
        let mut f = FirstFlight::new(240_000, 700_000, 2_000_000);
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
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000);
        let initial = f.pace;
        let mut sample = report(10_000);
        for p in &mut sample {
            p.sent.send_time = Time(p.sent.send_time.micros().saturating_sub(30_000));
            p.recv_time = Some(p.sent.send_time.plus(800_000));
        }
        f.report(Time(200_000), &sample);
        assert_eq!(f.pace, 3 * 960_000.min(initial));
        assert_eq!(f.resend_delay(Time(30_000), 180_000), 0);
        assert_eq!(f.resend_delay(Time(40_000), 180_000), 180_000);
    }

    #[test]
    fn a_send_burst_can_arrive_as_separate_packets() {
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000);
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
        let mut flight = FirstFlight::new(240_000, 700_000, 30_000_000);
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
        let mut f = FirstFlight::new(240_000, 700_000, 875_000);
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

    // ms24-00194 在首图时限过后仍出现 110259 → 330777 → 992331 bps。
    // 一轮平稳只证实这一轮的速度。已见拉长和缺片时按受限恢复探测，仍须能升速。
    #[test]
    fn late_clean_window_after_stretch_and_loss_does_not_trigger_another_startup_burst() {
        let recover = |now, lost| {
            let mut flight =
                FirstFlight::new(269_714, 700_000, 30_000_000).with_capture_time(Time(100_000));
            let mut slow = report(30_000);
            for p in &mut slow {
                p.sent.send_time = p.sent.send_time.plus(200_000);
            }
            if lost {
                slow.get_mut(2).unwrap().recv_time = None;
            }
            flight.report(Time(600_000), &slow);
            let low = flight.pace;
            let mut clean = report(10_000);
            for p in &mut clean {
                let offset = u64::from(p.sent.seq) * 30_000;
                p.sent.send_time = Time(2_700_000 + offset);
                p.sent.seq += 8;
                p.recv_time = Some(Time(4_500_000 + offset));
            }
            flight.report(Time(now), &clean);
            (low, flight.pace)
        };
        let (low, after) = recover(3_100_000, true);
        assert_eq!(after, low * 5 / 4);
        assert_eq!(recover(3_099_999, true).1, low * 3);
        let (low, clean) = recover(3_100_000, false);
        assert_eq!(clean, low * 3);
    }

    #[test]
    fn random_loss_bounds_growth_using_only_delivered_bytes() {
        let mut f = FirstFlight::new(240_000, 700_000, 30_000_000);
        let mut sample = report(10_000);
        sample.get_mut(2).unwrap().recv_time = None;
        f.report(Time(300_000), &sample);
        let delivered = 6_u64 * 1200 * 8_000_000 / 70_000;
        assert_eq!(f.pace, delivered * 3 / 2);
    }

    #[test]
    fn measured_service_that_fits_the_budget_does_not_need_another_burst() {
        let mut f =
            FirstFlight::new(200_000, 700_000, 30_000_000).with_capture_time(Time(5_000_000));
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
        let mut f =
            FirstFlight::new(50_000, 700_000, 30_000_000).with_capture_time(Time(10_000_000));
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

    // ms24-00098 第 50 到 56 号包。瓶颈消退后，重传在 1094 ms 已证实链路重新流动，
    // 而首批新原包 2 秒之后才发出。重传不得冒充已交付的原图或尾部进度。
    #[test]
    fn repair_service_can_restart_a_blocked_flight_without_claiming_image_progress() {
        let mut flight =
            FirstFlight::new(254_131, 700_000, 30_000_000).with_capture_time(Time::ZERO);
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
    #[test]
    fn consecutive_loss_does_not_displace_a_recent_bottleneck_measurement() {
        let mut flight =
            FirstFlight::new(254_131, 700_000, 30_000_000).with_capture_time(Time::ZERO);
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
        let mut flight =
            FirstFlight::new(254_131, 700_000, 30_000_000).with_capture_time(Time::ZERO);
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
        let pace = |wire, limit, rtt| {
            FirstFlight::new(wire, 700_000, limit)
                .initial_window(rtt, 1_000_000)
                .pace
        };
        let large = 199_439;
        assert_eq!(pace(large, 30_000_000, 0), 875_000);
        assert_eq!(pace(large, 30_000_000, 180_000), 875_000);
        assert_eq!(pace(large, 30_000_000, 50_000), 3_840_000);
        assert_eq!(pace(large, 30_000_000, 5_000), 4_000_000);
        assert_eq!(pace(large, 2_000_000, 5_000), 2_000_000);
        assert_eq!(pace(1_000, 30_000_000, 5_000), 40_000);
    }
}
