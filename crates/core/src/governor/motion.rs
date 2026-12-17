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
    pub price: Option<Price>,
}

impl History {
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
        let basis = Basis {
            dimensions: sample.dimensions,
            cap: sample.cap,
        };
        if self.basis != Some(basis) || self.expired(sample.started) {
            *self = Self::default();
        }
        self.basis = Some(basis);
        self.last = Some(sample.started);
        let renewed = sample.pressure_at.is_some_and(|at| {
            self.queued += 1;
            at > *self.first_report.get_or_insert(at)
        });
        self.add(cost, sample.rate_bps, renewed)
    }
}
