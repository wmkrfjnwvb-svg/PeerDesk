//! 会话请求在创建发送端之前和宿主上限合并。运行中的 CPU、网络和在途限制仍由发送端裁决。
use super::ContentPolicy;
use crate::media::SenderConfig;
use crate::scale;
use std::num::NonZeroU16;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Presentation {
    /// None 沿用自适应上限。指定目标不承诺慢机器也能交付该帧率。
    pub target_fps: Option<NonZeroU16>,
    /// None 沿用宿主策略。具体档位由标定过的内容策略提供。
    pub quality: Option<ContentPolicy>,
    pub resolution: Resolution,
}

impl Presentation {
    /// 返回值同时供发送端和编码器使用。双方的码率区间没有交集时拒绝请求。
    #[must_use]
    pub fn negotiate(self, mut host: SenderConfig) -> Option<SenderConfig> {
        if let Some(fps) = self.target_fps {
            host.fps = host.fps.min(u32::from(fps.get()));
        }
        if let Some(quality) = self.quality {
            host.max_bps = host.max_bps.min(quality.max_bps);
            if host.min_bps > host.max_bps {
                return None;
            }
            host.start_bps = quality.start_bps.clamp(host.min_bps, host.max_bps);
            host.policy = quality;
        }
        Some(host)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// 保持现有行为。网络要求缩小时再检查显示窗口。
    #[default]
    Adaptive,
    Native,
    FitView,
    Bounds(NonZeroU16, NonZeroU16),
}

impl Resolution {
    #[must_use]
    pub fn bounds(w: u16, h: u16) -> Option<Self> {
        Some(Self::Bounds(NonZeroU16::new(w)?, NonZeroU16::new(h)?))
    }

    /// 不放大源画面。所有模式保留网络缩放，沿用现有等比与偶数取整规则。
    #[must_use]
    pub fn size(self, native: (u16, u16), permille: u16, view: Option<(u16, u16)>) -> (u16, u16) {
        let full = permille >= scale::FULL_PERMILLE;
        let scaled = if full {
            native
        } else {
            scale::scaled_size(native.0, native.1, permille)
        };
        let bounds = match self {
            Self::Adaptive if full => None,
            Self::Adaptive | Self::FitView => view,
            Self::Native => None,
            Self::Bounds(w, h) => Some((w.get(), h.get())),
        };
        scale::fit(scaled, bounds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_keeps_the_existing_session_and_full_size_rule() {
        let config = SenderConfig::default();
        let plan = Presentation::default();
        assert_eq!(plan.negotiate(config), Some(config));
        let size = (3840, 2160);
        let view = Some((1280, 720));
        assert_eq!(plan.resolution.size(size, 1000, view), size);
        assert_eq!(plan.resolution.size(size, 500, view), (1280, 720));
    }

    #[test]
    fn target_is_a_request_and_quality_cannot_raise_the_negotiated_ceiling() {
        let config = SenderConfig {
            fps: 240,
            max_bps: 10_000_000,
            ..SenderConfig::default()
        };
        let chosen = ContentPolicy {
            max_qp: 30,
            start_bps: 11_000_000,
            ..ContentPolicy::OFFICE
        };
        for requested in [30, 60, 144, 240, 360] {
            let intent = Presentation {
                target_fps: NonZeroU16::new(requested),
                quality: Some(chosen),
                ..Presentation::default()
            };
            let sender = intent.negotiate(config).unwrap();
            assert_eq!(sender.fps, u32::from(requested).min(240));
            assert_eq!(sender.policy.max_qp, 30);
            assert_eq!(sender.start_bps, 10_000_000);
            assert_eq!(sender.max_bps, 10_000_000);
        }
        let impossible = ContentPolicy {
            max_bps: config.min_bps - 1,
            ..chosen
        };
        assert_eq!(
            Presentation {
                quality: Some(impossible),
                ..Presentation::default()
            }
            .negotiate(config),
            None
        );
    }

    #[test]
    fn changing_view_does_not_change_the_requested_bounds_or_upscale() {
        let native = (3840, 2160);
        let view = Some((1280, 720));
        let bound = Resolution::bounds(1920, 1080).unwrap();
        assert_eq!(Resolution::bounds(0, 1080), None);
        assert_eq!(Resolution::bounds(1920, 0), None);
        assert_eq!(bound.size(native, 1000, view), (1920, 1080));
        assert_eq!(bound.size((640, 360), 1000, None), (640, 360));
        assert_eq!(Resolution::Native.size(native, 500, view), (1920, 1080));
        assert_eq!(Resolution::FitView.size(native, 1000, view), (1280, 720));
        assert_eq!(Resolution::FitView.size(native, 1000, None), native);
    }
}
