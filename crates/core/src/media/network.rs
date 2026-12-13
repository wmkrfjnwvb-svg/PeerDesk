//! 每条连接独占的网络观测。只处理真实交网、反馈、时钟和可选的原片对照。
//! 桌面内容、参考修复、是否启动探测均由调用方决定。
use std::num::NonZeroU32;

use crate::adaptive::Profile;
use crate::cc::delivery;
use crate::cc::report::{ArrivalReport, SendHistory, SentPacket};
use crate::estimator::{FrameMeasure, FrameObservation, Observation, RateEstimator};
use crate::time::Time;

/// 当前目标与发包节奏可重复读取。两者都不是实测容量。
#[derive(Clone, Copy)]
pub(super) struct Rates {
    pub target_bps: u64,
    pub pacing_bps: Option<u64>,
}

/// 一次性结果随事件转移给发送端，避免读取状态时重复触发。
#[derive(Default)]
pub(super) struct Effects {
    pub notes: Vec<String>,
    pub probes: Vec<(u32, u64)>,
}

/// 只有反馈事件能带来按帧探测的机会，须等同份反馈的参考确认处理完再使用。
pub(super) struct FeedbackUpdate {
    pub effects: Effects,
    pub frame_bound_bps: Option<u64>,
    /// 本次新采纳的最新原始样本，和报告里供起探使用的最大下界可以来自不同帧。
    pub observation: Option<FrameObservation>,
    /// 最新实测之后交网的原片，已有至少一片在逐包报告中明确未到。
    pub newer_gap: bool,
}

pub(super) struct Network {
    estimator: Box<dyn RateEstimator>,
    history: SendHistory,
    delivery: Option<delivery::Window>,
    pub(super) path_check: Option<super::path_check::PathCheck>,
    // 首图超时且尚无其原片回报。只约束后续帧的包长，不是丢失或零带宽结论。
    pub(super) unconfirmed_after: Option<u32>,
    pub(super) first_update: Option<super::FirstDelivery>,
    pub(super) first: Option<super::first_delivery::Prefix>,
    pub(super) first_receipt: Option<super::first_delivery::Proof>,
    last: Option<Observation>,
    rate_seen: Option<Time>,
    latest_gap: Option<(Time, u32)>,
}

impl Network {
    pub fn new(estimator: Box<dyn RateEstimator>) -> Self {
        Self {
            estimator,
            history: SendHistory::new(),
            delivery: None,
            path_check: None,
            unconfirmed_after: None,
            first_update: None,
            first: None,
            first_receipt: None,
            last: None,
            rate_seen: None,
            latest_gap: None,
        }
    }

    pub fn sent(&mut self, packet: SentPacket, total: Option<NonZeroU32>) {
        if let Some(first) = &mut self.first {
            first.submitted(packet);
        }
        self.history.on_sent(packet);
        self.estimator.on_sent(packet.send_time, &packet);
        if let Some((frame, count)) = packet.frame.zip(total) {
            self.estimator.on_frame_packet_count(frame, count);
        }
    }

    pub fn tick(&mut self, now: Time) -> Effects {
        if let Some(first) = &mut self.first {
            first.account(now, 0);
        }
        self.estimator.on_tick(now);
        self.effects()
    }

    pub fn feedback(
        &mut self,
        now: Time,
        report: Option<&ArrivalReport>,
        rtt_us: u64,
    ) -> FeedbackUpdate {
        self.first_update = None;
        let previous = self.frame_observation();
        let effects = report.map_or_else(Effects::default, |report| {
            let packets = self.history.resolve(report);
            if self
                .path_check
                .as_ref()
                .is_some_and(|check| packets.iter().any(|p| check.returned(now, rtt_us, p)))
            {
                self.path_check = None;
                self.unconfirmed_after = None;
            }
            if let Some(expired) = self.unconfirmed_after {
                if packets.iter().any(|p| {
                    p.sent.frame.is_some_and(|f| f > expired)
                        && p.recv_time.is_some()
                        && p.sent.send_time <= now
                }) {
                    self.unconfirmed_after = None;
                }
            }
            if let Some(first) = &mut self.first {
                let update = first.observe(now, &packets);
                self.first_update = self.delivery.is_some().then_some(update);
            }
            // 对账已去重，只有画面原片带帧号。小帧也能暴露缺口，不能等到调速采纳。
            // 保留交网顺序而非反馈顺序，防止迟到的旧下界覆盖更新的缺口。
            let gap = packets
                .iter()
                .filter(|p| p.recv_time.is_none())
                .filter_map(|p| p.sent.frame.map(|frame| (p.sent.send_time, frame)))
                .max();
            self.latest_gap = self.latest_gap.max(gap);
            if let Some(window) = &mut self.delivery {
                window.reported(now, &packets);
            }
            self.estimator.on_report(now, &packets, rtt_us);
            self.effects()
        });
        let current = self.frame_observation();
        FeedbackUpdate {
            effects,
            frame_bound_bps: self.estimator.take_frame_bound(),
            observation: current.filter(|s| Some(*s) != previous),
            newer_gap: current
                .zip(self.latest_gap)
                .is_some_and(|(s, gap)| gap > (s.sent_at, s.frame)),
        }
    }

