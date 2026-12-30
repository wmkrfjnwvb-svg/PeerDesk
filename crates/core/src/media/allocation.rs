//! 统一按数据报包体核算，并单列外层头。出队和交网是两种事件。
//! 节奏器持有未派发的实物，发送端只累计已经交网的费用。
use super::{Outgoing, PacketKind, FLAG_PARITY};
use crate::cc::probe::PROBE_PACKET_BYTES;
use crate::proto::HEADER_LEN;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Traffic {
    pub original: u64,
    pub parity: u64,
    pub repair: u64,
    pub probe: u64,
    headers: u64,
}

impl Traffic {
    pub(crate) fn packets<'a>(packets: impl IntoIterator<Item = &'a Outgoing>) -> Self {
        let mut result = Self::default();
        for packet in packets {
            result.add(packet);
        }
        result
    }

    pub(crate) fn add(&mut self, packet: &Outgoing) {
        let entry = match packet.kind {
            PacketKind::Probe(_) => &mut self.probe,
            PacketKind::Retransmit => &mut self.repair,
            // 恢复行在节奏器里仍和其他补片共享单份修复额度。
            #[cfg(feature = "h264-recovery-preview")]
            PacketKind::Media if packet.key_preview_id().is_some() => &mut self.repair,
            PacketKind::Media if packet.flags & FLAG_PARITY != 0 => &mut self.parity,
            PacketKind::Media => &mut self.original,
        };
        *entry = entry.saturating_add(packet.body_bytes());
        self.headers = self.headers.saturating_add(header());
    }

    pub(crate) fn reserve_probes(&mut self, count: u32) {
        let n = u64::from(count);
        let body = u64::from(PROBE_PACKET_BYTES).saturating_sub(header());
        self.probe = self.probe.saturating_add(n.saturating_mul(body));
        self.headers = self.headers.saturating_add(n.saturating_mul(header()));
    }

    /// 由媒体令牌支付的包体。探测按获批的包串速度单独派发。
    #[must_use]
    pub fn media_bytes(self) -> u64 {
        self.original
            .saturating_add(self.parity)
            .saturating_add(self.repair)
    }

    /// 全部数据报的实际字节，含探测和外层头。
    #[must_use]
    pub fn wire_bytes(self) -> u64 {
        self.media_bytes()
            .saturating_add(self.probe)
            .saturating_add(self.headers)
    }
}

fn header() -> u64 {
    u64::try_from(HEADER_LEN).unwrap_or(u64::MAX)
}

impl Outgoing {
    pub(crate) fn body_bytes(&self) -> u64 {
        u64::try_from(self.body.len()).unwrap_or(u64::MAX)
    }
}

/// 单次决策读取的一份队列快照。媒体、纠错、补发和探测都按包体占用。
#[derive(Debug, Clone, Copy)]
pub struct SendBudget {
    pub reserved: Traffic,
    /// 下一次开编的在途窗口。探测也不得挤占其中已承诺的费用。
    pub limit: u64,
    // 补片的服务期限独立于新增参考的准入窗口。只按可持续速率估算，
    // 不把突发令牌或临时加速当作必然能兑现的额度。
    pub(super) repair_limit: u64,
    pub(super) probe_us: u64,
}

impl SendBudget {
    #[must_use]
    pub fn committed(self) -> u64 {
        self.reserved
            .media_bytes()
            .saturating_add(self.reserved.probe)
    }

    #[must_use]
    pub fn available(self) -> u64 {
        self.limit.saturating_sub(self.committed())
    }

    fn fits(&self, bytes: u64) -> bool {
        self.committed() == 0 || bytes <= self.available()
    }

    // 按实际服务次序计算。补片可以把原片和校验片往后推，但不消除其债务。
    // 整组探测和此前批准的补片不能重复预留。队首仍允许一个不可分割的包启程。
    pub(super) fn reserve_repair(&mut self, bytes: u64) -> bool {
        let ahead = self.reserved.probe.saturating_add(self.reserved.repair);
        if ahead > 0 && bytes > self.repair_limit.saturating_sub(ahead) {
            return false;
        }
        self.reserved.repair = self.reserved.repair.saturating_add(bytes);
        true
    }

    #[must_use]
    pub fn occupancy_us(self, rate_bps: u64) -> u64 {
        let media_us = self.reserved.media_bytes().saturating_mul(8_000_000) / rate_bps.max(1);
        media_us.saturating_add(self.probe_us)
    }

    #[must_use]
    pub fn busy(self, rate_bps: u64, interval_us: u64) -> bool {
        self.occupancy_us(rate_bps) > interval_us
    }
}

impl super::MediaSender {
    /// 探测独占出口时，可以在包串结束前准备一帧，前提是下个编码时刻前能发完探测。
    /// 已有媒体或补片时保持采集时钟的排队上限。两种情况均保留完整预留。
    #[must_use]
    pub fn pacer_busy(&self, grant: SendBudget, pacing: bool) -> bool {
        grant.busy(self.pacing_bps(pacing), self.queue_limit_us(grant))
    }

