//! 可选的控制端输入。编码器与发送端的最终上限始终由产品代码求出。
use super::{name_of, Kv, KvWriter, WorldError, POLICIES};
use crate::picture::PictureRequest;
use peerdesk_core::policy::presentation::{Presentation, Resolution};
use std::num::NonZeroU16;

fn positive(kv: &mut Kv, key: &str) -> Result<Option<NonZeroU16>, WorldError> {
    if !kv.has(key) {
        return Ok(None);
    }
    NonZeroU16::new(kv.take_u16(key)?)
        .map(Some)
        .ok_or_else(|| WorldError::Format(format!("{key} 必须大于零")))
}

fn size(text: &str) -> Result<(NonZeroU16, NonZeroU16), WorldError> {
    text.split_once('x')
        .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
        .ok_or_else(|| WorldError::Format(format!("画面尺寸无效 {text}，需要正整数宽x高")))
}

fn resolution(text: &str) -> Result<Resolution, WorldError> {
    match text {
        "native" => Ok(Resolution::Native),
        "fit_view" => Ok(Resolution::FitView),
        "adaptive" => Ok(Resolution::Adaptive),
        bounds => size(bounds).map(|(w, h)| Resolution::Bounds(w, h)),
    }
}

fn presentation(kv: &mut Kv) -> Result<Presentation, WorldError> {
    let quality = kv
        .has("quality_policy")
        .then(|| kv.take_choice("quality_policy", &POLICIES))
        .transpose()?;
    let resolution = if kv.has("resolution") {
        resolution(&kv.take("resolution")?)?
    } else {
        Resolution::Adaptive
    };
    Ok(Presentation {
        target_fps: positive(kv, "target_fps")?,
        quality,
        resolution,
    })
}

pub(super) fn read(kv: &mut Kv) -> Result<PictureRequest, WorldError> {
    let view = kv
        .has("view")
        .then(|| size(&kv.take("view")?))
        .transpose()?;
    Ok(PictureRequest {
        presentation: presentation(kv)?,
        decode_fps: positive(kv, "decode_fps")?,
        display_hz: positive(kv, "display_hz")?,
        view,
    })
}

pub(super) fn write(w: &mut KvWriter, input: PictureRequest) -> Result<(), WorldError> {
    let request = input.presentation;
    for (key, value) in [
        ("target_fps", request.target_fps),
        ("decode_fps", input.decode_fps),
        ("display_hz", input.display_hz),
    ] {
        if let Some(rate) = value {
            w.put_display(key, rate)?;
        }
    }
    write_quality(w, request)?;
    write_resolution(w, request.resolution)?;
    if let Some((x, y)) = input.view {
        w.put("view", &format!("{x}x{y}"))?;
    }
    Ok(())
}

fn write_quality(w: &mut KvWriter, request: Presentation) -> Result<(), WorldError> {
    if let Some(q) = request.quality {
        let name = name_of(&POLICIES, q)
            .ok_or_else(|| WorldError::Format("需要已命名的画质策略".into()))?;
        w.put("quality_policy", name)?;
    }
    Ok(())
}

fn write_resolution(w: &mut KvWriter, resolution: Resolution) -> Result<(), super::KvError> {
    match resolution {
        Resolution::Adaptive => Ok(()),
        Resolution::Native => w.put("resolution", "native"),
        Resolution::FitView => w.put("resolution", "fit_view"),
        Resolution::Bounds(x, y) => w.put("resolution", &format!("{x}x{y}")),
    }
}
