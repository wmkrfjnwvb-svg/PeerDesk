//! 按会话每秒聚合一次。检查次数不是等待时长，实际等待由 change_wait 单独计时。
//! 快照只记录同一次检查的量，避免把不同时刻的峰值拼在一起。
use peerdesk_core::media::admission::{Block, Decision};
use peerdesk_core::media::planner::{Deadline, FramePlan, Recheck};
use std::fmt::Write;

#[derive(Default)]
pub(super) struct PlanLog {
    polls: u32,
    hits: u32,
    held: u32,
    starts: u32,
    busy: u32,
    cadence: u32,
    reference: u32,
    flight: u32,
    pacer: u32,
    combined: u32,
    flight_without_queue: u32,
    worst: Option<Sample>,
    blocked: Option<Blocked>,
    outputs: u32,
    output_over: u32,
    output_late: u32,
    max_output_us: u64,
    operations: u32,
    over: u32,
    late: u32,
    missed: u32,
    unknown_encode: u32,
    unknown_decode: u32,
    max_estimate_us: u64,
}

// 首次在途超窗的最大未结算帧。保留进度和补片请求各自的时间，不推断谁构成因果。
struct Blocked {
    now: peerdesk_core::Time,
    frame: peerdesk_core::media::Pending,
    rtt_us: u64,
    used: u64,
    window: u64,
}

struct Sample {
    age_us: u64,
    used: u64,
    limit: u64,
    queued_us: u64,
    probe_bytes: u64,
    repair_bytes: u64,
    service_bps: u64,
    quote_bps: u64,
    pacing_bps: u64,
    rate_age_us: Option<u64>,
}

impl PlanLog {
    pub(super) fn polled(&mut self, changed: bool) {
        self.polls += 1;
        self.hits += u32::from(changed);
    }

    // 一次实际派发只计一次。不能把编码忙时重复的检查当成多笔操作。
    pub(super) fn operation(&mut self, d: Deadline, age_us: u64) {
        let estimate = d.operation_estimate_us(age_us);
        let late = estimate > Deadline::TARGET_US;
        self.operations += 1;
        self.late += u32::from(late);
        self.over += u32::from(estimate > 75_000);
        self.missed += u32::from(late && d.estimate_us(0) <= Deadline::TARGET_US);
        self.unknown_encode += u32::from(d.encode_us.is_none());
        self.unknown_decode += u32::from(d.decode_us.is_none());
        self.max_estimate_us = self.max_estimate_us.max(estimate);
    }

