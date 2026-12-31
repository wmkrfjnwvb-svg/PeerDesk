//! 真机耗时分布：分段线性的分位表，按种子确定地抽样。编码（[`crate::encode_time`]）和控制端解码
//! （[`crate::decode_time`]）共用。
//!
//! 来源：用户上传的真机记录汇总，共 811,793 帧，其中 279 场硬件编码会话，画面 2.5–6 MP。给出的分位是
//! p10、p50、p90、p95、p99。表里另外两处是假设，不是实测：
//! - p0：把 p10–p50 的斜率往下延长到 0；
//! - p99 以上：按 p95–p99 的指数尾巴往外推到 p99.999（编码 58 ms，解码 93 ms），再往上不抽。
//!   实测最长 745 ms，超过 100 ms 的当作罕见异常，这里没有。
//!
//! 每帧独立抽样，真机上连着几帧都慢的情况这里没有；画面大小、内容和耗时的关系也没有。

/// 累计概率（百万分之一）和耗时（微秒）的折点，两列都递增，第一点的概率是 0。
#[derive(Debug)]
pub struct Quantiles(&'static [(u32, u32)]);

/// 硬件编码一帧的耗时。
pub static HARDWARE_ENCODE: Quantiles = Quantiles(&[
    (0, 5_685),
    (100_000, 6_190),
    (500_000, 8_210),
    (900_000, 12_930),
    (950_000, 16_320),
    (990_000, 24_210),
    (999_000, 35_498),
    (999_900, 46_785),
    (999_990, 58_073),
]);

/// 控制端解码任务的耗时，含把画面读回内存。
pub static READBACK_DECODE: Quantiles = Quantiles(&[
    (0, 5_245),
    (100_000, 6_840),
    (500_000, 13_220),
    (900_000, 25_370),
    (950_000, 30_610),
    (990_000, 42_360),
    (999_000, 59_171),
    (999_900, 75_981),
    (999_990, 92_792),
]);

/// 显卡直显时解码任务的耗时（12-25 那次实测约 1.3 ms，没有分布，按常数算）。
pub const DIRECT_DECODE_US: u64 = 1_300;

impl Quantiles {
    /// 累计概率 `ppm`（百万分之一）处的耗时（微秒），折点之间线性插值，超出最后一点取最后一点。
    /// 只用整数，跨平台逐位相同。
    #[must_use]
    pub fn at(&self, ppm: u64) -> u64 {
        let mut last = (0, 0);
        for &(p, us) in self.0 {
            let (p, us) = (u64::from(p), u64::from(us));
            if ppm < p {
                let (p0, us0): (u64, u64) = last;
                return us0 + (us - us0) * (ppm - p0) / (p - p0);
            }
            last = (p, us);
        }
        last.1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_rise_and_pass_through_the_measured_quantiles() {
        for table in [&HARDWARE_ENCODE, &READBACK_DECODE] {
            let rising = |w: &[(u32, u32)]| w[0].0 < w[1].0 && w[0].1 < w[1].1;
            assert_eq!(table.0[0].0, 0);
            assert!(table.0.windows(2).all(rising));
        }
        let read = |t: &Quantiles| [10, 50, 90, 95, 99].map(|p| t.at(p * 10_000));
        assert_eq!(
            read(&HARDWARE_ENCODE),
            [6_190, 8_210, 12_930, 16_320, 24_210]
        );
        assert_eq!(
            read(&READBACK_DECODE),
            [6_840, 13_220, 25_370, 30_610, 42_360]
        );
        assert_eq!(HARDWARE_ENCODE.at(300_000), 7_200);
        assert_eq!(HARDWARE_ENCODE.at(999_999), 58_073);
    }
}
