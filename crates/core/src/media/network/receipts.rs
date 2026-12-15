//! 收包时只记录事实。比较同一时效内不同目标时，不能用调速后的目标筛掉原始回报。
use super::{support_bps, Time};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::media) struct Receipt {
    pub at: Time,
    pub delivered_bps: u64,
    pub train: bool,
}

impl Receipt {
    pub fn support(self) -> u64 {
        support_bps(self.delivered_bps, self.train)
    }
}

/// 只保留没有被更新且更强的回报取代的点。可能在新回报后才找回旧回报，
/// 取证按原时刻，不能按进入队列的顺序。相同强度只保留较新的一个。
pub(super) struct Window {
    ttl_us: u64,
    since: Time,
    samples: Vec<Receipt>,
}

impl Window {
    pub fn new(ttl_us: u64) -> Self {
        Self {
            ttl_us,
            since: Time::ZERO,
            samples: Vec::new(),
        }
    }

    pub fn reset(&mut self, now: Time) {
        self.since = now;
        self.samples.clear();
    }

    pub fn record(&mut self, sample: Receipt) {
        let strength = sample.support();
        if sample.at < self.since || strength == 0 {
            return;
        }
        if self
            .samples
            .iter()
            .any(|s| s.at >= sample.at && s.support() >= strength)
        {
            return;
        }
        self.samples.retain(|s| {
            sample.at.since(s.at) <= self.ttl_us && (s.at > sample.at || s.support() > strength)
        });
        self.samples.push(sample);
    }

    pub fn best(&self, now: Time) -> Option<Receipt> {
        self.samples
            .iter()
            .copied()
            .filter(|s| s.at <= now && now.since(s.at) <= self.ttl_us)
            .max_by_key(|s| s.support())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(at: u64, delivered_bps: u64) -> Receipt {
        Receipt {
            at: Time(at),
            delivered_bps,
            train: false,
        }
    }

    #[test]
    fn recovery_keeps_the_original_interval_and_does_not_renew_a_peak() {
        let mut w = Window::new(10);
        w.record(report(15, 5));
        w.record(report(10, 8));
        w.record(report(10, 8));
        w.record(report(11, 4));
        w.record(report(16, 0));
        assert_eq!(w.samples.len(), 2);
        assert_eq!(w.best(Time(20)), Some(report(10, 8)));
        assert_eq!(w.best(Time(21)), Some(report(15, 5)));
        assert_eq!(w.best(Time(26)), None);
        w.record(report(27, 1));
        assert_eq!(w.samples, [report(27, 1)]);
    }

    #[test]
    fn train_and_path_boundaries_do_not_turn_into_bitrate_measurements() {
        let mut w = Window::new(10);
        w.record(report(3, 20));
        let train = Receipt {
            train: true,
            ..report(4, 0)
        };
        w.record(train);
        w.record(report(7, 8));
        assert_eq!(w.best(Time(14)), Some(train));
        assert_eq!(w.best(Time(15)), Some(report(7, 8)));
        w.reset(Time(16));
        w.record(report(14, 10));
        assert_eq!(w.best(Time(16)), None);
        w.record(report(16, 1));
        assert_eq!(w.best(Time(16)), Some(report(16, 1)));
    }
}
