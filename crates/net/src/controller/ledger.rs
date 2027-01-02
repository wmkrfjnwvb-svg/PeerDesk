//! 控制端这一场的账：首帧和清晰帧各步什么时候、每十秒收齐、排队、解码、交给界面各用多久、每个大帧什么时候显示。
//!
//! 和被控端的 `host/ledger.rs` 是一对，按 `sid` 和帧号对；只观察，不参与任何决定。“显示”指交给界面，
//! 真正换上窗口看界面的 `first_pull`、`界面显示` 两种行。每行怎么读见 `docs/research/log-contract.md`。
use std::collections::VecDeque;
use std::fmt::Write;

use peerdesk_core::media::{DecodeJob, StartOutcome};
use peerdesk_core::reaction::Reaction;
use peerdesk_core::stage_feedback::Record;
use peerdesk_core::time::Time;

use crate::ledger::{Na, Samples, EVERY_US, LARGE, LARGE_LINES, START_LIMIT_US};

const MAX_FRAMES: usize = 64;
/// 大帧收到之后最多等这么久看它有没有显示（微秒）：解码失败、被更新的帧顶掉的不会显示。
const SHOW_LIMIT_US: u64 = 2_000_000;

#[derive(Debug, Clone, Copy, Default)]
struct FrameLog {
    id: u32,
    key: bool,
    size: (u16, u16),
    bytes: usize,
    first_packet: Time,
    assembled: Time,
    decoded: Option<Time>,
    queue_us: Option<u64>,
    decode_us: u64,
    held: bool,
    shown: Option<Time>,
    logged: bool,
}

/// 从会话开始累计的数，汇总时写这一段的差。
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Totals {
    /// 到期没收齐作废的帧。
    pub expired: u64,
    /// 靠纠错补齐的帧。
    pub recovered: u64,
    /// 等关键帧跳过没解的帧。
    pub skipped: u64,
    /// 请求重传的分片。
    pub nacks: u64,
    /// 解码队列满了几次。
    pub overflows: u64,
}

#[derive(Debug, Default)]
struct Window {
    assembly: Samples,
    queue: Samples,
    decode: Samples,
    handoff: Samples,
    present: Samples,
    total: Samples,
    gaps: Samples,
    bytes: Samples,
    large: u32,
    undecoded: u32,
    operation: Samples,
    to_first_packet: Samples,
    to_decoded: Samples,
    to_shown: Samples,
    from_change: Samples,
}

#[derive(Debug)]
pub(super) struct Ledger {
    sid: String,
    handshake: Time,
    since: Time,
    window: Window,
    frames: VecDeque<FrameLog>,
    /// 首帧、它之后的第一个关键帧（清晰起步时就是清晰帧）、第一幅显示的。
    first: Option<FrameLog>,
    sharp: Option<FrameLog>,
    shown_first: Option<(u32, Time)>,
    started: bool,
    last_shown: Option<Time>,
    last: Totals,
    overflows: u64,
    /// 界面自己汇总，见 [`super::ScreenSink::keeps_own_totals`]。
    no_summary: bool,
}

impl Ledger {
    pub(super) fn new(now: Time, sid: String) -> Self {
        Self {
            sid,
            handshake: now,
            since: now,
            window: Window::default(),
            frames: VecDeque::new(),
            first: None,
            sharp: None,
            shown_first: None,
            started: false,
            last_shown: None,
            last: Totals::default(),
            overflows: 0,
            no_summary: false,
        }
    }

    pub(super) const fn summed_elsewhere(&mut self, yes: bool) {
        self.no_summary = yes;
    }

    /// 收齐了几帧，正要交给解码线程。
    pub(super) fn assembled(&mut self, jobs: &[DecodeJob], overflow: bool) {
        self.overflows = self.overflows.saturating_add(u64::from(overflow));
        for job in jobs {
            let bytes = job.data.len();
            self.window
                .bytes
                .add(u64::try_from(bytes).unwrap_or(u64::MAX));
            if self.frames.len() >= MAX_FRAMES {
                self.frames.pop_front();
            }
            self.frames.push_back(FrameLog {
                id: job.frame_id,
                key: job.header.key,
                size: (job.header.width, job.header.height),
                bytes,
                first_packet: job.first_seen,
                assembled: job.assembled_at,
                ..FrameLog::default()
            });
        }
    }

