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

/// 攒够这么多次回报才用耗时估计。
const SERVICE_MIN: u32 = 8;
/// 会话开头的耗时读数偏低（真机前 30 帧约是后面的 0.74 倍）：这么多次以内，间隔只升不降。
const SERVICE_SETTLED: u32 = 30;
/// 估计按最近这么多次回报平均。
const SERVICE_WINDOW: u32 = 16;
/// 停下来以后，每过这么久把超出满帧的部分减半。
const SERVICE_HALF_LIFE_US: u64 = 20_000_000;
/// 连续这么多次回报都不到平均的四分之三，是机器变快了，不是偶尔几帧好解：平均值从这几次重新算起。
const SERVICE_FASTER: u32 = 8;
/// 比排好的时刻最多早开始这么多，60 Hz 屏幕的半拍。
const SERVICE_EARLY_US: u64 = 8_333;

/// 控制端解一帧要多久的估计。队列还没积压就按它留够间隔，画面静止时不忘。
#[derive(Debug, Default)]
struct Service {
    samples: u32,
    last: Option<Time>,
    mean_us: u64,
    /// 平均绝对偏差。
    dev_us: u64,
    interval_us: u64,
    faster: Faster,
    /// 按间隔一帧接一帧排下来，下一帧该开始的时刻。
    due: Time,
}

/// 连续明显偏快的回报。
#[derive(Debug, Default)]
struct Faster {
    count: u32,
    sum_us: u64,
    max_us: u64,
}

impl Service {
    fn observe(&mut self, now: Time, service: u64) {
        self.last = Some(now);
        self.samples = self.samples.saturating_add(1);
        let n = u64::from(self.samples.min(SERVICE_WINDOW));
        if self.samples > 1 {
            let off = service.abs_diff(self.mean_us);
            self.dev_us = (self.dev_us * (n - 1) + off) / n;
        }
        let quick = service * 4 < self.mean_us * 3;
        self.mean_us = (self.mean_us * (n - 1) + service) / n;
        if self.samples < SERVICE_MIN {
            return;
        }
        if quick && self.samples >= SERVICE_SETTLED {
            self.restart_when_faster(service);
        } else {
            self.faster = Faster::default();
        }
        // 余量取平均耗时的五十分之一和半个波动里大的。耗时稳定时留二十分之一，排队 P95 一样，只多掉帧。
        // 波动大时（读回显存的机器）只留四分之一个波动，每秒多出约一帧，排队 P95 多 3 到 11 毫秒，不值；
        // 留一个波动，P95 几乎不变，帧数少一成
        let target = self.mean_us + (self.mean_us / 50).max(self.dev_us / 2);
        let target = target.min(SLOWEST_WIDE_US);
        self.interval_us = if self.samples < SERVICE_SETTLED {
            self.interval_us.max(target)
        } else {
            target
        };
    }

    /// 机器恢复以后，滑动平均要二三十帧才降得下来，这段时间白白少出帧。
    fn restart_when_faster(&mut self, service: u64) {
        let f = &mut self.faster;
        f.count += 1;
        f.sum_us += service;
        f.max_us = f.max_us.max(service);
        if f.count >= SERVICE_FASTER {
            self.mean_us = f.sum_us / u64::from(f.count);
            // 样本少，波动按最慢的一次算
            self.dev_us = f.max_us.saturating_sub(self.mean_us);
            self.faster = Faster::default();
        }
    }

    /// 一帧在 `at` 开始编：往后排一个间隔。没按时用掉的时刻不攒着。
    fn started(&mut self, at: Time, nominal: u64) {
        if let Some(interval) = self.interval(at, nominal) {
            self.due = self.due.max(at).plus(interval);
        }
    }

