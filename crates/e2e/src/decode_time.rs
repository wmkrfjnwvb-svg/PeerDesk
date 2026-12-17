//! 接收端 CPU 服务压力模型，不代表经过设备校准的耗时分布。
//! L1 RGB 解码任务按 max(floor, wall) 计费一次。
use peerdesk_core::Time;
use std::io::{self, Write};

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
    /// 反向控制流为阶段报告多用的协议字节，合包时扣除原有反馈。
    pub stage_added_wire_bytes: u64,
    /// 已核验身份的记录。晚于下一帧的回报不能代替下一帧的解码完成事件。
    pub receipts: Vec<DecodeReceipt>,
    /// 到达终态时包括正在处理和排队等待的任务；不静默地将任务标记为已完成。
    pub unfinished: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeReceipt {
    pub frame: u32,
    pub seq: u32,
    pub sent: Time,
    pub received: Time,
    pub latest: bool,
}

impl DecodeSummary {
    /// 启动服务的任务，包括终点尚未完成的工作。未开工的任务另记在 unfinished。
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(
            out,
            "frame_id,enqueued_us,started_us,ready_us,wall_us,charged_us,completed,shown"
        )?;
        for r in &self.records {
            writeln!(
                out,
                "{},{},{},{},{},{},{},{}",
                r.frame_id,
                r.enqueued.micros(),
                r.started.micros(),
                r.ready.micros(),
                r.wall_us,
                r.charged_us,
                r.completed,
                r.shown
            )?;
        }
        out.flush()
    }

    /// 从主机收到回报的视角对齐发送序号，接收端完成时刻只能用于离线核对。
    pub fn write_receipts(&self, mut out: impl Write) -> io::Result<()> {
        writeln!(out, "frame_id,seq,sent_us,received_us,latest")?;
        for r in &self.receipts {
            writeln!(
                out,
                "{},{},{},{},{}",
                r.frame,
                r.seq,
                r.sent.micros(),
                r.received.micros(),
                r.latest
            )?;
        }
        out.flush()
    }
}
