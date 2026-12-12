//! 内容策略：帧率档位、画质偏好和传输预算。
//! 发送端、帧率调节、编码器都从这里读参数，不各自写死常量；框架不变，加一个模式就是加一张表
//! （`docs/research/L-framework.md` 4.5 节；对应 WebRTC 的 `DegradationPreference` 和 W3C `contentHint`）。
//!
//! 只收现在真正用到的参数。游戏模式要的“保帧率”降级顺序、帧内刷新代替关键帧、电影模式的缓冲，
//! 做的时候再加字段，并在 e2e 里加对应的场景（例如 4K144、100 Mbps）守住。

/// 发送画质。自动保持原来的办公策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Quality {
    #[default]
    Auto,
    Smooth,
    Hd,
    Ultra,
    Original,
}

/// 日常按既有帧率发送。设计优先给单帧分配更多预算。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UsageMode {
    #[default]
    Everyday,
    Design,
}

impl UsageMode {
    #[must_use]
    pub fn sending_fps(self, target: u32) -> u32 {
        match self {
            Self::Everyday => target,
            Self::Design => target.min(30),
        }
    }
}

/// 一个模式的参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentPolicy {
    /// 名字（日志、详情面板用）。
    pub name: &'static str,
    /// 手动档只收紧带宽和大帧时限。自动保留调用方原先的策略。
    pub quality: Quality,
    pub mode: UsageMode,
    /// 帧率档位，从高到低：帧率调节只在这些档位里升降，最后一档是下限。
    pub fps_steps: &'static [u32],
    /// 起步码率（bps）：连接时还不知道链路多快，第一个关键帧按它编；之后按第一个关键帧的包串测得的
    /// 容量很快升上去（快链路上几百毫秒内）。
    pub start_bps: u64,
    /// 码率上限（bps）。
    pub max_bps: u64,
    /// 编码器的 QP 上限：大帧最多粗到哪（之后补清晰）。H.264 最大 51。
    pub max_qp: u8,
    /// 大帧规则的时限（微秒）：关键帧、整屏变化要在这么久里按码率发得完（照 Chromium 远程桌面
    /// `ShouldDropQualityForLargeFrame`，发不完就粗编、之后补清晰）。0 表示不限。
    pub big_frame_us: u64,
    /// 码率估计多久没被测量证实就算过期（微秒）；过期时大帧不按时限放宽（见
    /// [`crate::media::MediaSender`]）。
    pub rate_stale_after_us: u64,
}

impl ContentPolicy {
    /// 办公：看的是文字，清晰度最后让步（画质 → 帧率 → 分辨率），帧率 5–60。
    pub const OFFICE: Self = Self {
        name: "办公",
        quality: Quality::Auto,
        mode: UsageMode::Everyday,
        fps_steps: &[60, 30, 20, 15, 10, 8, 5],
        // 1 Mbps（原来 4 Mbps）：窄带上按 4 Mbps 编第一个关键帧，微软 8 条真实轨迹首帧平均 935 ms、最慢 2.2 秒；
        // 1 Mbps 时平均 295 ms，卡顿也最少（500 kbps 首帧 74 ms 但卡顿多，2 Mbps 556 ms）；快链路上没有代价
        // （第一个关键帧的包串测出容量，很快升上去；e2e 局域网第一秒 PSNR 43.1 → 45.4 dB）。
        // 先探测再编第一帧、或者和第一帧并行探测，实测都不如它（docs/research/L-framework.md T7）。
        start_bps: 1_000_000,
        max_bps: 30_000_000,
        max_qp: 51,
        big_frame_us: 100_000,
        // 2 秒而不是 1 秒：操作之间停 1 秒很常见，链路 1 秒里变差的机会很小，而每次停顿后第一帧都要先粗后清；
        // 1 秒时办公负载的每次停顿都触发（微软轨迹 ms-05729 上改变了之后的丢包时序）。
        rate_stale_after_us: 2_000_000,
    };

    /// 手动指定目标：保持办公的码率、画质和降档条件。高刷逐级回退，
    /// 60、30 帧也有相邻的保护档；恢复时调节器仍以用户指定的目标为上限。
    pub const FIXED_TARGET: Self = Self {
        fps_steps: &[360, 240, 144, 120, 90, 60, 48, 30, 24, 20, 15, 10, 8, 5],
        ..Self::OFFICE
    };

    /// 本机选择了固定发送目标。切换画质与模式仍沿用相同的降帧档位。
    #[must_use]
    pub fn has_fixed_target(&self) -> bool {
        self.fps_steps == Self::FIXED_TARGET.fps_steps
    }

