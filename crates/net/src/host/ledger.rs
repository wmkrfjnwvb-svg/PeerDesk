//! 被控端这一场的账：起步每一步什么时候、每十秒各段用了多久、每个大帧从采集到送达、结束时的合计。
//!
//! 只观察，不参与任何决定。会话循环在事情发生时记一笔，写日志只在每秒一次的统计时刻做，不在发包的循环里格式化。
//! 每行怎么读见 `docs/research/log-contract.md`；控制端的账在 `controller/ledger.rs`，两边按 `sid` 和帧号对。
//! 时间除了写明“间隔”的都是从连上算起的微秒数，两端各用各的钟。
use std::collections::VecDeque;
use std::fmt::Write;

use peerdesk_core::adaptive::Feedback;
use peerdesk_core::cc::report::PacketKind;
use peerdesk_core::estimator::FrameMeasure;
use peerdesk_core::media::{
    Mechanisms, MediaSender, Outgoing, SenderStats, SharpTimes, FLAG_PARITY, SHARP_QP,
};
use peerdesk_core::reaction::FrameStamp;
use peerdesk_core::record::MeasureVerdict;
use peerdesk_core::time::Time;
use peerdesk_core::video::EncodeTiming;

use crate::ledger::{Na, Samples, EVERY_US, LARGE, LARGE_LINES, START_LIMIT_US};

/// 同时跟踪这么多帧。60 帧每秒时是一秒。
const MAX_FRAMES: usize = 64;
/// 隔了这么久才又交一帧的算断续提交，编码器可能已经降频（微秒）。
const SPARSE_US: u64 = 100_000;
/// 一批补发里两片隔得不超过这么久（微秒），隔得更久算下一轮。
const ROUND_US: u64 = 8_000;
/// 大帧之后最多等这么久看画面什么时候清楚（微秒）。
const CLEAR_LIMIT_US: u64 = 3_000_000;
/// 一段汇总时间里最多写这么多行容量下调。
const CUT_LINES: u32 = 12;

/// 帧交给节奏器那一刻链路的样子。
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Wire {
    pub pace_bps: u64,
    pub target_bps: u64,
    pub cwnd: u64,
    /// 还排在 QUIC 里、节奏器里没发的字节数。
    pub quic_queued: u64,
    pub pacer_queued: u64,
    pub in_flight: u64,
}

#[derive(Debug, Default)]
struct FrameLog {
    id: u32,
    trigger: String,
    key: bool,
    changed: bool,
    bytes: usize,
    qp: Option<u8>,
    asked_qp: Option<u8>,
    source: &'static str,
    size: (u16, u16),
    captured: Time,
    submitted: Option<Time>,
    encoded: Time,
    took_us: u64,
    open_us: u64,
    wait_us: u64,
    last_index: u16,
    first_sent: Option<Time>,
    last_sent: Option<Time>,
    wire: Wire,
    resent: u32,
    rounds: u32,
    resent_at: Option<Time>,
    /// 这一帧之前编码器的码控一共丢过几帧。
    dropped_before: u32,
    confirmed: Option<Time>,
    /// 这一帧带着新操作。
    operation: bool,
    /// 大帧：画面第一次达到清晰 QP 的那一帧确认的时刻和帧号。
    clear: Option<(u32, Time)>,
    logged: bool,
}

/// 编码线程交回一次的结果，发布之前取出来。
#[derive(Debug, Clone, Copy)]
pub(super) struct Encoded {
    pub took_us: u64,
    pub timing: EncodeTiming,
    /// 出了帧：字节数。
    pub bytes: Option<usize>,
    pub key: bool,
    pub changed: bool,
    pub captured: Time,
}

impl Encoded {
    pub(super) fn of(done: &super::EncodeDone) -> Self {
        let info = super::encoded_info(&done.result);
        Self {
            took_us: done.took,
            timing: done.timing,
            bytes: info.map(|i| i.0),
            key: info.is_some_and(|i| i.1),
            changed: done.changed,
            captured: done.captured_at,
        }
    }
}

