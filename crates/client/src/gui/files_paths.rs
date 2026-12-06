//! 文件管理记住的路径：本机一个，对方按设备（会话标题，里面是设备码）各一个，存在数据目录里。
//!
//! 文件每行一条，字段用制表符隔开：`L<TAB>路径`（本机）、`R<TAB>设备<TAB>路径`（对方）。
//! 读不了、写不了、行不认识都当没有：记路径只是方便，不能因此打不开文件管理。

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use peerdesk_core::browse::{Place, DESKTOP_LABEL};

/// 文件名。
pub const FILE: &str = "files-paths.txt";

/// 记住的路径。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilePaths {
    local: String,
    remote: BTreeMap<String, String>,
}

/// 路径能存进一行文本里吗（空的、带换行的不记）。
fn storable(path: &str) -> bool {
    !path.is_empty() && !path.contains(['\n', '\r'])
}

fn path_of(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

impl FilePaths {
    /// 读取数据目录里记的路径；文件不存在或读不了时为空。
    #[must_use]
    pub fn load(dir: &Path) -> Self {
        Self::parse(&std::fs::read_to_string(path_of(dir)).unwrap_or_default())
    }

    /// 解析文件内容（不认识的行跳过）。
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut out = Self::default();
        for line in text.lines() {
            if let Some(path) = line.strip_prefix("L\t") {
                if !path.is_empty() {
                    path.clone_into(&mut out.local);
                }
            } else if let Some((device, path)) =
                line.strip_prefix("R\t").and_then(|r| r.split_once('\t'))
            {
                if !device.is_empty() && !path.is_empty() {
                    out.remote.insert(device.to_owned(), path.to_owned());
                }
            }
        }
        out
    }

    /// 文件内容。
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        if !self.local.is_empty() {
            let _ = writeln!(out, "L\t{}", self.local);
        }
        for (device, path) in &self.remote {
            let _ = writeln!(out, "R\t{device}\t{path}");
        }
        out
    }

    /// 保存到数据目录。
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(path_of(dir), self.text())
    }

    /// 上次本机栏的路径。
    #[must_use]
    pub fn local(&self) -> Option<&str> {
        Some(self.local.as_str()).filter(|p| !p.is_empty())
    }

    /// 上次这台设备对方栏的路径。
    #[must_use]
    pub fn remote(&self, device: &str) -> Option<&str> {
        self.remote.get(device).map(String::as_str)
    }

    /// 记下本机栏的路径。有变化返回真（要保存）。
    pub fn set_local(&mut self, path: &str) -> bool {
        if !storable(path) || self.local == path {
            return false;
        }
        path.clone_into(&mut self.local);
        true
    }

    /// 记下这台设备对方栏的路径。有变化返回真（要保存）。
    pub fn set_remote(&mut self, device: &str, path: &str) -> bool {
        if device.is_empty()
            || device.contains(['\t', '\n', '\r'])
            || !storable(path)
            || self.remote.get(device).map(String::as_str) == Some(path)
        {
            return false;
        }
        self.remote.insert(device.to_owned(), path.to_owned());
        true
    }
}

/// 桌面：预置位置里对方（或本机）自己说是“桌面”的那个。控制端不自己拼路径：
/// 桌面可能被重定向（Windows 的 OneDrive），只有那台电脑自己知道。
#[must_use]
pub fn desktop(places: &[Place]) -> Option<&Place> {
    places.iter().find(|p| p.label == DESKTOP_LABEL)
}

/// 第一次打开（或记的路径没了）进哪里：桌面；对方没有桌面（服务器、没有图形界面）就用它的第一个位置（主目录）。
#[must_use]
pub fn default_start(places: &[Place]) -> Option<&Place> {
    desktop(places).or_else(|| places.first())
}

/// 记的路径打不开时退回哪里（对方栏：记的路径可能已经被删了、改名了）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fallback {
    /// 正在试的（记的）路径。
    pub tried: String,
    /// 试不开就去这里。
    pub then: String,
}

impl Fallback {
    /// 去 `path` 的结果出来了。这正是在试的那个路径：不管成败，这个退路只用这一次；失败时交出退路。
    /// 别的路径的结果（用户已经自己去了别处）不动它。
    pub fn settle(slot: &mut Option<Self>, path: &str, failed: bool) -> Option<String> {
        if slot.as_ref().is_some_and(|f| f.tried == path) {
            let f = slot.take()?;
            return failed.then_some(f.then);
        }
        None
    }
}

