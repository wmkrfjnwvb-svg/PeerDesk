//! 编码耗时（帧出发时刻）模型：被控端一帧交给编码器以后，要过一段编码耗时，分片才交给节奏器发出。
//!
//! 默认关（[`EncodeTime::Zero`]，和 A1 以来一样按 0 算：帧严格按帧时钟出发）。为什么要它
//! （`docs/research/Q-redesign/a3-plan.md` 第 11 节）：多路共享窄瓶颈时，帧严格按时钟出发、各路相位固定，
//! 小流的包每帧都落在大流一帧突发的同一个位置，码率控制的常驻队列判断（100 ms 里的最小排队）被锁相，小流被饿死。
//! 真机上每帧的编码耗时不一样，帧出发时刻有抖动；这一层量的就是抖动能不能把锁相打散。
//!
//! 形状：本容器里真 openh264（产品同一个后端，`examples/measure.rs`）编 e2e 的真实合成内容
//! （指针、打字、滚动、拖动四类办公内容，各 2 个种子、各 150 帧，720p，QP 28，不含关键帧，共 1192 帧），
//! 逐帧耗时按 5% 一档取分位，除以中位（4.37 ms）得到下面的千分比表。
//! 尺度：中位按 Mac 被控端用户日志（`docs/research/data/user-logs/2026-11-27*-mac-host-wifi*/per-second.csv`
//! 的 `encode_ms`，每秒平均，p10/50/90 = 4/7/10 ms）取 7 ms；这样缩放后表的 p10/50/90 = 3.7/7.0/10.0 ms，和日志对得上。
//! 局限（写明）：日志是每秒平均，不是逐帧；Mac 上是硬件编码（VideoToolbox），Windows 的 Media Foundation 也是硬件，
//! 形状可能和 openh264 不同。产品日志以后带逐帧的编码耗时分布和出发抖动，到时候换成真机逐帧的表。

use peerdesk_core::path::rng::{stream_seed, Dir};
use peerdesk_core::sim::Rng;

/// 逐帧编码耗时 ÷ 中位（千分比），分位 0%, 5%, …, 100%（21 档，档间线性插值）。来源见模块文档。
pub const SHAPE_PERMILLE: [u32; 21] = [
    423, 504, 526, 594, 679, 742, 754, 784, 945, 970, 1000, 1025, 1041, 1057, 1101, 1176, 1229,
    1306, 1422, 1491, 2063,
];

/// Mac 被控端日志的编码耗时中位（微秒），见模块文档。
pub const MAC_MEDIAN_US: u32 = 7_000;

/// Windows 被控端、Intel Quick Sync（QSV）硬件编码的逐帧编码耗时 ÷ 中位（千分比），分位 0%, 5%, …, 100%。
///
/// 来源：产品负责人的真机会话记录（`docs/research/data/real-logs/real-logs-2026-11.tar.xz` 里的 `records-win`、`records-hw`，
/// 2026-11-29，15 次会话），用 `examples/pdsr_frames.rs` 读回；只取有内容变化、真的用硬件编了的帧（`class=content`、`hardware=1`），
/// 这一秒的码率在 0.5–4 Mbps 之间，共 4859 帧，中位 17.1 ms（[`QSV_MEDIAN_US`]）。
/// - 编码耗时和码率无关：0.5–1.5 Mbps 和 1.5–4 Mbps 两档的 p10/50/90 都是 14 / 17.1 / 22 ms，所以合在一起取；
///   4 Mbps 以上只有 30 帧，没用。
/// - 这是 QSV 开在约 1 Mbps 时的表现（主会话：编码器那边的画质修复会改变它），修复以后要用新的记录重取。
/// - 比 openh264 办公内容的形状（[`SHAPE_PERMILLE`]）窄得多：p10/p90 是中位的 0.82/1.27 倍（openh264 是 0.53/1.42）。
/// - 关键帧要 170–300 ms，不在这张表里（会话里关键帧很少，以后单独建模）。
pub const QSV_SHAPE_PERMILLE: [u32; 21] = [
    324, 773, 816, 844, 866, 893, 916, 937, 958, 980, 1000, 1020, 1042, 1068, 1093, 1124, 1163,
    1210, 1271, 1368, 3014,
];

/// Windows QSV 的编码耗时中位（微秒），见 [`QSV_SHAPE_PERMILLE`]。
pub const QSV_MEDIAN_US: u32 = 17_107;

/// 冷启动之后的分位形状。仿真仍运行真实软件编解码，形状只控制出发时间。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmShape {
    Office,
    Qsv,
}

