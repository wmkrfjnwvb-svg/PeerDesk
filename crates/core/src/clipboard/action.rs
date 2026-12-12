//! 文件剪贴板的按需请求，只在双方协商过 CLIPBOARD_PULL 时使用。
//! 复制时没有文件名、绝对路径、内容或大小。粘贴时才允许对端请求当前这一代。

use super::{ClipMsg, CHUNK};
use crate::browse::{check_name, MAX_ITEMS, MAX_NAME, MAX_PATH};
use crate::wire::{Reader, Writer};
use crate::Error;

/// 一次复制的代号只在本条流、本方向有效。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileAction {
    /// 注册虚拟文件，每个顶层条目对应一个系统剪贴板条目。
    List { id: u32, count: u16 },
    /// 收到系统读取请求。只有被控端需要提供上传暂存位置。
    Fetch { id: u32, destination: String },
    /// 紧随其后的是原有 Offer / Chunk / Done，按旧协议做哈希校验。
    Inline { id: u32, names: Vec<String> },
    /// 被控端同意从文件通道下载。每项是被控端目录与单层名称。
    Download {
        id: u32,
        paths: Vec<(String, String)>,
    },
    /// 控制端已将文件传到被控端自己创建的暂存目录。
    Uploaded { id: u32 },
    /// 暂存与完整性检查已结束。不能把本机写入 QUIC 队列当作对方成功。
    Receipt { id: u32, ok: bool },
    /// 接收方取消读取。
    Stop { id: u32 },
    /// 源端取消或替换了这次复制。
    Withdraw { id: u32 },
}

fn count_ok(count: u16) -> Result<u16, Error> {
    if count == 0 || usize::from(count) > MAX_ITEMS {
        return Err(Error::Inconsistent("剪贴板条目数量不合法"));
    }
    Ok(count)
}

impl FileAction {
    /// 生成受原剪贴板帧大小限制的控制消息。
    pub fn message(&self) -> Result<ClipMsg, Error> {
        let mut w = Writer::new();
        match self {
            Self::List { id, count } => {
                w.u8(1).u32(*id).u16(count_ok(*count)?);
            }
            Self::Fetch { id, destination } => {
                w.u8(2).u32(*id).string16(destination, MAX_PATH)?;
            }
            Self::Inline { id, names } => {
                let count = count_ok(u16::try_from(names.len()).unwrap_or(u16::MAX))?;
                w.u8(3).u32(*id).u16(count);
                for name in names {
                    check_name(name)?;
                    w.string16(name, MAX_NAME)?;
                    if w.len() > CHUNK {
                        return Err(Error::PayloadTooLarge {
                            len: w.len(),
                            max: CHUNK,
                        });
                    }
                }
            }
            Self::Download { id, paths } => {
                let n = count_ok(u16::try_from(paths.len()).unwrap_or(u16::MAX))?;
                w.u8(4).u32(*id).u16(n);
                for (dir, name) in paths {
                    check_name(name)?;
                    w.string16(dir, MAX_PATH)?.string16(name, MAX_NAME)?;
                    if w.len() > CHUNK {
                        return Err(Error::PayloadTooLarge {
                            len: w.len(),
                            max: CHUNK,
                        });
                    }
                }
            }
            Self::Uploaded { id } => {
                w.u8(5).u32(*id);
            }
            Self::Receipt { id, ok } => {
                w.u8(8).u32(*id).u8(u8::from(*ok));
            }
            Self::Stop { id } => {
                w.u8(6).u32(*id);
            }
            Self::Withdraw { id } => {
                w.u8(7).u32(*id);
            }
        }
        Ok(ClipMsg::Files(w.into_vec()))
    }

