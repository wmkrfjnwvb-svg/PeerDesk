//! 把两台机器各自写的会话记录（`.pdsr`）对在一起：对齐两端的时钟、按帧号合并被控端和控制端的记录、
//! 算每秒的表和和仿真同口径的汇总。`examples/pdsr_report.rs` 是它的命令行外壳；这里全是纯函数，单独测。
//!
//! # 时钟和对齐
//!
//! 每份记录的时间是本端的“记录时间”（微秒，从本端会话开始算）。两端没有对时，所以：
//! - 被控端的测量记录（[`Measure`]）里，发送时间是被控端的记录时间，到达时间是**控制端的链路时钟原值**
//!   （接收端写进到达报告的时刻）。控制端文件头的 `clock_base_us` 是它的记录时间 0 在这个链路时钟里的值，
//!   所以 `到达时间 − clock_base_us` 就是控制端的记录时间。
//! - 设 `偏移 = 控制端记录时间 − 被控端记录时间`（同一个真实时刻）。每个有到达的帧给一个数
//!   `差 = 到达（控制端记录时间）− 第一个包的发送时间（被控端记录时间）= 偏移 + 单程延迟`，
//!   所有帧里最小的那个 = `偏移 + 最小单程延迟`。最小单程延迟用最小往返时间的一半估计（两个方向对称时是对的），
//!   所以 `偏移 ≈ 最小差 − 最小往返 ÷ 2`，误差不超过最小往返的一半（路径最不对称时，延迟全在一个方向）。
//! - 最小往返取被控端反馈记录里的往返时间（[`peerdesk_core::record::Feedback::rtt_us`]）的最小值。
//! - 时钟漂移：前半段和后半段各算一个最小差，差值就是这一段时间里两端时钟走快走慢的量（往返部分抵消）。
//!   会话只有几分钟时漂移通常在毫秒以内，整段用一个偏移。
//!
//! 同一台机器上两份记录的墙上开始时间是同一个时钟，`被控端开始 − 控制端开始` 应该等于估计出来的偏移，
//! 用来验证这套方法（见 `crates/net/tests/loopback.rs` 和 `pdsr_report` 的输出）。

use std::collections::BTreeMap;

use peerdesk_core::record::{FrameClass, FrameOutcome, MeasureVerdict, Recording, ViewResult};

use crate::FREEZE_US;

/// 对齐用的最少样本数（半段里至少这么多个才报漂移）。
const DRIFT_MIN_SAMPLES: usize = 8;

/// 两端时钟的对齐结果。`偏移 = 控制端记录时间 − 被控端记录时间`（同一个真实时刻）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alignment {
    /// 偏移（微秒）。
    pub offset_us: i64,
    /// 误差上界（微秒）：最小往返的一半；没有往返时间时为 `None`（偏移里包含了单程延迟）。
    pub bound_us: Option<u64>,
    /// 被控端反馈记录里最小的往返时间。
    pub min_rtt_us: Option<u64>,
    /// 最小的 `到达 − 发送`（两端记录时间直接相减，= 偏移 + 最小单程延迟）。
    pub min_diff_us: i64,
    /// 用了多少个帧（或探测组）的到达时间。
    pub samples: usize,
    /// 后半段的最小差减前半段的（微秒）：两端时钟这段时间里漂了多少；样本太少时为 `None`。
    pub drift_us: Option<i64>,
}

/// 对不齐的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignError {
    /// 控制端的文件头没有 `clock_base_us`（老版本写的记录）：到达时间换不成控制端的记录时间。
    NoClockBase,
    /// 被控端的测量记录里没有一条带到达时间（老版本、会话太短，或者一个包都没到）。
    NoSamples,
}

impl std::fmt::Display for AlignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoClockBase => write!(
                f,
                "控制端记录的文件头没有链路时钟基准（clock_base_us，老版本写的），到达时间换算不了"
            ),
            Self::NoSamples => write!(f, "被控端记录里没有带到达时间的测量，对不齐时钟"),
        }
    }
}

impl std::error::Error for AlignError {}

