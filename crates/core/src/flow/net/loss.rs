//! 丢包检测（WebRTC `LossBasedBweV2`）。空实现。

use crate::flow::types::{Bps, PacketResult};

/// 空实现：不限。
#[derive(Debug, Default)]
pub struct LossBasedBwe;

impl LossBasedBwe {
    /// 一批反馈结果。
    pub fn on_results(&mut self, _results: &[PacketResult]) {}

    /// 按丢包给的码率上限。
    #[must_use]
    pub const fn limit(&self) -> Option<Bps> {
        None
    }
}