#[derive(Debug, Default)]
struct Window {
    captures: Samples,
    submit_wait: Samples,
    sparse: Samples,
    continuous: Samples,
    dropped: u32,
    empty: u32,
    key: Samples,
    change: Samples,
    refine: Samples,
    pack_to_send: Samples,
    send: Samples,
    confirm: Samples,
    pace_kbps: Samples,
    target_kbps: Samples,
    short: u32,
    /// 补清晰一步到位的判断：到了、一帧补不到、本来就清楚、链路没空、估计过期、没打开。
    refines: [u32; 6],
    received_to_injected: Samples,
    inject_to_change: Samples,
    change_to_submit: Samples,
    encode: Samples,
    encoded_to_sent: Samples,
    gated: u32,
    large: u32,
    cuts: u32,
}

/// 起步要留到写那一行的数。
#[derive(Debug, Default)]
struct Start {
    first_capture: Option<Time>,
    first: Option<FrameLog>,
    sharp: Option<FrameLog>,
    clear: Option<(u32, Time)>,
    opened: Option<(u32, u64)>,
    done: bool,
}

#[derive(Debug, Default)]
pub(super) struct Ledger {
    sid: String,
    handshake: Time,
    since: Time,
    window: Window,
    frames: VecDeque<FrameLog>,
    start: Start,
    submitted: Option<(u32, Time)>,
    last_submit: Option<Time>,
    last_capture: Option<Time>,
    dropped: u32,
    last_stats: SenderStats,
    last_mechanisms: Mechanisms,
}

fn us(at: Option<Time>) -> Na<u64> {
    Na(at.map(Time::micros))
}

fn kbps(bps: u64) -> u64 {
    bps / 1000
}

impl Ledger {
    pub(super) fn new(now: Time, sid: String) -> Self {
        Self {
            sid,
            handshake: now,
            since: now,
            ..Self::default()
        }
    }

    /// 取到一幅变了的画面。
    pub(super) fn captured(&mut self, at: Time) {
        self.start.first_capture.get_or_insert(at);
        if let Some(last) = self.last_capture.replace(at) {
            self.window.captures.add(at.since(last));
        }
    }

    /// 一幅画面交给编码线程。补清晰没有新采集，不算等待。
    pub(super) fn submitted(&mut self, now: Time, frame: u32, captured: Time, changed: bool) {
        self.submitted = Some((frame, now));
        if changed {
            self.window.submit_wait.add(now.since(captured));
        }
    }

    /// 一批输入从收到到注入完。
    pub(super) fn injected(&mut self, took_us: u64) {
        self.window.received_to_injected.add(took_us);
    }

    /// 编码线程交回一次。出了帧的接着调 [`Self::published`]。
    pub(super) fn encoded(&mut self, now: Time, e: &Encoded) {
        let t = &e.timing;
        let begun = Time(now.micros().saturating_sub(e.took_us));
        if t.open_us > 0 {
            let id = self.submitted.map_or(0, |s| s.0);
            self.start.opened.get_or_insert((id, t.open_us));
        } else if t.width > 0 {
            // 打开编码器的那一次单独在起步行里，不混进编码时间
            let idle = self
                .last_submit
                .is_none_or(|last| begun.since(last) >= SPARSE_US);
            let w = &mut self.window;
            if idle {
                &mut w.sparse
            } else {
                &mut w.continuous
            }
            .add(e.took_us);
        }
        self.last_submit = Some(begun);
        if t.dropped {
            self.window.dropped = self.window.dropped.saturating_add(1);
            self.dropped = self.dropped.saturating_add(1);
        } else if e.bytes.is_none() {
            self.window.empty = self.window.empty.saturating_add(1);
        }
        let refines = ["jump", "too_big", "sharp", "busy", "stale", "off"];
        for (seen, name) in self.window.refines.iter_mut().zip(refines) {
            *seen = seen.saturating_add(u32::from(t.refine == name));
        }
        self.window.short = self
            .window
            .short
            .saturating_add(u32::from(t.qp_source == "short"));
    }

