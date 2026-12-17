//! 只给相同编码条件下的连续变化帧估价。所有输入在该帧开编或实际发布时已知。
use super::{FrameCost, DOWN_AFTER};
use crate::media::FrameJob;
use crate::video::{Codec, EncodedFrame, FrameHeader};
use crate::Time;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Basis {
    width: u16,
    height: u16,
    cap: u8,
}

impl Basis {
    fn from_output(cost: FrameCost, encoded: &EncodedFrame) -> Option<Self> {
        if cost.hardware || cost.key || cost.size == 0 {
            return None;
        }
        let cap = cost.qp_cap?;
        let (h, _) = FrameHeader::parse(&encoded.payload).ok()?;
        (h.codec == Codec::H264 && !h.key && cost.qp == Some(cap)).then_some(Self {
            width: h.width,
            height: h.height,
            cap,
        })
    }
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
        job: &FrameJob,
        cost: FrameCost,
        encoded: &EncodedFrame,
    ) -> Option<Price> {
        let basis = Basis::from_output(cost, encoded);
        if self.basis != basis || self.expired(job.started) {
            *self = Self::default();
        }
        self.basis = basis;
        self.last = Some(job.started);
        basis?;
        if job.rate_stale || job.rate_bps == 0 || cost.budget == 0 || cost.size <= cost.budget {
            *self = Self::default();
            return None;
        }
        let reported = job
            .service
            .and_then(crate::media::ServiceBudget::pressure_at);
        let renewed = reported.is_some_and(|at| {
            self.queued += 1;
            at > *self.first_report.get_or_insert(at)
        });
        self.add(cost, job.rate_bps, renewed)
    }
}
