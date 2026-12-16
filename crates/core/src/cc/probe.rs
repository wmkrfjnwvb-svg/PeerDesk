//! 探测组：一小串填充包，由节奏器按指定速率发出，接收端只记到达时间、丢弃内容；
//! 发送端按到达报告算出链路能不能撑住这个速率（起步探测、静止探测，见 [`crate::media::MediaSender`]；
//! 测量见 [`crate::framecc`]）。

/// 探测包的大小（字节）。
pub const PROBE_PACKET_BYTES: u32 = 1200;

/// 一组探测：按 `target_bps` 发 `packets` 个包。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeCluster {
    /// 组号。
    pub id: u32,
    /// 目标速率。
    pub target_bps: u64,
    /// 包数。
    pub packets: u32,
}

impl ProbeCluster {
    /// 与节奏器的整数时钟一致。目标速率只决定本组派发间隔，不更新交付估计。
    pub(crate) fn gap_us(self) -> u64 {
        (u64::from(PROBE_PACKET_BYTES) * 8_000_000 / self.target_bps.max(1)).max(1)
    }
}
