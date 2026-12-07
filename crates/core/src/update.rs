//! 应用内更新的协议：服务器的更新目录里放安装包和它旁边的清单，客户端问“有没有比我新的”，有就下载。
//!
//! - 清单（`<安装包文件名>.manifest.toml`，每个安装包一份，打包脚本写）：平台、版本、提交号、提交时间、
//!   文件名、大小、sha256。服务器只信清单里写的，并在提供前核对文件的大小和 sha256。
//! - 线上格式（一条专用的 QUIC 流，一条流一次请求）：
//!   - 查询：`版本(1) | 1 | 平台 | 版本号 | 提交号 | 提交时间(u64)`，回答 `0`（没有更新）或 `1 | 清单`。
//!   - 下载：`版本(1) | 2 | 平台 | 提交号`，回答 `0`（没有这个包）、`2`（服务器忙）或 `1 | 大小(u64)` 后面跟文件内容。
//! - “新”的定义：提交号不同，**并且**提交时间比自己的新。提交时间是 0（编译时拿不到 git）的客户端不提示。

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::Error;
use crate::wire::{Reader, Writer};

/// 格式版本。
pub const VERSION: u8 = 1;
/// 清单文件名的后缀：`PeerDesk-abc1234-windows-x64-setup.exe.manifest.toml`。
pub const MANIFEST_SUFFIX: &str = ".manifest.toml";
/// 一份清单文件最大多大（字节）。正常的清单不到 1 KB，超过的当作坏文件，不读。
pub const MAX_MANIFEST_FILE: u64 = 16 * 1024;
/// 安装包最大多大（字节）：防止清单里写了离谱的大小。
pub const MAX_PACKAGE: u64 = 4 * 1024 * 1024 * 1024;
/// 请求最长多少字节（服务器读流时用）。
pub const MAX_REQUEST: usize = 1024;
/// 文本字段最长字节数。
const MAX_TEXT: usize = 128;

/// 一个安装包的清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// 平台：`macos-universal`、`windows-x64`。
    pub platform: String,
    /// 版本号，例如 `0.1.0`。
    pub version: String,
    /// 提交号（短）。
    pub commit: String,
    /// 提交时间（Unix 秒）。
    pub commit_time: u64,
    /// 安装包的文件名（和清单在同一个文件夹里）。
    pub file: String,
    /// 安装包的大小（字节）。
    pub size: u64,
    /// 安装包的 sha256（小写十六进制，64 个字符）。
    pub sha256: String,
}

fn word_ok(s: &str, extra: &[char]) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
}

/// 文件名只能是一个普通名字：没有路径分隔符、不以点开头、没有控制字符。
fn file_name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with('.')
        && !s.contains(['/', '\\', ':'])
        && !s.chars().any(char::is_control)
}

/// 十六进制小写。
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

impl Manifest {
    /// 检查各字段合不合理；不合理的清单不会被提供出去。
    ///
    /// # Errors
    /// 返回哪个字段有问题（给日志看）。
    pub fn validate(&self) -> Result<(), String> {
        if !word_ok(&self.platform, &['-', '_']) {
            return Err(format!("platform 不合法：{:?}", self.platform));
        }
        if !word_ok(&self.version, &['-', '_', '.', '+']) {
            return Err(format!("version 不合法：{:?}", self.version));
        }
        if !word_ok(&self.commit, &[]) {
            return Err(format!("commit 不合法：{:?}", self.commit));
        }
        if self.commit_time == 0 {
            return Err("commit_time 不能是 0".to_owned());
        }
        if !file_name_ok(&self.file) {
            return Err(format!("file 不是普通文件名：{:?}", self.file));
        }
        if self.size == 0 || self.size > MAX_PACKAGE {
            return Err(format!("size 不合理：{}", self.size));
        }
        if self.sha256.len() != 64
            || !self
                .sha256
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        {
            return Err("sha256 要写成 64 个小写十六进制字符".to_owned());
        }
        Ok(())
    }

