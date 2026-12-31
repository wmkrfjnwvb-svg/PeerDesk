//! 单次操作的配对实验。重放前序帧的占用，固定初始码率、回执与图像到达时间，
//! 只替换开编入口。没有更早的参考历史和逐包丢失记录，不能据此预测整场交付。

use peerdesk_core::adaptive::Feedback;
use peerdesk_core::governor::FpsGovernor;
use peerdesk_core::media::admission::Decision;
use peerdesk_core::media::planner::{Capture, Recheck};
use peerdesk_core::media::{encode_feedback_v2, MediaSender, SenderConfig};
use peerdesk_core::pacer::Pacer;
use peerdesk_core::video::{Codec, EncodedFrame};
use peerdesk_core::{Error, Time};

/// 以上一帧开始时刻为基准。新变化的时刻从单次内容任务的采集时刻回退派发等待得到。
#[derive(Debug, Clone, Copy)]
pub struct Previous {
    pub change_at_us: u64,
    pub injection_to_change_us: u64,
    pub cost_us: u64,
    pub bytes: usize,
    pub key: bool,
    pub link_bps: u64,
    pub rtt_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub at_us: u64,
    pub decision: Decision,
    pub retry: Option<Time>,
    pub queued: usize,
    pub recent_bytes: u64,
    pub window_bytes: u64,
    pub grant: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub checks: Vec<Check>,
    pub wait_us: Option<u64>,
}

/// 已发布的非关键帧。只复原在途占用，不用历史帧重新决定是否准入。
#[derive(Debug, Clone, Copy)]
pub struct Publication {
    pub start: Time,
    pub end: Time,
    pub bytes: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct Report {
    pub at: Time,
    pub feedback: Feedback,
    pub before_bytes: u64,
    pub rate_bps: u64,
}

#[derive(Debug, Clone)]
pub struct Flight {
    pub older: Vec<Publication>,
    pub capacity_bps: u64,
    pub rtt_us: u64,
    pub reports: Vec<Report>,
    /// 旧版只保存聚合反馈，单独控制是否推断一次收片进度。
    pub infer_progress: bool,
}

/// 前一帧开编前的帧率历史。上一帧仍须在虚拟时间到达完成时才计费。
#[derive(Debug, Clone)]
pub struct History {
    pub flight: Option<Flight>,
    pub before: FpsGovernor,
    pub start: Time,
    /// 交回成品的时刻和字节数，供没有配对历史的操作续接。
    pub end: Time,
    pub bytes: usize,
    pub budget: usize,
    pub encode_us: u64,
    pub fps_after: u32,
    /// 仅重放变化时已在执行的空补清。等待期间不得预知后续任务。
    pub refinements: Vec<(u64, u64)>,
    pub receipt_us: Option<u64>,
}

impl Previous {
    /// 在两个独立的发送端执行。只在首处真实分歧前认为两条路径拥有相同的状态。
    pub fn compare(self, history: Option<&History>) -> Result<(Run, Run), Error> {
        if self.cost_us > 60_000_000
            || self.change_at_us > 60_000_000
            || self.bytes == 0
            || self.bytes > 16 * 1024 * 1024
            || self.link_bps == 0
            || self.rtt_us == 0
        {
            return Err(Error::InvalidArgument("bad operation history"));
        }
        Ok((
            self.run(false, history, false)?,
            self.run(true, history, false)?,
        ))
    }

    /// 只跑统一入口，`light` 打开小帧少付间隔试验（见 [`MediaSender::set_light_slots`]）。
    pub fn replay(self, history: &History, light: bool) -> Result<Run, Error> {
        self.run(true, Some(history), light)
    }

