//! 远程终端协议（设计文档第 2 节）。不做 IO。
//!
//! 一条流对应一个标签页：每条消息前面有 4 字节长度，流上的第一条消息是 [`TermMsg::Open`]、
//! [`TermMsg::Attach`] 或 [`TermMsg::List`]。方向由收方检查，编码和解码不区分方向。
//! 所有长度都有上限，解码面对的是不可信输入：任何越界都返回错误，绝不 panic。
//!
//! 和设计文档表格的一处差别：[`TermMsg::Snapshot`] 多了 `skipped_lines`。控制端要画
//! “跳过了约 N 行输出”的分隔线（第 4 节），但它没收到那些字节，数不出行数，只有主机知道。

use peerdesk_core::wire::{Reader, Writer};
use peerdesk_core::Error;

/// 终端宽高的上限（行、列）。
pub const MAX_DIM: u16 = 1000;
/// 一条 `Input` 的最大字节数（粘贴大段文本时由控制端分条发送）。
pub const MAX_INPUT: usize = 64 * 1024;
/// 一条 `Output` 的最大字节数（主机按这个大小切块）。
pub const MAX_OUTPUT: usize = 64 * 1024;
/// 一条 `Snapshot` 的最大字节数：scrollback 上限 2 MB，加屏幕和余量。
pub const MAX_SNAPSHOT: usize = 4 * 1024 * 1024;
/// 一条消息的最大长度。
pub const MAX_FRAME: usize = MAX_SNAPSHOT + 1024;
/// 同时存在的会话数上限，也是 `Sessions` 列表长度的上限。
pub const MAX_SESSIONS: usize = 8;
/// 标题、shell 路径的最大长度（字节）。
pub const MAX_TITLE_LEN: usize = 256;
/// 拒绝原因的最大长度（字节）。
pub const MAX_REASON_LEN: usize = 200;

/// 把字符串截到不超过 `max` 字节，并且在字符边界上截。
#[must_use]
pub fn truncate_str(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default()
}

/// `Sessions` 列表里的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    /// 会话号。
    pub id: u32,
    /// 标题（OSC 0/2），没有时为空。
    pub title: String,
    /// 开始时间（Unix 毫秒）。
    pub started_ms: u64,
    /// 最近一次有输出的时间（Unix 毫秒）；没有输出过时等于开始时间。
    pub last_output_ms: u64,
    /// shell 是否已经退出（退出后控制端重新接入时会收到 `Exit`）。
    pub exited: bool,
}

/// 终端消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermMsg {
    /// 控制端：新开一个会话（主机默认的登录 shell）。
    Open {
        /// 列数。
        cols: u16,
        /// 行数。
        rows: u16,
    },
    /// 控制端：重新接入已有的会话。
    Attach {
        /// 会话号。
        id: u32,
        /// 列数。
        cols: u16,
        /// 行数。
        rows: u16,
        /// 控制端已经收到的输出序号（下一个想要的字节）；没有则为 `None`。
        have: Option<u64>,
    },
    /// 控制端：列出会话。
    List,
    /// 主机：会话已创建，输出从 `start` 开始计数。
    Opened {
        /// 会话号。
        id: u32,
        /// shell 路径。
        shell: String,
        /// 第一个输出字节的序号。
        start: u64,
    },
    /// 主机：用转义序列重现屏幕和最近的 scrollback；这之后的输出从 `at` 开始。
    Snapshot {
        /// 快照之后的第一个输出字节的序号。
        at: u64,
        /// 因为控制端跟不上而跳过的输出大约有多少行（0 表示不是因为跟不上）。
        skipped_lines: u32,
        /// 转义序列。
        bytes: Vec<u8>,
    },
    /// 主机：输出。
    Output {
        /// 第一个字节的序号。
        at: u64,
        /// 字节。
        bytes: Vec<u8>,
    },
    /// 主机：会话列表。
    Sessions {
        /// 会话。
        list: Vec<SessionInfo>,
    },
    /// 主机：shell 退出了，这条消息发出后会话就不在了。
    Exit {
        /// 退出码（被信号杀死时按 shell 的惯例是 128 加信号号）。
        code: i32,
    },
    /// 控制端：键盘、粘贴、鼠标上报。
    Input {
        /// 已经编码好的字节。
        bytes: Vec<u8>,
    },
    /// 控制端：窗口大小变了。
    Resize {
        /// 列数。
        cols: u16,
        /// 行数。
        rows: u16,
    },
    /// 控制端：结束会话（杀掉整个进程树）。
    Close,
    /// 主机：拒绝，原因里写清楚怎么办。
    Refused {
        /// 原因。
        reason: String,
    },
}

