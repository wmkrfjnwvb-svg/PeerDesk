//! 只给相同编码条件下的连续变化帧估价。所有输入在该帧开编或实际发布时已知。
use super::{FrameCost, DOWN_AFTER};
use crate::Time;

/// 同一帧的开编证据与实际输出条件。调节器不接触码流、反馈包或传输队列。
#[derive(Debug, Clone, Copy)]
pub(crate) struct MotionSample {
    pub started: Time,
    pub dimensions: (u16, u16),
    pub cap: u8,
    pub rate_bps: u64,
    pub pressure_at: Option<Time>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Basis {
    dimensions: (u16, u16),
    cap: u8,
}

/// 上一组已发布画面的真实成本。路径给的是扣过保护、排队和余量的净速率。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    pub bytes: u64,
    pub allowance: u64,
    pub affordable_fps: u32,
    /// 窗口内每次开编都观察到路径排队达到既有满载门槛。
    pub backlogged: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct History {
    basis: Option<Basis>,
    last: Option<Time>,
    count: u32,
    bytes: u64,
    allowance: u64,
    rates: u64,
    queued: u32,
    first_report: Option<Time>,
    confirmed: Option<Time>,
    pub price: Option<Price>,
}

impl History {
    /// 缺口不能作为送达。只允许在同一组中沿用已有的第二次确认。
    pub(super) fn before_gap(&self, sample: MotionSample) -> Option<Time> {
        let gap = sample.pressure_at?;
        self.confirmed.filter(|&at| {
            gap > at
                && self.queued == self.count
                && self.basis == Some(sample.basis())
                && !self.expired(sample.started)
        })
    }

    pub(super) fn expired(&self, now: Time) -> bool {
        self.last
            .is_some_and(|at| now.since(at) >= crate::scale::IDLE_AFTER_US)
    }

    fn add(&mut self, cost: FrameCost, rate_bps: u64, renewed: bool) -> Option<Price> {
        self.count += 1;
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(cost.size).unwrap_or(u64::MAX));
        self.allowance = self
            .allowance
            .saturating_add(u64::try_from(cost.budget).unwrap_or(u64::MAX));
        self.rates = self.rates.saturating_add(rate_bps);
        if self.count < DOWN_AFTER {
            return None;
        }
        let sustainable = self.rates / self.bytes.saturating_mul(8);
        let price = Price {
            bytes: self.bytes,
            backlogged: renewed && self.queued == self.count,
            allowance: self.allowance,
            affordable_fps: u32::try_from(sustainable).unwrap_or(u32::MAX),
        };
        self.price = Some(price);
        self.count = 0;
        self.queued = 0;
        self.first_report = None;
        self.confirmed = None;
        self.bytes = 0;
        self.allowance = 0;
        self.rates = 0;
        Some(price)
    }

    pub(super) fn observe(
        &mut self,
        sample: Option<MotionSample>,
        cost: FrameCost,
    ) -> Option<Price> {
        let Some(sample) = sample.filter(|_| cost.budget > 0 && cost.size > cost.budget) else {
            *self = Self::default();
            return None;
        };
        let basis = sample.basis();
        if self.basis != Some(basis) || self.expired(sample.started) {
            *self = Self::default();
        }
        self.basis = Some(basis);
        self.last = Some(sample.started);
        let renewed = sample.pressure_at.is_some_and(|at| {
            self.queued += 1;
            at > *self.first_report.get_or_insert(at)
        });
        if renewed {
            self.confirmed = sample.pressure_at;
        }
        self.add(cost, sample.rate_bps, renewed)
    }
}

impl MotionSample {
    fn basis(self) -> Basis {
        Basis {
            dimensions: self.dimensions,
            cap: self.cap,
        }
    }
}

/// 间隔按采集周期分组。这个周期还没有样本时，再看原会话上限对应的较粗分组。
#[derive(Clone, Copy)]
pub(super) struct Rates {
    pub(super) capture: u32,
    pub(super) output: u32,
}

/// 同一采集间隔的原片报价。收支窗口只看连续超支，这里也保留付得起的样本。
/// 使用采集上限作为时标，不能用实际编码帧率反过来划分采集间隔。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Forecast {
    pub(super) clock: super::supply::Clock,
    last: Option<(Time, Basis)>,
    by_interval: std::collections::BTreeMap<(u32, u64), (Time, u64)>,
}

impl Forecast {
    pub(super) fn published(
        &mut self,
        released: Time,
        sample: Option<MotionSample>,
        cost: FrameCost,
        rates: Rates,
    ) {
        self.observe(sample, cost, rates);
        if let Some((start, _)) = self.last {
            self.clock.published(start, released, cost.size);
        }
    }

    fn interval(&self, now: Time, fps: u32) -> Option<u64> {
        let elapsed = now.since(self.last?.0);
        if elapsed >= crate::scale::IDLE_AFTER_US {
            return None;
        }
        let periods = (elapsed * u64::from(fps) + 500_000) / 1_000_000;
        (periods > 0).then_some(periods)
    }

    fn keys(&self, now: Time, rates: Rates) -> [Option<(u32, u64)>; 2] {
        let key = |fps| self.interval(now, fps).map(|ticks| (fps, ticks));
        // 同频只训练一次。频率也是键的一部分，两拍采集与两拍输出不是同一时长。
        let coarse = if rates.capture == rates.output {
            None
        } else {
            key(rates.output)
        };
        [key(rates.capture), coarse]
    }

    pub(super) fn lookup(&self, now: Time, rates: Rates) -> Option<u64> {
        self.keys(now, rates).into_iter().flatten().find_map(|key| {
            let (at, bytes) = *self.by_interval.get(&key)?;
            (now.since(at) < crate::scale::IDLE_AFTER_US).then_some(bytes)
        })
    }