    /// 从原有策略派生一次。选择画质不改变帧率档位，也不强制起步码率或编码 QP。
    #[must_use]
    pub fn with_quality(self, quality: Quality) -> Self {
        let (name, ceiling, deadline) = match quality {
            Quality::Auto => return self,
            Quality::Smooth => ("流畅", 4_000_000, 50_000),
            Quality::Hd => ("高清", 10_000_000, 75_000),
            Quality::Ultra => ("超清", 18_000_000, 90_000),
            Quality::Original => ("原画", 30_000_000, 100_000),
        };
        let max_bps = self.max_bps.min(ceiling);
        Self {
            name,
            quality,
            max_bps,
            start_bps: self.start_bps.min(max_bps),
            big_frame_us: if self.big_frame_us == 0 {
                deadline
            } else {
                self.big_frame_us.min(deadline)
            },
            ..self
        }
    }

    /// 自动档不覆盖实验世界或已有调用方的显式上限。
    #[must_use]
    pub fn limit_bps(&self, existing: u64) -> u64 {
        if self.quality == Quality::Auto {
            existing
        } else {
            existing.min(self.max_bps)
        }
    }

    #[must_use]
    pub fn with_mode(self, mode: UsageMode) -> Self {
        Self { mode, ..self }
    }

    #[must_use]
    pub fn sending_fps(&self, target: u32) -> u32 {
        self.mode.sending_fps(target)
    }

    /// 日志和录制元数据同时区分画质与模式。
    #[must_use]
    pub fn display_name(&self) -> &'static str {
        if self.mode == UsageMode::Everyday {
            return self.name;
        }
        match self.quality {
            Quality::Auto => "设计·自动",
            Quality::Smooth => "设计·流畅",
            Quality::Hd => "设计·高清",
            Quality::Ultra => "设计·超清",
            Quality::Original => "设计·原画",
        }
    }

    /// 帧率下限（档位的最后一档）。
    #[must_use]
    pub fn min_fps(&self) -> u32 {
        self.fps_steps.iter().copied().min().unwrap_or(1)
    }
}

impl Default for ContentPolicy {
    fn default() -> Self {
        Self::OFFICE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_is_the_default_and_keeps_text_readable() {
        let p = ContentPolicy::default();
        assert_eq!(p, ContentPolicy::OFFICE);
        assert_eq!(p.min_fps(), 5);
        assert!(
            p.fps_steps.windows(2).all(|w| matches!(w, [a, b] if a > b)),
            "档位从高到低"
        );
        assert!(p.max_qp <= 51);
        let empty = ContentPolicy {
            fps_steps: &[],
            ..ContentPolicy::OFFICE
        };
        assert_eq!(empty.min_fps(), 1);
    }

    #[test]
    fn quality_never_relaxes_the_link_or_keyframe_budget() {
        for base in [ContentPolicy::OFFICE, ContentPolicy::FIXED_TARGET] {
            assert_eq!(base.with_quality(Quality::Auto), base);
            for (q, ceiling, deadline) in [
                (Quality::Smooth, 4_000_000, 50_000),
                (Quality::Hd, 10_000_000, 75_000),
                (Quality::Ultra, 18_000_000, 90_000),
                (Quality::Original, 30_000_000, 100_000),
            ] {
                let p = base.with_quality(q);
                assert_eq!((p.max_bps, p.big_frame_us), (ceiling, deadline));
                assert_eq!(p.fps_steps, base.fps_steps);
                assert_eq!((p.start_bps, p.max_qp), (base.start_bps, base.max_qp));
                let limited = ContentPolicy {
                    max_bps: 700_000,
                    big_frame_us: 30_000,
                    ..base
                }
                .with_quality(q);
                assert_eq!(
                    (limited.start_bps, limited.max_bps, limited.big_frame_us),
                    (700_000, 700_000, 30_000)
                );
            }
        }
    }

    #[test]
    fn design_caps_cadence_without_raising_any_budget() {
        for quality in [
            Quality::Auto,
            Quality::Smooth,
            Quality::Hd,
            Quality::Ultra,
            Quality::Original,
        ] {
            let base = ContentPolicy::FIXED_TARGET.with_quality(quality);
            assert_eq!(base.with_mode(UsageMode::Everyday), base);
            let design = base.with_mode(UsageMode::Design);
            assert_ne!(design.display_name(), base.display_name());
            assert_eq!(design.max_bps, base.max_bps);
            assert_eq!(design.big_frame_us, base.big_frame_us);
            for fps in [15, 30, 60, 360] {
                assert_eq!(base.sending_fps(fps), fps);
                assert_eq!(design.sending_fps(fps), fps.min(30));
            }
        }
    }
}
