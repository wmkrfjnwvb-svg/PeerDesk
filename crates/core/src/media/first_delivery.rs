//! 只给首幅原尺寸 IDR 已经编码好的原片定节奏，不更改后续码率预算。
use super::first_spacing::Spacing;
use super::repair_clock::RepairClock;
use super::{START_PROBE_MAX_US, START_PROBE_SPAN_US, START_PROBE_STEP};
use crate::cc::delivery::{Drain, Evidence, State, Window};
use crate::cc::report::{PacketKind, PacketResult};
use crate::framecc::MIN_SPAN_US;
use crate::Time;

/// 一份原片回执触发的首图调速。窗口是决策输入，其余调速字段是决策后的状态。
#[derive(Clone, Copy, Debug)]
pub struct FirstDelivery {
    pub frame: u32,
    pub sample: Evidence,
    pub missing: bool,
    pub pace_bps: u64,
    pub since: Option<Time>,
    pub growth_us: Option<u64>,
    pub confirming: bool,
    pub grant_bytes: Option<u64>,
}

#[derive(Debug)]
pub(super) struct Prefix {
    pub pace: u64,
    pub frame: u32,
    submitted: usize,
    floor: u64,
    limit: u64,
    window: Window,
    originals: Window,
    since: Option<Time>,
    newest_ack: Option<Time>,
    progress: RepairClock,
    first_original: Option<u32>,
    loss: bool,
    constraint: Option<Constraint>,
    grant: Option<Grant>,
    spacing: Option<Spacing>,
    checked_spacing: bool,
}

/// 仅在解除首图积压限速后，允许按新速率发送一个已核实的窗口。
#[derive(Debug)]
struct Grant {
    prior: u64,
    target: u64,
    spent_at: Option<Time>,
    remaining: u64,
    until: Time,
}

/// 记录见过的最大时延增长，不把两地时钟相减，也不假设知道绝对排队量。
#[derive(Debug)]
struct Constraint {
    growth_us: u64,
    after: Time,
    confirm: Option<Drain>,
}

impl Constraint {
    fn arm(&mut self, now: Time, proof: Drain) {
        self.confirm = Some(proof);
        self.after = now;
    }

    fn proof(&self, now: Time, start: Time, originals: &Window) -> Option<Drain> {
        let floor = Time(now.micros().saturating_sub(START_PROBE_MAX_US));
        let from = self.after.plus(1).max(floor);
        originals.contraction(from, start, self.growth_us.saturating_add(MIN_SPAN_US))
    }

    /// 旧在途片不报速率。只有连续交付且之后再有独立确认，才能复用已消退的排队时长。
    fn inflight(&mut self, now: Time, sent: Time, originals: &Window) -> bool {
        if self.confirm.is_some() || sent <= self.after {
            return false;
        }
        let Some(first) = self.proof(now, sent, originals) else {
            return false;
        };
        self.arm(now, first);
        true
    }

    /// 压缩只允许复查，不能直接升速。再有一整窗独立交网的正常交付才解除。
    fn verified_span(
        &mut self,
        now: Time,
        sample: Evidence,
        complete_start: Option<Time>,
        originals: &Window,
    ) -> Option<u64> {
        let pending = self.confirm.take();
        let start = complete_start?;
        let shrink = sample.send_us.saturating_sub(sample.receive_us);
        if let Some(drain) = pending.filter(|p| {
            shrink <= MIN_SPAN_US
                && now <= p.start.plus(START_PROBE_MAX_US)
                && p.sustained(originals, start, START_PROBE_SPAN_US)
        }) {
            // 只给持续交付超过一窗的部分计时。额外试发时长不超过已消退的排队增长。
            // 试发至多为原速两倍，故额外字节至多复用原速在这段增长期内能发出的量。
            let recovered = drain
                .receive_us
                .saturating_sub(START_PROBE_SPAN_US)
                .min(self.growth_us);
            return Some(sample.send_us.saturating_add(recovered));
        }
        // 现窗的压缩只能请求复查。它可能混有接收合批，没有跨窗持续交付的证据。
        if shrink > self.growth_us.saturating_add(MIN_SPAN_US) {
            self.arm(now, Drain::compressed(start));
        } else if let Some(proof) = self.proof(now, start, originals) {
            self.arm(now, proof);
        } else {
            let floor = Time(now.micros().saturating_sub(START_PROBE_MAX_US));
            if let Some(proof) = originals.lower_transit(
                self.after.plus(1).max(floor),
                start,
                self.growth_us.saturating_add(MIN_SPAN_US),
                START_PROBE_SPAN_US,
            ) {
                self.arm(now, proof);
            }
        }
        None
    }
}

