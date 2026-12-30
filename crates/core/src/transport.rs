//! 视频帧的分片、纠错与重组。
//!
//! 发送端把一帧切成不超过数据报上限的分片，并可以附加校验分片；接收端按帧号重组。
//! 规则是“新帧优先”：一帧完整后，比它旧的未完成帧立刻作废；超过截止时间的帧也作废。
//!
//! 纠错用分组异或校验：数据分片按序号轮流分到若干组，每组一个校验分片，
//! 组内丢一个分片可以恢复。它便宜、没有额外依赖，对随机丢包有效；
//! 对成串的丢包效果有限，那种情况靠重传（见 [`crate::adaptive`]）。

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::proto::VideoHeader;
use crate::wire::{Reader, Writer};
use crate::{Error, Time};

/// 一个视频分片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoPacket {
    /// 分片头。校验分片里，`frag_index` 是组号，`frag_count` 是组数。
    pub header: VideoHeader,
    /// 是否是校验分片。
    pub parity: bool,
    /// 分片数据。
    pub data: Vec<u8>,
}

/// 把一帧切成分片，每片数据不超过 `max_payload` 字节。空帧产生一个空分片。
pub fn fragment(
    frame_id: u32,
    ref_frame: u32,
    data: &[u8],
    max_payload: usize,
) -> Result<Vec<VideoPacket>, Error> {
    if max_payload == 0 {
        return Err(Error::InvalidArgument("max_payload 不能为 0"));
    }
    let chunks: Vec<&[u8]> = if data.is_empty() {
        vec![data]
    } else {
        data.chunks(max_payload).collect()
    };
    let frag_count = u16::try_from(chunks.len()).map_err(|_| Error::PayloadTooLarge {
        len: data.len(),
        max: max_payload.saturating_mul(usize::from(u16::MAX)),
    })?;
    Ok(chunks
        .into_iter()
        .zip(0u16..)
        .map(|(chunk, frag_index)| VideoPacket {
            header: VideoHeader {
                frame_id,
                frag_index,
                frag_count,
                ref_frame,
            },
            parity: false,
            data: chunk.to_vec(),
        })
        .collect())
}

/// 校验分片数据区开头的固定长度：数据分片总数(2) + 长度异或(2)。
pub const PARITY_PREFIX: usize = 4;

fn xor_into(acc: &mut Vec<u8>, data: &[u8]) {
    if acc.len() < data.len() {
        acc.resize(data.len(), 0);
    }
    for (a, b) in acc.iter_mut().zip(data) {
        *a ^= *b;
    }
}

fn len16(data: &[u8]) -> u16 {
    u16::try_from(data.len()).unwrap_or(u16::MAX)
}

/// 为一帧的数据分片生成校验分片。`permille` 是冗余比例（千分比）：
/// 校验分片数 = 数据分片数 × 比例，向上取整，至多等于数据分片数。比例为 0 时不生成。
#[must_use]
pub fn parity_for(packets: &[VideoPacket], permille: u16) -> Vec<VideoPacket> {
    if permille == 0 {
        return Vec::new();
    }
    let data: Vec<&VideoPacket> = packets.iter().filter(|p| !p.parity).collect();
    let Some(first) = data.first() else {
        return Vec::new();
    };
    let k = data.len();
    let groups = k
        .saturating_mul(usize::from(permille))
        .div_ceil(1000)
        .min(k);
    let (Ok(k16), Ok(groups16)) = (u16::try_from(k), u16::try_from(groups)) else {
        return Vec::new();
    };
    (0..groups16)
        .map(|group| {
            let mut xor = Vec::new();
            let mut len_xor = 0u16;
            for member in data.iter().skip(usize::from(group)).step_by(groups) {
                xor_into(&mut xor, &member.data);
                len_xor ^= len16(&member.data);
            }
            let mut w = Writer::with_capacity(4 + xor.len());
            w.u16(k16).u16(len_xor).bytes(&xor);
            VideoPacket {
                header: VideoHeader {
                    frame_id: first.header.frame_id,
                    frag_index: group,
                    frag_count: groups16,
                    ref_frame: first.header.ref_frame,
                },
                parity: true,
                data: w.into_vec(),
            }
        })
        .collect()
}

/// 预算与实际发包共用同一套 RS 符号取整和域大小限制。
pub(crate) fn rs_count(k: usize, permille: u16) -> usize {
    k.saturating_mul(usize::from(permille))
        .div_ceil(1000)
        .min(k)
        .min(256usize.saturating_sub(k))
}

/// 用 RS 码为一帧的数据分片生成校验分片：`permille` 是冗余比例，校验分片数向上取整，
/// 至多等于数据分片数且 k + m ≤ 256。数据区开头：数据分片总数(2) + 分片长度(2) + 最后一片长度(2)。
#[must_use]
pub fn rs_parity_for(packets: &[VideoPacket], permille: u16) -> Vec<VideoPacket> {
    if permille == 0 {
        return Vec::new();
    }
    let data: Vec<&VideoPacket> = packets.iter().filter(|p| !p.parity).collect();
    let Some(first) = data.first() else {
        return Vec::new();
    };
    let k = data.len();
    let m = rs_count(k, permille);
    if m == 0 {
        return Vec::new();
    }
    let refs: Vec<&[u8]> = data.iter().map(|p| p.data.as_slice()).collect();
    let (Ok(k16), Ok(m16), Ok(parity)) = (
        u16::try_from(k),
        u16::try_from(m),
        crate::rs::encode(&refs, m),
    ) else {
        return Vec::new();
    };
    let len = len16(&first.data);
    let last_len = data.last().map_or(0, |p| len16(&p.data));
    parity
        .into_iter()
        .zip(0u16..)
        .map(|(bytes, j)| {
            let mut w = Writer::with_capacity(RS_PARITY_PREFIX + bytes.len());
            w.u16(k16).u16(len).u16(last_len).bytes(&bytes);
            VideoPacket {
                header: VideoHeader {
                    frame_id: first.header.frame_id,
                    frag_index: j,
                    frag_count: m16,
                    ref_frame: first.header.ref_frame,
                },
                parity: true,
                data: w.into_vec(),
            }
        })
        .collect()
}

/// RS 校验分片数据区开头的固定长度：数据分片总数(2) + 分片长度(2) + 最后一片长度(2)。
pub const RS_PARITY_PREFIX: usize = 6;

/// 重组完成的一帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// 帧号。
    pub frame_id: u32,
    /// 参考帧号。
    pub ref_frame: u32,
    /// 帧数据。
    pub data: Vec<u8>,
    /// 收到第一个分片的时间。
    pub first_seen: Time,
    /// 收齐的时间。
    pub completed: Time,
}

/// 重组器的计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReassemblyStats {
    /// 交付的帧数。
    pub delivered: u64,
    /// 作废的帧数（超时、被新帧取代、缓冲区满）。
    pub expired: u64,
    /// 重复的分片数。
    pub duplicates: u64,
    /// 属于已交付或已作废帧的迟到分片数。
    pub stale: u64,
    /// 靠校验分片恢复出来的数据分片数。
    pub recovered: u64,
    /// 收齐了、但参考的帧还在补，先放着等它的帧数（H.264，见 [`Reassembler::set_keyframe_grace`]）。
    pub held: u64,
}

/// 纠错方式（会话里双方协商：都支持 RS 时用 RS，否则用异或）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fec {
    /// 分组异或：每组补一个丢包（老版本只认这个）。
    #[default]
    Xor,
    /// Reed-Solomon：收到任意 k 个分片就能还原（见 [`crate::rs`]）。
    Rs,
}

