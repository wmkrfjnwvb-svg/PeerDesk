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
use peerdesk_core::Time;

use crate::field_time::{Quantiles, HARDWARE_ENCODE};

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

/// Mac 硬编“提交到回调”随提交间隔变长：（距上一次提交多久，中位），单位微秒，中间线性插值，两头取端点。
///
/// 来源：2027-01-01 的实机日志（一台 2880x1800 的 Intel Mac 被控端），`vt_submit_to_callback` 每 5 秒一行的平均值，
/// 共 240 行，按这一行的平均每秒回调数分八档，取各档的中位（见 `bench/field-2027-01-01/README.md`）。
/// 提交越稀越慢，像是空闲后降频，原因没有直接量到。每秒回调数换成间隔是近似：一行里可能有密有疏。
pub const MAC_GAP_US: [(u64, u64); 8] = [
    (17_000, 14_000),
    (25_000, 18_400),
    (36_000, 20_200),
    (50_000, 32_000),
    (71_000, 35_000),
    (100_000, 35_000),
    (167_000, 37_800),
    (500_000, 40_000),
];

/// 隔了 `gap_us` 才提交时的中位（微秒），见 [`MAC_GAP_US`]。
fn mac_gap_median(gap_us: u64) -> u64 {
    let (mut from, mut low) = (0, MAC_GAP_US[0].1);
    for (to, high) in MAC_GAP_US {
        if gap_us <= to {
            return low + (high - low) * gap_us.saturating_sub(from) / (to - from);
        }
        (from, low) = (to, high);
    }
    low
}

/// 编码耗时模型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncodeTime {
    /// 按 0 算：帧严格按帧时钟出发（默认，和以前逐字节相同）。
    #[default]
    Zero,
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
    /// 279 场真机硬件编码会话合起来的逐帧分布（[`crate::field_time::HARDWARE_ENCODE`]），不缩放。
    FieldHw,
    /// Mac 硬编，中位随提交间隔变（[`MAC_GAP_US`]）。逐帧的散布没有归档，借用 [`QSV_SHAPE_PERMILLE`]，是假设。
    MacGap,
}

impl EncodeTime {
    /// 一台 Intel Mac 在 2880x1800 下的硬件编码：中位 26 ms，形状借用 openh264 办公内容的。
    pub const INTEL_MAC: Self = Self::Openh264Office { median_us: 26_000 };

    /// 世界文件里的写法：`zero`、`openh264-office/<中位微秒>`、`qsv-windows/<中位微秒>`、`field-hw` 或 `mac-gap`。
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::Zero => "zero".to_owned(),
            Self::Openh264Office { median_us } => format!("openh264-office/{median_us}"),
            Self::QsvWindows { median_us } => format!("qsv-windows/{median_us}"),
            Self::FieldHw => "field-hw".to_owned(),
            Self::MacGap => "mac-gap".to_owned(),
        }
    }

    /// 命令行里的写法：除了世界文件的写法，还认 `intel-mac`（[`Self::INTEL_MAC`]）。
    /// 世界文件不认别名，免得同一场会话有两个哈希。
    #[must_use]
    pub fn profile(text: &str) -> Option<Self> {
        if text == "intel-mac" {
            return Some(Self::INTEL_MAC);
        }
        Self::parse(text)
    }

    /// 中位（微秒）。随提交间隔变的模型取连续提交时的。
    #[must_use]
    pub fn median_us(self) -> u64 {
        match self {
            Self::Zero => 0,
            Self::Openh264Office { median_us } | Self::QsvWindows { median_us } => {
                u64::from(median_us)
            }
            Self::FieldHw => HARDWARE_ENCODE.at(500_000),
            Self::MacGap => mac_gap_median(0),
        }
    }

    /// 从世界文件的写法读回；认不出时为 `None`。
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text == "zero" {
            return Some(Self::Zero);
        }
        if text == "field-hw" {
            return Some(Self::FieldHw);
        }
        if let Some(m) = text.strip_prefix("openh264-office/") {
            return Some(Self::Openh264Office {
                median_us: m.parse().ok()?,
            });
        }
        if text == "mac-gap" {
            return Some(Self::MacGap);
        }
        let median_us = text.strip_prefix("qsv-windows/")?.parse().ok()?;
        Some(Self::QsvWindows { median_us })
    }
}

/// 一路的编码耗时抽样器：自己一条随机数流（种子由（场景种子，第几路）得出），开关它不影响别的流。
#[derive(Debug, Clone)]
pub struct Sampler {
    rng: Rng,
    curve: Curve,
    /// 上一次提交的时刻，只有随间隔变的模型用。
    last: Option<Time>,
}

