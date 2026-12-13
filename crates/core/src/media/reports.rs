//! 收端决定何时回报。产品事件循环和仿真各自推进时钟，共用触发条件。
use super::{MediaReceiver, Time};

/// 一直没有新包、需要的补片或结算变化时，沿用 v1 的空闲反馈间隔。
const IDLE_US: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Settled,
    Received,
    Missing,
    Requested(u32),
    Idle,
}

#[derive(Debug)]
pub struct Report {
    pub reason: Reason,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub struct Check {
    pub expired: Vec<u32>,
    pub report: Option<Report>,
}

#[derive(Debug)]
pub struct Schedule {
    received: bool,
    requested: Option<u32>,
    floor: u32,
    last: Time,
}

impl Schedule {
    #[must_use]
    pub const fn new(now: Time) -> Self {
        Self {
            received: false,
            requested: None,
            floor: 0,
            last: now,
        }
    }

    /// 只请求下次反馈检查时的真实快照，不推进确认边界，不计作视频到达。
    pub const fn requested(&mut self, frame: u32) {
        self.requested = Some(frame);
    }

    /// 任一视频数据报到达，包括探测与补片。多包合并在一次检查里。
    pub const fn received(&mut self) {
        self.received = true;
    }

    /// 本地结算先于回报。边界进展可以来自重组超时，不能直接解释为帧已显示。
    #[must_use]
    pub fn poll(&mut self, rx: &mut MediaReceiver, now: Time) -> Check {
        let (floor, expired) = rx.settle(now);
        let report = self.reason(rx, now, floor).map(|reason| {
            self.received = false;
            self.requested = None;
            self.floor = floor;
            self.last = now;
            Report {
                reason,
                body: rx.feedback_datagram(now),
            }
        });
        Check { expired, report }
    }

    fn reason(&self, rx: &MediaReceiver, now: Time, floor: u32) -> Option<Reason> {
        if floor != self.floor {
            Some(Reason::Settled)
        } else if self.received {
            Some(Reason::Received)
        } else if rx.wants_nack(now) {
            Some(Reason::Missing)
        } else if let Some(frame) = self.requested {
            Some(Reason::Requested(frame))
        } else {
            (now.since(self.last) >= IDLE_US).then_some(Reason::Idle)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_requests_a_snapshot_and_cannot_manufacture_a_receipt() {
        let mut rx = MediaReceiver::detached(Time(0), 250_000);
        let mut schedule = Schedule::new(Time(0));
        rx.log.delivered(41);
        let _ = schedule.poll(&mut rx, Time(100));
        schedule.requested(42);
        let answer = schedule.poll(&mut rx, Time(20_100)).report.unwrap();
        assert_eq!(answer.reason, Reason::Requested(42));
        let snapshot = rx.last_feedback().unwrap();
        assert!(snapshot.confirms(41));
        assert!(!snapshot.confirms(42));
        assert!(schedule.poll(&mut rx, Time(40_100)).report.is_none());
        schedule.requested(42);
        schedule.received();
        rx.log.delivered(42);
        assert_eq!(
            schedule.poll(&mut rx, Time(60_100)).report.unwrap().reason,
            Reason::Settled
        );
        assert!(schedule.poll(&mut rx, Time(80_100)).report.is_none());
    }

    #[test]
    fn first_report_is_not_solicited_by_the_clock_and_video_is_coalesced() {
        let mut rx = MediaReceiver::detached(Time(3), 20_000);
        let mut schedule = Schedule::new(Time(3));
        assert!(schedule.poll(&mut rx, Time(20_003)).report.is_none());
        schedule.received();
        schedule.received();
        let result = schedule.poll(&mut rx, Time(40_003));
        let report = result.report.unwrap();
        assert_eq!(report.reason, Reason::Received);
        assert!(!report.body.is_empty());
        assert!(schedule.poll(&mut rx, Time(40_003)).report.is_none());
        assert!(schedule.poll(&mut rx, Time(1_040_002)).report.is_none());
        assert_eq!(
            schedule
                .poll(&mut rx, Time(1_040_003))
                .report
                .unwrap()
                .reason,
            Reason::Idle
        );
    }

    #[test]
    fn floor_can_advance_without_a_new_packet_and_is_only_reported_once() {
        let mut rx = MediaReceiver::detached(Time(0), 20_000);
        let mut schedule = Schedule::new(Time(0));
        rx.log.advance(5);
        let report = schedule.poll(&mut rx, Time(20_000)).report.unwrap();
        assert_eq!(report.reason, Reason::Settled);
        assert_eq!(rx.last_feedback().unwrap().floor, 5);
        assert!(schedule.poll(&mut rx, Time(40_000)).report.is_none());
    }
}
