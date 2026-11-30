//! 合成目标码率（WebRTC `SendSideBandwidthEstimation`）：延迟、丢包、探测的结果在这里合成一个数。空实现。

use super::delay::{QueueCause, Usage};
use crate::flow::types::Bps;

/// 空实现：保持起始码率。
#[derive(Debug)]
pub struct SendSideBandwidthEstimation {
    target: Bps,
}

impl SendSideBandwidthEstimation {
    /// 从 `start` 起步。
    #[must_use]
    pub const fn new(start: Bps) -> Self {
        Self { target: start }
    }

    /// 延迟趋势、排队是谁的、延迟估计、丢包上限、探测结果。
    pub fn update(
        &mut self,
        _usage: Usage,
        _cause: QueueCause,
        _delay: Option<Bps>,
        _loss: Option<Bps>,
        _probe: Option<Bps>,
    ) {
    }

    /// 目标码率。
    #[must_use]
    pub const fn target(&self) -> Bps {
        self.target
    }
}
