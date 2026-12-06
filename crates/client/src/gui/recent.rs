//! 最近连接过的被控端，存在数据目录里。不存密码。
//!
//! 文件每行一条，最近的在前，不限条数（同一台只有一条，条数不会超过连过的设备数）。
//! 新格式用制表符分隔：`地址 指纹 系统 电脑名 上次连接`（最后一列是 Unix 秒，1.0 加的）；
//! 老格式 `地址 [指纹]`（空格分隔）和没有最后一列的四列格式照样能读（上次连接为 0，表示不知道）。
//! 老版本读带最后一列的文件只取前几列，多出来的忽略，不出错。

use std::path::{Path, PathBuf};

use peerdesk_core::proto::PeerOs;

/// 文件名。
pub const FILE: &str = "recent_hosts.txt";

impl Recent {
    /// 卡片上显示的标题：设备码按“三位一组”显示，地址原样显示；以及是不是设备码。
    #[must_use]
    pub fn title(&self) -> (String, bool) {
        match peerdesk_core::signal::parse_code(&self.addr) {
            Some(code) if !self.addr.contains(':') => {
                (peerdesk_core::signal::format_code(code), true)
            }
            Some(_) | None => (self.addr.clone(), false),
        }
    }

    /// 列表里的两行：有电脑名时电脑名是标题、设备码在下面；没有时设备码是标题。
    #[must_use]
    pub fn heading(&self, code_label: &str, ip_label: &str) -> (String, String) {
        let (title, is_code) = self.title();
        let kind = if is_code { code_label } else { ip_label };
        if self.name.is_empty() {
            (title, kind.to_owned())
        } else {
            (self.name.clone(), format!("{kind} {title}"))
        }
    }
}

/// 系统在文件里的写法。
#[must_use]
pub const fn os_key(os: PeerOs) -> &'static str {
    match os {
        PeerOs::Windows => "windows",
        PeerOs::Mac => "macos",
        PeerOs::Linux => "linux",
        PeerOs::Unknown => "-",
    }
}

/// [`os_key`] 的反向。
#[must_use]
pub fn os_from_key(key: &str) -> PeerOs {
    match key {
        "windows" => PeerOs::Windows,
        "macos" => PeerOs::Mac,
        "linux" => PeerOs::Linux,
        _ => PeerOs::Unknown,
    }
}

/// 写进文件前去掉会破坏格式的字符（制表符、换行）。
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// 一条记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recent {
    /// `地址:端口`。
    pub addr: String,
    /// 核对过的指纹；没有时为空。
    pub pin: String,
    /// 对方的系统（老版本对方或老记录为未知）。
    pub os: PeerOs,
    /// 对方的电脑名；不知道时为空。
    pub name: String,
    /// 上一次连接成功的时间（Unix 秒）；老文件里没有时为 0。
    pub last: u64,
}

/// 最近连接的列表。
#[derive(Debug)]
pub struct RecentStore {
    path: PathBuf,
    items: Vec<Recent>,
}