fn signed(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// 被控端的每条测量：(第一个包发出的被控端记录时间, 到达时间换成控制端记录时间)；没到的没有。
fn arrival_pairs(host: &Recording, base: i64) -> Vec<(i64, i64)> {
    host.measures()
        .filter_map(|(at, m)| {
            let ago = m.first_send_ago_us?;
            let recv = m.first_recv_us?;
            Some((
                signed(at).saturating_sub(signed(ago)),
                signed(recv).saturating_sub(base),
            ))
        })
        .collect()
}

/// 对齐两端的时钟，方法见模块文档。
pub fn align(host: &Recording, ctrl: &Recording) -> Result<Alignment, AlignError> {
    let base = signed(ctrl.meta.clock_base_us.ok_or(AlignError::NoClockBase)?);
    let mut pairs = arrival_pairs(host, base);
    pairs.sort_unstable();
    let diffs: Vec<(i64, i64)> = pairs
        .iter()
        .map(|&(send, arrive)| (send, arrive.saturating_sub(send)))
        .collect();
    let min_diff_us = diffs
        .iter()
        .map(|&(_, d)| d)
        .min()
        .ok_or(AlignError::NoSamples)?;
    let min_rtt_us = host
        .feedbacks()
        .map(|(_, f)| f.rtt_us)
        .filter(|r| *r > 0)
        .min();
    let half = min_rtt_us.map(|r| r.div_ceil(2));
    let offset_us = min_diff_us.saturating_sub(half.map_or(0, signed));
    // 漂移：按发送时间一分为二，各取最小差
    let drift_us = match (diffs.first(), diffs.last()) {
        (Some(&(first, _)), Some(&(last, _))) => {
            let mid = first + (last - first) / 2;
            let half_min = |early: bool| {
                let part = || diffs.iter().filter(move |(t, _)| (*t < mid) == early);
                (part().count() >= DRIFT_MIN_SAMPLES)
                    .then(|| part().map(|(_, d)| *d).min())
                    .flatten()
            };
            half_min(true).zip(half_min(false)).map(|(x, y)| y - x)
        }
        _ => None,
    };
    Ok(Alignment {
        offset_us,
        bound_us: half,
        min_rtt_us,
        min_diff_us,
        samples: diffs.len(),
        drift_us,
    })
}

/// 一帧在两端的全部记录合在一起。时间都是**被控端的记录时间**（微秒，控制端的时间已按偏移换算，可能略小于 0）。
#[derive(Debug, Clone, PartialEq)]
pub struct FrameRow {
    /// 帧号。
    pub frame_id: u32,
    /// 采集时间。
    pub captured_us: Option<i64>,
    /// 类别。
    pub class: FrameClass,
    /// 字节预算。
    pub budget_bytes: Option<u32>,
    /// 码流字节数。
    pub bytes: u32,
    /// QP。
    pub qp: Option<u8>,
    /// 交给编码器的码率（比特每秒）。
    pub rate_bps: Option<u64>,
    /// 链路码率（比特每秒）。
    pub link_bps: Option<u64>,
    /// 编码任务耗时。
    pub encode_us: Option<u64>,
    /// 编完交给节奏器的时间（帧记录的时间）。
    pub encoded_us: i64,
    /// 第一个、最后一个包交给 QUIC 的时间。
    pub first_send_us: Option<i64>,
    /// 见 `first_send_us`。
    pub last_send_us: Option<i64>,
    /// 第一个、最后一个到达的包的到达时间（换算到被控端记录时间）。
    pub first_arrival_us: Option<i64>,
    /// 见 `first_arrival_us`。
    pub last_arrival_us: Option<i64>,
    /// 控制端记的这一帧第一个分片到达时间。
    pub first_packet_us: Option<i64>,
    /// 解码完成（交回会话循环）的时间。
    pub decoded_us: Option<i64>,
    /// 交给界面显示完成的时间（解码完成加 `present` 用的时间）；没显示出来为 `None`。
    pub shown_us: Option<i64>,
    /// 控制端的结局。
    pub result: Option<ViewResult>,
    /// 码率控制对这一帧的结论。
    pub verdict: Option<MeasureVerdict>,
    /// 处理这一帧之后的容量估计（比特每秒）。
    pub capacity_after_bps: Option<u64>,
}

impl FrameRow {
    /// 采集到显示完成（微秒）。
    #[must_use]
    pub fn wait_us(&self) -> Option<u64> {
        let (c, s) = (self.captured_us?, self.shown_us?);
        u64::try_from(s.saturating_sub(c)).ok()
    }
}

fn host_time(at: u64, ago: u64) -> i64 {
    signed(at).saturating_sub(signed(ago))
}

/// 按帧号合并两端的记录。`ctrl` 为 `None`（只有被控端的文件）时控制端那几列都是 `None`；
/// `offset_us` 是 [`Alignment::offset_us`]（没有控制端文件时不用）。
#[must_use]
pub fn join(host: &Recording, ctrl: Option<&Recording>, offset_us: i64) -> Vec<FrameRow> {
    let base = ctrl.and_then(|c| c.meta.clock_base_us).map(signed);
    let mut rows = BTreeMap::<u32, FrameRow>::new();
    for (at, f) in host.frames() {
        let FrameOutcome::Sent { bytes } = f.outcome else {
            continue;
        };
        rows.insert(
            f.frame_id,
            FrameRow {
                frame_id: f.frame_id,
                captured_us: f.captured_ago_us.map(|ago| host_time(at, ago)),
                class: f.class,
                budget_bytes: f.budget_bytes,
                bytes,
                qp: f.qp,
                rate_bps: f.rate_bps,
                link_bps: f.link_bps,
                encode_us: f.timing.map(|t| t.took_us),
                encoded_us: signed(at),
                first_send_us: None,
                last_send_us: None,
                first_arrival_us: None,
                last_arrival_us: None,
                first_packet_us: None,
                decoded_us: None,
                shown_us: None,
                result: None,
                verdict: None,
                capacity_after_bps: None,
            },
        );
    }
    for (at, m) in host.measures().filter(|(_, m)| !m.probe) {
        let Some(row) = rows.get_mut(&m.id) else {
            continue;
        };
        row.first_send_us = m.first_send_ago_us.map(|ago| host_time(at, ago));
        row.last_send_us = row
            .first_send_us
            .map(|t| t.saturating_add(signed(m.send_span_us)));
        // 到达：接收端链路时钟 → 控制端记录时间 → 被控端记录时间
        let to_host =
            |raw: u64| base.map(|b| signed(raw).saturating_sub(b).saturating_sub(offset_us));
        row.first_arrival_us = m.first_recv_us.and_then(to_host);
        row.last_arrival_us = m
            .first_recv_us
            .and_then(|r| to_host(r.saturating_add(m.recv_span_us)));
        row.verdict = Some(m.verdict);
        row.capacity_after_bps = Some(m.capacity_after_bps);
    }
    if let Some(ctrl) = ctrl {
        for (at, v) in ctrl.view_frames() {
            let Some(row) = rows.get_mut(&v.frame_id) else {
                continue;
            };
            if row.result.is_some() {
                continue;
            }
            let to_host = |t: i64| t.saturating_sub(offset_us);
            row.result = Some(v.result);
            row.decoded_us = Some(to_host(signed(at)));
            row.first_packet_us = v.first_packet_ago_us.map(|ago| to_host(host_time(at, ago)));
            row.shown_us = (v.result == ViewResult::Shown)
                .then(|| to_host(signed(at.saturating_add(v.present_us))));
        }
    }
    rows.into_values().collect()
}

/// 排好序的一组数的分位数（最近的下一个：`(n-1)*p/100` 位）。
#[must_use]
pub fn percentile(sorted: &[u64], p: usize) -> Option<u64> {
    let last = sorted.len().checked_sub(1)?;
    sorted.get(last * p / 100).copied()
}

/// 和仿真同口径的汇总（见 `crates/e2e/src/session.rs` 里“等待”的算法）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// 被控端发出的帧数和码流字节数。
    pub frames_sent: usize,
    /// 见 `frames_sent`。
    pub bytes: u64,
    /// 控制端显示出来的帧数；没有控制端文件时为 `None`。
    pub shown: Option<usize>,
    /// 发出了但控制端没有任何结局的帧（丢了或者没到、被放弃）；没有控制端文件时为 `None`。
    pub never_shown: Option<usize>,
    /// 解码出错的帧数。
    pub decode_failed: usize,
    /// 解码没出新画面的帧数。
    pub no_picture: usize,
    /// 每次等待（微秒，从画面变了到包含这次变化的画面显示出来），不含第一幅画面。
    pub waits_us: Vec<u64>,
    /// 第一幅画面的等待（会话开始，不算卡顿）。
    pub first_picture_us: Option<u64>,
    /// 等待超过 [`FREEZE_US`] 的次数。
    pub over_freeze: usize,
    /// 每个显示出来的帧从采集到显示的时间（微秒），排好序。
    pub latency_us: Vec<u64>,
    /// 决定的条数。
    pub decisions: usize,
    /// 测量记录按结论分的条数（只算画面帧）。
    pub verdicts: Vec<(&'static str, usize)>,
}

/// 汇总。等待的算法和仿真一样：画面变了（被控端的编码任务类别是“内容变化”，不管最后有没有出帧）开始等待，
/// 等到一个**采集时间不早于这次变化**的帧显示出来才结束；等待中的再次变化不重新计时；
/// 关键帧和补清晰帧不开始等待，但显示出来时可以结束等待。第一次等待算“第一幅画面”，不进等待列表。
#[must_use]
pub fn summarize(host: &Recording, ctrl: Option<&Recording>, rows: &[FrameRow]) -> Summary {
    enum Ev {
        Change(i64),
        Shown { at: i64, captured: i64 },
    }
    let mut events: Vec<(i64, u8, Ev)> = Vec::new();
    for (at, f) in host.frames() {
        if f.class == FrameClass::Content {
            let captured = f.captured_ago_us.map_or(signed(at), |a| host_time(at, a));
            events.push((captured, 0, Ev::Change(captured)));
        }
    }
    let mut latency_us = Vec::new();
    for r in rows {
        if let (Some(at), Some(captured)) = (r.shown_us, r.captured_us) {
            events.push((at, 1, Ev::Shown { at, captured }));
            latency_us.push(u64::try_from(at.saturating_sub(captured)).unwrap_or(0));
        }
    }
    events.sort_by_key(|(t, order, _)| (*t, *order));
    let (mut waiting, mut waits_us, mut first_picture_us) = (None::<i64>, Vec::new(), None);
    let mut have_first = false;
    for (_, _, ev) in &events {
        match *ev {
            Ev::Change(t) => {
                waiting.get_or_insert(t);
            }
            Ev::Shown { at, captured } => {
                if let Some(since) = waiting.filter(|since| captured >= *since) {
                    waiting = None;
                    let wait = u64::try_from(at.saturating_sub(since)).unwrap_or(0);
                    if have_first {
                        waits_us.push(wait);
                    } else {
                        have_first = true;
                        first_picture_us = Some(wait);
                    }
                }
            }
        }
    }
    waits_us.sort_unstable();
    latency_us.sort_unstable();
    let over_freeze = waits_us.iter().filter(|w| **w > FREEZE_US).count();
    let count = |want: ViewResult| rows.iter().filter(|r| r.result == Some(want)).count();
    let mut verdicts = BTreeMap::<&'static str, usize>::new();
    for (_, m) in host.measures().filter(|(_, m)| !m.probe) {
        *verdicts.entry(m.verdict.name()).or_default() += 1;
    }
    Summary {
        frames_sent: rows.len(),
        bytes: rows.iter().map(|r| u64::from(r.bytes)).sum(),
        shown: ctrl.map(|_| count(ViewResult::Shown)),
        never_shown: ctrl.map(|_| rows.iter().filter(|r| r.result.is_none()).count()),
        decode_failed: count(ViewResult::DecodeFailed),
        no_picture: count(ViewResult::NoPicture),
        waits_us,
        first_picture_us,
        over_freeze,
        latency_us,
        decisions: host.decisions().count(),
        verdicts: verdicts.into_iter().collect(),
    }
}

/// 每秒一行的表（被控端记录时间的第几秒）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecondRow {
    /// 第几秒（从 0 起）。
    pub sec: u64,
    /// 这一秒出的帧数。
    pub frames: u32,
    /// 这一秒出的码流字节数。
    pub bytes: u64,
    /// 这一秒最后一份反馈处理完之后的码率（比特每秒），沿用上一秒的值直到有新的。
    pub rate_bps: Option<u64>,
    /// 这一秒最后一次测量之后的容量估计（比特每秒），沿用。
    pub capacity_bps: Option<u64>,
    /// 这一秒各帧 QP 的中位数。
    pub qp_median: Option<u8>,
    /// 这一秒显示出来的帧数；没有控制端文件时为 `None`。
    pub shown: Option<u32>,
    /// 这一秒里“显示出来的帧和上一个显示出来的帧”的最长间隔（微秒）；这一秒没有显示帧、
    /// 或者没有控制端文件时为 `None`。画面本来就没变时这个值也会大，要和“帧数”一起看。
    pub longest_gap_us: Option<u64>,
}

