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
    pub fn busy(self, rate_bps: u64, interval_us: u64) -> bool {
        let media_us = self.reserved.media_bytes().saturating_mul(8_000_000) / rate_bps.max(1);
        media_us.saturating_add(self.probe_us) > interval_us
    }
}

impl super::MediaSender {
    /// 探测独占出口时，可以在包串结束前准备一帧，前提是下个编码时刻前能发完探测。
    /// 已有媒体或补片时保持采集时钟的排队上限。两种情况均保留完整预留。
    #[must_use]
    pub fn pacer_busy(&self, grant: SendBudget, pacing: bool) -> bool {
        let fps = if grant.reserved.media_bytes() == 0 {
            self.fps()
        } else {
            self.cfg.fps
        };
        grant.busy(self.pacing_bps(pacing), 1_000_000 / u64::from(fps.max(1)))
    }

    #[must_use]
    pub fn send_budget(&self, pacer: &crate::pacer::Pacer) -> SendBudget {
        let rate = self.rate_bps();
        SendBudget {
            reserved: pacer.reserved(),
            probe_us: pacer.probe_occupancy_us(),
            limit: super::Admission::rate_window(self.rtt_us, rate),
            repair_limit: rate.saturating_mul(self.cfg.deadline_us) / 8_000_000,
        }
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
        let delay = self
            .last_observation()
            .map_or(0, |o| u64::from(o.feedback.queue_delay_us));
        let left = self
            .cfg
            .deadline_us
            .saturating_sub(self.clock.since(key.published))
            .saturating_sub(delay);
        let available = self.rate_bps().saturating_mul(left) / 8_000_000;
        queued.wire_bytes().saturating_add(train.wire_bytes()) <= available
    }

    /// 探测组按整体预留。若与已承诺的流量冲突，保留到下次检查，但不能晚于原有结论。
    pub fn take_probes_for(
        &mut self,
        pacer: &crate::pacer::Pacer,
    ) -> Vec<crate::cc::probe::ProbeCluster> {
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
            self.take_probes()
        } else {
            Vec::new()
        }
    }
}