#[derive(Debug, Clone, Copy)]
enum Curve {
    /// 形状乘中位。
    Shape {
        median_us: u32,
        shape: &'static [u32; 21],
    },
    /// 直接是微秒的分位表。
    Table(&'static Quantiles),
    /// 中位随提交间隔变。
    MacGap,
}

impl Sampler {
    /// `model` 是 [`EncodeTime::Zero`] 时为 `None`（不抽，不占随机数）。
    #[must_use]
    pub fn new(model: EncodeTime, seed: u64, pair: usize) -> Option<Self> {
        let curve = match model {
            EncodeTime::Zero => return None,
            EncodeTime::Openh264Office { median_us } => Curve::Shape {
                median_us,
                shape: &SHAPE_PERMILLE,
            },
            EncodeTime::QsvWindows { median_us } => Curve::Shape {
                median_us,
                shape: &QSV_SHAPE_PERMILLE,
            },
            EncodeTime::FieldHw => Curve::Table(&HARDWARE_ENCODE),
            EncodeTime::MacGap => Curve::MacGap,
        };
        let stream = stream_seed(seed, Dir::Forward, &format!("encode-time/{pair}"));
        Some(Self {
            rng: Rng::new(stream),
            curve,
            last: None,
        })
    }

    /// `now` 提交一帧，抽它的编码耗时（微秒）。第一次提交算隔了很久。
    pub fn next_at(&mut self, now: Time) -> u64 {
        let gap = self.last.map_or(u64::MAX, |at| now.since(at));
        self.last = Some(now);
        self.draw(gap)
    }

    /// 不看提交间隔地抽一帧，随间隔变的模型按连续提交算。
    pub fn next_us(&mut self) -> u64 {
        self.draw(0)
    }

    /// 抽一帧的编码耗时（微秒）：均匀抽分位，在表里线性插值，乘中位。只用整数，跨平台逐位相同。
    fn draw(&mut self, gap_us: u64) -> u64 {
        // 分位按 1/1_000_000 的精度抽：落在第 i 档和第 i+1 档之间（每档 50_000）
        let u = self.rng.below(1_000_000);
        let (median_us, shape) = match self.curve {
            Curve::Shape { median_us, shape } => (u64::from(median_us), shape),
            Curve::MacGap => (mac_gap_median(gap_us), &QSV_SHAPE_PERMILLE),
            Curve::Table(table) => return table.at(u),
        };
        let i = usize::try_from(u / 50_000).unwrap_or(0);
        let frac = u % 50_000;
        let lo = shape.get(i).copied().unwrap_or(0);
        let hi = shape.get(i + 1).copied().unwrap_or(lo);
        let permille = (u64::from(lo) * (50_000 - frac) + u64::from(hi) * frac) / 50_000;
        permille * median_us / 1000
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn names_round_trip() {
        for m in [
            EncodeTime::Zero,
            EncodeTime::Openh264Office { median_us: 7_000 },
            EncodeTime::QsvWindows {
                median_us: QSV_MEDIAN_US,
            },
            EncodeTime::FieldHw,
            EncodeTime::MacGap,
        ] {
            assert_eq!(EncodeTime::parse(&m.name()), Some(m));
        }
        assert_eq!(EncodeTime::parse("openh264-office/x"), None);
        assert_eq!(EncodeTime::parse("qsv-windows/x"), None);
        assert_eq!(EncodeTime::parse("lognormal"), None);
        assert_eq!(EncodeTime::default(), EncodeTime::Zero);
        assert_eq!(EncodeTime::parse("intel-mac"), None, "世界文件不认别名");
        assert_eq!(
            EncodeTime::profile("intel-mac"),
            Some(EncodeTime::INTEL_MAC)
        );
        assert_eq!(EncodeTime::profile("field-hw"), Some(EncodeTime::FieldHw));
        assert_eq!(EncodeTime::FieldHw.median_us(), 8_210);
    }

    #[test]
    fn a_sparse_mac_submission_takes_longer() {
        let median = |gap: u64| {
            let mut s = Sampler::new(EncodeTime::MacGap, 1, 0).unwrap();
            let mut v: Vec<u64> = (0..4_001).map(|i| s.next_at(Time(i * gap))).collect();
            v.sort_unstable();
            v[2_000]
        };
        for (gap, want) in [(16_667, 14_000), (50_000, 32_000), (1_000_000, 40_000)] {
            let got = median(gap);
            assert!(got.abs_diff(want) * 50 < want, "间隔 {gap}：{got}");
        }
        assert_eq!(mac_gap_median(43_000), 26_100, "两点正中");
        // 别的模型不看间隔：序列和以前一样
        let model = EncodeTime::FieldHw;
        let (mut a, mut b) = (
            Sampler::new(model, 1, 0).unwrap(),
            Sampler::new(model, 1, 0).unwrap(),
        );
        assert!((0..50).all(|i| a.next_at(Time(i * 300_000)) == b.next_us()));
    }

    #[test]
    fn field_samples_follow_the_measured_quantiles() {
        let draw = |seed| -> Vec<u64> {
            let mut s = Sampler::new(EncodeTime::FieldHw, seed, 0).unwrap();
            (0..20_000).map(|_| s.next_us()).collect()
        };
        let mut v = draw(1);
        assert_eq!(v, draw(1));
        assert_ne!(v, draw(2));
        v.sort_unstable();
        for (pct, want) in [
            (10, 6_190),
            (50, 8_210),
            (90, 12_930),
            (95, 16_320),
            (99, 24_210),
        ] {
            let got = v[pct * (v.len() - 1) / 100];
            assert!(got.abs_diff(want) * 20 < want, "p{pct} {got}");
        }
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
