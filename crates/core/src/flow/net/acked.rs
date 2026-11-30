//! 送达估计（WebRTC `AcknowledgedBitrateEstimator`）：链路忙的时候实际送多快。空实现。

use crate::flow::types::{Bps, PacketResult};

/// 空实现：没有估计。
#[derive(Debug, Default)]
pub struct AcknowledgedBitrateEstimator;

impl AcknowledgedBitrateEstimator {
    /// 一批反馈结果。
    pub fn on_results(&mut self, _results: &[PacketResult]) {}

    /// 估计的送达速率。
    #[must_use]
    pub const fn rate(&self) -> Option<Bps> {
        None
    }
}
