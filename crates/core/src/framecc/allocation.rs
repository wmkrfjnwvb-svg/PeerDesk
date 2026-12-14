//! 对原始估计给出的两种短期用途做互斥分配。读取额度不消耗它，计时使用发送端时钟。
use super::{Sample, Time};

/// 一轮往返和最多一轮反馈间隔内有效。原帧估计仍按原始观测演进。
#[derive(Debug, Clone, Copy)]
struct Allowance {
    granted: Time,
    rtt_us: u64,
    expires: Time,
    usage: Usage,
}

impl Allowance {
    /// 返回的是旧负载的下界时，可从这一报告再等一轮往返。过期的额度不会被唤醒。
    fn observe_in_flight(&mut self, now: Time, last_send: Option<Time>) {
        if last_send.is_some_and(|sent| sent < self.granted) {
            let first_round = self.granted.plus(self.rtt_us);
            self.expires = self.expires.max(now.min(first_round).plus(self.rtt_us));
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Usage {
    /// 已证实的同窗交付仅供节奏器排空在途修复，不能提高编码目标。
    Drain(u64),
    /// 未经确认的峰值回落只释放预算中原有的余量，不能高于原片测量。
    Encoding(u64),
}

#[derive(Debug, Default, Clone)]
pub(super) struct Allocation {
    active: Option<Allowance>,
    last_report: Option<Time>,
}

impl Allocation {
    pub(super) fn reported(&mut self, now: Time) {
        self.last_report = Some(now);
    }

    pub(super) fn grant(&mut self, now: Time, rtt_us: u64, usage: Usage) -> Option<Time> {
        if rtt_us == 0 {
            return None;
        }
        let feedback_us = self.last_report.map_or(0, |at| now.since(at).min(rtt_us));
        let expires = now.plus(rtt_us).plus(feedback_us);
        self.active = Some(Allowance {
            granted: now,
            rtt_us,
            expires,
            usage,
        });
        Some(expires)
    }

    pub(super) fn expire(&mut self, now: Time) {
        if self.active.is_some_and(|a| now >= a.expires) {
            self.active = None;
        }
    }

    pub(super) fn accept(&mut self, sample: Sample) {
        // 更高的交付下界不能单独证明需要再降一次。新的容量样本直接取代旧判断。
        self.active = self.active.filter(|credit| {
            matches!(
                (credit.usage, sample),
                (Usage::Encoding(_), Sample::AtLeast(_))
            )
        });
    }

    pub(super) fn observe_in_flight(&mut self, now: Time, last_send: Option<Time>) {
        if let Some(allowance) = &mut self.active {
            allowance.observe_in_flight(now, last_send);
        }
    }

    pub(super) fn encoding(&self, target: u64, at: Option<Time>) -> u64 {
        let live = self.active.filter(|a| at.is_none_or(|now| now < a.expires));
        match live.map(|a| a.usage) {
            Some(Usage::Encoding(bps)) => bps.max(target),
            _ => target,
        }
    }

    pub(super) fn repair_bps(&self, now: Time) -> Option<u64> {
        let allowance = self.active?;
        match allowance.usage {
            Usage::Drain(bps) if now < allowance.expires => Some(bps),
            Usage::Drain(_) | Usage::Encoding(_) => None,
        }
    }
}