    /// 一帧切好片、马上交给节奏器。`wire` 只在这一帧要单独写一行时才去读。
    pub(super) fn published(
        &mut self,
        now: Time,
        frame: u32,
        e: &Encoded,
        out: &[Outgoing],
        operation: bool,
        wire: impl FnOnce() -> Wire,
    ) {
        let Some(bytes) = e.bytes else { return };
        let last_index = out
            .iter()
            .filter(|o| o.flags & FLAG_PARITY == 0)
            .filter_map(|o| o.fragment.map(|f| f.1))
            .max()
            .unwrap_or(0);
        let size = u64::try_from(bytes).unwrap_or(u64::MAX);
        let w = &mut self.window;
        let (sizes, kind) = match (e.key, e.changed) {
            (true, _) => (&mut w.key, "key"),
            (false, true) => (&mut w.change, "change"),
            (false, false) => (&mut w.refine, "refine"),
        };
        sizes.add(size);
        let t = &e.timing;
        let trigger = if e.key {
            format!("key:{}", t.key_reason.replace(' ', "_"))
        } else {
            kind.to_owned()
        };
        if self.frames.len() >= MAX_FRAMES {
            self.frames.pop_front();
        }
        let submitted = self.submitted.take_if(|s| s.0 == frame).map(|s| s.1);
        self.frames.push_back(FrameLog {
            id: frame,
            trigger,
            key: e.key,
            changed: e.changed,
            bytes,
            qp: t.qp,
            asked_qp: t.asked_qp,
            source: t.qp_source,
            size: (t.width, t.height),
            captured: e.captured,
            submitted,
            encoded: now,
            took_us: e.took_us,
            open_us: t.open_us,
            wait_us: t.wait_us,
            last_index,
            dropped_before: self.dropped,
            operation,
            wire: if e.key || bytes >= LARGE {
                wire()
            } else {
                Wire::default()
            },
            ..FrameLog::default()
        });
    }

    /// 这一帧第一次带上的操作各段用了多久。
    pub(super) fn operation(&mut self, stamp: &FrameStamp) {
        let w = &mut self.window;
        w.inject_to_change.add(u64::from(stamp.inject_to_change_us));
        w.change_to_submit.add(u64::from(stamp.wait_us));
        w.encode.add(u64::from(stamp.encode_us));
        w.gated = w.gated.saturating_add(u32::from(stamp.gated));
    }

    /// 一片交给了 QUIC。
    pub(super) fn sent(&mut self, now: Time, packet: &Outgoing) {
        let Some((id, index)) = packet.fragment else {
            return;
        };
        let Some(frame) = self.frames.iter_mut().rev().find(|f| f.id == id) else {
            return;
        };
        if packet.kind == PacketKind::Retransmit {
            frame.resent = frame.resent.saturating_add(1);
            let again = frame.resent_at.replace(now);
            if again.is_none_or(|at| now.since(at) > ROUND_US) {
                frame.rounds = frame.rounds.saturating_add(1);
            }
            return;
        }
        if packet.flags & FLAG_PARITY != 0 {
            return;
        }
        let w = &mut self.window;
        if frame.first_sent.is_none() {
            frame.first_sent = Some(now);
            w.pack_to_send.add(now.since(frame.encoded));
        }
        if index == frame.last_index && frame.last_sent.is_none() {
            frame.last_sent = Some(now);
            w.send
                .add(now.since(frame.first_sent.unwrap_or(frame.encoded)));
            if frame.operation {
                w.encoded_to_sent.add(now.since(frame.encoded));
            }
        }
    }

    /// 一份网络反馈：哪些帧确认收齐了。
    pub(super) fn feedback(&mut self, now: Time, feedback: &Feedback) {
        let mut clear = None;
        for frame in &mut self.frames {
            if frame.confirmed.is_some() || !feedback.confirms(frame.id) {
                continue;
            }
            frame.confirmed = Some(now);
            if let Some(sent) = frame.last_sent {
                self.window.confirm.add(now.since(sent));
            }
            if frame.qp.is_some_and(|qp| qp <= SHARP_QP) {
                if frame.key || !frame.changed {
                    clear = Some((frame.id, now));
                } else {
                    // 变化帧的 QP 只说明变了的那一块，不能算整幅清楚了
                    frame.clear.get_or_insert((frame.id, now));
                }
            }
        }
        if let Some(clear) = clear {
            self.start.clear.get_or_insert(clear);
            for frame in &mut self.frames {
                if frame.clear.is_none() && clear.0.wrapping_sub(frame.id) < 1 << 31 {
                    frame.clear = Some(clear);
                }
            }
        }
    }

