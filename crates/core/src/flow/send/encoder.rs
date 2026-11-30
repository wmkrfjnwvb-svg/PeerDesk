//! 编码参数（WebRTC `VideoStreamEncoder` 定码率、帧率的那部分）。
//!
//! [`EncodeParams`] 只能在这个模块里构造：编码参数只有这里能写。编码器只认它，不自己推算码率。

use super::adaptation::Restrictions;
use crate::flow::types::{Bps, Bytes};

/// 一帧的编码参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeParams {
    target: Bps,
    frame_interval_us: u64,
    max_pixels: Option<u64>,
    qp_max: u8,
    refine_qp: Option<u8>,
    frame_bytes_cap: Bytes,
}

impl EncodeParams {
    /// 目标码率。
    #[must_use]
    pub const fn target(&self) -> Bps {
        self.target
    }

    /// 两帧之间至少隔多久（帧率上限）。
    #[must_use]
    pub const fn frame_interval_us(&self) -> u64 {
        self.frame_interval_us
    }

    /// 像素数上限；`None` 是原尺寸。
    #[must_use]
    pub const fn max_pixels(&self) -> Option<u64> {
        self.max_pixels
    }

    /// QP 上限（字不糊）。
    #[must_use]
    pub const fn qp_max(&self) -> u8 {
        self.qp_max
    }

    /// 静止后补清晰的目标 QP；`None` 是不补（设计 §6.3，补清晰由 QpControl 逐帧执行）。
    #[must_use]
    pub const fn refine_qp(&self) -> Option<u8> {
        self.refine_qp
    }

    /// 这一帧最多多大。
    #[must_use]
    pub const fn frame_bytes_cap(&self) -> Bytes {
        self.frame_bytes_cap
    }
}

/// 最简单的实现：固定帧率上限和 QP 上限，每帧上限 = 码率 ÷ 帧率。
#[derive(Debug, Clone, Copy)]
pub struct EncoderSettings {
    fps: u32,
    qp_max: u8,
}

impl EncoderSettings {
    /// `fps` 是帧率上限（0 按 1 算），`qp_max` 是 QP 上限。
    #[must_use]
    pub const fn new(fps: u32, qp_max: u8) -> Self {
        Self { fps, qp_max }
    }

    /// 按目标码率和适配的限制定编码参数。
    #[must_use]
    pub fn decide(&self, target: Bps, restrictions: Restrictions) -> EncodeParams {
        let fps = u64::from(
            restrictions
                .max_fps
                .map_or(self.fps, |m| m.min(self.fps))
                .max(1),
        );
        EncodeParams {
            target,
            frame_interval_us: 1_000_000 / fps,
            max_pixels: restrictions.max_pixels,
            qp_max: self.qp_max,
            refine_qp: restrictions.refine_qp,
            frame_bytes_cap: Bytes(target.0 / 8 / fps),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_cap_splits_the_rate_over_the_frames_and_restrictions_apply() {
        let s = EncoderSettings::new(30, 28);
        let p = s.decide(Bps(2_400_000), Restrictions::default());
        assert_eq!(
            (
                p.frame_interval_us(),
                p.qp_max(),
                p.frame_bytes_cap(),
                p.max_pixels()
            ),
            (33_333, 28, Bytes(10_000), None)
        );
        let r = Restrictions {
            max_fps: Some(10),
            max_pixels: Some(921_600),
            refine_qp: Some(18),
        };
        let p = s.decide(Bps(2_400_000), r);
        assert_eq!(
            (
                p.frame_interval_us(),
                p.frame_bytes_cap(),
                p.max_pixels(),
                p.refine_qp()
            ),
            (100_000, Bytes(30_000), Some(921_600), Some(18))
        );
        assert_eq!(
            EncoderSettings::new(0, 30)
                .decide(Bps(8), Restrictions::default())
                .frame_interval_us(),
            1_000_000,
            "0 帧按 1 帧算，不除零"
        );
    }
}