/// 编码耗时模型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncodeTime {
    /// 按 0 算：帧严格按帧时钟出发（默认，和以前逐字节相同）。
    #[default]
    Zero,
    /// 第一个编码任务独立计时，此后采用既有的逐帧形状。
    Cold {
        shape: WarmShape,
        first_us: u32,
        median_us: u32,
    },
    /// openh264 办公内容的逐帧形状（[`SHAPE_PERMILLE`]），按这个中位（微秒）缩放。
    Openh264Office {
        /// 中位（微秒）。
        median_us: u32,
    },
    /// Windows QSV 真机记录的逐帧形状（[`QSV_SHAPE_PERMILLE`]），按这个中位（微秒）缩放。
    QsvWindows {
        /// 中位（微秒）。
        median_us: u32,
    },
}

impl EncodeTime {
    /// 世界文件用微秒。带冷启动的模型在稳态中位数前写入首任务耗时。
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::Zero => "zero".to_owned(),
            Self::Cold {
                shape,
                first_us,
                median_us,
            } => {
                let tag = match shape {
                    WarmShape::Office => "office-cold",
                    WarmShape::Qsv => "qsv-cold",
                };
                format!("{tag}/{first_us}/{median_us}")
            }
            Self::Openh264Office { median_us } => format!("openh264-office/{median_us}"),
            Self::QsvWindows { median_us } => format!("qsv-windows/{median_us}"),
        }
    }

    /// 从世界文件的写法读回；认不出时为 `None`。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text == "zero" {
            return Some(Self::Zero);
        }
        if let Some(m) = text.strip_prefix("openh264-office/") {
            return Some(Self::Openh264Office {
                median_us: m.parse().ok()?,
            });
        }
        if let Some(m) = text.strip_prefix("qsv-windows/") {
            return Some(Self::QsvWindows {
                median_us: m.parse().ok()?,
            });
        }
        let (kind, times) = text.split_once('/')?;
        let shape = match kind {
            "office-cold" => WarmShape::Office,
            "qsv-cold" => WarmShape::Qsv,
            _ => return None,
        };
        let (first, median) = times.split_once('/')?;
        let duration = |s: &str| s.parse::<u32>().ok().filter(|us| *us != 0);
        Some(Self::Cold {
            shape,
            first_us: duration(first)?,
            median_us: duration(median)?,
        })
    }
}

/// 一路的编码耗时抽样器：自己一条随机数流（种子由（场景种子，第几路）得出），开关它不影响别的流。
#[derive(Debug, Clone)]
pub struct Sampler {
    rng: Rng,
    first_us: Option<u32>,
    median_us: u32,
    shape: &'static [u32; 21],
}

impl Sampler {
    /// `model` 是 [`EncodeTime::Zero`] 时为 `None`（不抽，不占随机数）。
    #[must_use]
    pub fn new(model: EncodeTime, seed: u64, pair: usize) -> Option<Self> {
        let (shape, median_us, first_us) = match model {
            EncodeTime::Zero => return None,
            EncodeTime::Openh264Office { median_us } => (WarmShape::Office, median_us, None),
            EncodeTime::QsvWindows { median_us } => (WarmShape::Qsv, median_us, None),
            EncodeTime::Cold {
                shape,
                first_us,
                median_us,
            } => (shape, median_us, Some(first_us)),
        };
        Some(Self {
            rng: Rng::new(stream_seed(
                seed,
                Dir::Forward,
                &format!("encode-time/{pair}"),
            )),
            median_us,
            first_us,
            shape: match shape {
                WarmShape::Office => &SHAPE_PERMILLE,
                WarmShape::Qsv => &QSV_SHAPE_PERMILLE,
            },
        })
    }