    /// 读清单文本（TOML）并检查。
    ///
    /// # Errors
    /// 格式不对或字段不合理时返回原因。
    pub fn parse(text: &str) -> Result<Self, String> {
        let manifest: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 写成清单文本（测试和打包工具用）。
    #[must_use]
    pub fn to_toml(&self) -> String {
        format!(
            "platform = {:?}\nversion = {:?}\ncommit = {:?}\ncommit_time = {}\nfile = {:?}\nsize = {}\nsha256 = {:?}\n",
            self.platform,
            self.version,
            self.commit,
            self.commit_time,
            self.file,
            self.size,
            self.sha256
        )
    }

    /// 比 `commit`/`commit_time` 这个客户端新吗：提交号不同并且提交时间更晚。
    /// 客户端的提交时间是 0（不知道）时一律不算新。
    #[must_use]
    pub fn is_newer_than(&self, commit: &str, commit_time: u64) -> bool {
        commit_time != 0 && self.commit != commit && self.commit_time > commit_time
    }

    fn write(&self, w: &mut Writer) -> Result<(), Error> {
        w.string16(&self.platform, MAX_TEXT)?
            .string16(&self.version, MAX_TEXT)?
            .string16(&self.commit, MAX_TEXT)?
            .u64(self.commit_time)
            .string16(&self.file, 256)?
            .u64(self.size)
            .string16(&self.sha256, 64)?;
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let manifest = Self {
            platform: r.string16(MAX_TEXT)?,
            version: r.string16(MAX_TEXT)?,
            commit: r.string16(MAX_TEXT)?,
            commit_time: r.u64()?,
            file: r.string16(256)?,
            size: r.u64()?,
            sha256: r.string16(64)?,
        };
        manifest
            .validate()
            .map_err(|_| Error::Inconsistent("更新清单的字段不合理"))?;
        Ok(manifest)
    }
}

/// 挑最新的排序键：提交时间，其次提交号、文件名，结果和输入顺序无关。
fn newest_key(m: &Manifest) -> (u64, &str, &str) {
    (m.commit_time, &m.commit, &m.file)
}

/// 在同一个平台的清单里挑最新的：提交时间最晚的；时间相同时按提交号、文件名排，结果稳定。
#[must_use]
pub fn pick_newest<'a>(manifests: &'a [Manifest], platform: &str) -> Option<&'a Manifest> {
    manifests
        .iter()
        .filter(|m| m.platform == platform)
        .max_by_key(|m| newest_key(m))
}

/// 按提交号找安装包（下载请求用）：同平台、同提交号，有多份时取最新的。
#[must_use]
pub fn find_commit<'a>(
    manifests: &'a [Manifest],
    platform: &str,
    commit: &str,
) -> Option<&'a Manifest> {
    manifests
        .iter()
        .filter(|m| m.platform == platform && m.commit == commit)
        .max_by_key(|m| newest_key(m))
}

/// 流式算 sha256（客户端边下边算，服务器核对文件时用）。
#[derive(Debug, Clone, Default)]
pub struct Hasher(Sha256);

impl Hasher {
    /// 新的。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂一段数据。
    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    /// 结束，得到小写十六进制。
    #[must_use]
    pub fn finish_hex(self) -> String {
        to_hex(&self.0.finalize())
    }
}

/// 客户端的请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// 问有没有比我新的。
    Check {
        /// 平台。
        platform: String,
        /// 我的版本号。
        version: String,
        /// 我的提交号。
        commit: String,
        /// 我的提交时间。
        commit_time: u64,
    },
    /// 下载这个提交的安装包。
    Download {
        /// 平台。
        platform: String,
        /// 要的提交号（查询时服务器回答的那个）。
        commit: String,
    },
}