    /// 解码线程交回一帧。`picture` 是出了画面。
    pub(super) fn decoded(
        &mut self,
        now: Time,
        frame: u32,
        stage: &Record,
        took_us: u64,
        completed: Time,
        picture: bool,
    ) {
        let w = &mut self.window;
        w.decode.add(took_us);
        w.handoff.add(now.since(completed));
        let mut queue_us = None;
        if let Record::ReceiveDone {
            assembly, queue, ..
        } = stage
        {
            if let Some(us) = assembly.get() {
                w.assembly.add(u64::from(us));
            }
            if let Some(us) = queue.get() {
                w.queue.add(u64::from(us));
                queue_us = Some(u64::from(us));
            }
        }
        w.undecoded = w.undecoded.saturating_add(u32::from(!picture));
        if let Some(f) = self.frames.iter_mut().rev().find(|f| f.id == frame) {
            f.decoded = picture.then_some(completed);
            f.queue_us = queue_us;
            f.decode_us = took_us;
        }
        self.keep_start(frame);
    }

    /// 清晰起步把这一帧先留着。
    pub(super) fn held(&mut self, frame: u32) {
        if let Some(f) = self.frames.iter_mut().rev().find(|f| f.id == frame) {
            f.held = true;
        }
        self.keep_start(frame);
    }

    /// 一帧交给了界面。
    pub(super) fn shown(&mut self, now: Time, frame: u32, first_packet: Time, present_us: u64) {
        let w = &mut self.window;
        w.present.add(present_us);
        w.total.add(now.since(first_packet));
        if let Some(last) = self.last_shown.replace(now) {
            w.gaps.add(now.since(last));
        }
        self.shown_first.get_or_insert((frame, now));
        if let Some(f) = self.frames.iter_mut().rev().find(|f| f.id == frame) {
            f.shown = Some(now);
        }
        self.keep_start(frame);
    }

    /// 一次操作对上了第一幅带着它的画面。
    pub(super) fn operation(&mut self, r: &Reaction) {
        let w = &mut self.window;
        w.operation.add(r.total_us);
        w.to_first_packet.add(r.to_first_packet_us);
        w.to_decoded.add(r.to_decoded_us);
        w.to_shown.add(r.to_shown_us);
        // 约定的口径从被控端发现画面变了算起：扣掉注入之后等应用重绘的那一段。剩下的里面还有一个网络往返，
        // 同一行写了 rtt_us，由看日志的人扣
        w.from_change.add(
            r.total_us
                .saturating_sub(u64::from(r.host.inject_to_change_us)),
        );
    }

    /// 每秒一次：到时间的写出来。
    pub(super) fn tick(
        &mut self,
        now: Time,
        totals: Totals,
        outcome: Option<StartOutcome>,
        decoder: &str,
        rtt_us: u64,
    ) {
        for line in self.lines(now, outcome, decoder, false) {
            crate::note!(info, "{line}");
        }
        if now.since(self.since) >= EVERY_US {
            self.summary(now, totals, rtt_us);
        }
    }

    /// 会话结束：没到时间的也写出来。
    pub(super) fn finish(
        &mut self,
        now: Time,
        totals: Totals,
        outcome: Option<StartOutcome>,
        decoder: &str,
        rtt_us: u64,
    ) {
        for line in self.lines(now, outcome, decoder, true) {
            crate::note!(info, "{line}");
        }
        self.summary(now, totals, rtt_us);
    }

    fn summary(&mut self, now: Time, totals: Totals, rtt_us: u64) {
        let lines = self.summary_lines(now, totals, rtt_us);
        for line in lines.iter().filter(|_| !self.no_summary) {
            crate::note!(info, "{line}");
        }
    }

    fn keep_start(&mut self, frame: u32) {
        if self.started {
            return;
        }
        let Some(f) = self.frames.iter().rev().find(|f| f.id == frame) else {
            return;
        };
        match self.first.as_ref().map(|first| first.id) {
            None => self.first = Some(*f),
            Some(id) if id == frame => self.first = Some(*f),
            Some(_) if f.key && self.sharp.as_ref().is_none_or(|s| s.id == frame) => {
                self.sharp = Some(*f);
            }
            Some(_) => {}
        }
    }

