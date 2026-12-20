//! 诊断只记录在这次调用中实际发生的变化。正向包和反馈包有各自的序号空间。
//! 禁止在这里传入图像、帧体或输入内容。
use super::number;
use peerdesk_core::adaptive::Feedback;
use peerdesk_core::media::budget::Refinement;
use peerdesk_core::media::repair::{Decision, Reason};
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
    pub(crate) fn publish(
        &mut self,
        at: Time,
        frame: u32,
        tx: &MediaSender,
        packets: &[Outgoing],
        refinement: Option<Refinement>,
    ) {
        let original = packets
            .iter()
            .filter(|p| p.flags & FLAG_PARITY == 0)
            .count();
        let parity = packets.len().saturating_sub(original);
        let loss = number(tx.last_observation().map(|o| o.feedback.loss_permille));
        let balance = refinement.map_or_else(String::new, |r| format!(
            " refine_from={} refine_elapsed_us={} refine_used_B={} refine_share_B={} refine_cap_B={}",
            r.first_frame, r.elapsed_us, r.payload_bytes, r.share_bytes, r.limit_bytes
        ));
        self.0.push(Event {
            at,
            kind: "publish",
            seq: None,
            frame: Some(frame),
            detail: format!(
                "original={original} parity={parity} loss_permille={loss} fec_permille={} fps={}{balance}",
                tx.fec_permille(),
                tx.fps()
            ),
        });
    }

    /// 发送端主动排队，不对应任何一份反向反馈，实际交网看 pacing.csv。
    #[cfg(feature = "h264-quiet-retry")]
    pub(crate) fn quiet_retry(&mut self, at: Time, frame: u32, fragment: u16) {
        self.0.push(Event {
            at,
            kind: "quiet_retry",
            seq: None,
            frame: Some(frame),
            detail: format!("fragment={fragment}"),
        });
    }

    /// seq 指向反向反馈。frame 和 fragment 指向发送缓存中的正向原片。
    pub(crate) fn retry(&mut self, at: Time, seq: u32, decision: Decision) {
        let (why, capped) = match decision.reason {
            Reason::Settled => ("settled", 0),
            Reason::UnknownFrame => ("unknown_frame", 0),
            Reason::UnknownFragment => ("unknown_fragment", 0),
            Reason::OriginalQueued => ("original_queued", 0),
            Reason::Received => ("received", 0),
            Reason::RetryQueued => ("retry_queued", 0),
            Reason::TooEarly => ("too_early", 0),
            Reason::Schedule => ("schedule", 0),
            Reason::Capped(n) => ("capped", n),
        };
        let sent = number(decision.sent.map(Time::micros));
        self.0.push(Event {
            at, kind: "retry", seq: Some(seq), frame: Some(decision.frame),
            detail: format!("fragment={} reason={why} sent_us={sent} wait_us={} used_bytes={} allowance_bytes={} capped={capped}",
                decision.fragment, decision.wait_us, decision.used_bytes, decision.allowance_bytes),
        });
    }

    pub(crate) fn feedback(
        &mut self,
        at: Time,
        seq: u32,
        before: Control,
        tx: &MediaSender,
        sample: Option<Feedback>,
    ) {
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
        let rates = format!(
            "recv_Bps={} loss_permille={} queue_delay_us={}",
            number(sample.map(|f| f.recv_bytes_per_s)),
            number(sample.map(|f| f.loss_permille)),
            number(sample.map(|f| f.queue_delay_us))
        );
        self.0.push(Event {
            at,
            kind: "feedback",
            seq: Some(seq),
            frame: None,
            detail: format!("{flow} {skips} {rates}"),
        });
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

    pub(crate) fn decode_overflow(&mut self, at: Time, seq: u32, frame: u32) {
        self.0.push(Event {
            at,
            kind: "decode_overflow",
            seq: Some(seq),
            frame: Some(frame),
            detail: "queue=full".into(),
        });
    }

    pub(crate) fn decode_superseded(&mut self, at: Time, frame: u32) {
        self.0.push(Event {
            at,
            kind: "decode_superseded",
            seq: None,
            frame: Some(frame),
            detail: "reason=recovery_key".into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(feature = "h264-quiet-retry")]
    fn sender_initiated_retry_has_no_feedback_sequence() {
        let mut log = DebugLog::default();
        log.quiet_retry(Time(900), 12, 3);
        let mut raw = Vec::new();
        log.write(&mut raw).unwrap();
        assert_eq!(
            String::from_utf8(raw).unwrap().lines().nth(1),
            Some("900,quiet_retry,NA,12,fragment=3")
        );
    }

    #[test]
    fn one_nack_keeps_the_feedback_sequence_and_the_original_packet_identity() {
        let mut log = DebugLog::default();
        let mut item = Decision {
            frame: 82,
            fragment: 2,
            sent: Some(Time(7_550_000)),
            wait_us: 60_000,
            allowance_bytes: 2000,
            used_bytes: 0,
            reason: Reason::TooEarly,
        };
        log.retry(Time(7_600_000), 911, item);
        item.fragment = 5;
        item.sent = None;
        item.used_bytes = 2300;
        item.reason = Reason::Capped(3);
        log.retry(Time(7_600_000), 911, item);
        let mut bytes = Vec::new();
        log.write(&mut bytes).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains(
            "7600000,retry,911,82,fragment=2 reason=too_early sent_us=7550000 wait_us=60000"
        ));
        assert!(text.contains("fragment=5 reason=capped sent_us=NA wait_us=60000 used_bytes=2300 allowance_bytes=2000 capped=3"));
    }
}