impl Prefix {
    /// 只在没有后继原片证明缺口时参考刚刚实际经历的反馈时长。
    /// 合批、迟报都可能拉长一次样本，额外修正不超过一轮往返。
    pub fn repair_wait(&self, now: Time, sent: Time, base: u64, rtt: u64) -> u64 {
        let tail = self.tail_wait(sent, rtt);
        let observed = self.progress.turn(now, sent, rtt);
        let turn = observed
            .unwrap_or(base)
            .clamp(base, base.saturating_add(tail));
        turn.saturating_add(tail)
    }

    /// 复用 6a763df 的尾片判断。收到更晚交网的原包才有缺洞证据，末尾最多再等一次往返。
    pub fn tail_wait(&self, sent: Time, rtt: u64) -> u64 {
        if self.newest_ack.is_some_and(|at| at > sent) {
            0
        } else {
            rtt
        }
    }

    #[cfg(test)]
    fn new(rate: u64, floor: u64, max: u64, wire: u64) -> Self {
        Self::for_frame(1, rate, floor, max, wire)
    }

    pub fn for_frame(frame: u32, rate: u64, floor: u64, max: u64, wire: u64) -> Self {
        // 用一次既有启动探测时长送完整图的速率作为上界，保留配置的上下限。
        let limit = (wire.saturating_mul(8_000_000) / START_PROBE_SPAN_US).clamp(floor, max);
        Self {
            pace: rate.clamp(floor, limit),
            frame,
            submitted: 0,
            floor,
            limit,
            window: Window::default(),
            originals: Window::default(),
            since: None,
            newest_ack: None,
            progress: RepairClock::default(),
            first_original: None,
            loss: false,
            constraint: None,
            grant: None,
            spacing: None,
            checked_spacing: false,
        }
    }

    pub fn settled(self, now: Time, rtt_us: u64) -> Proof {
        Proof {
            until: now.plus(rtt_us),
            originals: self.originals,
        }
    }

    /// 第一份反馈可能整份丢失，最早收到的回执未必对应最早交网的原片。
    /// 给接收端可能持有的符号数取保守上界。副本也按一个全新符号计。
    pub fn sending_rate(&self) -> u64 {
        self.spacing
            .as_ref()
            .and_then(Spacing::rate)
            .unwrap_or(self.pace)
    }

    pub fn submitted(&mut self, packet: super::SentPacket) {
        if let Some(check) = &mut self.spacing {
            check.sent(self.frame, packet);
        }
        if !matches!(packet.kind, PacketKind::Probe(_)) {
            self.submitted = self.submitted.saturating_add(1);
        }
        if packet.frame == Some(self.frame) {
            self.original_sent(packet.seq);
        }
        self.account(packet.send_time, packet.size);
    }

    pub fn incomplete(&self, originals: usize) -> bool {
        self.submitted < originals
    }

    fn original_sent(&mut self, seq: u32) {
        self.first_original.get_or_insert(seq);
    }

    /// 在真实交网后扣除含头字节，控制节拍也检查有效期。一次出队的尾包可能越界。
    pub fn account(&mut self, now: Time, bytes: u32) {
        if self
            .spacing
            .as_ref()
            .is_some_and(|s| now > s.until || s.finished())
        {
            let service = self
                .spacing
                .take()
                .filter(|s| now <= s.until)
                .and_then(|s| s.service());
            if let Some(rate) = service.filter(|&r| r > self.pace) {
                self.pace = rate;
                self.constraint = None;
            }
            self.since = Some(now);
            self.window = Window::default();
            self.loss = false;
        }
        let Some(grant) = &mut self.grant else {
            return;
        };
        grant.remaining = grant.remaining.saturating_sub(u64::from(bytes));
        if now > grant.until {
            self.pace = grant.prior;
            self.grant = None;
        } else if grant.remaining == 0 {
            self.pace = grant.prior;
            grant.spent_at.get_or_insert(now);
        }
    }

    pub fn observe(&mut self, now: Time, packets: &[PacketResult]) -> FirstDelivery {
        if let Some(check) = &mut self.spacing {
            check.reported(packets);
        }
        self.account(now, 0);
        let previous = self.newest_ack;
        for p in packets {
            self.progress
                .observe(now, p, self.frame, self.first_original);
            if p.sent.kind != PacketKind::Media
                || p.sent.frame != Some(self.frame)
                || p.sent.send_time > now
            {
                continue;
            }
            self.originals.reported(now, std::slice::from_ref(p));
            if p.recv_time.is_some() {
                self.newest_ack = self.newest_ack.max(Some(p.sent.send_time));
            }
            if self.spacing.is_some() || self.since.is_some_and(|t| p.sent.send_time <= t) {
                continue;
            }
            self.loss |= p.recv_time.is_none();
            self.window.reported(now, std::slice::from_ref(p));
        }
        if let Some(sent) = self
            .newest_ack
            .filter(|t| Some(*t) > previous && Some(*t) <= self.since)
        {
            if self
                .constraint
                .as_mut()
                .is_some_and(|c| c.inflight(now, sent, &self.originals))
            {
                self.since = Some(now);
            }
        }
        let sample = self
            .window
            .snapshot(now, START_PROBE_MAX_US, START_PROBE_MAX_US);
        let missing = self.loss;
        self.decide(now, sample);
        FirstDelivery {
            frame: self.frame,
            sample,
            missing,
            pace_bps: self.sending_rate(),
            since: self.since,
            growth_us: self.constraint.as_ref().map(|c| c.growth_us),
            confirming: self
                .constraint
                .as_ref()
                .is_some_and(|c| c.confirm.is_some()),
            grant_bytes: self.grant.as_ref().map(|g| g.remaining),
        }
    }

