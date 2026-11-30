//! 用户设置（设计 §7）：都是约束，在入口解析一次，一路往下传。核心库不读环境变量。空实现：全部自动。

use super::types::Bps;

/// 偏好：带宽或 CPU 不够时先动哪个维度（设计 §6.2 降级表选哪一行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preference {
    /// 自动（办公）。
    #[default]
    Auto,
    /// 画质优先。
    Quality,
    /// 流畅优先。
    Smooth,
}

/// 用户设置。锁定的维度从降级顺序里去掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UserConstraints {
    /// 偏好。
    pub preference: Preference,
    /// 帧率上限；`None` 是自动。
    pub fps_cap: Option<u32>,
    /// 固定分辨率（像素数）；`None` 是自动（跟随控制端窗口）。
    pub fixed_pixels: Option<u64>,
    /// 码率上限；`None` 是不限。
    pub max_bps: Option<Bps>,
}
