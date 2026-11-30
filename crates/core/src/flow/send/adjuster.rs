//! 码率校正（WebRTC `EncoderBitrateAdjuster`）：编码器常超发，按实际出的码率校正给它的目标。空实现。

use crate::flow::types::Bps;

/// 空实现：透传。
#[derive(Debug, Default)]
pub struct EncoderBitrateAdjuster;

impl EncoderBitrateAdjuster {
    /// 给编码器的目标码率。
    #[must_use]
    pub const fn adjust(&self, target: Bps) -> Bps {
        target
    }
}