    /// 估计器测完的帧。只写把容量往下调的，带上证据。
    pub(super) fn measures(&mut self, measures: &[FrameMeasure]) {
        for m in measures {
            let cut = m.capacity_after_bps < m.capacity_before_bps;
            if !cut || m.verdict != MeasureVerdict::Capacity {
                continue;
            }
            self.window.cuts = self.window.cuts.saturating_add(1);
            if self.window.cuts > CUT_LINES {
                continue;
            }
            let span = |first: Option<Time>, last: Option<Time>| {
                Na(first.zip(last).map(|(a, b)| b.since(a)))
            };
            let airtime = m.bytes.saturating_mul(8_000_000) / m.capacity_before_bps.max(1);
            crate::note!(
                info,
                "rate_cut v=1 role=host sid={} at_us={} frame={} probe={} before_kbps={} after_kbps={} sample_kbps={} bytes={} airtime_us={airtime} sent={} arrived={} lost={} send_us={} recv_us={} stretch_us={} jitter_us={} dispatch_kbps={}",
                self.sid, m.at.micros(), m.id, u8::from(m.probe), kbps(m.capacity_before_bps),
                kbps(m.capacity_after_bps), kbps(m.sample_bps), m.bytes, m.sent, m.arrived, m.lost,
                span(m.first_send, m.last_send), span(m.first_recv, m.last_recv), m.stretch_us,
                m.jitter_us, Na(m.dispatch_bps.map(kbps))
            );
        }
    }

    /// 每秒一次：到时间的写出来。
    pub(super) fn tick(&mut self, now: Time, media: &MediaSender, pace_bps: u64, rtt_us: u64) {
        self.window.pace_kbps.add(kbps(pace_bps));
        self.window.target_kbps.add(kbps(media.rate_bps()));
        for line in self.lines(now, media.sharp_times(), false) {
            crate::note!(info, "{line}");
        }
        if now.since(self.since) >= EVERY_US {
            self.summary(now, media, rtt_us);
        }
    }

    /// 会话结束：没到时间的也写出来。
    pub(super) fn finish(&mut self, now: Time, media: &MediaSender, rtt_us: u64) {
        for line in self.lines(now, media.sharp_times(), true) {
            crate::note!(info, "{line}");
        }
        self.summary(now, media, rtt_us);
    }

    /// 会话里编码器的码控丢掉的帧数。
    pub(super) const fn dropped(&self) -> u32 {
        self.dropped
    }

    fn summary(&mut self, now: Time, media: &MediaSender, rtt_us: u64) {
        let (stats, mechanisms) = (media.stats(), media.mechanisms());
        let interval = media.decode_interval_us(now);
        for line in self.summary_lines(now, stats, mechanisms, interval, rtt_us) {
            crate::note!(info, "{line}");
        }
    }

    fn lines(&mut self, now: Time, sharp: SharpTimes, closing: bool) -> Vec<String> {
        let mut out = Vec::new();
        self.keep_start(sharp);
        if !self.start.done && (closing || self.started(now, sharp)) {
            self.start.done = true;
            out.push(self.start_line(now, sharp));
        }
        for frame in &mut self.frames {
            let sent_all = frame.last_sent.is_some() && frame.confirmed.is_some();
            let late = now.since(frame.encoded) >= CLEAR_LIMIT_US;
            if frame.logged
                || frame.bytes < LARGE
                || !(closing || late || sent_all && frame.clear.is_some())
            {
                continue;
            }
            frame.logged = true;
            self.window.large = self.window.large.saturating_add(1);
            if self.window.large <= LARGE_LINES {
                out.push(large_line(&self.sid, frame));
            }
        }
        out
    }