    fn decide(&mut self, now: Time, sample: Evidence) {
        let State::Measured { bps } = sample.state else {
            return;
        };
        if sample.send_us < START_PROBE_SPAN_US {
            return;
        }
        // 即使尚有余额也先归还试发速度。缺片时不能把临时速度留到下一窗。
        let trial = self.grant.take();
        if let Some(grant) = &trial {
            self.pace = grant.prior;
        }
        // 首批陈旧或只看到同刻突发的后半段时，不允许按残缺窗口探高。
        if self.since.is_none() {
            self.loss |= self
                .first_original
                .is_some_and(|seq| !self.window.has_start_or_paced_sample(sample, seq));
        }
        // 缺片只禁止这个窗口探高。后续必须有新交网的一整窗原片，不能复用旧收据。
        // 发现排队增长时暂停探高。不能按幸存原片的吞吐再扣一次重传占用。
        if sample.receive_us > sample.send_us.saturating_add(MIN_SPAN_US) {
            let growth_us = sample.receive_us - sample.send_us;
            self.constraint = Some(Constraint {
                after: now,
                growth_us: self
                    .constraint
                    .as_ref()
                    .map_or(growth_us, |c| c.growth_us.max(growth_us)),
                confirm: None,
            });
            // 用同一批包的两端跨度估计排队增长，不需要对齐两地时钟。
            let rate = self.pace.saturating_mul(sample.send_us) / sample.receive_us;
            // 只在首窗的无损原片上区分初始批次串行化与持续积压。
            // 两段交付都快于当前节奏时，至多采用较慢一段的实测，不额外探高。
            let ceiling = if self.since.is_none() && self.first_original.is_some() && !self.loss {
                self.window
                    .initial_service(sample)
                    .unwrap_or_default()
                    .clamp(self.pace, self.limit)
            } else if let Some(grant) = trial.filter(|_| !self.loss) {
                // 加速额度已收回，不能抹去这批原片实际验证的服务能力。
                // 要求以最后一片为终点的每一段可测交付都支持新速度。
                self.window
                    .trial_service(sample, grant.spent_at.unwrap_or(now))
                    .unwrap_or_default()
                    .clamp(self.pace, grant.target)
            } else {
                self.pace
            };
            self.pace = rate.max(bps).clamp(self.floor, ceiling);
        } else {
            self.try_ramp(now, sample, bps);
        }
        self.window = Window::default();
        self.since = Some(now);
        self.loss = false;
    }

    fn try_ramp(&mut self, now: Time, sample: Evidence, bps: u64) {
        // 只探下一档。刚起步时同批发出的若干原包不能抬高探测基数。
        let next = self
            .pace
            .max(bps.min(self.pace).saturating_mul(START_PROBE_STEP))
            .min(self.limit);
        if let Some(c) = &mut self.constraint {
            let start = if self.loss {
                None
            } else {
                self.window.continuous_start(sample)
            };
            let Some(span_us) = c.verified_span(now, sample, start, &self.originals) else {
                if !self.checked_spacing
                    && c.confirm.is_none()
                    && start.is_some_and(|t| t > c.after.plus(START_PROBE_MAX_US))
                    && sample.send_us.abs_diff(sample.receive_us) <= MIN_SPAN_US
                {
                    self.spacing = Spacing::plan(now, self.pace, self.floor, self.limit);
                    self.checked_spacing = true;
                }
                return;
            };
            self.constraint = None;
            self.grant = start.map(|at| Grant {
                prior: self.pace,
                target: next,
                spent_at: None,
                remaining: next.saturating_mul(span_us) / 8_000_000,
                until: at.plus(START_PROBE_MAX_US),
            });
        } else if self.loss {
            return;
        }
        self.pace = next;
    }
}

/// 收到首图 ACK 后至多一轮往返有效。仅限下一次开编，不能推出持续容量。
#[derive(Debug)]
pub(super) struct Proof {
    until: Time,
    originals: Window,
}
impl Proof {
    pub fn consume(self, now: Time) -> Option<u64> {
        let bytes = self.originals.recent_bytes(now, START_PROBE_MAX_US);
        (now <= self.until && bytes > 0).then_some(bytes)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]
    use super::*;
    use crate::cc::report::SentPacket;

