//! 文件传输协议（不做 IO）。
//!
//! 消息跑在一条可靠有序的流上，每条消息前面有 4 字节长度。流程：
//!
//! 1. 发送方发 [`FileMsg::Offer`]，列出要传的文件。
//! 2. 接收方回 [`FileMsg::Answer`]：每个文件接收、跳过、拒绝，或者“目标已存在”
//!    （[`Decision::Exists`]，双方都有 [`crate::proto::Caps::FILE_CONFLICT`] 时才会出现）。
//!    接收的文件带上已有多少字节，以及这些字节的哈希。
//! 3. 有“已存在”的文件时，发送方（有用户的一边）问用户后发 [`FileMsg::Resolve`]，
//!    接收方再发一次最终的 `Answer`（里面不再有 `Exists`）。
//! 4. 发送方逐个文件发 `Start`、若干 `Data`、`End`（带整个文件的哈希）。
//!    已有部分的哈希与源文件一致时从断点续传，否则从头传。
//! 5. 接收方校验整个文件的哈希，回 [`FileMsg::Result`]。
//!
//! 任何时候用户都可以取消：发 [`FileMsg::Cancel`]，两边立刻停，接收方删掉正在写的 `.part`。
//! 连接断了或出错（`Abort`）则保留 `.part`，下次续传。
//!
//! 同名文件**绝不静默覆盖**：要么用户选了“替换”，要么两个都留（`名字 (2).扩展名`）。
//! 对端是老版本（没有 `FILE_CONFLICT`）时，线上的字节和以前完全一样，接收方自己选“两个都留”。
//!
//! 磁盘读写通过 [`Store`] 抽象：测试用内存实现，真实程序用文件系统实现。
//! 接收方只认相对路径，任何可能逃出目标目录的路径都会被拒绝。

use std::collections::{BTreeMap, BTreeSet};

use crate::proto::PeerOs;
use crate::wire::{Reader, Writer};
use crate::Error;

/// 单个数据块的最大长度。
pub const MAX_CHUNK: usize = 64 * 1024;
/// 一次传输最多包含的文件数。
pub const MAX_FILES: usize = 4096;
/// 相对路径的最大长度（字节）。
pub const MAX_PATH_LEN: usize = 1024;
/// 一条消息的最大长度。
pub const MAX_FRAME: usize = 2 * 1024 * 1024;
/// 中止原因的最大长度（老版本只认这么长）。
pub const MAX_REASON_LEN: usize = 200;
/// 双方都有 `FILE_CONFLICT` 时中止原因的最大长度（约 330 个汉字）。
pub const MAX_REASON_LEN_LONG: usize = 1000;
/// `名字 (n)` 最多试到几，再多就放弃（说明目录里有上千个同名文件）。
const MAX_KEEP_BOTH_TRIES: u32 = 1000;

/// 文件内容的哈希（BLAKE3）。
pub type Hash = [u8; 32];

/// 把原因截到不超过 `limit` 字节：超过时在字符边界处截断，末尾加“…”。永远不会编码失败。
#[must_use]
pub fn fit_reason(reason: &str, limit: usize) -> String {
    if reason.len() <= limit {
        return reason.to_owned();
    }
    const ELLIPSIS: &str = "…";
    let budget = limit.saturating_sub(ELLIPSIS.len());
    let mut end = 0;
    for (i, c) in reason.char_indices() {
        let next = i.saturating_add(c.len_utf8());
        if next > budget {
            break;
        }
        end = next;
    }
    let mut out = reason.get(..end).unwrap_or_default().to_owned();
    out.push_str(ELLIPSIS);
    out
}

/// 把传输中的错误写成给用户看的话：原因加办法（表见 `docs/research/F1-file-errors.md`）。
/// 发给对端的 `Abort` 和界面显示的都用它。
#[must_use]
pub fn explain(e: &Error) -> String {
    match e {
        Error::UnsafePath(path) => format!(
            "对方给出的文件路径不安全（含 ..、绝对路径、反斜杠或控制字符）：{path}。传输已中止，没有写入任何文件。请把两边的 PeerDesk 都升级到最新版再试。"
        ),
        Error::Storage(why) => format!("读写文件失败：{why}。检查磁盘空间和文件权限后重试；已传的部分会保留，重试会从断点继续。"),
        Error::Inconsistent("源文件在传输过程中被修改") => "源文件在传输过程中被修改或被删除。等文件不再变化后重新传。".to_owned(),
        Error::TooManyItems { len, max } => format!(
            "一次传的文件太多：{len} 个，上限 {max} 个。分成几次传，或者先打成压缩包。"
        ),
        Error::Truncated { .. }
        | Error::TrailingBytes(_)
        | Error::BadMagic(_)
        | Error::UnsupportedVersion(_)
        | Error::UnknownChannel(_)
        | Error::UnknownMessage(_)
        | Error::UnknownSuite(_)
        | Error::UnknownReason(_)
        | Error::PayloadTooLarge { .. }
        | Error::StringTooLong { .. }
        | Error::BadUtf8
        | Error::InvalidFragment { .. }
        | Error::Inconsistent(_)
        | Error::InvalidArgument(_)
        | Error::KeyLength { .. }
        | Error::SealFailed
        | Error::OpenFailed
        | Error::NoCommonSuite
        | Error::EmptyPolicy
        | Error::UnknownSuiteName(_)
        | Error::UnexpectedMessage { .. }
        | Error::Config(_) => format!(
            "文件传输出错：{e}。重试一次；反复出现请升级两边的 PeerDesk，并把日志发给我们。"
        ),
    }
}

/// 对端能收多长的中止原因。
#[must_use]
pub const fn reason_limit(new_peer: bool) -> usize {
    if new_peer {
        MAX_REASON_LEN_LONG
    } else {
        MAX_REASON_LEN
    }
}

/// 检查相对路径是否安全：所有地方都要查，发送方和接收方都不能省。
///
/// 拒绝：空路径、过长、绝对路径、`.` 和 `..`、空的一段、反斜杠、控制字符。
/// 名字能不能在目标系统上建出来（冒号、保留名……）是另一回事，见 [`check_name_for`]。
pub fn check_path_safe(path: &str) -> Result<(), Error> {
    let bad = || Error::UnsafePath(path.to_owned());
    if path.is_empty() || path.len() > MAX_PATH_LEN {
        return Err(bad());
    }
    if path.chars().any(|c| c == '\\' || c.is_control()) {
        return Err(bad());
    }
    if path
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(bad());
    }
    Ok(())
}

/// 名字放不进目标系统的原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameProblem {
    /// 含有目标系统不允许的字符。
    Char(char),
    /// 以点或空格结尾（Windows 会悄悄去掉，名字就变了）。
    Trailing(char),
    /// Windows 的保留设备名（CON、NUL、COM1……）。
    Reserved(String),
    /// 一段名字太长。
    TooLong,
}

impl NameProblem {
    /// 给用户看的话：原因加办法。`os` 是放不下这个名字的系统。
    #[must_use]
    pub fn describe(&self, path: &str, os: PeerOs) -> String {
        let target = match os {
            PeerOs::Windows => "目标是 Windows",
            PeerOs::Mac => "目标是 macOS",
            PeerOs::Linux => "目标是 Linux",
            PeerOs::Unknown => "对方的系统",
        };
        match self {
            NameProblem::Char(c) => {
                let what = match c {
                    ':' => "冒号".to_owned(),
                    '<' => "小于号".to_owned(),
                    '>' => "大于号".to_owned(),
                    '"' => "双引号".to_owned(),
                    '|' => "竖线".to_owned(),
                    '?' => "问号".to_owned(),
                    '*' => "星号".to_owned(),
                    other => format!("字符“{other}”"),
                };
                format!("{target}，文件名不能有{what}：{path}。改名后再传。")
            }
            NameProblem::Trailing(c) => {
                let what = if *c == ' ' { "空格" } else { "点" };
                format!("{target}，文件名不能以{what}结尾：{path}。去掉结尾的{what}后再传。")
            }
            NameProblem::Reserved(name) => {
                format!("{target}，{name} 是系统保留的设备名，不能当文件名：{path}。改名后再传。")
            }
            NameProblem::TooLong => {
                format!("{target}，文件名太长（单个名字不能超过 255）：{path}。缩短后再传。")
            }
        }
    }
}