    /// 起步要写的两帧可能在写之前就被挤出去，每秒留一次。
    fn keep_start(&mut self, sharp: SharpTimes) {
        if self.start.done {
            return;
        }
        let copy = |id: u32| {
            self.frames
                .iter()
                .find(|f| f.id == id)
                .map(FrameLog::summary)
        };
        let first = self.start.first.as_ref().map(|f| f.id);
        let first = first.or_else(|| self.frames.front().map(|f| f.id));
        let first = first.and_then(copy);
        let sharp = sharp.published.and_then(|(_, id)| copy(id));
        if first.is_some() {
            self.start.first = first;
        }
        if sharp.is_some() {
            self.start.sharp = sharp;
        }
    }

    /// 起步有结果了：首帧确认，而且清晰帧送到，或者没有清晰帧、画面已经由补清晰变清楚。
    fn started(&self, now: Time, sharp: SharpTimes) -> bool {
        let first = self
            .start
            .first
            .as_ref()
            .is_some_and(|f| f.confirmed.is_some());
        let sharp_done = match sharp.published {
            Some((_, id)) => {
                sharp.settled.is_some()
                    && self
                        .start
                        .sharp
                        .as_ref()
                        .is_some_and(|f| f.id == id && f.confirmed.is_some())
            }
            None => !matches!(sharp.verdict, Some((_, "confirmed"))) && self.start.clear.is_some(),
        };
        first && sharp_done || now.micros() >= START_LIMIT_US
    }

    fn start_line(&self, now: Time, sharp: SharpTimes) -> String {
        let s = &self.start;
        let mut line = format!(
            "host_start v=1 sid={} written_us={} handshake_us={} capture_us={} open_when=first_frame open_frame={} open_took_us={}",
            self.sid,
            now.micros(),
            self.handshake.micros(),
            us(s.first_capture),
            Na(s.opened.map(|o| o.0)),
            Na(s.opened.map(|o| o.1)),
        );
        frame_fields(&mut line, "first", s.first.as_ref());
        let _ = write!(
            line,
            " offer_us={} train={} train_us={} train_kbps={} verdict={} verdict_us={} sharp_settled_us={} sharp_delivered={} sharp_dropped_before={} dropped={} clear_frame={} clear_us={}",
            us(sharp.offered),
            sharp.train.unwrap_or("NA"),
            us(sharp.measured.map(|m| m.0)),
            Na(sharp.measured.map(|m| kbps(m.1))),
            sharp.verdict.map_or("NA", |v| v.1),
            us(sharp.verdict.map(|v| v.0)),
            us(sharp.settled.map(|v| v.0)),
            Na(sharp.settled.map(|v| u8::from(v.1))),
            Na(s.sharp.as_ref().map(|f| f.dropped_before)),
            self.dropped,
            Na(s.clear.map(|c| c.0)),
            us(s.clear.map(|c| c.1)),
        );
        frame_fields(&mut line, "sharp", s.sharp.as_ref());
        line
    }

