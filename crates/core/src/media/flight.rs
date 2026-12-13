//! 已发布但尚未结算的帧。每个时间均为发送端本地时刻。
use crate::time::Time;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy)]
pub struct Pending {
    pub id: u32,
    pub published: Time,
    pub body_bytes: u64,
    pub progress: Option<(Time, u16)>,
    pub requested: Option<Time>,
}

#[derive(Default, Debug)]
pub(super) struct Flight(VecDeque<Pending>);

impl Flight {
    pub(super) fn publish(&mut self, id: u32, now: Time, body_bytes: u64) {
        self.0.push_back(Pending {
            id,
            published: now,
            body_bytes,
            progress: None,
            requested: None,
        });
    }

    pub(super) fn report(&mut self, now: Time, progress: &[(u32, u16)], requests: &[(u32, u16)]) {
        for &(id, count) in progress {
            if let Some(frame) = self.0.iter_mut().find(|f| f.id == id) {
                if frame.progress.is_none_or(|(_, old)| count > old) {
                    frame.progress = Some((now, count));
                }
            }
        }
        for frame in &mut self.0 {
            if requests.iter().any(|&(id, _)| id == frame.id) {
                frame.requested = Some(now);
            }
        }
    }

    pub(super) fn frames(&self) -> impl DoubleEndedIterator<Item = &Pending> {
        self.0.iter()
    }

    pub(super) fn contains(&self, id: u32) -> bool {
        self.frames().any(|frame| frame.id == id)
    }

    pub(super) fn recent_bytes(&self, now: Time, interval_us: u64) -> u64 {
        self.frames()
            .filter(|f| now.since(f.active_at()) < interval_us)
            .map(|f| f.body_bytes)
            .sum()
    }

    pub(super) fn take_through(&mut self, floor: u32) -> Option<u32> {
        if self.0.front()?.id > floor {
            return None;
        }
        self.0.pop_front().map(|frame| frame.id)
    }

    /// 仅剩孤立尾帧时，沿用原判丢时钟。询问本身不能让帧续期。
    pub(super) fn question(&self, now: Time, wait: Wait, margin: u64) -> Option<u32> {
        let mut pending = self.frames();
        let tail = pending.next()?;
        if pending.next().is_some() {
            return None;
        }
        let age = now.since(tail.active_at());
        let remaining = wait.duration_us(tail.body_bytes).checked_sub(age)?;
        (remaining != 0 && remaining <= margin).then_some(tail.id)
    }

    /// 保留按发布顺序结算的语义，不能跨过仍在收片的前帧。
    pub(super) fn expire_first(&mut self, now: Time, wait: Wait) -> Option<u32> {
        let first = self.0.front()?;
        if now.since(first.active_at()) < wait.duration_us(first.body_bytes) {
            return None;
        }
        self.0.pop_front().map(|frame| frame.id)
    }
}

impl Pending {
    /// 旧策略把新增收片和重复请求都当成存活信号。两者都不会重写发布时刻。
    #[must_use]
    pub fn active_at(&self) -> Time {
        self.requested
            .max(self.progress.map(|(at, _)| at))
            .unwrap_or(self.published)
    }
}

/// 沿用发送端原先的重组期限、反馈宽限和最低排空速率，不把它们当成带宽测量。
#[derive(Debug, Clone, Copy)]
pub(super) struct Wait {
    feedback_us: u64,
    drain_bps: u64,
}

impl Wait {
    pub(super) fn new(deadline_us: u64, rtt_us: u64, drain_bps: u64) -> Self {
        Self {
            feedback_us: deadline_us
                .saturating_add(rtt_us.saturating_mul(2))
                .saturating_add(60_000),
            drain_bps: drain_bps.max(50_000),
        }
    }

    fn duration_us(self, bytes: u64) -> u64 {
        self.feedback_us
            .saturating_add(bytes.saturating_mul(8_000_000) / self.drain_bps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ask_only_about_an_isolated_frame_with_one_round_trip_left() {
        let mut flight = Flight::default();
        let wait = Wait::new(250_000, 180_000, 800_000);
        // 250 + 360 + 60 + 10 ms。预留往返和两端的检查间隔。
        let margin = 225_000;
        flight.publish(42, Time(0), 1000);
        assert_eq!(flight.question(Time(454_999), wait, margin), None);
        assert_eq!(flight.question(Time(455_000), wait, margin), Some(42));
        assert_eq!(flight.question(Time(680_000), wait, margin), None);
        flight.report(Time(300_000), &[(42, 1)], &[]);
        assert_eq!(flight.question(Time(455_000), wait, margin), None);
        assert_eq!(flight.question(Time(755_000), wait, margin), Some(42));
        flight.publish(43, Time(720_000), 1000);
        assert_eq!(flight.question(Time(755_000), wait, margin), None);
        assert_eq!(flight.expire_first(Time(980_000), wait), Some(42));
    }

    #[test]
    fn repeated_request_and_forward_progress_have_separate_clocks() {
        let mut flight = Flight::default();
        flight.publish(11, Time(5), 1200);
        flight.publish(12, Time(8), 900);
        flight.report(Time(10), &[(11, 3), (11, 2)], &[(11, 4)]);
        flight.report(Time(20), &[(11, 3), (11, 1)], &[(11, 4), (99, 5)]);
        let first = flight.0.front().unwrap();
        assert_eq!(first.published, Time(5));
        assert_eq!(first.progress, Some((Time(10), 3)));
        assert_eq!(first.requested, Some(Time(20)));
        let next = flight.0.back().unwrap();
        assert_eq!((next.progress, next.requested), (None, None));
        flight.report(Time(30), &[(11, 4)], &[]);
        assert_eq!(flight.0.front().unwrap().progress, Some((Time(30), 4)));
    }

    #[test]
    fn the_wait_includes_transfer_and_never_skips_an_active_head() {
        let mut flight = Flight::default();
        flight.publish(1, Time(5), 625);
        flight.publish(2, Time(10), 1);
        let wait = Wait::new(250_000, 10_000, 0);
        flight.report(Time(50), &[], &[(1, 0)]);
        assert_eq!(flight.recent_bytes(Time(60), 11), 625);
        assert_eq!(flight.recent_bytes(Time(61), 11), 0);
        assert_eq!(flight.expire_first(Time(430_049), wait), None);
        assert_eq!(flight.expire_first(Time(430_050), wait), Some(1));
        assert_eq!(flight.take_through(1), None);
        assert_eq!(flight.take_through(2), Some(2));
        assert_eq!(flight.take_through(2), None);
        assert!(!flight.contains(1));
    }
}
