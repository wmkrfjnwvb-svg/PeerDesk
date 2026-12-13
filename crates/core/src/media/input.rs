//! 同源修复后的第一次输入。只决定是否允许提前开编，不确认参考帧。
use super::{Codec, Feedback, FrameJob, Hint};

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
