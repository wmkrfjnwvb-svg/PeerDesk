//! 已经开编的两个相邻任务界定一个周期。只有第二个任务也成功发布后才采信。
//! 帧唤醒和定时采集都走同一个入口，不假设显示器或采集时钟正好等于请求值。
use super::DOWN_AFTER;
use crate::{scale::IDLE_AFTER_US, Time};
use std::collections::VecDeque;

/// 同一软件编码条件下近期完成的周期总和。不能用实测的开编频率再次限制采集。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct MotionSupply {
    pub cycles: u32,
    /// 从开编到发布期间编码槽被占用的时间，包含软件线程的等待。
    pub occupied_us: u64,
    /// 发布后等到下一次有新画面、编码器空闲的采集机会。
    pub next_source_us: u64,
    /// 从该机会到真正开编，包含节奏、在途约束和本机调度。
    pub admission_us: u64,
    /// 各周期终点的实际编码长度。第一帧只确定起点，不向新条件追收旧画面的费用。
    pub payload_bytes: u64,
}

impl MotionSupply {
    /// 仅扣除准入等待时观察到的机会频率。不能据此推断网络或硬件的上限。
    #[must_use]
    pub fn opportunity_fps(self) -> u64 {
        self.rate(0)
    }

    #[must_use]
    pub fn started_fps(self) -> u64 {
        self.rate(self.admission_us)
    }

    /// 按开编时扣过保护和排队的净速率计算供得起的帧率。未测速则保持未知。
    #[must_use]
    pub fn affordable_fps(self, net_bps: u64) -> Option<u64> {
        let rate = std::num::NonZeroU64::new(net_bps)?;
        let bits = u128::from(self.payload_bytes) * 8;
        let capacity = u128::from(rate.get()) * u128::from(self.cycles);
        u64::try_from(capacity.checked_div(bits)?).ok()
    }

    fn rate(self, waiting: u64) -> u64 {
        let period = self.occupied_us + self.next_source_us + waiting;
        (u64::from(self.cycles) * 1_000_000)
            .checked_div(period)
            .unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slot {
    start: Time,
    released: Time,
    ready: Option<Time>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Clock {
    last: Option<Slot>,
    cycles: VecDeque<(Time, MotionSupply)>,
}

fn expired(now: Time, prior: Time) -> bool {
    now.since(prior) >= IDLE_AFTER_US
}

impl Clock {
    pub(super) fn ready(&mut self, now: Time, changed: bool) {
        if !changed {
            self.clear();
        } else if let Some(slot) = &mut self.last {
            slot.ready.get_or_insert(now);
        }
    }

    pub(super) fn clear(&mut self) {
        self.last = None;
        self.cycles.clear();
    }

    pub(super) fn published(&mut self, start: Time, released: Time, size: usize) {
        if released <= start {
            self.clear();
            return;
        }
        let next = Slot {
            start,
            released,
            ready: None,
        };
        let Some(Slot {
            start: prior,
            released: end,
            ready: Some(ready),
        }) = self.last.replace(next)
        else {
            self.cycles.clear();
            return;
        };
        if ready < end || ready > start {
            self.cycles.clear();
            return;
        }
        self.cycles.push_back((
            prior,
            MotionSupply {
                cycles: 1,
                occupied_us: end.since(prior),
                next_source_us: ready.since(end),
                admission_us: start.since(ready),
                payload_bytes: u64::try_from(size).unwrap_or(u64::MAX),
            },
        ));
        while self
            .cycles
            .front()
            .is_some_and(|(at, _)| expired(released, *at))
        {
            self.cycles.pop_front();
        }
    }

    pub(super) fn sample(&self, now: Time) -> Option<MotionSupply> {
        let mut sum = MotionSupply::default();
        for (at, window) in self.cycles.iter().rev() {
            if expired(now, *at) {
                break;
            }
            sum.cycles += window.cycles;
            sum.occupied_us += window.occupied_us;
            sum.next_source_us += window.next_source_us;
            sum.admission_us += window.admission_us;
            sum.payload_bytes = sum.payload_bytes.checked_add(window.payload_bytes)?;
        }
        (sum.cycles >= DOWN_AFTER).then_some(sum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn motion_clock() -> Clock {
        let mut clock = Clock::default();
        for t in [0, 1000, 2000, 3000] {
            clock.published(Time(t), Time(t + 500), 400);
            clock.ready(Time(t + 500), true);
        }
        clock
    }

    #[test]
    fn motion_supply_rejects_zero_duration_even_after_a_ready_slot() {
        let mut clock = motion_clock();
        assert!(clock.sample(Time(4000)).is_some());
        clock.published(Time(4000), Time(4000), 1200);
        assert!(clock.sample(Time(4000)).is_none());
        assert_eq!(MotionSupply::default().started_fps(), 0);
        assert_eq!(MotionSupply::default().opportunity_fps(), 0);
    }

    #[test]
    fn motion_supply_requires_valid_local_times_and_expires_each_cycle() {
        let mut s = motion_clock();
        let v = s.sample(Time(IDLE_AFTER_US - 1)).unwrap();
        assert_eq!(v.next_source_us, 0);
        assert_eq!(v.opportunity_fps(), 2000);
        assert_eq!(v.started_fps(), 1000);
        assert!(s.sample(Time(IDLE_AFTER_US)).is_none());
        s.published(Time(IDLE_AFTER_US), Time(IDLE_AFTER_US + 500), 400);
        assert!(s.sample(Time(IDLE_AFTER_US + 500)).is_some());
        s.published(Time(IDLE_AFTER_US + 501), Time(IDLE_AFTER_US + 501), 400);
        assert!(s.sample(Time(IDLE_AFTER_US + 501)).is_none());
        for ready in [4499, 5001] {
            let mut s = motion_clock();
            s.published(Time(4000), Time(4500), 400);
            s.ready(Time(ready), true);
            s.published(Time(5000), Time(5500), 400);
            assert!(s.sample(Time(5500)).is_none());
        }
    }
}