impl Request {
    /// 编码。
    ///
    /// # Errors
    /// 字段超长。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut w = Writer::new();
        w.u8(VERSION);
        match self {
            Self::Check {
                platform,
                version,
                commit,
                commit_time,
            } => {
                w.u8(1)
                    .string16(platform, MAX_TEXT)?
                    .string16(version, MAX_TEXT)?
                    .string16(commit, MAX_TEXT)?
                    .u64(*commit_time);
            }
            Self::Download { platform, commit } => {
                w.u8(2)
                    .string16(platform, MAX_TEXT)?
                    .string16(commit, MAX_TEXT)?;
            }
        }
        Ok(w.into_vec())
    }

    /// 解码（来自网络，不可信）。
    ///
    /// # Errors
    /// 版本或操作不认识、数据不完整、有多余字节。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(buf);
        let version = r.u8()?;
        if version != VERSION {
            return Err(Error::UnsupportedVersion(version));
        }
        let request = match r.u8()? {
            1 => Self::Check {
                platform: r.string16(MAX_TEXT)?,
                version: r.string16(MAX_TEXT)?,
                commit: r.string16(MAX_TEXT)?,
                commit_time: r.u64()?,
            },
            2 => Self::Download {
                platform: r.string16(MAX_TEXT)?,
                commit: r.string16(MAX_TEXT)?,
            },
            other => return Err(Error::UnknownMessage(other)),
        };
        r.finish()?;
        Ok(request)
    }
}

/// 对查询的回答。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// 没有比你新的。
    Nothing,
    /// 最新的一个安装包。
    Newest(Manifest),
}

impl Answer {
    /// 编码。
    ///
    /// # Errors
    /// 清单字段超长。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut w = Writer::new();
        match self {
            Self::Nothing => {
                w.u8(0);
            }
            Self::Newest(manifest) => {
                w.u8(1);
                manifest.write(&mut w)?;
            }
        }
        Ok(w.into_vec())
    }

    /// 解码（来自网络，不可信）。
    ///
    /// # Errors
    /// 数据不完整、清单不合理、有多余字节。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(buf);
        let answer = match r.u8()? {
            0 => Self::Nothing,
            1 => Self::Newest(Manifest::read(&mut r)?),
            other => return Err(Error::UnknownMessage(other)),
        };
        r.finish()?;
        Ok(answer)
    }
}

/// 下载回答的第一个字节：没有这个包。
pub const DOWNLOAD_MISSING: u8 = 0;
/// 下载回答的第一个字节：有，后面跟大小（u64）和文件内容。
pub const DOWNLOAD_OK: u8 = 1;
/// 下载回答的第一个字节：服务器正忙（同时下载的人太多），稍后再试。
pub const DOWNLOAD_BUSY: u8 = 2;

