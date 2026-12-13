//! 核对连续两次瓶颈证据。只借用相邻原片观测的独立时间，不修改原始测量。
use super::{Sample, Span, Time};
use crate::cc::alr::WINDOW_US;

#[derive(Clone, Debug, Default)]
pub(super) struct Pressure {
    path_start: Option<Time>,
    previous: Option<Stretch>,
}

#[derive(Clone, Debug)]
struct Stretch {
    sent: Time,
    received: Time,
    available: Time,
    duration_us: u64,
}

impl Pressure {
    pub fn interrupt(&mut self) {
        self.previous = None;
    }

    pub fn change_path(&mut self, now: Time) {
        self.interrupt();
        self.path_start = Some(now);
    }

    /// 至多借用前一帧的实际拉长量，避免滚动重复累计。两端时钟各自比较。
    pub fn prior_us(&mut self, now: Time, span: &Span, sample: Sample) -> u64 {
        let previous = self.previous.take();
        let Sample::Capacity(_, duration_us) = sample else {
            return 0;
        };
        let (Some(start), Some(sent), Some(first), Some(received)) = (
            span.first_send,
            span.last_send,
            span.first_recv,
            span.last_recv,
        ) else {
            return 0;
        };
        if self.path_start.is_some_and(|at| start <= at) || now.since(sent) >= WINDOW_US {
            return 0;
        }
        self.previous = Some(Stretch {
            sent,
            received,
            available: now,
            duration_us,
        });
        previous
            .filter(|p| start > p.sent && first > p.received && now.since(p.sent) < WINDOW_US)
            // 同一反馈轮的两帧可能被同一次排队拉长。只有额外的原片缺口能在轮内佐证。
            .filter(|p| start > p.available || span.lost > 0)
            .map_or(0, |p| p.duration_us)
    }
}
