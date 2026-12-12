//! 只在起步没有取得画面样本时尝试一次；不重启原来的起步探测。
mod wan;
use super::*;
use crate::cc::probe::{PROBE_PACKET_BYTES, SPARSE_ID};
use crate::cc::report::PacketResult;
use crate::framecc::{FrameCc, MIN_ARRIVED_TO_RAISE, UTIL_PERMILLE};
pub(super) use wan::Cadence;

// 等一次干净的发送空隙，超过这个时间就放弃。三包按 1.2 Mbps 共跨 16 ms。
pub(super) const WINDOW_US: u64 = 100_000;
const MAX_BPS: u64 = 1_200_000;
const _: () = assert!(MIN_ARRIVED_TO_RAISE == 3 && PROBE_PACKET_BYTES <= 1200);

pub(super) enum Sparse {
    Watching(u32),
    Waiting(Time),
    Measuring {
        wan: bool,
        until: Time,
        arrived: Vec<PacketResult>,
    },
    Done,
}

impl MediaSender {
    // 先在副本上走现有的关键帧、送达时间和像素预算判断，不能替它批准升档。
    fn sparse_can_restore(&self, now: Time, capacity: u64) -> bool {
        let offered = capacity.saturating_mul(UTIL_PERMILLE) / 1_000;
        let full = crate::scale::FULL_PERMILLE;
        let fits = |rate| self.scale.clone().decide(now, rate, self.key_pending()) == full;
        !fits(self.rate_bps()) && fits(offered)
    }

    fn sparse_safe(&self, now: Time, wan: bool) -> bool {
        self.reports
            && self.probe_ids
            && self.idle_probe
            && self.codec == Codec::H264
            && self.cfg.max_payload >= (PROBE_PACKET_BYTES as usize).saturating_sub(HEADER_LEN)
            && self.rate.frame_rate_sample().is_none()
            && self.rate.last_limited_frame().is_none()
            && self.stats.keyframes == 1
            && self.stats.lost == 0
            && self.stats.nack_requests == 0
            && self.stats.retransmitted == 0
            && self.stats.probes.start_bytes == 0
            && self.stats.probes.idle_bytes == 0
            && self.rate_bps() == self.cfg.start_bps.saturating_mul(UTIL_PERMILLE) / 1000
            && if wan {
                self.long_path() && self.sent_start.is_some_and(|t| now.since(t) <= 125_000)
            } else {
                self.view.is_none() && (1..=START_PROBE_TICK_US).contains(&self.rtt_us)
            }
            && self
                .alr
                .started()
                .is_some_and(|t| now.since(t) >= APP_LIMITED_AFTER_US)
            && !self.governor.fit_limited()
            && self
                .sent_start
                .is_some_and(|t| now.since(t) < crate::scale::IDLE_AFTER_US)
            && self
                .last_obs
                .is_some_and(|o| o.feedback.queue_delay_us == 0 && o.feedback.loss_permille == 0)
    }

    fn sparse_rates(&self, wan: bool) -> (u64, u64) {
        let capped = |permille: u64, limit: u64| {
            self.cfg
                .start_bps
                .saturating_mul(permille)
                .saturating_div(1000)
                .min(limit)
                .min(self.cfg.max_bps)
        };
        if wan {
            // 远端用原画面节奏范围的低端限制采信，高端限制试发，不能以试发目标代替测量。
            let (low, high) = crate::framecc::PACE_PERMILLE;
            (capped(low, 1_250_000), capped(high, 1_750_000))
        } else {
            let target = capped(1200, MAX_BPS);
            (target, target)
        }
    }

    // 起步时偶尔会先有一幅多分片补清画面。只看最近连续单包，
    // 但先前已量到容量、排队或有丢失都不再符合条件。
    pub(super) fn sparse_sent(&mut self, total: u32) {
        if let Sparse::Watching(single) = &mut self.sparse {
            *single = if total == 1 {
                single.saturating_add(1)
            } else {
                0
            };
        } else if total != 1 {
            self.sparse_cancel();
        }
    }