    /// 下一帧最早什么时候开始。
    ///
    /// 只管平均间隔，偶尔挨得近的两帧放行：画面变化不到解码速度时，控制端本来就闲着，第二帧等满一个间隔
    /// 是白等（办公回放里等待多 1.5 毫秒，解码排队一点没少）。一直在变时每帧都从排好的时刻往后排，不会越放越快。
    fn slot(&self, now: Time, nominal: u64) -> Option<Time> {
        self.interval(now, nominal)
            .map(|_| Time(self.due.since(Time(SERVICE_EARLY_US))))
    }

    /// 平均耗时不到满帧的一拍就不限：队列自己消得掉，提前放宽只会少出帧、多等几毫秒，偶尔的积压归排队限帧管。
    fn interval(&self, now: Time, nominal: u64) -> Option<u64> {
        if self.mean_us < nominal {
            return None;
        }
        let halvings = now.since(self.last?) / SERVICE_HALF_LIFE_US;
        let excess = self.interval_us.checked_sub(nominal)?;
        let excess = excess
            .checked_shr(u32::try_from(halvings).unwrap_or(u32::MAX))
            .unwrap_or(0);
        (excess > 0).then_some(nominal + excess)
    }
}

#[derive(Debug, Default)]
pub(super) struct DecodeCadence {
    path_start: Time,
    last: Option<Time>,
    mean_us: u64,
    pressure: u8,
    prev_queue: u64,
    interval_us: u64,
    wide: bool,
    learns: bool,
    service: Service,
    nominal: u64,
}

impl DecodeCadence {
    pub(super) fn clear(&mut self) {
        self.last = None;
        self.interval_us = 0;
        self.service = Service::default();
    }

    pub(super) fn reset_path(&mut self, now: Time) {
        *self = Self {
            path_start: now,
            wide: self.wide,
            learns: self.learns,
            // 换路不换机器，解码要多久还算数
            service: std::mem::take(&mut self.service),
            nominal: self.nominal,
            ..Self::default()
        };
    }

    /// 一帧要解 50 毫秒以上的机器也限得住（见 [`super::MediaSender::set_slow_decode`]）。
    pub(super) const fn set_wide(&mut self, on: bool) {
        self.wide = on;
    }

