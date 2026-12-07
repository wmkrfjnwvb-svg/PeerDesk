//! 会话日志上传：每次远程会话结束后，客户端把这次会话的日志和会话记录（已压缩、已脱敏）传给自己登记的服务器，
//! 用来找出卡顿、连接问题的原因（用户可以在设置里关掉）。
//!
//! 线上格式（一条专用的 QUIC 流，流类型见 `peerdesk_net::stream::StreamKind::SessionLog`）：
//!
//! 1. 客户端发流类型字节后，服务器先回一个**状态字节**（[`STATUS_OK`] 等）：不接收（太频繁、存满了）时在这里就说明原因，
//!    客户端不必把大块数据白传一遍。老服务器不认识这个流类型，直接关掉连接，客户端读状态时读到“连接已关闭”，据此知道
//!    “服务器不支持”，记一行日志就放弃（不重试）。
//! 2. 状态为 OK 时，客户端发 [`Upload`]（`版本(1) | 编号(string16) | 角色(1) | 部分数(1) | 每部分：种类(1) 长度(u32) 内容`），
//!    然后结束这条流。
//! 3. 服务器存好后回 `1 | 存下的编号(string16)`。
//!
//! 各部分的内容都是 gzip 压缩过的；服务器不解压，原样存成 `.gz`（运维用 `zcat` 看）。

use crate::error::Error;
use crate::wire::{Reader, Writer};

/// 格式版本。
pub const VERSION: u8 = 1;
/// 一次上传所有部分压缩后合计的上限：8 MB。超过的服务器不收。
pub const MAX_UPLOAD: usize = 8 * 1024 * 1024;
/// 编号最长字节数。
pub const MAX_ID: usize = 64;
/// 最多几个部分（1 份日志加若干份会话记录）。
pub const MAX_PARTS: usize = 8;
/// 整条消息的上限（服务器读流时用）。
pub const MAX_MESSAGE: usize = MAX_UPLOAD + 1024;

/// 状态字节：可以发了。
pub const STATUS_OK: u8 = 1;
/// 状态字节：这台设备刚传过，太频繁。
pub const STATUS_TOO_OFTEN: u8 = 2;
/// 状态字节：服务器的日志目录存不下了。
pub const STATUS_FULL: u8 = 3;
/// 状态字节：服务器没有数据目录，不保存日志。
pub const STATUS_DISABLED: u8 = 4;

/// 状态字节的说明（给用户和日志看）。
#[must_use]
pub const fn status_text(status: u8) -> &'static str {
    match status {
        STATUS_OK => "可以上传",
        STATUS_TOO_OFTEN => "这台设备刚传过日志，太频繁",
        STATUS_FULL => "服务器的日志存满了",
        STATUS_DISABLED => "服务器没有开日志存放",
        _ => "服务器拒绝了日志上传",
    }
}

/// 会话的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 被控端。
    Host,
    /// 控制端。
    Controller,
}

impl Role {
    /// 文件名里的名字。
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Controller => "controller",
        }
    }

    const fn id(self) -> u8 {
        match self {
            Self::Host => 0,
            Self::Controller => 1,
        }
    }

    const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Host),
            1 => Some(Self::Controller),
            _ => None,
        }
    }
}

/// 一部分内容的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartKind {
    /// 文字日志（已脱敏）。
    Log,
    /// 一份会话记录（`.pdsr`）。
    Record,
}

impl PartKind {
    const fn id(self) -> u8 {
        match self {
            Self::Log => 0,
            Self::Record => 1,
        }
    }

    const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Log),
            1 => Some(Self::Record),
            _ => None,
        }
    }

    /// 服务器上存的文件扩展名（都是 gzip）。
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Log => "log.gz",
            Self::Record => "pdsr.gz",
        }
    }
}

/// 上传的一部分：种类和 gzip 压缩后的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// 种类。
    pub kind: PartKind,
    /// gzip 压缩后的内容。
    pub data: Vec<u8>,
}

/// 一次会话日志上传。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    /// 会话编号：客户端起的，只含字母、数字、`-`、`_`，写进文件名，用户和运维靠它对上会话。
    pub id: String,
    /// 角色。
    pub role: Role,
    /// 各部分。
    pub parts: Vec<Part>,
}

