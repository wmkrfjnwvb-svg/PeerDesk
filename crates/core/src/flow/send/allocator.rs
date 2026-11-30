//! 码率分配（WebRTC `BitrateAllocator`）：目标码率里视频能用多少。空实现。

use crate::flow::types::Bps;

/// 空实现：全给视频。
#[derive(Debug, Default)]
pub struct BitrateAllocator;

impl BitrateAllocator {
    /// 视频能用多少。
    #[must_use]
    pub const fn allocate(&self, target: Bps) -> Bps {
        target
    }
}
