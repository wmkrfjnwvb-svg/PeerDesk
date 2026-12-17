//! 只在提交软件补清晰任务之前决定能否花掉这一步。提交后参考已经改变，不丢弃产物。
use super::{qp, H264Encoder, REFINE_STEP_US};
use crate::content::Area;
use peerdesk_core::scale::LONG_IDLE_US;
use peerdesk_core::time::Time;

/// 上次合格单步的实际成本。以原样本字节数的千分之一为单位，
/// 可以连续扣除已测的变化比例和没有采样的提交费用，无需逐帧舍入。
struct Calibration {
    qp: u8,
    actual: u64,
    remaining: u64,
    prior: [Option<u64>; 2],
    edited: bool,
}

impl Calibration {
    fn completed(qp: u8, actual: u64, previous: Option<Self>) -> Self {
        let prior = match previous {
            Some(last) if !last.edited && last.qp == qp.saturating_add(1) => {
                [Some(last.actual), last.prior[0]]
            }
            Some(_) | None => [None, None],
        };
        Self {
            qp,
            actual,
            remaining: actual.saturating_mul(1000),
            prior,
            edited: false,
        }
    }

    /// 连续细化直接用上一步。跨输入时取能排除一次尖峰或低谷的最短奇数窗口。
    /// 丢失相邻步或上次输入已耗尽样本时，不借旧参考的历史。
    fn typical(&self) -> u64 {
        match self.prior {
            [Some(a), Some(b)] if self.edited => self.actual.clamp(a.min(b), a.max(b)),
            [Some(_) | None, Some(_) | None] => self.actual,
        }
    }

    /// 排空后再等也没有新回报。只在整帧估算高于三次相邻实测的整个范围时，
    /// 用完成这三步的平均成本限制外推。当前画面变便宜时仍保留本次估算。
    fn after_edit(&self, raw: u64) -> Option<u64> {
        let [Some(a), Some(b)] = self.prior else {
            return None;
        };
        if !self.edited || raw <= self.actual.max(a).max(b) {
            return None;
        }
        let total = u128::from(a) + u128::from(b) + u128::from(self.actual);
        u64::try_from(total.div_ceil(3)).ok()
    }

    /// 面积与细节取较大的损耗。多次改同一块也累计扣除，不假定采样能证明像素相同。
    fn consume(&mut self, area: Option<Area>, bytes: u64) {
        self.edited = true;
        let spent = match area {
            Some(a) => self.actual.saturating_mul(a.by_points.max(a.by_detail)),
            None => bytes.saturating_mul(1000),
        };
        self.remaining = self.remaining.saturating_sub(spent);
    }
}

/// 普通细化只对紧接着的一次报价有效。只有靠单步特例完成的样本能跨输入保存。
#[derive(Default)]
enum Last {
    #[default]
    Empty,
    Regular {
        qp: u8,
        bytes: u64,
        adjustment: u64,
        shortfall: u64,
    },
    Step(Calibration),
}

/// 同一参考链各 QP 的最近一次单步超支。跳过和未提交的尝试不产生样本。
pub(super) struct History {
    last: Last,
    over: [u64; qp::MAX_QP as usize + 1],
}

impl Default for History {
    fn default() -> Self {
        Self {
            last: Last::Empty,
            over: [0; qp::MAX_QP as usize + 1],
        }
    }
}

#[derive(Clone, Copy)]
enum PathState {
    Idle,
    Tracking,
    Constrained,
}

impl PathState {
    fn from_service(service: peerdesk_core::media::ServiceBudget, stale: bool) -> Self {
        if stale && service.idle() {
            Self::Idle
        } else if !stale && service.queue_sampled() && !service.queue_full() {
            Self::Tracking
        } else {
            Self::Constrained
        }
    }
}

impl History {
    /// 仅用刚完成的普通单步与其原报价的偏差校准下一次试算。
    /// 不增加预算，不改变硬性上限，也不越过一个被拒的候选。
    pub(super) fn corrected(&self, mut choice: qp::Choice, allowance: u64) -> qp::Choice {
        let Last::Regular { qp, adjustment, .. } = self.last else {
            return choice;
        };
        let Some(step) = &mut choice.step else {
            return choice;
        };
        let (Some(raw), Some(accepted), Some(limit)) =
            (step.last_bytes, step.accepted_bytes, step.limit)
        else {
            return choice;
        };
        if qp != step.top || choice.qp != step.floor || step.floor <= qp::MIN_QP {
            return choice;
        }
        if raw > limit || raw <= allowance || accepted > allowance {
            return choice;
        }
        let revised = raw.saturating_sub(adjustment);
        if revised > allowance || revised <= accepted {
            return choice;
        }
        step.floor -= 1;
        step.accepted_bytes = Some(revised);
        step.stop = "calibrated";
        choice.qp = step.floor;
        choice.candidate = step.floor;
        choice
    }

