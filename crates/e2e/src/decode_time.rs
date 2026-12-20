//! 接收端 CPU 服务压力模型，不代表经过设备校准的耗时分布。
//! 普通模式按 max(floor, wall) 计费，虚拟时钟只计输入指定的服务时间。
use peerdesk_core::Time;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecodeTime {
    #[default]
    Zero,
    /// 旧基准保留无限等待队列。
    Fixed { floor_us: std::num::NonZeroU64 },
    /// 与产品相同的等待容量。容量写入世界标识，避免复用旧基准结果。
    Bounded { floor_us: std::num::NonZeroU64 },
}
impl DecodeTime {
    pub fn fixed(floor_us: u64) -> Option<Self> {
        std::num::NonZeroU64::new(floor_us).map(|floor_us| Self::Fixed { floor_us })
    }
    pub fn name(self) -> String {
        match self {
            Self::Zero => "zero".to_owned(),
            Self::Fixed { floor_us } => format!("fixed/{floor_us}"),
            Self::Bounded { floor_us } => format!(
                "bounded{}/{floor_us}",
                peerdesk_core::media::DECODE_QUEUE_CAPACITY
            ),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        if text == "zero" {
            Some(Self::Zero)
        } else {
            let (kind, floor) = text.split_once('/')?;
            let floor_us = floor.parse().ok()?;
            if kind == "fixed" {
                Some(Self::Fixed { floor_us })
            } else if kind == format!("bounded{}", peerdesk_core::media::DECODE_QUEUE_CAPACITY) {
                Some(Self::Bounded { floor_us })
            } else {
                None
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeRecord {
    pub frame_id: u32,
    pub enqueued: Time,
    pub started: Time,
    pub ready: Time,
    pub wall_us: u64,
    pub charged_us: u64,
    pub completed: bool,
    pub shown: bool,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecodeSummary {
    pub records: Vec<DecodeRecord>,
    /// 到达终态时包括正在处理和排队等待的任务；不静默地将任务标记为已完成。
    pub unfinished: Vec<u32>,
    /// 队列已满而拒绝至少一张画面的组帧批次数。拒绝的帧计入接收端 skipped。
    pub overflow_batches: u64,
    /// 满队列当场拒绝，未签收，和已经入队后被替代的帧分开。
    pub rejected: Vec<u32>,
    /// 满队列后重新入队的关键帧替代了这些已签收但尚未开始解码的帧。
    pub superseded: Vec<u32>,
}