/// Windows 对一段名字的限制。`all_chars` 为假时只查冒号（老版本的检查）。
fn windows_problem(part: &str, all_chars: bool) -> Option<NameProblem> {
    let forbidden: &[char] = if all_chars {
        &['<', '>', ':', '"', '|', '?', '*']
    } else {
        &[':']
    };
    if let Some(c) = part.chars().find(|c| forbidden.contains(c)) {
        return Some(NameProblem::Char(c));
    }
    if let Some(c) = part.chars().last().filter(|c| *c == ' ' || *c == '.') {
        return Some(NameProblem::Trailing(c));
    }
    let stem = part.split('.').next().unwrap_or(part).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit() && c != '0'));
    if reserved {
        return Some(NameProblem::Reserved(stem));
    }
    if all_chars && part.encode_utf16().count() > 255 {
        return Some(NameProblem::TooLong);
    }
    None
}

/// 名字能不能在 `os` 上建出来。路径要先通过 [`check_path_safe`]。
///
/// Windows：`<>:"|?*`、结尾的点和空格、保留设备名、单段超过 255。
/// macOS 和 Linux：只限制单段不超过 255 字节（冒号、问号在它们的文件系统里都是合法的名字）。
/// 系统不明（老版本）时按 Windows 查：宁可多拒绝一个，也不让对方写出错的名字。
pub fn check_name_for(os: PeerOs, path: &str) -> Result<(), NameProblem> {
    for part in path.split('/') {
        let problem = match os {
            PeerOs::Mac | PeerOs::Linux => (part.len() > 255).then_some(NameProblem::TooLong),
            PeerOs::Windows | PeerOs::Unknown => windows_problem(part, true),
        };
        if let Some(problem) = problem {
            return Err(problem);
        }
    }
    Ok(())
}

/// 老版本的检查：安全检查加 Windows 的一部分限制（冒号、结尾的点和空格、保留名）。
/// 对端没有 `FILE_CONFLICT` 时用它：老版本的两端都按这个检查，不合格的整个传输失败，
/// 所以新版本在发出去之前就先把这样的文件挑出来。
pub fn check_path(path: &str) -> Result<(), Error> {
    check_path_safe(path)?;
    if path
        .split('/')
        .any(|part| windows_problem(part, false).is_some())
    {
        return Err(Error::UnsafePath(path.to_owned()));
    }
    Ok(())
}

/// 一个待传文件的描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMeta {
    /// 相对路径，用 `/` 分隔。
    pub path: String,
    /// 大小（字节）。
    pub size: u64,
    /// 修改时间（Unix 秒）。
    pub mtime: u64,
}

/// 一个文件的大小和修改时间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStat {
    /// 大小（字节）。
    pub size: u64,
    /// 修改时间（Unix 秒）。
    pub mtime: u64,
}

/// 接收方拒绝一个文件的原因。线上是一个字节，不认识的编号按 `Other` 处理（向前兼容）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefuseReason {
    /// 接收方的系统放不下这个名字。
    BadName,
    /// 目标位置上是文件夹或别的非普通文件。
    InTheWay,
    /// 目标路径上有符号链接（不跟随，免得写到接收目录之外）。
    Symlink,
    /// 没有权限。
    NoPermission,
    /// 其他原因。
    Other,
}

impl RefuseReason {
    /// 线上编号。
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            RefuseReason::BadName => 1,
            RefuseReason::InTheWay => 2,
            RefuseReason::Symlink => 3,
            RefuseReason::NoPermission => 4,
            RefuseReason::Other => 5,
        }
    }

    /// 从线上编号还原；不认识的当作 `Other`。
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            1 => RefuseReason::BadName,
            2 => RefuseReason::InTheWay,
            3 => RefuseReason::Symlink,
            4 => RefuseReason::NoPermission,
            _ => RefuseReason::Other,
        }
    }

    /// 给用户看的话：原因加办法。`os` 是接收方的系统（不知道时用 `Unknown`）。
    #[must_use]
    pub fn describe(self, path: &str, os: PeerOs) -> String {
        match self {
            RefuseReason::BadName => check_name_for(os, path).err().map_or_else(
                || format!("对方的系统放不下这个文件名：{path}。改名后再传。"),
                |problem| problem.describe(path, os),
            ),
            RefuseReason::InTheWay => format!(
                "目标位置已经有同名的文件夹（或不是普通文件）：{path}。先在对方那里改名或删掉它，或者换个目标文件夹。"
            ),
            RefuseReason::Symlink => format!(
                "目标路径上有符号链接，为了安全不会跟随它：{path}。把链接换成真正的文件夹，或者换个目标文件夹。"
            ),
            RefuseReason::NoPermission => format!(
                "没有权限写入：{path}。换一个有写权限的文件夹，或者改这个文件夹的权限。"
            ),
            RefuseReason::Other => {
                format!("对方没能接收：{path}。看对方的日志，或者换个位置重试。")
            }
        }
    }
}

/// 目标位置已有同名文件时用户的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// 替换已有的文件。
    Replace,
    /// 不传这个文件，保留已有的。
    Skip,
    /// 两个都留：新文件改名为 `名字 (2).扩展名`。
    KeepBoth,
}

impl Choice {
    const fn code(self) -> u8 {
        match self {
            Choice::Replace => 0,
            Choice::Skip => 1,
            Choice::KeepBoth => 2,
        }
    }

    const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Choice::Replace),
            1 => Some(Choice::Skip),
            2 => Some(Choice::KeepBoth),
            _ => None,
        }
    }
}

/// 一个待解决的冲突：两边各有一个同名文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// 在 Offer 里的序号。
    pub index: usize,
    /// 相对路径。
    pub path: String,
    /// 发送方的文件（要传的那个）。
    pub sender: FileStat,
    /// 接收方已有的文件。
    pub receiver: FileStat,
}

/// 接收方对一个文件的答复。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// 不需要这个文件。
    Skip,
    /// 接收。`offset` 是已有的字节数，`prefix_hash` 是这些字节的哈希。
    Accept {
        /// 已有的字节数。
        offset: u64,
        /// 已有字节的哈希。
        prefix_hash: Hash,
    },
    /// 目标位置已经有这个文件（普通文件）。发送方要用 [`FileMsg::Resolve`] 回答怎么办。
    /// 只有双方都有 `FILE_CONFLICT` 时才会发。
    Exists {
        /// 已有文件的大小。
        size: u64,
        /// 已有文件的修改时间（Unix 秒）。
        mtime: u64,
    },
    /// 拒绝这个文件，其他文件不受影响。只有双方都有 `FILE_CONFLICT` 时才会发。
    Refuse {
        /// 原因。
        reason: RefuseReason,
    },
}

/// 文件传输消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileMsg {
    /// 发送方：要传这些文件。
    Offer {
        /// 文件列表。
        files: Vec<FileMeta>,
    },
    /// 接收方：对每个文件的答复，顺序与 Offer 一致。含 `Exists` 的不是最终答复。
    Answer {
        /// 答复列表。
        decisions: Vec<Decision>,
    },
    /// 发送方：开始传第 `index` 个文件，从 `offset` 开始。
    Start {
        /// 文件序号。
        index: u32,
        /// 起始偏移。
        offset: u64,
    },
    /// 发送方：紧接上一块的数据。
    Data {
        /// 文件序号。
        index: u32,
        /// 数据。
        data: Vec<u8>,
    },
    /// 发送方：这个文件发完了。
    End {
        /// 文件序号。
        index: u32,
        /// 整个文件的哈希。
        hash: Hash,
    },
    /// 接收方：这个文件校验通过或失败。
    Result {
        /// 文件序号。
        index: u32,
        /// 是否成功。
        ok: bool,
    },
    /// 任一方：中止整个传输（出错）。接收方保留 `.part` 以便续传。
    Abort {
        /// 原因。
        reason: String,
    },
    /// 发送方：对每个 `Exists` 的文件怎么办，顺序与 `Answer` 里的 `Exists` 一致。
    Resolve {
        /// 选择。
        choices: Vec<Choice>,
    },
    /// 任一方：用户取消。两边都停；接收方删掉正在写的 `.part`，传完的文件留着。
    Cancel,
    /// 接收方：第 `index` 个文件因为“两个都留”改了名，最终存成 `path`。
    Renamed {
        /// 文件序号。
        index: u32,
        /// 最终的相对路径。
        path: String,
    },
    /// 发送方：扫描时跳过了这些文件（路径加原因编号），在 `Offer` 之前发，让对面的用户知道少了什么。
    /// 只发给有 `FILE_CONFLICT` 的对端。原因编号见 `peerdesk_net::fs_store::SkipReason`。
    Skipped {
        /// （路径，原因编号）。
        items: Vec<(String, u8)>,
    },
}

