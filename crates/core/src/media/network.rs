//! 每条连接独占的网络观测。只处理真实交网、反馈、时钟和可选的原片对照。
//! 桌面内容、参考修复、是否启动探测均由调用方决定。
use std::num::NonZeroU32;

use crate::adaptive::Profile;
use crate::cc::delivery;
use crate::cc::report::{ArrivalReport, SendHistory, SentPacket};
use crate::estimator::{FrameMeasure, Observation, RateEstimator};
use crate::time::Time;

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