fn second_of(t: i64) -> usize {
    usize::try_from(t.max(0) / 1_000_000).unwrap_or(0)
}

/// 每秒的表。秒数取被控端记录的时长（结束记录），没有结束记录就取最后一条记录。
#[must_use]
pub fn per_second(host: &Recording, ctrl: Option<&Recording>, rows: &[FrameRow]) -> Vec<SecondRow> {
    let last_at = host.entries.iter().map(|e| e.at_us).max().unwrap_or(0);
    let total = host.end().map_or(last_at, |e| e.duration_us.max(last_at));
    let count = second_of(signed(total)) + 1;
    let mut table: Vec<SecondRow> = (0..count)
        .map(|sec| SecondRow {
            sec: u64::try_from(sec).unwrap_or(u64::MAX),
            frames: 0,
            bytes: 0,
            rate_bps: None,
            capacity_bps: None,
            qp_median: None,
            shown: ctrl.map(|_| 0),
            longest_gap_us: None,
        })
        .collect();
    let mut qps: Vec<Vec<u8>> = vec![Vec::new(); count];
    for r in rows {
        let i = second_of(r.encoded_us);
        if let Some(row) = table.get_mut(i) {
            row.frames += 1;
            row.bytes += u64::from(r.bytes);
        }
        if let (Some(qp), Some(v)) = (r.qp, qps.get_mut(i)) {
            v.push(qp);
        }
    }
    for (row, mut v) in table.iter_mut().zip(qps) {
        v.sort_unstable();
        row.qp_median = v.get(v.len() / 2).copied();
    }
    // 码率和容量：每秒取最后一个值，没有就沿用
    let mut rate: Vec<Option<u64>> = vec![None; count];
    for (at, f) in host.feedbacks() {
        if let Some(slot) = rate.get_mut(second_of(signed(at))) {
            *slot = Some(f.rate_bps);
        }
    }
    let mut cap: Vec<Option<u64>> = vec![None; count];
    for (at, m) in host.measures() {
        if let Some(slot) = cap.get_mut(second_of(signed(at))) {
            *slot = Some(m.capacity_after_bps);
        }
    }
    let (mut last_rate, mut last_cap) = (None, None);
    for ((row, r), c) in table.iter_mut().zip(rate).zip(cap) {
        last_rate = r.or(last_rate);
        last_cap = c.or(last_cap);
        row.rate_bps = last_rate;
        row.capacity_bps = last_cap;
    }
    if ctrl.is_some() {
        let mut shown: Vec<i64> = rows.iter().filter_map(|r| r.shown_us).collect();
        shown.sort_unstable();
        for (i, t) in shown.iter().enumerate() {
            let Some(row) = table.get_mut(second_of(*t)) else {
                continue;
            };
            row.shown = row.shown.map(|n| n + 1);
            let prev = i.checked_sub(1).and_then(|p| shown.get(p));
            if let Some(prev) = prev {
                let gap = u64::try_from(t.saturating_sub(*prev)).unwrap_or(0);
                row.longest_gap_us = Some(row.longest_gap_us.map_or(gap, |g| g.max(gap)));
            }
        }
    }
    table
}

