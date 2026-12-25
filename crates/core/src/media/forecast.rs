//! 只用发送端已收到的回报。确认包含反馈路径和反馈调度，不能当成屏幕实显。
//! 两个模型在相同帧上比较发布至确认的误差。解码预算只参与超时决策。
use crate::time::Time;
use std::collections::VecDeque;

const AGE: u64 = 2_000_000;
const HISTORY: usize = 64;
const WARM: usize = 8;

#[derive(Debug, Clone, Copy)]
struct Pending {
    id: u32,
    at: Time,
    wire: u64,
    rtt: u64,
    predictions: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    at: Time,
    wire: u64,
    excess: u64,
}

#[derive(Debug, Default)]
pub(super) struct Forecast {
    pending: VecDeque<Pending>,
    samples: VecDeque<Sample>,
    errors: VecDeque<(Time, u64, u64)>,
    decode: Option<(Time, u64)>,
    free: Time,
    last: Option<Time>,
}

fn push<T>(q: &mut VecDeque<T>, value: T, limit: usize) {
    if q.len() >= limit {
        q.pop_front();
    }
    q.push_back(value);
}

// 固定大小的局部工作区，偶数项取中间两项的平均值。
fn median(values: impl Iterator<Item = u64>) -> Option<u64> {
    let mut buf = [0; HISTORY];
    let mut n = 0;
    for (slot, x) in buf.iter_mut().zip(values) {
        *slot = x;
        n += 1;
    }
    let data = buf.get_mut(..n)?;
    data.sort_unstable();
    Some(data.get(n.checked_sub(1)? / 2)?.midpoint(*data.get(n / 2)?))
}

impl Forecast {
    pub(super) fn decode(&mut self, now: Time, queue: u32, service: u32) {
        let work = u64::from(queue) + u64::from(service);
        if work <= 250_000 && self.decode.is_none_or(|(at, _)| now >= at) {
            self.decode = Some((now, work));
        }
    }

    pub(super) fn delivered(&mut self, id: u32, now: Time) {
        let Some(i) = self.pending.iter().position(|p| p.id == id) else {
            return;
        };
        let Some(p) = self.pending.remove(i) else {
            return;
        };
        let elapsed = now.since(p.at);
        if elapsed == 0 || elapsed > AGE || self.samples.back().is_some_and(|s| s.at > now) {
            return;
        }
        push(
            &mut self.samples,
            Sample {
                at: now,
                wire: p.wire,
                excess: elapsed.saturating_sub(p.rtt),
            },
            HISTORY,
        );
        if let Some((a, b)) = p.predictions {
            push(
                &mut self.errors,
                (now, a.abs_diff(elapsed), b.abs_diff(elapsed)),
                128,
            );
        }
    }

    fn models(&self, wire: u64, rtt: u64, wait: u64) -> Option<(u64, u64)> {
        if self.samples.len() < WARM {
            return None;
        }
        let x = median(self.samples.iter().map(|s| s.wire))?;
        let y = median(self.samples.iter().map(|s| s.excess))?;
        let offset = median(self.samples.iter().map(|s| s.excess.saturating_sub(s.wire)))?;
        let common = rtt.saturating_add(wait);
        let basic = common.saturating_add(offset).saturating_add(wire);
        let large = self.samples.iter().filter(|s| s.wire > x * 2);
        if large.clone().count() < WARM {
            return Some((basic, basic));
        }
        // 千分比斜率，样本和当前帧的长度时间均由 AGE 约束。
        let slope =
            median(large.map(|s| s.excess.saturating_sub(y) * 1000 / (s.wire - x)))?.min(2000);
        let intercept = y.saturating_sub(x * slope / 1000);
        Some((
            basic,
            common
                .saturating_add(intercept)
                .saturating_add(wire * slope / 1000),
        ))
    }

