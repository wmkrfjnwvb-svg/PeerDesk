//! 桌面发送档位。源帧率独立控制场景时钟。旧世界沿用源帧率作为发送目标。
use peerdesk_core::kv::{Kv, KvError};
use peerdesk_core::policy::{ContentPolicy, Quality, UsageMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameTarget {
    Source,
    Auto,
    Fixed(u32),
}

const TARGETS: [(&str, FrameTarget); 6] = [
    ("auto", FrameTarget::Auto),
    ("30", FrameTarget::Fixed(30)),
    ("60", FrameTarget::Fixed(60)),
    ("144", FrameTarget::Fixed(144)),
    ("240", FrameTarget::Fixed(240)),
    ("360", FrameTarget::Fixed(360)),
];
const QUALITIES: [(&str, Quality); 5] = [
    ("auto", Quality::Auto),
    ("smooth", Quality::Smooth),
    ("hd", Quality::Hd),
    ("ultra", Quality::Ultra),
    ("original", Quality::Original),
];
const MODES: [(&str, UsageMode); 2] = [
    ("everyday", UsageMode::Everyday),
    ("design", UsageMode::Design),
];

fn code<T: PartialEq>(choices: &[(&'static str, T)], value: T) -> Result<&'static str, KvError> {
    choices
        .iter()
        .find(|(_, v)| *v == value)
        .map(|(id, _)| *id)
        .ok_or_else(|| KvError("未支持的桌面档位".into()))
}

impl FrameTarget {
    fn base(self) -> ContentPolicy {
        match self {
            Self::Source | Self::Auto => ContentPolicy::OFFICE,
            Self::Fixed(_) => ContentPolicy::FIXED_TARGET,
        }
    }

    pub(crate) fn read(kv: &mut Kv) -> Result<(Self, ContentPolicy), KvError> {
        if !kv.take_choice("policy", &[("office", false), ("desktop", true)])? {
            return Ok((Self::Source, ContentPolicy::OFFICE));
        }
        let target = kv.take_choice("target_fps", &TARGETS)?;
        let quality = kv.take_choice("quality", &QUALITIES)?;
        let mode = kv.take_choice("usage_mode", &MODES)?;
        Ok((target, target.base().with_quality(quality).with_mode(mode)))
    }

    /// 和本机 HostFrameRate::resolve(60) 一样，自动和手选 60 用不同的帧率档位。
    #[must_use]
    pub fn fps(self, source: u32, policy: ContentPolicy) -> u32 {
        match self {
            Self::Source => source,
            Self::Auto => policy.sending_fps(60),
            Self::Fixed(fps) => policy.sending_fps(fps),
        }
    }

    /// 世界和统计表共用一套名称。拒绝写出不能还原的自定义策略。
    pub fn settings(self, policy: ContentPolicy) -> Result<Option<[&'static str; 3]>, KvError> {
        let expected = match self {
            Self::Source => ContentPolicy::OFFICE,
            Self::Auto | Self::Fixed(_) => self
                .base()
                .with_quality(policy.quality)
                .with_mode(policy.mode),
        };
        if policy != expected {
            return Err(KvError("内容策略不是命名的那几套，世界文件写不出来".into()));
        }
        if self == Self::Source {
            return Ok(None);
        }
        Ok(Some([
            code(&TARGETS, self)?,
            code(&QUALITIES, policy.quality)?,
            code(&MODES, policy.mode)?,
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_source_exercises_distinct_sender_policies() -> Result<(), KvError> {
        let mut legacy = Kv::parse_text("policy office")?;
        let (old, office) = FrameTarget::read(&mut legacy)?;
        assert_eq!(old.fps(360, office), 360);
        assert_eq!(old.settings(office)?, None);
        legacy.finish()?;
        for (target, fps) in [
            ("auto", 60),
            ("30", 30),
            ("60", 60),
            ("144", 144),
            ("240", 240),
            ("360", 360),
        ] {
            for mode in ["everyday", "design"] {
                let mut kv = Kv::parse_text(&format!(
                    "policy desktop\ntarget_fps {target}\nquality smooth\nusage_mode {mode}"
                ))?;
                let (rate, policy) = FrameTarget::read(&mut kv)?;
                kv.finish()?;
                let base = if target == "auto" {
                    ContentPolicy::OFFICE
                } else {
                    ContentPolicy::FIXED_TARGET
                };
                assert_eq!(policy.fps_steps, base.fps_steps);
                assert_eq!(policy.max_bps, 4_000_000);
                assert_eq!(
                    rate.fps(360, policy),
                    if mode == "design" { 30 } else { fps }
                );
                assert_eq!(rate.settings(policy)?, Some([target, "smooth", mode]));
            }
        }
        Ok(())
    }

    #[test]
    fn missing_or_unknown_settings_do_not_fall_back_to_office() -> Result<(), KvError> {
        for text in [
            "policy desktop",
            "policy desktop\ntarget_fps 120\nquality auto\nusage_mode everyday",
        ] {
            assert!(FrameTarget::read(&mut Kv::parse_text(text)?).is_err());
        }
        Ok(())
    }
}
