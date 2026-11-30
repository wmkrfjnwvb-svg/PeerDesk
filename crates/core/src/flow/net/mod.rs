//! 网络控制（WebRTC `GoogCcNetworkController`，`modules/congestion_controller/goog_cc/`）。
//!
//! 只回答“现在按多少码率发、节奏多快、要不要探测、在途上限多少”。只读发包记录、反馈和时钟，
//! 不读编码、策略的任何东西。各子模块和 WebRTC 一一对应，现在都是空实现或透传：
//!
//! | 子模块 | WebRTC | 现在 |
//! |---|---|---|
//! | [`feedback`] | `TransportFeedbackAdapter` | 反馈对上发包记录（透传） |
//! | [`acked`] | `AcknowledgedBitrateEstimator` | 没有估计 |
//! | [`delay`] | `DelayBasedBwe`（`InterArrivalDelta`、`TrendlineEstimator`、`AimdRateControl`）；设计：排队是谁的 | 一直正常、算自己的、没有估计 |
//! | [`loss`] | `LossBasedBweV2` | 不限 |
//! | [`probe`] | `ProbeController`、`ProbeBitrateEstimator` | 不探、没有结果 |
//! | [`alr`] | `AlrDetector` | 不在应用受限区 |
//! | [`pushback`] | `CongestionWindowPushbackController` | 没有拥塞窗口、不压 |
//! | [`estimate`] | `SendSideBandwidthEstimation`；设计：只在自己的排队过载时降，别人的排队保持 | 保持起始码率 |
//!
//! [`NetworkUpdate`] 只能在这个模块（含子模块）里构造：目标码率只有网络控制能写。

pub mod acked;
pub mod alr;
pub mod delay;
pub mod estimate;
pub mod feedback;
pub mod loss;
pub mod probe;
pub mod pushback;

use super::types::{Bps, Bytes, FeedbackItem, ProbeCluster, SentPacket};
use crate::time::Time;

/// 网络控制的唯一输出（WebRTC `NetworkControlUpdate`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkUpdate {
    target: Bps,
    pacing: Bps,
    probes: Vec<ProbeCluster>,
    congestion_window: Option<Bytes>,
}

impl NetworkUpdate {
    /// 目标码率。
    #[must_use]
    pub const fn target(&self) -> Bps {
        self.target
    }

    /// 节奏器的发送速率。
    #[must_use]
    pub const fn pacing(&self) -> Bps {
        self.pacing
    }

    /// 要发的探测。
    #[must_use]
    pub fn probes(&self) -> &[ProbeCluster] {
        &self.probes
    }

    /// 在途上限；`None` 是不限。
    #[must_use]
    pub const fn congestion_window(&self) -> Option<Bytes> {
        self.congestion_window
    }
}

/// 网络控制的接口（WebRTC `NetworkControllerInterface`）。
pub trait NetworkController {
    /// 发出一个包。
    fn on_sent(&mut self, packet: &SentPacket);
    /// 收到一份反馈。
    fn on_feedback(&mut self, now: Time, feedback: &[FeedbackItem]);
    /// 定时调用（WebRTC `OnProcessInterval`）。
    fn on_interval(&mut self, now: Time);
    /// 现在的输出（查询，不改状态）。
    fn update(&self) -> NetworkUpdate;
}

/// GCC 的模子：子模块按 WebRTC 的顺序接起来，里面现在都是空的。
#[derive(Debug)]
pub struct GoogCc {
    feedback: feedback::TransportFeedbackAdapter,
    acked: acked::AcknowledgedBitrateEstimator,
    delay: delay::DelayBasedBwe,
    loss: loss::LossBasedBwe,
    probe_controller: probe::ProbeController,
    probe_estimator: probe::ProbeBitrateEstimator,
    alr: alr::AlrDetector,
    pushback: pushback::CongestionWindowPushback,
    estimate: estimate::SendSideBandwidthEstimation,
}

impl GoogCc {
    /// 从 `start` 起步。
    #[must_use]
    pub fn new(start: Bps) -> Self {
        Self {
            feedback: feedback::TransportFeedbackAdapter::default(),
            acked: acked::AcknowledgedBitrateEstimator,
            delay: delay::DelayBasedBwe,
            loss: loss::LossBasedBwe,
            probe_controller: probe::ProbeController,
            probe_estimator: probe::ProbeBitrateEstimator,
            alr: alr::AlrDetector,
            pushback: pushback::CongestionWindowPushback,
            estimate: estimate::SendSideBandwidthEstimation::new(start),
        }
    }
}

impl NetworkController for GoogCc {
    fn on_sent(&mut self, packet: &SentPacket) {
        self.feedback.on_sent(packet);
        self.alr.on_sent(packet);
        self.pushback.on_sent(packet.size);
    }

    fn on_feedback(&mut self, now: Time, feedback: &[FeedbackItem]) {
        let results = self.feedback.on_feedback(feedback);
        self.acked.on_results(&results);
        self.probe_estimator.on_results(&results);
        let probe = self.probe_estimator.take();
        self.delay
            .on_results(now, &results, self.acked.rate(), probe);
        self.loss.on_results(&results);
        self.pushback.on_acked(&results);
        self.estimate.update(
            self.delay.usage(),
            self.delay.queue_cause(),
            self.delay.estimate(),
            self.loss.limit(),
            probe,
        );
    }

    fn on_interval(&mut self, now: Time) {
        self.probe_controller
            .on_interval(now, self.alr.in_alr(), self.estimate.target());
    }

    fn update(&self) -> NetworkUpdate {
        let target = self.pushback.adjust(self.estimate.target());
        NetworkUpdate {
            target,
            pacing: target,
            probes: self.probe_controller.pending(),
            congestion_window: self.pushback.window(),
        }
    }
}