    pub(super) fn publish(
        &mut self,
        id: u32,
        now: Time,
        bytes: u64,
        rate: u64,
        encode_us: u64,
        rtt_us: u64,
    ) -> bool {
        if self
            .last
            .is_some_and(|last| now < last || now.since(last) > AGE)
        {
            *self = Self::default();
        }
        self.last = Some(now);
        if rate == 0 || bytes == 0 || !(1..=AGE).contains(&rtt_us) || encode_us > AGE {
            return false;
        }
        let wire = bytes.saturating_mul(8_000_000).div_ceil(rate);
        if wire > AGE || self.pending.iter().any(|p| p.id == id) {
            return false;
        }
        while self.samples.front().is_some_and(|s| now.since(s.at) > AGE) {
            self.samples.pop_front();
        }
        while self.errors.front().is_some_and(|s| now.since(s.0) > AGE) {
            self.errors.pop_front();
        }
        let wait = self.free.since(now);
        self.free = self.free.max(now).plus(wire).min(now.plus(AGE));
        let predictions = self.models(wire, rtt_us, wait);
        push(
            &mut self.pending,
            Pending {
                id,
                at: now,
                wire,
                rtt: rtt_us,
                predictions,
            },
            HISTORY,
        );
        let Some((basic, calibrated)) = predictions else {
            return false;
        };
        let use_slope = self.errors.len() >= 16
            && self.errors.iter().map(|e| e.1).sum::<u64>()
                > self.errors.iter().map(|e| e.2).sum::<u64>();
        let estimate = if use_slope { calibrated } else { basic };
        let decode = self
            .decode
            .filter(|(at, _)| *at <= now && now.since(*at) <= 250_000)
            .map_or(0, |(_, work)| work);
        estimate + encode_us + decode > (rtt_us + 33_333).max(50_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Forecast {
        let mut f = Forecast::default();
        for id in 0..8 {
            let now = Time(u64::from(id) * 50_000);
            assert!(!f.publish(id, now, 1000, 8_000_000, 40_000, 40_000));
            f.delivered(id, now.plus(41_000));
            f.delivered(id, now.plus(42_000));
        }
        assert_eq!(f.samples.len(), WARM);
        assert!(f.errors.is_empty());
        f
    }

    #[test]
    fn only_confirmed_frames_train_and_decode_expires() {
        let mut f = ready();
        assert!(!f.publish(8, Time(400_000), 20_000, 8_000_000, 10_000, 40_000));
        f.decode(Time(420_000), 2000, 3000);
        assert!(f.publish(9, Time(450_000), 20_000, 8_000_000, 10_000, 40_000));
        assert!(!f.publish(10, Time(700_000), 20_000, 8_000_000, 10_000, 40_000));
        assert!(f.errors.is_empty());
        f.delivered(9, Time(720_000));
        assert_eq!(f.errors.len(), 1);
        assert!(!f.publish(
            11,
            Time(700_000 + AGE + 1),
            100_000,
            8_000_000,
            10_000,
            40_000
        ));
        assert!(f.samples.is_empty());
    }

    #[test]
    fn outstanding_wire_time_is_not_free() {
        let mut f = ready();
        assert!(!f.publish(8, Time(400_000), 20_000, 8_000_000, 10_000, 40_000));
        assert!(f.publish(9, Time(403_000), 20_000, 8_000_000, 10_000, 40_000));
        assert!(!f.publish(10, Time(450_000), 20_000, 8_000_000, 10_000, 40_000));
    }

    #[test]
    fn observed_transfer_slope_needs_prior_error_evidence() {
        let mut f = Forecast::default();
        for id in 0..36 {
            let now = Time(u64::from(id) * 50_000);
            // 1 s = 1 MB；观察到传输耗时只有估计的一半。
            let bytes = if id % 3 == 0 { 10_000 } else { 1_000 };
            let _ = f.publish(id, now, bytes, 8_000_000, 10_000, 40_000);
            f.delivered(id, now.plus(40_000 + bytes / 2));
        }
        assert_eq!(f.models(40_000, 40_000, 0), Some((80_000, 60_000)));
        assert!(!f.publish(36, Time(1_800_000), 40_000, 8_000_000, 10_000, 40_000));
        f.errors.clear();
        assert!(f.publish(37, Time(1_850_000), 40_000, 8_000_000, 10_000, 40_000));
    }

    #[test]
    fn invalid_or_expired_observations_cannot_authorize_a_burst() {
        let mut f = ready();
        assert!(!f.publish(8, Time(400_000), u64::MAX, 1, 0, 1));
        assert!(!f.publish(9, Time(400_000), 1, 0, 0, 1));
        f.decode(Time(400_000), u32::MAX, u32::MAX);
        assert!(!f.publish(10, Time(400_000), 20_000, 8_000_000, 10_000, 40_000));
        f.delivered(10, Time(400_000 + AGE + 1));
        assert_eq!(f.samples.len(), WARM);
        for id in 11..500 {
            let _ = f.publish(id, Time(u64::MAX), 1, 1_000_000, 10_000, 20_000);
        }
        assert_eq!(f.pending.len(), HISTORY);
        assert!(f.samples.is_empty());
    }
}
