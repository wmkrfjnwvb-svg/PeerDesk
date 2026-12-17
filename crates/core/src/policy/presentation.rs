//! 会话请求在创建发送端之前和宿主上限合并。运行中的 CPU、网络和在途限制仍由发送端裁决。
use super::{ContentPolicy, Scene};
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
    /// 只取码率与帧率的兼容入口。创建视频会话用 [Self::plan] 保留分辨率。
    #[must_use]
    pub fn negotiate(self, host: SenderConfig) -> Option<SenderConfig> {
        self.plan(host, None, Devices::default())
            .map(|plan| plan.config)
    }

    fn constrain(self, mut host: SenderConfig) -> Option<SenderConfig> {
        if let Some(fps) = self.target_fps {
            host.fps = host.fps.min(u32::from(fps.get()));
        }
        if let Some(quality) = self.quality {
            host.max_bps = host.max_bps.min(quality.max_bps);
            if host.min_bps > host.max_bps {
                return None;
            }
            host.start_bps = quality.start_bps.clamp(host.min_bps, host.max_bps);
            host.policy.max_qp = host.policy.max_qp.min(quality.max_qp);
            host.policy.start_bps = host.start_bps;
            host.policy.max_bps = host.max_bps;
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

/// 三个环节只接受显式的本机或对端能力。未知保持空缺。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Devices {
    pub capture: Option<NonZeroU16>,
    pub decode: Option<NonZeroU16>,
    pub display: Option<NonZeroU16>,
}

impl Devices {
    fn constrain(self, ceiling: u32) -> u32 {
        [self.capture, self.decode, self.display]
            .into_iter()
            .flatten()
            .fold(ceiling, |fps, limit| fps.min(u32::from(limit.get())))
    }
}

/// 保留原始请求和裁决结果。编码端和发送端使用同一个值创建。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionPlan {
    config: SenderConfig,
    request: Presentation,
    devices: Devices,
}

impl SessionPlan {
    /// 两个输出一起交给采集与编码，避免单独取码率配置时遗漏几何约束。
    #[must_use]
    pub const fn output(self) -> (SenderConfig, Resolution) {
        (self.config, self.request.resolution)
    }

    /// 返回协商前的原始请求与设备能力，方便解释目标为什么被限制。
    #[must_use]
    pub const fn inputs(self) -> (Presentation, Devices) {
        (self.request, self.devices)
    }
}

impl Presentation {
    #[must_use]
    pub fn plan(
        self,
        host: SenderConfig,
        scene: Option<Scene>,
        devices: Devices,
    ) -> Option<SessionPlan> {
        if host.fps == 0 || host.min_bps > host.max_bps {
            return None;
        }
        let mut config = self.constrain(host)?;
        config.fps = devices.constrain(config.fps);
        // 独立画质选择只提供质量和码率。节奏、过期和场景语义仍由会话决定。
        let policy = &mut config.policy;
        if let Some(scene) = scene.filter(|&s| s != host.policy.scene) {
            let preset = scene.preset();
            policy.scene = scene;
            policy.name = preset.name;
            policy.fps_steps = preset.fps_steps;
        }
        Some(SessionPlan {
            config,
            request: self,
            devices,
        })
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

    #[test]
    fn an_explicit_scene_survives_individual_controls_and_device_limits() {
        let host = SenderConfig {
            fps: 360,
            ..SenderConfig::default()
        };
        let intent = Presentation {
            target_fps: NonZeroU16::new(240),
            quality: Some(ContentPolicy {
                max_qp: 27,
                ..ContentPolicy::OFFICE
            }),
            resolution: Resolution::bounds(1920, 1080).unwrap(),
        };
        let plan = intent
            .plan(
                host,
                Some(Scene::Game),
                Devices {
                    capture: NonZeroU16::new(165),
                    decode: NonZeroU16::new(144),
                    display: NonZeroU16::new(240),
                },
            )
            .unwrap();
        let (sender, resolution) = plan.output();
        assert_eq!(sender.fps, 144);
        assert_eq!(sender.policy.scene, Scene::Game);
        assert_eq!(sender.policy.max_qp, 27);
        assert_eq!(resolution, intent.resolution);
        let (user, devices) = plan.inputs();
        assert_eq!(user, intent);
        assert_eq!(devices.decode, NonZeroU16::new(144));
    }

    #[test]
    fn caller_quality_preserves_custom_host_cadence_and_unconfirmed_devices() {
        let host = SenderConfig {
            fps: 144,
            policy: ContentPolicy {
                max_qp: 32,
                fps_steps: &[144, 48, 12],
                ..ContentPolicy::DESIGN
            },
            ..SenderConfig::default()
        };
        let request = Presentation {
            quality: Some(ContentPolicy::GAME),
            ..Presentation::default()
        };
        let plan = request.plan(host, None, Devices::default()).unwrap();
        let (sender, _) = plan.output();
        assert_eq!(sender.policy, host.policy);
        assert_eq!(request.negotiate(host), Some(sender));
        assert_eq!(plan.inputs(), (request, Devices::default()));
        assert_eq!(sender.fps, 144);
        for (scene, preset) in [
            (Scene::Office, ContentPolicy::OFFICE),
            (Scene::Game, ContentPolicy::GAME),
            (Scene::Video, ContentPolicy::VIDEO),
            (Scene::Design, ContentPolicy::DESIGN),
        ] {
            let plan = Presentation::default()
                .plan(SenderConfig::default(), Some(scene), Devices::default())
                .unwrap();
            let (sender, _) = plan.output();
            assert_eq!(sender.policy, preset);
        }
    }

    #[test]
    fn invalid_limits_cannot_form_a_plan() {
        let request = Presentation::default();
        let host = SenderConfig::default();
        assert!(request
            .plan(SenderConfig { fps: 0, ..host }, None, Devices::default())
            .is_none());
        assert!(request
            .plan(
                SenderConfig {
                    min_bps: host.max_bps + 1,
                    ..host
                },
                None,
                Devices::default()
            )
            .is_none());
    }
}
