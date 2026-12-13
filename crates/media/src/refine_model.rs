//! 两次相邻的单级软件细化观测。仅供 H.264 对照回放使用。
#[derive(Default, Debug)]
pub(super) struct History {
    previous: Option<(u8, u64)>,
    common: u64,
    #[cfg(feature = "h264-refine-model")]
    detail: u64,
}

impl History {
    fn measure(&mut self, qp: u8, predicted: u64, actual: u64) {
        let saved = predicted.saturating_sub(actual);
        self.common = self
            .previous
            .filter(|&(last, _)| qp.checked_add(1) == Some(last))
            .map_or(0, |(_, before)| before.min(saved));
        self.previous = Some((qp, saved));
    }

    fn correction(&self, top: u8) -> u64 {
        self.previous
            .filter(|&(qp, _)| qp == top)
            .map_or(0, |_| self.common)
    }
}

#[cfg(feature = "h264-refine-model")]
impl History {
    // 同源单步后，之前最粗的点都进入下一档。只要新点加入，就不能沿用旧范围的成本。
    // 有新内容、关键帧、跳级或未知采样时由记录端清除历史。
    pub(super) fn adjust(&self, mut choice: crate::qp::Choice) -> crate::qp::Choice {
        let Some(step) = &mut choice.step else {
            return choice;
        };
        let (Some(cost), Some(limit)) = (step.first_bytes, step.limit) else {
            return choice;
        };
        if step.top == step.floor
            && step.step_detail != 0
            && step.step_detail == self.detail
            && choice.qp == step.top
            && step.top > crate::qp::MIN_QP
            && cost > limit
            && cost.saturating_sub(self.correction(step.top)) <= limit
        {
            step.floor -= 1;
            step.stop = "measured";
            choice.qp = step.floor;
        }
        choice
    }

    pub(super) fn record(&mut self, choice: crate::qp::Choice, actual: u64) {
        let Some(step) = choice.step.filter(|s| {
            s.step_detail > 0 && s.floor.checked_add(1) == Some(s.top) && choice.qp == s.floor
        }) else {
            *self = Self::default();
            return;
        };
        // 重新估价后获准的那一步不得再为下一次提供依据。
        let Some(cost) = step
            .first_bytes
            .filter(|&n| step.limit.is_some_and(|limit| n <= limit))
        else {
            *self = Self::default();
            return;
        };
        if self.detail != step.step_detail {
            self.previous = None;
            self.detail = step.step_detail;
        }
        self.measure(choice.qp, cost, actual);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_savings_can_admit_one_more_step_without_raising_the_cap() {
        let mut h = History::default();
        h.measure(25, 9279, 5247);
        assert_eq!(h.correction(25), 0);
        h.measure(24, 10244, 4460);
        assert_eq!(h.correction(24), 4032);
        assert!(22020 - h.correction(24) <= 21876);
        assert_eq!(h.correction(23), 0);
    }

    #[test]
    fn one_cheap_measurement_cannot_hide_an_oversized_next_step() {
        let mut h = History::default();
        h.measure(28, 6696, 5095);
        h.measure(27, 14873, 7251);
        assert!(16420 - h.correction(27) > 14163);
        h.measure(26, 1000, 2000);
        assert_eq!(h.correction(26), 0);
        h.measure(25, 1000, 300);
        h.measure(23, 1100, 350);
        assert_eq!(h.correction(23), 0);
    }
    #[cfg(feature = "h264-refine-model")]
    fn after_two_steps(coarse: [bool; 2]) -> u8 {
        use crate::qp::{Coded, Kind, QpControl};
        let mut q = QpControl::default();
        let mut h = History::default();
        let pixels = 1280 * 720;
        let detail = [1, 1];
        q.on_frame(Kind::Key, 240000, 22, pixels, Coded::Whole(&detail));
        q.on_frame(
            Kind::Change,
            12000,
            24,
            pixels,
            Coded::Changed(&coarse, &detail),
        );
        q.set_refine_step(Some(200000));
        for actual in [8987, 8996] {
            let choice = q.choose(Kind::Refine, 1, 1, pixels, None, None);
            h.record(choice, actual);
            q.on_frame(Kind::Refine, actual, choice.qp, pixels, Coded::Unchanged);
        }
        let next = q.key_bytes(pixels, 21) - q.key_bytes(pixels, 22);
        q.set_refine_step(Some(next - 1));
        h.adjust(q.choose(Kind::Refine, 1, 1, pixels, None, None))
            .qp
    }

    #[cfg(feature = "h264-refine-model")]
    #[test]
    fn a_new_region_joining_at_the_same_qp_has_no_cost_history() {
        assert_eq!(after_two_steps([true, true]), 21);
        assert_eq!(after_two_steps([true, false]), 22);
    }
}