    fn report(send_start: u64, receive_step: u64) -> Vec<PacketResult> {
        (0..5u32)
            .map(|i| PacketResult {
                sent: SentPacket {
                    seq: i,
                    size: 1200,
                    kind: PacketKind::Media,
                    frame: Some(1),
                    send_time: Time(send_start + 10_000 * u64::from(i)),
                },
                recv_time: Some(Time(send_start + 200_000 + receive_step * u64::from(i))),
            })
            .collect()
    }

    fn initial_train() -> Vec<PacketResult> {
        (0..9u32)
            .map(|seq| PacketResult {
                sent: SentPacket {
                    seq,
                    size: 1200,
                    kind: PacketKind::Media,
                    frame: Some(1),
                    send_time: Time(u64::from(seq.saturating_sub(4)) * 10_000),
                },
                recv_time: Some(Time(100_000 + u64::from(seq) * 9000)),
            })
            .collect()
    }

    #[test]
    fn initial_serialization_only_authorizes_the_observed_service() {
        // 首批和后续原片分别 4800 B / 36 ms，按既有接收时间戳精度保守计量。
        let packets = initial_train();
        let mut batched = Prefix::new(875_000, 100_000, 30_000_000, 250_000);
        batched.original_sent(0);
        batched.observe(Time(300_000), &packets);
        assert_eq!(batched.pace, 1_059_310);
        let mut split = Prefix::new(875_000, 100_000, 30_000_000, 250_000);
        split.original_sent(0);
        split.observe(Time(180_000), &packets[..5]);
        split.observe(Time(350_000), &packets[5..]);
        assert_eq!(split.pace, batched.pace);
        split.observe(Time(355_000), &packets);
        assert_eq!(split.pace, batched.pace);
        let mut capped = Prefix::new(875_000, 100_000, 1_000_000, 250_000);
        capped.original_sent(0);
        capped.observe(Time(300_000), &packets);
        assert_eq!(capped.pace, 1_000_000);
    }

    #[test]
    fn service_uses_real_packet_numbers_and_requires_fresh_evidence() {
        let mut packets = initial_train();
        for packet in &mut packets {
            packet.sent.seq += 37;
        }
        let mut f = Prefix::new(875_000, 100_000, 30_000_000, 250_000);
        f.original_sent(37);
        f.original_sent(38);
        f.observe(Time(300_000), &packets);
        assert_eq!(f.pace, 1_059_310);
        let mut stale = Prefix::new(875_000, 100_000, 30_000_000, 250_000);
        stale.original_sent(37);
        stale.observe(Time(1_000_001), &packets);
        assert_eq!(stale.pace, 875_000);
    }

    #[test]
    fn missing_batch_does_not_discard_a_fresh_independent_paced_window() {
        let mut packets = report(100_000, 10_000);
        for packet in &mut packets {
            packet.sent.seq += 6;
        }
        let mut f = Prefix::new(875_000, 100_000, 30_000_000, 250_000);
        f.original_sent(0);
        f.observe(Time(360_000), &packets);
        // 早先的突发没有计入。后面五片按独立时钟均匀交网，保留原有探测。
        assert_eq!(f.pace, 1_750_000);
    }

    #[test]
    fn initial_serialization_rejects_feedback_holes_batching_and_slow_tail() {
        let mut leading = initial_train();
        leading.remove(0);
        let mut gap = initial_train();
        gap.remove(3);
        let mut lost = initial_train();
        lost[3].recv_time = None;
        let mut grouped = initial_train();
        grouped[2].recv_time = grouped[1].recv_time;
        let mut reordered = initial_train();
        reordered[2].recv_time = Some(Time(108_000));
        let mut slow = initial_train();
        slow[8].recv_time = Some(Time(181_000));
        for packets in [leading, gap, lost, grouped, reordered, slow] {
            let mut f = Prefix::new(875_000, 100_000, 30_000_000, 250_000);
            f.original_sent(0);
            f.observe(Time(300_000), &packets);
            assert!(f.pace <= 875_000);
        }
    }

    #[test]
    fn startup_requires_new_originals_after_each_decision() {
        let mut f = Prefix::new(960_000, 100_000, 1_500_000, 250_000);
        let good = report(0, 10_000);
        for kind in [
            PacketKind::Probe(3),
            PacketKind::Retransmit,
            PacketKind::Media,
        ] {
            let mut ignored = good.clone();
            for p in &mut ignored {
                p.sent.kind = kind;
                p.sent.frame = None;
            }
            f.observe(Time(240_000), &ignored);
            assert_eq!(f.pace, 960_000);
        }
        f.observe(Time(245_000), &good);
        assert_eq!(f.pace, 1_500_000);
        f.observe(Time(450_000), &report(0, 25_000));
        assert_eq!(f.pace, 1_500_000);
    }

