//! 接收端 CPU 服务压力模型，不代表经过设备校准的耗时分布。
//! L1 RGB 解码任务按 max(floor, wall) 计费一次。
use peerdesk_core::Time;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecodeTime {
    #[default]
    Zero,
    Fixed {
        floor_us: std::num::NonZeroU64,
    },
}
impl DecodeTime {
    pub fn fixed(floor_us: u64) -> Option<Self> {
        std::num::NonZeroU64::new(floor_us).map(|floor_us| Self::Fixed { floor_us })
    }
    pub fn name(self) -> String {
        match self {
            Self::Zero => "zero".to_owned(),
            Self::Fixed { floor_us } => format!("fixed/{floor_us}"),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        if text == "zero" {
            Some(Self::Zero)
        } else {
            Self::fixed(text.strip_prefix("fixed/")?.parse().ok()?)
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
}