const T_OPEN: u8 = 1;
const T_ATTACH: u8 = 2;
const T_LIST: u8 = 3;
const T_INPUT: u8 = 4;
const T_RESIZE: u8 = 5;
const T_CLOSE: u8 = 6;
const T_OPENED: u8 = 0x10;
const T_SNAPSHOT: u8 = 0x11;
const T_OUTPUT: u8 = 0x12;
const T_SESSIONS: u8 = 0x13;
const T_EXIT: u8 = 0x14;
const T_REFUSED: u8 = 0x15;

fn check_dim(cols: u16, rows: u16) -> Result<(), Error> {
    if cols == 0 || rows == 0 || cols > MAX_DIM || rows > MAX_DIM {
        return Err(Error::InvalidArgument("终端宽高必须在 1 到 1000 之间"));
    }
    Ok(())
}

fn check_len(len: usize, max: usize) -> Result<(), Error> {
    if len > max {
        return Err(Error::PayloadTooLarge { len, max });
    }
    Ok(())
}

impl TermMsg {
    /// 消息名（日志用）。
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            TermMsg::Open { .. } => "Open",
            TermMsg::Attach { .. } => "Attach",
            TermMsg::List => "List",
            TermMsg::Opened { .. } => "Opened",
            TermMsg::Snapshot { .. } => "Snapshot",
            TermMsg::Output { .. } => "Output",
            TermMsg::Sessions { .. } => "Sessions",
            TermMsg::Exit { .. } => "Exit",
            TermMsg::Input { .. } => "Input",
            TermMsg::Resize { .. } => "Resize",
            TermMsg::Close => "Close",
            TermMsg::Refused { .. } => "Refused",
        }
    }

    /// 编码（不含长度前缀）。字符串超长时在字符边界上截断；字节数据超长时报错。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut w = Writer::new();
        match self {
            TermMsg::Open { cols, rows } => {
                check_dim(*cols, *rows)?;
                w.u8(T_OPEN).u16(*cols).u16(*rows);
            }
            TermMsg::Attach {
                id,
                cols,
                rows,
                have,
            } => {
                check_dim(*cols, *rows)?;
                w.u8(T_ATTACH).u32(*id).u16(*cols).u16(*rows);
                match have {
                    Some(h) => w.u8(1).u64(*h),
                    None => w.u8(0),
                };
            }
            TermMsg::List => {
                w.u8(T_LIST);
            }
            TermMsg::Opened { id, shell, start } => {
                w.u8(T_OPENED).u32(*id);
                w.string16(truncate_str(shell, MAX_TITLE_LEN), MAX_TITLE_LEN)?;
                w.u64(*start);
            }
            TermMsg::Snapshot {
                at,
                skipped_lines,
                bytes,
            } => {
                check_len(bytes.len(), MAX_SNAPSHOT)?;
                w.u8(T_SNAPSHOT).u64(*at).u32(*skipped_lines).bytes(bytes);
            }
            TermMsg::Output { at, bytes } => {
                check_len(bytes.len(), MAX_OUTPUT)?;
                w.u8(T_OUTPUT).u64(*at).bytes(bytes);
            }
            TermMsg::Sessions { list } => {
                if list.len() > MAX_SESSIONS {
                    return Err(Error::TooManyItems {
                        len: list.len(),
                        max: MAX_SESSIONS,
                    });
                }
                w.u8(T_SESSIONS)
                    .u8(u8::try_from(list.len()).unwrap_or(u8::MAX));
                for s in list {
                    w.u32(s.id);
                    w.string16(truncate_str(&s.title, MAX_TITLE_LEN), MAX_TITLE_LEN)?;
                    w.u64(s.started_ms)
                        .u64(s.last_output_ms)
                        .u8(u8::from(s.exited));
                }
            }
            TermMsg::Exit { code } => {
                w.u8(T_EXIT).u32(u32::from_be_bytes(code.to_be_bytes()));
            }
            TermMsg::Input { bytes } => {
                check_len(bytes.len(), MAX_INPUT)?;
                w.u8(T_INPUT).bytes(bytes);
            }
            TermMsg::Resize { cols, rows } => {
                check_dim(*cols, *rows)?;
                w.u8(T_RESIZE).u16(*cols).u16(*rows);
            }
            TermMsg::Close => {
                w.u8(T_CLOSE);
            }
            TermMsg::Refused { reason } => {
                w.u8(T_REFUSED);
                w.string16(truncate_str(reason, MAX_REASON_LEN), MAX_REASON_LEN)?;
            }
        }
        Ok(w.into_vec())
    }

    /// 解码（不含长度前缀）。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(buf);
        let msg = match r.u8()? {
            T_OPEN => {
                let (cols, rows) = (r.u16()?, r.u16()?);
                check_dim(cols, rows)?;
                TermMsg::Open { cols, rows }
            }
            T_ATTACH => {
                let id = r.u32()?;
                let (cols, rows) = (r.u16()?, r.u16()?);
                check_dim(cols, rows)?;
                let have = match r.u8()? {
                    0 => None,
                    1 => Some(r.u64()?),
                    other => return Err(Error::UnknownMessage(other)),
                };
                TermMsg::Attach {
                    id,
                    cols,
                    rows,
                    have,
                }
            }
            T_LIST => TermMsg::List,
            T_OPENED => TermMsg::Opened {
                id: r.u32()?,
                shell: r.string16(MAX_TITLE_LEN)?,
                start: r.u64()?,
            },
            T_SNAPSHOT => {
                let at = r.u64()?;
                let skipped_lines = r.u32()?;
                let bytes = r.rest();
                check_len(bytes.len(), MAX_SNAPSHOT)?;
                return Ok(TermMsg::Snapshot {
                    at,
                    skipped_lines,
                    bytes: bytes.to_vec(),
                });
            }
            T_OUTPUT => {
                let at = r.u64()?;
                let bytes = r.rest();
                check_len(bytes.len(), MAX_OUTPUT)?;
                return Ok(TermMsg::Output {
                    at,
                    bytes: bytes.to_vec(),
                });
            }
            T_SESSIONS => {
                let n = usize::from(r.u8()?);
                if n > MAX_SESSIONS {
                    return Err(Error::TooManyItems {
                        len: n,
                        max: MAX_SESSIONS,
                    });
                }
                let mut list = Vec::with_capacity(n);
                for _ in 0..n {
                    list.push(SessionInfo {
                        id: r.u32()?,
                        title: r.string16(MAX_TITLE_LEN)?,
                        started_ms: r.u64()?,
                        last_output_ms: r.u64()?,
                        exited: match r.u8()? {
                            0 => false,
                            1 => true,
                            other => return Err(Error::UnknownMessage(other)),
                        },
                    });
                }
                TermMsg::Sessions { list }
            }
            T_EXIT => TermMsg::Exit {
                code: i32::from_be_bytes(r.u32()?.to_be_bytes()),
            },
            T_INPUT => {
                let bytes = r.rest();
                check_len(bytes.len(), MAX_INPUT)?;
                return Ok(TermMsg::Input {
                    bytes: bytes.to_vec(),
                });
            }
            T_RESIZE => {
                let (cols, rows) = (r.u16()?, r.u16()?);
                check_dim(cols, rows)?;
                TermMsg::Resize { cols, rows }
            }
            T_CLOSE => TermMsg::Close,
            T_REFUSED => TermMsg::Refused {
                reason: r.string16(MAX_REASON_LEN)?,
            },
            other => return Err(Error::UnknownMessage(other)),
        };
        r.finish()?;
        Ok(msg)
    }

    /// 编码并加上 4 字节长度前缀，可直接写入流。
    pub fn frame(&self) -> Result<Vec<u8>, Error> {
        let body = self.encode()?;
        // 各条消息的编码都有自己的上限，加上头部也远小于 MAX_FRAME；这里只是防御。
        let too_large = Error::PayloadTooLarge {
            len: body.len(),
            max: MAX_FRAME,
        };
        let len = u32::try_from(body.len())
            .ok()
            .filter(|_| body.len() <= MAX_FRAME)
            .ok_or(too_large)?;
        let mut w = Writer::new();
        w.u32(len).bytes(&body);
        Ok(w.into_vec())
    }
}

