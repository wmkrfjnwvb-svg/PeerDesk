//! 内容状态（设计 §4.3，远程桌面特有）：静止、轻操作、滚动切换、视频区域。“刚连上”不归它。空实现。

/// 内容状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentState {
    /// 没有变化：不发新帧，补清晰。
    Still,
    /// 鼠标、打字：变化小，优先跟手。
    Light,
    /// 滚动、切换：大面积变化。
    Burst,
    /// 局部持续变化（视频区域）。
    Video,
}

/// 空实现：一律当作有变化（滚动切换）。
#[derive(Debug, Default)]
pub struct ContentAnalyzer;

impl ContentAnalyzer {
    /// 一帧的变化面积（‰）。
    pub fn on_change(&mut self, _area_permille: u16) {}

    /// 现在的内容状态。
    #[must_use]
    pub const fn state(&self) -> ContentState {
        ContentState::Burst
    }
}
