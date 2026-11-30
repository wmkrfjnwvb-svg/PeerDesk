//! 各模块之间传的数据。单位用新类型，免得比特每秒和字节每秒混用。

use crate::time::Time;

/// 比特每秒。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Bps(pub u64);

/// 字节数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Bytes(pub u64);

/// 包的种类（节奏器按它排优先级）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    /// 键盘鼠标输入。
    Input,
    /// 音频。
    Audio,
    /// 重传。
    Retransmit,
    /// 视频。
    Video,
    /// 前向纠错。
    Fec,
    /// 探测填充。
    Probe,
    /// 文件、剪贴板等大块数据。
    Bulk,
}

/// 发出的一个包（WebRTC `SentPacket`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentPacket {
    /// 传输层序号（WebRTC transport-wide sequence number）。
    pub seq: u64,
    /// 发出时刻。
    pub at: Time,
    /// 大小。
    pub size: Bytes,
    /// 种类。
    pub kind: PacketKind,
    /// 发的那一刻发送端是不是没东西可发（节奏器空、没有帧在等）。发包时定下，跟着样本走。
    pub app_limited: bool,
}

/// 接收端报回来的一项（WebRTC transport-wide feedback 里的一个包）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedbackItem {
    /// 传输层序号。
    pub seq: u64,
    /// 到达时刻（接收端时钟）；`None` 是没收到。
    pub arrived: Option<Time>,
}

/// 发送端把反馈和发包记录对上以后的一项（WebRTC `PacketResult`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketResult {
    /// 发出时的记录。
    pub sent: SentPacket,
    /// 到达时刻；`None` 是丢了。
    pub arrived: Option<Time>,
}

/// 一组探测（WebRTC `ProbeClusterConfig`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeCluster {
    /// 组号：结果按组号认领。
    pub id: u32,
    /// 按多快发。
    pub bps: Bps,
    /// 发几个包。
    pub packets: u32,
}
