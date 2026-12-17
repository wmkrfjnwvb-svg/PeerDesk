//! 采集只查询是否到点。只有成功发布的帧才能推进节奏，计时从开编算起。

use crate::{policy::Scene, time::Time};

const SECOND_US: u64 = 1_000_000;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Cadence {
    last: Option<Time>,
    // 以微秒乘目标帧率保存不足一拍的误差，避免每帧除法丢掉小数。
    late: u64,
}

impl Cadence {
    pub(super) fn due(&self, now: Time, scene: Scene, rate: u32) -> bool {
        let Some(last) = self.last else {
            return true;
        };
        let elapsed = now.since(last);
        let fps = u64::from(rate);
        if scene.continuous() {
            // 源拍由微秒整数表示，允许小于 1 µs 的取整差。
            elapsed.saturating_mul(fps).saturating_add(self.late) > SECOND_US.saturating_sub(fps)
        } else {
            elapsed >= (SECOND_US / fps) * 9 / 10
        }
    }

    /// 主动重试用完整的一拍。旧的迟到补偿和抖动容差只接纳已经到来的画面。
    pub(super) fn next_slot(&self, rate: u32) -> Option<Time> {
        self.last
            .map(|start| start.plus(SECOND_US.div_ceil(u64::from(rate))))
    }

    pub(super) fn published(
        &mut self,
        start: Time,
        scene: Scene,
        source: u32,
        before: u32,
        after: u32,
        spare: bool,
    ) {
        let last = self.last.replace(start);
        // 电影等整拍，游戏才需要保留不整除的相位。换档和停顿后不追赶旧额度。
        if scene != Scene::Game || before != after || after >= source || !spare {
            self.late = 0;
            return;
        }
        if let Some(last) = last {
            let fps = u64::from(after);
            let total = start
                .since(last)
                .saturating_mul(fps)
                .saturating_add(self.late);
            let excess = total.saturating_sub(SECOND_US);
            let tick = SECOND_US.div_ceil(u64::from(source)) * fps;
            self.late = if excess < tick { excess } else { 0 };
        }
    }
}