impl FileMsg {
    /// 消息名。
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            FileMsg::Offer { .. } => "Offer",
            FileMsg::Answer { .. } => "Answer",
            FileMsg::Start { .. } => "Start",
            FileMsg::Data { .. } => "Data",
            FileMsg::End { .. } => "End",
            FileMsg::Result { .. } => "Result",
            FileMsg::Abort { .. } => "Abort",
            FileMsg::Resolve { .. } => "Resolve",
            FileMsg::Cancel => "Cancel",
            FileMsg::Renamed { .. } => "Renamed",
            FileMsg::Skipped { .. } => "Skipped",
        }
    }

    /// 编码（不含长度前缀）。
    ///
    /// `Abort` 的原因不超过 200 字节时用老格式（tag 7，老版本也认）；更长的用 tag 11（最多 1000 字节），
    /// 只能发给有 `FILE_CONFLICT` 的对端，调用方用 [`reason_limit`] 控制长度。超过 1000 字节的在字符边界截断，不报错。
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let count = |len: usize| {
            u16::try_from(len)
                .ok()
                .filter(|c| usize::from(*c) <= MAX_FILES)
                .ok_or(Error::TooManyItems {
                    len,
                    max: MAX_FILES,
                })
        };
        let mut w = Writer::new();
        match self {
            FileMsg::Offer { files } => {
                w.u8(1).u16(count(files.len())?);
                for file in files {
                    w.string16(&file.path, MAX_PATH_LEN)?;
                    w.u64(file.size).u64(file.mtime);
                }
            }
            FileMsg::Answer { decisions } => {
                w.u8(2).u16(count(decisions.len())?);
                for decision in decisions {
                    match decision {
                        Decision::Skip => {
                            w.u8(0);
                        }
                        Decision::Accept {
                            offset,
                            prefix_hash,
                        } => {
                            w.u8(1).u64(*offset).bytes(prefix_hash);
                        }
                        Decision::Exists { size, mtime } => {
                            w.u8(2).u64(*size).u64(*mtime);
                        }
                        Decision::Refuse { reason } => {
                            w.u8(3).u8(reason.code());
                        }
                    }
                }
            }
            FileMsg::Start { index, offset } => {
                w.u8(3).u32(*index).u64(*offset);
            }
            FileMsg::Data { index, data } => {
                if data.len() > MAX_CHUNK {
                    return Err(Error::PayloadTooLarge {
                        len: data.len(),
                        max: MAX_CHUNK,
                    });
                }
                w.u8(4).u32(*index).bytes(data);
            }
            FileMsg::End { index, hash } => {
                w.u8(5).u32(*index).bytes(hash);
            }
            FileMsg::Result { index, ok } => {
                w.u8(6).u32(*index).u8(u8::from(*ok));
            }
            FileMsg::Abort { reason } => {
                if reason.len() <= MAX_REASON_LEN {
                    w.u8(7);
                    w.string(reason, MAX_REASON_LEN)?;
                } else {
                    w.u8(11);
                    w.string16(
                        &fit_reason(reason, MAX_REASON_LEN_LONG),
                        MAX_REASON_LEN_LONG,
                    )?;
                }
            }
            FileMsg::Resolve { choices } => {
                w.u8(8).u16(count(choices.len())?);
                for choice in choices {
                    w.u8(choice.code());
                }
            }
            FileMsg::Cancel => {
                w.u8(9);
            }
            FileMsg::Renamed { index, path } => {
                w.u8(10).u32(*index);
                w.string16(path, MAX_PATH_LEN)?;
            }
            FileMsg::Skipped { items } => {
                w.u8(12).u16(count(items.len())?);
                for (path, code) in items {
                    w.string16(path, MAX_PATH_LEN)?.u8(*code);
                }
            }
        }
        Ok(w.into_vec())
    }

    /// 解码（不含长度前缀）。
    pub fn decode(buf: &[u8]) -> Result<Self, Error> {
        fn hash(r: &mut Reader<'_>) -> Result<Hash, Error> {
            let mut out = [0u8; 32];
            out.copy_from_slice(r.take(32)?);
            Ok(out)
        }
        fn count(r: &mut Reader<'_>) -> Result<usize, Error> {
            let len = usize::from(r.u16()?);
            if len > MAX_FILES {
                return Err(Error::TooManyItems {
                    len,
                    max: MAX_FILES,
                });
            }
            Ok(len)
        }
        let mut r = Reader::new(buf);
        let msg = match r.u8()? {
            1 => {
                let n = count(&mut r)?;
                let mut files = Vec::with_capacity(n.min(256));
                for _ in 0..n {
                    files.push(FileMeta {
                        path: r.string16(MAX_PATH_LEN)?,
                        size: r.u64()?,
                        mtime: r.u64()?,
                    });
                }
                FileMsg::Offer { files }
            }
            2 => {
                let n = count(&mut r)?;
                let mut decisions = Vec::with_capacity(n.min(256));
                for _ in 0..n {
                    decisions.push(match r.u8()? {
                        0 => Decision::Skip,
                        1 => Decision::Accept {
                            offset: r.u64()?,
                            prefix_hash: hash(&mut r)?,
                        },
                        2 => Decision::Exists {
                            size: r.u64()?,
                            mtime: r.u64()?,
                        },
                        3 => Decision::Refuse {
                            reason: RefuseReason::from_code(r.u8()?),
                        },
                        other => return Err(Error::UnknownMessage(other)),
                    });
                }
                FileMsg::Answer { decisions }
            }
            3 => FileMsg::Start {
                index: r.u32()?,
                offset: r.u64()?,
            },
            4 => {
                let index = r.u32()?;
                let data = r.rest();
                if data.len() > MAX_CHUNK {
                    return Err(Error::PayloadTooLarge {
                        len: data.len(),
                        max: MAX_CHUNK,
                    });
                }
                return Ok(FileMsg::Data {
                    index,
                    data: data.to_vec(),
                });
            }
            5 => FileMsg::End {
                index: r.u32()?,
                hash: hash(&mut r)?,
            },
            6 => FileMsg::Result {
                index: r.u32()?,
                ok: match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(Error::Inconsistent("结果标志只能是 0 或 1")),
                },
            },
            7 => FileMsg::Abort {
                reason: r.string(MAX_REASON_LEN)?,
            },
            8 => {
                let n = count(&mut r)?;
                let mut choices = Vec::with_capacity(n.min(256));
                for _ in 0..n {
                    choices.push(
                        Choice::from_code(r.u8()?)
                            .ok_or(Error::Inconsistent("不认识的冲突选择"))?,
                    );
                }
                FileMsg::Resolve { choices }
            }
            9 => FileMsg::Cancel,
            10 => FileMsg::Renamed {
                index: r.u32()?,
                path: r.string16(MAX_PATH_LEN)?,
            },
            11 => FileMsg::Abort {
                reason: r.string16(MAX_REASON_LEN_LONG)?,
            },
            12 => {
                let n = count(&mut r)?;
                let mut items = Vec::with_capacity(n.min(256));
                for _ in 0..n {
                    items.push((r.string16(MAX_PATH_LEN)?, r.u8()?));
                }
                FileMsg::Skipped { items }
            }
            other => return Err(Error::UnknownMessage(other)),
        };
        r.finish()?;
        Ok(msg)
    }

    /// 编码并加上 4 字节长度前缀，可直接写入流。
    pub fn frame(&self) -> Result<Vec<u8>, Error> {
        let body = self.encode()?;
        let len = u32::try_from(body.len())
            .ok()
            .filter(|l| usize::try_from(*l).is_ok_and(|l| l <= MAX_FRAME))
            .ok_or(Error::PayloadTooLarge {
                len: body.len(),
                max: MAX_FRAME,
            })?;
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

    /// 放入新读到的字节，取出所有完整的消息。
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<FileMsg>, Error> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let mut r = Reader::new(&self.buf);
            let Ok(len) = r.u32() else { break };
            let len = usize::try_from(len).unwrap_or(usize::MAX);
            if len > MAX_FRAME {
                return Err(Error::PayloadTooLarge {
                    len,
                    max: MAX_FRAME,
                });
            }
            let Ok(body) = r.take(len) else { break };
            out.push(FileMsg::decode(body)?);
            self.buf.drain(..len.saturating_add(4));
        }
        Ok(out)
    }
}