/// 对方栏从哪里开始：记的路径（有就用，打不开退回默认），没有就是默认（桌面）。
/// 返回要去的路径，和记的路径打不开时的退路（记的就是默认时没有退路）。
#[must_use]
pub fn remote_start(saved: Option<&str>, places: &[Place]) -> Option<(String, Option<Fallback>)> {
    let default = default_start(places)?.path.clone();
    match saved {
        Some(saved) if saved != default => Some((
            saved.to_owned(),
            Some(Fallback {
                tried: saved.to_owned(),
                then: default,
            }),
        )),
        Some(_) | None => Some((default, None)),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn place(label: &str, path: &str) -> Place {
        Place {
            label: label.into(),
            path: path.into(),
        }
    }

    #[test]
    fn remembers_local_and_each_device() {
        let mut p = FilePaths::default();
        assert_eq!(p.local(), None);
        assert!(p.set_local("/home/u/文档"));
        assert!(!p.set_local("/home/u/文档"), "没变不用保存");
        assert!(!p.set_local(""), "空路径不记");
        assert!(p.set_remote("123 456 789", "C:\\Users\\a\\Desktop"));
        assert!(p.set_remote("987 654 321", "/Users/b"));
        assert!(!p.set_remote("987 654 321", "/Users/b"));
        assert!(!p.set_remote("", "/x") && !p.set_remote("d", ""));
        assert_eq!(p.remote("123 456 789"), Some("C:\\Users\\a\\Desktop"));
        assert_eq!(p.remote("987 654 321"), Some("/Users/b"));
        assert_eq!(p.remote("没有"), None);
    }

    #[test]
    fn file_round_trip_and_junk_lines() {
        let mut p = FilePaths::default();
        p.set_local("/a b/中文");
        p.set_remote("1 2 3", "/r");
        let again = FilePaths::parse(&p.text());
        assert_eq!(again, p);
        let junk = FilePaths::parse("乱七八糟\nL\t/x\nL\t\nR\t\t/y\nR\td\nX\t1\n");
        assert_eq!(junk.local(), Some("/x"));
        assert_eq!(junk.remote("d"), None);
        assert_eq!(junk.remote(""), None);
        // 路径里有制表符照样存得回来；带换行的不记（会弄坏文件）
        let mut odd = FilePaths::default();
        assert!(odd.set_local("/a\tb") && odd.set_remote("d", "/c\td"));
        assert!(
            !odd.set_local("/a\nb")
                && !odd.set_remote("d", "/c\r")
                && !odd.set_remote("d\te", "/f")
        );
        assert_eq!(FilePaths::parse(&odd.text()), odd);
        assert_eq!(FilePaths::parse(""), FilePaths::default());
        assert_eq!(FilePaths::default().text(), "");
    }

    #[test]
    fn saves_to_the_data_dir_and_missing_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("peerdesk-fp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(FilePaths::load(&dir), FilePaths::default());
        let mut p = FilePaths::default();
        p.set_local("/L");
        p.set_remote("d", "/R");
        p.save(&dir).unwrap();
        assert_eq!(FilePaths::load(&dir), p);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_start_uses_the_saved_path_and_falls_back_to_the_desktop() {
        let places = vec![place("主目录", "/h"), place("桌面", "/h/Desktop")];
        // 第一次：桌面，没有退路
        assert_eq!(
            remote_start(None, &places),
            Some(("/h/Desktop".into(), None))
        );
        // 记了路径：先去那里，不行退回桌面
        let (go, fb) = remote_start(Some("/h/proj"), &places).unwrap();
        assert_eq!(go, "/h/proj");
        let mut slot = fb;
        assert_eq!(
            Fallback::settle(&mut slot, "/h/other", true),
            None,
            "别的路径的结果不算"
        );
        assert!(slot.is_some());
        assert_eq!(
            Fallback::settle(&mut slot, "/h/proj", true),
            Some("/h/Desktop".into())
        );
        assert!(slot.is_none(), "只用一次");
        // 打开了：退路作废
        let (_, mut slot) = remote_start(Some("/h/proj"), &places).unwrap();
        assert_eq!(Fallback::settle(&mut slot, "/h/proj", false), None);
        assert!(slot.is_none());
        // 记的就是桌面：不用退路
        assert_eq!(
            remote_start(Some("/h/Desktop"), &places),
            Some(("/h/Desktop".into(), None))
        );
        assert_eq!(remote_start(Some("/x"), &[]), None);
    }

    #[test]
    fn start_is_the_desktop_the_machine_reports() {
        let places = vec![
            place("主目录", "/home/u"),
            place("桌面", "/home/u/OneDrive/Desktop"),
            place("下载", "/home/u/Downloads"),
        ];
        assert_eq!(desktop(&places).unwrap().path, "/home/u/OneDrive/Desktop");
        assert_eq!(
            default_start(&places).unwrap().path,
            "/home/u/OneDrive/Desktop"
        );
        // 没有桌面：主目录
        let headless = vec![place("主目录", "/root"), place("根目录 /", "/")];
        assert_eq!(desktop(&headless), None);
        assert_eq!(default_start(&headless).unwrap().path, "/root");
        assert_eq!(default_start(&[]), None);
    }
}