/// 编号是否安全（写进文件名前必须检查：来自网络，不可信）。
#[must_use]
pub fn id_is_safe(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl Upload {
    /// 各部分压缩后的合计字节数。
    #[must_use]
    pub fn payload_len(&self) -> usize {
        self.parts.iter().map(|p| p.data.len()).sum()
    }

    /// 编码。
    ///
    /// # Errors
    /// 编号不安全、部分太多或合计超过 [`MAX_UPLOAD`]。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        if !id_is_safe(&self.id) || self.parts.len() > MAX_PARTS {
            return Err(Error::UnknownMessage(0));
        }
        if self.payload_len() > MAX_UPLOAD {
            return Err(Error::PayloadTooLarge {
                len: self.payload_len(),
                max: MAX_UPLOAD,
            });
        }
        let mut w = Writer::new();
        w.u8(VERSION)
            .string16(&self.id, MAX_ID)?
            .u8(self.role.id())
            .u8(u8::try_from(self.parts.len()).unwrap_or(u8::MAX));
        for part in &self.parts {
            w.u8(part.kind.id())
                .u32(u32::try_from(part.data.len()).unwrap_or(u32::MAX))
                .bytes(&part.data);
        }
        Ok(w.into_vec())
    }

    /// 解码（来自网络，不可信）。
    ///
    /// # Errors
    /// 版本、编号、角色、种类不对，部分太多，合计超限或数据不完整。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(buf);
        let version = r.u8()?;
        if version != VERSION {
            return Err(Error::UnknownMessage(version));
        }
        let id = r.string16(MAX_ID)?;
        if !id_is_safe(&id) {
            return Err(Error::UnknownMessage(0));
        }
        let role = Role::from_id(r.u8()?).ok_or(Error::UnknownMessage(0))?;
        let count = usize::from(r.u8()?);
        if count > MAX_PARTS {
            return Err(Error::UnknownMessage(0));
        }
        let mut parts = Vec::with_capacity(count);
        let mut total = 0usize;
        for _ in 0..count {
            let kind = PartKind::from_id(r.u8()?).ok_or(Error::UnknownMessage(0))?;
            let len = usize::try_from(r.u32()?).unwrap_or(usize::MAX);
            total = total.saturating_add(len);
            if total > MAX_UPLOAD {
                return Err(Error::PayloadTooLarge {
                    len: total,
                    max: MAX_UPLOAD,
                });
            }
            parts.push(Part {
                kind,
                data: r.take(len)?.to_vec(),
            });
        }
        Ok(Self { id, role, parts })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn sample() -> Upload {
        Upload {
            id: "20261207T103045Z-host".into(),
            role: Role::Host,
            parts: vec![
                Part {
                    kind: PartKind::Log,
                    data: vec![1, 2, 3],
                },
                Part {
                    kind: PartKind::Record,
                    data: vec![9; 100],
                },
            ],
        }
    }

    #[test]
    fn roundtrip() {
        let u = sample();
        assert_eq!(u.payload_len(), 103);
        assert_eq!(Upload::decode(&u.encode().unwrap()).unwrap(), u);
        let c = Upload {
            role: Role::Controller,
            parts: Vec::new(),
            ..sample()
        };
        assert_eq!(Upload::decode(&c.encode().unwrap()).unwrap(), c);
    }

    #[test]
    fn names_and_status_texts() {
        assert_eq!(Role::Host.name(), "host");
        assert_eq!(Role::Controller.name(), "controller");
        assert_eq!(PartKind::Log.extension(), "log.gz");
        assert_eq!(PartKind::Record.extension(), "pdsr.gz");
        for s in [
            STATUS_OK,
            STATUS_TOO_OFTEN,
            STATUS_FULL,
            STATUS_DISABLED,
            99,
        ] {
            assert!(!status_text(s).is_empty());
        }
    }

    #[test]
    fn encode_refuses_bad_input() {
        let mut u = sample();
        u.id = "../etc".into();
        assert!(u.encode().is_err());
        let mut u = sample();
        u.id = String::new();
        assert!(u.encode().is_err());
        let mut u = sample();
        u.parts = vec![
            Part {
                kind: PartKind::Log,
                data: vec![]
            };
            MAX_PARTS + 1
        ];
        assert!(u.encode().is_err());
        let mut u = sample();
        u.parts[0].data = vec![0; MAX_UPLOAD + 1];
        assert!(u.encode().is_err());
    }

    #[test]
    fn decode_rejects_untrusted_input() {
        let ok = sample().encode().unwrap();
        assert!(Upload::decode(&[]).is_err());
        assert!(Upload::decode(&ok[..ok.len() - 1]).is_err());
        let mut bad_version = ok.clone();
        bad_version[0] = 9;
        assert!(Upload::decode(&bad_version).is_err());
        // 编号里有路径分隔符
        let mut w = Writer::new();
        w.u8(VERSION).string16("a/b", MAX_ID).unwrap().u8(0).u8(0);
        assert!(Upload::decode(&w.into_vec()).is_err());
        // 角色不认识
        let mut w = Writer::new();
        w.u8(VERSION).string16("ab", MAX_ID).unwrap().u8(7).u8(0);
        assert!(Upload::decode(&w.into_vec()).is_err());
        // 部分太多
        let mut w = Writer::new();
        w.u8(VERSION)
            .string16("ab", MAX_ID)
            .unwrap()
            .u8(0)
            .u8(u8::try_from(MAX_PARTS + 1).unwrap());
        assert!(Upload::decode(&w.into_vec()).is_err());
        // 种类不认识
        let mut w = Writer::new();
        w.u8(VERSION).string16("ab", MAX_ID).unwrap().u8(0).u8(1);
        w.u8(5).u32(0);
        assert!(Upload::decode(&w.into_vec()).is_err());
        // 合计超限（长度字段撒谎，数据没那么多也要先拒）
        let mut w = Writer::new();
        w.u8(VERSION).string16("ab", MAX_ID).unwrap().u8(0).u8(1);
        w.u8(0).u32(u32::try_from(MAX_UPLOAD + 1).unwrap());
        assert!(matches!(
            Upload::decode(&w.into_vec()),
            Err(Error::PayloadTooLarge { .. })
        ));
    }
}