    fn summary_lines(
        &mut self,
        now: Time,
        stats: SenderStats,
        seen: Mechanisms,
        decode_interval: Option<u64>,
        rtt_us: u64,
    ) -> [String; 4] {
        let mut w = std::mem::take(&mut self.window);
        let (was, before) = (self.last_stats, self.last_mechanisms);
        (self.last_stats, self.last_mechanisms) = (stats, seen);
        let span = now.since(std::mem::replace(&mut self.since, now));
        let head = format!("sid={} at_us={} span_us={span}", self.sid, now.micros());
        let [jump, too_big, sharp, busy, stale, off] = w.refines;
        [
            format!(
                "host_10s_encode v=1 {head} capture_gap_us={} capture_to_submit_us={} encode_sparse_us={} encode_continuous_us={} rc_dropped={} no_output={} key_bytes={} change_bytes={} refine_bytes={}",
                w.captures.take(), w.submit_wait.take(), w.sparse.take(), w.continuous.take(),
                w.dropped, w.empty, w.key.take(), w.change.take(), w.refine.take(),
            ),
            format!(
                "host_10s_send v=1 {head} rtt_us={rtt_us} encoded_to_first_packet_us={} send_us={} sent_to_confirm_us={} pace_kbps={} target_kbps={} frames={} lost_frames={} nack_parts={} resent_parts={} rate_cuts={} large_frames={}",
                w.pack_to_send.take(), w.send.take(), w.confirm.take(), w.pace_kbps.take(),
                w.target_kbps.take(), stats.frames.saturating_sub(was.frames),
                stats.lost.saturating_sub(was.lost),
                stats.nack_requests.saturating_sub(was.nack_requests),
                stats.retransmitted.saturating_sub(was.retransmitted), w.cuts, w.large,
            ),
            format!(
                "host_10s_mechanisms v=1 {head} small_copy={} tail_probe={} tail_probe_useful={} ack_probe={} ack_probe_answered={} limiter={} limiter_random={} limiter_undecided={} size_proof={} key_loss_proof={} short_change={} refine_jump={jump} refine_too_big={too_big} refine_already_sharp={sharp} refine_link_busy={busy} refine_rate_stale={stale} refine_off={off} decode_adapt={} decode_interval_us={}",
                stats.small_copies.saturating_sub(was.small_copies),
                stats.tail_probes.saturating_sub(was.tail_probes),
                stats.tail_rescues.saturating_sub(was.tail_rescues),
                stats.ack_probes.saturating_sub(was.ack_probes),
                seen.ack_answered.saturating_sub(before.ack_answered),
                seen.limiter.saturating_sub(before.limiter),
                seen.random.saturating_sub(before.random),
                seen.unproven.saturating_sub(before.unproven),
                seen.size_proof.saturating_sub(before.size_proof),
                seen.key_loss_proof.saturating_sub(before.key_loss_proof),
                w.short,
                seen.decode_adapt.saturating_sub(before.decode_adapt),
                Na(decode_interval),
            ),
            format!(
                "host_10s_input v=1 {head} rtt_us={rtt_us} received_to_injected_us={} injected_to_change_us={} change_to_submit_us={} submit_to_encoded_us={} encoded_to_sent_us={} gated={}",
                w.received_to_injected.take(), w.inject_to_change.take(),
                w.change_to_submit.take(), w.encode.take(), w.encoded_to_sent.take(), w.gated,
            ),
        ]
    }
}

impl FrameLog {
    /// 起步行要留的一份。
    fn summary(&self) -> Self {
        Self {
            trigger: self.trigger.clone(),
            ..*self
        }
    }
}

fn frame_fields(line: &mut String, name: &str, frame: Option<&FrameLog>) {
    let Some(f) = frame else {
        let _ = write!(line, " {name}_frame=NA");
        return;
    };
    let w = f.wire;
    let _ = write!(
        line,
        " {name}_frame={} {name}_size={}x{} {name}_bytes={} {name}_qp={} {name}_asked_qp={} {name}_qp_source={} {name}_submit_us={} {name}_encoded_us={} {name}_encode_took_us={} {name}_opening_us={} {name}_output_wait_us={} {name}_first_sent_us={} {name}_last_sent_us={} {name}_confirmed_us={} {name}_pace_kbps={} {name}_cwnd={} {name}_quic_queued={} {name}_pacer_queued={} {name}_in_flight={} {name}_resent={} {name}_repair_rounds={}",
        f.id, f.size.0, f.size.1, f.bytes, Na(f.qp), Na(f.asked_qp), source(f),
        us(f.submitted), f.encoded.micros(), f.took_us, f.open_us, f.wait_us,
        us(f.first_sent), us(f.last_sent), us(f.confirmed), kbps(w.pace_bps), w.cwnd,
        w.quic_queued, w.pacer_queued, w.in_flight, f.resent, f.rounds,
    );
}

const fn source(f: &FrameLog) -> &'static str {
    if f.source.is_empty() {
        "encoder"
    } else {
        f.source
    }
}

