//! 接收端 CPU 服务压力模型，不代表经过设备校准的耗时分布。
//! 固定下界取 max(floor, wall)。回放为每个任务读取一次历史计时，实际耗时另记。
use peerdesk_core::Time;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::num::NonZeroU64;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DecodeTime {
    #[default]
    Zero,
    Fixed {
        floor_us: NonZeroU64,
    },
    Trace(ServiceTrace),
}

/// 序号从 1 开始，按解码线程取件顺序编号，不依赖会话帧号。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceTrace {
    default_us: NonZeroU64,
    charges: BTreeMap<NonZeroU64, NonZeroU64>,
}

impl ServiceTrace {
    fn parse(text: &str) -> Option<Self> {
        let (base, entries) = text.split_once('/')?;
        let default_us = base.parse().ok()?;
        let mut charges = BTreeMap::new();
        for entry in entries.split(',') {
            let (index, duration) = entry.split_once(':')?;
            if charges
                .insert(index.parse().ok()?, duration.parse().ok()?)
                .is_some()
            {
                return None;
            }
        }
        Some(Self {
            default_us,
            charges,
        })
    }
    fn name(&self) -> String {
        let items = self
            .charges
            .iter()
            .map(|(n, us)| format!("{n}:{us}"))
            .collect::<Vec<_>>();
        format!("trace/{}/{}", self.default_us, items.join(","))
    }
}

impl DecodeTime {
    pub fn fixed(floor_us: u64) -> Option<Self> {
        NonZeroU64::new(floor_us).map(|floor_us| Self::Fixed { floor_us })
    }
    pub fn name(&self) -> String {
        match self {
            Self::Zero => "zero".to_owned(),
            Self::Fixed { floor_us } => format!("fixed/{floor_us}"),
            Self::Trace(profile) => profile.name(),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        if text == "zero" {
            Some(Self::Zero)
        } else if let Some(profile) = text.strip_prefix("trace/") {
            ServiceTrace::parse(profile).map(Self::Trace)
        } else {
            Self::fixed(text.strip_prefix("fixed/")?.parse().ok()?)
        }
    }

    pub(crate) fn clock(&self) -> Option<Clock> {
        match self {
            Self::Zero => None,
            Self::Fixed { floor_us } => Some(Clock::Measured(*floor_us)),
            Self::Trace(profile) => Some(Clock::Replay {
                profile: profile.clone(),
                started: 0,
            }),
        }
    }
}

pub(crate) enum Clock {
    Measured(NonZeroU64),
    Replay { profile: ServiceTrace, started: u64 },
}

impl Clock {
    pub(crate) fn charge(&mut self, wall_us: u64) -> u64 {
        match self {
            Self::Measured(lower) => wall_us.max(lower.get()),
            Self::Replay { profile, started } => {
                *started = started.saturating_add(1);
                NonZeroU64::new(*started)
                    .and_then(|n| profile.charges.get(&n))
                    .unwrap_or(&profile.default_us)
                    .get()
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
    /// 单个工作线程，下一项只能在这一项完成后开工。不能靠回扫同号帧补记完成。
    pub(crate) fn complete(&mut self, frame: u32, shown: bool) -> Result<(), peerdesk_core::Error> {
        let last = self
            .records
            .last_mut()
            .filter(|r| !r.completed && r.frame_id == frame)
            .ok_or(peerdesk_core::Error::Inconsistent("解码结果与当前任务不符"))?;
        last.completed = true;
        last.shown = shown;
        Ok(())
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_service_trace_uses_ordered_overrides_without_charging_wall_twice() {
        let trace = DecodeTime::parse("trace/50013/3:150703,1:800").unwrap();
        assert_eq!(trace.name(), "trace/50013/1:800,3:150703");
        let mut clock = trace.clock().unwrap();
        let values = [300_000, 150_000, 1, 13].map(|us| clock.charge(us));
        assert_eq!(values, [800, 50_013, 150_703, 50_013]);
        let mut independent = trace.clock().unwrap();
        assert_eq!(independent.charge(5), 800);
        let mut measured = DecodeTime::fixed(50_013).unwrap().clock().unwrap();
        assert_eq!(measured.charge(80_000), 80_000);
        assert_eq!(measured.charge(100), 50_013);
    }

    #[test]
    fn decode_service_trace_rejects_ambiguous_or_zero_service() {
        for text in [
            "trace/1",
            "trace/50013/",
            "trace/0/1:1",
            "trace/1/0:1",
            "trace/1/1:0",
            "trace/1/1:400,1:200",
            "trace/1/2:200,",
            "trace/1/3",
            "trace/1/x:3000",
            "trace/1/1:18446744073709551616",
        ] {
            assert!(DecodeTime::parse(text).is_none(), "{text}");
        }
    }
}

#[cfg(test)]
mod summary_tests {
    use super::*;

    #[test]
    fn decode_service_trace_completion_and_receipt_are_independent() {
        let mut log = DecodeSummary::default();
        assert!(log.complete(1, true).is_err());
        log.records.push(DecodeRecord {
            frame_id: 7,
            enqueued: Time(400),
            started: Time(505),
            ready: Time(1005),
            wall_us: 103,
            charged_us: 500,
            completed: false,
            shown: false,
        });
        assert!(log.complete(6, true).is_err());
        log.complete(7, false).unwrap();
        assert!(log.complete(7, true).is_err());
        let mut jobs = Vec::new();
        log.write(&mut jobs).unwrap();
        assert_eq!(
            String::from_utf8(jobs).unwrap().lines().nth(1),
            Some("7,400,505,1005,103,500,true,false")
        );
        log.receipts.push(DecodeReceipt {
            frame: 7,
            seq: 5,
            sent: Time(20000),
            received: Time(24678),
            latest: false,
        });
        let mut reports = Vec::new();
        log.write_receipts(&mut reports).unwrap();
        assert_eq!(
            String::from_utf8(reports).unwrap().lines().nth(1),
            Some("7,5,20000,24678,false")
        );
        assert!(log.write(&mut [0; 2][..]).is_err());
        assert!(log.write_receipts(&mut [0; 2][..]).is_err());
    }
}