/// 接收方答复前先看一眼目标位置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// 什么都没有，可以写。
    Free,
    /// 已经有一个普通文件。
    Exists(FileStat),
    /// 这个位置不能写（文件夹挡着、路径上有符号链接、没有权限……）。
    Refuse(RefuseReason),
}

/// 存储抽象。路径都是已经通过 [`check_path_safe`] 的相对路径。
pub trait Store {
    /// 读源文件的一段（发送方用）。返回的长度可以小于 `len`，表示文件到头了。
    fn read(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error>;
    /// 查看目标位置（接收方用）：空着、已有普通文件，还是不能写。不创建任何东西。
    fn probe(&mut self, path: &str) -> Result<Probe, Error>;
    /// 未完成的接收文件现在有多长；不存在时返回 0（接收方用）。
    fn partial_len(&mut self, path: &str) -> Result<u64, Error>;
    /// 读未完成的接收文件的一段（接收方用）。
    fn read_partial(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error>;
    /// 在未完成的接收文件的 `offset` 处写入。
    fn write(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), Error>;
    /// 把未完成的接收文件截断到 `len`。
    fn truncate(&mut self, path: &str, len: u64) -> Result<(), Error>;
    /// 删掉未完成的接收文件（用户取消时）；本来就没有也算成功。
    fn discard_partial(&mut self, path: &str) -> Result<(), Error>;
    /// 接收完成：把未完成的文件变成正式文件，并设置修改时间。
    /// `replace` 为假时目标位置必须是空的（用户没同意覆盖）：此时目标已经有文件就报错，不覆盖。
    fn finish(&mut self, path: &str, mtime: u64, replace: bool) -> Result<(), Error>;
}

/// 内存里的存储，用于测试和仿真。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemStore {
    /// 源文件。
    pub sources: BTreeMap<String, Vec<u8>>,
    /// 未完成的接收文件。
    pub partials: BTreeMap<String, Vec<u8>>,
    /// 已完成的接收文件及其修改时间。
    pub finished: BTreeMap<String, (Vec<u8>, u64)>,
    /// 写不了的位置及原因（模拟文件夹挡路、符号链接等）。
    pub blocked: BTreeMap<String, RefuseReason>,
}

fn slice(data: &[u8], offset: u64, len: usize) -> Vec<u8> {
    let start = usize::try_from(offset)
        .unwrap_or(usize::MAX)
        .min(data.len());
    let end = start.saturating_add(len).min(data.len());
    data.get(start..end).map(<[u8]>::to_vec).unwrap_or_default()
}

impl Store for MemStore {
    fn read(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        self.sources
            .get(path)
            .map(|data| slice(data, offset, len))
            .ok_or_else(|| Error::Storage(format!("源文件不存在：{path}")))
    }

    fn probe(&mut self, path: &str) -> Result<Probe, Error> {
        if let Some(reason) = self.blocked.get(path) {
            return Ok(Probe::Refuse(*reason));
        }
        Ok(self
            .finished
            .get(path)
            .map_or(Probe::Free, |(data, mtime)| {
                Probe::Exists(FileStat {
                    size: u64::try_from(data.len()).unwrap_or(u64::MAX),
                    mtime: *mtime,
                })
            }))
    }

    fn partial_len(&mut self, path: &str) -> Result<u64, Error> {
        Ok(self
            .partials
            .get(path)
            .map_or(0, |d| u64::try_from(d.len()).unwrap_or(u64::MAX)))
    }

    fn read_partial(&mut self, path: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        Ok(self
            .partials
            .get(path)
            .map(|data| slice(data, offset, len))
            .unwrap_or_default())
    }

    fn write(&mut self, path: &str, offset: u64, data: &[u8]) -> Result<(), Error> {
        let file = self.partials.entry(path.to_owned()).or_default();
        if u64::try_from(file.len()).unwrap_or(u64::MAX) != offset {
            return Err(Error::Storage(format!("写入位置不连续：{path}")));
        }
        file.extend_from_slice(data);
        Ok(())
    }

    fn truncate(&mut self, path: &str, len: u64) -> Result<(), Error> {
        let file = self.partials.entry(path.to_owned()).or_default();
        file.truncate(usize::try_from(len).unwrap_or(usize::MAX));
        Ok(())
    }

    fn discard_partial(&mut self, path: &str) -> Result<(), Error> {
        self.partials.remove(path);
        Ok(())
    }

    fn finish(&mut self, path: &str, mtime: u64, replace: bool) -> Result<(), Error> {
        if !replace && self.finished.contains_key(path) {
            return Err(Error::Storage(format!(
                "目标已经有文件，没有得到覆盖许可：{path}"
            )));
        }
        let data = self.partials.remove(path).unwrap_or_default();
        self.finished.insert(path.to_owned(), (data, mtime));
        Ok(())
    }
}

/// 一个文件的传输结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// 已送达并通过校验。
    Done,
    /// 接收方不需要（用户选了“跳过”）。
    Skipped,
    /// 校验失败。
    Failed,
    /// 接收方拒绝了这个文件（其他文件照常传）。
    Refused(RefuseReason),
    /// 用户取消了传输，这个文件没传完。
    Cancelled,
    /// 发送前就挑出来没发的（名字不能发、符号链接等）。网络层填。
    NotSent,
}

const fn unexpected(state: &'static str, msg: &FileMsg) -> Error {
    Error::UnexpectedMessage {
        state,
        msg: msg.name(),
    }
}

fn hash_prefix(
    mut read: impl FnMut(u64, usize) -> Result<Vec<u8>, Error>,
    len: u64,
) -> Result<Option<blake3::Hasher>, Error> {
    let mut hasher = blake3::Hasher::new();
    let mut offset = 0u64;
    while offset < len {
        let want = usize::try_from(len.saturating_sub(offset))
            .unwrap_or(usize::MAX)
            .min(MAX_CHUNK);
        let chunk = read(offset, want)?;
        if chunk.is_empty() {
            // 文件比声称的短。
            return Ok(None);
        }
        hasher.update(&chunk);
        offset = offset.saturating_add(u64::try_from(chunk.len()).unwrap_or(u64::MAX));
    }
    Ok(Some(hasher))
}

/// 把 `path` 的文件名改成 `名字 (n).扩展名`（只改文件名，目录不动）。
/// 和 Windows、macOS 的写法一致：`a.txt` → `a (2).txt`；没有扩展名的 `a` → `a (2)`；
/// 以点开头的 `.bashrc` 当作没有扩展名；`a.tar.gz` → `a.tar (2).gz`。
#[must_use]
pub fn keep_both_name(path: &str, n: u32) -> String {
    let (dir, file) = path.rsplit_once('/').map_or(("", path), |(d, f)| (d, f));
    let split = file.rfind('.').filter(|i| *i > 0).unwrap_or(file.len());
    let (stem, ext) = file.split_at(split);
    let renamed = format!("{stem} ({n}){ext}");
    if dir.is_empty() {
        renamed
    } else {
        format!("{dir}/{renamed}")
    }
}

