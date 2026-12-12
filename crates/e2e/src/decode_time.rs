//! 接收端 CPU 服务压力模型，不代表经过设备校准的耗时分布。
//! L1 RGB 仍执行真实解码。Fixed 把实测耗时计入时钟，Model 仅把它记作诊断。
use peerdesk_core::Time;
use std::num::NonZeroU64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecodeTime {
    #[default]
    Zero,
    /// 接收端压力实验，按实测墙钟与下限的较大值计时。
    Fixed { floor_us: NonZeroU64 },
    /// 独立的因果对照，每个任务只扣指定服务时间，不预测设备性能。
    Model { service_us: NonZeroU64 },
}
impl DecodeTime {
    pub fn fixed(floor_us: u64) -> Option<Self> {
        NonZeroU64::new(floor_us).map(|floor_us| Self::Fixed { floor_us })
    }
    pub fn model(service_us: u64) -> Option<Self> {
        NonZeroU64::new(service_us).map(|service_us| Self::Model { service_us })
    }

    pub(crate) fn charge(self, wall_us: u64) -> u64 {
        match self {
            Self::Zero => 0,
            Self::Fixed { floor_us } => floor_us.get().max(wall_us),
            Self::Model { service_us } => service_us.get(),
        }
    }

    pub fn name(self) -> String {
        match self {
            Self::Zero => "zero".to_owned(),
            Self::Fixed { floor_us } => format!("fixed/{floor_us}"),
            Self::Model { service_us } => format!("model/{service_us}"),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        if text == "zero" {
            Some(Self::Zero)
        } else if let Some(us) = text.strip_prefix("model/") {
            if !us.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Self::model(us.parse().ok()?)
        } else {
            Self::fixed(text.strip_prefix("fixed/")?.parse().ok()?)
        }
    }
}

/// 实际显示时的因果链。未显示的任务没有这一条，不能用解码就绪时刻代替。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayTime {
    /// 最早尚未响应的变化起点。只让真正包含该变化的首个显示帧认领。
    pub change: Option<Time>,
    pub captured: Time,
    pub at: Time,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeRecord {
    pub frame_id: u32,
    pub enqueued: Time,
    pub started: Time,
    pub ready: Time,
    /// 调用真实解码器的实测墙钟耗时。Model 下也保留，跨次运行可变。
    pub wall_us: u64,
    /// 仿真时钟采用的服务时间，排队时间另由 started 和 enqueued 给出。
    pub charged_us: u64,
    pub completed: bool,
    pub shown: bool,
    pub display: Option<DisplayTime>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DecodeSummary {
    pub records: Vec<DecodeRecord>,
    /// 到达终态时包括正在处理和排队等待的任务；不静默地将任务标记为已完成。
    pub unfinished: Vec<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_service_is_independent_of_observed_wall_time() -> Result<(), &'static str> {
        let model = DecodeTime::model(4_167).ok_or("expected model")?;
        let fixed = DecodeTime::fixed(4_167).ok_or("expected fixed")?;
        for wall in [0, 1, 4_166, 4_167, 4_168, u64::MAX] {
            assert_eq!(model.charge(wall), 4_167);
            assert_eq!(fixed.charge(wall), 4_167.max(wall));
            assert_eq!(DecodeTime::Zero.charge(wall), 0);
        }
        Ok(())
    }

    #[test]
    fn model_has_its_own_nonzero_service_spelling() {
        for us in [1, 2_778, 33_333, u64::MAX] {
            let name = format!("model/{us}");
            let parsed = DecodeTime::parse(&name);
            assert_eq!(parsed, DecodeTime::model(us));
            assert_eq!(parsed.map(DecodeTime::name), Some(name));
        }
        for invalid in [
            "model/0",
            "model/",
            "model/-1",
            "model/+1",
            "model/1/2",
            "model/18446744073709551616",
        ] {
            assert_eq!(DecodeTime::parse(invalid), None, "{invalid}");
        }
        assert_eq!(DecodeTime::model(0), None);
        assert_eq!(DecodeTime::parse("fixed/0"), None);
        assert_eq!(DecodeTime::parse("zero"), Some(DecodeTime::default()));
    }
}