    /// 校验所有路径边界、计数和消息长度，拒绝未识别的命令。
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > CHUNK {
            return Err(Error::PayloadTooLarge {
                len: bytes.len(),
                max: CHUNK,
            });
        }
        let mut r = Reader::new(bytes);
        let tag = r.u8()?;
        let id = r.u32()?;
        let action = match tag {
            1 => Self::List {
                id,
                count: count_ok(r.u16()?)?,
            },
            2 => Self::Fetch {
                id,
                destination: r.string16(MAX_PATH)?,
            },
            3 => {
                let mut names = Vec::new();
                for _ in 0..count_ok(r.u16()?)? {
                    let name = r.string16(MAX_NAME)?;
                    check_name(&name)?;
                    names.push(name);
                }
                Self::Inline { id, names }
            }
            4 => {
                let n = count_ok(r.u16()?)?;
                let mut paths = Vec::new();
                for _ in 0..n {
                    let dir = r.string16(MAX_PATH)?;
                    let name = r.string16(MAX_NAME)?;
                    check_name(&name)?;
                    paths.push((dir, name));
                }
                Self::Download { id, paths }
            }
            5 => Self::Uploaded { id },
            6 => Self::Stop { id },
            7 => Self::Withdraw { id },
            8 => Self::Receipt {
                id,
                ok: match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(Error::Inconsistent("文件粘贴确认无效")),
                },
            },
            other => return Err(Error::UnknownMessage(other)),
        };
        if r.remaining() != 0 {
            return Err(Error::Inconsistent("文件剪贴板消息有多余数据"));
        }
        Ok(action)
    }
}
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::clipboard::Deframer;

    #[test]
    fn a_listing_reveals_only_a_generation_and_count() {
        let notice = FileAction::List { id: 7, count: 2 };
        assert_eq!(notice.message().unwrap().frame().len(), 12);
        let cases = [
            notice,
            FileAction::Fetch {
                id: 7,
                destination: "/temp".into(),
            },
            FileAction::Inline {
                id: 7,
                names: vec!["a".into(), "b".into()],
            },
            FileAction::Download {
                id: 7,
                paths: vec![("/a".into(), "目录".into())],
            },
            FileAction::Uploaded { id: 7 },
            FileAction::Receipt { id: 7, ok: true },
            FileAction::Receipt { id: 7, ok: false },
            FileAction::Stop { id: 7 },
            FileAction::Withdraw { id: 7 },
        ];
        for action in cases {
            let mut wire = Deframer::default();
            let mut got = Vec::new();
            for byte in action.message().unwrap().frame() {
                for packet in wire.push(&[byte]).unwrap() {
                    if let ClipMsg::Files(body) = packet {
                        got.push(FileAction::decode(&body).unwrap());
                    }
                }
            }
            assert_eq!(got, vec![action]);
        }
    }

    #[test]
    fn rejects_malformed_or_excessive_lists() {
        for count in [0, u16::MAX] {
            assert!(FileAction::List { id: 1, count }.message().is_err());
        }
        for path in ["..", "../escape", "", "a/b", "dir\\b"] {
            assert!(FileAction::Download {
                id: 7,
                paths: vec![("/a".into(), path.into())]
            }
            .message()
            .is_err());
        }
        for bad in [
            &[][..],
            &[1, 0, 0, 0, 1, 0, 0],
            &[3, 0, 0, 0, 0, 7],
            &[255, 0, 0, 0, 1],
        ] {
            assert!(FileAction::decode(bad).is_err());
        }
        let huge = vec![("a".repeat(4000), "b".into()); 20];
        assert!(FileAction::Download { id: 7, paths: huge }
            .message()
            .is_err());
    }

    #[test]
    fn inline_list_respects_the_wire_limit_in_both_directions() {
        // 控制消息头含种类、代号和条目数，每个名字前还有两字节长度。
        let available = CHUNK - 7;
        let entries = available / (MAX_NAME + 2);
        let mut names = vec!["a".repeat(MAX_NAME); entries];
        names.push("z".repeat(available % (MAX_NAME + 2) - 2));
        let at_limit = FileAction::Inline {
            id: 7,
            names: names.clone(),
        };
        let ClipMsg::Files(mut bytes) = at_limit.message().unwrap() else {
            panic!("文件清单应是单独的控制消息")
        };
        assert_eq!(bytes.len(), CHUNK);
        assert_eq!(FileAction::decode(&bytes), Ok(at_limit));
        let reason = Error::PayloadTooLarge {
            len: CHUNK + 1,
            max: CHUNK,
        };
        bytes.push(b'x');
        assert_eq!(FileAction::decode(&bytes), Err(reason.clone()));
        names.last_mut().unwrap().push('x');
        assert_eq!(FileAction::Inline { id: 7, names }.message(), Err(reason));
    }

    #[test]
    fn an_ambiguous_or_extended_receipt_never_acknowledges_the_paste() {
        let ClipMsg::Files(mut bytes) =
            (FileAction::Receipt { id: 9, ok: true }).message().unwrap()
        else {
            panic!("文件回执应是单独的控制消息")
        };
        let flag = bytes.pop().unwrap();
        for invalid in [2, 255] {
            bytes.push(invalid);
            assert_eq!(
                FileAction::decode(&bytes),
                Err(Error::Inconsistent("文件粘贴确认无效"))
            );
            let _ = bytes.pop();
        }
        bytes.extend([flag, 0]);
        assert_eq!(
            FileAction::decode(&bytes),
            Err(Error::Inconsistent("文件剪贴板消息有多余数据"))
        );
    }
}