    fn effects(&mut self) -> Effects {
        Effects {
            notes: self.take_notes(),
            probes: std::iter::from_fn(|| self.estimator.take_probe_result()).collect(),
        }
    }

    /// 沿用 v1 的预算有效期判据。原片窗口另按最后确认原包的交网时间计龄。
    pub fn observe(&mut self, now: Time, observation: Observation) {
        let delivered = u64::from(observation.feedback.recv_bytes_per_s).saturating_mul(8);
        if observation.ext.train_bytes_per_s > 0 || delivered.saturating_mul(2) >= self.target_bps()
        {
            self.rate_seen = Some(now);
        }
        self.last = Some(observation);
    }

    pub const fn last_observation(&self) -> Option<Observation> {
        self.last
    }

    pub fn rate_age_us(&self, now: Time) -> Option<u64> {
        self.rate_seen.map(|seen| now.since(seen))
    }

    pub fn target_bps(&self) -> u64 {
        self.estimator.rate_bps()
    }

    pub fn rates(&self) -> Rates {
        Rates {
            target_bps: self.target_bps(),
            pacing_bps: self.estimator.pacing_bps(),
        }
    }

    pub fn profile(&self) -> &Profile {
        self.estimator.profile()
    }

    pub fn set_profile(&mut self, profile: Profile) {
        self.estimator.set_profile(profile);
    }

    pub fn wants_idle_probe(&self) -> bool {
        self.estimator.wants_idle_probe()
    }

    pub fn legacy_probe(&mut self, now: Time, bps: u64) {
        self.estimator.on_start_probe(now, bps);
    }

    pub fn observe_delivery(&mut self) {
        self.delivery.get_or_insert_with(delivery::Window::default);
    }

    pub fn path_changed(&mut self, now: Time) {
        self.path_check = None;
        self.unconfirmed_after = None;
        self.first_update = None;
        self.first = None;
        self.first_receipt = None;
        if let Some(window) = &mut self.delivery {
            window.change_path(now);
        }
    }

    pub fn delivery(
        &self,
        now: Time,
        interval_us: u64,
        fresh_us: u64,
    ) -> Option<delivery::Evidence> {
        Some(self.delivery.as_ref()?.snapshot(now, interval_us, fresh_us))
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        self.estimator.take_notes()
    }

    pub fn take_measures(&mut self) -> Vec<FrameMeasure> {
        self.estimator.take_measures()
    }

