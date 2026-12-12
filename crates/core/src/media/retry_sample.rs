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
        if !self.reports || matches!(self.startup, Start::Sending(_)) {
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
        if !self.resent.contains_key(&fragment)
            || self
                .last_obs
                .is_some_and(|o| o.feedback.recv_bytes_per_s != 0)
        {
            return base;
        }
        let queue = self.retry_sample.map_or(0, |sample| sample.queue(now));
        base.max(self.rtt_us.saturating_add(queue))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
