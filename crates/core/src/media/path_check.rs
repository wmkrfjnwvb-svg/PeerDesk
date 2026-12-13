//! 原尺寸首图一个原片都没有回报便超时，在重试大帧前检查前向是否能及时交付。
//! 检查本身只解除等待，试验中仍由现有探测统计记账。没有应答也有固定的退出期限。
use super::{Outgoing, FLAG_PADDING, IDLE_PROBE_TIMEOUT_US, RESEND_WINDOW_US, START_PROBE_ID_BASE};
use crate::cc::report::{PacketKind, PacketResult};
use crate::Time;

// 起步组的高端留给路径检查。本地标识不放进短填充包，接收端只报告数据报序号。
const CHECK: PacketKind = PacketKind::Probe(START_PROBE_ID_BASE | (START_PROBE_ID_BASE - 1));

#[derive(Debug)]
pub(super) struct PathCheck {
    start: Time,
    next: Time,
}

impl PathCheck {
    pub fn new(start: Time) -> Self {
        Self { start, next: start }
    }

    pub fn waiting(&self, now: Time) -> bool {
        now < self.start.plus(IDLE_PROBE_TIMEOUT_US)
    }

    pub fn take(&mut self, now: Time, rtt: u64) -> Option<Outgoing> {
        if !self.waiting(now) || now < self.next {
            return None;
        }
        self.next = now.plus(rtt.max(RESEND_WINDOW_US));
        Some(Outgoing {
            flags: FLAG_PADDING,
            body: vec![0],
            kind: CHECK,
            fragment: None,
        })
    }

    pub fn returned(&self, now: Time, rtt: u64, p: &PacketResult) -> bool {
        p.sent.kind == CHECK
            && p.recv_time.is_some()
            && p.sent.send_time >= self.start
            && p.sent.send_time <= now
            && self.waiting(now)
            && now.since(p.sent.send_time) <= rtt.saturating_add(RESEND_WINDOW_US)
    }
}
