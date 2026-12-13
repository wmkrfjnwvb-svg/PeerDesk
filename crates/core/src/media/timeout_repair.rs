//! 首个重传已经出队，仅有一个分片还在被请求，随后反馈中断。
//! 这不是确认丢失。允许在正常节奏器里再试一包，不能周期性盲发。
use super::{Codec, MediaSender, Outgoing, PacketKind, Time, RESEND_WINDOW_US};

/// 产品把超过 200 ms 没显示新变化计为卡顿。这里从发布时估计，
/// 不能获知接收端是否已显示。只给最后一个反馈周期一次主动补发机会。
const INTERACTIVE_STALL_US: u64 = 200_000;
const FEEDBACK_PERIOD_US: u64 = RESEND_WINDOW_US / 2;

#[derive(Debug, Clone, Copy)]
pub(super) struct PendingRepair {
    key: (u32, u16),
    sent: Time,
    repeated: Time,
}

impl MediaSender {
    pub(super) fn watch_repair(&mut self, now: Time, nacks: &[(u32, u16)]) {
        let [key] = nacks else { return };
        let Some(&Some(sent)) = self.resent.get(key) else {
            return;
        };
        if self.reports
            && self.codec == Codec::H264
            && sent < now
            && now.since(sent) < self.resend_after_us()
        {
            self.pending_repair = Some(PendingRepair {
                key: *key,
                sent,
                repeated: now,
            });
        }
    }

    /// 从最后一次反馈开始等满往返、排队和四分之一往返的抖动余量。
    /// 下限是两个反馈周期。时间只由网络观测决定，不向控制器的 25 ms 心跳取整。
    #[must_use]
    pub fn timeout_repair_due(&self) -> Option<Time> {
        let wait = self.resend_after_us().saturating_add(self.rtt_us / 4);
        self.pending_repair
            .map(|p| p.repeated.plus(wait.max(RESEND_WINDOW_US)))
    }

    /// 按到期时间只取一次，成功时交给原有节奏器。新反馈优先。
    pub fn take_timeout_repair(&mut self, now: Time) -> Option<Outgoing> {
        if now < self.timeout_repair_due()? {
            return None;
        }
        let probe = self.pending_repair.take()?;
        let (id, index) = probe.key;
        if !self.reports
            || self.in_flight_full(now)
            || id <= self.last_key
            || self.last_frame <= id
            || self.unacked.front()?.0 != id
            || self.resent.get(&probe.key) != Some(&Some(probe.sent))
        {
            return None;
        }
        let kept = self.recent.iter().find(|k| k.frame == id)?;
        // 旧帧按实际请求修复。仅在预计赶得上本帧时限时才主动补发，
        // 按半个 RTT 加最近一次排队估计送达，不把到期时刻当成送达时刻。
        let transit = self.resend_after_us().saturating_sub(self.rtt_us / 2);
        let arrival_age = now.since(kept.published).saturating_add(transit);
        let deadline = self.cfg.deadline_us.min(INTERACTIVE_STALL_US);
        if arrival_age >= deadline || arrival_age.saturating_add(FEEDBACK_PERIOD_US) < deadline {
            return None;
        }
        let packet = kept.packets.get(usize::from(index))?;
        let out = Outgoing {
            kind: PacketKind::Retransmit,
            ..packet.clone()
        };
        self.resent.insert(probe.key, None);
        self.record_repairs(std::slice::from_ref(&out));
        Some(out)
    }
}