    fn run(self, unified: bool, history: Option<&History>, light: bool) -> Result<Run, Error> {
        const TICK: u64 = 1_000_000 / 60;
        let flight = history.and_then(|h| h.flight.as_ref());
        let cfg = SenderConfig {
            fps: 60,
            // FrameV1 的起点是容量。非多帧样本只有目标码率，反推等效容量，
            // 不能把已经打过折的目标再打一次折。
            start_bps: flight.map_or_else(
                || {
                    self.link_bps
                        .saturating_mul(1000)
                        .div_ceil(peerdesk_core::framecc::UTIL_PERMILLE)
                },
                |f| f.capacity_bps,
            ),
            // 多帧样本实测 165+25、202+31 片，符合 15% RS 保护。
            profile: if flight.is_some() {
                peerdesk_core::adaptive::Profile::WIRELESS
            } else {
                peerdesk_core::adaptive::Profile::STABLE
            },
            ..SenderConfig::default()
        };
        let mut tx = MediaSender::detached(cfg, Codec::H264);
        tx.set_reports(true);
        tx.set_light_slots(light);
        tx.set_fec(peerdesk_core::transport::Fec::Rs);
        let origin = history.map_or(Time::ZERO, |h| h.start);
        let mut seq = 0;
        let rtt = flight.map_or(self.rtt_us, |f| f.rtt_us);
        let mut events = flight.into_iter().flat_map(|f| &f.reports).peekable();
        let mut progress = flight.is_some_and(|f| f.infer_progress);
        if let Some(f) = flight {
            tx.set_probe_ids(true);
            // 较早帧交网完成后才开始本次准入实验。不拟合这些帧内部的分片节拍。
            for frame in &f.older {
                let task = tx.start_frame(frame.start, rtt);
                let image = EncodedFrame {
                    payload: vec![0; frame.bytes],
                    key: false,
                    qp: None,
                };
                for packet in tx.finish_frame(frame.end, &task, Some(image), false)? {
                    tx.on_packet_sent(frame.end, seq, &packet);
                    seq += 1;
                }
            }
        }
        if let Some(h) = history {
            tx.restore_replay_governor(h.before.clone());
        }
        let mut pacer = Pacer::new(origin);
        let mut job = tx.start_frame(origin, rtt);
        if let Some(h) = history {
            job.budget = h.budget;
        }
        let mut done = Some(origin.plus(self.cost_us));
        let change = origin.plus(self.change_at_us);
        let mut release = history.and_then(|h| {
            h.refinements
                .iter()
                .find(|&&(a, b)| a <= self.change_at_us && self.change_at_us < b)
                .map(|&(_, b)| origin.plus(b))
        });
        let mut next_check = change;
        let mut changed = false;
        let mut next_send = None;
        let mut ack = None;
        let mut blocked = false;
        let mut run = Run {
            checks: Vec::new(),
            wait_us: None,
        };
        // 同一时刻先结算旧帧。载荷取自已发生的工作，准入看不到新画面的大小或耗时。
        while let Some(now) = [
            done,
            next_send,
            ack,
            release,
            events.peek().map(|e| e.at),
            Some(next_check),
        ]
        .into_iter()
        .flatten()
        .min()
        {
            if now.since(change) > 2_000_000 {
                break;
            }
            if done == Some(now) {
                done = None;
                tx.set_encode_time(history.map_or(self.cost_us, |h| h.encode_us), true);
                let image = EncodedFrame {
                    payload: vec![0; self.bytes],
                    key: self.key,
                    qp: None,
                };
                let packets = tx.finish_frame(now, &job, Some(image), false)?;
                tx.enqueue_frame(now, &mut pacer, packets);
                next_send = Some(now);
                if changed {
                    next_check = now;
                }
            }
            if next_send == Some(now) {
                let batch = tx.dispatch_ready(now, &mut pacer, true);
                for packet in batch.packets {
                    tx.on_packet_dispatched(now, seq, &packet, Some(batch.rate_bps));
                    seq += 1;
                }
                next_send = pacer.next_due(now, batch.rate_bps);
                if next_send.is_some_and(|t| t <= now) {
                    return Err(Error::Inconsistent("operation pacer did not advance"));
                }
                if next_send.is_none() {
                    // 有精确的确认时刻就按此注入。其余帧保留无丢失假设。
                    let recorded = history.and_then(|h| h.receipt_us);
                    ack =
                        Some(recorded.map_or(now.plus(self.rtt_us), |us| origin.plus(us).max(now)));
                }
            }
            if let Some(report) = events.next_if(|e| e.at == now) {
                if tx.in_flight() != report.before_bytes || tx.rate_bps() != report.rate_bps {
                    return Err(Error::Inconsistent("flight history differs from recording"));
                }
                // floor 已在上次报告中推进到倒数第二帧，且本次仍在收包。
                // 在这段已知持续组装的区间只推断至少一片。不能把每份反馈都当续期。
                let marker = [(job.frame_id, peerdesk_core::transport::PROGRESS | 1)];
                let parts = if progress
                    && tx.pending_frames().count() == 1
                    && report.feedback.floor + 1 == job.frame_id
                    && report.feedback.recv_bytes_per_s > 0
                {
                    progress = false;
                    &marker[..]
                } else {
                    &[]
                };
                let buf = encode_feedback_v2(&report.feedback, parts, None);
                if !tx.on_feedback_datagram(now, &buf)?.is_empty() {
                    return Err(Error::Inconsistent("unexpected repair in flight history"));
                }
            }
            if ack == Some(now) {
                ack = None;
                tx.on_feedback(
                    now,
                    &Feedback {
                        floor: job.frame_id,
                        delivered: 1,
                        queue_delay_us: 0,
                        loss_permille: 0,
                        recv_bytes_per_s: u32::try_from(self.link_bps / 8).unwrap_or(u32::MAX),
                    },
                );
            }
            if now == change && !changed {
                changed = true;
                tx.end_startup_refinement();
                tx.screen_changed(now);
            }
            if release == Some(now) {
                release = None;
                next_check = now;
            }
            if now != next_check {
                let wake = blocked
                    && if unified {
                        tx.transport_ready(now, &pacer, true)
                    } else {
                        !tx.in_flight_full(now) && !tx.pacer_busy(tx.send_budget(&pacer), true)
                    };
                if !wake {
                    continue;
                }
            }
            tx.expire_unacked(now);
            let busy = done.is_some() || release.is_some();
            let (decision, retry, start) = if unified {
                let plan = tx.plan_frame(
                    now,
                    &pacer,
                    true,
                    Capture::Operation {
                        age_us: self
                            .injection_to_change_us
                            .saturating_add(now.since(change)),
                    },
                    busy,
                );
                let retry = match plan.recheck() {
                    Recheck::Cadence(t) | Recheck::Decoder(t) => Some(t),
                    Recheck::Transport | Recheck::Normal => None,
                };
                (plan.opportunity().decision(), retry, plan.into_start())
            } else if busy {
                (Decision::Encoding, None, None)
            } else {
                // 保留旧版的顺序，先报价，再检查需求和准入。
                let grant = tx.send_budget(&pacer);
                let occupied = tx.pacer_busy(grant, true);
                let wanted = tx.frame_demand(true).wanted();
                let decision = tx.request_frame(now, wanted, false, occupied).decision();
                let retry = if decision == Decision::Cadence {
                    tx.input_retry_at(now).max(tx.decode_retry_at(now))
                } else {
                    None
                };
                (
                    decision,
                    retry,
                    (decision == Decision::Start).then(|| grant.at(now)),
                )
            };
            let admission = tx.admission(now);
            let grant = start.map(|s| tx.start_frame(s, rtt).budget);
            run.checks.push(Check {
                at_us: now.micros(),
                decision,
                retry,
                queued: pacer.queued_bytes(),
                recent_bytes: admission.recent_bytes,
                window_bytes: admission.rate_window_bytes.max(admission.frame_floor_bytes),
                grant,
            });
            if grant.is_some() {
                run.wait_us = Some(now.since(change));
                break;
            }
            blocked = matches!(decision, Decision::Network(_));
            let tick = now.plus(TICK - now.since(origin) % TICK);
            next_check = retry.filter(|t| *t > now).map_or(tick, |t| tick.min(t));
        }
        Ok(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_encoder_and_never_uses_future_payload_to_grant() -> Result<(), Error> {
        let history = Previous {
            change_at_us: 10_000,
            injection_to_change_us: 7_000,
            cost_us: 20_000,
            bytes: 12_000,
            key: false,
            link_bps: 20_000_000,
            rtt_us: 40_000,
        };
        let (old, new) = history.compare(None)?;
        assert_eq!(old, new);
        assert_eq!(
            old.checks.first().map(|c| c.decision),
            Some(Decision::Encoding)
        );
        assert!(new.wait_us.is_some_and(|t| t >= 10_000));
        let mut large = history;
        large.bytes = 300_000;
        let (old, new) = large.compare(None)?;
        assert_eq!(old, new);
        assert!(new
            .checks
            .iter()
            .any(|c| matches!(c.decision, Decision::Network(_))));
        assert!(new.wait_us.is_some_and(|t| t > 10_000));
        Ok(())
    }
}