/// 找一个不和任何东西冲突的“两个都留”的名字：目标位置没有文件、没有 `.part`、
/// 也不是这次传输里别的文件要用的名字。
fn pick_keep_both(
    store: &mut dyn Store,
    path: &str,
    taken: &BTreeSet<String>,
    fold: bool,
) -> Result<Option<String>, Error> {
    for n in 2..=MAX_KEEP_BOTH_TRIES.saturating_add(1) {
        let candidate = keep_both_name(path, n);
        if taken.contains(&name_key(&candidate, fold)) {
            continue;
        }
        if store.probe(&candidate)? == Probe::Free
            && store.partial_len(&candidate).is_ok_and(|l| l == 0)
        {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// 判断两个路径是不是同一个名字用的键：不区分大小写的系统上先转小写。
fn name_key(path: &str, fold: bool) -> String {
    if fold {
        path.to_lowercase()
    } else {
        path.to_owned()
    }
}

#[derive(Debug)]
struct Sending {
    index: usize,
    offset: u64,
    started: bool,
    hasher: blake3::Hasher,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SendState {
    Idle,
    AwaitAnswer,
    /// 对方报告了“已存在”，等用户选。
    AwaitResolve,
    /// 已发 Resolve，等最终的 Answer。
    AwaitFinal,
    Sending,
    Aborted,
    Cancelled,
}

/// 发送方状态机。
#[derive(Debug)]
pub struct FileSender {
    files: Vec<FileMeta>,
    state: SendState,
    /// 对端有 `FILE_CONFLICT`：可以收到 `Exists`、`Refuse`、`Renamed`。
    new_peer: bool,
    /// 每个文件的起始偏移和已算好的前缀哈希状态；`None` 表示跳过。
    plans: Vec<Option<(u64, blake3::Hasher)>>,
    current: Option<Sending>,
    next_index: usize,
    /// 用户取消那一刻，序号小于它的文件都已发完（等对方的结果）。
    sealed: usize,
    outcomes: Vec<Option<Outcome>>,
    bytes_sent: u64,
    conflicts: Vec<Conflict>,
    saved_as: Vec<Option<String>>,
    abort_reason: Option<String>,
}

impl FileSender {
    /// 创建（对端是老版本）：路径按老规则严格检查，不会出现冲突、拒绝和改名。
    pub fn new(files: Vec<FileMeta>) -> Result<Self, Error> {
        Self::with_peer(files, false)
    }

    /// 创建。`new_peer` 为真表示对端有 `FILE_CONFLICT`：只做安全检查，名字合不合对方的系统由对方逐个文件判断。
    pub fn with_peer(files: Vec<FileMeta>, new_peer: bool) -> Result<Self, Error> {
        if files.len() > MAX_FILES {
            return Err(Error::TooManyItems {
                len: files.len(),
                max: MAX_FILES,
            });
        }
        for file in &files {
            if new_peer {
                check_path_safe(&file.path)?;
            } else {
                check_path(&file.path)?;
            }
        }
        let n = files.len();
        Ok(Self {
            files,
            state: SendState::Idle,
            new_peer,
            plans: Vec::new(),
            current: None,
            next_index: 0,
            sealed: 0,
            outcomes: vec![None; n],
            bytes_sent: 0,
            conflicts: Vec::new(),
            saved_as: vec![None; n],
            abort_reason: None,
        })
    }

    /// 生成 Offer。只能调用一次。
    pub fn offer(&mut self) -> Result<FileMsg, Error> {
        match self.state {
            SendState::Idle => {
                self.state = SendState::AwaitAnswer;
                Ok(FileMsg::Offer {
                    files: self.files.clone(),
                })
            }
            SendState::AwaitAnswer
            | SendState::AwaitResolve
            | SendState::AwaitFinal
            | SendState::Sending
            | SendState::Aborted
            | SendState::Cancelled => Err(Error::Inconsistent("Offer 只能发送一次")),
        }
    }

    /// 对方报告了“目标已存在”、正等用户决定的那些文件；没有待决定的返回 `None`。
    /// 用户选好后调用 [`FileSender::resolve`]。
    #[must_use]
    pub fn conflicts(&self) -> Option<&[Conflict]> {
        (self.state == SendState::AwaitResolve).then_some(self.conflicts.as_slice())
    }

    /// 用户的选择（每个冲突一个，顺序同 [`FileSender::conflicts`]）。返回要发给对方的 `Resolve`。
    pub fn resolve(&mut self, choices: Vec<Choice>) -> Result<FileMsg, Error> {
        if self.state != SendState::AwaitResolve {
            return Err(Error::Inconsistent("现在没有待解决的冲突"));
        }
        if choices.len() != self.conflicts.len() {
            return Err(Error::InvalidArgument("选择的数量和冲突的数量不一致"));
        }
        self.state = SendState::AwaitFinal;
        Ok(FileMsg::Resolve { choices })
    }

    /// 用户取消：之后不再发数据。返回要发给对方的 `Cancel`。
    pub fn cancel(&mut self) -> FileMsg {
        // 正在发的那个文件没发完，不算；之前的都已发完，结果还在路上
        self.sealed = self.current.as_ref().map_or(self.next_index, |c| c.index);
        self.state = SendState::Cancelled;
        self.current = None;
        FileMsg::Cancel
    }

    /// 取消时已经发完、但对方的结果还没回来的文件是否还有。
    /// 对方照常收完它们（取消只删正在写的那个），结果会排在对方的 `Cancel` 前面送回。
    #[must_use]
    pub fn results_pending(&self) -> bool {
        self.state == SendState::Cancelled
            && self.outcomes.iter().take(self.sealed).any(Option::is_none)
    }

    /// 处理接收方发来的消息。
    pub fn on_msg(&mut self, msg: &FileMsg, store: &mut dyn Store) -> Result<(), Error> {
        match msg {
            FileMsg::Answer { decisions } => {
                if !matches!(self.state, SendState::AwaitAnswer | SendState::AwaitFinal) {
                    return Err(unexpected("发送方", msg));
                }
                if decisions.len() != self.files.len() {
                    return Err(Error::Inconsistent("答复数量与文件数量不一致"));
                }
                if decisions
                    .iter()
                    .any(|d| matches!(d, Decision::Exists { .. }))
                {
                    if !self.new_peer || self.state == SendState::AwaitFinal {
                        return Err(Error::Inconsistent("答复里不该有“已存在”"));
                    }
                    self.conflicts = decisions
                        .iter()
                        .zip(&self.files)
                        .enumerate()
                        .filter_map(|(index, (decision, file))| match decision {
                            Decision::Exists { size, mtime } => Some(Conflict {
                                index,
                                path: file.path.clone(),
                                sender: FileStat {
                                    size: file.size,
                                    mtime: file.mtime,
                                },
                                receiver: FileStat {
                                    size: *size,
                                    mtime: *mtime,
                                },
                            }),
                            Decision::Skip | Decision::Accept { .. } | Decision::Refuse { .. } => {
                                None
                            }
                        })
                        .collect();
                    self.state = SendState::AwaitResolve;
                    return Ok(());
                }
                let mut plans = Vec::with_capacity(decisions.len());
                for ((decision, file), outcome) in decisions
                    .iter()
                    .zip(&self.files)
                    .zip(self.outcomes.iter_mut())
                {
                    plans.push(match decision {
                        Decision::Skip => {
                            *outcome = Some(Outcome::Skipped);
                            None
                        }
                        Decision::Refuse { reason } => {
                            *outcome = Some(Outcome::Refused(*reason));
                            None
                        }
                        Decision::Exists { .. } => None,
                        Decision::Accept {
                            offset,
                            prefix_hash,
                        } => {
                            // 只有对方已有的部分与源文件完全一致才续传，否则从头开始。
                            let resumed = if *offset > 0 && *offset <= file.size {
                                hash_prefix(|o, l| store.read(&file.path, o, l), *offset)?
                                    .filter(|h| h.finalize().as_bytes() == prefix_hash)
                            } else {
                                None
                            };
                            Some(resumed.map_or_else(
                                || (0, blake3::Hasher::new()),
                                |hasher| (*offset, hasher),
                            ))
                        }
                    });
                }
                self.plans = plans;
                self.state = SendState::Sending;
                Ok(())
            }
            FileMsg::Result { index, ok } => {
                // 取消之后到的结果（取消前已经传完的文件）照样记下
                if !matches!(self.state, SendState::Sending | SendState::Cancelled) {
                    return Err(unexpected("发送方", msg));
                }
                let slot = usize::try_from(*index)
                    .ok()
                    .and_then(|i| self.outcomes.get_mut(i))
                    .ok_or(Error::Inconsistent("结果里的文件序号越界"))?;
                *slot = Some(if *ok { Outcome::Done } else { Outcome::Failed });
                Ok(())
            }
            FileMsg::Renamed { index, path } => {
                if self.state != SendState::Sending || !self.new_peer {
                    return Err(unexpected("发送方", msg));
                }
                check_path_safe(path)?;
                let slot = usize::try_from(*index)
                    .ok()
                    .and_then(|i| self.saved_as.get_mut(i))
                    .ok_or(Error::Inconsistent("改名里的文件序号越界"))?;
                *slot = Some(path.clone());
                Ok(())
            }
            FileMsg::Abort { reason } => {
                self.state = SendState::Aborted;
                self.abort_reason = Some(reason.clone());
                Ok(())
            }
            FileMsg::Cancel => {
                self.state = SendState::Cancelled;
                self.current = None;
                Ok(())
            }
            FileMsg::Offer { .. }
            | FileMsg::Start { .. }
            | FileMsg::Data { .. }
            | FileMsg::End { .. }
            | FileMsg::Skipped { .. }
            | FileMsg::Resolve { .. } => Err(unexpected("发送方", msg)),
        }
    }

    /// 取下一条要发送的消息；暂时没有可发的返回 `None`。
    ///
    /// 由传输层在流可写时调用，所以读盘速度自然跟随网络速度。
    pub fn poll(&mut self, store: &mut dyn Store) -> Result<Option<FileMsg>, Error> {
        self.poll_at_most(store, MAX_CHUNK)
    }

    /// 同 [`FileSender::poll`]，但一条数据消息最多带 `max_chunk` 字节（按 1 到 [`MAX_CHUNK`] 算）。
    /// 限速时按速率切小（5 ms 的量），一次不往瓶颈里倒太多；接收方本来就接受不超过 [`MAX_CHUNK`] 的任何大小，
    /// 老版本也一样。
    pub fn poll_at_most(
        &mut self,
        store: &mut dyn Store,
        max_chunk: usize,
    ) -> Result<Option<FileMsg>, Error> {
        match self.state {
            SendState::Sending => {}
            SendState::Idle
            | SendState::AwaitAnswer
            | SendState::AwaitResolve
            | SendState::AwaitFinal
            | SendState::Aborted
            | SendState::Cancelled => return Ok(None),
        }
        if self.current.is_none() {
            // 找下一个要传的文件。
            while let Some(plan) = self.plans.get_mut(self.next_index) {
                let index = self.next_index;
                self.next_index = self.next_index.saturating_add(1);
                if let Some((offset, hasher)) = plan.take() {
                    self.current = Some(Sending {
                        index,
                        offset,
                        started: false,
                        hasher,
                    });
                    break;
                }
            }
        }
        let files = &self.files;
        let Some((sending, file)) = self
            .current
            .as_mut()
            .and_then(|s| files.get(s.index).map(|f| (s, f)))
        else {
            return Ok(None);
        };
        let index = u32::try_from(sending.index).unwrap_or(u32::MAX);
        if !sending.started {
            sending.started = true;
            return Ok(Some(FileMsg::Start {
                index,
                offset: sending.offset,
            }));
        }
        if sending.offset >= file.size {
            let hash = *sending.hasher.finalize().as_bytes();
            self.current = None;
            return Ok(Some(FileMsg::End { index, hash }));
        }
        let want = usize::try_from(file.size.saturating_sub(sending.offset))
            .unwrap_or(usize::MAX)
            .min(max_chunk.clamp(1, MAX_CHUNK));
        let data = store.read(&file.path, sending.offset, want)?;
        if data.len() != want {
            self.state = SendState::Aborted;
            return Err(Error::Inconsistent("源文件在传输过程中被修改"));
        }
        sending.hasher.update(&data);
        let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
        sending.offset = sending.offset.saturating_add(len);
        self.bytes_sent = self.bytes_sent.saturating_add(len);
        Ok(Some(FileMsg::Data { index, data }))
    }

    /// 每个文件的结果；还没有结果的是 `None`。
    #[must_use]
    pub fn outcomes(&self) -> &[Option<Outcome>] {
        &self.outcomes
    }

    /// 每个文件在对方那里最终的路径（只有“两个都留”改了名的才有）。
    #[must_use]
    pub fn saved_as(&self) -> &[Option<String>] {
        &self.saved_as
    }

    /// 是否所有文件都有了结果。
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.outcomes.iter().all(Option::is_some)
    }

    /// 对方已经答复完、正在传（或已传完）。
    #[must_use]
    pub const fn is_sending(&self) -> bool {
        matches!(self.state, SendState::Sending)
    }

    /// 还没结束：没出错、没取消。用户取消时只有这样的状态才需要告诉对方。
    #[must_use]
    pub const fn is_sending_or_waiting(&self) -> bool {
        !matches!(
            self.state,
            SendState::Aborted | SendState::Cancelled | SendState::Idle
        )
    }

    /// 是否已中止（出错，或对方发来 `Abort`）。
    #[must_use]
    pub const fn is_aborted(&self) -> bool {
        matches!(self.state, SendState::Aborted)
    }

    /// 是否已取消（本方或对方）。
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        matches!(self.state, SendState::Cancelled)
    }

    /// 对方中止时给出的原因。
    #[must_use]
    pub fn abort_reason(&self) -> Option<&str> {
        self.abort_reason.as_deref()
    }

    /// 本次实际发送的字节数（续传时不含对方已有的部分）。
    #[must_use]
    pub const fn bytes_sent(&self) -> u64 {
        self.bytes_sent
    }
}

#[derive(Debug)]
struct Receiving {
    index: usize,
    offset: u64,
    hasher: blake3::Hasher,
}

/// 接收方怎么处理“目标已存在”。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictMode {
    /// 用户在对面（例如被控端收上传）：把 `Exists` 放进 `Answer`，等对方的 `Resolve`。
    /// 对方是老版本、不认识 `Exists` 时，自己按“两个都留”处理。
    AskPeer,
    /// 用户在本机（例如控制端收下载）：收到 Offer 后先报告冲突，应用调 [`FileReceiver::resolve`] 才答复。
    Local,
}

/// 接收方的设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReceiverOptions {
    /// 冲突怎么处理。
    pub mode: ConflictMode,
    /// 对端有 `FILE_CONFLICT`：可以发 `Exists`、`Refuse`、`Renamed`，名字按本机系统检查、不合格的只拒绝那一个。
    /// 否则线上的字节和老版本完全一样，名字按老规则严格检查。
    pub new_peer: bool,
    /// 本机的系统，名字按它检查。
    pub os: PeerOs,
}

