//! 同一次开编使用的会话偏好、运行阶段和成本依据。读取不推进时钟或消费任何通知。
use super::{FrameJob, MediaSender, Resolution, ServiceBudget, Time};
use crate::governor::{FpsLimits, FrameCost, MotionSample, Price};
use crate::policy::Scene;
use crate::video::{Codec, EncodedFrame, FrameHeader};

/// 本端正在处理的需求。发出、收到和真正展示有各自的回执，阶段不代表画面已清晰。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    FirstPicture,
    Recovery,
    Changed,
    Refresh,
    Refinement,
    Idle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameControl {
    pub scene: Scene,
    pub resolution: Resolution,
    pub phase: Phase,
    pub ceiling_fps: u32,
    pub limits: FpsLimits,
    pub price: Option<Price>,
    /// 同尺寸、同软编画质上限的下一帧原片估价。整组实际开销仍按 price 结算。
    pub predicted_bytes: Option<u64>,
    /// 仅使用此前同一编码条件下真实发生的采集机会和开编记录。
    pub supply: Option<crate::governor::MotionSupply>,
}

impl FrameControl {
    #[must_use]
    pub fn fps(self) -> u32 {
        self.limits.cpu_fps.min(self.limits.fit_fps)
    }

    pub(super) fn can_trim(self) -> bool {
        self.scene.continuous() && self.phase == Phase::Changed && self.price.is_some()
    }
}

impl MediaSender {
    fn phase(&self) -> Phase {
        let demand = self.frame_demand(self.input_since.is_some());
        match demand {
            _ if self.last_frame == 0 => Phase::FirstPicture,
            _ if self.key_pending() || demand.loss_notice => Phase::Recovery,
            _ if demand.changed => Phase::Changed,
            _ if demand.refresh.view || demand.refresh.restore => Phase::Refresh,
            _ if demand.encoder => Phase::Refinement,
            _ => Phase::Idle,
        }
    }

    #[must_use]
    pub fn frame_control(&self, now: Time) -> FrameControl {
        let phase = self.phase();
        let scene = self.cfg.policy.scene;
        let (predicted_bytes, supply) = if phase == Phase::Changed
            && scene.continuous()
            && self.refresh == super::Refresh::default()
        {
            (
                self.governor.forecast(now),
                self.governor.motion_supply(now),
            )
        } else {
            (None, None)
        };
        FrameControl {
            phase,
            scene,
            ceiling_fps: self.cfg.fps.max(1),
            limits: self.governor.limits(),
            resolution: self.resolution,
            price: self.governor.recent_price(now),
            predicted_bytes,
            supply,
        }
    }
}

impl FrameJob {
    /// 以当前净速率和最近完整采集周期的原片成本估价。不叠加帧率限制。
    #[must_use]
    pub fn affordable_motion_fps(&self) -> Option<u64> {
        if self.rate_stale {
            return None;
        }
        self.control.supply?.affordable_fps(self.rate_bps)
    }

    /// 只有实际触及画质上限的变化帧才能定价。尺寸来自码流，保护与排队证据来自开编快照。
    pub(super) fn motion_sample(
        &self,
        cost: FrameCost,
        encoded: &EncodedFrame,
    ) -> Option<MotionSample> {
        if self.rate_stale || self.rate_bps == 0 || cost.hardware || cost.key {
            return None;
        }
        let queue = self.service.map(ServiceBudget::queue_cost);
        // 队列折扣可能让宽带画质上限退出。只有新内容本身也超支时，
        // 才把 8 位 H.264 的格式上限作为没有显式上限时的最后证据。
        let pressure_at = queue
            .filter(|_| self.control.phase == Phase::Changed)
            .and_then(|q| q.pressure_at(cost.size));
        let cap = cost.qp_cap.or_else(|| {
            pressure_at
                .filter(|_| self.control.scene.continuous())
                .map(|_| 51)
        })?;
        if cost.qp != Some(cap) {
            return None;
        }
        let (h, _) = FrameHeader::parse(&encoded.payload).ok()?;
        (h.codec == Codec::H264 && !h.key).then_some(MotionSample {
            started: self.started,
            dimensions: (h.width, h.height),
            cap,
            rate_bps: self.rate_bps,
            pressure_at,
        })
    }
}