    /// 按测到的解码耗时提前留够间隔（见 [`super::MediaSender::set_decode_pacing`]）。
    pub(super) const fn set_learns(&mut self, on: bool) {
        self.learns = on;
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
        if self.learns {
            self.service.observe(now, service);
        }
        self.nominal = nominal;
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

    /// 一帧在 `at` 开始编。
    pub(super) fn started(&mut self, at: Time) {
        self.service.started(at, self.nominal);
    }

    /// 上一帧在 `start` 开始编，下一帧最早什么时候开始；没有限制为 `None`。
    pub(super) fn slot(&self, now: Time, start: Time) -> Option<Time> {
        let queued = self.queued(now).map(|interval| start.plus(interval));
        queued.max(self.service.slot(now, self.nominal))
    }

    /// 排队限帧放宽到的间隔。
    fn queued(&self, now: Time) -> Option<u64> {
        (self.interval_us != 0 && now.since(self.last?) <= FRESH_US).then_some(self.interval_us)
    }

    pub(super) fn interval(&self, now: Time) -> Option<u64> {
        self.queued(now)
            .max(self.service.interval(now, self.nominal))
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

    fn learned(service: impl Fn(u64) -> u64, n: u64) -> (DecodeCadence, u64) {
        let mut c = DecodeCadence::default();
        c.set_learns(true);
        for i in 0..n {
            sample(&mut c, 200 + i * 20, 0, service(i));
        }
        (c, 200 + (n - 1) * 20)
    }

    #[test]
    fn a_learned_decode_time_holds_through_idle_and_ignores_fast_decoders() {
        let (c, end) = learned(|_| 26_000, 40);
        let at = |s: u64| c.interval(Time::from_millis(end + s * 1_000));
        // 从没积压过，间隔也留够；停 15 秒照旧，之后慢慢放开
        assert_eq!((at(0), at(15)), (Some(26_520), Some(26_520)));
        assert_eq!(at(25), Some(16_666 + (26_520 - 16_666) / 2));
        assert_eq!(at(20 * 80), None);
        for fast in [1_300, 10_000, 16_500] {
            let (c, end) = learned(|_| fast, 40);
            assert_eq!(c.interval(Time::from_millis(end)), None);
        }
        // 样本太少不算；关着不学
        let (few, end) = learned(|_| 26_000, 7);
        assert_eq!(few.interval(Time::from_millis(end)), None);
        let mut off = DecodeCadence::default();
        (0..40).for_each(|i| sample(&mut off, 200 + i * 20, 0, 26_000));
        assert_eq!(off.interval(Time(980_000)), None);
    }

    #[test]
    fn low_early_readings_only_raise_the_interval_and_recovery_takes_a_second() {
        // 开头高低交替，前 30 次以内不往下放
        let (mut c, _) = learned(|i| if i < 10 { 26_000 } else { 19_000 }, 29);
        assert!(c.interval(Time(760_000)).is_some_and(|us| us >= 26_520));
        // 稳定以后机器变快，一秒内放开
        for i in 0..50 {
            sample(&mut c, 780 + i * 20, 0, 10_000);
        }
        assert_eq!(c.interval(Time(1_760_000)), None);
        // 换路保留估计，关掉到达报告就清空
        let (mut c, end) = learned(|_| 26_000, 40);
        let now = Time::from_millis(end + 10);
        c.reset_path(now);
        assert_eq!(c.interval(now), Some(26_520));
        c.clear();
        assert_eq!(c.interval(now), None);
    }

    #[test]
    fn a_recovered_decoder_is_released_within_eight_reports() {
        let (mut c, end) = learned(|_| 26_000, 40);
        for i in 1..=8 {
            assert!(c.interval(Time::from_millis(end + i * 20 - 1)).is_some());
            sample(&mut c, end + i * 20, 0, 13_000);
        }
        assert_eq!(c.interval(Time::from_millis(end + 160)), None);
        // 还是比满帧慢，就降到新的耗时
        let (mut c, end) = learned(|_| 66_000, 40);
        (1..=8).for_each(|i| sample(&mut c, end + i * 20, 0, 33_000));
        assert_eq!(c.interval(Time::from_millis(end + 160)), Some(33_660));
        // 中间夹着慢帧是平常的波动，不重算
        let (mut c, end) = learned(|_| 26_000, 40);
        for i in 1..=14 {
            let us = if i % 7 == 0 { 40_000 } else { 19_000 };
            sample(&mut c, end + i * 20, 0, us);
        }
        assert!(c
            .interval(Time::from_millis(end + 280))
            .is_some_and(|us| us > 24_000));
    }

    #[test]
    fn a_close_pair_passes_but_a_steady_stream_keeps_the_interval() {
        let (mut c, end) = learned(|_| 26_000, 40);
        let now = Time::from_millis(end);
        let interval = 26_520;
        // 闲了一阵以后，紧挨着的第二帧最多早半拍；没用掉的时刻不攒着
        c.started(now);
        assert_eq!(
            c.slot(now, now),
            Some(now.plus(interval - SERVICE_EARLY_US))
        );
        // 每帧都抢着早开始，平均间隔照旧
        let mut at = now;
        for _ in 0..10 {
            at = c.slot(at, at).unwrap_or(at);
            c.started(at);
        }
        assert_eq!(at, now.plus(interval * 10 - SERVICE_EARLY_US));
        // 排队限帧仍从上一帧开始编的时刻算满间隔
        let mut off = DecodeCadence::default();
        sample(&mut off, 200, 31_000, 21_000);
        sample(&mut off, 220, 37_000, 21_000);
        let (now, start) = (Time(221_000), Time(210_000));
        off.started(start);
        assert_eq!(
            off.slot(now, start),
            off.interval(now).map(|us| start.plus(us))
        );
        assert!(off.slot(now, start).is_some());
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
