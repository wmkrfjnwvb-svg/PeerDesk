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

/// 同一条参考链内，记录前一个合格单步和各 QP 最近一次单步超支的大小。
/// 0 表示没有超支。观察的是最终码流，跳过、重试和未提交的尝试不产生样本。
pub(super) struct History {
    last: Option<Calibration>,
    over: [u64; qp::MAX_QP as usize + 1],
}

impl Default for History {
    fn default() -> Self {
        Self {
            last: None,
            over: [0; qp::MAX_QP as usize + 1],
        }
    }
}

impl History {
    /// 只校准靠单步特例放行的帧。相邻一步平滑中心值。
    /// H.264 量化步长每 6 级加倍，较粗一级倍程曾经超支时，单独记录保守预留。
    pub(super) fn predict(&self, choice: qp::Choice, target: u64) -> Option<(u64, u64)> {
        let step = choice.step?;
        step.limit?;
        let raw = step.accepted_bytes?;
        if choice.qp != step.floor {
            return None;
        }
        if raw <= target {
            return Some((raw, raw));
        }
        let center = match &self.last {
            Some(last) if last.qp == step.top => raw.midpoint(last.typical()),
            _ => raw,
        };
        let risk = self
            .over
            .get(usize::from(choice.qp) + 6)
            .copied()
            .unwrap_or_default();
        Some((center, center.max(risk)))
    }

    pub(super) fn observe(
        &mut self,
        kind: qp::Kind,
        choice: qp::Choice,
        target: u64,
        bytes: u64,
        area: Option<Area>,
    ) {
        if kind == qp::Kind::Change {
            if let Some(last) = &mut self.last {
                last.consume(area, bytes);
                if last.remaining == 0 {
                    self.last = None;
                }
            }
            return;
        }
        let previous = self.last.take();
        if kind == qp::Kind::Key {
            self.over.fill(0);
            return;
        }
        let Some(step) = choice.step else { return };
        let Some(limit) = step.limit else { return };
        if step.floor == choice.qp && step.accepted_bytes.is_some_and(|raw| raw > target) {
            self.last = Some(Calibration::completed(choice.qp, bytes, previous));
            if let Some(slot) = self.over.get_mut(usize::from(choice.qp)) {
                *slot = if bytes > limit { bytes } else { 0 };
            }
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
        let (center, reserve) = self.refine_cost.predict(choice, target)?;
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
    fn a_normal_step_replaces_old_risk_and_never_learns_from_a_different_qp() {
        let mut h = History::default();
        let ask = step(26, 10, 30);
        for n in [31, 30, 29] {
            h.observe(qp::Kind::Refine, step(32, 10, 30), 9, n, None);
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
