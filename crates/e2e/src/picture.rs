//! 源节拍属于输入。控制端只限制输出，真实设备上限和用户目标均交给产品的 SessionPlan。
use crate::{CodecKind, Scenario, SenderConfig};
use peerdesk_core::policy::presentation::{Devices, Presentation, SessionPlan};
use std::num::NonZeroU16;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PictureRequest {
    pub presentation: Presentation,
    pub decode_fps: Option<NonZeroU16>,
    pub display_hz: Option<NonZeroU16>,
    pub view: Option<(NonZeroU16, NonZeroU16)>,
}

impl Scenario {
    pub(crate) fn sender_config(&self) -> SenderConfig {
        SenderConfig {
            fps: self.fps,
            start_bps: self.start_bps,
            max_bps: self.max_bps,
            profile: self.profile,
            estimator: self.estimator,
            policy: self.policy,
            ..SenderConfig::default()
        }
    }

    /// 老世界沿用原始配置。选择显示参数时保留完整请求，不能把目标写回源帧率。
    pub fn picture_plan(&self) -> Result<Option<SessionPlan>, &'static str> {
        if self.picture == PictureRequest::default() {
            return Ok(None);
        }
        if self.codec != CodecKind::H264 {
            return Err("画面输出对照需要 L1 H.264");
        }
        let source = u16::try_from(self.fps)
            .ok()
            .and_then(NonZeroU16::new)
            .ok_or("带画面设置的源帧率必须为 1 到 65535")?;
        let devices = Devices {
            capture: Some(source),
            decode: self.picture.decode_fps,
            display: self.picture.display_hz,
        };
        self.picture
            .presentation
            .plan(self.sender_config(), None, devices)
            .map(Some)
            .ok_or("画面输出设置与宿主能力不兼容")
    }
}

/// 归档会话上限。full_width 和 full_height 使用满档，实际编码尺寸记录在 frames.csv。
pub fn write_plan(
    mut out: impl std::io::Write,
    s: &Scenario,
    plan: SessionPlan,
) -> std::io::Result<()> {
    let (request, devices) = plan.inputs();
    let (cfg, resolution) = plan.output();
    let view = s.picture.view.map(|(w, h)| (w.get(), h.get()));
    let (w, h) = resolution.size(
        (s.width, s.height),
        peerdesk_core::scale::FULL_PERMILLE,
        view,
    );
    let rate = |value: Option<NonZeroU16>| value.map_or_else(|| "NA".to_owned(), |n| n.to_string());
    writeln!(out,"width,height,capture_fps,target_fps,decode_fps,display_hz,max_fps,full_width,full_height,start_bps,max_bps,max_qp")?;
    writeln!(
        out,
        "{},{},{},{},{},{},{},{w},{h},{},{},{}",
        s.width,
        s.height,
        rate(devices.capture),
        rate(request.target_fps),
        rate(devices.decode),
        rate(devices.display),
        cfg.fps,
        cfg.start_bps,
        cfg.max_bps,
        cfg.policy.max_qp
    )
}