    pub(super) fn observe(&mut self, sample: Option<MotionSample>, cost: FrameCost, rates: Rates) {
        let Some(sample) = sample.filter(|_| cost.size > 0 && cost.budget > 0) else {
            *self = Self::default();
            return;
        };
        let now = sample.started;
        let basis = sample.basis();
        self.by_interval
            .retain(|_, (at, _)| now.since(*at) < crate::scale::IDLE_AFTER_US);
        if self.last.is_some_and(|(_, previous)| previous != basis) {
            self.by_interval.clear();
            self.clock.clear();
        } else {
            let actual = u64::try_from(cost.size).unwrap_or(u64::MAX);
            for key in self.keys(now, rates).into_iter().flatten() {
                let entry = self.by_interval.entry(key).or_insert((now, actual));
                *entry = (now, approach(entry.1, actual));
            }
        }
        self.last = Some((now, basis));
    }
}

// 与帧份额的间隔平滑一致，差值向新样本靠近四分之一。
fn approach(old: u64, actual: u64) -> u64 {
    let delta = old.abs_diff(actual).div_ceil(4);
    match actual.cmp(&old) {
        std::cmp::Ordering::Equal => old,
        std::cmp::Ordering::Less => old - delta,
        std::cmp::Ordering::Greater => old + delta,
    }
}

#[cfg(test)]
mod forecast_tests {
    use super::*;

    const RATE: Rates = Rates {
        capture: 100,
        output: 100,
    };

    fn sample(us: u64) -> MotionSample {
        MotionSample {
            started: Time(us),
            dimensions: (1920, 1080),
            cap: 30,
            rate_bps: 5_000_000,
            pressure_at: None,
        }
    }

    fn cost(size: usize) -> FrameCost {
        FrameCost {
            encode_us: 5000,
            hardware: false,
            size,
            budget: 12_000,
            qp: Some(30),
            qp_cap: Some(30),
            key: false,
        }
    }

    #[test]
    fn forecast_groups_capture_spacing_even_when_the_cost_fits() {
        let mut prices = Forecast::default();
        assert_eq!(prices.lookup(Time(0), RATE), None);
        prices.observe(Some(sample(0)), cost(13_000), RATE);
        prices.observe(Some(sample(20_000)), cost(10_000), RATE);
        assert_eq!(prices.interval(Time(24_999), 100), None);
        assert_eq!(prices.interval(Time(25_000), 100), Some(1));
        assert_eq!(prices.lookup(Time(34_999), RATE), None);
        assert_eq!(prices.lookup(Time(35_000), RATE), Some(10_000));
        assert_eq!(prices.lookup(Time(44_999), RATE), Some(10_000));
        assert_eq!(prices.lookup(Time(45_000), RATE), None);
        prices.observe(Some(sample(40_000)), cost(9995), RATE);
        assert_eq!(prices.lookup(Time(60_000), RATE), Some(9998));
        prices.observe(Some(sample(60_000)), cost(9998), RATE);
        assert_eq!(prices.lookup(Time(80_000), RATE), Some(9998));
    }

    #[test]
    fn forecast_rejects_an_old_interval_inside_a_fresh_series() {
        use crate::scale::IDLE_AFTER_US;
        let mut prices = Forecast::default();
        prices.observe(Some(sample(0)), cost(16_000), RATE);
        prices.observe(Some(sample(20_000)), cost(14_000), RATE);
        prices.observe(Some(sample(IDLE_AFTER_US)), cost(10_000), RATE);
        let end = Time(20_000 + IDLE_AFTER_US);
        assert_eq!(prices.lookup(Time(end.0 - 1), RATE), Some(14_000));
        assert_eq!(prices.lookup(end, RATE), None);
        prices.observe(Some(sample(end.0)), cost(7000), RATE);
        assert_eq!(prices.lookup(end.plus(20_000), RATE), Some(7000));
        assert_eq!(prices.interval(end.plus(IDLE_AFTER_US), 100), None);
        assert_eq!(prices.interval(end.plus(IDLE_AFTER_US - 1), 100), Some(50));
    }

    #[test]
    fn forecast_accepts_a_one_byte_sample_and_budget() {
        let mut prices = Forecast::default();
        let smallest = FrameCost {
            budget: 1,
            ..cost(1)
        };
        prices.observe(Some(sample(0)), smallest, RATE);
        prices.observe(Some(sample(10_000)), smallest, RATE);
        assert_eq!(prices.lookup(Time(20_000), RATE), Some(1));
    }

    #[test]
    fn forecast_invalidates_incompatible_costs_before_training_again() {
        for (next, actual) in [
            (None, cost(10_000)),
            (Some(sample(40_000)), cost(0)),
            (
                Some(sample(40_000)),
                FrameCost {
                    budget: 0,
                    ..cost(7000)
                },
            ),
            (
                Some(MotionSample {
                    cap: 31,
                    ..sample(40_000)
                }),
                cost(7500),
            ),
            (
                Some(MotionSample {
                    dimensions: (1280, 720),
                    ..sample(40_000)
                }),
                cost(7500),
            ),
        ] {
            let mut prices = Forecast::default();
            prices.observe(Some(sample(0)), cost(15_000), RATE);
            prices.observe(Some(sample(20_000)), cost(10_000), RATE);
            assert_eq!(prices.lookup(Time(40_000), RATE), Some(10_000));
            prices.observe(next, actual, RATE);
            assert!(prices.by_interval.is_empty());
        }
    }
}
