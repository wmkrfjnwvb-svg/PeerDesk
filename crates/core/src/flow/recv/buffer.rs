//! 组帧（WebRTC `PacketBuffer`、`RtpFrameReferenceFinder`）：一帧的包到齐没有。空实现。

/// 空实现：一帧的最后一个包到了就算齐。
#[derive(Debug, Default)]
pub struct PacketBuffer;

impl PacketBuffer {
    /// 放进一个包；这一帧齐了返回帧号。
    pub fn insert(&mut self, frame: u64, last: bool) -> Option<u64> {
        last.then_some(frame)
    }
}
