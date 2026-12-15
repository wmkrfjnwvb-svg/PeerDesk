//! 只在提交软件补清晰任务之前决定能否花掉这一步。提交后参考已经改变，不丢弃产物。
use super::{qp, H264Encoder, REFINE_STEP_US};
use peerdesk_core::scale::LONG_IDLE_US;
use peerdesk_core::time::Time;

#[derive(Debug, Clone, Copy)]
pub(super) struct Estimate {
    pub wire_bytes: u64,
    pub available: u64,
}

impl H264Encoder {
    pub(super) fn refine_estimate(&self, choice: qp::Choice) -> Option<Estimate> {
        let service = self.service?;
        let step = choice.step?;
        step.limit?;
        let bytes = usize::try_from(step.accepted_bytes?).ok()?;
        Some(Estimate {
            wire_bytes: service.wire_bytes(bytes)?,
            available: service.available(REFINE_STEP_US),
        })
    }

    /// 带宽证据过期且新任务预计挤占交互时段时，暂缓后台工作。
    /// 沿用分辨率策略的长静止边界，静止无回报时也有机会继续变清晰。
    pub(super) fn defer_refine(&self, quote: Estimate) -> bool {
        self.rate_stale
            && quote.wire_bytes > quote.available
            && self
                .frame_at
                .zip(self.changed_at)
                .is_some_and(|(now, at): (Time, Time)| now.since(at) < LONG_IDLE_US)
    }
}
