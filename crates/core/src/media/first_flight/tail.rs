//! 首图尾片的重传时钟。只决定在原有补洞时限之上还要等多久。
//! 不能写容量、改变待发字节数，或以时间到了代替已到达的证据。
use super::{PacketKind, PacketResult, Time};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TailRule {
    Fixed,
    ReportLag,
    Expected,
    FromSend,
    FromProgress,
}

/// 对端时刻只和对端时刻比。本机收到报告和预计下一次到达共用发送时钟。
#[derive(Debug, Clone, Copy)]
struct Progress {
    received: Time,
    reported: Time,
    expected: Time,
}

impl Progress {
    fn protection(self, rule: TailRule, sent: Time, rtt: u64, room: u64) -> u64 {
        // room 已扣除正常往返和排队。本轮若延长，还应保留一次补洞往返。
        match rule {
            TailRule::Fixed | TailRule::ReportLag => 0,
            TailRule::Expected => self.expected.since(sent),
            TailRule::FromSend => self.expected.since(sent).min(room),
            TailRule::FromProgress if room <= rtt => 0,
            TailRule::FromProgress => {
                let latest = self.reported.plus(room.saturating_sub(rtt));
                self.expected.min(latest).since(sent)
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct TailClock {
    pub(super) newest_ack: Option<Time>,
    report_lag: u64,
    rule: TailRule,
    progress: Option<Progress>,
}

impl TailClock {
    pub(super) fn new(rule: TailRule) -> Self {
        Self {
            newest_ack: None,
            report_lag: 0,
            rule,
            progress: None,
        }
    }

    pub(super) fn observe(&mut self, now: Time, results: &[PacketResult], pace: u64) {
        let ack = results
            .iter()
            .filter(|r| r.sent.frame == Some(1) && r.recv_time.is_some())
            .map(|r| r.sent.send_time)
            .max();
        if ack > self.newest_ack {
            self.newest_ack = ack;
            if let Some(at) = ack.filter(|_| self.rule != TailRule::Fixed) {
                self.report_lag = now.since(at);
            }
        }
        if !matches!(self.rule, TailRule::Fixed | TailRule::ReportLag) {
            self.observe_original(now, results, pace);
        }
    }

    fn observe_original(&mut self, now: Time, results: &[PacketResult], pace: u64) {
        let Some(received) = results
            .iter()
            .filter(|r| r.sent.frame == Some(1) && r.sent.kind == PacketKind::Media)
            .filter_map(|r| r.recv_time)
            .max()
        else {
            return;
        };
        if self
            .progress
            .is_some_and(|prior| received <= prior.received)
        {
            return;
        }
        // 固定在收到有效进展时。之后的空报告不能按新速率重置等待。
        let mtu = u64::try_from(crate::proto::MAX_DATAGRAM).unwrap_or(1200);
        let interval = mtu.saturating_mul(8_000_000) / pace.max(1);
        self.progress = Some(Progress {
            received,
            reported: now,
            expected: now.plus(interval),
        });
    }

    pub(super) fn delay(&self, sent: Time, rtt: u64, room: u64, deadline: Time) -> u64 {
        // 确认比缺片更晚发送的原片后，不再增加等待。
        if self.newest_ack.is_some_and(|at| at > sent) {
            return 0;
        }
        let delay = self.report_lag.clamp(rtt, rtt.saturating_mul(2));
        let Some(last) = self.progress else {
            return delay;
        };
        let progress = last.protection(self.rule, sent, rtt, room);
        delay.max(progress.min(deadline.since(sent).saturating_sub(rtt)))
    }
}
