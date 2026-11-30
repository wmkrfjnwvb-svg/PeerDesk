//! 重传用的发包记录（WebRTC `RtpPacketHistory`）：对方要补哪些包、补不补。空实现。

/// 空实现：要什么补什么。
#[derive(Debug, Default)]
pub struct PacketHistory;

impl PacketHistory {
    /// 对方要补的序号 → 这次真补的序号。
    #[must_use]
    pub fn resend(&self, nacked: &[u64]) -> Vec<u64> {
        nacked.to_vec()
    }
}
