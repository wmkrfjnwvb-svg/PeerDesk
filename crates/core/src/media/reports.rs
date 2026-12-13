//! 收端决定何时回报。产品事件循环和仿真各自推进时钟，共用触发条件。
use super::{MediaReceiver, Time};

/// 一直没有新包、需要的补片或结算变化时，沿用 v1 的空闲反馈间隔。
const IDLE_US: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Settled,
    Received,
    Missing,
    Reminder,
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
    floor: u32,
    last: Time,
    reconfirm_us: Option<u64>,
    reminder: Option<Time>,
}

impl Schedule {
    #[must_use]
    pub const fn new(now: Time) -> Self {
        Self {
            received: false,
            floor: 0,
            last: now,
            reconfirm_us: None,
            reminder: None,
        }
    }

    /// H.264 静默确认对照。只有最新帧肯定回执可能单独补报一次。
    /// 等待一轮本地重组时限，正常反馈更早覆盖该帧时自动合并。
    pub fn reconfirm_after(&mut self, deadline_us: u64) {
        self.reconfirm_us = (deadline_us > 0 && deadline_us < IDLE_US).then_some(deadline_us);
        self.reminder = None;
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
            self.floor = floor;
            self.last = now;
            let body = rx.feedback_datagram(now);
            self.reminder = self
                .reconfirm_us
                .filter(|_| reason == Reason::Settled)
                .filter(|_| rx.last_feedback().is_some_and(|fb| fb.confirms(floor)))
                .map(|wait| now.plus(wait));
            Report { reason, body }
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
        } else if now.since(self.last) >= IDLE_US {
            Some(Reason::Idle)
        } else {
            self.reminder
                .filter(|&due| due <= now)
                .map(|_| Reason::Reminder)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_tail_receipt_after_a_silent_reassembly_period() {
        let mut rx = MediaReceiver::detached(Time(0), 250_000);
        let mut schedule = Schedule::new(Time(0));
        schedule.reconfirm_after(250_000);
        rx.log.delivered(42);
        let first = schedule.poll(&mut rx, Time(8_240_000)).report.unwrap();
        assert_eq!(first.reason, Reason::Settled);
        assert!(schedule.poll(&mut rx, Time(8_480_000)).report.is_none());
        let second = schedule.poll(&mut rx, Time(8_500_000)).report.unwrap();
        assert_eq!(second.reason, Reason::Reminder);
        assert!(rx.last_feedback().unwrap().confirms(42));
        assert!(schedule.poll(&mut rx, Time(8_760_000)).report.is_none());
        assert_eq!(
            schedule
                .poll(&mut rx, Time(9_500_000))
                .report
                .unwrap()
                .reason,
            Reason::Idle
        );
    }

    #[test]
    fn regular_feedback_already_repeats_the_receipt_and_new_loss_cancels_it() {
        let mut rx = MediaReceiver::detached(Time(0), 250_000);
        let mut schedule = Schedule::new(Time(0));
        schedule.reconfirm_after(250_000);
        rx.log.delivered(8);
        assert!(schedule.poll(&mut rx, Time(20_000)).report.is_some());
        schedule.received();
        assert_eq!(
            schedule.poll(&mut rx, Time(40_000)).report.unwrap().reason,
            Reason::Received
        );
        assert!(schedule.poll(&mut rx, Time(300_000)).report.is_none());
        rx.log.delivered(9);
        assert!(schedule.poll(&mut rx, Time(320_000)).report.is_some());
        rx.log.advance(10);
        assert!(schedule.poll(&mut rx, Time(360_000)).report.is_some());
        assert!(schedule.poll(&mut rx, Time(620_000)).report.is_none());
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