/// 两份记录是不是同一次会话：会话号都有且不同时为 `false`；有一方没有会话号时无法确认，返回 `None`。
#[must_use]
pub fn same_session(a: &Recording, b: &Recording) -> Option<bool> {
    Some(a.meta.session_id? == b.meta.session_id?)
}

/// 被控端一个编码任务没出帧的数（预算放不下或没东西要发）：报告里和“发出的帧”并列。
#[must_use]
pub fn tasks_without_frame(host: &Recording) -> usize {
    host.frames()
        .filter(|(_, f)| f.sent_bytes().is_none())
        .count()
}

/// 仿真的被控端记录写成和 `pdsr_report --frames` 同列的逐帧表（`scripts/frame-dispersion.py` 读它），
/// 仿真和真实会话就能用同一把尺子比。
///
/// 和真实记录的两处不同：
/// - 仿真只有被控端一份记录，[`join`] 没有控制端的时钟换算就不填到达时间；但仿真里两端用同一个时钟（原点 0），
///   到达时间直接取帧测量（`Measure`）里的原始值；
/// - 仿真的帧记录没有 `link_bps`，这一列用这一帧测量时的 `capacity_before_bps`（码率控制处理这一帧之前的容量估计，
///   和真实记录里“编这一帧时的链路码率”最接近）。
///
/// 仿真里没有的列（预算、QP、目标码率、编码耗时、解码和显示时刻、结果、等待）留空。
#[must_use]
pub fn sim_frames_csv(rec: &Recording) -> String {
    use std::fmt::Write as _;
    let measures: std::collections::HashMap<u32, _> = rec
        .measures()
        .filter(|(_, m)| !m.probe)
        .map(|(_, m)| (m.id, m))
        .collect();
    let opt = |v: Option<i64>| v.map(|v| v.to_string()).unwrap_or_default();
    let mut out = String::from(
        "frame_id,captured_us,class,budget_bytes,bytes,qp,rate_bps,link_bps,encode_us,encoded_us,\
         first_send_us,last_send_us,first_arrival_us,last_arrival_us,first_packet_us,decoded_us,shown_us,\
         result,verdict,capacity_after_bps,wait_us\n",
    );
    for r in join(rec, None, 0) {
        let m = measures.get(&r.frame_id);
        let first = m.and_then(|m| m.first_recv_us);
        let last = m.and_then(|m| Some(first?.saturating_add(m.recv_span_us)));
        let class = match r.class {
            FrameClass::Content => "content",
            FrameClass::Refine => "refine",
            FrameClass::Key => "key",
        };
        // 写进 String 不会失败
        let _ = writeln!(
            out,
            "{},{},{class},,{},,,{},,{},{},{},{},{},,,,,{},{},",
            r.frame_id,
            opt(r.captured_us),
            r.bytes,
            m.map(|m| m.capacity_before_bps.to_string())
                .unwrap_or_default(),
            r.encoded_us,
            opt(r.first_send_us),
            opt(r.last_send_us),
            first.map(|v| v.to_string()).unwrap_or_default(),
            last.map(|v| v.to_string()).unwrap_or_default(),
            r.verdict.map_or("", |v| v.name()),
            r.capacity_after_bps
                .map(|v| v.to_string())
                .unwrap_or_default(),
        );
    }
    out
}

