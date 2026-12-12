//! 桌面被控端本地偏好。会话开始时取快照，不通过远程协议修改。
use super::i18n::Strings;
use peerdesk_core::policy::{Quality, UsageMode};
use std::path::Path;

const FILE: &str = "host-picture.txt";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct HostPicture {
    pub quality: Quality,
    pub mode: UsageMode,
}

impl HostPicture {
    pub const QUALITIES: [(Quality, &'static str); 5] = [
        (Quality::Auto, "auto"),
        (Quality::Smooth, "smooth"),
        (Quality::Hd, "hd"),
        (Quality::Ultra, "ultra"),
        (Quality::Original, "original"),
    ];

    pub fn label(quality: Quality, s: &Strings) -> &'static str {
        match quality {
            Quality::Auto => s.quality_auto,
            Quality::Smooth => s.quality_smooth,
            Quality::Hd => s.quality_hd,
            Quality::Ultra => s.quality_ultra,
            Quality::Original => s.quality_original,
        }
    }

    pub const MODES: [(UsageMode, &'static str); 2] = [
        (UsageMode::Everyday, "everyday"),
        (UsageMode::Design, "design"),
    ];

    pub fn mode_label(mode: UsageMode, s: &Strings) -> &'static str {
        match mode {
            UsageMode::Everyday => s.mode_everyday,
            UsageMode::Design => s.mode_design,
        }
    }

    pub fn load(dir: &Path) -> Self {
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap_or_default();
        Self::parse(&text).unwrap_or_default()
    }

    fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split_whitespace();
        let q = fields.next()?;
        let (quality, _) = Self::QUALITIES.into_iter().find(|(_, id)| *id == q)?;
        let mode = match fields.next() {
            None => UsageMode::Everyday,
            Some(m) => Self::MODES.into_iter().find(|(_, id)| *id == m)?.0,
        };
        fields.next().is_none().then_some(Self { quality, mode })
    }

    pub fn save(self, dir: &Path) -> std::io::Result<()> {
        let (_, code) = Self::QUALITIES
            .into_iter()
            .find(|(q, _)| *q == self.quality)
            .ok_or_else(|| std::io::Error::other("无效画质"))?;
        let (_, mode) = Self::MODES
            .into_iter()
            .find(|(m, _)| *m == self.mode)
            .ok_or_else(|| std::io::Error::other("无效模式"))?;
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(FILE), format!("{code} {mode}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};

    #[test]
    fn local_quality_round_trips_and_rejects_unknown_values() -> std::io::Result<()> {
        let dir = std::env::temp_dir().join(format!("peerdesk-picture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(HostPicture::load(&dir), HostPicture::default());
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(FILE), "hd")?;
        assert_eq!(
            HostPicture::load(&dir),
            HostPicture {
                quality: Quality::Hd,
                mode: UsageMode::Everyday
            }
        );
        for (quality, _) in HostPicture::QUALITIES {
            for mode in [UsageMode::Everyday, UsageMode::Design] {
                let chosen = HostPicture { quality, mode };
                assert_ne!(
                    HostPicture::mode_label(mode, &ZH),
                    HostPicture::mode_label(mode, &EN)
                );
                chosen.save(&dir)?;
                assert_eq!(HostPicture::load(&dir), chosen);
                assert_ne!(
                    HostPicture::label(quality, &ZH),
                    HostPicture::label(quality, &EN)
                );
            }
        }
        assert!(HostPicture::default().save(&dir.join(FILE)).is_err());
        for invalid in ["force-bps", "hd invalid", "hd design extra"] {
            std::fs::write(dir.join(FILE), invalid)?;
            assert_eq!(HostPicture::load(&dir), HostPicture::default());
        }
        std::fs::remove_dir_all(dir)
    }
}