impl ReceiverOptions {
    /// 对端是老版本的设置。
    #[must_use]
    pub const fn legacy() -> Self {
        Self {
            mode: ConflictMode::AskPeer,
            new_peer: false,
            os: PeerOs::current(),
        }
    }
}

/// Offer 到达后对每个文件的初步判断。
#[derive(Debug)]
enum Plan {
    /// 目标位置空着：已有的 `.part` 能续到哪。
    Free(u64, Box<blake3::Hasher>),
    /// 目标位置已有普通文件，等选择。
    Exists(FileStat),
    /// 不能接收。
    Refused(RefuseReason),
    /// 目标系统不区分大小写，和这次传输里前面的某个文件（这个路径）同名：自动“两个都留”，不问。
    Folded(String),
}

/// 接收方状态机。
#[derive(Debug)]
pub struct FileReceiver {
    opts: ReceiverOptions,
    files: Vec<FileMeta>,
    plans: Vec<Plan>,
    /// 已经报告了冲突、等选择。
    resolving: bool,
    conflicts: Vec<Conflict>,
    /// 每个文件最终写到哪（“两个都留”时和 Offer 里的路径不同）。
    targets: Vec<String>,
    /// 每个文件完成时是否允许覆盖已有的文件。
    replace: Vec<bool>,
    /// Answer 里给出的偏移和对应的哈希状态；`None` 表示还没收到 Offer、已用过或已跳过。
    offers: Vec<Option<(u64, blake3::Hasher)>>,
    current: Option<Receiving>,
    outcomes: Vec<Option<Outcome>>,
    aborted: Option<String>,
    cancelled: bool,
    bytes_received: u64,
    /// 因为不区分大小写和别的文件同名而自动改名的文件：和它同名的那个文件的路径。
    folded: Vec<Option<String>>,
    peer_skipped: Vec<(String, u8)>,
}

impl Default for FileReceiver {
    fn default() -> Self {
        Self::new()
    }
}

impl FileReceiver {
    /// 创建（对端是老版本的设置，见 [`ReceiverOptions::legacy`]）。
    #[must_use]
    pub fn new() -> Self {
        Self::with_options(ReceiverOptions::legacy())
    }

