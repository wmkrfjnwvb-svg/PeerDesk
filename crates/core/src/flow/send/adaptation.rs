//! 适配（WebRTC `VideoStreamAdapter`、`ResourceAdaptationProcessor`；设计 §6 的适配策略）：
//! 帧率、分辨率、QP 怎么动。唯一动手的地方：读连接阶段、内容状态、不足信号、用户设置，按降级表一次只动一步，
//! 动完有驻留时间。降级表：自动 = QP 到上限 → 帧率 → 分辨率；画质优先 = 帧率 → QP → 分辨率；
//! 流畅优先 = QP → 分辨率 → 帧率；锁定的维度从顺序里去掉。空实现：不限。

use super::content::ContentState;
use super::deficit::Deficit;
use crate::flow::config::UserConstraints;
use crate::flow::phase::Phase;

/// 对画面来源和编码的限制（WebRTC `VideoSourceRestrictions`，加 QP）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Restrictions {
    /// 帧率上限；`None` 是不限。
    pub max_fps: Option<u32>,
    /// 像素数上限；`None` 是不限。
    pub max_pixels: Option<u64>,
    /// 静止后补清晰的目标 QP；`None` 是不补。
    pub refine_qp: Option<u8>,
}

/// 空实现：不限。
#[derive(Debug, Default)]
pub struct VideoStreamAdapter {
    constraints: UserConstraints,
}

impl VideoStreamAdapter {
    /// 用户设置。
    #[must_use]
    pub const fn new(constraints: UserConstraints) -> Self {
        Self { constraints }
    }

    /// 一帧编完：编码耗时和 QP（WebRTC 的资源输入）。
    pub fn on_frame(&mut self, _encode_us: u64, _qp: u8) {}

    /// 现在的限制。
    #[must_use]
    pub const fn restrictions(
        &self,
        _phase: Phase,
        _content: ContentState,
        _deficit: Deficit,
    ) -> Restrictions {
        Restrictions {
            max_fps: self.constraints.fps_cap,
            max_pixels: self.constraints.fixed_pixels,
            refine_qp: None,
        }
    }
}