    pub(super) fn queue_limit_us(&self, grant: SendBudget) -> u64 {
        let fps = if grant.reserved.media_bytes() == 0 {
            self.fps()
        } else {
            self.cfg.fps
        };
        1_000_000 / u64::from(fps.max(1))
    }

    #[must_use]
    pub fn send_budget(&self, pacer: &crate::pacer::Pacer) -> SendBudget {
        self.path_budget(self.clock).grant(pacer)
    }

    /// 已获批的起步探测碰到后来发布的关键帧。确认前不能再开新参考，
    /// 两者用实际码率和该帧剩余期限共同结算，不借用试发目标速率。
    fn shares_key_deadline(&self, id: u32, train: Traffic, queued: Traffic) -> bool {
        let Some(probe) = self.start_probe.filter(|p| p.id == id) else {
            return false;
        };
        let Some(key) = self
            .flight
            .frames()
            .next()
            .filter(|f| f.id == self.reference.anchor())
        else {
            return false;
        };
        if probe.sent_at >= key.published || queued.probe != 0 || queued.repair != 0 {
            return false;
        }
        let path = self.path_budget(self.clock);
        let left = path
            .deadline_us
            .saturating_sub(self.clock.since(key.published))
            .saturating_sub(path.queue_us());
        let available = path.bytes_in(left);
        queued.wire_bytes().saturating_add(train.wire_bytes()) <= available
    }

    // 空闲唤醒或批量收包会把一串原片压在很短的接收窗口中。这时把
    // 画面放到探测前面，反而可能让画面承担唤醒等待。证据必须来自刚刚
    // 发送的关键帧，且没有纠错替代、重传、缺报和显著压缩。
    fn yield_start_probe(&self, id: u32) -> bool {
        if !self.plan_policy.defer_probe
            || self.codec != super::Codec::H264
            || self.rtt_us < 200_000
            || self.key_pending()
            || self.last_frame != self.reference.anchor()
            || !self
                .input_since
                .is_some_and(|at| self.clock.since(at) > super::planner::Deadline::TARGET_US)
            || !self.start_probe.is_some_and(|p| {
                // 第一组还没有探测结果。关键帧超时后首次收到完整回执也
                // 不能代替带宽验证。只有前一组达标后才可能生成下一组。
                p.prev_target_bps != 0
                    && p.id == id
                    && self.clock.since(p.sent_at) < super::START_PROBE_TICK_US
            })
        {
            return false;
        }
        let period = 1_000_000 / u64::from(self.cfg.fps.max(1));
        let Some(span) = self.original_delivery(self.clock, period) else {
            return false;
        };
        let sent = &self.network.attempts;
        span.frames == 1
            && matches!(span.state, crate::cc::delivery::State::Measured { .. })
            && span.receive_us.saturating_mul(2) >= span.send_us
            && span.receive_us <= span.send_us.saturating_mul(2)
            && self
                .recent
                .back()
                .is_some_and(|k| k.frame == self.last_frame && k.packets.len() == span.packets)
            && sent.originals_delivered(self.last_frame)
            && sent
                .last_complete(self.last_frame)
                .is_some_and(|t| span.age_us == Some(self.clock.since(t)))
    }

    /// 只在实际交网后调用。允许刚才让位的整组探测立即重查预算，
    /// 避免拖到下一次控制器轮询，挡住第二幅输入。仍由节奏器发出。
    pub fn resume_probe_after_send(&mut self, pacer: &mut crate::pacer::Pacer) {
        let Some(id) = self.timing.deferred_probe else {
            return;
        };
        if self.pending_probe.is_none_or(|p| p.id != id) {
            self.timing.deferred_probe = None;
            return;
        }
        if self.input_since.is_none() && pacer.is_empty() {
            for probe in self.take_probes_for(pacer) {
                pacer.push_probe(probe);
            }
        }
    }

    /// 探测组按整体预留。若与已承诺的流量冲突，保留到下次检查，但不能晚于原有结论。
    pub fn take_probes_for(
        &mut self,
        pacer: &crate::pacer::Pacer,
    ) -> Vec<crate::cc::probe::ProbeCluster> {
        self.timing.deferred_probe = None;
        let Some(cluster) = self.pending_probe else {
            return Vec::new();
        };
        let live = if cluster.id & super::IDLE_PROBE_ID_BASE != 0 {
            !self.probing_late && self.probing.is_some_and(|p| p.id == cluster.id)
        } else {
            self.start_probe.is_some_and(|p| p.id == cluster.id)
        };
        if !live {
            self.pending_probe = None;
            return Vec::new();
        }
        let mut cost = Traffic::default();
        cost.reserve_probes(cluster.packets);
        let budget = self.send_budget(pacer);
        if budget.fits(cost.probe) || self.shares_key_deadline(cluster.id, cost, budget.reserved) {
            if self.yield_start_probe(cluster.id) {
                self.timing.deferred_probe = Some(cluster.id);
                return Vec::new();
            }
            self.take_probes()
        } else {
            Vec::new()
        }
    }
}
