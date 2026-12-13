//! 探测组：一小串填充包，由节奏器按指定速率发出，接收端只记到达时间、丢弃内容；
//! 发送端按到达报告算出链路能不能撑住这个速率（起步探测、静止探测，见 [`crate::media::MediaSender`]；
//! 测量见 [`crate::framecc`]）。

pub(crate) const RUN_PROBE_ID_BASE: u32 = 0x2000_0000;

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