#[derive(Debug, Clone)]
enum Parity {
    Xor {
        len_xor: u16,
        xor: Vec<u8>,
    },
    Rs {
        len: u16,
        last_len: u16,
        data: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
struct Partial {
    first_seen: Time,
    /// 最近一次接纳新分片的时间，重复和校验失败都不延长重组期。
    last_progress: Time,
    // 只记录本端实际写进反馈的原片身份。第二份同内容到达可表明请求批次仍在途中。
    requested: BTreeSet<u16>,
    // 最近一次进展后，是否在静默期内确实又请求了剩余缺口。
    // 本地发出请求不能形成收片进展，也不能单独改变过期时刻。
    outstanding: Option<Time>,
    response: Option<Time>,
    ref_frame: u32,
    parts: Vec<Option<Vec<u8>>>,
    have: usize,
    /// 校验分片，按组号存放；长度就是组数。还没收到任何校验分片时为空。
    parity: Vec<Option<Parity>>,
    /// 收到了几个分片（数据加校验，不算重复的；靠纠错恢复的不算）。
    arrived: u32,
}

impl Partial {
    /// 直接交出单片缓冲。多片按真实长度一次分配，尾片和空片都可能较短。
    fn join(parts: Vec<Option<Vec<u8>>>) -> Vec<u8> {
        if parts.len() == 1 {
            return parts.into_iter().next().flatten().unwrap_or_default();
        }
        let len = parts.iter().flatten().map(Vec::len).sum();
        let mut data = Vec::with_capacity(len);
        for part in parts.into_iter().flatten() {
            data.extend_from_slice(&part);
        }
        data
    }

    /// 用已有的校验分片尽量恢复缺失的数据分片，返回恢复的个数。
    fn recover(&mut self) -> u64 {
        if self
            .parity
            .iter()
            .flatten()
            .any(|p| matches!(p, Parity::Rs { .. }))
        {
            return self.recover_rs();
        }
        self.recover_xor()
    }

    // RS 一次还原所有缺片。arrived 只在接纳新原片或校验行后递增，
    // 因此凑够 k 片前不必逐行计数。分组 XOR 可以提前恢复部分原片，不能套用。
    fn enough_for_rs(&self) -> bool {
        usize::try_from(self.arrived).unwrap_or(usize::MAX) >= self.parts.len()
    }

    /// RS：缺的分片数不超过收到的校验分片数时一次全部还原。
    fn recover_rs(&mut self) -> u64 {
        if !self.enough_for_rs() {
            return 0;
        }
        let m = self.parity.len();
        let k = self.parts.len();
        let mut shape = None;
        let parity: Vec<Option<&[u8]>> = self
            .parity
            .iter()
            .map(|p| match p {
                Some(Parity::Rs {
                    len,
                    last_len,
                    data,
                }) => {
                    shape = Some((*len, *last_len));
                    Some(data.as_slice())
                }
                Some(Parity::Xor { .. }) | None => None,
            })
            .collect();
        let Some((len, last_len)) = shape else {
            return 0;
        };
        // 原片也可能在校验行之后到达。发生冲突时保留原片，等正常补发。
        let data: Option<Vec<_>> = self
            .parts
            .iter()
            .enumerate()
            .map(|(i, part)| {
                let expected = usize::from(if i + 1 == k { last_len } else { len });
                let bytes = part.as_deref();
                bytes.is_none_or(|v| v.len() == expected).then_some(bytes)
            })
            .collect();
        let Some(data) = data else {
            return 0;
        };
        let Some(rebuilt) = crate::rs::reconstruct(&data, &parity, m) else {
            return 0;
        };
        // 校验行恢复的短尾在真实长度后必须全零。整批通过才写回，避免留下半帧。
        if rebuilt.iter().any(|(i, bytes)| {
            bytes.len() != usize::from(len)
                || (*i + 1 == k && bytes.iter().skip(usize::from(last_len)).any(|&x| x != 0))
        }) {
            return 0;
        }
        let mut recovered = 0u64;
        for (index, mut bytes) in rebuilt {
            let want = usize::from(if index + 1 == k { last_len } else { len });
            bytes.truncate(want);
            if let Some(slot) = self.parts.get_mut(index) {
                *slot = Some(bytes);
                self.have = self.have.saturating_add(1);
                recovered = recovered.saturating_add(1);
            }
        }
        recovered
    }

    fn recover_xor(&mut self) -> u64 {
        let groups = self.parity.len();
        let mut recovered = 0u64;
        for (group, parity) in self.parity.iter().enumerate() {
            let Some(Parity::Xor { len_xor, xor }) = parity else {
                continue;
            };
            // 仅组内恰好缺一片时才需要分配恢复缓冲并读完整组的字节。
            let mut holes = self
                .parts
                .iter()
                .enumerate()
                .skip(group)
                .step_by(groups)
                .filter(|(_, part)| part.is_none())
                .map(|(i, _)| i);
            let Some(index) = holes.next() else {
                continue;
            };
            if holes.next().is_some() {
                continue;
            }
            let mut xor = xor.clone();
            let mut len = *len_xor;
            for data in self.parts.iter().skip(group).step_by(groups).flatten() {
                xor_into(&mut xor, data);
                len ^= len16(data);
            }
            // 长度对不上说明校验分片与数据不匹配（损坏或伪造）：放弃恢复。
            if usize::from(len) <= xor.len() {
                xor.truncate(usize::from(len));
                if let Some(slot) = self.parts.get_mut(index) {
                    *slot = Some(xor);
                    self.have = self.have.saturating_add(1);
                    recovered = recovered.saturating_add(1);
                }
            }
        }
        recovered
    }
}

/// 重传请求里的分片序号取这个值：请求整帧重传（接收端一个分片都没收到，只从后面的帧知道它存在）。
/// 老版本的发送端没有这个分片，直接忽略。
pub const WHOLE_FRAME: u16 = u16::MAX;
/// 重传请求列表里的“进度”标记：分片序号的最高位是 1（且不是 [`WHOLE_FRAME`]）的那一项不是重传请求，是接收端说
/// “这一帧我还在收，已经到了低 15 位这么多个分片”。发送端据此知道这一帧还活着、在进展（不按超时判丢、
/// 继续拦着新帧），不用再靠“被要求重传”来推断。只在双方都支持新反馈格式时发（老发送端会把它当成越界的分片序号忽略）。
pub const PROGRESS: u16 = 0x8000;

/// 一帧从第一个分片算起最多等这么多个截止时间（关键帧除外，见 [`Reassembler::expire`]）。
const MAX_FRAME_LIFETIME_FACTOR: u64 = 8;

/// 按截止时间重组视频帧。
#[derive(Debug, Clone)]
pub struct Reassembler {
    deadline_us: u64,
    max_pending: usize,
    pending: BTreeMap<u32, Partial>,
    /// 小于等于这个帧号的帧不再接受。
    floor: Option<u32>,
    stats: ReassemblyStats,
    /// 纠错方式（会话协商的结果）。
    fec: Fec,
    /// H.264 模式：参考自己的帧当作关键帧，给更长的时间（见 [`Reassembler::expire`]）；其余帧要等参考帧
    /// 交出之后才能解，所以按参考顺序交出（见 `held`）。只对 H.264 打开：块编码的每一帧都参考自己、都很小，
    /// 丢了靠重发块恢复，给长时间反而拖慢恢复。
    keyframe_grace: bool,
    /// 收齐了、但参考的帧还在补（在 `pending` 或也在这里等）的帧，按帧号。参考帧交出时按顺序跟着交出，
    /// 参考帧作废时跟着作废。WebRTC 的帧缓冲也是这样：帧收齐了但不连续就等，不跳过去
    /// （`FrameBuffer`）。以前是“新帧收齐就作废比它旧的未完成帧”，可 H.264 的新帧参考旧帧，旧帧一作废新帧也解不了，
    /// 只能重发关键帧：2026-11 微软轨迹 ms-09235（8 Mbps、平均丢包 12%）40 秒 46 个关键帧，56 帧是这样没的
    /// （旧帧缺片的重传要一个往返，约 50 ms，下一帧 33 ms 后就收齐了）。
    held: BTreeMap<u32, Frame>,
    /// 跟着参考帧一起可以交出的帧（按顺序），用 [`Reassembler::take_ready`] 取。
    ready: VecDeque<Frame>,
    /// 一个分片都没收到、只从后面的帧（它们的参考帧号）知道存在的帧：请求整帧重传（[`WHOLE_FRAME`]），
    /// 参考它的帧先放着等。值是发现的时刻，没进展超过截止时间就作废。WebRTC 按包序号请求重传，整帧丢光也能补；
    /// 我们按帧号和分片序号请求，整帧丢了以前只能等下一帧发现接不上、再出关键帧（2026-11 微软轨迹 8 Mbps、
    /// 12–40% 丢包时每次一两个小帧整个丢掉，各出一个关键帧）。
    wanted: BTreeMap<u32, Time>,
}

impl Reassembler {
    /// 创建。`deadline_us` 是一帧从首个分片到收齐允许的最长时间；
    /// `max_pending` 是同时重组的帧数上限（至少 1）。
    #[must_use]
    pub fn new(deadline_us: u64, max_pending: usize) -> Self {
        Self {
            deadline_us,
            max_pending: max_pending.max(1),
            pending: BTreeMap::new(),
            floor: None,
            stats: ReassemblyStats::default(),
            keyframe_grace: false,
            fec: Fec::Xor,
            held: BTreeMap::new(),
            ready: VecDeque::new(),
            wanted: BTreeMap::new(),
        }
    }

    /// 设置纠错方式（握手协商之后）。
    pub fn set_fec(&mut self, fec: Fec) {
        self.fec = fec;
    }

    /// 打开或关闭 H.264 模式：关键帧宽限，按参考顺序交出（见 `held`）。
    pub fn set_keyframe_grace(&mut self, on: bool) {
        self.keyframe_grace = on;
    }

    /// 计数。
    #[must_use]
    pub const fn stats(&self) -> ReassemblyStats {
        self.stats
    }

    /// 正在重组的帧数。
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// 最近一个不再接受的帧号（已交付或已作废）。
    #[must_use]
    pub const fn floor(&self) -> Option<u32> {
        self.floor
    }

    fn raise_floor(&mut self, frame_id: u32) {
        self.floor = Some(self.floor.map_or(frame_id, |f| f.max(frame_id)));
    }

    /// 等了至少 `min_age_us` 仍然缺失的数据分片，最多返回 `limit` 个 `(帧号, 分片序号)`。
    /// 接收端据此请求重传。
    #[must_use]
    pub fn missing(&self, now: Time, min_age_us: u64, limit: usize) -> Vec<(u32, u16)> {
        let whole = self
            .wanted
            .iter()
            .filter(|(_, at)| now.since(**at) >= min_age_us)
            .map(|(frame_id, _)| (*frame_id, WHOLE_FRAME));
        let parts = self
            .pending
            .iter()
            .filter(|(_, p)| now.since(p.first_seen) >= min_age_us)
            .flat_map(|(frame_id, p)| {
                p.parts
                    .iter()
                    .zip(0u16..)
                    .filter(|(part, _)| part.is_none())
                    .map(|(_, index)| (*frame_id, index))
            });
        whole.chain(parts).take(limit).collect()
    }

    /// 只读查询不产生等待机会。整帧和进度标记没有单片身份。
    pub(crate) fn requested(&mut self, now: Time, missing: &[(u32, u16)]) {
        if !self.keyframe_grace {
            return;
        }
        for &(frame, index) in missing {
            let Some(partial) = self.pending.get_mut(&frame) else {
                continue;
            };
            if frame != partial.ref_frame
                && partial
                    .parts
                    .get(usize::from(index))
                    .is_some_and(Option::is_none)
            {
                partial.requested.insert(index);
                if now.since(partial.last_progress) < self.deadline_us {
                    partial.outstanding = Some(now);
                }
            }
        }
    }

    /// 正在收的帧的进度：`(帧号, PROGRESS | 已到的分片数)`，最新的 `limit` 帧。随重传请求一起发给发送端
    /// （见 [`PROGRESS`]）。
    #[must_use]
    pub fn progress(&self, limit: usize) -> Vec<(u32, u16)> {
        self.pending
            .iter()
            .rev()
            .take(limit)
            .map(|(frame_id, p)| {
                let arrived = u16::try_from(p.arrived).unwrap_or(u16::MAX) & (PROGRESS - 1);
                (*frame_id, PROGRESS | arrived)
            })
            .collect()
    }

    /// 放入一个分片。收齐一帧时返回它。
    ///
    /// 分片头自相矛盾（同一帧的分片总数或参考帧前后不一致）时返回错误。
    pub fn push(&mut self, now: Time, packet: VideoPacket) -> Result<Option<Frame>, Error> {
        let header = packet.header;
        header.validate()?;
        // 校验分片的数据区开头带着数据分片总数。
        let (data_count, parity) = if packet.parity {
            let mut r = Reader::new(&packet.data);
            let count = r.u16()?;
            match self.fec {
                Fec::Xor => {
                    let len_xor = r.u16()?;
                    if count == 0 || header.frag_count > count {
                        return Err(Error::Inconsistent("校验分片的分组数不合法"));
                    }
                    let xor = r.rest().to_vec();
                    (count, Some(Parity::Xor { len_xor, xor }))
                }
                Fec::Rs => {
                    let len = r.u16()?;
                    let last_len = r.u16()?;
                    let total = usize::from(count).saturating_add(usize::from(header.frag_count));
                    if count == 0 || total > 256 || last_len > len {
                        return Err(Error::Inconsistent("RS 校验分片的参数不合法"));
                    }
                    // 被截断的校验行不能参与消元。先检查再入队，避免占用行号、
                    // 刷新重组进度或挤掉仍可恢复的帧。
                    let body = r.rest();
                    if body.len() != usize::from(len) {
                        return Ok(None);
                    }
                    let data = body.to_vec();
                    (
                        count,
                        Some(Parity::Rs {
                            len,
                            last_len,
                            data,
                        }),
                    )
                }
            }
        } else {
            (header.frag_count, None)
        };

        if self.floor.is_some_and(|f| header.frame_id <= f) {
            self.stats.stale = self.stats.stale.saturating_add(1);
            return Ok(None);
        }
        // 已经收齐、在等参考帧的帧：迟到的重传或校验分片
        if self.held.contains_key(&header.frame_id) {
            self.stats.duplicates = self.stats.duplicates.saturating_add(1);
            return Ok(None);
        }
        if !self.pending.contains_key(&header.frame_id) {
            // 缓冲区满：作废最旧的帧，给新帧让位（等参考帧的也算在内）。
            let excess = self
                .pending
                .len()
                .saturating_add(self.held.len())
                .saturating_add(1)
                .saturating_sub(self.max_pending);
            for _ in 0..excess {
                let oldest = match (self.pending.keys().next(), self.held.keys().next()) {
                    (Some(a), Some(b)) => Some(*a.min(b)),
                    (a, b) => a.or(b).copied(),
                };
                if let Some(oldest) = oldest {
                    self.pending.remove(&oldest);
                    self.held.remove(&oldest);
                    self.stats.expired = self.stats.expired.saturating_add(1);
                    self.raise_floor(oldest);
                }
            }
            self.drop_stale();
            self.drop_orphans();
            if self.floor.is_some_and(|f| header.frame_id <= f) {
                self.stats.stale = self.stats.stale.saturating_add(1);
                return Ok(None);
            }
        }

        // 第一次见到这一帧：它要是参考一个从没见过、又还没交出的帧，那一帧整个丢了，请求整帧重传
        if !self.pending.contains_key(&header.frame_id) {
            self.wanted.remove(&header.frame_id);
            let r = header.ref_frame;
            // 帧号从 1 开始，0 表示“没有帧”
            let unknown = self.keyframe_grace
                && r != 0
                && r != header.frame_id
                && r < header.frame_id
                && self.floor.is_none_or(|f| r > f)
                && !self.pending.contains_key(&r)
                && !self.held.contains_key(&r);
            if unknown {
                self.wanted.entry(r).or_insert(now);
            }
        }
        let partial = self
            .pending
            .entry(header.frame_id)
            .or_insert_with(|| Partial {
                first_seen: now,
                last_progress: now,
                requested: BTreeSet::new(),
                outstanding: None,
                response: None,
                ref_frame: header.ref_frame,
                parts: vec![None; usize::from(data_count)],
                have: 0,
                parity: Vec::new(),
                arrived: 0,
            });
        if partial.parts.len() != usize::from(data_count) {
            return Err(Error::Inconsistent("同一帧的分片总数不一致"));
        }
        if partial.ref_frame != header.ref_frame {
            return Err(Error::Inconsistent("同一帧的参考帧不一致"));
        }

        if let Some(parity) = parity {
            let groups = usize::from(header.frag_count);
            if partial.parity.is_empty() {
                partial.parity = vec![None; groups];
            }
            if partial.parity.len() != groups {
                return Err(Error::Inconsistent("同一帧的校验分组数不一致"));
            }
            if let Parity::Rs { len, last_len, .. } = &parity {
                // 每条校验行都描述同一组原片。不能用后到的声明覆盖已知长度。
                if let Some(Parity::Rs {
                    len: first,
                    last_len: tail,
                    ..
                }) = partial.parity.iter().flatten().next()
                {
                    if (first, tail) != (len, last_len) {
                        return Ok(None);
                    }
                } else if partial.parts.iter().enumerate().any(|(i, part)| {
                    let expected = if i + 1 == partial.parts.len() {
                        *last_len
                    } else {
                        *len
                    };
                    part.as_ref()
                        .is_some_and(|bytes| bytes.len() != usize::from(expected))
                }) {
                    return Ok(None);
                }
            }
            let slot = partial
                .parity
                .get_mut(usize::from(header.frag_index))
                .ok_or(Error::Inconsistent("校验分组序号越界"))?;
            if slot.is_some() {
                self.stats.duplicates = self.stats.duplicates.saturating_add(1);
                return Ok(None);
            }
            *slot = Some(parity);
        } else {
            // validate() 已保证序号小于总数；这里仍然不索引，越界时按错误返回而不是 panic。
            let slot = partial
                .parts
                .get_mut(usize::from(header.frag_index))
                .ok_or(Error::Inconsistent("分片序号越界"))?;
            if let Some(previous) = slot {
                self.stats.duplicates = self.stats.duplicates.saturating_add(1);
                // 请求过的同内容副本只给其余缺片一次等待机会。不能证明发送端收过请求，
                // 不能增加收片数、复活已超时的帧或突破首片计起的总寿命。
                if *previous == packet.data
                    && partial.requested.remove(&header.frag_index)
                    && now.since(partial.outstanding.unwrap_or(partial.last_progress))
                        < self.deadline_us
                {
                    partial.outstanding = None;
                    partial.response = Some(now);
                }
                return Ok(None);
            }
            *slot = Some(packet.data);
            partial.have = partial.have.saturating_add(1);
        }

        partial.arrived = partial.arrived.saturating_add(1);
        partial.last_progress = now;
        partial.outstanding = None;

        if partial.have < partial.parts.len() && !partial.parity.is_empty() {
            let recovered = partial.recover();
            self.stats.recovered = self.stats.recovered.saturating_add(recovered);
        }
        if partial.have < partial.parts.len() {
            return Ok(None);
        }

        let Some(done) = self.pending.remove(&header.frame_id) else {
            return Ok(None);
        };
        let frame = Frame {
            frame_id: header.frame_id,
            ref_frame: done.ref_frame,
            data: Partial::join(done.parts),
            first_seen: done.first_seen,
            completed: now,
        };
        // 参考的帧还在补：先放着，它交出时跟着交出
        if self.waits(&frame) {
            self.stats.held = self.stats.held.saturating_add(1);
            self.held.insert(frame.frame_id, frame);
            return Ok(None);
        }
        let ready_start = self.ready.len();
        self.deliver(frame.frame_id);
        // 根帧与本批新增ready共同组成已交出集合，兄弟分支按帧号跟着交出。
        while let Some(next) = self
            .held
            .iter()
            .find(|(_, f)| {
                f.ref_frame == frame.frame_id
                    || self
                        .ready
                        .iter()
                        .skip(ready_start)
                        .any(|parent| parent.frame_id == f.ref_frame)
            })
            .map(|(id, _)| *id)
        {
            if let Some(f) = self.held.remove(&next) {
                self.deliver(next);
                self.ready.push_back(f);
            }
        }
        self.drop_orphans();
        Ok(Some(frame))
    }

    #[cfg(feature = "h264-recovery-preview")]
    pub(crate) fn accepts_preview(&self) -> bool {
        self.fec == Fec::Rs && self.keyframe_grace
    }

    // 只读重组，不提交片、进度、参考或交付。原有重组稍后逐字节核验预览。
    #[cfg(feature = "h264-recovery-preview")]
    pub(crate) fn try_key_preview(&self, now: Time, mut row: VideoPacket) -> Option<Frame> {
        let h = row.header;
        let id = h.frame_id;
        let p = self.pending.get(&id)?;
        let k = usize::from(h.frag_count);
        let width = row.data.len();
        if !self.accepts_preview()
            || self.floor?.checked_add(1) != Some(id)
            || !row.parity
            || h.ref_frame != id
            || h.frag_index != 0
            || !(2..=128).contains(&k)
            || p.ref_frame != id
            || !p.parity.is_empty()
            || p.parts.len() != k
            || p.have.checked_add(1) != Some(k)
            || !(1..=crate::proto::MAX_DATAGRAM).contains(&width)
        {
            return None;
        }
        let tail = p.parts.last()?.as_ref()?.len();
        if !(1..=width).contains(&tail) {
            return None;
        }
        for (i, part) in p.parts.iter().enumerate() {
            if let Some(part) = part {
                if i + 1 != k && part.len() != width {
                    return None;
                }
                for (byte, src) in row.data.iter_mut().zip(part) {
                    *byte ^= *src;
                }
            }
        }
        let mut data = Vec::with_capacity((k - 1) * width + tail);
        for part in &p.parts {
            data.extend_from_slice(part.as_deref().unwrap_or(&row.data));
        }
        Some(Frame {
            frame_id: id,
            ref_frame: id,
            data,
            first_seen: p.first_seen,
            completed: now,
        })
    }

    // Work on one partial frame only, after checking that the extra row
    // can close the gap. The real reassembler remains the source of feedback.
    #[cfg(feature = "h264-recovery-preview")]
    pub(crate) fn try_preview(&self, now: Time, extra: VideoPacket) -> Option<[Frame; 3]> {
        let id = extra.header.frame_id;
        let prev = id.checked_sub(1)?;
        let p = self.pending.get(&id)?;
        if !self.accepts_preview()
            || self.floor != Some(prev)
            || p.ref_frame != prev
            || p.parts.len() > 128
            || !extra.parity
            || extra.header.frag_index != 0
            || p.have + p.parity.iter().flatten().count() + 1 != p.parts.len()
        {
            return None;
        }
        let a = self.held.get(&id.checked_add(1)?)?;
        let b = self.held.get(&id.checked_add(2)?)?;
        // Do not preview an outdated operation when a newer frame is
        // already waiting for the very same dependency.
        if self.held.keys().next_back().copied() != Some(b.frame_id) {
            return None;
        }
        if a.ref_frame != id
            || b.ref_frame != a.frame_id
            || a.data.len() > crate::proto::MAX_DATAGRAM
            || b.data.len() > crate::proto::MAX_DATAGRAM
        {
            return None;
        }
        let m = usize::from(extra.header.frag_count);
        if p.parts.len() + m == 256 {
            // A full field has no spare coordinate. Only use row zero when missing.
            if p.parity.first().is_some_and(Option::is_some) {
                return None;
            }
            let mut trial = Self::new(self.deadline_us, 1);
            trial.fec = self.fec;
            trial.floor = self.floor;
            trial.pending.insert(id, p.clone());
            return Some([trial.push(now, extra).ok()??, a.clone(), b.clone()]);
        }
        let mut r = Reader::new(&extra.data);
        let k = usize::from(r.u16().ok()?);
        let width = usize::from(r.u16().ok()?);
        let tail = usize::from(r.u16().ok()?);
        let row = r.rest();
        if k != p.parts.len()
            || !(1..=k).contains(&m)
            || row.len() != width
            || !(1..=width).contains(&tail)
            || (!p.parity.is_empty() && p.parity.len() != m)
        {
            return None;
        }
        let mut parity = vec![None; m];
        for (slot, source) in parity.iter_mut().zip(&p.parity) {
            match source {
                None => {}
                Some(Parity::Rs {
                    len,
                    last_len,
                    data,
                }) if usize::from(*len) == width
                    && usize::from(*last_len) == tail
                    && data.len() == width =>
                {
                    *slot = Some(data.as_slice())
                }
                Some(_) => return None,
            }
        }
        let mut parts: Vec<_> = p.parts.iter().map(Option::as_deref).collect();
        let rebuilt = crate::rs::reconstruct_preview(&parts, &parity, row)?;
        for (i, data) in &rebuilt {
            let want = if *i + 1 == k { tail } else { width };
            if data.len() != width || data.iter().skip(want).any(|b| *b != 0) {
                return None;
            }
            *parts.get_mut(*i)? = Some(data.get(..want)?);
        }
        let mut bytes = Vec::with_capacity((k - 1) * width + tail);
        for (i, slot) in parts.into_iter().enumerate() {
            let part = slot?;
            if part.len() != if i + 1 == k { tail } else { width } {
                return None;
            }
            bytes.extend_from_slice(part);
        }
        let first = Frame {
            frame_id: id,
            ref_frame: prev,
            data: bytes,
            first_seen: p.first_seen,
            completed: now,
        };
        Some([first, a.clone(), b.clone()])
    }

    /// 上一次 [`Self::push`] 交出一帧时，跟着它一起能交出的帧（按顺序），每次取一个。
    pub fn take_ready(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    /// 这一帧要不要等参考帧（H.264 模式下，参考的帧还在补或也在等）。
    fn waits(&self, frame: &Frame) -> bool {
        self.keyframe_grace && frame.ref_frame != frame.frame_id && self.awaited(frame.ref_frame)
    }

    /// 这一帧还可能交出：还在补、收齐了在等，或者整个丢了、在请求整帧重传。
    fn awaited(&self, frame_id: u32) -> bool {
        self.pending.contains_key(&frame_id)
            || self.held.contains_key(&frame_id)
            || self.wanted.contains_key(&frame_id)
    }

    /// 交出 `frame_id`：比它旧的未完成帧和等着的帧都作废（新帧优先，它不需要它们）。
    fn deliver(&mut self, frame_id: u32) {
        self.raise_floor(frame_id);
        self.drop_stale();
        self.stats.delivered = self.stats.delivered.saturating_add(1);
    }

    /// 作废帧号不大于 `floor` 的未完成帧和等着的帧。
    fn drop_stale(&mut self) {
        let Some(floor) = self.floor else {
            return;
        };
        let after = floor.saturating_add(1);
        self.wanted = self.wanted.split_off(&after);
        let keep = self.pending.split_off(&after);
        let held = self.held.split_off(&after);
        let dropped = self.pending.len().saturating_add(self.held.len());
        self.stats.expired = self
            .stats
            .expired
            .saturating_add(u64::try_from(dropped).unwrap_or(u64::MAX));
        self.pending = keep;
        self.held = held;
    }

    /// 参考帧已经没了（作废）的等待帧永远解不了：作废，连同等它们的帧。
    fn drop_orphans(&mut self) {
        loop {
            let orphans: Vec<u32> = self
                .held
                .iter()
                .filter(|(_, f)| !self.awaited(f.ref_frame))
                .map(|(id, _)| *id)
                .collect();
            let Some(last) = orphans.last().copied() else {
                return;
            };
            for id in &orphans {
                self.held.remove(id);
                self.stats.expired = self.stats.expired.saturating_add(1);
            }
            self.raise_floor(last);
            self.drop_stale();
        }
    }

    /// 作废没有进展的帧，返回它们的帧号。
    ///
    /// 按“多久没收到新分片”判断，而不是按“第一个分片到了多久”：窄带宽上一个关键帧可能要
    /// 好几百毫秒才送完，只要分片还在陆续到，就不该作废它（作废了发送端只能再发一个同样大的
    /// 关键帧，永远收不齐）。另有一个硬上限：截止时间的 8 倍。
    pub fn expire(&mut self, now: Time) -> Vec<u32> {
        let deadline = self.deadline_us;
        let hard = deadline.saturating_mul(MAX_FRAME_LIFETIME_FACTOR);
        let late: Vec<u32> = self
            .pending
            .iter()
            // 关键帧（参考自己）不受总寿命限制，只要还在陆续收到分片就继续等：它是恢复画面的唯一途径，
            // 窄带宽上一个关键帧本来就要传一两秒（400 kbps 传 96 KB 约 2 秒）。按总寿命作废的话
            // 永远收不齐，发送端又重发新的关键帧，画面始终出不来。没有进展时照常作废。
            // 关键帧“没有进展”的判定也放宽到总寿命上限：排队严重时 QUIC 的拥塞窗口要等确认，
            // 分片会成批到达、中间停顿几百毫秒（400 kbps、排队 1 秒时实测如此）。
            .filter(|(id, p)| {
                let key = self.keyframe_grace && p.ref_frame == **id;
                let active = p.last_progress.max(p.response.unwrap_or(p.last_progress));
                let stalled = now.since(active) >= if key { hard } else { deadline };
                stalled || (!key && now.since(p.first_seen) >= hard)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in &late {
            self.pending.remove(id);
            self.stats.expired = self.stats.expired.saturating_add(1);
            self.raise_floor(*id);
        }
        // 请求了整帧重传、截止时间内一个分片都没等到：作废（等它的帧跟着作废，发送端据此补关键帧）
        let gone: Vec<u32> = self
            .wanted
            .iter()
            .filter(|(_, at)| now.since(**at) >= deadline)
            .map(|(id, _)| *id)
            .collect();
        for id in &gone {
            self.wanted.remove(id);
            self.stats.expired = self.stats.expired.saturating_add(1);
            self.raise_floor(*id);
        }
        // 帧号低于最新作废帧的其余未完成帧也不可能再交付；等着作废帧的帧也解不了。
        self.drop_stale();
        self.drop_orphans();
        late
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packets(frame_id: u32, len: usize, mtu: usize) -> Vec<VideoPacket> {
        let data: Vec<u8> = (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect();
        fragment(frame_id, frame_id.saturating_sub(1), &data, mtu).unwrap()
    }

    #[test]
    fn fragment_sizes() {
        assert_eq!(packets(1, 0, 100).len(), 1);
        assert_eq!(packets(1, 1, 100).len(), 1);
        assert_eq!(packets(1, 100, 100).len(), 1);
        assert_eq!(packets(1, 101, 100).len(), 2);
        let p = packets(1, 250, 100);
        assert_eq!(p.len(), 3);
        assert_eq!(p[2].data.len(), 50);
        assert!(p.iter().all(|x| x.header.frag_count == 3));
        assert_eq!(
            fragment(1, 0, b"x", 0),
            Err(Error::InvalidArgument("max_payload 不能为 0"))
        );
        assert!(matches!(
            fragment(1, 0, &vec![0u8; 70_000], 1),
            Err(Error::PayloadTooLarge { .. })
        ));
        // 恰好 65535 片是允许的上限
        assert_eq!(fragment(1, 0, &vec![0u8; 65_535], 1).unwrap().len(), 65_535);
    }

    #[test]
    fn single_packet_retains_its_payload_and_empty_frames_still_complete() {
        for len in [0, 17, 100] {
            let mut r = Reassembler::new(50_000, 4);
            let packet = packets(1, len, 100).pop().unwrap();
            let original = packet.data.as_ptr();
            let frame = r.push(Time(5), packet).unwrap().unwrap();
            assert_eq!(frame.data.len(), len);
            assert_eq!(frame.data.as_ptr(), original);
        }
    }

    #[test]
    fn truncated_rs_row_can_be_replaced_without_corrupting_a_keyframe() {
        let parts = packets(1, 250, 100);
        let rows = rs_parity_for(&parts, 500);
        let expected: Vec<_> = parts.iter().flat_map(|p| p.data.clone()).collect();
        for extra in [false, true] {
            let mut r = Reassembler::new(50_000, 4);
            r.set_fec(Fec::Rs);
            let mut bad = rows[0].clone();
            if extra {
                bad.data.push(1);
            } else {
                bad.data.pop();
            }
            assert!(r.push(Time(1), bad).unwrap().is_none());
            assert!(r.progress(1).is_empty());
            assert!(r.push(Time(2), parts[2].clone()).unwrap().is_none());
            assert!(r.push(Time(3), rows[1].clone()).unwrap().is_none());
            assert_eq!(r.stats().recovered, 0);
            let frame = r.push(Time(4), rows[0].clone()).unwrap().unwrap();
            assert_eq!(frame.data, expected);
            assert_eq!(frame.first_seen, Time(2));
            assert_eq!(r.stats().recovered, 2);
        }
    }

    #[test]
    fn conflicting_rs_tail_lengths_do_not_truncate_a_keyframe() {
        let parts = packets(1, 250, 100);
        let rows = rs_parity_for(&parts, 500);
        let expected: Vec<_> = parts.iter().flat_map(|p| p.data.clone()).collect();
        let mut r = Reassembler::new(50_000, 4);
        r.set_fec(Fec::Rs);
        let mut bad = rows[1].clone();
        bad.data[4..6].copy_from_slice(&49u16.to_be_bytes());
        assert!(r.push(Time(1), parts[0].clone()).unwrap().is_none());
        assert!(r.push(Time(2), rows[0].clone()).unwrap().is_none());
        assert!(r.push(Time(3), bad).unwrap().is_none());
        assert_eq!(r.stats().recovered, 0);
        let frame = r.push(Time(4), rows[1].clone()).unwrap().unwrap();
        assert_eq!(frame.data, expected);
    }

    #[test]
    fn rs_length_conflict_preserves_originals_in_either_order() {
        let parts = packets(1, 250, 100);
        let rows = rs_parity_for(&parts, 500);
        let expected: Vec<_> = parts.iter().flat_map(|p| p.data.clone()).collect();
        for first in [false, true] {
            let mut r = Reassembler::new(50_000, 4);
            r.set_fec(Fec::Rs);
            let mut bad = rows[1].clone();
            bad.data[4..6].copy_from_slice(&49u16.to_be_bytes());
            let mut packets = [parts[2].clone(), bad];
            if first {
                packets.reverse();
            }
            for p in packets {
                assert!(r.push(Time(1), p).unwrap().is_none());
            }
            assert!(r.push(Time(2), parts[0].clone()).unwrap().is_none());
            let frame = r.push(Time(3), parts[1].clone()).unwrap().unwrap();
            assert_eq!(frame.data, expected);
            assert_eq!(r.stats().recovered, 0);
        }
    }

    #[test]
    fn rs_invalid_padding_cannot_commit_partial_recovery() {
        let parts = packets(1, 250, 100);
        let mut rows = rs_parity_for(&parts, 500);
        rows[0].data[RS_PARITY_PREFIX + 99] ^= 1;
        let mut r = Reassembler::new(50_000, 4);
        r.set_fec(Fec::Rs);
        assert!(r.push(Time(1), parts[0].clone()).unwrap().is_none());
        for p in rows {
            assert!(r.push(Time(2), p).unwrap().is_none());
        }
        assert_eq!(r.stats().recovered, 0);
        assert_eq!(r.missing(Time(3), 0, 3), vec![(1, 1), (1, 2)]);
    }

    #[test]
    fn sparse_rs_parity_waits_for_enough_rows_and_preserves_a_short_tail() {
        let mut r = Reassembler::new(50_000, 4);
        r.set_fec(Fec::Rs);
        let data = packets(1, 501, 100);
        let parity = rs_parity_for(&data, 500);
        for packet in [
            &parity[2], &data[4], &data[0], &data[1], &data[3], &parity[2],
        ] {
            assert!(r.push(Time(1), packet.clone()).unwrap().is_none());
        }
        assert_eq!(r.stats().recovered, 0);
        assert_eq!(r.stats().duplicates, 1);
        assert_eq!(r.missing(Time(2), 0, 8), vec![(1, 2), (1, 5)]);
        let frame = r.push(Time(3), parity[0].clone()).unwrap().unwrap();
        assert_eq!(r.stats().recovered, 2);
        assert_eq!(
            frame.data,
            data.into_iter().flat_map(|p| p.data).collect::<Vec<_>>()
        );
    }

    #[test]
    fn xor_recovers_only_the_group_that_reached_one_hole() {
        let mut r = Reassembler::new(50_000, 4);
        let data = packets(1, 511, 100);
        let parity = parity_for(&data, 300);
        for packet in [&parity[1], &parity[0], &data[5], &data[4]] {
            assert!(r.push(Time(1), packet.clone()).unwrap().is_none());
        }
        assert_eq!(r.stats().recovered, 0);
        assert!(r.push(Time(2), data[0].clone()).unwrap().is_none());
        assert_eq!(r.stats().recovered, 1);
        assert_eq!(r.missing(Time(3), 0, 8), vec![(1, 1), (1, 3)]);
        let frame = r.push(Time(4), data[1].clone()).unwrap().unwrap();
        assert_eq!(r.stats().recovered, 2);
        assert_eq!(
            frame.data,
            data.into_iter().flat_map(|p| p.data).collect::<Vec<_>>()
        );
    }

    #[test]
    fn reassembles_out_of_order_and_ignores_duplicates() {
        let mut r = Reassembler::new(50_000, 4);
        let mut p = packets(5, 250, 100);
        p.reverse();
        assert_eq!(r.push(Time(10), p[0].clone()).unwrap(), None);
        assert_eq!(r.push(Time(11), p[0].clone()).unwrap(), None);
        assert_eq!(r.stats().duplicates, 1);
        assert_eq!(r.push(Time(12), p[1].clone()).unwrap(), None);
        assert_eq!(r.pending(), 1);
        let frame = r.push(Time(20), p[2].clone()).unwrap().unwrap();
        assert_eq!(frame.frame_id, 5);
        assert_eq!(frame.ref_frame, 4);
        assert_eq!(frame.data.len(), 250);
        assert_eq!(frame.data[249], 249);
        assert_eq!((frame.first_seen, frame.completed), (Time(10), Time(20)));
        assert_eq!(r.pending(), 0);
        // 已交付帧的迟到分片
        assert_eq!(r.push(Time(21), p[0].clone()).unwrap(), None);
        assert_eq!(r.stats().stale, 1);
        assert_eq!(r.stats().delivered, 1);
    }

    #[test]
    fn newer_complete_frame_supersedes_older_partial() {
        let mut r = Reassembler::new(50_000, 4);
        let old = packets(1, 200, 100);
        r.push(Time(0), old[0].clone()).unwrap();
        let newer = packets(3, 50, 100);
        let future = packets(9, 200, 100);
        r.push(Time(1), future[0].clone()).unwrap();
        assert!(r.push(Time(2), newer[0].clone()).unwrap().is_some());
        assert_eq!(r.stats().expired, 1); // 帧 1 作废
        assert_eq!(r.pending(), 1); // 帧 9 保留
        assert_eq!(r.push(Time(3), old[1].clone()).unwrap(), None);
        assert_eq!(r.stats().stale, 1);
        assert!(r.push(Time(4), future[1].clone()).unwrap().is_some());
    }

    #[test]
    fn h264_frames_wait_for_their_reference_and_come_out_in_order() {
        let mut r = Reassembler::new(50_000, 8);
        r.set_keyframe_grace(true);
        // 帧 1 缺一片（在等重传）；参考它的帧 2、3 先收齐：放着等，不把帧 1 作废
        let one = packets(1, 200, 100);
        r.push(Time(0), one[0].clone()).unwrap();
        assert_eq!(
            r.push(Time(1), packets(2, 50, 100)[0].clone()).unwrap(),
            None
        );
        assert_eq!(
            r.push(Time(2), packets(3, 50, 100)[0].clone()).unwrap(),
            None
        );
        assert_eq!(r.stats().held, 2);
        assert_eq!(r.stats().expired, 0);
        // 等着的帧又收到分片（重传、校验）：算重复
        assert_eq!(
            r.push(Time(3), packets(2, 50, 100)[0].clone()).unwrap(),
            None
        );
        assert_eq!(r.stats().duplicates, 1);
        // 帧 1 的重传到了：1、2、3 按顺序交出
        assert_eq!(
            r.push(Time(4), one[1].clone()).unwrap().map(|f| f.frame_id),
            Some(1)
        );
        assert_eq!(r.take_ready().map(|f| f.frame_id), Some(2));
        assert_eq!(r.take_ready().map(|f| f.frame_id), Some(3));
        assert_eq!(r.take_ready(), None);
        assert_eq!(r.floor(), Some(3));
        assert_eq!(r.stats().delivered, 3);

        // 参考帧补不回来（超时作废）：等它的帧跟着作废，发送端据此补关键帧
        r.push(
            Time(10),
            fragment(5, 3, &[1u8; 200], 100).unwrap()[0].clone(),
        )
        .unwrap();
        assert_eq!(
            r.push(Time(11), packets(6, 50, 100)[0].clone()).unwrap(),
            None
        );
        assert_eq!(
            r.push(Time(12), packets(7, 50, 100)[0].clone()).unwrap(),
            None
        );
        assert_eq!(r.expire(Time(50_010)), vec![5]);
        assert_eq!(r.floor(), Some(7));
        assert_eq!(r.stats().expired, 3);
        assert_eq!(r.take_ready(), None);

        // 关键帧收齐：不需要更旧的帧，在补的和等着的都作废
        r.push(
            Time(20),
            fragment(10, 7, &[1u8; 200], 100).unwrap()[0].clone(),
        )
        .unwrap();
        assert_eq!(
            r.push(Time(21), packets(11, 50, 100)[0].clone()).unwrap(),
            None
        );
        let key = fragment(12, 12, &[1u8; 50], 100).unwrap();
        assert_eq!(
            r.push(Time(22), key[0].clone())
                .unwrap()
                .map(|f| f.frame_id),
            Some(12)
        );
        assert_eq!(r.take_ready(), None);
        assert_eq!(r.stats().expired, 5);
        assert_eq!(r.pending(), 0);

        // 缓冲区满：等着的帧也算；作废最旧的未完成帧时，等它的帧跟着作废
        let mut r = Reassembler::new(1_000_000, 2);
        r.set_keyframe_grace(true);
        r.push(
            Time(0),
            fragment(20, 0, &[1u8; 200], 100).unwrap()[0].clone(),
        )
        .unwrap();
        assert_eq!(
            r.push(Time(1), packets(21, 50, 100)[0].clone()).unwrap(),
            None
        );
        r.push(Time(2), packets(22, 200, 100)[0].clone()).unwrap();
        assert_eq!(r.floor(), Some(21));
        assert_eq!(r.stats().expired, 2);
        assert_eq!(r.pending(), 1);
        // 不打开（块编码）：新帧收齐照旧作废更旧的未完成帧
        let mut r = Reassembler::new(50_000, 8);
        r.push(Time(0), packets(1, 200, 100)[0].clone()).unwrap();
        assert!(r
            .push(Time(1), packets(2, 50, 100)[0].clone())
            .unwrap()
            .is_some());
        assert_eq!(r.stats().held, 0);
        assert_eq!(r.stats().expired, 1);
    }

    #[test]
    fn a_frame_lost_entirely_is_requested_whole_and_its_successors_wait_for_it() {
        let mut r = Reassembler::new(50_000, 8);
        r.set_keyframe_grace(true);
        r.push(Time(0), packets(1, 50, 100)[0].clone()).unwrap();
        // 帧 2 一个分片都没到；帧 3（参考帧 2）收齐了：先放着，请求帧 2 整帧重传
        assert_eq!(
            r.push(Time(10), packets(3, 50, 100)[0].clone()).unwrap(),
            None
        );
        assert_eq!(r.missing(Time(10), 0, 8), vec![(2, WHOLE_FRAME)]);
        assert!(r.missing(Time(10), 5, 8).is_empty(), "刚发现：可能只是乱序");
        // 帧 2 重传到了：2、3 按顺序交出
        assert_eq!(
            r.push(Time(60), packets(2, 50, 100)[0].clone())
                .unwrap()
                .map(|f| f.frame_id),
            Some(2)
        );
        assert_eq!(r.take_ready().map(|f| f.frame_id), Some(3));
        assert!(r.missing(Time(60), 0, 8).is_empty());
        // 整帧重传等不来（截止时间内一个分片都没到）：作废，等它的帧跟着作废
        r.push(Time(100), packets(5, 50, 100)[0].clone()).unwrap();
        assert_eq!(r.missing(Time(100), 0, 8), vec![(4, WHOLE_FRAME)]);
        let _ = r.expire(Time(50_099));
        assert_eq!(r.floor(), Some(3));
        let _ = r.expire(Time(50_100));
        assert_eq!(r.floor(), Some(5));
        assert!(r.missing(Time(50_100), 0, 8).is_empty());
        // 帧 7 参考没见过的帧 6：请求；接着来了参考已交出的帧 5 的帧 8（编码器换了参考）：它交出后，
        // 帧 6、7 都用不着了，不再请求
        r.push(Time(50_200), packets(7, 50, 100)[0].clone())
            .unwrap();
        assert_eq!(r.missing(Time(50_200), 0, 8), vec![(6, WHOLE_FRAME)]);
        let eight = fragment(8, 5, &[1u8; 50], 100).unwrap();
        assert!(r.push(Time(50_201), eight[0].clone()).unwrap().is_some());
        assert!(r.missing(Time(50_300), 0, 8).is_empty());
        // 不打开（块编码）：不请求整帧
        let mut r = Reassembler::new(50_000, 8);
        r.push(Time(0), packets(1, 50, 100)[0].clone()).unwrap();
        r.push(Time(1), packets(3, 200, 100)[0].clone()).unwrap();
        assert!(r
            .missing(Time(1), 0, 8)
            .iter()
            .all(|(_, frag)| *frag != WHOLE_FRAME));
    }

    #[test]
    fn activity_duplicate_data_parity_or_rejected_header_cannot_extend_deadline() {
        let parts = packets(3, 400, 100);
        let parity = parity_for(&parts, 250);
        let mut invalid = parts[1].clone();
        invalid.header.ref_frame = 1;
        for (first, later, reject) in [
            (&parts[0], &parts[0], false),
            (&parity[0], &parity[0], false),
            (&parts[0], &invalid, true),
        ] {
            let mut r = Reassembler::new(1000, 4);
            r.push(Time(0), first.clone()).unwrap();
            assert_eq!(r.push(Time(999), later.clone()).is_err(), reject);
            assert_eq!(r.progress(1), [(3, PROGRESS | 1)]);
            assert_eq!(r.expire(Time(1000)), [3]);
        }
    }

    #[test]
    fn activity_fresh_parity_resets_grace_once_even_for_a_slow_key() {
        let key = fragment(5, 5, &[7u8; 400], 100).unwrap();
        let parity = parity_for(&key, 250);
        let mut r = Reassembler::new(1000, 4);
        r.set_keyframe_grace(true);
        r.push(Time(0), key[0].clone()).unwrap();
        r.push(Time(7999), parity[0].clone()).unwrap();
        assert!(r.expire(Time(8000)).is_empty());
        r.push(Time(15998), parity[0].clone()).unwrap();
        assert_eq!(r.stats().duplicates, 1);
        assert_eq!(r.expire(Time(15999)), [5]);
    }

    #[test]
    fn deadline_expiry() {
        let mut r = Reassembler::new(1000, 4);
        r.push(Time(0), packets(1, 200, 100)[0].clone()).unwrap();
        r.push(Time(600), packets(2, 200, 100)[0].clone()).unwrap();
        assert!(r.expire(Time(999)).is_empty());
        assert_eq!(r.expire(Time(1000)), vec![1]);
        assert_eq!(r.pending(), 1);
        assert_eq!(r.expire(Time(1600)), vec![2]);
        assert_eq!(r.stats().expired, 2);
        assert_eq!(r.pending(), 0);
    }

    #[test]
    fn slow_keyframes_survive_while_they_keep_arriving() {
        // 截止时间 1 ms，总寿命上限 8 ms；分片每 0.5 ms 到一个，一共 20 个，要 10 ms
        let key = fragment(5, 5, &[7u8; 2000], 100).unwrap();
        // 更旧的增量帧（发送端在关键帧送达前不发更新的帧）
        let delta = fragment(4, 3, &[7u8; 2000], 100).unwrap();
        let mut r = Reassembler::new(1000, 4);
        r.set_keyframe_grace(true);
        let mut done = None;
        for (i, (k, d)) in key.into_iter().zip(delta).enumerate() {
            let t = Time(u64::try_from(i).unwrap() * 500);
            let _ = r.expire(t);
            if let Some(f) = r.push(t, k).unwrap() {
                done = Some(f);
            }
            let _ = r.push(t, d);
        }
        // 关键帧收齐了；同样慢的增量帧超过总寿命被作废
        assert!(done.is_some_and(|f| f.frame_id == 5));
        assert!(r.stats().expired >= 1);
        // 关键帧长时间（总寿命上限）没有进展时照常作废
        let mut r = Reassembler::new(1000, 4);
        r.set_keyframe_grace(true);
        r.push(
            Time(0),
            fragment(3, 3, &[1u8; 300], 100).unwrap()[0].clone(),
        )
        .unwrap();
        assert!(r.expire(Time(7999)).is_empty());
        assert_eq!(r.expire(Time(8000)), vec![3]);
        // 不打开宽限（块编码）：参考自己的帧也按普通帧作废
        let mut r = Reassembler::new(1000, 4);
        r.push(
            Time(0),
            fragment(3, 3, &[1u8; 300], 100).unwrap()[0].clone(),
        )
        .unwrap();
        assert_eq!(r.expire(Time(1000)), vec![3]);
    }

    #[test]
    fn expiry_drops_older_frames_below_floor() {
        // 帧 2 先到并超时，帧 1 后到但更旧：帧 2 作废后帧 1 也不可能再交付。
        let mut r = Reassembler::new(1000, 4);
        r.push(Time(0), packets(2, 200, 100)[0].clone()).unwrap();
        r.push(Time(900), packets(1, 200, 100)[0].clone()).unwrap();
        assert_eq!(r.expire(Time(1000)), vec![2]);
        assert_eq!(r.pending(), 0);
        assert_eq!(r.stats().expired, 2);
    }

    #[test]
    fn buffer_full_evicts_oldest() {
        let mut r = Reassembler::new(1_000_000, 0); // 至少 1
        r.push(Time(0), packets(1, 200, 100)[0].clone()).unwrap();
        r.push(Time(1), packets(2, 200, 100)[0].clone()).unwrap();
        assert_eq!(r.pending(), 1);
        assert_eq!(r.stats().expired, 1);
        // 帧号低于已作废帧的新帧直接算迟到
        let mut r = Reassembler::new(1_000_000, 1);
        r.push(Time(0), packets(5, 200, 100)[0].clone()).unwrap();
        assert_eq!(
            r.push(Time(1), packets(3, 200, 100)[0].clone()).unwrap(),
            None
        );
        assert_eq!(r.stats().stale, 1);
        assert_eq!(r.pending(), 0);
    }

    #[test]
    fn inconsistent_headers_are_rejected() {
        let mut r = Reassembler::new(1000, 4);
        let p = packets(1, 250, 100);
        r.push(Time(0), p[0].clone()).unwrap();

        let mut wrong_count = p[1].clone();
        wrong_count.header.frag_count = 5;
        assert_eq!(
            r.push(Time(1), wrong_count),
            Err(Error::Inconsistent("同一帧的分片总数不一致"))
        );
        let mut wrong_ref = p[1].clone();
        wrong_ref.header.ref_frame = 77;
        assert_eq!(
            r.push(Time(1), wrong_ref),
            Err(Error::Inconsistent("同一帧的参考帧不一致"))
        );
        let mut bad_index = p[1].clone();
        bad_index.header.frag_index = 3;
        assert_eq!(
            r.push(Time(1), bad_index),
            Err(Error::InvalidFragment { index: 3, count: 3 })
        );
        let mut zero = p[1].clone();
        zero.header.frag_count = 0;
        assert!(matches!(
            r.push(Time(1), zero),
            Err(Error::InvalidFragment { .. })
        ));
    }

    #[test]
    fn parity_recovers_one_loss_per_group() {
        // 6 个数据分片，50% 冗余 → 3 组，每组 2 个成员（0,3）（1,4）（2,5）
        let data = packets(7, 550, 100);
        assert_eq!(data.len(), 6);
        let parity = parity_for(&data, 500);
        assert_eq!(parity.len(), 3);
        assert!(parity.iter().all(|p| p.parity && p.header.frag_count == 3));

        // 每组各丢一个（包括长度不同的最后一片）：全部恢复
        let mut r = Reassembler::new(50_000, 4);
        for i in [0usize, 1, 2] {
            assert_eq!(r.push(Time(0), data[i].clone()).unwrap(), None);
        }
        assert_eq!(r.push(Time(1), parity[0].clone()).unwrap(), None);
        assert_eq!(r.push(Time(1), parity[1].clone()).unwrap(), None);
        let frame = r.push(Time(2), parity[2].clone()).unwrap().unwrap();
        assert_eq!(frame.data.len(), 550);
        let expected: Vec<u8> = (0..550).map(|i| u8::try_from(i % 251).unwrap()).collect();
        assert_eq!(frame.data, expected);
        assert_eq!(r.stats().recovered, 3);

        // 校验分片先到、数据分片后到也可以
        let mut r = Reassembler::new(50_000, 4);
        for p in &parity {
            r.push(Time(0), p.clone()).unwrap();
        }
        assert_eq!(r.pending(), 1);
        for i in [3usize, 4] {
            r.push(Time(1), data[i].clone()).unwrap();
        }
        assert!(r.push(Time(2), data[5].clone()).unwrap().is_some());

        // 同一组丢两个：恢复不了，等重传
        let mut r = Reassembler::new(50_000, 4);
        for i in [1usize, 2, 4, 5] {
            r.push(Time(0), data[i].clone()).unwrap();
        }
        for p in &parity {
            assert_eq!(r.push(Time(1), p.clone()).unwrap(), None);
        }
        assert_eq!(r.stats().recovered, 0);
        assert_eq!(r.missing(Time(1), 0, 10), vec![(7, 0), (7, 3)]);
        // 重传来了一个，另一个靠校验恢复
        assert!(r.push(Time(2), data[0].clone()).unwrap().is_some());
        assert_eq!(r.stats().recovered, 1);
        // 重复的校验分片
        let mut r = Reassembler::new(50_000, 4);
        r.push(Time(0), parity[0].clone()).unwrap();
        r.push(Time(0), parity[0].clone()).unwrap();
        assert_eq!(r.stats().duplicates, 1);
    }

    #[test]
    fn rs_counts_only_distinct_accepted_shards_until_the_last_one() {
        // 首片、尾片和满域边界。先倒序接收校验，再倒序接收原片，短尾片始终由 RS 恢复。
        for (k, m) in [(1usize, 1usize), (2, 1), (25, 4), (200, 30), (255, 1)] {
            let data = packets(7, k * 16 - 7, 16);
            let ratio = u16::try_from(m * 1000 / k).unwrap();
            let parity = rs_parity_for(&data, ratio);
            assert_eq!(parity.len(), m);
            let mut r = Reassembler::new(1_000_000, 4);
            r.set_fec(Fec::Rs);
            let mut short = parity[0].clone();
            short.data.pop();
            assert!(r.push(Time(0), short).unwrap().is_none());
            assert!(r.progress(1).is_empty());
            let mut wire = parity.iter().rev().chain(data[..k - m].iter().rev());
            for n in 1..k {
                let part = wire.next().unwrap();
                for _ in 0..2 {
                    assert!(r.push(Time(1), part.clone()).unwrap().is_none());
                    assert_eq!(r.progress(1), [(7, PROGRESS | u16::try_from(n).unwrap())]);
                    assert_eq!(r.stats().recovered, 0);
                }
            }
            let frame = r
                .push(Time(2), wire.next().unwrap().clone())
                .unwrap()
                .unwrap();
            assert_eq!(
                frame.data,
                data.iter()
                    .flat_map(|p| &p.data)
                    .copied()
                    .collect::<Vec<_>>()
            );
            assert_eq!(r.stats().duplicates, u64::try_from(k - 1).unwrap());
            assert_eq!(r.stats().recovered, u64::try_from(m).unwrap());
        }
    }

    // cargo test --release -p peerdesk-core bench_rs_incomplete_gate -- --ignored --nocapture
    // 只计从首个校验行到第 k-1 个不同分片的判断成本，不含接包、解码或实际恢复。
    #[test]
    #[ignore = "release 微基准，手动运行"]
    #[allow(clippy::print_stdout)]
    fn bench_rs_incomplete_gate() {
        use std::hint::black_box;
        use std::time::Instant;

        fn old(p: &Partial) -> bool {
            let missing = p.parts.len().saturating_sub(p.have);
            missing <= p.parity.len()
                && (missing <= 1
                    || p.parity
                        .iter()
                        .flatten()
                        .filter(|row| matches!(row, Parity::Rs { .. }))
                        .take(missing)
                        .count()
                        >= missing)
        }

        const REPEATS: u128 = 500;
        fn measure(states: &[Partial], check: impl Fn(&Partial) -> bool) -> u128 {
            let start = Instant::now();
            for _ in 0..REPEATS {
                for state in states {
                    black_box(check(black_box(state)));
                }
            }
            start.elapsed().as_nanos() / REPEATS
        }

        for (k, ratio) in [(25, 150), (200, 150), (128, 1000)] {
            let data = packets(7, k * 16 - 7, 16);
            let parity = rs_parity_for(&data, ratio);
            let m = parity.len();
            let mut r = Reassembler::new(1_000_000, 4);
            r.set_fec(Fec::Rs);
            let mut states = Vec::new();
            for p in data.iter().take(k - m).chain(parity.iter().rev().skip(1)) {
                assert!(r.push(Time(1), p.clone()).unwrap().is_none());
                if p.parity {
                    let state = &r.pending[&7];
                    assert!(!old(state) && !state.enough_for_rs());
                    states.push(state.clone());
                }
            }
            assert_eq!(states.len(), m - 1);
            let mut before = [0; 11];
            let mut after = [0; 11];
            for i in 0..before.len() {
                if i % 2 == 0 {
                    before[i] = measure(&states, old);
                    after[i] = measure(&states, Partial::enough_for_rs);
                } else {
                    after[i] = measure(&states, Partial::enough_for_rs);
                    before[i] = measure(&states, old);
                }
            }
            before.sort_unstable();
            after.sort_unstable();
            println!(
                "k={k} m={m} gate_ns_per_frame median old={} new={}",
                before[5], after[5]
            );
        }
    }

    #[test]
    fn rs_parity_rebuilds_several_losses_in_one_frame() {
        // 10 个数据分片（最后一片短），30% 冗余 → 3 个校验分片；丢 3 个数据分片照样收齐
        let data = packets(7, 950, 100);
        assert_eq!(data.len(), 10);
        let parity = rs_parity_for(&data, 300);
        assert_eq!(parity.len(), 3);
        let mut r = Reassembler::new(1_000_000, 4);
        r.set_fec(Fec::Rs);
        let mut done = None;
        for (i, p) in data.iter().enumerate() {
            if [1, 4, 9].contains(&i) {
                continue;
            }
            assert!(r.push(Time(1), p.clone()).unwrap().is_none());
        }
        for p in &parity {
            if let Some(f) = r.push(Time(2), p.clone()).unwrap() {
                done = Some(f);
            }
        }
        let frame = done.unwrap();
        let expected: Vec<u8> = data.iter().flat_map(|p| p.data.clone()).collect();
        assert_eq!(frame.data, expected);
        assert_eq!(r.stats().recovered, 3);
        // 丢 4 个、只有 3 个校验分片：收不齐（等重传）
        let mut r = Reassembler::new(1_000_000, 4);
        r.set_fec(Fec::Rs);
        for (i, p) in data.iter().enumerate() {
            if ![0, 1, 2, 3].contains(&i) {
                r.push(Time(1), p.clone()).unwrap();
            }
        }
        for p in &parity {
            assert!(r.push(Time(2), p.clone()).unwrap().is_none());
        }
        // 被篡改的校验分片（长度字段说的比实际数据长）：不“还原”出错误的内容
        let mut r = Reassembler::new(1_000_000, 4);
        r.set_fec(Fec::Rs);
        for (i, p) in data.iter().enumerate() {
            if i != 1 {
                r.push(Time(1), p.clone()).unwrap();
            }
        }
        let mut lying = parity[0].clone();
        lying.data[2] = 0x7f; // 分片长度 0x7f..
        lying.data[3] = 0xff;
        assert!(r.push(Time(2), lying).unwrap().is_none());
        assert_eq!(r.stats().recovered, 0);
        // 不合法的 RS 校验分片：报错
        let mut bad = parity[0].clone();
        bad.data[4] = 0xff; // 最后一片长度 > 分片长度
        bad.data[5] = 0xff;
        let mut r = Reassembler::new(1_000_000, 4);
        r.set_fec(Fec::Rs);
        assert!(r.push(Time(1), bad).is_err());
        // 没有数据分片 / 比例为 0 / 一帧超过 256 个分片：不生成
        assert!(rs_parity_for(&[], 300).is_empty());
        assert!(rs_parity_for(&packets(8, 3000, 10), 300).is_empty());
        assert!(rs_parity_for(&data, 0).is_empty());
    }

    #[test]
    fn parity_ratios() {
        let data = packets(1, 1000, 100); // 10 片
        assert!(parity_for(&data, 0).is_empty());
        assert_eq!(parity_for(&data, 1).len(), 1);
        assert_eq!(parity_for(&data, 100).len(), 1);
        assert_eq!(parity_for(&data, 101).len(), 2);
        assert_eq!(parity_for(&data, 1000).len(), 10);
        assert_eq!(parity_for(&data, 5000).len(), 10, "至多每片一个");
        assert!(parity_for(&[], 500).is_empty());
        // 单分片帧：校验分片就是它的副本
        let one = packets(2, 40, 100);
        let p = parity_for(&one, 200);
        assert_eq!(p.len(), 1);
        let mut r = Reassembler::new(1000, 4);
        let frame = r.push(Time(0), p[0].clone()).unwrap().unwrap();
        assert_eq!(frame.data, one[0].data);
        // 输入里混着校验分片时只看数据分片
        let mut mixed = data.clone();
        mixed.extend(parity_for(&data, 200));
        assert_eq!(parity_for(&mixed, 200).len(), 2);
    }

    #[test]
    fn malformed_parity_is_rejected_or_ignored() {
        let data = packets(3, 300, 100);
        let parity = parity_for(&data, 1000);
        let mut r = Reassembler::new(1000, 4);
        r.push(Time(0), data[0].clone()).unwrap();

        let mut truncated = parity[0].clone();
        truncated.data.truncate(3);
        assert!(matches!(
            r.push(Time(0), truncated),
            Err(Error::Truncated { .. })
        ));
        let mut zero = parity[0].clone();
        zero.data[..2].copy_from_slice(&[0, 0]);
        assert!(matches!(r.push(Time(0), zero), Err(Error::Inconsistent(_))));
        let mut wrong_count = parity[0].clone();
        wrong_count.data[..2].copy_from_slice(&[0, 9]);
        assert_eq!(
            r.push(Time(0), wrong_count),
            Err(Error::Inconsistent("同一帧的分片总数不一致"))
        );
        // 组数比数据分片还多
        let mut too_many = parity[0].clone();
        too_many.header.frag_count = 4;
        assert!(matches!(
            r.push(Time(0), too_many),
            Err(Error::Inconsistent(_))
        ));
        // 组数前后不一致
        r.push(Time(0), parity[0].clone()).unwrap();
        let mut other = parity[1].clone();
        other.header.frag_count = 2;
        assert_eq!(
            r.push(Time(0), other),
            Err(Error::Inconsistent("同一帧的校验分组数不一致"))
        );
        // 长度异或与数据对不上：不恢复，也不崩溃
        let mut r = Reassembler::new(1000, 4);
        let mut lying = parity[1].clone();
        lying.data[2..4].copy_from_slice(&[0xff, 0xff]);
        assert_eq!(r.push(Time(0), lying).unwrap(), None);
        assert_eq!(r.stats().recovered, 0);
    }

    #[test]
    fn progress_reports_how_many_fragments_of_each_pending_frame_arrived() {
        let mut r = Reassembler::new(50_000, 8);
        assert!(r.progress(4).is_empty());
        let a = packets(1, 400, 100);
        let b = packets(2, 400, 100);
        r.push(Time(0), a[0].clone()).unwrap();
        r.push(Time(10), a[2].clone()).unwrap();
        // 重复的分片不算
        r.push(Time(20), a[2].clone()).unwrap();
        r.push(Time(30), b[1].clone()).unwrap();
        // 最新的帧在前；标记的最高位是 1，低 15 位是到了几片
        assert_eq!(r.progress(4), vec![(2, PROGRESS | 1), (1, PROGRESS | 2)]);
        assert_eq!(r.progress(1), vec![(2, PROGRESS | 1)]);
        // 重传请求不受影响：照旧缺的全要
        assert_eq!(r.missing(Time(1_000), 500, 10).len(), 5);
    }

    #[test]
    fn missing_respects_age_and_limit() {
        let mut r = Reassembler::new(50_000, 4);
        let a = packets(1, 400, 100);
        let b = packets(2, 400, 100);
        r.push(Time(0), a[0].clone()).unwrap();
        r.push(Time(900), b[3].clone()).unwrap();
        assert_eq!(r.missing(Time(1000), 500, 10), vec![(1, 1), (1, 2), (1, 3)]);
        assert_eq!(
            r.missing(Time(1000), 0, 4),
            vec![(1, 1), (1, 2), (1, 3), (2, 0)]
        );
        assert!(r.missing(Time(1000), 5000, 10).is_empty());
        assert_eq!(r.floor(), None);
        r.expire(Time(60_000));
        assert_eq!(r.floor(), Some(2));
    }

    #[test]
    fn complete_siblings_share_a_late_base_in_either_arrival_order() {
        let one: &[u8] = b"shared-base-one";
        let two: &[u8] = b"dependent-two";
        let three: &[u8] = b"dependent-three";
        for order in [[(2, two), (3, three)], [(3, three), (2, two)]] {
            let mut r = Reassembler::new(50_000, 8);
            r.set_keyframe_grace(true);
            let mut base = fragment(1, 1, one, 3).unwrap().into_iter();
            assert_eq!(r.push(Time(0), base.next().unwrap()).unwrap(), None);
            // 两个完整分支都只依赖尚未补齐的1，彼此没有依赖关系。
            for (id, data) in order {
                for packet in fragment(id, 1, data, 3).unwrap() {
                    assert_eq!(r.push(Time(1), packet).unwrap(), None);
                }
            }
            assert_eq!(r.stats().held, 2);
            assert_eq!(r.stats().delivered, 0);
            assert_eq!(r.take_ready(), None);

            let mut delivered = Vec::new();
            for packet in base {
                if let Some(frame) = r.push(Time(2), packet).unwrap() {
                    delivered.push(frame);
                }
            }
            while let Some(frame) = r.take_ready() {
                delivered.push(frame);
            }
            assert_eq!(
                delivered.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
                vec![1, 2, 3],
                "迟到base补齐后必须释放两个完整兄弟，不能只沿一条链前进"
            );
            assert_eq!(
                delivered
                    .into_iter()
                    .map(|f| (f.frame_id, f.ref_frame, f.data))
                    .collect::<Vec<_>>(),
                vec![
                    (1, 1, one.to_vec()),
                    (2, 1, two.to_vec()),
                    (3, 1, three.to_vec())
                ]
            );
            assert_eq!(r.stats().expired, 0);
            assert_eq!(r.stats().delivered, 3);
            assert_eq!(r.floor(), Some(3));
            assert_eq!(r.take_ready(), None);
        }
    }

    #[test]
    fn a_ready_grandchild_does_not_discard_its_complete_sibling_branch() {
        let one: &[u8] = b"shared-base-one";
        let two: &[u8] = b"dependent-two";
        let three: &[u8] = b"dependent-three";
        let four: &[u8] = b"grandchild-four";
        let mut r = Reassembler::new(50_000, 8);
        r.set_keyframe_grace(true);
        let mut base = fragment(1, 1, one, 3).unwrap().into_iter();
        assert_eq!(r.push(Time(0), base.next().unwrap()).unwrap(), None);
        // 4依赖2，3与2都依赖1；完整孙链不能提前提高floor误杀兄弟3。
        for (id, reference, data) in [(2, 1, two), (4, 2, four), (3, 1, three)] {
            for packet in fragment(id, reference, data, 3).unwrap() {
                assert_eq!(r.push(Time(1), packet).unwrap(), None);
            }
        }
        assert_eq!(r.stats().held, 3);
        assert_eq!(r.stats().delivered, 0);
        assert_eq!(r.take_ready(), None);

        let mut delivered = Vec::new();
        for packet in base {
            if let Some(frame) = r.push(Time(2), packet).unwrap() {
                delivered.push(frame);
            }
        }
        while let Some(frame) = r.take_ready() {
            delivered.push(frame);
        }
        assert_eq!(
            delivered.iter().map(|f| f.frame_id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4],
            "应先释放两个可用兄弟再释放孙链，不能丢掉完整分支3"
        );
        assert_eq!(
            delivered
                .into_iter()
                .map(|f| (f.frame_id, f.ref_frame, f.data))
                .collect::<Vec<_>>(),
            vec![
                (1, 1, one.to_vec()),
                (2, 1, two.to_vec()),
                (3, 1, three.to_vec()),
                (4, 2, four.to_vec())
            ]
        );
        assert_eq!(r.stats().expired, 0);
        assert_eq!(r.stats().delivered, 4);
        assert_eq!(r.floor(), Some(4));
        assert_eq!(r.take_ready(), None);
    }
}