impl RecentStore {
    /// 读取数据目录里的列表。文件不存在或读不了时从空列表开始；看不懂的行跳过。
    #[must_use]
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(FILE);
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut items: Vec<Recent> = Vec::new();
        for line in text.lines() {
            let parts: Vec<&str> = if line.contains('\t') {
                line.split('\t').map(str::trim).collect()
            } else {
                line.split_whitespace().collect()
            };
            let field = |i: usize| parts.get(i).copied().unwrap_or_default();
            let addr = field(0);
            if addr.is_empty() || addr.starts_with('#') || items.iter().any(|r| r.addr == addr) {
                continue;
            }
            items.push(Recent {
                addr: addr.to_owned(),
                pin: if field(1) == "-" {
                    String::new()
                } else {
                    field(1).to_owned()
                },
                os: os_from_key(field(2)),
                name: field(3).to_owned(),
                last: field(4).parse().unwrap_or(0),
            });
        }
        Self { path, items }
    }

    /// 列表，最近的在前。
    #[must_use]
    pub fn items(&self) -> &[Recent] {
        &self.items
    }

    /// 记下一次成功的连接并保存；`now` 是连上的时间（Unix 秒）。
    /// `os` 和 `name` 不知道时（对方是老版本）保留这条记录原来的值。
    pub fn remember(
        &mut self,
        addr: &str,
        pin: &str,
        os: PeerOs,
        name: &str,
        now: u64,
    ) -> std::io::Result<()> {
        let old = self.items.iter().position(|r| r.addr == addr.trim());
        let old = old.map(|i| self.items.remove(i));
        let (old_os, old_name) = old.map_or((PeerOs::Unknown, String::new()), |r| (r.os, r.name));
        self.items.insert(
            0,
            Recent {
                addr: addr.trim().to_owned(),
                pin: pin.trim().to_owned(),
                os: if os == PeerOs::Unknown { old_os } else { os },
                name: if name.trim().is_empty() {
                    old_name
                } else {
                    clean(name)
                },
                last: now,
            },
        );
        self.save()
    }

    /// 删掉一条记录。
    pub fn forget(&mut self, addr: &str) -> std::io::Result<()> {
        self.items.retain(|r| r.addr != addr);
        self.save()
    }

    fn save(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text: String = self
            .items
            .iter()
            .map(|r| {
                let pin = if r.pin.is_empty() { "-" } else { &r.pin };
                format!(
                    "{}\t{pin}\t{}\t{}\t{}\n",
                    r.addr,
                    os_key(r.os),
                    r.name,
                    r.last
                )
            })
            .collect();
        std::fs::write(&self.path, text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(addr: &str, last: u64) -> Recent {
        Recent {
            addr: addr.into(),
            pin: String::new(),
            os: PeerOs::Unknown,
            name: String::new(),
            last,
        }
    }

    #[test]
    fn titles_and_forgetting() {
        let code = item("339166837", 0);
        assert_eq!(code.title(), ("339 166 837".into(), true));
        let ip = item("192.168.1.20:4433", 0);
        assert_eq!(ip.title(), ("192.168.1.20:4433".into(), false));
        let dir = temp_dir("forget");
        let mut store = RecentStore::load(&dir);
        store
            .remember("339166837", "", PeerOs::Unknown, "", 1)
            .unwrap();
        store
            .remember("10.0.0.1:4433", "", PeerOs::Unknown, "", 2)
            .unwrap();
        store.forget("339166837").unwrap();
        assert_eq!(RecentStore::load(&dir).items().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("peerdesk-recent-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// 产品负责人 12-06 给的例子：昨天依次连 A、B、C 显示 C B A；今天又连 B，显示 B C A。
    #[test]
    fn connecting_again_moves_the_device_to_the_top() {
        let dir = temp_dir("mru-example");
        let mut store = RecentStore::load(&dir);
        for (i, addr) in ["a:1", "b:1", "c:1"].into_iter().enumerate() {
            store
                .remember(addr, "", PeerOs::Unknown, "", 100 + i as u64)
                .unwrap();
        }
        let order = |s: &RecentStore| s.items().iter().map(|r| r.addr.clone()).collect::<Vec<_>>();
        assert_eq!(order(&store), ["c:1", "b:1", "a:1"]);
        store.remember("b:1", "", PeerOs::Unknown, "", 200).unwrap();
        let again = RecentStore::load(&dir);
        assert_eq!(order(&again), ["b:1", "c:1", "a:1"]);
        // 每条记着自己上一次连上的时间；再连一次的那条换成新时间
        let times: Vec<u64> = again.items().iter().map(|r| r.last).collect();
        assert_eq!(times, [200, 102, 100]);
    }

    #[test]
    fn remembers_most_recent_first_without_duplicates() {
        let dir = temp_dir("mru");
        let mut store = RecentStore::load(&dir);
        assert!(store.items().is_empty());
        store
            .remember("10.0.0.1:4433", "", PeerOs::Unknown, "", 10)
            .unwrap();
        store
            .remember("10.0.0.2:4433", "abcd", PeerOs::Unknown, "", 20)
            .unwrap();
        store
            .remember("10.0.0.1:4433", "ef01", PeerOs::Unknown, "", 30)
            .unwrap();
        let again = RecentStore::load(&dir);
        assert_eq!(
            again.items(),
            &[
                Recent {
                    pin: "ef01".into(),
                    ..item("10.0.0.1:4433", 30)
                },
                Recent {
                    pin: "abcd".into(),
                    ..item("10.0.0.2:4433", 20)
                },
            ]
        );
        // 不限条数（1.0 去掉了只记 8 条的限制）
        for i in 0..20 {
            store
                .remember(&format!("10.0.1.{i}:1"), "", PeerOs::Unknown, "", 100 + i)
                .unwrap();
        }
        assert_eq!(store.items().len(), 22);
        assert_eq!(store.items()[0].addr, "10.0.1.19:1");
        assert_eq!(RecentStore::load(&dir).items().len(), 22);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn keeps_name_and_os_and_reads_old_files() {
        let dir = temp_dir("named");
        let mut store = RecentStore::load(&dir);
        store
            .remember("339166837", "ab", PeerOs::Mac, "张三的\tMacBook\n", 5)
            .unwrap();
        // 对方是老版本（没有名字和系统）：保留原来的
        store
            .remember("339166837", "ab", PeerOs::Unknown, "", 6)
            .unwrap();
        let again = RecentStore::load(&dir);
        let first = &again.items()[0];
        assert_eq!(
            (first.os, first.name.as_str()),
            (PeerOs::Mac, "张三的 MacBook")
        );
        assert_eq!(
            first.heading("设备码", "IP"),
            ("张三的 MacBook".into(), "设备码 339 166 837".into())
        );
        store
            .remember("10.0.0.1:1", "", PeerOs::Linux, "", 7)
            .unwrap();
        let again = RecentStore::load(&dir);
        assert_eq!(again.items()[0].pin, "");
        assert_eq!(
            again.items()[0].heading("设备码", "IP"),
            ("10.0.0.1:1".into(), "IP".into())
        );
        for os in [PeerOs::Windows, PeerOs::Mac, PeerOs::Linux, PeerOs::Unknown] {
            assert_eq!(os_from_key(os_key(os)), os);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 兼容：老文件（空格分隔、四列）没有“上次连接”，读出来是 0；新文件多一列，
    /// 前四列和老版本写的完全一样（老版本只取前四列，多出来的一列它忽略）；再多的列也忽略。
    #[test]
    fn the_last_connected_column_is_compatible_both_ways() {
        let dir = temp_dir("compat");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(FILE),
            "1.2.3.4:5 pin\n339166837\t-\twindows\t办公室\n\
             10.0.0.9:1\t-\tlinux\tbox\t1700000000\n\
             10.0.0.8:1\t-\tmacos\tmini\tabc\textra\n",
        )
        .unwrap();
        let store = RecentStore::load(&dir);
        let last: Vec<u64> = store.items().iter().map(|r| r.last).collect();
        assert_eq!(last, [0, 0, 1_700_000_000, 0], "坏的时间当作不知道");
        assert_eq!(store.items()[3].name, "mini");
        // 写出来的行：前四列是老格式，第五列是时间
        let mut store = store;
        store
            .remember("5.5.5.5:1", "", PeerOs::Mac, "m", 42)
            .unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        let first = text.lines().next().unwrap();
        let columns: Vec<&str> = first.split('\t').collect();
        assert_eq!(columns, ["5.5.5.5:1", "-", "macos", "m", "42"]);
        let old_reader: Vec<&str> = columns.iter().copied().take(4).collect();
        assert_eq!(old_reader, ["5.5.5.5:1", "-", "macos", "m"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn skips_garbage_and_survives_unwritable_paths() {
        let dir = temp_dir("garbage");
        std::fs::create_dir_all(&dir).unwrap();
        let mut text = String::from("\n# comment\n1.2.3.4:5 pin\n1.2.3.4:5 other\n   \n");
        for i in 0..20 {
            text.push_str(&format!("9.9.9.{i}:1\n"));
        }
        std::fs::write(dir.join(FILE), text).unwrap();
        let store = RecentStore::load(&dir);
        assert_eq!(store.items().len(), 21);
        assert_eq!(store.items()[0].pin, "pin");
        assert_eq!(store.items()[1].addr, "9.9.9.0:1");

        // 数据目录是一个文件：保存失败，但列表本身照常更新。
        let file = dir.join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();
        let mut store = RecentStore::load(&file);
        assert!(store
            .remember("1.1.1.1:1", "", PeerOs::Unknown, "", 1)
            .is_err());
        assert_eq!(store.items().len(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