    /// 按设置创建。
    #[must_use]
    pub fn with_options(opts: ReceiverOptions) -> Self {
        Self {
            opts,
            files: Vec::new(),
            plans: Vec::new(),
            resolving: false,
            conflicts: Vec::new(),
            targets: Vec::new(),
            replace: Vec::new(),
            offers: Vec::new(),
            current: None,
            outcomes: Vec::new(),
            aborted: None,
            cancelled: false,
            bytes_received: 0,
            folded: Vec::new(),
            peer_skipped: Vec::new(),
        }
    }

    /// 已经报告、正等选择的冲突（没有则 `None`）。
    /// `Local` 模式下应用选好后调 [`FileReceiver::resolve`]；`AskPeer` 模式下等对方的 `Resolve`，应用不用管。
    #[must_use]
    pub fn conflicts(&self) -> Option<&[Conflict]> {
        self.resolving.then_some(self.conflicts.as_slice())
    }

    /// `Local` 模式：用户的选择（每个冲突一个，顺序同 [`FileReceiver::conflicts`]）。返回要发给对方的答复。
    pub fn resolve(
        &mut self,
        choices: &[Choice],
        store: &mut dyn Store,
    ) -> Result<Vec<FileMsg>, Error> {
        if !self.resolving || self.opts.mode != ConflictMode::Local {
            return Err(Error::Inconsistent("现在没有等本机决定的冲突"));
        }
        self.finalize(choices, store)
    }

    /// 用户取消：删掉正在写的 `.part`（传完的文件留着），之后不再处理消息。返回要发给对方的 `Cancel`。
    pub fn cancel(&mut self, store: &mut dyn Store) -> Result<FileMsg, Error> {
        self.discard_current(store)?;
        self.cancelled = true;
        Ok(FileMsg::Cancel)
    }

    fn discard_current(&mut self, store: &mut dyn Store) -> Result<(), Error> {
        if let Some(current) = self.current.take() {
            if let Some(target) = self.targets.get(current.index) {
                store.discard_partial(target)?;
            }
        }
        Ok(())
    }

    /// 处理发送方发来的消息，返回要回复的消息。
    pub fn on_msg(&mut self, msg: FileMsg, store: &mut dyn Store) -> Result<Vec<FileMsg>, Error> {
        if self.aborted.is_some() || self.cancelled {
            return Err(unexpected("已中止", &msg));
        }
        match msg {
            FileMsg::Offer { files } => self.on_offer(files, store),
            FileMsg::Resolve { choices } => {
                if !(self.resolving
                    && self.opts.mode == ConflictMode::AskPeer
                    && self.opts.new_peer)
                {
                    return Err(Error::UnexpectedMessage {
                        state: "接收方",
                        msg: "Resolve",
                    });
                }
                self.finalize(&choices, store)
            }
            FileMsg::Start { index, offset } => {
                if self.resolving {
                    return Err(Error::Inconsistent("冲突还没解决就开始传了"));
                }
                if self.current.is_some() {
                    return Err(Error::Inconsistent("上一个文件还没结束"));
                }
                let i = usize::try_from(index).unwrap_or(usize::MAX);
                let (target, slot) = self
                    .targets
                    .get(i)
                    .zip(self.offers.get_mut(i))
                    .ok_or(Error::Inconsistent("文件序号越界"))?;
                let (offered, hasher) = slot
                    .take()
                    .ok_or(Error::Inconsistent("这个文件已经开始过"))?;
                let hasher = if offset == offered {
                    hasher
                } else if offset == 0 {
                    // 发送方发现已有部分与源文件不一致：丢掉重来。
                    blake3::Hasher::new()
                } else {
                    return Err(Error::Inconsistent("起始偏移与答复不一致"));
                };
                store.truncate(target, offset)?;
                self.current = Some(Receiving {
                    index: i,
                    offset,
                    hasher,
                });
                Ok(Vec::new())
            }
            FileMsg::Data { index, data } => {
                let (current, file, target, _) = self.current_for(index)?;
                let len = u64::try_from(data.len()).unwrap_or(u64::MAX);
                if current.offset.saturating_add(len) > file.size {
                    return Err(Error::Inconsistent("收到的数据超过了声明的文件大小"));
                }
                store.write(target, current.offset, &data)?;
                current.hasher.update(&data);
                current.offset = current.offset.saturating_add(len);
                self.bytes_received = self.bytes_received.saturating_add(len);
                Ok(Vec::new())
            }
            FileMsg::End { index, hash } => {
                let (current, file, target, replace) = self.current_for(index)?;
                let ok =
                    current.offset == file.size && current.hasher.finalize().as_bytes() == &hash;
                let i = current.index;
                if ok {
                    store.finish(target, file.mtime, replace)?;
                } else {
                    // 内容不对：不留下看起来可以续传的坏文件。
                    store.truncate(target, 0)?;
                }
                self.current = None;
                if let Some(slot) = self.outcomes.get_mut(i) {
                    *slot = Some(if ok { Outcome::Done } else { Outcome::Failed });
                }
                Ok(vec![FileMsg::Result { index, ok }])
            }
            FileMsg::Abort { reason } => {
                // 出错：保留 `.part` 以便续传。
                self.aborted = Some(reason);
                Ok(Vec::new())
            }
            FileMsg::Skipped { items } => {
                if !self.files.is_empty() || !self.peer_skipped.is_empty() {
                    return Err(Error::Inconsistent("Skipped 必须在 Offer 之前、只发一次"));
                }
                self.peer_skipped = items;
                Ok(Vec::new())
            }
            FileMsg::Cancel => {
                self.discard_current(store)?;
                self.cancelled = true;
                Ok(Vec::new())
            }
            FileMsg::Answer { .. } | FileMsg::Result { .. } | FileMsg::Renamed { .. } => {
                Err(unexpected("接收方", &msg))
            }
        }
    }

    fn on_offer(
        &mut self,
        files: Vec<FileMeta>,
        store: &mut dyn Store,
    ) -> Result<Vec<FileMsg>, Error> {
        if !self.files.is_empty() || files.is_empty() {
            return Err(Error::Inconsistent("Offer 重复或为空"));
        }
        let mut plans = Vec::with_capacity(files.len());
        let fold = self.case_insensitive();
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for file in &files {
            // 不安全的路径说明对方有问题（或在攻击）：整个传输中止。
            check_path_safe(&file.path)?;
            if !self.opts.new_peer {
                check_path(&file.path)?;
            }
            let key = name_key(&file.path, fold);
            if fold && seen.contains_key(&key) {
                plans.push(Plan::Folded(seen.get(&key).cloned().unwrap_or_default()));
            } else {
                seen.insert(key, file.path.clone());
                plans.push(self.plan_one(file, store)?);
            }
        }
        self.outcomes = vec![None; files.len()];
        self.files = files;
        let conflicts: Vec<Conflict> = plans
            .iter()
            .zip(self.files.iter())
            .enumerate()
            .filter_map(|(index, (plan, file))| match plan {
                Plan::Exists(stat) => Some(Conflict {
                    index,
                    path: file.path.clone(),
                    sender: FileStat {
                        size: file.size,
                        mtime: file.mtime,
                    },
                    receiver: *stat,
                }),
                Plan::Free(..) | Plan::Refused(_) | Plan::Folded(_) => None,
            })
            .collect();
        self.plans = plans;
        if conflicts.is_empty() {
            return self.finalize(&[], store);
        }
        match (self.opts.mode, self.opts.new_peer) {
            (ConflictMode::AskPeer, false) => {
                // 老版本不认识 Exists：自己保留两个，绝不覆盖。
                let all = vec![Choice::KeepBoth; conflicts.len()];
                self.finalize(&all, store)
            }
            (ConflictMode::AskPeer, true) => {
                self.conflicts = conflicts;
                self.resolving = true;
                let decisions = self
                    .plans
                    .iter()
                    .map(|plan| self.provisional(plan))
                    .collect();
                Ok(vec![FileMsg::Answer { decisions }])
            }
            (ConflictMode::Local, _) => {
                self.conflicts = conflicts;
                self.resolving = true;
                Ok(Vec::new())
            }
        }
    }

    /// 本机系统的文件系统默认不区分大小写（Windows 的 NTFS、macOS 的 APFS）。
    const fn case_insensitive(&self) -> bool {
        matches!(self.opts.os, PeerOs::Windows | PeerOs::Mac)
    }

