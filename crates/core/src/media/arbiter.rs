//! 反馈对发送队列的影响。只有仲裁决定撤销和插入顺序，节奏器持有队列和令牌。

#[cfg(feature = "h264-plan-repair")]
mod reference;

use super::network::Cause;
use super::{MediaSender, Outgoing, PacketKind};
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
        #[cfg(feature = "h264-recovery-preview")]
        let mut queued_key = None;
        let mut unique = |packet: &Outgoing| {
            #[cfg(feature = "h264-recovery-preview")]
            if let Some(id) = packet.key_preview_id() {
                return sender.wanted(packet) && queued_key.replace(id) != Some(id);
            }
            sender.wanted(packet)
                && (packet.kind != PacketKind::Retransmit
                    || packet.fragment.is_none_or(|id| queued.insert(id)))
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
    pub(super) fn frame_limit(
        &mut self,
        now: super::Time,
        frame: u32,
        bytes: usize,
    ) -> Option<crate::pacer::FrameLimit> {
        if !self.reports || self.codec != super::Codec::H264 || self.cfg.fps > 60 {
            return None;
        }
        if bytes >= 100_000 {
            if let Some(bands) = self.network.frame_bands(now) {
                let (cause, fates) = (bands.fates.cause(), bands.fates);
                let account = format!(
                    "有余额丢 {}/{}，没余额丢 {}/{}，说不准丢 {}/{}",
                    fates.funded.lost,
                    fates.funded.all,
                    fates.broke.lost,
                    fates.broke.all,
                    fates.unsure.lost,
                    fates.unsure.all
                );
                let seen = match cause {
                    Cause::Limiter => &mut self.mechanisms.limiter,
                    Cause::Random => &mut self.mechanisms.random,
                    Cause::Unproven => &mut self.mechanisms.unproven,
                };
                *seen = seen.saturating_add(1);
                if self.limiter_proof && cause == Cause::Random {
                    self.network.clear_limits();
                    self.event(format!(
                        "大帧不限速 frame={frame}：丢包和发送速率无关（{account}）"
                    ));
                    return None;
                }
                self.event(format!(
                    "大帧带宽区间 frame={frame} burst_50ms_bps={}..{} sustained_bps={}..{} {cause:?}（{account}）",
                    bands.burst.0, bands.burst.1, bands.sustained.0, bands.sustained.1
                ));
                return Some(bands.limit(frame));
            }
        }
        if let Some(cap) = self.network.follow_bps(now) {
            return Some(crate::pacer::FrameLimit {
                frame,
                head_bytes: 0,
                head_bps: cap,
                tail_bps: cap,
            });
        }
        if bytes >= 100_000 && self.network.target_bps() <= 250_000 {
            self.network.begin_recovery(now, frame);
        }
        None
    }

    fn release(&mut self, packet: &Outgoing) {
        #[cfg(feature = "h264-recovery-preview")]
        self.finish_key_row(packet);
        if let (PacketKind::Retransmit, Some(id)) = (packet.kind, packet.fragment) {
            self.network.attempts.cancel(id);
        }
    }

    fn dispatchable(&self, now: super::Time, packet: &Outgoing) -> bool {
        #[cfg(feature = "h264-recovery-preview")]
        if let Some(id) = packet.key_preview_id() {
            return self
                .preview
                .as_ref()
                .and_then(|p| p.diverted)
                .filter(|row| row.key == id)
                .and_then(|row| row.queued)
                .is_some_and(|at| now.since(at) < self.cfg.deadline_us);
        }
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
        // 只在开始交网时采用该帧发布时的估计。排队太久、已换路或报告关闭时放弃。
        if let Some(frame) = pacer.starting_frame() {
            let limit = self
                .recent
                .iter_mut()
                .rev()
                .find(|k| k.frame == frame)
                .and_then(|k| {
                    if !self.reports || now.since(k.published) > 300_000 {
                        k.limit = None;
                    }
                    k.limit
                });
            if let Some(l) =
                limit.filter(|l| l.head_bytes != 0 && pacer.limited_frame() != Some(frame))
            {
                self.event(format!(
                    "大帧分段 frame={frame} head_bytes={} head_bps={} tail_bps={}",
                    l.head_bytes, l.head_bps, l.tail_bps
                ));
            }
            pacer.limit_frame(limit);
            #[cfg(feature = "h264-plan-repair")]
            if self.plan_repair_enabled() {
                self.protect_reference(now, pacer, frame);
            }
        } else if let Some(id) = pacer.limited_frame() {
            if !self.reports
                || !self
                    .recent
                    .iter()
                    .any(|k| k.frame == id && k.limit.is_some())
            {
                pacer.limit_frame(None);
            }
        }
        let bps = self.dispatch_bps(now, pacer, pacing);
        let resume = self.start_resume(pacer.starting_frame());
        if expired || resume {
            pacer.backlog_expired(now, bps);
        }
        let mut batch = match self.sharp.as_ref().and_then(|s| s.train_left()) {
            Some((frame, left)) if self.reports => pacer.dispatch_train(now, bps, frame, left),
            Some(_) | None => pacer.dispatch(now, bps),
        };
        if cfg!(feature = "h264-forecast-tail")
            && self.reports
            && !expired
            && !resume
            && self.decode_retry_at(now).is_none()
        {
            if let Some((id, index)) = batch.packets.last().and_then(|p| p.fragment) {
                if self
                    .recent
                    .iter()
                    .rev()
                    .find(|k| k.frame == id)
                    .is_some_and(|k| {
                        k.expedite_tail
                            && now.since(k.published) < self.cfg.deadline_us
                            && usize::from(index) + 2 == k.packets.len()
                    })
                    && pacer.finish_tail(now, &mut batch)
                {
                    self.stats.forecast_tails = self.stats.forecast_tails.saturating_add(1);
                }
            }
        }
        #[cfg(feature = "h264-recovery-preview")]
        if self.plan_policy.probe_copy
            && batch
                .packets
                .first()
                .is_some_and(|p| matches!(p.kind, PacketKind::Probe(_)))
        {
            if let Some(frame) = pacer.probe_candidate() {
                self.copy_probe_frame(now, frame, &mut batch);
            }
        }
        batch
    }
}