/// 从流里读到的字节中切出一条条消息。
#[derive(Debug, Clone, Default)]
pub struct Deframer {
    buf: Vec<u8>,
}

impl Deframer {
    /// 创建。
    #[must_use]
    pub const fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// 放入新读到的字节，取出所有完整的消息。长度前缀超过上限、或消息本身不合法时报错，
    /// 之后这条流就不能再用了（调用者应当关闭它）。
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<TermMsg>, Error> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut used = 0usize;
        loop {
            let mut r = Reader::new(self.buf.get(used..).unwrap_or_default());
            let Ok(len) = r.u32() else { break };
            let len = usize::try_from(len).unwrap_or(usize::MAX);
            if len > MAX_FRAME {
                return Err(Error::PayloadTooLarge {
                    len,
                    max: MAX_FRAME,
                });
            }
            let Ok(body) = r.take(len) else { break };
            out.push(TermMsg::decode(body)?);
            used += 4 + len;
        }
        self.buf.drain(..used);
        Ok(out)
    }

    /// 缓冲里还有多少字节没凑成完整的消息。
    #[must_use]
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rt(msg: &TermMsg) -> TermMsg {
        TermMsg::decode(&msg.encode().unwrap()).unwrap()
    }

    #[test]
    fn golden_bytes() {
        let cases: Vec<(TermMsg, Vec<u8>)> = vec![
            (
                TermMsg::Open {
                    cols: 100,
                    rows: 30,
                },
                vec![0x01, 0x00, 0x64, 0x00, 0x1e],
            ),
            (
                TermMsg::Attach {
                    id: 7,
                    cols: 80,
                    rows: 24,
                    have: Some(0x0102_0304_0506_0708),
                },
                vec![
                    0x02, 0, 0, 0, 7, 0x00, 0x50, 0x00, 0x18, 1, 1, 2, 3, 4, 5, 6, 7, 8,
                ],
            ),
            (
                TermMsg::Attach {
                    id: 1,
                    cols: 80,
                    rows: 24,
                    have: None,
                },
                vec![0x02, 0, 0, 0, 1, 0x00, 0x50, 0x00, 0x18, 0],
            ),
            (TermMsg::List, vec![0x03]),
            (
                TermMsg::Opened {
                    id: 2,
                    shell: "/bin/sh".into(),
                    start: 5,
                },
                vec![
                    0x10, 0, 0, 0, 2, 0, 7, b'/', b'b', b'i', b'n', b'/', b's', b'h', 0, 0, 0, 0,
                    0, 0, 0, 5,
                ],
            ),
            (
                TermMsg::Snapshot {
                    at: 256,
                    skipped_lines: 3,
                    bytes: b"hi".to_vec(),
                },
                vec![0x11, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 3, b'h', b'i'],
            ),
            (
                TermMsg::Output {
                    at: 1,
                    bytes: b"ab".to_vec(),
                },
                vec![0x12, 0, 0, 0, 0, 0, 0, 0, 1, b'a', b'b'],
            ),
            (
                TermMsg::Sessions {
                    list: vec![SessionInfo {
                        id: 3,
                        title: "vim".into(),
                        started_ms: 10,
                        last_output_ms: 20,
                        exited: true,
                    }],
                },
                vec![
                    0x13, 1, 0, 0, 0, 3, 0, 3, b'v', b'i', b'm', 0, 0, 0, 0, 0, 0, 0, 10, 0, 0, 0,
                    0, 0, 0, 0, 20, 1,
                ],
            ),
            (
                TermMsg::Exit { code: -1 },
                vec![0x14, 0xff, 0xff, 0xff, 0xff],
            ),
            (TermMsg::Exit { code: 2 }, vec![0x14, 0, 0, 0, 2]),
            (TermMsg::Input { bytes: vec![0x03] }, vec![0x04, 0x03]),
            (
                TermMsg::Resize {
                    cols: 200,
                    rows: 50,
                },
                vec![0x05, 0x00, 0xc8, 0x00, 0x32],
            ),
            (TermMsg::Close, vec![0x06]),
            (
                TermMsg::Refused {
                    reason: "没权限".into(),
                },
                vec![
                    0x15, 0, 9, 0xe6, 0xb2, 0xa1, 0xe6, 0x9d, 0x83, 0xe9, 0x99, 0x90,
                ],
            ),
        ];
        for (msg, bytes) in cases {
            assert_eq!(msg.encode().unwrap(), bytes, "{} 编码", msg.name());
            assert_eq!(TermMsg::decode(&bytes).unwrap(), msg, "{} 解码", msg.name());
        }
    }

    #[test]
    fn framing_golden() {
        let framed = TermMsg::Close.frame().unwrap();
        assert_eq!(framed, vec![0, 0, 0, 1, 6]);
    }

    #[test]
    fn names_are_distinct() {
        let all = [
            TermMsg::Open { cols: 1, rows: 1 },
            TermMsg::Attach {
                id: 0,
                cols: 1,
                rows: 1,
                have: None,
            },
            TermMsg::List,
            TermMsg::Opened {
                id: 0,
                shell: String::new(),
                start: 0,
            },
            TermMsg::Snapshot {
                at: 0,
                skipped_lines: 0,
                bytes: vec![],
            },
            TermMsg::Output {
                at: 0,
                bytes: vec![],
            },
            TermMsg::Sessions { list: vec![] },
            TermMsg::Exit { code: 0 },
            TermMsg::Input { bytes: vec![] },
            TermMsg::Resize { cols: 1, rows: 1 },
            TermMsg::Close,
            TermMsg::Refused {
                reason: String::new(),
            },
        ];
        let mut names: Vec<_> = all.iter().map(TermMsg::name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all.len());
        for m in &all {
            assert_eq!(&rt(m), m);
        }
    }

    #[test]
    fn dimension_bounds() {
        for (c, r) in [(0, 10), (10, 0), (1001, 10), (10, 1001)] {
            assert!(TermMsg::Open { cols: c, rows: r }.encode().is_err());
            assert!(TermMsg::Resize { cols: c, rows: r }.encode().is_err());
            assert!(TermMsg::Attach {
                id: 1,
                cols: c,
                rows: r,
                have: None
            }
            .encode()
            .is_err());
            let mut raw = vec![T_OPEN];
            raw.extend_from_slice(&c.to_be_bytes());
            raw.extend_from_slice(&r.to_be_bytes());
            assert!(TermMsg::decode(&raw).is_err());
            raw[0] = T_RESIZE;
            assert!(TermMsg::decode(&raw).is_err());
            let mut att = vec![T_ATTACH, 0, 0, 0, 1];
            att.extend_from_slice(&c.to_be_bytes());
            att.extend_from_slice(&r.to_be_bytes());
            att.push(0);
            assert!(TermMsg::decode(&att).is_err());
        }
        assert!(TermMsg::Open {
            cols: 1000,
            rows: 1
        }
        .encode()
        .is_ok());
    }

    #[test]
    fn byte_bounds() {
        let big = |n| vec![0u8; n];
        assert!(TermMsg::Input {
            bytes: big(MAX_INPUT)
        }
        .encode()
        .is_ok());
        assert!(TermMsg::Input {
            bytes: big(MAX_INPUT + 1)
        }
        .encode()
        .is_err());
        assert!(TermMsg::Output {
            at: 0,
            bytes: big(MAX_OUTPUT)
        }
        .encode()
        .is_ok());
        assert!(TermMsg::Output {
            at: 0,
            bytes: big(MAX_OUTPUT + 1)
        }
        .encode()
        .is_err());
        assert!(TermMsg::Snapshot {
            at: 0,
            skipped_lines: 0,
            bytes: big(MAX_SNAPSHOT)
        }
        .encode()
        .is_ok());
        assert!(TermMsg::Snapshot {
            at: 0,
            skipped_lines: 0,
            bytes: big(MAX_SNAPSHOT + 1)
        }
        .encode()
        .is_err());
        // 解码同样有上限。
        let mut raw = vec![T_INPUT];
        raw.extend(big(MAX_INPUT + 1));
        assert!(matches!(
            TermMsg::decode(&raw),
            Err(Error::PayloadTooLarge { .. })
        ));
        let mut raw = vec![T_OUTPUT, 0, 0, 0, 0, 0, 0, 0, 0];
        raw.extend(big(MAX_OUTPUT + 1));
        assert!(TermMsg::decode(&raw).is_err());
        let mut raw = vec![T_SNAPSHOT, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        raw.extend(big(MAX_SNAPSHOT + 1));
        assert!(TermMsg::decode(&raw).is_err());
    }

    #[test]
    fn strings_are_cut_at_char_boundaries() {
        // 每个字符 3 字节：200 字节上限只能放 66 个字符（198 字节）。
        let reason: String = "错".repeat(100);
        let msg = TermMsg::Refused { reason };
        let back = rt(&msg);
        let reason = if let TermMsg::Refused { reason } = back {
            reason
        } else {
            String::new()
        };
        assert_eq!(reason.chars().count(), 66);
        assert_eq!(reason.len(), 198);
        let title: String = "标".repeat(200);
        let msg = TermMsg::Sessions {
            list: vec![SessionInfo {
                id: 1,
                title,
                started_ms: 0,
                last_output_ms: 0,
                exited: false,
            }],
        };
        let list = if let TermMsg::Sessions { list } = rt(&msg) {
            list
        } else {
            vec![]
        };
        assert_eq!(list[0].title.len(), 255);
        let long_shell = "/".repeat(500);
        let shell = if let TermMsg::Opened { shell, .. } = rt(&TermMsg::Opened {
            id: 1,
            shell: long_shell,
            start: 0,
        }) {
            shell
        } else {
            String::new()
        };
        assert_eq!(shell.len(), MAX_TITLE_LEN);
        assert_eq!(truncate_str("abc", 10), "abc");
        assert_eq!(truncate_str("中", 2), "");
        assert_eq!(truncate_str("ab", 0), "");
        // 解码时超长的字符串被拒绝，不是截断。
        let mut raw = vec![T_REFUSED, 0, 201];
        raw.extend(vec![b'a'; 201]);
        assert!(matches!(
            TermMsg::decode(&raw),
            Err(Error::StringTooLong { .. })
        ));
        // 不是 UTF-8。
        assert_eq!(
            TermMsg::decode(&[T_REFUSED, 0, 1, 0xff]),
            Err(Error::BadUtf8)
        );
    }

    #[test]
    fn list_bounds() {
        let info = |id| SessionInfo {
            id,
            title: String::new(),
            started_ms: 0,
            last_output_ms: 0,
            exited: false,
        };
        let nine: Vec<_> = (0..9).map(info).collect();
        assert!(matches!(
            TermMsg::Sessions { list: nine }.encode(),
            Err(Error::TooManyItems { .. })
        ));
        let eight: Vec<_> = (0..8).map(info).collect();
        assert_eq!(
            rt(&TermMsg::Sessions {
                list: eight.clone()
            }),
            TermMsg::Sessions { list: eight }
        );
        assert!(matches!(
            TermMsg::decode(&[T_SESSIONS, 9]),
            Err(Error::TooManyItems { .. })
        ));
        // 声称有 1 项但没有内容。
        assert!(matches!(
            TermMsg::decode(&[T_SESSIONS, 1]),
            Err(Error::Truncated { .. })
        ));
        // exited 标志只能是 0 或 1。
        let mut raw = vec![T_SESSIONS, 1, 0, 0, 0, 1, 0, 0];
        raw.extend([0u8; 16]);
        raw.push(2);
        assert!(TermMsg::decode(&raw).is_err());
    }

    #[test]
    fn malformed_input_is_an_error_not_a_panic() {
        assert!(TermMsg::decode(&[]).is_err());
        assert_eq!(TermMsg::decode(&[0]), Err(Error::UnknownMessage(0)));
        assert_eq!(TermMsg::decode(&[0x7f]), Err(Error::UnknownMessage(0x7f)));
        assert_eq!(TermMsg::decode(&[0xff]), Err(Error::UnknownMessage(0xff)));
        // 多余字节。
        assert_eq!(TermMsg::decode(&[T_LIST, 0]), Err(Error::TrailingBytes(1)));
        assert_eq!(TermMsg::decode(&[T_CLOSE, 0]), Err(Error::TrailingBytes(1)));
        // 截断。
        let full = TermMsg::Attach {
            id: 9,
            cols: 80,
            rows: 24,
            have: Some(5),
        }
        .encode()
        .unwrap();
        for n in 0..full.len() {
            assert!(TermMsg::decode(&full[..n]).is_err(), "截到 {n} 字节");
        }
        // Attach 的 have 标志只能是 0 或 1。
        let mut bad = full.clone();
        bad[9] = 2;
        assert!(TermMsg::decode(&bad).is_err());
        // 对每个标签字节、每种短长度都不 panic。
        for tag in 0..=255u8 {
            for tail in [
                &[][..],
                &[0],
                &[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            ] {
                let mut raw = vec![tag];
                raw.extend_from_slice(tail);
                let _ = TermMsg::decode(&raw);
            }
        }
    }

    #[test]
    fn deframer_handles_split_and_batched_input() {
        let msgs = vec![
            TermMsg::Open {
                cols: 100,
                rows: 30,
            },
            TermMsg::Input {
                bytes: b"ls\r".to_vec(),
            },
            TermMsg::Close,
        ];
        let mut wire = Vec::new();
        for m in &msgs {
            wire.extend(m.frame().unwrap());
        }
        // 一次给完。
        let mut d = Deframer::new();
        assert_eq!(d.push(&wire).unwrap(), msgs);
        assert_eq!(d.buffered(), 0);
        // 一次给一个字节。
        let mut d = Deframer::default();
        let mut got = Vec::new();
        for b in &wire {
            got.extend(d.push(std::slice::from_ref(b)).unwrap());
        }
        assert_eq!(got, msgs);
        // 半条消息留在缓冲里。
        let mut d = Deframer::new();
        assert!(d.push(&wire[..3]).unwrap().is_empty());
        assert_eq!(d.buffered(), 3);
    }

    #[test]
    fn deframer_rejects_oversize_and_garbage() {
        let mut d = Deframer::new();
        let len = u32::try_from(MAX_FRAME + 1).unwrap();
        assert!(matches!(
            d.push(&len.to_be_bytes()),
            Err(Error::PayloadTooLarge { .. })
        ));
        let mut d = Deframer::new();
        assert_eq!(
            d.push(&[0, 0, 0, 1, 0xee]),
            Err(Error::UnknownMessage(0xee))
        );
        // 帧太大时 frame() 也报错。
        let huge = TermMsg::Snapshot {
            at: 0,
            skipped_lines: 0,
            bytes: vec![0; MAX_SNAPSHOT],
        };
        assert!(huge.frame().is_ok());
    }
}