    /// 发送方在 Offer 之前报告的、它那边跳过的文件（路径，原因编号）。
    #[must_use]
    pub fn peer_skipped(&self) -> &[(String, u8)] {
        &self.peer_skipped
    }

    /// 因为大小写和别的文件撞名而自动改了名的文件：和它同名的那个文件的路径。
    #[must_use]
    pub fn folded(&self) -> &[Option<String>] {
        &self.folded
    }

    fn plan_one(&self, file: &FileMeta, store: &mut dyn Store) -> Result<Plan, Error> {
        if self.opts.new_peer && check_name_for(self.opts.os, &file.path).is_err() {
            return Ok(Plan::Refused(RefuseReason::BadName));
        }
        Ok(match store.probe(&file.path)? {
            Probe::Refuse(reason) => Plan::Refused(reason),
            Probe::Exists(stat) => Plan::Exists(stat),
            Probe::Free => {
                let (offset, hasher) = resume_state(store, &file.path, file.size)?;
                Plan::Free(offset, Box::new(hasher))
            }
        })
    }

    /// 第一个（还不是最终的）Answer 里的一项。
    fn provisional(&self, plan: &Plan) -> Decision {
        match plan {
            Plan::Free(offset, hasher) => Decision::Accept {
                offset: *offset,
                prefix_hash: *hasher.finalize().as_bytes(),
            },
            Plan::Exists(stat) => Decision::Exists {
                size: stat.size,
                mtime: stat.mtime,
            },
            Plan::Refused(reason) => Decision::Refuse { reason: *reason },
            // 还不是最终答复，随便放一个占位
            Plan::Folded(_) => Decision::Skip,
        }
    }

    /// 选择都有了：定下每个文件最终写到哪，生成最终的 Answer（和 `Renamed`）。
    fn finalize(
        &mut self,
        choices: &[Choice],
        store: &mut dyn Store,
    ) -> Result<Vec<FileMsg>, Error> {
        let plans = std::mem::take(&mut self.plans);
        let wanted = plans
            .iter()
            .filter(|p| matches!(p, Plan::Exists(_)))
            .count();
        if choices.len() != wanted {
            self.plans = plans;
            return Err(Error::InvalidArgument("选择的数量和冲突的数量不一致"));
        }
        // 这次传输里所有文件用到的名字：“两个都留”的新名字不能和它们撞。
        let fold = self.case_insensitive();
        let mut taken: BTreeSet<String> =
            self.files.iter().map(|f| name_key(&f.path, fold)).collect();
        self.folded = vec![None; plans.len()];
        let mut choices = choices.iter();
        let mut decisions = Vec::with_capacity(plans.len());
        let mut renamed = Vec::new();
        self.offers = Vec::with_capacity(plans.len());
        self.targets = Vec::with_capacity(plans.len());
        self.replace = Vec::with_capacity(plans.len());
        for (i, (plan, file)) in plans.into_iter().zip(self.files.clone()).enumerate() {
            let mut target = file.path.clone();
            let mut replace = false;
            let mut offer = None;
            let decision = match plan {
                Plan::Free(offset, hasher) => {
                    let decision = Decision::Accept {
                        offset,
                        prefix_hash: *hasher.finalize().as_bytes(),
                    };
                    offer = Some((offset, *hasher));
                    decision
                }
                Plan::Refused(reason) => self.refuse(i, reason),
                Plan::Folded(first) => match pick_keep_both(store, &file.path, &taken, fold)? {
                    Some(name) => {
                        taken.insert(name_key(&name, fold));
                        let hasher = blake3::Hasher::new();
                        let decision = Decision::Accept {
                            offset: 0,
                            prefix_hash: *hasher.finalize().as_bytes(),
                        };
                        offer = Some((0, hasher));
                        renamed.push((i, name.clone()));
                        target = name;
                        if let Some(slot) = self.folded.get_mut(i) {
                            *slot = Some(first);
                        }
                        decision
                    }
                    None => self.refuse(i, RefuseReason::Other),
                },
                Plan::Exists(_) => match choices.next().copied().unwrap_or(Choice::Skip) {
                    Choice::Replace => {
                        replace = true;
                        let (offset, hasher) = resume_state(store, &file.path, file.size)?;
                        let decision = Decision::Accept {
                            offset,
                            prefix_hash: *hasher.finalize().as_bytes(),
                        };
                        offer = Some((offset, hasher));
                        decision
                    }
                    Choice::Skip => {
                        if let Some(slot) = self.outcomes.get_mut(i) {
                            *slot = Some(Outcome::Skipped);
                        }
                        Decision::Skip
                    }
                    Choice::KeepBoth => match pick_keep_both(store, &file.path, &taken, fold)? {
                        Some(name) => {
                            taken.insert(name_key(&name, fold));
                            let hasher = blake3::Hasher::new();
                            let decision = Decision::Accept {
                                offset: 0,
                                prefix_hash: *hasher.finalize().as_bytes(),
                            };
                            offer = Some((0, hasher));
                            renamed.push((i, name.clone()));
                            target = name;
                            decision
                        }
                        None => self.refuse(i, RefuseReason::Other),
                    },
                },
            };
            decisions.push(decision);
            self.offers.push(offer);
            self.targets.push(target);
            self.replace.push(replace);
        }
        self.resolving = false;
        self.conflicts.clear();
        let mut replies = vec![FileMsg::Answer { decisions }];
        if self.opts.new_peer {
            for (i, name) in renamed {
                replies.push(FileMsg::Renamed {
                    index: u32::try_from(i).unwrap_or(u32::MAX),
                    path: name,
                });
            }
        }
        Ok(replies)
    }

    /// 记下拒绝的结果，返回答复里的一项：老版本不认识 `Refuse`，对它只能说“跳过”。
    fn refuse(&mut self, index: usize, reason: RefuseReason) -> Decision {
        if let Some(slot) = self.outcomes.get_mut(index) {
            *slot = Some(Outcome::Refused(reason));
        }
        if self.opts.new_peer {
            Decision::Refuse { reason }
        } else {
            Decision::Skip
        }
    }

    fn current_for(
        &mut self,
        index: u32,
    ) -> Result<(&mut Receiving, &FileMeta, &str, bool), Error> {
        let current = self
            .current
            .as_mut()
            .filter(|c| u32::try_from(c.index).is_ok_and(|i| i == index))
            .ok_or(Error::Inconsistent("数据不属于正在接收的文件"))?;
        let file = self
            .files
            .get(current.index)
            .ok_or(Error::Inconsistent("文件序号越界"))?;
        let target = self
            .targets
            .get(current.index)
            .ok_or(Error::Inconsistent("文件序号越界"))?;
        let replace = self.replace.get(current.index).copied().unwrap_or(false);
        Ok((current, file, target, replace))
    }

    /// 每个文件的结果。
    #[must_use]
    pub fn outcomes(&self) -> &[Option<Outcome>] {
        &self.outcomes
    }

    /// 每个文件最终写到哪（相对路径）。还没答复前为空。
    #[must_use]
    pub fn targets(&self) -> &[String] {
        &self.targets
    }

    /// 是否已收到 Offer 且所有文件都有了结果。
    #[must_use]
    pub fn is_finished(&self) -> bool {
        !self.files.is_empty() && self.outcomes.iter().all(Option::is_some)
    }

    /// 对方中止时给出的原因。
    #[must_use]
    pub fn aborted(&self) -> Option<&str> {
        self.aborted.as_deref()
    }

    /// 是否已取消（本方或对方）。
    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// 本次实际收到的字节数。
    #[must_use]
    pub const fn bytes_received(&self) -> u64 {
        self.bytes_received
    }
}

/// 目标旁边已有的未完成文件：能从哪续传（哈希必须和对应的字节一致）。
fn resume_state(
    store: &mut dyn Store,
    path: &str,
    size: u64,
) -> Result<(u64, blake3::Hasher), Error> {
    let have = store.partial_len(path)?;
    let resumed = if have > 0 && have <= size {
        hash_prefix(|o, l| store.read_partial(path, o, l), have)?
    } else {
        None
    };
    Ok(resumed.map_or_else(|| (0, blake3::Hasher::new()), |h| (have, h)))
}
