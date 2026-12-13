//! 收端决定何时回报。产品事件循环和仿真各自推进时钟，共用触发条件。
use super::{Codec, DecodeJob, MediaReceiver, Time};

/// 一直没有新包、需要的补片或结算变化时，沿用 v1 的空闲反馈间隔。
const IDLE_US: u64 = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Settled,
    Received,
    Missing,
    Idle,
    /// 上次请求的参考帧与后继同次交解码。只再次确认交付，不保证已经显示。
    Chain,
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

/// 一份数据报释放的连续依赖。独立收齐的多帧、并列分支和单纯的结算推进均不算。
#[derive(Debug)]
pub(super) struct Chain {
    head: u32,
    tail: u32,
}

impl Chain {
    pub(super) fn from_jobs(jobs: &[DecodeJob]) -> Option<Self> {
        let [first, .., last] = jobs else {
            return None;
        };
        if jobs.iter().any(|job| job.header.codec != Codec::H264)
            || !jobs.windows(2).all(|pair| {
                matches!(pair, [a, b] if !b.header.key
                && b.ref_frame == a.frame_id && Some(b.frame_id) == a.frame_id.checked_add(1))
            })
        {
            return None;
        }
        Some(Self {
            head: first.frame_id,
            tail: last.frame_id,
        })
    }

    fn confirmed(&self, rx: &MediaReceiver) -> bool {
        rx.last_feedback().is_some_and(|fb| {
            fb.floor == self.tail && (self.head..=self.tail).all(|id| fb.confirms(id))
        })
    }
}

#[derive(Debug)]
pub struct Schedule {
    received: bool,
    floor: u32,
    last: Time,
    requested: Option<u32>,
    confirm: bool,
}

impl Schedule {
    #[must_use]
    pub const fn new(now: Time) -> Self {
        Self {
            received: false,
            floor: 0,
            last: now,
            requested: None,
            confirm: false,
        }
    }

    /// 任一视频数据报到达，包括探测与补片。多包合并在一次检查里。
    pub const fn received(&mut self) {
        self.received = true;
    }

    /// 本地结算先于回报。边界进展可以来自重组超时，不能直接解释为帧已显示。
    #[must_use]
    pub fn poll(&mut self, rx: &mut MediaReceiver, now: Time) -> Check {
        let (floor, expired) = rx.settle(now);
        let report = self.reason(rx, now, floor).map(|(reason, requested)| {
            let body = rx.feedback_datagram(now);
            // 只观察上次真正请求的队首。下面任何一次常规回报都会捎带当前位图。
            self.confirm = rx.released.take().is_some_and(|chain| {
                reason == Reason::Settled
                    && self.requested == Some(chain.head)
                    && self.floor.wrapping_add(1) == chain.head
                    && chain.confirmed(rx)
            });
            self.requested = requested;
            self.received = false;
            self.floor = floor;
            self.last = now;
            Report { reason, body }
        });
        Check { expired, report }
    }

    fn reason(&self, rx: &MediaReceiver, now: Time, floor: u32) -> Option<(Reason, Option<u32>)> {
        let reason = if floor != self.floor {
            Reason::Settled
        } else if self.received {
            Reason::Received
        } else if let Some(&(id, _)) = rx.nacks(now, 1).first() {
            return Some((Reason::Missing, rx.reports.then_some(id)));
        } else if now.since(self.last) >= IDLE_US {
            Reason::Idle
        } else if self.confirm
            && rx.reports
            && now > self.last
            && rx.decoded == Some(floor)
            && rx.reassembler.progress(1).is_empty()
        {
            // 没有其他反馈可以捎带，按当前状态生成一份。不能重放旧到达和旧缺片。
            Reason::Chain
        } else {
            return None;
        };
        Some((reason, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

#[cfg(test)]
mod released;
