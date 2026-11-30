//! 拥塞窗口和对编码器的回压（WebRTC `CongestionWindowPushbackController`）。空实现。

use crate::flow::types::{Bps, Bytes, PacketResult};

/// 空实现：没有拥塞窗口，不压码率。
#[derive(Debug, Default)]
pub struct CongestionWindowPushback;

impl CongestionWindowPushback {
    /// 发出一些字节。
    pub fn on_sent(&mut self, _size: Bytes) {}

    /// 一批反馈结果（确认了的不再算在途）。
    pub fn on_acked(&mut self, _results: &[PacketResult]) {}

    /// 在途上限。
    #[must_use]
    pub const fn window(&self) -> Option<Bytes> {
        None
    }

    /// 在途太多时压低给编码器的码率；现在透传。
    #[must_use]
    pub const fn adjust(&self, target: Bps) -> Bps {
        target
    }
}