    pub(super) fn blocked<'a>(
        &mut self,
        now: peerdesk_core::Time,
        plan: &FramePlan,
        pending: impl Iterator<Item = &'a peerdesk_core::media::Pending>,
    ) {
        let a = plan.opportunity().admission;
        if self.blocked.is_none() && a.over_window() {
            let rtt_us = plan.resources().rtt_us;
            self.blocked = pending
                .filter(|f| f.charged_at(now, rtt_us))
                .max_by_key(|f| f.body_bytes)
                .map(|frame| Blocked {
                    now,
                    frame: *frame,
                    rtt_us,
                    used: a.recent_bytes.saturating_add(a.reference_reserve),
                    window: a.rate_window_bytes.max(a.frame_floor_bytes),
                });
        }
    }

    pub(super) fn output(&mut self, d: Deadline) {
        self.outputs += 1;
        self.output_over += u32::from(d.estimate_us(0) > 75_000);
        self.output_late += u32::from(d.at_risk(0));
        self.max_output_us = self.max_output_us.max(d.estimate_us(0));
    }

    pub(super) fn observe(&mut self, plan: &FramePlan) {
        if !plan.demand().changed {
            if matches!(plan.recheck(), Recheck::Cadence(_)) {
                self.held += 1;
            }
            return;
        }
        let slot = plan.opportunity();
        let a = slot.admission;
        let queue = plan.queue();
        let r = plan.resources();
        let counter = match slot.decision() {
            Decision::Start => &mut self.starts,
            Decision::Encoding => &mut self.busy,
            Decision::Cadence => &mut self.cadence,
            Decision::Network(Block::Reference) => &mut self.reference,
            Decision::Network(Block::InFlight) => {
                // 借用帧的回执等待不是字节超限。
                if a.over_window() && queue.wire_bytes() == 0 {
                    self.flight_without_queue += 1;
                }
                &mut self.flight
            }
            Decision::Network(Block::Pacer) => &mut self.pacer,
            Decision::Unchanged => return,
        };
        *counter += 1;
        let limits = [
            slot.encoding,
            !slot.due,
            a.reference_blocked(),
            a.over_window() || a.input_slot_busy || a.awaiting_input_receipt,
            slot.pacer_busy,
        ];
        if limits.iter().filter(|&&b| b).count() > 1 {
            self.combined += 1;
        }
        let age_us = r.change_age_us.unwrap_or_default();
        if self.worst.as_ref().is_none_or(|s| age_us > s.age_us) {
            self.worst = Some(Sample {
                age_us,
                used: a.recent_bytes.saturating_add(a.reference_reserve),
                limit: a.rate_window_bytes.max(a.frame_floor_bytes),
                queued_us: r.local_queue_us,
                probe_bytes: queue.probe,
                repair_bytes: queue.repair,
                service_bps: r.service_bps,
                quote_bps: r.quote_bps,
                pacing_bps: r.pacing_bps,
                rate_age_us: r.rate_age_us,
            });
        }
    }

    pub(super) fn take_line(&mut self) -> Option<String> {
        let w = std::mem::take(self);
        let checks = || {
            format!(
                "input_polls={} input_hits={} refine_holds={}",
                w.polls, w.hits, w.held
            )
        };
        let outputs = || {
            format!(
                "op_outputs={} op_output_over75={} op_output_max_est_us={} op_output_over60={}",
                w.outputs, w.output_over, w.max_output_us, w.output_late
            )
        };
        let Some(s) = w.worst else {
            if w.outputs != 0 {
                return Some(format!("foreground v=1 {} {}", checks(), outputs()));
            }
            return (w.polls != 0 || w.held != 0).then(|| format!("foreground v=1 {}", checks()));
        };
        let mut line = format!(
            "frame_plan v=1 start={} encoding={} cadence={} reference={} flight={} pacer={} concurrent_limits={} over_window_queue_empty={}",
            w.starts, w.busy, w.cadence, w.reference, w.flight, w.pacer, w.combined, w.flight_without_queue
        );
        let _ = write!(line, " oldest_change_us={} used_bytes={} window_bytes={} queued_us={} probe_bytes={} repair_bytes={} service_bps={} quote_bps={} pacing_bps={} rate_age_us=",
            s.age_us, s.used, s.limit, s.queued_us, s.probe_bytes, s.repair_bytes, s.service_bps, s.quote_bps, s.pacing_bps);
        if let Some(age) = s.rate_age_us {
            let _ = write!(line, "{age}");
        } else {
            line.push_str("NA");
        }
        if let Some(b) = w.blocked {
            let f = b.frame;
            let age = |t: Option<peerdesk_core::Time>| {
                t.map_or_else(|| "NA".to_owned(), |at| b.now.since(at).to_string())
            };
            let _=write!(line, " op_flight_frame={} body_bytes={} published_age_us={} progress_parts={} progress_age_us={} request_age_us={} gate_rtt_us={} gate_used_bytes={} gate_window_bytes={}",
                f.id,f.body_bytes,b.now.since(f.published),f.progress.map_or(0,|(_,n)|n),age(f.progress.map(|(at,_)|at)),age(f.requested),b.rtt_us,b.used,b.window);
        }
        if w.operations != 0 {
            let _ = write!(line, " op_starts={} op_over75={} op_change_missed={} op_unknown_encode={} op_unknown_decode={} op_max_est_us={} op_over60={}",
                w.operations, w.over, w.missed, w.unknown_encode, w.unknown_decode, w.max_estimate_us, w.late);
        }
        if w.outputs != 0 {
            let _ = write!(line, " {}", outputs());
        }
        if w.polls != 0 || w.held != 0 {
            let _ = write!(line, " {}", checks());
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::PlanLog;
    use peerdesk_core::cc::probe::ProbeCluster;
    use peerdesk_core::media::{planner::Capture, MediaSender, SenderConfig};
    use peerdesk_core::pacer::Pacer;
    use peerdesk_core::video::Codec;
    use peerdesk_core::Time;

    #[test]
    fn operation_replaces_change_age_and_keeps_unknown_costs_visible() {
        let mut log = PlanLog::default();
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.screen_changed(Time(1));
        log.observe(&tx.plan_frame(
            Time(2),
            &Pacer::new(Time::ZERO),
            true,
            Capture::Interactive,
            false,
        ));
        let d = super::Deadline {
            age_us: 5_000,
            rtt_us: 40_000,
            queued_us: 2_000,
            encode_us: Some(5_000),
            decode_us: None,
        };
        log.operation(d, 30_000);
        log.operation(d, 40_000);
        assert!(log.take_line().unwrap_or_default().contains("op_starts=2 op_over75=1 op_change_missed=2 op_unknown_encode=0 op_unknown_decode=2 op_max_est_us=85000 op_over60=2"));
        assert!(log.take_line().is_none());
    }

    #[test]
    fn first_gate_preserves_actual_activity_even_after_the_window_rolls(
    ) -> Result<(), peerdesk_core::Error> {
        use peerdesk_core::adaptive::Feedback;
        use peerdesk_core::media::{encode_feedback_v2, Pending};
        use peerdesk_core::transport::PROGRESS;
        let mut log = PlanLog::default();
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_reports(true);
        tx.set_probe_ids(true);
        let task = tx.start_frame(Time(0), 40_000);
        let image = peerdesk_core::video::EncodedFrame {
            payload: vec![0; 50_000],
            key: false,
            qp: None,
        };
        let _packets = tx.finish_frame(Time(100), &task, Some(image), false)?;
        let feedback = Feedback {
            floor: 0,
            delivered: 0,
            queue_delay_us: 0,
            loss_permille: 0,
            recv_bytes_per_s: 123_000,
        };
        let buf = encode_feedback_v2(&feedback, &[(task.frame_id, PROGRESS | 2)], None);
        let _repairs = tx.on_feedback_datagram(Time(125_000), &buf)?;
        let now = Time(151_000);
        tx.screen_changed(now);
        let plan = tx.plan_frame(
            now,
            &Pacer::new(now),
            true,
            Capture::Operation { age_us: 50_000 },
            false,
        );
        log.observe(&plan);
        let expired = Pending {
            id: 999,
            published: Time(11_000),
            body_bytes: 1_000_000,
            requested: None,
            progress: None,
        };
        assert!(!expired.charged_at(now, 40_000));
        log.blocked(
            now,
            &plan,
            tx.pending_frames().chain(std::iter::once(&expired)),
        );
        log.blocked(Time(155_000), &plan, tx.pending_frames());
        let line = log.take_line().unwrap_or_default();
        assert!(line.contains("op_flight_frame=1 "), "{line}");
        assert!(line.contains("published_age_us=150900 progress_parts=2 progress_age_us=26000 request_age_us=NA gate_rtt_us=40000"),"{line}");
        log.output(plan.resources().deadline);
        assert!(log.take_line().unwrap_or_default().contains("op_outputs=1"));
        assert!(log.take_line().is_none());
        Ok(())
    }

    #[test]
    fn sample_retains_joint_pressure_and_resets() {
        let mut log = PlanLog::default();
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        let mut pacer = Pacer::new(Time::ZERO);
        log.observe(&tx.plan_frame(Time(1), &pacer, true, Capture::Idle, false));
        assert!(log.take_line().is_none());
        log.polled(false);
        log.polled(true);
        assert_eq!(
            log.take_line().as_deref(),
            Some("foreground v=1 input_polls=2 input_hits=1 refine_holds=0")
        );
        tx.screen_changed(Time(10));
        log.observe(&tx.plan_frame(Time(20), &pacer, true, Capture::Changed, false));
        pacer.push_probe(ProbeCluster {
            id: 1,
            target_bps: 100_000,
            packets: 10,
        });
        log.observe(&tx.plan_frame(Time(90), &pacer, true, Capture::Changed, true));
        let line = log.take_line().unwrap_or_default();
        assert!(line.contains("start=1 encoding=1"));
        assert!(line.contains("concurrent_limits=1 over_window_queue_empty=0 oldest_change_us=80"));
        assert!(line.ends_with("rate_age_us=NA"));
        assert!(log.take_line().is_none());
    }
}