    /// 抽一帧的编码耗时（微秒）：均匀抽分位，在表里线性插值，乘中位。只用整数，跨平台逐位相同。
    pub fn next_us(&mut self) -> u64 {
        // 分位按 1/1_000_000 的精度抽：落在第 i 档和第 i+1 档之间（每档 50_000）
        let u = self.rng.below(1_000_000);
        // 首任务也消费同一个分位，否则修改首图会同时改变后续每一帧的随机成本。
        if let Some(first) = self.first_us.take() {
            return u64::from(first);
        }
        let i = usize::try_from(u / 50_000).unwrap_or(0);
        let frac = u % 50_000;
        let lo = self.shape.get(i).copied().unwrap_or(0);
        let hi = self.shape.get(i + 1).copied().unwrap_or(lo);
        let permille = (u64::from(lo) * (50_000 - frac) + u64::from(hi) * frac) / 50_000;
        permille * u64::from(self.median_us) / 1000
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn only_the_first_draw_changes_with_a_cold_start() {
        for (name, ordinary, first) in [
            (
                "qsv-cold/207402/8184",
                EncodeTime::QsvWindows { median_us: 8184 },
                207402,
            ),
            (
                "office-cold/29577/136787",
                EncodeTime::Openh264Office { median_us: 136787 },
                29577,
            ),
            (
                "office-cold/51889/8575",
                EncodeTime::Openh264Office { median_us: 8575 },
                51889,
            ),
        ] {
            let model = EncodeTime::parse(name).unwrap();
            assert_eq!(model.name(), name);
            for pair in 0..3 {
                let mut cold = Sampler::new(model, 7, pair).unwrap();
                let mut warm = Sampler::new(ordinary, 7, pair).unwrap();
                assert_eq!(cold.next_us(), first);
                warm.next_us();
                for _ in 0..128 {
                    assert_eq!(cold.next_us(), warm.next_us());
                }
            }
        }
        for name in [
            "qsv-cold/1",
            "qsv-cold/0/1",
            "office-cold/4/0",
            "qsv-cold/1/2/3",
            "qsv-cold/4294967296/3",
            "unknown/2/3",
        ] {
            assert!(EncodeTime::parse(name).is_none());
        }
    }

    #[test]
    fn names_round_trip() {
        for m in [
            EncodeTime::Zero,
            EncodeTime::Openh264Office { median_us: 7_000 },
            EncodeTime::QsvWindows {
                median_us: QSV_MEDIAN_US,
            },
        ] {
            assert_eq!(EncodeTime::parse(&m.name()), Some(m));
        }
        assert_eq!(EncodeTime::parse("openh264-office/x"), None);
        assert_eq!(EncodeTime::parse("qsv-windows/x"), None);
        assert_eq!(EncodeTime::parse("lognormal"), None);
        assert_eq!(EncodeTime::default(), EncodeTime::Zero);
    }

    #[test]
    fn off_draws_nothing_and_quantiles_match_the_calibration() {
        assert!(Sampler::new(EncodeTime::Zero, 1, 0).is_none());
        let m = EncodeTime::Openh264Office {
            median_us: MAC_MEDIAN_US,
        };
        let mut s = Sampler::new(m, 1, 0).unwrap();
        let mut v: Vec<u64> = (0..20_000).map(|_| s.next_us()).collect();
        v.sort_unstable();
        let q = |p: usize| v[p * (v.len() - 1) / 100];
        // 表缩放到 7 ms 以后 p10/50/90 = 3.7/7.0/10.0 ms（模块文档），抽样误差内
        assert!((3_500..3_900).contains(&q(10)), "p10 {}", q(10));
        assert!((6_800..7_200).contains(&q(50)), "p50 {}", q(50));
        assert!((9_700..10_300).contains(&q(90)), "p90 {}", q(90));
        assert!(v[0] >= 423 * 7 && *v.last().unwrap() <= 2_063 * 7);
        // QSV：缩放到 17.1 ms 以后 p10/50/90 约 14.0/17.1/21.7 ms（真机记录是 14.0/17.1/21.6–22.0）
        let qsv = EncodeTime::QsvWindows {
            median_us: QSV_MEDIAN_US,
        };
        let mut sq = Sampler::new(qsv, 1, 0).unwrap();
        let mut w: Vec<u64> = (0..20_000).map(|_| sq.next_us()).collect();
        w.sort_unstable();
        let r = |p: usize| w[p * (w.len() - 1) / 100];
        assert!((13_700..14_300).contains(&r(10)), "p10 {}", r(10));
        assert!((16_800..17_400).contains(&r(50)), "p50 {}", r(50));
        assert!((21_300..22_100).contains(&r(90)), "p90 {}", r(90));
        // 确定：同样的（种子，路）同样的序列；不同的路不同
        let a: Vec<u64> = {
            let mut s = Sampler::new(m, 1, 0).unwrap();
            (0..8).map(|_| s.next_us()).collect()
        };
        let mut s0 = Sampler::new(m, 1, 0).unwrap();
        let mut s1 = Sampler::new(m, 1, 1).unwrap();
        assert_eq!(a, (0..8).map(|_| s0.next_us()).collect::<Vec<_>>());
        assert_ne!(a, (0..8).map(|_| s1.next_us()).collect::<Vec<_>>());
    }
}
