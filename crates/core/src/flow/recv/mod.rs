//! 接收端（WebRTC `RtpVideoStreamReceiver2`、`VideoReceiveStream2`、`RemoteEstimatorProxy`）。
//!
//! | 子模块 | WebRTC | 现在 |
//! |---|---|---|
//! | [`feedback`] | `RemoteEstimatorProxy` | 每个包的到达时间原样报回 |
//! | [`buffer`] | `PacketBuffer`、`RtpFrameReferenceFinder` | 一帧最后一个包到了就算齐 |
//! | [`nack`] | `NackRequester` | 不要补包 |
//! | [`frames`] | `FrameBuffer`、`VCMTiming`、`JitterEstimator` | 不缓冲，到齐就显示 |
//! | [`keyframe`] | 关键帧请求 | 解码失败就请求 |
//! | 量尺 | `ReceiveStatisticsProxy` | 见 [`crate::flow::measure`] |

pub mod buffer;
pub mod feedback;
pub mod frames;
pub mod keyframe;
pub mod nack;

use crate::time::Time;

/// 接收端：包 → 报回到达 → 组帧 → 补包 → 显示时机。
#[derive(Debug, Default)]
pub struct ReceiveSide {
    /// 报回到达时间。
    pub feedback: feedback::RemoteEstimatorProxy,
    buffer: buffer::PacketBuffer,
    /// 补包请求。
    pub nack: nack::NackRequester,
    frames: frames::FrameBuffer,
    /// 关键帧请求。
    pub keyframe: keyframe::KeyframeRequester,
}

impl ReceiveSide {
    /// 收到一个包：传输层序号、属于哪一帧、是不是这一帧的最后一个。一帧齐了返回（帧号、显示时刻）。
    pub fn on_packet(
        &mut self,
        now: Time,
        seq: u64,
        frame: u64,
        last: bool,
    ) -> Option<(u64, Time)> {
        self.feedback.on_packet(seq, now);
        self.nack.on_packet(seq);
        let done = self.buffer.insert(frame, last)?;
        Some((done, self.frames.render_at(now)))
    }
}
