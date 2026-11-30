//! 量尺位置：每一帧在每个阶段的时刻，算出各段用时。仿真和真机日志用同一份代码。
//!
//! 延迟目标看“采集 → 显示”；卡顿时看是哪一段占了时间（归因）。清晰度的量法在 e2e 里（文字区域画质）。

use crate::time::Time;

/// 一帧经过的阶段，按先后。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// 采集到（画面变化被拿到的时刻）。
    Captured,
    /// 编码完。
    Encoded,
    /// 最后一个包发出。
    Sent,
    /// 最后一个包到达接收端。
    Arrived,
    /// 解码完。
    Decoded,
    /// 显示上屏。
    Shown,
}

/// 一帧各阶段的时刻。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameTimes {
    captured: Option<Time>,
    encoded: Option<Time>,
    sent: Option<Time>,
    arrived: Option<Time>,
    decoded: Option<Time>,
    shown: Option<Time>,
}

impl FrameTimes {
    fn slot(&mut self, stage: Stage) -> &mut Option<Time> {
        match stage {
            Stage::Captured => &mut self.captured,
            Stage::Encoded => &mut self.encoded,
            Stage::Sent => &mut self.sent,
            Stage::Arrived => &mut self.arrived,
            Stage::Decoded => &mut self.decoded,
            Stage::Shown => &mut self.shown,
        }
    }

    /// 某个阶段的时刻。
    #[must_use]
    pub const fn at(&self, stage: Stage) -> Option<Time> {
        match stage {
            Stage::Captured => self.captured,
            Stage::Encoded => self.encoded,
            Stage::Sent => self.sent,
            Stage::Arrived => self.arrived,
            Stage::Decoded => self.decoded,
            Stage::Shown => self.shown,
        }
    }

    /// 记下某个阶段的时刻（同一阶段只记第一次）。
    pub fn mark(&mut self, stage: Stage, at: Time) {
        self.slot(stage).get_or_insert(at);
    }

    /// 从 `from` 到 `to` 用了多久（微秒）；有一头没记就是 `None`。
    #[must_use]
    pub fn span_us(&self, from: Stage, to: Stage) -> Option<u64> {
        Some(self.at(to)?.since(self.at(from)?))
    }

    /// 采集到显示的总延迟（微秒）。
    #[must_use]
    pub fn total_us(&self) -> Option<u64> {
        self.span_us(Stage::Captured, Stage::Shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_come_from_the_marked_stages_and_the_first_mark_wins() {
        let mut f = FrameTimes::default();
        assert_eq!(f.total_us(), None, "没记全不算");
        for (stage, ms) in [
            (Stage::Captured, 0),
            (Stage::Encoded, 6),
            (Stage::Sent, 10),
            (Stage::Arrived, 18),
            (Stage::Decoded, 21),
            (Stage::Shown, 30),
        ] {
            f.mark(stage, Time::from_millis(ms));
        }
        f.mark(Stage::Shown, Time::from_millis(99));
        assert_eq!(f.total_us(), Some(30_000));
        assert_eq!(f.span_us(Stage::Sent, Stage::Arrived), Some(8_000));
        assert_eq!(f.span_us(Stage::Encoded, Stage::Decoded), Some(15_000));
    }
}
