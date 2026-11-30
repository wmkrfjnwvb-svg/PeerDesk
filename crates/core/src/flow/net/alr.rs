//! 应用受限区（WebRTC `AlrDetector`）：发送端是不是没用满码率。空实现。

use crate::flow::types::SentPacket;

/// 空实现：不在应用受限区。
#[derive(Debug, Default)]
pub struct AlrDetector;

impl AlrDetector {
    /// 发出一个包。
    pub fn on_sent(&mut self, _packet: &SentPacket) {}

    /// 是否在应用受限区。
    #[must_use]
    pub const fn in_alr(&self) -> bool {
        false
    }
}