    fn price(&self, choice: qp::Choice, target: u64, path: PathState) -> Option<(u64, u64)> {
        let step = choice.step?;
        step.limit?;
        let raw = step.accepted_bytes?;
        if choice.qp != step.floor {
            return None;
        }
        if raw <= target {
            return Some((raw, raw));
        }
        Some(self.calibrate(step, raw, path))
    }

    fn calibrate(&self, step: qp::Step, raw: u64, path: PathState) -> (u64, u64) {
        let center = match &self.last {
            // 连续细化且链路有新证据，用上一帧实际费用校准，预留不低于它。
            // 不把另一段画面在较粗一级倍程的超支当作本次必付费用。
            Last::Regular { qp, bytes, .. }
                if *qp == step.top && matches!(path, PathState::Tracking) =>
            {
                let center = raw.midpoint(*bytes);
                return (center, center.max(*bytes));
            }
            Last::Step(last) if last.qp == step.top => match path {
                PathState::Idle => last
                    .after_edit(raw)
                    .unwrap_or_else(|| raw.midpoint(last.typical())),
                PathState::Constrained | PathState::Tracking => raw.midpoint(last.typical()),
            },
            Last::Empty | Last::Regular { .. } | Last::Step(_) => raw,
        };
        let risk = self
            .over
            .get(usize::from(step.floor) + 6)
            .copied()
            .unwrap_or_default();
        (center, center.max(risk))
    }

    pub(super) fn observe(
        &mut self,
        kind: qp::Kind,
        choice: qp::Choice,
        target: u64,
        bytes: u64,
        area: Option<Area>,
    ) {
        let (previous, shortfall) = match std::mem::take(&mut self.last) {
            Last::Step(last) => (Some(last), 0),
            Last::Regular { qp, shortfall, .. } if choice.step.is_some_and(|s| s.top == qp) => {
                (None, shortfall)
            }
            Last::Regular { .. } | Last::Empty => (None, 0),
        };
        match kind {
            qp::Kind::Key => self.over.fill(0),
            qp::Kind::Change => {
                if let Some(mut last) = previous {
                    last.consume(area, bytes);
                    if last.remaining != 0 {
                        self.last = Last::Step(last);
                    }
                }
            }
            qp::Kind::Refine => self.completed(choice, target, bytes, previous, shortfall),
        }
    }