    #[test]
    fn repair_feedback_can_time_the_path_but_cannot_credit_an_original() {
        let mut f = Prefix::new(1_000_000, 100_000, 30_000_000, 250_000);
        f.original_sent(10);
        let mut sample = report(100_000, 10_000).remove(0);
        sample.sent.kind = PacketKind::Retransmit;
        sample.sent.frame = None;
        sample.sent.seq = 9;
        f.observe(Time(480_000), &[sample]);
        assert_eq!(
            f.repair_wait(Time(500_000), Time(150_000), 180_000, 180_000),
            360_000
        );
        sample.sent.seq = 12;
        let update = f.observe(Time(490_000), &[sample]);
        assert_eq!(update.sample.packets, 0);
        assert!(f.newest_ack.is_none());
        assert_eq!(
            f.repair_wait(Time(500_000), Time(150_000), 180_000, 180_000),
            540_000
        );
        assert_eq!(
            f.repair_wait(Time(500_000), Time(90_000), 180_000, 180_000),
            360_000
        );
        f.observe(Time(660_000), &[sample]);
        assert_eq!(
            f.repair_wait(Time(700_000), Time(150_000), 180_000, 180_000),
            360_000
        );
    }

    #[test]
    fn missing_tail_waits_at_most_one_more_rtt_without_a_later_receipt() {
        let mut f = Prefix::new(1_000_000, 100_000, 30_000_000, 250_000);
        let mut packets = report(0, 10_000);
        packets[4].recv_time = None;
        f.observe(Time(245_000), &packets);
        assert_eq!(f.tail_wait(Time(0), 180_000), 0);
        assert_eq!(f.tail_wait(Time(30_000), 180_000), 180_000);
        assert_eq!(f.tail_wait(Time(40_000), 180_000), 180_000);
    }

