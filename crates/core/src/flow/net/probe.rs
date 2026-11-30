//! 探测（WebRTC `ProbeController` 和 `ProbeBitrateEstimator`）。空实现。

use crate::flow::types::{Bps, PacketResult, ProbeCluster};
use crate::time::Time;

/// 什么时候探、按多快探。空实现：不探。
#[derive(Debug, Default)]
pub struct ProbeController;

impl ProbeController {
    /// 定时调用：是否在应用受限区、现在的码率。
    pub fn on_interval(&mut self, _now: Time, _in_alr: bool, _target: Bps) {}

    /// 要发的探测。
    #[must_use]
    pub const fn pending(&self) -> Vec<ProbeCluster> {
        Vec::new()
    }
}

/// 按组号算探测结果。空实现：没有结果。
#[derive(Debug, Default)]
pub struct ProbeBitrateEstimator;

impl ProbeBitrateEstimator {
    /// 一批反馈结果。
    pub fn on_results(&mut self, _results: &[PacketResult]) {}

    /// 取走最新的探测结果。
    pub fn take(&mut self) -> Option<Bps> {
        None
    }
}
