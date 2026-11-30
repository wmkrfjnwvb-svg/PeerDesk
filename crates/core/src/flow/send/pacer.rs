//! 节奏器（WebRTC `PacingController`、`PrioritizedPacketQueue`）：包按什么速率、什么顺序上线。
//!
//! 以后按种类排优先级（输入 > 音频 > 重传 > 视频 > 纠错 > 探测 > 大块数据）、按节奏速率发。空实现：先进先出，不控速。

use std::collections::VecDeque;

use crate::flow::types::SentPacket;
use crate::time::Time;

/// 空实现：先进先出。
#[derive(Debug, Default)]
pub struct Pacer {
    queue: VecDeque<SentPacket>,
}

impl Pacer {
    /// 排进一个包。
    pub fn enqueue(&mut self, packet: SentPacket) {
        self.queue.push_back(packet);
    }

    /// 现在该发的下一个包。
    pub fn next(&mut self, _now: Time) -> Option<SentPacket> {
        self.queue.pop_front()
    }
}
