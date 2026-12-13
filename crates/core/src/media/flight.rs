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

    pub(super) fn report(
        &mut self,
        _now: Time,
        _progress: &[(u32, u16)],
        _requests: &[(u32, u16)],
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