/// 查询回答最长多少字节（客户端读流时用）。
pub const MAX_ANSWER: usize = 2048;

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(platform: &str, commit: &str, time: u64) -> Manifest {
        Manifest {
            platform: platform.to_owned(),
            version: "0.1.0".to_owned(),
            commit: commit.to_owned(),
            commit_time: time,
            file: format!("peerdesk-{commit}-{platform}.bin"),
            size: 10,
            sha256: "ab".repeat(32),
        }
    }

    #[test]
    fn manifest_text_roundtrip_and_validation() {
        let m = manifest("windows-x64", "abc1234", 1_765_000_000);
        assert_eq!(Manifest::parse(&m.to_toml()).unwrap(), m);
        let bad = |edit: &dyn Fn(&mut Manifest)| {
            let mut x = m.clone();
            edit(&mut x);
            assert!(Manifest::parse(&x.to_toml()).is_err(), "{x:?}");
            assert!(x.validate().is_err());
        };
        bad(&|x| x.platform = "Win dows".into());
        bad(&|x| x.platform = String::new());
        bad(&|x| x.version = "1 0".into());
        bad(&|x| x.commit = "a/b".into());
        bad(&|x| x.commit_time = 0);
        bad(&|x| x.file = "../evil.exe".into());
        bad(&|x| x.file = "sub/evil.exe".into());
        bad(&|x| x.file = ".hidden".into());
        bad(&|x| x.file = String::new());
        bad(&|x| x.file = "a\u{7}b".into());
        bad(&|x| x.size = 0);
        bad(&|x| x.size = MAX_PACKAGE + 1);
        bad(&|x| x.sha256 = "AB".repeat(32));
        bad(&|x| x.sha256 = "ab".repeat(31));
        assert!(Manifest::parse("not toml = = =").is_err());
        assert!(Manifest::parse("platform = \"x\"").is_err());
    }

    #[test]
    fn newer_means_different_commit_and_later_time() {
        let m = manifest("windows-x64", "bbb", 200);
        assert!(m.is_newer_than("aaa", 100));
        assert!(!m.is_newer_than("bbb", 100), "同一个提交");
        assert!(!m.is_newer_than("aaa", 200), "时间相同");
        assert!(!m.is_newer_than("aaa", 300), "自己更新");
        assert!(!m.is_newer_than("aaa", 0), "不知道自己的提交时间");
    }

    #[test]
    fn picks_the_newest_per_platform_deterministically() {
        let list = [
            manifest("windows-x64", "a1", 100),
            manifest("windows-x64", "a2", 300),
            manifest("macos-universal", "m1", 900),
            manifest("windows-x64", "a3", 200),
        ];
        assert_eq!(pick_newest(&list, "windows-x64").unwrap().commit, "a2");
        assert_eq!(pick_newest(&list, "macos-universal").unwrap().commit, "m1");
        assert_eq!(pick_newest(&list, "linux-x64"), None);
        // 时间相同：按提交号排，和输入顺序无关
        let tie = [
            manifest("windows-x64", "b", 5),
            manifest("windows-x64", "c", 5),
        ];
        let rev = [tie[1].clone(), tie[0].clone()];
        assert_eq!(pick_newest(&tie, "windows-x64").unwrap().commit, "c");
        assert_eq!(pick_newest(&rev, "windows-x64").unwrap().commit, "c");
        // 按提交号找
        assert_eq!(
            find_commit(&list, "windows-x64", "a3").unwrap().commit,
            "a3"
        );
        assert_eq!(find_commit(&list, "windows-x64", "m1"), None);
        assert_eq!(find_commit(&list, "windows-x64", "zzz"), None);
    }

    #[test]
    fn requests_and_answers_roundtrip() {
        let check = Request::Check {
            platform: "windows-x64".into(),
            version: "0.1.0".into(),
            commit: "abc1234".into(),
            commit_time: 7,
        };
        let download = Request::Download {
            platform: "macos-universal".into(),
            commit: "abc1234".into(),
        };
        for r in [check, download] {
            assert_eq!(Request::decode(&r.encode().unwrap()).unwrap(), r);
        }
        for a in [
            Answer::Nothing,
            Answer::Newest(manifest("windows-x64", "abc", 9)),
        ] {
            assert_eq!(Answer::decode(&a.encode().unwrap()).unwrap(), a);
        }
    }

    #[test]
    fn untrusted_input_is_rejected() {
        let req = Request::Download {
            platform: "p".into(),
            commit: "c".into(),
        }
        .encode()
        .unwrap();
        let mut wrong_version = req.clone();
        wrong_version[0] = 9;
        assert!(Request::decode(&wrong_version).is_err());
        let mut wrong_op = req.clone();
        wrong_op[1] = 9;
        assert!(Request::decode(&wrong_op).is_err());
        assert!(Request::decode(&req[..req.len() - 1]).is_err());
        let mut extra = req;
        extra.push(0);
        assert!(Request::decode(&extra).is_err());
        assert!(Request::decode(&[]).is_err());
        // 回答：未知标记、多余字节、字段不合理的清单
        assert!(Answer::decode(&[7]).is_err());
        assert!(Answer::decode(&[0, 0]).is_err());
        let mut bad = manifest("windows-x64", "abc", 9);
        bad.file = "../x".into();
        let mut w = Writer::new();
        w.u8(1);
        bad.write(&mut w).unwrap();
        assert!(Answer::decode(&w.into_vec()).is_err());
        assert!(Answer::decode(&[]).is_err());
        // 编码时字段超长
        let long = Request::Download {
            platform: "x".repeat(MAX_TEXT + 1),
            commit: "c".into(),
        };
        assert!(long.encode().is_err());
    }

    #[test]
    fn hasher_matches_known_digest() {
        let mut h = Hasher::new();
        h.update(b"ab");
        h.update(b"c");
        assert_eq!(
            h.finish_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(to_hex(&[0, 255, 16]), "00ff10");
    }
}