    #[test]
    fn idle_observation_window_can_start_but_not_confirm_a_drain() {
        for gap in [false, true] {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(300_000), &paced_window(0, 15_000, 0));
            let limited = f.pace;
            // 先观察一窗平稳抵达。在决定重新开窗时，后五片已交网。
            f.observe(Time(600_000), &paced_window(310_000, 10_000, 5));
            let mut pending = paced_window(410_000, 3_000, 10);
            if gap {
                pending.remove(2);
            }
            f.observe(Time(640_000), &pending);
            assert_eq!(f.pace, limited);
            f.observe(Time(900_000), &paced_window(650_000, 10_000, 15));
            assert_eq!(f.pace, if gap { limited } else { 2 * limited });
        }
    }

    #[test]
    fn reordered_or_batched_old_receipts_cannot_arm_a_drain() {
        for offset in [0, 1] {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(300_000), &paced_window(0, 15_000, 0));
            let limited = f.pace;
            f.observe(Time(600_000), &paced_window(310_000, 10_000, 5));
            let mut pending = paced_window(410_000, 3_000, 10);
            pending[2].recv_time = Some(Time(613_000 - offset));
            f.observe(Time(640_000), &pending);
            f.observe(Time(900_000), &paced_window(650_000, 10_000, 15));
            assert_eq!(f.pace, limited);
        }
    }

    #[test]
    fn only_a_sustained_lower_transit_after_a_disordered_burst_can_request_review() {
        for (offset, hole, late, allow) in [
            (40_000, false, false, true),
            (0, false, false, false),
            (22_000, false, false, false),
            (40_000, true, false, false),
            (40_000, false, true, false),
        ] {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(300_000), &paced_window(0, 15_000, 0));
            let limited = f.pace;
            f.observe(Time(600_000), &paced_window(310_000, 10_000, 5));
            let mut burst = paced_window(360_000, 10_000 - offset / 4, 10);
            // 最后两片接收顺序颠倒，最后交网的片已和新平台同速、同延时。
            burst[3].recv_time = Some(Time(600_250 - offset));
            if hole {
                burst.remove(2);
            }
            f.observe(Time(640_000), &burst);
            assert!(f.constraint.as_ref().unwrap().confirm.is_none());
            let mut clean = paced_window(650_000, 10_000, 15);
            for p in &mut clean {
                p.recv_time = p.recv_time.map(|t| Time(t.micros() - offset));
            }
            let now = if late { 1_400_000 } else { 900_000 };
            f.observe(Time(now), &clean);
            assert_eq!(f.pace, limited);
            assert_eq!(f.constraint.as_ref().unwrap().confirm.is_some(), allow);
            let mut next = paced_window(now + 10_000, 10_000, 20);
            for p in &mut next {
                p.recv_time = p.recv_time.map(|t| Time(t.micros() - offset));
            }
            f.observe(Time(now + 260_000), &next);
            assert_eq!(f.pace, if allow { limited * 2 } else { limited });
        }
    }

    #[test]
    fn a_later_transit_step_cancels_review_even_when_confirmation_spacing_is_normal() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        let limited = f.pace;
        f.observe(Time(600_000), &paced_window(310_000, 10_000, 5));
        let mut burst = paced_window(360_000, 0, 10);
        burst[3].recv_time = Some(Time(560_250));
        f.observe(Time(640_000), &burst);
        let shifted = |start, seq, delta| {
            let mut packets = paced_window(start, 10_000, seq);
            for p in &mut packets {
                p.recv_time = p.recv_time.map(|t| Time(t.micros() - delta));
            }
            packets
        };
        let check = f.observe(Time(900_000), &shifted(650_000, 15, 40_000));
        assert!(check.confirming);
        // 两窗内的收发间距都一样，第二窗的所有片却比前一窗慢了 12 ms。
        let result = f.observe(Time(1_160_000), &shifted(910_000, 20, 28_000));
        assert_eq!(result.pace_bps, limited);
        assert!(result.grant_bytes.is_none());
    }

    #[test]
    fn a_compressed_leading_edge_is_not_the_end_of_the_older_steady_window() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        f.observe(Time(600_000), &paced_window(310_000, 10_000, 5));
        let mut burst = paced_window(360_000, 500, 10);
        burst.extend(paced_window(410_000, 500, 15));
        for (i, p) in burst.iter_mut().enumerate() {
            p.recv_time = Some(Time(560_000 + i as u64 * 500));
        }
        burst[9].recv_time = Some(Time(563_750));
        f.observe(Time(640_000), &burst);
        assert!(f.constraint.as_ref().unwrap().confirm.is_none());
        let mut clean = paced_window(650_000, 10_000, 20);
        for p in &mut clean {
            p.recv_time = p.recv_time.map(|t| Time(t.micros() - 86_000));
        }
        let proof = f.observe(Time(900_000), &clean);
        assert!(proof.confirming);
        assert!(proof.grant_bytes.is_none());
    }

    #[test]
    fn a_long_clean_drain_can_reuse_at_most_the_previous_queue_growth_once() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        let limited = f.pace;
        f.observe(Time(600_000), &paced_window(310_000, 10_000, 5));
        let packets: Vec<_> = (0..15_u32)
            .map(|i| {
                let mut p = paced_window(410_000 + u64::from(i) * 10_000, 10_000, 10 + i)[0];
                p.recv_time = Some(Time(610_000 + u64::from(i) * 8_000));
                p
            })
            .collect();
        f.observe(Time(730_000), &packets);
        assert_eq!(f.pace, limited);
        assert!(f.grant.is_none());
        f.observe(Time(1_000_000), &paced_window(750_000, 10_000, 25));
        // 原 40 ms 独立窗口另加先前实测的 20 ms 增长。再多的收缩也不增加授权。
        let max_bytes = (2 * limited) * 60_000 / 8_000_000;
        assert_eq!(f.grant.as_ref().unwrap().remaining, max_bytes);
        for i in 0..8 {
            f.account(Time(1_000_000 + i * 7_500), 1200);
        }
        assert_eq!(f.pace, limited);
        f.observe(Time(1_080_000), &packets);
        assert_eq!(f.pace, limited);
    }

    #[test]
    fn a_compressed_current_window_can_trigger_review_but_never_extend_the_grant() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        let limited = f.pace;
        // 合批只能提示复查。它没有持续服务证据，不能用来给试发增加时长。
        let mut compressed = paced_window(310_000, 3_000, 5);
        compressed[2].recv_time = compressed[1].recv_time;
        f.observe(Time(600_000), &compressed);
        assert_eq!(f.pace, limited);
        f.observe(Time(900_000), &paced_window(610_000, 10_000, 10));
        assert_eq!(f.pace, limited * 2);
        assert_eq!(f.grant.as_ref().unwrap().remaining, 6400);
    }

    fn paced_window(start: u64, step: u64, seq: u32) -> Vec<PacketResult> {
        let mut packets = report(start, step);
        for p in &mut packets {
            p.sent.seq += seq;
        }
        packets
    }

    #[test]
    fn queue_drain_requires_an_independent_confirmation_before_ramping() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        let limited = f.pace;
        assert!(limited < 960_000);
        // 20 ms 的扩张后观察到 28 ms 收缩。不能拿压缩批次直接提速。
        f.observe(Time(600_000), &paced_window(310_000, 3_000, 5));
        assert_eq!(f.pace, limited);
        // 新到达的旧在途片不能确认。必须有重新交网的一整窗。
        f.observe(Time(800_000), &paced_window(500_000, 10_000, 10));
        assert_eq!(f.pace, limited);
        f.observe(Time(1_100_000), &paced_window(810_000, 10_000, 15));
        assert_eq!(f.pace, 2 * limited);
    }

    #[test]
    fn a_verified_window_buys_one_window_of_accelerated_originals() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        let limited = f.pace;
        f.observe(Time(600_000), &paced_window(310_000, 3_000, 5));
        f.observe(Time(900_000), &paced_window(610_000, 10_000, 10));
        assert_eq!(f.pace, 2 * limited);
        // 1.28 Mbps × 40 ms = 6400 B。第六个 1200 B 包交网后回到原速。
        for seq in 15..21 {
            assert_eq!(f.pace, 2 * limited);
            f.original_sent(seq);
            f.account(Time(900_000 + u64::from(seq) * 7_500), 1200);
        }
        assert_eq!(f.pace, limited);
        f.observe(Time(920_000), &paced_window(610_000, 10_000, 10));
        assert_eq!(f.pace, limited);
    }

    #[test]
    fn modest_recovery_needs_delivered_service_through_the_end_of_the_trial() {
        for (arrival, expected) in [
            ([0, 10_000, 20_000, 30_000, 40_000, 50_000], 948_148),
            ([0, 7_500, 12_000, 32_500, 47_500, 60_000], 640_000),
            ([0, 10_000, 10_000, 30_000, 40_000, 50_000], 640_000),
        ] {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(300_000), &paced_window(0, 15_000, 0));
            f.observe(Time(600_000), &paced_window(310_000, 3_000, 5));
            f.observe(Time(900_000), &paced_window(610_000, 10_000, 10));
            let mut trial = Vec::new();
            for (delta, seq) in arrival.into_iter().zip(0u32..) {
                let sent = Time(910_000 + u64::from(seq) * 7_500);
                f.account(sent, 1200);
                trial.push(PacketResult {
                    sent: SentPacket {
                        seq: 15 + seq,
                        size: 1200,
                        kind: PacketKind::Media,
                        frame: Some(1),
                        send_time: sent,
                    },
                    recv_time: Some(Time(1_110_000 + delta)),
                });
            }
            assert_eq!(f.pace, 640_000);
            f.observe(Time(1_200_000), &trial);
            assert_eq!(f.pace, expected);
        }
    }

    #[test]
    fn loss_while_credit_remains_cannot_make_the_trial_permanent() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        let limited = f.pace;
        f.observe(Time(600_000), &paced_window(310_000, 3_000, 5));
        f.observe(Time(900_000), &paced_window(610_000, 10_000, 10));
        let mut packets = paced_window(910_000, 10_000, 15);
        packets[2].recv_time = None;
        for packet in &packets {
            f.account(packet.sent.send_time, packet.sent.size);
        }
        f.observe(Time(1_200_000), &packets);
        assert_eq!(f.pace, limited);
    }

    #[test]
    fn recovery_grant_ages_from_the_confirming_packet_not_from_feedback() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(300_000), &paced_window(0, 15_000, 0));
        f.observe(Time(600_000), &paced_window(310_000, 3_000, 5));
        f.observe(Time(900_000), &paced_window(610_000, 10_000, 10));
        f.account(Time(1_610_000), 0);
        assert_eq!(f.pace, 1_280_000);
        f.account(Time(1_610_001), 0);
        assert_eq!(f.pace, 640_000);
    }

    #[test]
    fn delayed_or_missing_confirmation_cannot_clear_the_limit() {
        let mut missing = paced_window(610_000, 10_000, 10);
        missing.remove(2);
        for (now, sample) in [
            (900_000, missing),
            (1_320_000, paced_window(610_000, 10_000, 10)),
        ] {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(300_000), &paced_window(0, 15_000, 0));
            let limited = f.pace;
            f.observe(Time(600_000), &paced_window(310_000, 3_000, 5));
            f.observe(Time(now), &sample);
            assert_eq!(f.pace, limited);
        }
    }

    #[test]
    fn continuous_inflight_receipts_can_show_a_slow_drain_without_buying_pace() {
        for hole in [true, false] {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(300_000), &paced_window(0, 15_000, 0));
            let limited = f.pace;
            // 每个决策窗只收缩 8 ms，连续的收据显示总收缩 64 ms。
            let mut history = Vec::new();
            for i in 0..33u32 {
                let mut p = paced_window(310_000 + u64::from(i) * 10_000, 10_000, 5 + i)[0];
                p.recv_time = Some(Time(510_000 + u64::from(i) * 8_000));
                history.push(p);
            }
            f.observe(Time(580_000), &history[..5]);
            if hole {
                history.remove(26);
            }
            f.observe(Time(810_000), &history[5..]);
            assert_eq!(f.pace, limited);
            f.observe(Time(1_100_000), &paced_window(820_000, 10_000, 38));
            assert_eq!(f.pace, if hole { limited } else { 2 * limited });
        }
    }

    #[test]
    fn expired_queue_estimate_can_test_spacing_but_only_delivery_can_raise_the_rate() {
        for (step, raises) in [(20_000, true), (40_000, false), (0, false)] {
            let mut f = Prefix::new(480_000, 100_000, 2_000_000, 220_000);
            let train = |base: u64, seq: u32, send: u64, receive: u64| {
                let mut packets = paced_window(base, receive, seq);
                for (i, p) in packets.iter_mut().enumerate() {
                    p.sent.send_time = Time(base + i as u64 * send);
                }
                packets
            };
            f.observe(Time(500_000), &train(0, 0, 20_000, 40_000));
            assert_eq!(f.pace, 240_000);
            f.observe(Time(2_000_000), &train(1_600_000, 5, 40_000, 40_000));
            assert_eq!(f.pace, 240_000);
            let mut check = train(2_040_000, 10, 20_000, step);
            check.truncate(3);
            for p in &check {
                f.submitted(p.sent);
            }
            let mut tail = train(2_160_000, 13, 40_000, 40_000);
            tail.truncate(1);
            f.submitted(tail[0].sent);
            assert_eq!(f.pace, 240_000);
            f.observe(Time(2_380_000), &check);
            assert_eq!(f.pace, if raises { 480_000 } else { 240_000 });
        }
    }

    #[test]
    fn stable_slow_or_incomplete_drain_keeps_the_queue_limit() {
        let mut loss = paced_window(310_000, 3_000, 5);
        loss[2].recv_time = None;
        let mut hole = paced_window(310_000, 3_000, 5);
        hole.remove(2);
        for sample in [
            paced_window(310_000, 10_000, 5),
            paced_window(310_000, 6_000, 5),
            loss,
            hole,
        ] {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(300_000), &paced_window(0, 15_000, 0));
            let limited = f.pace;
            f.observe(Time(600_000), &sample);
            f.observe(Time(900_000), &paced_window(610_000, 10_000, 10));
            assert_eq!(f.pace, limited);
        }
    }

    #[test]
    fn compressed_and_lossy_windows_do_not_authorize_ramp() {
        for mut packets in [report(0, 0), report(0, 10_000), report(0, 20_000)] {
            if packets[1].recv_time == Some(Time(210_000)) {
                packets[2].recv_time = None;
            }
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            f.observe(Time(340_000), &packets);
            assert!(f.pace <= 960_000);
            if packets[1].recv_time == Some(Time(220_000)) {
                assert!(f.pace <= 480_000);
            }
        }
    }

    #[test]
    fn a_delayed_report_cannot_sink_pacing_below_the_session_floor() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        f.observe(Time(245_000), &report(0, 1_000_000));
        assert_eq!(f.pace, 100_000);
    }

    #[test]
    fn a_missing_original_is_not_a_queue_delay() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        let mut packets = report(0, 10_000);
        packets[2].recv_time = None;
        f.observe(Time(245_000), &packets);
        assert_eq!(f.pace, 960_000);
        f.observe(Time(500_000), &report(250_000, 20_000));
        assert!(f.pace <= 480_000);
    }

    #[test]
    fn initial_batch_does_not_erase_measured_delivery() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        let mut packets = report(0, 12_500);
        for (packet, sent) in packets.iter_mut().zip([0, 0, 0, 10_000, 30_000]) {
            packet.sent.send_time = Time(sent);
        }
        f.observe(Time(245_000), &packets);
        assert!(f.pace >= 750_000 && f.pace < 960_000);
    }

    #[test]
    fn fresh_clean_progress_after_missing_packets_can_resume_a_probe() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        let mut packets = report(0, 10_000);
        packets[2].recv_time = None;
        f.observe(Time(245_000), &packets);
        f.observe(Time(500_000), &report(250_000, 10_000));
        assert!(f.pace > 960_000);
    }

    #[test]
    fn proof_spends_only_recent_unique_originals_once_without_using_the_probe_rate() {
        let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
        let packets = report(0, 10_000);
        f.observe(Time(245_000), &packets);
        f.observe(Time(250_000), &packets);
        assert!(f.pace > 960_000);
        let proof = f.settled(Time(255_000), 180_000);
        assert_eq!(proof.consume(Time(280_000)), Some(6_000));
    }

    #[test]
    fn receipt_does_not_refresh_old_packets_or_survive_a_round_trip() {
        let proof = || {
            let mut f = Prefix::new(960_000, 100_000, 30_000_000, 250_000);
            let mut packets = report(0, 10_000);
            packets[0].sent.kind = PacketKind::Retransmit;
            packets[1].sent.frame = Some(2);
            packets[2].recv_time = None;
            f.observe(Time(245_000), &packets);
            f
        };
        assert_eq!(
            proof()
                .settled(Time(255_000), 180_000)
                .consume(Time(280_000)),
            Some(2_400)
        );
        assert_eq!(
            proof()
                .settled(Time(255_000), 180_000)
                .consume(Time(435_001)),
            None
        );
        assert_eq!(
            proof()
                .settled(Time(1_040_001), 180_000)
                .consume(Time(1_040_001)),
            None
        );
    }
}
