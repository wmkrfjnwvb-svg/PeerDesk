//! 控制端解码线程的消费节奏。只合并尚未编码的画面，不抽走 H.264 参考帧。
//! 来自多个已认证帧的排队趋势只影响下一拍，不是网络拥塞或界面显示证据。
use crate::time::Time;

const FRESH_US: u64 = 250_000;
/// 回报离这帧提交最多隔多久还算数。
const REPORT_US: u64 = 650_000;
/// 最长放宽到的帧间隔。
const SLOWEST_US: u64 = 50_000;
/// 打开慢解码试验后的上限：比收得下的最长解码耗时（150 毫秒）略长，积压才消得掉。
const SLOWEST_WIDE_US: u64 = 160_000;

#[derive(Debug, Default)]
pub(super) struct DecodeCadence {
    path_start: Time,
    last: Option<Time>,
    mean_us: u64,
    pressure: u8,
    prev_queue: u64,
    interval_us: u64,
    wide: bool,
}

impl DecodeCadence {
    pub(super) const fn clear(&mut self) {
        self.last = None;
        self.interval_us = 0;
    }

    pub(super) fn reset_path(&mut self, now: Time) {
        *self = Self {
            path_start: now,
            wide: self.wide,
            ..Self::default()
        };
    }

    /// 一帧要解 50 毫秒以上的机器也限得住（见 [`super::MediaSender::set_slow_decode`]）。
    pub(super) const fn set_wide(&mut self, on: bool) {
        self.wide = on;
    }

    // 只由通过身份、顺序和去重校验的出图回报调用。时长均在各自一端作差。
    pub(super) fn observe(
        &mut self,
        now: Time,
        submitted: Time,
        age: u64,
        queue: u64,
        service: u64,
        nominal: u64,
    ) -> bool {
        let elapsed = now.since(submitted);
        let remote = queue.saturating_add(service).saturating_add(age);
        // 回报晚是因为它在对端排队时，正是积压的证据，只看排队以外的耗时新不新
        let transit = if self.wide {
            elapsed.saturating_sub(remote)
        } else {
            elapsed
        };
        if submitted < self.path_start
            || transit > REPORT_US
            || age > 100_000
            || !(1..=150_000).contains(&service)
            || remote > elapsed
        {
            return false;
        }
        if self.last.is_none_or(|at| now.since(at) > FRESH_US) {
            self.pressure = 0;
            self.mean_us = service;
            self.interval_us = 0;
        }
        self.last = Some(now);
        // 慢帧的尾部会影响整个队列，平均服务时间要包括这些帧。
        self.mean_us = (self.mean_us * 7 + service) / 8;
        if queue >= nominal.max(18_000) && self.mean_us * 10 >= nominal * 9 {
            self.pressure = self.pressure.saturating_add(1);
        } else {
            self.pressure = 0;
        }
        // 队列已在快速消退时不启动，例如一次慢帧之后的短暂积压。
        let draining = queue + 2_000 < self.prev_queue;
        self.prev_queue = queue;
        if self.interval_us == 0 && (self.pressure < 2 || draining) {
            return true;
        }
        // 积压时留出消化旧画面的时间；清空后平滑回到可持续帧率。
        let target = self.mean_us + (queue / 4).min(12_000);
        let slowest = if self.wide {
            SLOWEST_WIDE_US
        } else {
            SLOWEST_US
        };
        let target = target.clamp(nominal.min(slowest), slowest);
        self.interval_us = if self.interval_us == 0 {
            target
        } else {
            (self.interval_us * 3 + target) / 4
        };
        if self.interval_us <= nominal + 500 && self.pressure < 2 {
            self.interval_us = 0;
        }
        true
    }

    pub(super) fn interval(&self, now: Time) -> Option<u64> {
        (self.interval_us != 0 && now.since(self.last?) <= FRESH_US).then_some(self.interval_us)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(c: &mut DecodeCadence, ms: u64, queue: u64, service: u64) {
        c.observe(
            Time::from_millis(ms),
            Time::from_millis(ms - 110),
            1000,
            queue,
            service,
            16_666,
        );
    }

    #[test]
    fn a_draining_spike_or_a_fast_decoder_does_not_throttle() {
        let mut c = DecodeCadence::default();
        sample(&mut c, 200, 0, 50_000);
        sample(&mut c, 210, 33_000, 10_000);
        sample(&mut c, 220, 26_000, 10_000);
        sample(&mut c, 230, 19_000, 10_000);
        assert_eq!(c.interval(Time(230_000)), None);
        let mut fast = DecodeCadence::default();
        for i in 0..20 {
            sample(&mut fast, 200 + i * 10, 30_000, 6_000);
        }
        assert_eq!(fast.interval(Time(400_000)), None);
    }

    #[test]
    fn pressure_needs_two_reports_and_expires_on_idle_recovery_or_path_change() {
        let mut c = DecodeCadence::default();
        sample(&mut c, 200, 31_000, 21_000);
        assert_eq!(c.interval(Time(200_000)), None);
        sample(&mut c, 220, 37_000, 21_000);
        assert!(c
            .interval(Time(220_000))
            .is_some_and(|us| us > 21_000 && us <= 50_000));
        assert!(c.interval(Time(470_001)).is_none());
        for i in 0..24 {
            sample(&mut c, 240 + i * 20, 0, 6_000);
        }
        assert_eq!(c.interval(Time(710_000)), None);
        c.reset_path(Time(1_000_000));
        sample(&mut c, 1040, 60_000, 40_000);
        sample(&mut c, 1080, 64_000, 40_000);
        assert!(c.interval(Time(1_080_000)).is_none());
    }

    #[test]
    fn a_very_slow_decoder_stays_limited_only_with_the_wide_switch() {
        // 一帧解 70 毫秒，队列已经到 700 毫秒
        let limited = |wide| {
            let mut c = DecodeCadence::default();
            c.set_wide(wide);
            for i in 0..20 {
                let now = Time::from_millis(2_000 + i * 70);
                let sent = Time(now.micros() - 800_000);
                c.observe(now, sent, 1_000, 700_000, 70_000, 16_666);
            }
            c.interval(Time::from_millis(3_330))
        };
        assert_eq!(limited(false), None);
        assert!(limited(true).is_some_and(|us| us > 75_000));
        // 路上耽搁的旧回报照样不认；换路不丢开关
        let mut c = DecodeCadence::default();
        c.set_wide(true);
        c.reset_path(Time(1_000));
        assert!(c.wide);
        assert!(!c.observe(Time(900_000), Time(100_000), 0, 60_000, 60_000, 16_666));
    }

    #[test]
    fn invalid_or_late_timings_cannot_create_pressure() {
        let mut c = DecodeCadence::default();
        for t in [800_000, 820_000] {
            for (sent, age, q, s) in [
                (0, 0, 40_000, 25_000),
                (600_000, 120_000, 40_000, 23_000),
                (t - 12_000, 0, 20_000, 21_000),
                (t - 100_000, 0, 35_000, 0),
            ] {
                c.observe(Time(t), Time(sent), age, q, s, 16_666);
            }
        }
        assert_eq!(c.interval(Time(840_000)), None);
    }
}
