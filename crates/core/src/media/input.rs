//! 同源修复后的第一次输入。只决定是否允许提前开编，不确认参考帧。
use super::{
    budget,
    flight::Flight,
    overlap,
    repair::{Coverage, Retries},
    Admission, Codec, Demand, Fec, Feedback, FrameJob, Hint, Kept, Refresh, Time,
};
use std::collections::VecDeque;

/// 只对最后一次发布的同源恢复帧开放一次。通知来自采集端，不能用新的补清晰任务替代。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FollowingCapture {
    WaitForAck,
    AwaitingReceipt(u32),
    IdleRepair,
    NewInput,
    Borrowed,
}

impl FollowingCapture {
    pub(super) fn published(
        codec: Codec,
        previous: u32,
        last_key: u32,
        job: &FrameJob,
        key: bool,
        hint: Option<Hint>,
    ) -> Self {
        // 只有紧邻的同源前序被单独判丢，才能等它的迟到回执。
        if key
            && codec == Codec::H264
            && job.lost.as_slice() == [previous]
            && hint.is_some_and(Hint::same_as_previous)
        {
            return Self::AwaitingReceipt(previous);
        }
        // 开编时已借用额度。编码期间旧参考的确认不能结清新帧。
        if !key && job.burst_limit.is_some() && previous == last_key {
            return Self::Borrowed;
        }
        Self::WaitForAck
    }

    pub(super) fn on_feedback(&mut self, feedback: &Feedback) {
        if let Self::AwaitingReceipt(id) = *self {
            if feedback.confirms(id) {
                *self = Self::IdleRepair;
            }
        }
    }

    pub(super) fn on_change(&mut self) {
        *self = match *self {
            Self::IdleRepair => Self::NewInput,
            Self::AwaitingReceipt(_) => Self::WaitForAck,
            other @ (Self::WaitForAck | Self::NewInput | Self::Borrowed) => other,
        };
    }
}

impl Kept {
    fn first_departure(&self) -> Option<Time> {
        self.sent.iter().flatten().copied().min()
    }
}

/// 同一套证据供准入和预算使用。只读发送历史，不持有编码器或网络控制器。
pub(super) struct Window<'a> {
    pub(super) recent: &'a VecDeque<Kept>,
    pub(super) flight: &'a Flight,
    pub(super) last_key: u32,
    pub(super) input_pending: bool,
    pub(super) fps: u32,
    pub(super) resend_us: u64,
    pub(super) inter_cost: &'a overlap::InterCost,
    pub(super) fec: Fec,
    pub(super) resent: &'a Retries,
}

impl Window<'_> {
    pub(super) fn apply_admission(&self, now: Time, state: &mut Admission) {
        state.follow_repair = state.key_pending && self.can_follow_repair(now);
        state.input_slot_busy = self.input_slot_busy(now);
        state.awaiting_input_receipt = self.awaiting_input_receipt(now);
    }

    pub(super) fn apply_budget(
        &self,
        now: Time,
        plan: &mut budget::FrameBudget,
        demand: impl FnOnce() -> Demand,
    ) {
        // 上一独立帧尚未确认。提前编第一次输入只取一帧的份额，
        // 继续按实际开编间隔统计，不能再次使用等待期间累积的预算。
        if self.flight.contains(self.last_key) && self.can_follow_repair(now) {
            plan.borrow_one_frame();
        } else if let Some(input) = self.borrowed_input() {
            match self.refinement_window(now, input, demand()) {
                Some(window) => plan.refine_within(window),
                None => plan.borrow_one_frame(),
            }
        }
    }

    // 提前输入借的是一帧的交网机会。编码耗时不算网络已经服务，
    // 首片真正交网一拍后归还；提前收到这帧的回执则立即归还。
    fn input_slot_busy(&self, now: Time) -> bool {
        self.recent.back().is_some_and(|k| {
            k.following == FollowingCapture::Borrowed
                && self.flight.contains(k.frame)
                && k.first_departure().is_none_or(|first| {
                    self.input_pending && now.since(first) < 1_000_000 / u64::from(self.fps.max(1))
                })
        })
    }

    // 提前输入若经过一轮反馈仍未结算，而紧随的增量帧已经交网，
    // 最多等到后者自己的回执机会。只合并后续采集，不迟滞静止细化或独立帧修复。
    fn awaiting_input_receipt(&self, now: Time) -> bool {
        if !self.input_pending {
            return false;
        }
        let mut pending = self.recent.iter().rev();
        let (Some(latest), Some(early)) = (pending.next(), pending.next()) else {
            return false;
        };
        if early.following != FollowingCapture::Borrowed
            || early.frame <= self.last_key
            || early.frame.checked_add(1) != Some(latest.frame)
            || !self.flight.contains(early.frame)
            || !self.flight.contains(latest.frame)
        {
            return false;
        }
        let wait = self.resend_us;
        early
            .first_departure()
            .is_some_and(|t| now.since(t) >= wait)
            && latest
                .first_departure()
                .is_some_and(|t| now.since(t) < wait)
    }

    // 只缩短排在同源修复之后的第一次输入等待。仍受原在途字节、节奏器和帧率限制，
    // 不改变 key_pending、参考帧、重传与过期判定。新帧一发布就关闭这个机会。
    fn can_follow_repair(&self, now: Time) -> bool {
        self.recent.back().is_some_and(|k| {
            k.frame == self.last_key
                && k.following == FollowingCapture::NewInput
                && k.sent.iter().all(Option::is_some)
                && self.inter_cost.repair_ready(
                    now,
                    self.resend_us,
                    Coverage::new(
                        self.fec,
                        k.sent.len(),
                        self.flight
                            .frames()
                            .find(|f| f.id == k.frame)
                            .and_then(|f| f.progress.map(|(_, count)| count)),
                    ),
                    self.resent
                        .range((k.frame, 0)..=(k.frame, u16::MAX))
                        .map(|(_, attempt)| attempt.sent),
                )
        })
    }

    // 恢复帧的确认只结清恢复本身。第一次提前输入尚未结算时，
    // 后续输入仍允许正常开编，但不能恢复跨帧借用。
    pub(super) fn borrowed_input(&self) -> Option<&Kept> {
        self.recent.iter().find(|kept| {
            kept.following == FollowingCapture::Borrowed
                && kept.frame > self.last_key
                && self.flight.contains(kept.frame)
        })
    }

    // 首片真正交网才开始计时。只用当前发送历史和本地需求，不预知下一次输入。
    fn refinement_window(
        &self,
        now: Time,
        input: &Kept,
        demand: Demand,
    ) -> Option<budget::RefinementWindow> {
        if !demand.encoder
            || demand.changed
            || demand.loss_notice
            || demand.refresh != Refresh::default()
            || self.flight.contains(self.last_key)
            || self.recent.back()?.sent.iter().any(Option::is_none)
        {
            return None;
        }
        let first = input.first_departure()?;
        let payload_bytes = self
            .recent
            .iter()
            .rev()
            .take_while(|k| k.frame >= input.frame)
            .fold(0u64, |total, k| total.saturating_add(k.bytes));
        Some(budget::RefinementWindow {
            first_frame: input.frame,
            elapsed_us: now.since(first),
            payload_bytes,
        })
    }
}