    fn completed(
        &mut self,
        choice: qp::Choice,
        target: u64,
        bytes: u64,
        previous: Option<Calibration>,
        shortfall: u64,
    ) {
        let Some(step) = choice.step.filter(|step| step.floor == choice.qp) else {
            return;
        };
        let (Some(limit), Some(raw)) = (step.limit, step.accepted_bytes) else {
            return;
        };
        let qp = choice.qp;
        if raw > target {
            self.last = Last::Step(Calibration::completed(qp, bytes, previous));
            if let Some(slot) = self.over.get_mut(usize::from(qp)) {
                *slot = if bytes > limit { bytes } else { 0 };
            }
        } else if bytes <= limit {
            // 相邻同源单步一高一低时，先抵扣前次低估。一次误差只能影响相邻步骤。
            let (adjustment, shortfall) = if step.top == qp.saturating_add(1) {
                (
                    raw.saturating_sub(bytes).saturating_sub(shortfall) / 2,
                    bytes.saturating_sub(raw),
                )
            } else {
                (0, 0)
            };
            self.last = Last::Regular {
                qp,
                bytes,
                adjustment,
                shortfall,
            };
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Estimate {
    pub pending: peerdesk_core::media::PendingReference,
    pub center: u64,
    pub reserve: u64,
    pub wire_bytes: u64,
    pub available: u64,
}

pub(super) struct Quote(pub Option<Estimate>);
impl std::fmt::Display for Quote {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Some(q) = self.0 else { return Ok(()) };
        write!(
            f,
            " estimated_wire={} available_wire={} center_bytes={} reserve_bytes={} work={:?}",
            q.wire_bytes, q.available, q.center, q.reserve, q.pending
        )
    }
}

impl H264Encoder {
    pub(super) fn refine_estimate(&self, choice: qp::Choice, target: u64) -> Option<Estimate> {
        let service = self.service?;
        let path = PathState::from_service(service, self.rate_stale);
        let (center, reserve) = self.refine_cost.price(choice, target, path)?;
        let bytes = usize::try_from(reserve).ok()?;
        Some(Estimate {
            pending: service.pending(),
            center,
            reserve,
            wire_bytes: service.wire_bytes(bytes)?,
            available: service.available(REFINE_STEP_US),
        })
    }

    /// 链路已空时，旧的大帧记录不能独自阻止进展。中心估算仍按完整交网量付费。
    fn fits_idle_path(&self, quote: Estimate) -> bool {
        let Some(service) = self.service.filter(|s| s.idle()) else {
            return false;
        };
        usize::try_from(quote.center)
            .ok()
            .and_then(|n| service.wire_bytes(n))
            .is_some_and(|wire| wire <= quote.available)
    }

    /// 带宽证据过期且新任务预计挤占交互时段时，暂缓后台工作。
    /// 沿用分辨率策略的长静止边界，静止无回报时也有机会继续变清晰。
    pub(super) fn defer_refine(&self, quote: Estimate) -> bool {
        if quote.wire_bytes <= quote.available {
            return false;
        }
        // 完整一步装不下且已有更早的参考时，至少等完一个平滑间隔。
        if self.service.is_some_and(|s| s.accelerating_backlog()) {
            return true;
        }
        self.rate_stale
            && !self.fits_idle_path(quote)
            && self
                .frame_at
                .zip(self.changed_at)
                .is_some_and(|(now, at): (Time, Time)| now.since(at) < LONG_IDLE_US)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl History {
        fn predict(&self, choice: qp::Choice, target: u64) -> Option<(u64, u64)> {
            self.price(choice, target, PathState::Constrained)
        }
    }

    fn step(qp: u8, raw: u64, limit: u64) -> qp::Choice {
        qp::Choice {
            qp,
            source: "refine",
            candidate: qp,
            step: Some(qp::Step {
                top: qp + 1,
                floor: qp,
                limit: Some(limit),
                last_bytes: Some(raw),
                accepted_bytes: Some(raw),
                stop: "first_over_budget",
            }),
        }
    }

    #[test]
    fn adjust_only_the_adjacent_quote_from_a_completed_single_step() {
        let mut h = History::default();
        let mut ask = step(31, 27_195, 174_222);
        let plan = ask.step.as_mut().unwrap();
        plan.top = 33;
        plan.last_bytes = Some(42_949);
        plan.stop = "budget";
        assert_eq!(h.corrected(ask, 42_525).qp, 31);
        let prior = step(33, 11_708, 174_222);
        h.observe(qp::Kind::Refine, prior, 14_097, 7_821, None);
        let revised = h.corrected(ask, 42_525);
        assert_eq!(revised.qp, 30);
        assert_eq!(revised.step.unwrap().floor, 30);
        assert_eq!(revised.step.unwrap().accepted_bytes, Some(41_006));
        assert_eq!(h.corrected(ask, 41_005).qp, 31);
        let mut capped = ask;
        capped.step.as_mut().unwrap().limit = Some(42_948);
        assert_eq!(h.corrected(capped, 42_525).qp, 31);
        h.observe(qp::Kind::Change, ask, 42_525, 10, None);
        assert_eq!(h.corrected(ask, 42_525).qp, 31);
    }

    #[test]
    fn an_overpriced_step_must_not_hide_the_previous_underestimate() {
        let mut h = History::default();
        h.observe(
            qp::Kind::Refine,
            step(28, 19201, 174222),
            29098,
            31094,
            None,
        );
        h.observe(
            qp::Kind::Refine,
            step(27, 21198, 174222),
            44503,
            11911,
            None,
        );
        let mut ask = step(26, 23402, 174222);
        ask.step.as_mut().unwrap().last_bytes = Some(49238);
        assert_eq!(h.corrected(ask, 44744).qp, 26);
    }

    #[test]
    fn drained_reference_prices_the_first_step_after_edits_from_completed_costs() {
        let mut h = History::default();
        let ask = step(22, 5783, 6296);
        for (qp, cost) in [(25, 4375), (24, 4578), (23, 5034)] {
            h.observe(qp::Kind::Refine, step(qp, 4300, 6296), 2424, cost, None);
        }
        let price = |h: &History, state| h.price(ask, 2424, state).unwrap();
        assert_eq!(price(&h, PathState::Idle), (5408, 5408));
        h.observe(qp::Kind::Change, ask, 2424, 112, None);
        assert_eq!(price(&h, PathState::Constrained), (5180, 5180));
        assert_eq!(price(&h, PathState::Idle), (4663, 4663));
        assert_eq!(price(&h, PathState::Tracking), (5180, 5180));
        h.observe(qp::Kind::Change, ask, 2424, 1, Some(Area::FULL));
        assert_eq!(price(&h, PathState::Idle), (5783, 5783));
    }

    #[test]
    fn fresh_receipts_let_the_last_regular_refine_price_the_next_adjacent_step() {
        let mut h = History::default();
        let mut prev = step(22, 2054, 28927);
        prev.step.as_mut().unwrap().top = 24;
        let ask = step(21, 26928, 28927);
        h.observe(qp::Kind::Refine, prev, 2564, 7989, None);
        let price = |h: &History, state| h.price(ask, 3605, state).unwrap();
        assert_eq!(price(&h, PathState::Constrained), (26928, 26928));
        assert_eq!(price(&h, PathState::Tracking), (17458, 17458));
        h.observe(qp::Kind::Change, prev, 2564, 1, None);
        assert_eq!(price(&h, PathState::Tracking), (26928, 26928));
    }

    #[test]
    fn a_live_regular_step_supersedes_old_risk_only_with_matching_evidence() {
        let mut h = History::default();
        let ask = step(26, 2243, 18860);
        h.observe(qp::Kind::Refine, step(32, 6000, 21817), 3000, 26105, None);
        h.observe(qp::Kind::Refine, step(27, 2032, 18860), 2060, 1124, None);
        let price = |h: &History, state| h.price(ask, 1991, state).unwrap();
        assert_eq!(price(&h, PathState::Tracking), (1683, 1683));
        assert_eq!(price(&h, PathState::Constrained), (2243, 26105));
        h.observe(qp::Kind::Refine, step(28, 2032, 18860), 2060, 1124, None);
        assert_eq!(price(&h, PathState::Tracking), (2243, 26105));
    }

    #[test]
    fn actual_size_caps_the_discount_and_a_missed_limit_expires_the_sample() {
        let ask = step(24, 600, 1200);
        for (actual, expected) in [(999, (799, 999)), (1000, (800, 1000)), (1001, (600, 600))] {
            let mut h = History::default();
            h.observe(qp::Kind::Refine, step(25, 500, 1000), 500, actual, None);
            assert_eq!(h.price(ask, 400, PathState::Tracking), Some(expected));
            assert_eq!(h.price(ask, 400, PathState::Idle), Some((600, 600)));
            assert_eq!(h.price(ask, 600, PathState::Tracking), Some((600, 600)));
        }
    }

    #[test]
    fn edited_step_requires_an_unbroken_window_and_keeps_the_overshoot_reserve() {
        let mut h = History::default();
        let ask = step(20, 800, 900);
        let price = |h: &History| h.price(ask, 100, PathState::Idle).unwrap();
        h.observe(qp::Kind::Refine, step(26, 600, 900), 100, 1200, None);
        for (qp, cost) in [(23, 301), (22, 401), (21, 501)] {
            h.observe(qp::Kind::Refine, step(qp, 600, 900), 100, cost, None);
        }
        h.observe(qp::Kind::Change, ask, 100, 1, None);
        assert_eq!(price(&h), (401, 1200));
        h.observe(qp::Kind::Refine, step(21, 600, 900), 100, 350, None);
        h.observe(qp::Kind::Change, ask, 100, 1, None);
        assert_eq!(price(&h), (575, 1200));
        h.observe(qp::Kind::Key, ask, 100, 150, None);
        assert_eq!(price(&h), (800, 800));
    }

    #[test]
    fn an_idle_sample_cannot_replace_a_cheaper_or_overlapping_current_prediction() {
        let mut h = History::default();
        for (qp, cost) in [(30, 2355), (29, 2569), (28, 2731)] {
            h.observe(qp::Kind::Refine, step(qp, 1100, 3672), 367, cost, None);
        }
        h.observe(qp::Kind::Change, step(28, 1329, 3672), 957, 13, None);
        for (raw, center) in [(1468, 2018), (2730, 2649), (2731, 2650), (2732, 2552)] {
            assert_eq!(
                h.price(step(27, raw, 3672), 948, PathState::Idle),
                Some((center, center))
            );
        }
    }

    #[cfg(feature = "soft")]
    #[test]
    fn fresh_low_queue_and_drained_stale_quotes_use_different_evidence() {
        use crate::tests::{busy_service, sampled_service};
        let mut encoder = H264Encoder::new(30);
        let ask = step(21, 3000, 4000);
        let clear = sampled_service(1701);
        let full = sampled_service(70_000);
        let mut next = |service, stale| {
            encoder.service = Some(service);
            encoder.rate_stale = stale;
            encoder
                .refine_cost
                .observe(qp::Kind::Refine, step(22, 900, 4000), 1000, 1500, None);
            encoder.refine_estimate(ask, 1200).unwrap().center
        };
        assert_eq!(next(clear, false), 2250);
        assert_eq!(next(clear, true), 3000);
        assert_eq!(next(full, false), 3000);
        assert_eq!(next(busy_service(), false), 3000);
        assert_eq!(next(busy_service(), true), 3000);

        for (qp, cost) in [(24, 1000), (23, 1100), (22, 1200)] {
            encoder
                .refine_cost
                .observe(qp::Kind::Refine, step(qp, 1500, 4000), 1000, cost, None);
        }
        encoder
            .refine_cost
            .observe(qp::Kind::Change, ask, 1000, 10, None);
        encoder.service = Some(clear);
        assert_eq!(encoder.refine_estimate(ask, 1200).unwrap().center, 1100);
        encoder.rate_stale = false;
        assert_eq!(encoder.refine_estimate(ask, 1200).unwrap().center, 2050);
    }

    #[test]
    fn quoted_refine_uses_completed_steps_only_and_forgets_old_references() {
        let mut history = History::default();
        let ask = step(26, 1653, 3212);
        let quote = |h: &History| h.predict(ask, 214).unwrap();
        assert_eq!(quote(&history), (1653, 1653));
        history.observe(qp::Kind::Refine, step(32, 800, 5137), 214, 8828, None);
        assert_eq!(quote(&history), (1653, 8828));
        history.observe(qp::Kind::Change, ask, 214, 400, None);
        history.observe(qp::Kind::Refine, step(27, 1498, 3212), 214, 1187, None);
        assert_eq!(quote(&history), (1420, 8828));
        assert_eq!(history.predict(ask, 1653), Some((1653, 1653)));
        assert_eq!(quote(&history), (1420, 8828));
        history.observe(qp::Kind::Change, ask, 214, 9999, None);
        assert_eq!(quote(&history), (1653, 8828));
        history.observe(qp::Kind::Key, ask, 214, 9000, None);
        assert_eq!(quote(&history), (1653, 1653));
    }

    #[test]
    fn crossing_an_edit_uses_the_middle_of_three_adjacent_actual_steps_only_once() {
        for (sizes, middle) in [
            ([4566, 4462, 6277], 4566),
            ([6277, 4566, 4462], 4566),
            ([4462, 6277, 4566], 4566),
            ([4462, 4462, 6277], 4462),
        ] {
            let mut h = History::default();
            for (qp, n) in [23, 22, 21].into_iter().zip(sizes) {
                h.observe(qp::Kind::Refine, step(qp, 6000, 7275), 1894, n, None);
            }
            let ask = step(20, 7060, 7275);
            let edit = Some(Area {
                by_points: 0,
                by_detail: 0,
            });
            let quote = |h: &History| h.predict(ask, 1894).unwrap().0;
            assert_eq!(quote(&h), (7060 + sizes[2]) / 2);
            h.observe(qp::Kind::Change, ask, 1894, 13, edit);
            assert_eq!(quote(&h), (7060 + middle) / 2);
            h.observe(qp::Kind::Change, ask, 1894, 13, edit);
            assert_eq!(quote(&h), (7060 + middle) / 2);
            h.observe(qp::Kind::Refine, ask, 1894, 3906, None);
            h.observe(qp::Kind::Change, ask, 1894, 13, edit);
            assert_eq!(h.predict(step(19, 7000, 7275), 1894).unwrap().0, 5453);
        }
    }

    #[test]
    fn intervening_changes_use_up_one_completed_steps_calibration() {
        let mut history = History::default();
        let ask = step(22, 24_392, 24_947);
        let previous = step(23, 22_094, 24_947);
        let quote = |h: &History| h.predict(ask, 6426).unwrap();
        history.observe(qp::Kind::Refine, previous, 4739, 13_243, None);
        history.observe(qp::Kind::Change, previous, 6426, 3822, None);
        history.observe(qp::Kind::Change, ask, 6426, 4719, None);
        assert_eq!(quote(&history), (18_817, 18_817));
        history.observe(qp::Kind::Change, ask, 6426, 4701, None);
        assert_eq!(quote(&history), (18_817, 18_817));
        history.observe(qp::Kind::Change, ask, 6426, 1, None);
        assert_eq!(quote(&history), (24_392, 24_392));
        history.observe(qp::Kind::Refine, previous, 4739, 13_243, None);
        history.observe(qp::Kind::Change, ask, 6426, u64::MAX, None);
        assert_eq!(quote(&history), (24_392, 24_392));
    }

    #[test]
    fn a_small_edit_does_not_replace_the_whole_reference_even_when_it_costs_more() {
        let mut h = History::default();
        let before = step(24, 19_975, 20_102);
        let ask = step(23, 22_053, 22_183);
        let quote = |h: &History| h.predict(ask, 5747).unwrap().0;
        h.observe(qp::Kind::Refine, before, 2010, 9228, None);
        let mut edit = |points, detail, bytes, expected| {
            let area = Area {
                by_points: points,
                by_detail: detail,
            };
            h.observe(qp::Kind::Change, ask, 5747, bytes, Some(area));
            assert_eq!(quote(&h), expected);
        };
        edit(100, 202, 10_679, 15_640);
        edit(797, 20, 10, 15_640);
        edit(1, 1, 1, 22_053);
    }

    #[test]
    fn a_full_replacement_invalidates_the_sample_even_if_compressed_to_one_byte() {
        let mut h = History::default();
        let ask = step(23, 22_053, 22_183);
        h.observe(qp::Kind::Refine, step(24, 19_975, 20_102), 2010, 9228, None);
        h.observe(qp::Kind::Change, ask, 5747, 1, Some(Area::FULL));
        assert_eq!(h.predict(ask, 5747), Some((22_053, 22_053)));
    }

    #[test]
    fn an_incomplete_or_replaced_choice_expires_the_previous_refine_sample() {
        let ask = step(26, 2400, 3000);
        let regular = step(27, 900, 3000);
        let mut replaced = regular;
        replaced.qp = 28;
        let mut uncapped = regular;
        uncapped.step.as_mut().unwrap().limit = None;
        let mut unpriced = regular;
        unpriced.step.as_mut().unwrap().accepted_bytes = None;
        for choice in [replaced, uncapped, unpriced] {
            let mut h = History::default();
            let price = |h: &History| h.price(ask, 1000, PathState::Tracking);
            h.observe(qp::Kind::Refine, regular, 1000, 1200, None);
            assert_eq!(price(&h), Some((1800, 1800)));
            h.observe(qp::Kind::Refine, choice, 1000, 800, None);
            assert_eq!(price(&h), Some((2400, 2400)));
        }
    }

    #[test]
    fn a_normal_step_replaces_old_risk_and_never_learns_from_a_different_qp() {
        let mut h = History::default();
        let ask = step(26, 10, 30);
        for n in [31, 30, 29] {
            h.observe(qp::Kind::Refine, step(32, 10, 30), 9, n, None);
            // 估值本身有下界，单看报价无法区分已结清和仍残留少量超支。
            assert_eq!(h.over[32], if n > 30 { n } else { 0 });
            assert_eq!(h.predict(ask, 9), Some((10, if n > 30 { n } else { 10 })));
        }
        h.observe(qp::Kind::Refine, step(28, 10, 30), 9, 40, None);
        assert_eq!(h.predict(ask, 9), Some((10, 10)));
        assert_eq!(h.predict(step(50, 10, 30), 9), Some((10, 10)));
        let mut changed = ask;
        changed.qp = 25;
        assert_eq!(h.predict(changed, 9), None);
        changed.step = None;
        assert_eq!(h.predict(changed, 9), None);
    }
}