/// 一个大帧从采集到送达。`clear` 是画面达到清晰 QP 的那一帧确认的时刻，和这一帧同一帧时就是它自己。
fn large_line(sid: &str, f: &FrameLog) -> String {
    let w = f.wire;
    let from_capture = |at: Option<Time>| Na(at.map(|t| t.since(f.captured)));
    format!(
        "host_large v=1 sid={sid} frame={} trigger={} key={} size={}x{} bytes={} qp={} asked_qp={} qp_source={} packets={} captured_us={} capture_to_encoded_us={} encode_took_us={} capture_to_first_sent_us={} capture_to_last_sent_us={} capture_to_confirmed_us={} capture_to_clear_us={} clear_frame={} pace_kbps={} target_kbps={} cwnd={} quic_queued={} pacer_queued={} in_flight={} resent={} repair_rounds={}",
        f.id, f.trigger, u8::from(f.key), f.size.0, f.size.1, f.bytes, Na(f.qp), Na(f.asked_qp),
        source(f), u32::from(f.last_index) + 1, f.captured.micros(),
        f.encoded.since(f.captured), f.took_us, from_capture(f.first_sent),
        from_capture(f.last_sent), from_capture(f.confirmed),
        from_capture(f.clear.map(|c| c.1)), Na(f.clear.map(|c| c.0)), kbps(w.pace_bps),
        kbps(w.target_bps), w.cwnd, w.quic_queued, w.pacer_queued, w.in_flight, f.resent, f.rounds,
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn part(frame: u32, index: u16, kind: PacketKind) -> Outgoing {
        Outgoing {
            flags: 0,
            body: vec![0; 1_000],
            kind,
            fragment: Some((frame, index)),
        }
    }

    fn result(bytes: usize, key: bool, qp: u8) -> Encoded {
        Encoded {
            took_us: 8_000,
            timing: EncodeTiming {
                width: 1920,
                height: 1080,
                qp: Some(qp),
                key_reason: if key { "第一帧或尺寸变了" } else { "" },
                ..EncodeTiming::default()
            },
            bytes: Some(bytes),
            key,
            changed: true,
            captured: Time(1_000),
        }
    }

    fn confirm(floor: u32) -> Feedback {
        Feedback {
            floor,
            delivered: u32::MAX,
            ..Feedback::default()
        }
    }

    fn send(l: &mut Ledger, at: u64, frame: u32, e: &Encoded) {
        let out = [0, 1].map(|i| part(frame, i, PacketKind::Media));
        l.submitted(Time(at), frame, e.captured, e.changed);
        l.encoded(Time(at + 8_000), e);
        l.published(Time(at + 8_000), frame, e, &out, false, || Wire {
            pace_bps: 20_000_000,
            cwnd: 65_536,
            ..Wire::default()
        });
        l.sent(Time(at + 9_000), &out[0]);
        l.sent(Time(at + 29_000), &out[1]);
    }

    fn field<'a>(line: &'a str, key: &str) -> &'a str {
        line.split(' ')
            .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
            .unwrap()
    }

    #[test]
    fn one_line_tells_the_whole_start() {
        let mut l = Ledger::new(Time(500), "abcd".into());
        l.captured(Time(1_000));
        let mut first = result(18_000, true, 47);
        first.timing.open_us = 740_000;
        send(&mut l, 2_000, 1, &first);
        // 清晰帧之前码控丢了两帧
        for at in [40_000, 50_000] {
            let mut dropped = result(0, false, 0);
            (dropped.bytes, dropped.timing.dropped) = (None, true);
            l.encoded(Time(at), &dropped);
        }
        l.feedback(Time(60_000), &confirm(1));
        let mut sharp = SharpTimes {
            offered: Some(Time(10_000)),
            verdict: Some((Time(60_000), "confirmed")),
            ..SharpTimes::default()
        };
        assert!(
            l.lines(Time(70_000), sharp, false).is_empty(),
            "清晰帧还没来"
        );
        send(&mut l, 80_000, 2, &result(170_000, true, 25));
        sharp.published = Some((Time(88_000), 2));
        assert!(l.lines(Time(120_000), sharp, false).is_empty());
        sharp.settled = Some((Time(150_000), true));
        l.feedback(Time(150_000), &confirm(2));
        let lines = l.lines(Time(160_000), sharp, false);
        let line = lines.first().unwrap();
        for (key, want) in [
            ("capture_us", "1000"),
            ("open_took_us", "740000"),
            ("first_qp", "47"),
            ("verdict", "confirmed"),
            ("sharp_dropped_before", "2"),
            ("sharp_bytes", "170000"),
            ("sharp_first_sent_us", "89000"),
            ("sharp_last_sent_us", "109000"),
            ("sharp_confirmed_us", "150000"),
            ("sharp_cwnd", "65536"),
            ("clear_frame", "2"),
        ] {
            assert_eq!(field(line, key), want, "{key}: {line}");
        }
        assert!(l.lines(Time(170_000), sharp, true).is_empty(), "只写一次");
    }

    #[test]
    fn a_large_frame_is_followed_until_the_picture_is_clear() {
        let mut l = Ledger::new(Time(0), "s".into());
        l.start.done = true;
        let none = SharpTimes::default();
        send(&mut l, 2_000, 1, &result(90_000, false, 38));
        l.sent(Time(40_000), &part(1, 0, PacketKind::Retransmit));
        l.sent(Time(40_500), &part(1, 1, PacketKind::Retransmit));
        l.sent(Time(90_000), &part(1, 1, PacketKind::Retransmit));
        l.feedback(Time(100_000), &confirm(1));
        // 一小块变化很清楚，不说明整幅清楚
        send(&mut l, 110_000, 2, &result(900, false, 20));
        l.feedback(Time(150_000), &confirm(2));
        assert!(l.lines(Time(160_000), none, false).is_empty());
        let mut refine = result(40_000, false, 24);
        refine.changed = false;
        send(&mut l, 200_000, 3, &refine);
        l.feedback(Time(241_000), &confirm(3));
        let lines = l.lines(Time(250_000), none, false);
        assert_eq!(lines.len(), 1, "{lines:?}");
        for (key, want) in [
            ("frame", "1"),
            ("trigger", "change"),
            ("packets", "2"),
            ("resent", "3"),
            ("repair_rounds", "2"),
            ("capture_to_confirmed_us", "99000"),
            ("capture_to_clear_us", "240000"),
            ("clear_frame", "3"),
        ] {
            assert_eq!(field(&lines[0], key), want, "{key}: {}", lines[0]);
        }
    }

    #[test]
    fn a_video_does_not_flood_the_log() {
        let mut l = Ledger::new(Time(0), "s".into());
        l.start.done = true;
        let mut written = 0;
        for id in 1..=100 {
            let at = u64::from(id) * 16_000;
            send(&mut l, at, id, &result(60_000, false, 24));
            l.feedback(Time(at + 15_000), &confirm(id));
            written += l
                .lines(Time(at + 15_500), SharpTimes::default(), false)
                .len();
        }
        assert_eq!(written, usize::try_from(LARGE_LINES).unwrap());
        let seen = Mechanisms::default();
        let lines = l.summary_lines(Time(1_700_000), SenderStats::default(), seen, None, 40_000);
        assert_eq!(field(&lines[1], "large_frames"), "100", "没写出来的也计数");
        assert_eq!(
            field(&lines[0], "encode_continuous_us"),
            "8000/8000/8000/99"
        );
        assert_eq!(field(&lines[0], "encode_sparse_us"), "8000/8000/8000/1");
        assert!(lines.iter().all(|l| l.len() < 800));
    }

    #[test]
    fn counters_are_written_as_the_change_since_the_last_line() {
        let mut l = Ledger::new(Time(0), "s".into());
        let stats = |n| SenderStats {
            small_copies: n,
            ..SenderStats::default()
        };
        let seen = |n| Mechanisms {
            size_proof: n,
            ..Mechanisms::default()
        };
        l.summary_lines(Time(1), stats(5), seen(2), None, 0);
        let [_, _, line, _] = l.summary_lines(Time(2), stats(8), seen(9), Some(33_000), 0);
        assert_eq!(field(&line, "small_copy"), "3");
        assert_eq!(field(&line, "size_proof"), "7");
        assert_eq!(field(&line, "decode_interval_us"), "33000");
    }
}
