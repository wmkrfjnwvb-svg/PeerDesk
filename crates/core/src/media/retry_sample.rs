//! 空的反馈区间没有测量排队时长。只在同片已补过、最近真实样本还有效时
//! 采用该样本。既不改第一次丢失重传，也不把旧值交给码率、分辨率或帧率控制器。
use super::{Feedback, MediaSender, Start, Time};

#[derive(Debug, Clone, Copy)]
pub(super) struct Sample {
    queue_us: u64,
    expires: Time,
}

impl Sample {
    fn from_report(now: Time, queue_us: u32, rtt_us: u64, deadline: u64) -> Option<Self> {
        let queue_us = u64::from(queue_us).min(deadline);
        // 只保留足以让另一整轮补发都在排队的样本。短队列不外推到下次空反馈。
        (rtt_us > 0 && queue_us >= rtt_us).then(|| Self {
            queue_us,
            expires: now.plus(rtt_us.saturating_add(queue_us)),
        })
    }
    fn queue(self, now: Time) -> u64 {
        if now < self.expires {
            self.queue_us
        } else {
            0
        }
    }
}

impl MediaSender {
    pub(super) fn observe_queue_for_repair(&mut self, now: Time, feedback: &Feedback) {
        // 未交付过画面时仍按原有起步策略恢复。近期画面全未交付时也不延迟重试。
        if !self.reports
            || matches!(self.startup, Start::Sending(_))
            || feedback.floor == 0
            || feedback.delivered == 0
        {
            self.retry_sample = None;
        } else if feedback.recv_bytes_per_s != 0 {
            self.retry_sample = Sample::from_report(
                now,
                feedback.queue_delay_us,
                self.rtt_us,
                self.cfg.deadline_us,
            );
        }
    }

    pub(super) fn retry_interval(&self, now: Time, fragment: (u32, u16)) -> u64 {
        let base = self.resend_after_us();
        if self.codec != crate::video::Codec::H264
            || self
                .last_obs
                .is_some_and(|o| o.feedback.recv_bytes_per_s != 0)
        {
            return base;
        }
        let Some(Some(at)) = self.resent.get(&fragment) else {
            return base;
        };
        let queue = self.retry_sample.map_or(0, |sample| sample.queue(now));
        if queue == 0 {
            return base;
        }
        // 接收器给未完成关键帧更长的等待时间，其他帧至少留半个截止时间给后续重试。
        if self.key_sent.is_some_and(|(id, _)| id == fragment.0) {
            return base.max(self.rtt_us.saturating_add(queue));
        }
        if !self.sent_sibling_in_round(fragment, *at) {
            return base;
        }
        base.max(self.rtt_us.saturating_mul(2).min(self.cfg.deadline_us / 2))
    }

    fn sent_sibling_in_round(&self, fragment: (u32, u16), at: Time) -> bool {
        let frame = fragment.0;
        self.resent
            .range((frame, 0)..=(frame, u16::MAX))
            .any(|(key, sent)| {
                *key != fragment
                    && sent.is_some_and(|t| t.micros().abs_diff(at.micros()) < self.rtt_us)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delta_repairs_share_only_one_extra_round_inside_the_stall_budget() {
        let mut tx = MediaSender::detached(Default::default(), crate::video::Codec::H264);
        tx.rtt_us = 52_000;
        tx.retry_sample = Sample::from_report(Time(1), 203_342, tx.rtt_us, 250_000);
        // 166 帧先后补片 1 和 2，167 的补片不计入 166 的拥塞。
        tx.resent.insert((166, 1), Some(Time(1)));
        tx.resent.insert((167, 2), Some(Time(17_668)));
        assert_eq!(tx.retry_interval(Time(57_689), (166, 1)), 52_000);
        tx.resent.insert((166, 2), None);
        assert_eq!(tx.retry_interval(Time(57_689), (166, 1)), 52_000);
        tx.resent.insert((166, 2), Some(Time(17_668)));
        assert_eq!(tx.retry_interval(Time(57_689), (166, 1)), 104_000);
        assert_eq!(tx.retry_interval(Time(57_689), (166, 3)), 52_000);
        tx.cfg.deadline_us = 140_000;
        assert_eq!(tx.retry_interval(Time(57_689), (166, 1)), 70_000);
        tx.cfg.deadline_us = 100_000;
        assert_eq!(tx.retry_interval(Time(57_689), (166, 1)), 52_000);
    }

    #[test]
    fn a_delta_frame_has_no_keyframe_grace_period() {
        let mut tx = MediaSender::detached(Default::default(), crate::video::Codec::H264);
        tx.rtt_us = 52_000;
        tx.set_reports(true);
        let obs = Feedback {
            floor: 168,
            delivered: 1,
            queue_delay_us: 234_328,
            loss_permille: 0,
            recv_bytes_per_s: 19566,
        };
        tx.observe_queue_for_repair(Time(1), &obs);
        tx.resent.insert((169, 0), Some(Time(1)));
        tx.resent.insert((170, 0), Some(Time(2)));
        tx.key_sent = Some((169, Time(0)));
        assert_eq!(tx.retry_interval(Time(60_000), (169, 0)), 286_328);
        assert_eq!(tx.retry_interval(Time(60_000), (170, 0)), 52_000);
        tx.key_sent = None;
        assert_eq!(tx.retry_interval(Time(60_000), (169, 0)), 52_000);
    }

    #[test]
    fn startup_without_a_reference_keeps_its_own_recovery_schedule() {
        let mut tx = MediaSender::detached(Default::default(), crate::video::Codec::H264);
        tx.rtt_us = 52_000;
        tx.set_reports(true);
        let mut observation = Feedback {
            floor: 0,
            delivered: 0,
            queue_delay_us: 190_000,
            loss_permille: 0,
            recv_bytes_per_s: 12000,
        };
        tx.observe_queue_for_repair(Time(1), &observation);
        assert!(tx.retry_sample.is_none());
        observation.floor = 1;
        tx.observe_queue_for_repair(Time(2), &observation);
        assert!(tx.retry_sample.is_none());
        observation.delivered = 1;
        tx.observe_queue_for_repair(Time(3), &observation);
        assert!(tx.retry_sample.is_some());
        observation.delivered = 0;
        tx.observe_queue_for_repair(Time(4), &observation);
        assert!(tx.retry_sample.is_none());
    }

    #[test]
    fn short_queues_do_not_defer_the_next_round() {
        let sample = |q| Sample::from_report(Time(10), q, 52_000, 250_000);
        assert!(sample(51_999).is_none());
        assert_eq!(sample(52_000).unwrap().queue(Time(11)), 52_000);
        assert!(Sample::from_report(Time(10), 200_000, 52_000, 51_999).is_none());
    }

    #[test]
    fn a_queue_estimate_cannot_outlive_one_bounded_exchange() {
        assert!(Sample::from_report(Time(10), 0, 52_000, 250_000).is_none());
        assert!(Sample::from_report(Time(10), 200, 0, 250_000).is_none());
        let high = Sample::from_report(Time(10), u32::MAX, 52_000, 250_000).unwrap();
        assert_eq!(high.queue(Time(302_009)), 250_000);
        assert_eq!(high.queue(Time(302_010)), 0);
    }
}
