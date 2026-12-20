//! 反馈对发送队列的影响。只有仲裁决定撤销和插入顺序，节奏器持有队列和令牌。

use super::{MediaSender, OfficePace, Outgoing, PacketKind};
use crate::pacer::Pacer;
use std::collections::BTreeSet;

/// 已验证的反馈。阶段快照的独立判定不改变这里的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum FeedbackEffect {
    /// 已经消费网络样本，携带修复模块批准的补片，允许为空。
    Network(Vec<Outgoing>),
    /// 仅更新帧结算，不新增网络样本或重传。
    DeliveryOnly,
    /// 不影响发送队列。
    StageOnly,
}

impl FeedbackEffect {
    /// 供日志按原始批准结果记录，空批次仍对应一次网络反馈。
    #[must_use]
    pub fn network(&self) -> Option<&[Outgoing]> {
        match self {
            Self::Network(batch) => Some(batch),
            Self::DeliveryOnly | Self::StageOnly => None,
        }
    }

    /// 以当前在途帧为准。审批到入队之间可能已经收到更新的确认。
    pub fn apply(self, sender: &mut MediaSender, pacer: &mut Pacer) {
        let approved = match self {
            Self::StageOnly => return,
            Self::DeliveryOnly => None,
            Self::Network(batch) => Some(batch),
        };
        // 已有预留保留原次序。重复投递的同一批审批不能再插队或重复占用额度。
        let mut queued = BTreeSet::new();
        let mut unique = |packet: &Outgoing| {
            if !sender.wanted(packet) {
                sender.release(packet);
                return false;
            }
            packet.kind != PacketKind::Retransmit
                || packet.fragment.is_none_or(|id| queued.insert(id))
        };
        pacer.retain(&mut unique);
        if let Some(mut batch) = approved {
            batch.retain(unique);
            let mut grant = sender.send_budget(pacer);
            batch.retain(|packet| {
                if grant.reserve_repair(packet.body_bytes()) {
                    return true;
                }
                sender.release(packet);
                false
            });
            pacer.push_front(batch);
        }
    }
}

impl MediaSender {
    fn release(&mut self, packet: &Outgoing) {
        if let (PacketKind::Retransmit, Some(id)) = (packet.kind, packet.fragment) {
            self.network.attempts.cancel(id);
        }
    }

    fn dispatchable(&self, now: super::Time, packet: &Outgoing) -> bool {
        if let (PacketKind::Retransmit, Some(id)) = (packet.kind, packet.fragment) {
            // 本端的审批寿命不等于接收端的剩余重组时间。过期后仍可接受新请求。
            return self
                .network
                .attempts
                .queued_since(id)
                .is_some_and(|at| now.since(at) < self.cfg.deadline_us);
        }
        true
    }

    // 仅在缺少近期双端测量时给正常运动帧留出测量跨度。保持探测、
    // 丢包恢复和已有降速/提速判决的出队时序。
    fn needs_measurement(&self, now: super::Time, pacer: &Pacer) -> bool {
        self.office_motion
            && self.reports
            && self.start_probe.is_none()
            && !self.network.at_capacity_ceiling()
            && !pacer.restarting_media(now)
            && pacer.starting_frame().is_some_and(|frame| {
                self.recent
                    .iter()
                    .rev()
                    .any(|k| k.frame == frame && k.motion)
            })
            && self.network.observation_age(now) <= self.cfg.deadline_us
            && self
                .last_observation()
                .is_some_and(|o| o.feedback.loss_permille == 0)
            && !self
                .network
                .frame_observation()
                .is_some_and(|s| s.kind.independent() && s.valid_at(now, self.cfg.deadline_us))
    }

    /// 回报之后或队列在等待期间，帧可能已经结算。先撤销，再回填令牌和派发。
    pub fn dispatch_ready(
        &mut self,
        now: super::Time,
        pacer: &mut Pacer,
        pacing: bool,
    ) -> crate::pacer::Dispatch {
        let mut expired = false;
        pacer.retain(|packet| {
            if !self.wanted(packet) {
                self.release(packet);
                return false;
            }
            if self.dispatchable(now, packet) {
                return true;
            }
            expired = true;
            self.release(packet);
            false
        });
        let (mut bps, mut decision) = self.dispatch_plan(now, pacer, pacing);
        let resume = self.start_resume(pacer.starting_frame());
        if expired || resume {
            if let Some(OfficePace::Burst { normal, .. }) = decision {
                bps = normal;
                decision = None;
            }
            pacer.backlog_expired(now, bps);
        }
        let held = pacer.parity_measurement();
        let batch = match decision {
            Some(OfficePace::Burst { frame, normal, .. }) => {
                pacer.advance_original(now, frame, normal, bps)
            }
            None if self.needs_measurement(now, pacer) => {
                if self.rate_bps() < self.cfg.start_bps
                    && !self.key_pending()
                    && self.path_budget(now).queue_us() < super::resources::REPORT_INTERVAL_US
                {
                    pacer.dispatch_parity_measurement(now, bps)
                } else {
                    pacer.dispatch_measurement(now, bps)
                }
            }
            _ => pacer.dispatch(now, bps),
        };
        if self.office_motion && self.reports && !batch.packets.is_empty() {
            self.network.begin_dispatch(batch.packets.len());
            // 只有实际从等待状态释放的校验可参与间隔估计。自然分批不作证。
            if let Some(id) = held {
                if batch
                    .packets
                    .iter()
                    .any(|p| p.flags & super::FLAG_PARITY != 0 && p.fragment == Some(id))
                    && self.path_budget(now).queue_us() < super::resources::REPORT_INTERVAL_US
                    && self
                        .last_observation()
                        .is_some_and(|o| o.feedback.loss_permille == 0)
                {
                    self.network.measured_parity(id.0);
                }
            }
        }
        if let Some(pace) = decision.filter(|_| !batch.packets.is_empty()) {
            self.record_pace(now, bps, pace);
        }
        batch
    }

    fn record_pace(&mut self, now: super::Time, bps: u64, pace: OfficePace) {
        match pace {
            OfficePace::Limit(id) => {
                if self.capacity.paced_frame != Some(id) {
                    self.capacity.paced_frame = Some(id);
                    self.event(format!(
                        "office_delivery_pace frame={id} dispatch_bps={bps} flight_bytes={}",
                        self.in_flight()
                    ));
                }
            }
            OfficePace::Burst {
                frame,
                normal,
                sample,
            } => {
                if self.capacity.burst_frame != Some(frame) {
                    self.capacity.burst_frame = Some(frame);
                    self.event(format!(
                        "office_delivery_burst frame={frame} normal_bps={normal} dispatch_bps={bps} \
                         sample_frame={} sample_bps={} sample_age_us={} train_packets={} send_us={} \
                         arrival_us={} train_batches={} queue_us={} flight_bytes={}",
                        sample.frame, sample.bps, now.since(sample.sent), sample.packets, sample.send_us,
                        sample.arrival_us, sample.batches, self.last_observation().map_or(0, |o| o.feedback.queue_delay_us),
                        self.in_flight()
                    ));
                }
            }
        }
    }
}
