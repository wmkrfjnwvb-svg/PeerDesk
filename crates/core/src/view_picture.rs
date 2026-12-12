//! 本次观看的画质和使用模式。只有收到被控端明确公告的版本才发送 0xf2xx 请求。

use crate::policy::{ContentPolicy, Quality, UsageMode};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ViewPicture {
    pub quality: Quality,
    pub mode: UsageMode,
}

impl ViewPicture {
    #[must_use]
    pub const fn of(policy: &ContentPolicy) -> Self {
        Self {
            quality: policy.quality,
            mode: policy.mode,
        }
    }

    /// View 流每次发送一对完整选择，避免两次操作互相覆盖。
    #[must_use]
    pub const fn code(self) -> u16 {
        let quality = match self.quality {
            Quality::Auto => 0,
            Quality::Smooth => 1,
            Quality::Hd => 2,
            Quality::Ultra => 3,
            Quality::Original => 4,
        };
        let mode = match self.mode {
            UsageMode::Everyday => 0,
            UsageMode::Design => 0x10,
        };
        0xf200 | mode | quality
    }

    #[must_use]
    pub const fn from_code(code: u16) -> Option<Self> {
        let mode = match code & 0xfff0 {
            0xf200 => UsageMode::Everyday,
            0xf210 => UsageMode::Design,
            _ => return None,
        };
        let quality = match code & 0x0f {
            0 => Quality::Auto,
            1 => Quality::Smooth,
            2 => Quality::Hd,
            3 => Quality::Ultra,
            4 => Quality::Original,
            _ => return None,
        };
        Some(Self { quality, mode })
    }

    /// 被控端明确选择了较低档时，控制端不能要求更大的预算或更长的大帧时限。
    #[must_use]
    pub fn allows(self, quality: Quality) -> bool {
        self.quality == Quality::Auto
            || quality == Quality::Auto
            || ContentPolicy::OFFICE.with_quality(quality).max_bps
                <= ContentPolicy::OFFICE.with_quality(self.quality).max_bps
    }

    /// 总是从本机原始快照派生，调回自动时不保留下调后的预算。
    #[must_use]
    pub fn apply(self, host: ContentPolicy) -> ContentPolicy {
        let mut policy = host;
        if Self::of(&host).allows(self.quality) {
            policy = host.with_quality(self.quality);
        }
        if self.mode == UsageMode::Design {
            policy = policy.with_mode(UsageMode::Design);
        }
        policy
    }
}

/// 在编码任务边界交给编码线程的参数，硬件和软件共用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderLimits {
    pub fps: u32,
    pub max_bps: u64,
    pub big_frame_us: u64,
    pub manual: bool,
    /// 30 fps 也可以是日常档，不能据此猜测编码搜索策略。
    pub mode: UsageMode,
}

impl EncoderLimits {
    #[must_use]
    pub fn new(policy: &ContentPolicy, fps: u32, max_bps: u64) -> Self {
        Self {
            fps: policy.sending_fps(fps),
            max_bps: policy.limit_bps(max_bps),
            big_frame_us: policy.big_frame_us,
            manual: policy.quality != Quality::Auto,
            mode: policy.mode,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_codes_reject_unknown_modes_or_qualities() {
        for (index, quality) in [
            Quality::Auto,
            Quality::Smooth,
            Quality::Hd,
            Quality::Ultra,
            Quality::Original,
        ]
        .into_iter()
        .enumerate()
        {
            for mode in [UsageMode::Everyday, UsageMode::Design] {
                let choice = ViewPicture { quality, mode };
                let code = 0xf200
                    + u16::try_from(index).unwrap()
                    + if mode == UsageMode::Design { 16 } else { 0 };
                assert_eq!(choice.code(), code);
                assert_eq!(ViewPicture::from_code(code), Some(choice));
            }
        }
        for code in [0xf105, 0xf205, 0xf215, 0xf220, 0xffff, 0] {
            assert!(ViewPicture::from_code(code).is_none());
        }
    }

    #[test]
    fn viewer_picture_can_only_tighten_host_policy() {
        let base = ContentPolicy::FIXED_TARGET
            .with_quality(Quality::Hd)
            .with_mode(UsageMode::Design);
        let ask = |quality| {
            ViewPicture {
                quality,
                mode: UsageMode::Everyday,
            }
            .apply(base)
        };
        for quality in [
            Quality::Auto,
            Quality::Hd,
            Quality::Ultra,
            Quality::Original,
        ] {
            assert_eq!(ask(quality), base);
        }
        let lower = ask(Quality::Smooth);
        assert_eq!(lower.mode, UsageMode::Design);
        assert_eq!(
            EncoderLimits::new(&lower, 60, base.max_bps).mode,
            UsageMode::Design
        );
        assert_eq!(lower.max_bps, 4_000_000);
        assert_eq!(lower.big_frame_us, 50_000);
        assert_eq!(lower.fps_steps, base.fps_steps);
        let design = ViewPicture {
            quality: Quality::Original,
            mode: UsageMode::Design,
        }
        .apply(ContentPolicy::OFFICE);
        assert_eq!(design.quality, Quality::Original);
        assert_eq!(design.sending_fps(144), 30);
        assert_eq!(
            ViewPicture::default().apply(ContentPolicy::OFFICE),
            ContentPolicy::OFFICE
        );
    }
}
