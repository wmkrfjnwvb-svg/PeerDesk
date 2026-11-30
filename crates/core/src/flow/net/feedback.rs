//! 反馈对上发包记录（WebRTC `TransportFeedbackAdapter`）。

use std::collections::HashMap;

use crate::flow::types::{FeedbackItem, PacketResult, SentPacket};

/// 记下发出的包，反馈来了按序号对上。
#[derive(Debug, Default)]
pub struct TransportFeedbackAdapter {
    sent: HashMap<u64, SentPacket>,
}

impl TransportFeedbackAdapter {
    /// 发出一个包。
    pub fn on_sent(&mut self, packet: &SentPacket) {
        self.sent.insert(packet.seq, *packet);
    }

    /// 一份反馈对上发包记录；没记过的序号丢掉。
    pub fn on_feedback(&mut self, feedback: &[FeedbackItem]) -> Vec<PacketResult> {
        feedback
            .iter()
            .filter_map(|f| {
                self.sent.remove(&f.seq).map(|sent| PacketResult {
                    sent,
                    arrived: f.arrived,
                })
            })
            .collect()
    }
}