    fn lines(
        &mut self,
        now: Time,
        outcome: Option<StartOutcome>,
        decoder: &str,
        closing: bool,
    ) -> Vec<String> {
        let mut out = Vec::new();
        // 首帧显示了，而且在等的清晰帧也显示了
        let first = self.first.is_some_and(|f| f.shown.is_some());
        let sharp = self.sharp.is_some_and(|f| f.shown.is_some());
        if !self.started
            && (closing || sharp || first && outcome.is_none() || now.micros() >= START_LIMIT_US)
        {
            self.started = true;
            out.push(self.start_line(now, outcome, decoder));
        }
        for f in &mut self.frames {
            let done = f.shown.is_some() || now.since(f.assembled) >= SHOW_LIMIT_US;
            if f.logged || f.bytes < LARGE || !(closing || done) {
                continue;
            }
            f.logged = true;
            self.window.large = self.window.large.saturating_add(1);
            if self.window.large <= LARGE_LINES {
                let after = |at: Option<Time>| Na(at.map(|t| t.since(f.first_packet)));
                out.push(format!(
                    "view_large v=1 sid={} frame={} key={} size={}x{} bytes={} first_packet_us={} assembly_us={} decode_queue_us={} decode_us={} first_packet_to_decoded_us={} held={} first_packet_to_shown_us={} shown_us={}",
                    self.sid, f.id, u8::from(f.key), f.size.0, f.size.1, f.bytes,
                    f.first_packet.micros(), f.assembled.since(f.first_packet), Na(f.queue_us),
                    f.decode_us, after(f.decoded), u8::from(f.held), after(f.shown),
                    Na(f.shown.map(Time::micros)),
                ));
            }
        }
        out
    }

    fn start_line(&self, now: Time, outcome: Option<StartOutcome>, decoder: &str) -> String {
        let o = outcome.unwrap_or_default();
        let mut line = format!(
            "view_start v=1 sid={} written_us={} handshake_us={} decoder={decoder:?} hold={} train_kbps={} release_why={} shown_first_frame={} shown_first_us={}",
            self.sid,
            now.micros(),
            self.handshake.micros(),
            Na(o.hold.map(u8::from)),
            Na((o.bps > 0).then_some(o.bps / 1000)),
            if o.why.is_empty() { "NA" } else { o.why },
            Na(self.shown_first.map(|s| s.0)),
            Na(self.shown_first.map(|s| s.1.micros())),
        );
        for (name, frame) in [("first", &self.first), ("sharp", &self.sharp)] {
            let Some(f) = frame else {
                let _ = write!(line, " {name}_frame=NA");
                continue;
            };
            let _ = write!(
                line,
                " {name}_frame={} {name}_size={}x{} {name}_bytes={} {name}_first_packet_us={} {name}_assembled_us={} {name}_decode_queue_us={} {name}_decode_us={} {name}_decoded_us={} {name}_held={} {name}_shown_us={}",
                f.id, f.size.0, f.size.1, f.bytes, f.first_packet.micros(), f.assembled.micros(),
                Na(f.queue_us), f.decode_us, Na(f.decoded.map(Time::micros)), u8::from(f.held),
                Na(f.shown.map(Time::micros)),
            );
        }
        line
    }

