//! 诊断只记录在这次调用中实际发生的变化。正向包和反馈包有各自的序号空间。
//! 禁止在这里传入图像、帧体或输入内容。
use super::number;
use peerdesk_core::media::{
    MediaReceiver, MediaSender, Outgoing, ReceiverStats, SenderStats, FLAG_PARITY,
};
use peerdesk_core::transport::ReassemblyStats;
use peerdesk_core::Time;
use std::io::{self, Write};

#[derive(Debug, Clone, Default)]
pub struct DebugLog(Vec<Event>);

#[derive(Debug, Clone)]
struct Event {
    at: Time,
    kind: &'static str,
    seq: Option<u32>,
    frame: Option<u32>,
    detail: String,
}

#[derive(Clone, Copy)]
pub(crate) struct Control {
    stats: SenderStats,
    bps: u64,
    pending: bool,
    flight: u64,
}

impl Control {
    pub(crate) fn read(tx: &MediaSender) -> Self {
        Self {
            stats: tx.stats(),
            bps: tx.rate_bps(),
            pending: tx.key_pending(),
            flight: tx.in_flight(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Receive(ReassemblyStats, ReceiverStats);

impl Receive {
    pub(crate) fn read(rx: &MediaReceiver) -> Self {
        Self(rx.reassembly(), rx.stats())
    }
}

impl DebugLog {
    pub(crate) fn superseded(
        &mut self,
        at: Time,
        job: &peerdesk_core::media::FrameJob,
        bytes: usize,
    ) {
        self.0.push(Event {
            at,
            kind: "superseded",
            seq: None,
            frame: Some(job.frame_id),
            detail: format!(
                "started_us={} discarded_bytes={bytes}",
                job.started.micros()
            ),
        });
    }

    pub(crate) fn publish(&mut self, at: Time, frame: u32, tx: &MediaSender, packets: &[Outgoing]) {
        let original = packets
            .iter()
            .filter(|p| p.flags & FLAG_PARITY == 0)
            .count();
        let parity = packets.len().saturating_sub(original);
        let loss = number(tx.last_observation().map(|o| o.feedback.loss_permille));
        self.0.push(Event {
            at,
            kind: "publish",
            seq: None,
            frame: Some(frame),
            detail: format!(
                "original={original} parity={parity} loss_permille={loss} fec_permille={} fps={}",
                tx.fec_permille(),
                tx.fps()
            ),
        });
    }

    pub(crate) fn feedback(&mut self, at: Time, seq: u32, before: Control, tx: &MediaSender) {
        let after = Control::read(tx);
        let a = before.stats;
        let b = after.stats;
        let flow = format!(
            "bps={}->{} key_pending={}->{} flight_bytes={}->{}",
            before.bps, after.bps, before.pending, after.pending, before.flight, after.flight
        );
        let skips = format!(
            "requested={} unsent={} early={} capped={} scheduled={}",
            b.nack_requests.saturating_sub(a.nack_requests),
            b.resend_unsent.saturating_sub(a.resend_unsent),
            b.resend_skipped.saturating_sub(a.resend_skipped),
            b.resend_capped.saturating_sub(a.resend_capped),
            b.retransmitted.saturating_sub(a.retransmitted)
        );
        self.0.push(Event {
            at,
            kind: "feedback",
            seq: Some(seq),
            frame: None,
            detail: format!("{flow} {skips}"),
        });
        if let Some(f) = tx.first_delivery() {
            let s = f.sample;
            self.0.push(Event {
                at,
                kind: "first_delivery",
                seq: Some(seq),
                frame: Some(f.frame),
                detail: format!(
                    "pace_bps={} send_us={} receive_us={} packets={} age_us={} state={:?} missing={} since_us={} growth_us={} confirming={} grant_bytes={}",
                    f.pace_bps, s.send_us, s.receive_us, s.packets, number(s.age_us), s.state,
                    f.missing, number(f.since.map(|t| t.micros())), number(f.growth_us),
                    f.confirming, number(f.grant_bytes)
                ),
            });
        }
    }

    /// 一个包能放出多帧。这里记接收端计数增量，不把整批记到触发包所属帧。
    pub(crate) fn receive(&mut self, at: Time, seq: u32, before: Receive, rx: &MediaReceiver) {
        let after = Receive::read(rx);
        if after == before {
            return;
        }
        let (a, b) = (before.0, after.0);
        let parts = format!(
            "recovered={} held={} expired={} duplicate={} stale={}",
            b.recovered.saturating_sub(a.recovered),
            b.held.saturating_sub(a.held),
            b.expired.saturating_sub(a.expired),
            b.duplicates.saturating_sub(a.duplicates),
            b.stale.saturating_sub(a.stale)
        );
        let (a, b) = (before.1, after.1);
        let frames = format!(
            "assembled={} decoded={} skipped={} bad={}",
            b.assembled.saturating_sub(a.assembled),
            b.decoded.saturating_sub(a.decoded),
            b.skipped.saturating_sub(a.skipped),
            b.bad.saturating_sub(a.bad)
        );
        self.0.push(Event {
            at,
            kind: "receive",
            seq: Some(seq),
            frame: None,
            detail: format!("{parts} {frames}"),
        });
    }

    pub(crate) fn completed(&mut self, at: Time, frame: u32, result: Result<bool, ()>) {
        let state = match result {
            Ok(true) => "picture",
            Ok(false) => "no_picture",
            Err(()) => "error",
        };
        self.0.push(Event {
            at,
            kind: "decode",
            seq: None,
            frame: Some(frame),
            detail: format!("result={state}"),
        });
    }

    pub(crate) fn display(&mut self, at: Time, frame: u32, trigger: Option<u32>) {
        self.0.push(Event {
            at,
            kind: "display",
            seq: None,
            frame: Some(frame),
            detail: format!("trigger_frame={}", number(trigger)),
        });
    }

    /// 只写出固定事件名、数字和布尔状态。相同时间保留真实调用顺序。
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "at_us,event,seq,frame_id,detail")?;
        for row in &self.0 {
            writeln!(
                out,
                "{},{},{},{},{}",
                row.at.micros(),
                row.kind,
                number(row.seq),
                number(row.frame),
                row.detail
            )?;
        }
        out.flush()
    }
}