    pub fn name(&self) -> &'static str {
        self.estimator.name()
    }

    pub fn state_line(&self) -> Option<String> {
        self.estimator.state_line()
    }

    pub fn frame_observation(&self) -> Option<FrameObservation> {
        self.estimator.frame_observation()
    }

    /// 事实独立于估计器是否需要调速。只认估计器选出的当前帧原包，不另挑次优历史。
    pub fn delivered_on_frame(&self, frame: u32, now: Time, age: u64) -> Option<u64> {
        let service = self.closed_service(now, age)?;
        (service.source == crate::estimator::ServiceSource::Frame(frame))
            .then(|| u64::try_from(service.delivered_bps()).unwrap_or(u64::MAX))
    }

    pub fn closed_service(&self, now: Time, age: u64) -> Option<crate::estimator::ClosedService> {
        self.estimator.closed_service(now, age)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adaptive::Feedback;
    use crate::cc::report::{PacketKind, PacketResult};
    use crate::estimator::Extension;

    // 允许测试定时结算和反馈结算交错。两种信号的消费时机不同。
    #[derive(Debug, Default)]
    struct Meter {
        bound: Option<u64>,
        result: Option<(u32, u64)>,
    }

    impl RateEstimator for Meter {
        fn name(&self) -> &'static str {
            "meter"
        }

        fn rate_bps(&self) -> u64 {
            800_000
        }

        fn pacing_bps(&self) -> Option<u64> {
            Some(880_000)
        }

        fn profile(&self) -> &Profile {
            &Profile::STABLE
        }

        fn set_profile(&mut self, _: Profile) {}

        fn on_tick(&mut self, now: Time) {
            self.result = Some((7, now.micros()));
        }

        fn on_report(&mut self, _: Time, results: &[PacketResult], _: u64) {
            if let [packet] = results {
                self.bound = Some(u64::from(packet.sent.size));
            }
        }

        fn take_probe_result(&mut self) -> Option<(u32, u64)> {
            self.result.take()
        }

        fn take_frame_bound(&mut self) -> Option<u64> {
            self.bound.take()
        }
    }

    #[test]
    fn tick_releases_probe_once_but_reserves_frame_bound_for_feedback() {
        let mut link = Network::new(Box::new(Meter {
            bound: Some(450_000),
            result: None,
        }));
        let effects = link.tick(Time(20));
        assert_eq!(effects.probes, [(7, 20)]);
        assert_eq!(link.rates().target_bps, 800_000);
        assert_eq!(link.rates().pacing_bps, Some(880_000));
        let first = link.feedback(Time(21), None, 10);
        assert!(first.effects.probes.is_empty());
        assert_eq!(first.frame_bound_bps, Some(450_000));
        assert_eq!(link.feedback(Time(22), None, 10).frame_bound_bps, None);
    }

    #[test]
    fn a_late_receipt_for_an_abandoned_start_does_not_credit_its_replacement() {
        let mut link = Network::new(Box::<Meter>::default());

        let report = ArrivalReport {
            base_seq: 5,
            arrivals: vec![Some(Time(400))],
        };
        let p = SentPacket {
            frame: Some(1),
            seq: 5,
            size: 1200,
            kind: PacketKind::Media,
            send_time: Time(10),
        };
        link.sent(p, NonZeroU32::new(1));
        link.first = Some(super::super::first_delivery::Prefix::for_frame(
            2, 875_000, 100_000, 10_000_000, 200_000,
        ));
        link.feedback(Time(40), None, 50);
        assert!(link.first_update.is_none());
        link.observe_delivery();
        link.feedback(Time(80), Some(&report), 50);
        let update = link.first_update.unwrap();
        assert_eq!(
            (update.frame, update.sample.packets, update.pace_bps),
            (2, 0, 875_000)
        );
        assert_eq!(link.delivery(Time(80), 1000, 2000).unwrap().packets, 1);
        link.feedback(Time(90), None, 50);
        assert!(link.first_update.is_none());
    }

    #[test]
    fn replayed_report_does_not_create_another_bound_or_refresh_original_delivery() {
        let mut link = Network::new(Box::<Meter>::default());
        link.observe_delivery();
        let report = ArrivalReport {
            base_seq: 5,
            arrivals: vec![Some(Time(400))],
        };
        let p = SentPacket {
            frame: Some(2),
            seq: 5,
            size: 1200,
            kind: PacketKind::Media,
            send_time: Time(10),
        };
        link.sent(p, NonZeroU32::new(1));
        let first = link.feedback(Time(80), Some(&report), 50);
        assert_eq!(first.frame_bound_bps, Some(1200));
        let replay = link.feedback(Time(100), Some(&report), 50);
        assert_eq!(replay.frame_bound_bps, None);
        let evidence = link.delivery(Time(120), 1000, 2000).unwrap();
        assert_eq!((evidence.packets, evidence.age_us), (1, Some(110)));
        link.path_changed(Time(130));
        assert_eq!(link.delivery(Time(131), 1000, 2000).unwrap().packets, 0);
    }

    #[test]
    fn freshness_is_the_last_sufficient_receipt_even_when_feedback_keeps_arriving() {
        let mut link = Network::new(Box::<Meter>::default());
        let mut obs = Observation {
            feedback: Feedback {
                recv_bytes_per_s: 49_999,
                ..Feedback::default()
            },
            ext: Extension::default(),
            rtt_us: 50,
            in_flight: 0,
            limit: Default::default(),
        };
        link.observe(Time(10), obs);
        assert_eq!(link.rate_age_us(Time(12)), None);
        obs.feedback.recv_bytes_per_s += 1;
        link.observe(Time(15), obs);
        obs.feedback.recv_bytes_per_s = 1;
        link.observe(Time(17), obs);
        assert_eq!(link.last_observation(), Some(obs));
        assert_eq!(link.rate_age_us(Time(20)), Some(5));
        obs.ext.train_bytes_per_s = 1;
        link.observe(Time(30), obs);
        assert_eq!(link.rate_age_us(Time(34)), Some(4));
    }
}