    fn summary_lines(&mut self, now: Time, totals: Totals, rtt_us: u64) -> [String; 2] {
        let mut w = std::mem::take(&mut self.window);
        let totals = Totals {
            overflows: self.overflows,
            ..totals
        };
        let was = std::mem::replace(&mut self.last, totals);
        let span = now.since(std::mem::replace(&mut self.since, now));
        let head = format!(
            "sid={} at_us={} span_us={span} rtt_us={rtt_us}",
            self.sid,
            now.micros()
        );
        [
            format!(
                "view_10s v=1 {head} assembly_us={} decode_queue_us={} decode_us={} handoff_us={} present_us={} first_packet_to_shown_us={} shown_gap_us={} frame_bytes={} large_frames={} expired={} recovered={} skipped={} no_picture={} queue_overflows={} nack_parts={}",
                w.assembly.take(), w.queue.take(), w.decode.take(), w.handoff.take(),
                w.present.take(), w.total.take(), w.gaps.take(), w.bytes.take(), w.large,
                totals.expired.saturating_sub(was.expired),
                totals.recovered.saturating_sub(was.recovered),
                totals.skipped.saturating_sub(was.skipped), w.undecoded,
                totals.overflows.saturating_sub(was.overflows),
                totals.nacks.saturating_sub(was.nacks),
            ),
            format!(
                "view_10s_input v=1 {head} operation_to_shown_us={} change_to_shown_plus_rtt_us={} operation_to_first_packet_us={} first_packet_to_decoded_us={} decoded_to_shown_us={}",
                w.operation.take(), w.from_change.take(), w.to_first_packet.take(),
                w.to_decoded.take(), w.to_shown.take(),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use peerdesk_core::stage_feedback::{DecodeResult, Identity};
    use peerdesk_core::video::{Codec, FrameHeader};

    use super::*;

    const HEADER: FrameHeader = FrameHeader {
        codec: Codec::H264,
        key: true,
        width: 1920,
        height: 1080,
    };

    fn arrive(l: &mut Ledger, at: u64, frame: u32, bytes: usize) {
        let job = DecodeJob {
            hint: None,
            ref_frame: frame,
            assembled_at: Time(at + 5_000),
            frame_id: frame,
            header: HEADER,
            data: vec![0; bytes],
            first_seen: Time(at),
        };
        l.assembled(&[job], false);
        let id = Identity {
            frame,
            reference: frame,
            header: HEADER,
        };
        let stage = Record::receive_done(
            id,
            DecodeResult::Picture,
            Some(5_000),
            Some(300),
            Some(7_000),
        );
        l.decoded(
            Time(at + 13_000),
            frame,
            &stage,
            7_000,
            Time(at + 12_500),
            true,
        );
    }

    #[test]
    fn one_line_tells_when_the_first_and_the_sharp_picture_were_shown() {
        let mut l = Ledger::new(Time(400), "abcd".into());
        let held = StartOutcome {
            hold: Some(true),
            bps: 20_000_000,
            why: "",
        };
        arrive(&mut l, 50_000, 1, 18_000);
        l.held(1);
        assert!(l.lines(Time(70_000), Some(held), "", false).is_empty());
        arrive(&mut l, 200_000, 2, 170_000);
        l.shown(Time(214_000), 2, Time(200_000), 90);
        let done = StartOutcome {
            why: "newer_frame",
            ..held
        };
        let lines = l.lines(Time(220_000), Some(done), "VideoToolbox", false);
        assert_eq!(lines.len(), 2, "起步一行、大帧一行：{lines:?}");
        for want in [
            "hold=1 train_kbps=20000 release_why=newer_frame shown_first_frame=2 shown_first_us=214000",
            "first_frame=1 ",
            "first_held=1 first_shown_us=NA",
            "sharp_frame=2 ",
            "sharp_shown_us=214000",
        ] {
            assert!(lines[0].contains(want), "{want}: {}", lines[0]);
        }
        assert!(lines[1].starts_with("view_large v=1 sid=abcd frame=2 key=1"));
        assert!(lines[1].contains("first_packet_to_shown_us=14000"));
    }

    #[test]
    fn ten_seconds_are_summed_and_started_over() {
        let mut l = Ledger::new(Time(0), "s".into());
        for id in 1..=3 {
            let at = u64::from(id) * 100_000;
            arrive(&mut l, at, id, 4_000);
            l.shown(Time(at + 14_000), id, Time(at), 50);
        }
        let totals = Totals {
            nacks: 9,
            ..Totals::default()
        };
        let [line, _] = l.summary_lines(Time(1_000_000), totals, 40_000);
        for want in [
            "assembly_us=5000/5000/5000/3",
            "decode_us=7000/7000/7000/3",
            "first_packet_to_shown_us=14000/14000/14000/3",
            "shown_gap_us=100000/100000/100000/2",
            "nack_parts=9",
        ] {
            assert!(line.contains(want), "{want}: {line}");
        }
        let [line, _] = l.summary_lines(Time(2_000_000), totals, 40_000);
        assert!(line.contains("decode_us=NA/NA/NA/0") && line.ends_with("nack_parts=0"));
    }
}