    pub(super) fn sparse_tick(&mut self, now: Time) {
        match self.sparse {
            Sparse::Watching(_) | Sparse::Done => return,
            Sparse::Measuring { until, .. } => {
                if now >= until {
                    self.sparse_finish(ProbeVerdict::TimedOut);
                }
                return;
            }
            Sparse::Waiting(until) if now >= until => {
                self.sparse = Sparse::Done;
                return;
            }
            Sparse::Waiting(_) => {}
        }
        let wan = self.long_path();
        let gap = if wan {
            self.wan_gap(now)
        } else {
            self.unacked.is_empty() && self.history.in_flight() == 0
        };
        if !gap || self.pending_probe.is_some() {
            return;
        }
        let (ceiling, target) = self.sparse_rates(wan);
        // 低起步速率下，连这组的首尾发送都排不进一次时钟周期，不试。
        let span_bits_us =
            u64::from(MIN_ARRIVED_TO_RAISE - 1) * u64::from(PROBE_PACKET_BYTES) * 8_000_000;
        if span_bits_us > target.saturating_mul(START_PROBE_TICK_US)
            || !self.sparse_safe(now, wan)
            || !self.sparse_can_restore(now, ceiling)
        {
            self.sparse = Sparse::Done;
            return;
        }
        let wait = if wan {
            self.rtt_us.saturating_add(150_000)
        } else {
            WINDOW_US
        };
        self.sparse = Sparse::Measuring {
            wan,
            until: now.plus(wait),
            arrived: Vec::new(),
        };
        self.pending_probe = Some(ProbeCluster {
            id: SPARSE_ID,
            target_bps: target,
            packets: MIN_ARRIVED_TO_RAISE,
        });
        self.event(format!("稀疏画面：只验证一组，节奏 {target} bps"));
    }

    pub(super) fn sparse_report(
        &mut self,
        now: Time,
        packets: &[PacketResult],
        feedback: &Feedback,
    ) {
        if matches!(self.sparse, Sparse::Done) {
            return;
        }
        if packets.iter().any(|p| p.recv_time.is_none()) {
            self.sparse_cancel();
            return;
        }
        let long = self.long_path();
        if matches!(self.sparse,Sparse::Measuring {wan, ..} if wan != long) {
            self.sparse_cancel();
            return;
        }
        if long {
            for p in packets {
                if now.since(p.sent.send_time) > self.rtt_us.saturating_add(START_PROBE_TICK_US) {
                    if matches!(self.sparse, Sparse::Measuring { .. }) {
                        self.sparse_finish(ProbeVerdict::TimedOut);
                    }
                    self.cadence = Cadence::default();
                    return;
                }
                if let (Some(frame), Some(recv)) = (p.sent.frame, p.recv_time) {
                    // 网络包已到不等于整帧已交付；本次反馈还没有经过 acknowledge。
                    let bit = feedback.floor.wrapping_sub(frame);
                    if !feedback
                        .delivered
                        .checked_shr(bit)
                        .is_some_and(|d| d & 1 != 0)
                    {
                        self.sparse_cancel();
                        return;
                    }
                    self.cadence.picture(frame, p.sent.send_time, recv);
                }
            }
        }
        let Sparse::Measuring {
            wan,
            until,
            arrived,
        } = &mut self.sparse
        else {
            return;
        };
        if now >= *until {
            self.sparse_finish(ProbeVerdict::TimedOut);
            return;
        }
        arrived.extend(
            packets
                .iter()
                .filter(|p| p.sent.kind == PacketKind::Probe(SPARSE_ID)),
        );
        if arrived.len() < MIN_ARRIVED_TO_RAISE as usize {
            return;
        }
        let wan = *wan;
        let measured = if wan {
            if !arrived
                .last()
                .is_some_and(|p| self.cadence.followed(p.sent.send_time))
            {
                return;
            }
            self.cadence.bound(arrived)
        } else {
            FrameCc::sparse_bound(now, arrived)
        }
        .map(|b| b.min(self.sparse_rates(wan).0));
        if let Some(bps) =
            measured.filter(|&b| self.sparse_safe(now, wan) && self.sparse_can_restore(now, b))
        {
            self.rate.on_start_probe(now, bps);
            self.drain_notes(now);
            self.sparse_finish(ProbeVerdict::Confirmed);
        } else {
            self.sparse_finish(ProbeVerdict::Denied);
        }
    }

    pub(super) fn sparse_cancel(&mut self) {
        if matches!(self.sparse, Sparse::Measuring { .. }) {
            self.sparse_finish(ProbeVerdict::Aborted);
        } else {
            self.sparse = Sparse::Done;
        }
    }

    fn sparse_finish(&mut self, verdict: ProbeVerdict) {
        self.sparse = Sparse::Done;
        if self.pending_probe.is_some_and(|c| c.id == SPARSE_ID) {
            self.pending_probe = None;
        }
        if let Some(n) = self.stats.probes.run_verdicts.get_mut(verdict.index()) {
            *n = n.saturating_add(1);
        }
        self.event(format!("稀疏画面探测：{}", verdict.name()));
    }
}