/// 仿真的被控端记录里每一次测量（画面帧和探测组）写成一行：估计器实际用的样本值、判定、处理前后的容量估计。
/// `scripts/estimate-movers.py` 读它，回答“估计是被哪一类样本推上去、拉下来的”。
///
/// 样本值是产品里真正用的那个数（见 [`Measure::sample_bps`](peerdesk_core::record::Measure::sample_bps)）：
/// 下界样本已经取过“收包速率和发送速率里小的那个”；每一步涨了多少看 `capacity_after_bps − capacity_before_bps`
/// （单步涨幅的上限也已经算在里面）。
#[must_use]
pub fn sim_measures_csv(rec: &Recording) -> String {
    use std::fmt::Write as _;
    let mut out = String::from(
        "at_us,probe,id,sent,arrived,lost,bytes,send_span_us,first_recv_us,recv_span_us,pace_bytes_per_s,\
         jitter_us,verdict,sample_bps,stretch_us,capacity_before_bps,capacity_after_bps,rate_after_bps\n",
    );
    for (at_us, m) in rec.measures() {
        // 写进 String 不会失败
        let _ = writeln!(
            out,
            "{at_us},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            u8::from(m.probe),
            m.id,
            m.sent,
            m.arrived,
            m.lost,
            m.bytes,
            m.send_span_us,
            m.first_recv_us.map(|v| v.to_string()).unwrap_or_default(),
            m.recv_span_us,
            m.pace_bytes_per_s,
            m.jitter_us,
            m.verdict.name(),
            m.sample_bps,
            m.stretch_us,
            m.capacity_before_bps,
            m.capacity_after_bps,
            m.rate_after_bps,
        );
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use std::borrow::Cow;

    use peerdesk_core::estimator::{NetCause, RateState, SendLimit};
    use peerdesk_core::record::{
        Decision, End, EndReason, Entry, Feedback, Frame, Measure, Meta, ReadStats, Record, Role,
        Timing, ViewFrame,
    };

    use super::*;

    fn empty(role: Role) -> Recording {
        Recording {
            meta: Meta::new(role, 1_000),
            entries: Vec::new(),
            stats: ReadStats::default(),
        }
    }

    fn push(rec: &mut Recording, at_us: u64, record: Record) {
        rec.entries.push(Entry { at_us, record });
    }

    fn feedback(rtt_us: u64, rate_bps: u64) -> Record {
        Record::Feedback(Feedback {
            floor: 0,
            queue_delay_us: 0,
            loss_permille: 0,
            recv_bytes_per_s: 0,
            trend_tenth_ms: 0,
            train_bytes_per_s: 0,
            rtt_us,
            in_flight_bytes: 0,
            limit: SendLimit::Network(NetCause::Unknown),
            rate_bps,
            state: RateState::Tracking,
        })
    }

    fn frame(id: u32, class: FrameClass, captured_ago: u64, bytes: u32, qp: u8) -> Record {
        Record::Frame(Frame {
            frame_id: id,
            captured_ago_us: Some(captured_ago),
            class,
            key_reason: Cow::Borrowed(""),
            budget_bytes: Some(10_000),
            outcome: if bytes > 0 {
                FrameOutcome::Sent { bytes }
            } else {
                FrameOutcome::DroppedByEncoder
            },
            scale_permille: None,
            size: None,
            timing: Some(Timing {
                took_us: 7_000,
                scale_us: 0,
                convert_us: 0,
                wait_us: 0,
                encode_us: 5_000,
            }),
            hardware: false,
            qp: (bytes > 0).then_some(qp),
            rate_bps: Some(4_000_000),
            link_bps: Some(5_000_000),
            interval_us: Some(16_666),
        })
    }

    /// 一帧的测量：第一个包在 `send`（被控端记录时间）发出，单程延迟 `delay`，控制端时钟比被控端快 `offset`，
    /// 控制端记录时间 0 在链路时钟里是 `base`。
    fn measure(id: u32, send: u64, delay: u64, offset: i64, base: u64, at: u64) -> Record {
        let arrive_ctrl = i64::try_from(send + delay).unwrap() + offset;
        Record::Measure(Measure {
            probe: false,
            id,
            sent: 10,
            arrived: 10,
            lost: 0,
            bytes: 12_000,
            first_send_ago_us: Some(at - send),
            send_span_us: 3_000,
            first_recv_us: Some(u64::try_from(arrive_ctrl).unwrap() + base),
            recv_span_us: 5_000,
            pace_bytes_per_s: 1_000_000,
            jitter_us: 0,
            verdict: MeasureVerdict::AtLeast,
            sample_bps: 20_000_000,
            stretch_us: 0,
            capacity_before_bps: 9_000_000,
            capacity_after_bps: 9_500_000,
            rate_after_bps: 6_650_000,
        })
    }

    fn view(id: u32, result: ViewResult, first_ago: u64, present: u64) -> Record {
        Record::ViewFrame(ViewFrame {
            frame_id: id,
            result,
            decode_us: 4_000,
            present_us: present,
            first_packet_ago_us: Some(first_ago),
        })
    }

    /// 造一对记录：被控端每 100 ms 出一帧，单程延迟在 8–30 ms 之间变，往返 `rtt`，控制端时钟比被控端快
    /// `offset`，控制端链路时钟基准 `base`。
    fn pair(offset: i64, base: u64, rtt: u64) -> (Recording, Recording) {
        let mut host = empty(Role::Host);
        let mut ctrl = empty(Role::Controller);
        ctrl.meta.clock_base_us = Some(base);
        for i in 0..40u32 {
            let send = 1_000_000 + u64::from(i) * 100_000;
            let delay = 8_000 + u64::from(i * 7919 % 23) * 1_000;
            let at = send - 2_000;
            push(
                &mut host,
                at,
                frame(
                    i + 1,
                    FrameClass::Content,
                    12_000,
                    8_000,
                    30 + u8::try_from(i % 3).unwrap(),
                ),
            );
            push(
                &mut host,
                send + 600_000,
                measure(i + 1, send, delay, offset, base, send + 600_000),
            );
            if i % 5 == 0 {
                push(
                    &mut host,
                    send + 20_000,
                    feedback(rtt + u64::from(i) * 100, 4_000_000),
                );
            }
            // 控制端：第一个包到达的控制端记录时间；解码后 6 ms 交给界面，present 1 ms
            let arrive = i64::try_from(send + delay).unwrap() + offset;
            let decoded = u64::try_from(arrive + 6_000 + 5_000).unwrap();
            push(
                &mut ctrl,
                decoded,
                view(i + 1, ViewResult::Shown, 11_000, 1_000),
            );
        }
        push(
            &mut host,
            5_100_000,
            Record::End(End {
                reason: EndReason::Normal,
                duration_us: 5_100_000,
                tallies: Vec::new(),
            }),
        );
        (host, ctrl)
    }

    #[test]
    fn the_offset_is_the_smallest_difference_minus_half_the_smallest_rtt() {
        // 单程延迟 8 ms 起、往返 20 ms（对称时单程 10 ms 不等于 8 ms：这就是误差的来源）
        let (host, ctrl) = pair(2_500_000, 777_000, 20_000);
        let a = align(&host, &ctrl).unwrap();
        assert_eq!(a.samples, 40);
        assert_eq!(a.min_rtt_us, Some(20_000));
        assert_eq!(
            a.min_diff_us,
            2_500_000 + 8_000,
            "最小差 = 偏移 + 最小单程延迟"
        );
        assert_eq!(a.bound_us, Some(10_000));
        assert_eq!(a.offset_us, 2_500_000 + 8_000 - 10_000);
        // 真实偏移在误差范围内
        assert!(a.offset_us.abs_diff(2_500_000) <= a.bound_us.unwrap());
        // 时钟基准不同，换算后结果相同
        let (host2, ctrl2) = pair(2_500_000, 0, 20_000);
        assert_eq!(align(&host2, &ctrl2).unwrap().offset_us, a.offset_us);
        // 控制端比被控端慢（负偏移）
        let (h, c) = pair(-300_000, 5_000_000, 16_000);
        let neg = align(&h, &c).unwrap();
        assert!(neg.offset_us.abs_diff(-300_000) <= neg.bound_us.unwrap());
    }

    #[test]
    fn drift_is_the_change_of_the_smallest_difference_between_the_two_halves() {
        let (mut host, ctrl) = pair(1_000_000, 0, 20_000);
        // 后半段的到达时间都晚 3 ms（控制端时钟走快了）
        let mid = 3_000_000;
        for e in &mut host.entries {
            if let Record::Measure(m) = &mut e.record {
                if e.at_us > mid {
                    m.first_recv_us = m.first_recv_us.map(|r| r + 3_000);
                }
            }
        }
        let a = align(&host, &ctrl).unwrap();
        assert_eq!(
            a.drift_us.map(|d| d.abs() <= 3_000 && d >= 0),
            Some(true),
            "{:?}",
            a.drift_us
        );
        // 样本太少不报漂移
        let (mut short, c) = pair(0, 0, 20_000);
        short.entries.retain(|e| {
            if let Record::Measure(m) = &e.record {
                m.id <= 6
            } else {
                true
            }
        });
        assert_eq!(align(&short, &c).unwrap().drift_us, None);
    }

    #[test]
    fn alignment_says_why_it_cannot_align() {
        let (host, mut ctrl) = pair(0, 0, 20_000);
        ctrl.meta.clock_base_us = None;
        assert_eq!(align(&host, &ctrl), Err(AlignError::NoClockBase));
        assert!(AlignError::NoClockBase
            .to_string()
            .contains("clock_base_us"));
        let mut nothing = host.clone();
        nothing
            .entries
            .retain(|e| !matches!(e.record, Record::Measure(_)));
        ctrl.meta.clock_base_us = Some(0);
        assert_eq!(align(&nothing, &ctrl), Err(AlignError::NoSamples));
        assert!(AlignError::NoSamples.to_string().contains("对不齐"));
        // 没有往返时间：偏移里带着单程延迟，没有误差上界
        let mut no_rtt = host;
        no_rtt
            .entries
            .retain(|e| !matches!(e.record, Record::Feedback(_)));
        let a = align(&no_rtt, &ctrl).unwrap();
        assert_eq!(
            (a.bound_us, a.min_rtt_us, a.offset_us),
            (None, None, a.min_diff_us)
        );
    }

    #[test]
    fn join_puts_both_machines_on_the_host_clock() {
        let (host, ctrl) = pair(2_500_000, 777_000, 20_000);
        let a = align(&host, &ctrl).unwrap();
        let rows = join(&host, Some(&ctrl), a.offset_us);
        assert_eq!(rows.len(), 40);
        let r = &rows[0];
        // 帧 1：编完在 998 ms，采集在它之前 12 ms，第一个包在 1000 ms 发出
        assert_eq!(
            (r.frame_id, r.encoded_us, r.captured_us),
            (1, 998_000, Some(986_000))
        );
        assert_eq!(
            (r.first_send_us, r.last_send_us),
            (Some(1_000_000), Some(1_003_000))
        );
        assert_eq!(
            (r.qp, r.bytes, r.rate_bps, r.encode_us),
            (Some(30), 8_000, Some(4_000_000), Some(7_000))
        );
        // 到达：单程延迟 8 ms（延迟序列里这一帧的值）加上偏移的估计误差（2 ms）
        let arrival = r.first_arrival_us.unwrap();
        let truth = 1_000_000 + 8_000;
        assert!(
            arrival.abs_diff(truth) <= a.bound_us.unwrap(),
            "{arrival} {truth}"
        );
        assert_eq!(r.last_arrival_us.unwrap() - arrival, 5_000);
        // 控制端：第一个分片到达、解码、显示三个时间依次不早于前一个
        let (p, d, s) = (
            r.first_packet_us.unwrap(),
            r.decoded_us.unwrap(),
            r.shown_us.unwrap(),
        );
        assert!(p <= d && d <= s, "{p} {d} {s}");
        assert_eq!(s - d, 1_000, "present 用的时间");
        assert_eq!(r.result, Some(ViewResult::Shown));
        assert_eq!(
            (r.verdict, r.capacity_after_bps),
            (Some(MeasureVerdict::AtLeast), Some(9_500_000))
        );
        assert!(r.wait_us().unwrap() > 20_000);
        // 只有被控端的文件：控制端的列都是空的
        let only = join(&host, None, 0);
        assert_eq!(only.len(), 40);
        assert!(only[0].first_arrival_us.is_none() && only[0].shown_us.is_none());
        assert_eq!(only[0].wait_us(), None);
        assert_eq!(only[0].verdict, Some(MeasureVerdict::AtLeast));
    }

    #[test]
    fn waits_follow_the_simulation_rules() {
        let mut host = empty(Role::Host);
        let mut ctrl = empty(Role::Controller);
        ctrl.meta.clock_base_us = Some(0);
        // 第一幅画面：变化在 0.1 s，显示在 0.4 s（不算等待）
        push(
            &mut host,
            110_000,
            frame(1, FrameClass::Content, 10_000, 5_000, 30),
        );
        push(
            &mut ctrl,
            399_000,
            view(1, ViewResult::Shown, 250_000, 1_000),
        );
        // 画面在 1.0 s 变了，帧 2 被编码器丢了（没出帧），0.5 s 之后的帧 3 才把它带出去，1.8 s 显示：等待 0.8 s
        push(
            &mut host,
            1_010_000,
            frame(2, FrameClass::Content, 10_000, 0, 0),
        );
        push(
            &mut host,
            1_510_000,
            frame(3, FrameClass::Content, 10_000, 5_000, 30),
        );
        push(
            &mut ctrl,
            1_799_000,
            view(3, ViewResult::Shown, 250_000, 1_000),
        );
        // 补清晰帧：不开始等待
        push(
            &mut host,
            2_010_000,
            frame(4, FrameClass::Refine, 10_000, 3_000, 25),
        );
        push(
            &mut ctrl,
            2_060_000,
            view(4, ViewResult::Shown, 30_000, 1_000),
        );
        // 2.5 s 变了，2.55 s 显示：等待 50 ms；等待中又变了一次（3.0 s）不重新计时
        push(
            &mut host,
            2_510_000,
            frame(5, FrameClass::Content, 10_000, 5_000, 30),
        );
        push(
            &mut ctrl,
            2_549_000,
            view(5, ViewResult::Shown, 20_000, 1_000),
        );
        // 帧 6：发出了，控制端没有任何记录
        push(
            &mut host,
            3_010_000,
            frame(6, FrameClass::Content, 10_000, 5_000, 30),
        );
        push(
            &mut host,
            3_020_000,
            Record::Decision(Decision {
                text: "码率 4000 → 3000 kbps".into(),
            }),
        );
        let rows = join(&host, Some(&ctrl), 0);
        let s = summarize(&host, Some(&ctrl), &rows);
        assert_eq!(s.frames_sent, 5, "帧 2 没出帧");
        assert_eq!(s.first_picture_us, Some(300_000));
        assert_eq!(s.waits_us, vec![50_000, 800_000]);
        assert_eq!(s.over_freeze, 1);
        assert_eq!((s.shown, s.never_shown), (Some(4), Some(1)));
        assert_eq!(s.decisions, 1);
        assert_eq!(s.verdicts, Vec::<(&str, usize)>::new());
        assert_eq!(s.latency_us.len(), 4);
        assert_eq!(percentile(&s.waits_us, 50), Some(50_000));
        assert_eq!(percentile(&s.waits_us, 100), Some(800_000));
        assert_eq!(percentile(&[], 50), None);
        assert_eq!(tasks_without_frame(&host), 1);
        // 没有控制端文件：显示相关的都是空的
        let rows = join(&host, None, 0);
        let s = summarize(&host, None, &rows);
        assert_eq!((s.shown, s.never_shown, s.waits_us.len()), (None, None, 0));
    }

    #[test]
    fn the_per_second_table_counts_frames_rate_and_gaps() {
        let (host, ctrl) = pair(2_500_000, 777_000, 20_000);
        let a = align(&host, &ctrl).unwrap();
        let rows = join(&host, Some(&ctrl), a.offset_us);
        let table = per_second(&host, Some(&ctrl), &rows);
        assert_eq!(table.len(), 6, "5.1 秒：第 0 到第 5 秒");
        // 0 到 1 秒还没有帧（第一帧编完在 0.998 s，算第 0 秒）
        assert_eq!(table[0].frames, 1);
        assert_eq!(table[1].frames, 10);
        assert_eq!(table.iter().map(|r| r.frames).sum::<u32>(), 40);
        assert_eq!(table[1].bytes, 80_000);
        assert_eq!(table[1].rate_bps, Some(4_000_000));
        assert_eq!(table[1].capacity_bps, Some(9_500_000));
        assert_eq!(table[1].qp_median, Some(31));
        assert_eq!(table[2].shown, Some(10));
        // 每 100 ms 一帧：最长间隔在 100 ms 上下（延迟抖动 ±22 ms）
        let gap = table[2].longest_gap_us.unwrap();
        assert!((60_000..=140_000).contains(&gap), "{gap}");
        // 码率沿用：没有反馈的秒用上一秒的
        assert_eq!(table[5].rate_bps, Some(4_000_000));
        // 没有控制端：显示的列为空
        let t = per_second(&host, None, &join(&host, None, 0));
        assert_eq!((t[2].shown, t[2].longest_gap_us), (None, None));
    }

    #[test]
    fn sessions_match_by_session_id() {
        let (mut host, mut ctrl) = pair(0, 0, 10_000);
        assert_eq!(same_session(&host, &ctrl), None, "没有会话号：确认不了");
        host.meta.session_id = Some([1; 16]);
        ctrl.meta.session_id = Some([1; 16]);
        assert_eq!(same_session(&host, &ctrl), Some(true));
        ctrl.meta.session_id = Some([2; 16]);
        assert_eq!(same_session(&host, &ctrl), Some(false));
    }
}
