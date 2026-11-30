//! 显示时机（WebRTC `FrameBuffer`、`VCMTiming`、`JitterEstimator`）。远程桌面不缓冲。空实现。

use crate::time::Time;

/// 空实现：到齐就显示。
#[derive(Debug, Default)]
pub struct FrameBuffer;

impl FrameBuffer {
    /// 一帧在 `complete` 时到齐，什么时候显示。
    #[must_use]
    pub const fn render_at(&self, complete: Time) -> Time {
        complete
    }
}
