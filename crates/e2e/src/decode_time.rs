//! 接收端解码任务的耗时。只在 L1 H.264（真解码、单个解码线程按序做）里有意义。
//! - `fixed/<微秒>`：CPU 压力模型，按 max(floor, 本机墙钟) 计费，不代表设备实测，结果随本机负载变；
//! - `exact/<微秒>`：每帧正好这么久，不看本机墙钟。对照几种做法时用它，机器忙不忙结果都一样；
//! - `readback`、`direct`：真机记录的耗时，不看本机墙钟，结果是确定的。
//!
//! 排队和解码耗时照产品回报给被控端（[`crate::Scenario::decode_feedback`]），“解码排队限帧”会起作用。
//! 和产品不同：解码完就算显示，不等屏幕刷新。
use crate::field_time::{DIRECT_DECODE_US, READBACK_DECODE};
use peerdesk_core::path::rng::{stream_seed, Dir};
use peerdesk_core::sim::Rng;
use peerdesk_core::Time;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecodeTime {
    #[default]
    Zero,
    Fixed {
        floor_us: std::num::NonZeroU64,
    },
    /// 每帧正好这么多微秒。
    Exact {
        us: std::num::NonZeroU64,
    },
    /// 解码后把画面读回内存再显示：真机分布（[`READBACK_DECODE`]）。
    Readback,
    /// 显卡直显：常数 [`DIRECT_DECODE_US`]。
    Direct,
}
impl DecodeTime {
    pub fn fixed(floor_us: u64) -> Option<Self> {
        std::num::NonZeroU64::new(floor_us).map(|floor_us| Self::Fixed { floor_us })
    }
    pub fn name(self) -> String {
        match self {
            Self::Zero => "zero".to_owned(),
            Self::Fixed { floor_us } => format!("fixed/{floor_us}"),
            Self::Exact { us } => format!("exact/{us}"),
            Self::Readback => "readback".to_owned(),
            Self::Direct => "direct".to_owned(),
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "zero" => Some(Self::Zero),
            "readback" => Some(Self::Readback),
            "direct" => Some(Self::Direct),
            other if other.starts_with("exact/") => {
                let us = other.strip_prefix("exact/")?.parse().ok()?;
                std::num::NonZeroU64::new(us).map(|us| Self::Exact { us })
            }
            other => Self::fixed(other.strip_prefix("fixed/")?.parse().ok()?),
        }
    }
}

/// 从会话的某一刻起，解码耗时变成原来的百分之几：机器忙起来、降频或者恢复。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodeStep {
    pub from_us: u64,
    pub percent: u32,
}
impl DecodeStep {
    /// `微秒/百分比`，逗号隔开。时刻要递增，百分比不能是 0。
    pub fn parse_list(text: &str) -> Option<Vec<Self>> {
        let one = |s: &str| {
            let (from, percent) = s.split_once('/')?;
            Some(Self {
                from_us: from.parse().ok()?,
                percent: percent.parse().ok().filter(|p| *p > 0)?,
            })
        };
        let steps: Vec<Self> = text.split(',').map(one).collect::<Option<_>>()?;
        steps
            .windows(2)
            .all(|w| matches!(w, [a, b] if a.from_us < b.from_us))
            .then_some(steps)
    }
    pub fn list_name(steps: &[Self]) -> String {
        let names: Vec<_> = steps
            .iter()
            .map(|s| format!("{}/{}", s.from_us, s.percent))
            .collect();
        names.join(",")
    }
    /// 这一刻的百分比，第一步之前是 100。
    pub(crate) fn percent_at(steps: &[Self], now: Time) -> u64 {
        let past = steps.iter().take_while(|s| s.from_us <= now.micros());
        past.last().map_or(100, |s| u64::from(s.percent))
    }
}

/// 一路的解码计费。
#[derive(Debug, Clone)]
pub(crate) enum Charge {
    Floor(u64),
    Constant(u64),
    /// 自己一条随机数流，开关它不影响别的流。
    Sampled(Rng),
}
impl Charge {
    /// [`DecodeTime::Zero`] 不用单独的解码线程，为 `None`。
    pub(crate) fn new(model: DecodeTime, seed: u64, pair: usize) -> Option<Self> {
        match model {
            DecodeTime::Zero => None,
            DecodeTime::Fixed { floor_us } => Some(Self::Floor(floor_us.get())),
            DecodeTime::Exact { us } => Some(Self::Constant(us.get())),
            DecodeTime::Direct => Some(Self::Constant(DIRECT_DECODE_US)),
            DecodeTime::Readback => {
                let stream = stream_seed(seed, Dir::Forward, &format!("decode-time/{pair}"));
                Some(Self::Sampled(Rng::new(stream)))
            }
        }
    }
    /// 下一个任务计多少微秒；`wall_us` 是本机真的花了多久。
    pub(crate) fn next_us(&mut self, wall_us: u64) -> u64 {
        match self {
            Self::Floor(floor) => wall_us.max(*floor),
            Self::Constant(us) => *us,
            Self::Sampled(rng) => READBACK_DECODE.at(rng.below(1_000_000)),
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn steps_scale_from_their_start() {
        let steps = DecodeStep::parse_list("5000/200,9000/50").unwrap();
        assert_eq!(DecodeStep::list_name(&steps), "5000/200,9000/50");
        let at = |us| DecodeStep::percent_at(&steps, Time(us));
        assert_eq!((at(4_999), at(5_000), at(9_000)), (100, 200, 50));
        for bad in ["", "5000", "5000/0", "9/100,9/200"] {
            assert_eq!(DecodeStep::parse_list(bad), None, "{bad}");
        }
    }

    #[test]
    fn names_round_trip_and_profiles_ignore_the_wall_clock() {
        let fixed = DecodeTime::fixed(5_000).unwrap();
        for m in [
            DecodeTime::Zero,
            fixed,
            DecodeTime::Readback,
            DecodeTime::Direct,
        ] {
            assert_eq!(DecodeTime::parse(&m.name()), Some(m));
        }
        assert_eq!(DecodeTime::parse("readback/1"), None);
        assert!(Charge::new(DecodeTime::Zero, 1, 0).is_none());
        let draw = |m, wall| -> Vec<u64> {
            let mut c = Charge::new(m, 1, 0).unwrap();
            (0..20_000).map(|_| c.next_us(wall)).collect()
        };
        assert_eq!(draw(fixed, 9_000)[0], 9_000);
        assert_eq!(draw(fixed, 1)[0], 5_000);
        assert!(draw(DecodeTime::Direct, 9_000)
            .iter()
            .all(|us| *us == 1_300));
        let mut v = draw(DecodeTime::Readback, 0);
        assert_eq!(v, draw(DecodeTime::Readback, 90_000));
        v.sort_unstable();
        for (pct, want) in [
            (10, 6_840),
            (50, 13_220),
            (90, 25_370),
            (95, 30_610),
            (99, 42_360),
        ] {
            let got = v[pct * (v.len() - 1) / 100];
            assert!(got.abs_diff(want) * 20 < want, "p{pct} {got}");
        }
    }
}
