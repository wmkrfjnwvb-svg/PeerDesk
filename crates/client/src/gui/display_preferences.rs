//! 浮动助手的本机偏好。设备身份只用于选记录，能力和实际回报不写进偏好。
//! 屏幕序号、窗口缩放和控制权限不随显示设置恢复。
use super::viewsize::Resolution;
use peerdesk_core::{scale::ViewLimit, view_fps::ViewFps, view_picture::ViewPicture};
use peerdesk_net::identity::DisplayKey;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Selection {
    pub fps: ViewFps,
    pub picture: ViewPicture,
    pub resolution: Resolution,
}

impl Selection {
    fn text(self) -> String {
        let height = match self.resolution {
            Resolution::Auto => 0,
            Resolution::Native => 1,
            Resolution::Limit(limit) => limit.size().1,
        };
        format!("v1 {} {} {height}\n", self.fps.code(), self.picture.code())
    }

    fn parse(text: &str) -> Option<Self> {
        let mut fields = text.split_whitespace();
        if fields.next()? != "v1" {
            return None;
        }
        let fps = ViewFps::from_code(fields.next()?.parse().ok()?)?;
        let picture = ViewPicture::from_code(fields.next()?.parse().ok()?)?;
        let resolution = match fields.next()?.parse::<u16>().ok()? {
            0 => Resolution::Auto,
            1 => Resolution::Native,
            height => Resolution::Limit(ViewLimit::ALL.into_iter().find(|l| l.size().1 == height)?),
        };
        fields.next().is_none().then_some(Self {
            fps,
            picture,
            resolution,
        })
    }
}

fn path(dir: &Path, key: DisplayKey) -> PathBuf {
    dir.join("display").join(format!("{}.txt", key.hex()))
}

fn clear(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

pub(super) fn forget(dir: &Path, peer: &str) -> io::Result<()> {
    if let Some(key) = DisplayKey::for_peer(peer) {
        clear(&path(dir, key))?;
    }
    Ok(())
}

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub(super) enum Storage {
    #[default]
    Session,
    Device,
    Unsaved,
}

#[derive(Default)]
pub(super) struct Memory {
    dir: Option<PathBuf>,
    peer: Option<DisplayKey>,
    selection: Selection,
    pub storage: Storage,
}

impl Memory {
    pub fn local(dir: &Path) -> Self {
        Self {
            dir: Some(dir.to_owned()),
            ..Self::default()
        }
    }

    fn file(&self) -> Option<PathBuf> {
        Some(path(self.dir.as_deref()?, self.peer?))
    }

    /// 必须接到当前连接的 Peer 事件后再调用。同一窗口换路时保留未落盘的改动。
    pub fn authenticated(&mut self, peer: &str) -> Selection {
        let key = DisplayKey::for_peer(peer);
        if key.is_some() && self.peer == key {
            return self.selection;
        }
        self.peer = key;
        self.storage = Storage::Session;
        self.selection = Selection::default();
        if let Some(file) = self.file() {
            self.storage = Storage::Device;
            match fs::read_to_string(file) {
                Ok(data) => self.selection = Selection::parse(&data).unwrap_or_default(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => self.storage = Storage::Unsaved,
            }
        }
        self.selection
    }

    pub fn choose(&mut self, selection: Selection) {
        self.selection = selection;
        let Some(file) = self.file() else { return };
        self.storage = if save(&file, selection).is_ok() {
            Storage::Device
        } else {
            Storage::Unsaved
        };
    }
}

fn save(file: &Path, selection: Selection) -> io::Result<()> {
    if selection == Selection::default() {
        return clear(file);
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("tmp");
    fs::write(&tmp, selection.text())?;
    fs::rename(tmp, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(case: &str) -> PathBuf {
        std::env::temp_dir().join(format!("peerdesk-display-{case}-{}", std::process::id()))
    }

    fn high() -> Selection {
        Selection {
            fps: ViewFps::Fps144,
            picture: ViewPicture::from_code(0xf213).unwrap(),
            resolution: Resolution::Limit(ViewLimit::ALL[1]),
        }
    }

    #[test]
    fn known_values_round_trip_and_invalid_files_cannot_partially_apply() {
        for fps in ViewFps::ALL {
            for resolution in [Resolution::Auto, Resolution::Native]
                .into_iter()
                .chain(ViewLimit::ALL.map(Resolution::Limit))
            {
                let choice = Selection {
                    fps,
                    resolution,
                    ..high()
                };
                assert_eq!(Selection::parse(&choice.text()), Some(choice));
            }
        }
        for data in [
            "",
            "v2",
            "v1 61696",
            "v1 0 61952 1",
            "v1 61696 0 1",
            "v1 61696 61952 800",
            "v1 61696 61952 1 extra",
        ] {
            assert_eq!(Selection::parse(data), None, "{data}");
        }
    }

    #[test]
    fn a_b_a_restore_and_reset_only_the_selected_peer() {
        let dir = dir("peers");
        let a = "ab".repeat(32);
        let b = "cd".repeat(32);
        let mut m = Memory::local(&dir);
        assert_eq!(m.authenticated(&a), Selection::default());
        m.choose(high());
        assert_eq!(m.storage, Storage::Device);
        assert_eq!(m.authenticated(&b), Selection::default());
        let other = Selection {
            resolution: Resolution::Native,
            ..Selection::default()
        };
        m.choose(other);
        assert_eq!(m.authenticated(&a), high());
        assert_eq!(Memory::local(&dir).authenticated(&a), high());
        m.choose(Selection::default());
        assert_eq!(Memory::local(&dir).authenticated(&a), Selection::default());
        assert_eq!(Memory::local(&dir).authenticated(&b), other);
        forget(&dir, &b).unwrap();
        forget(&dir, &b).unwrap();
        forget(&dir, "Office PC").unwrap();
        assert_eq!(fs::read_dir(dir.join("display")).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unnamed_and_read_only_sessions_do_not_lose_control_of_the_current_picture() {
        let dir = dir("unavailable");
        fs::write(&dir, "not a directory").unwrap();
        let mut m = Memory::local(&dir);
        assert_eq!(m.authenticated("Office PC"), Selection::default());
        m.choose(high());
        assert_eq!(m.storage, Storage::Session);
        let a = "12".repeat(32);
        assert_eq!(m.authenticated(&a), Selection::default());
        m.choose(high());
        assert_eq!(m.storage, Storage::Unsaved);
        assert_eq!(m.authenticated(&a), high());
        fs::remove_file(&dir).unwrap();
        m.choose(high());
        assert_eq!(m.storage, Storage::Device);
        assert_eq!(Memory::local(&dir).authenticated(&a), high());
        assert_eq!(m.authenticated(""), Selection::default());
        assert_eq!(m.storage, Storage::Session);
        assert!(clear(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
