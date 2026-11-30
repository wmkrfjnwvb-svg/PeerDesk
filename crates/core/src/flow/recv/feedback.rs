//! 报回到达时间（WebRTC `RemoteEstimatorProxy`，transport-wide feedback）。

use crate::flow::types::FeedbackItem;
use crate::time::Time;

/// 攒着到达记录，按反馈间隔取走。
#[derive(Debug, Default)]
pub struct RemoteEstimatorProxy {
    pending: Vec<FeedbackItem>,
}

impl RemoteEstimatorProxy {
    /// 收到一个包。
    pub fn on_packet(&mut self, seq: u64, at: Time) {
        self.pending.push(FeedbackItem {
            seq,
            arrived: Some(at),
        });
    }

    /// 取走攒下的反馈。
    pub fn take(&mut self) -> Vec<FeedbackItem> {
        std::mem::take(&mut self.pending)
    }
}
