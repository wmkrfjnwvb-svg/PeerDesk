//! 办公室实机延迟门槛用的统计（纯计算，Linux 上也测）。
//!
//! 为什么（2026-12-05）：门槛原来比两个中位数，同一个系统解码器两次运行相差 0.17 ms（1080p 5.60 对 5.77），
//! 门槛的余量（0.09 ms）在噪声之内，分不出好坏（CLAUDE.md：量尺先要分得出好坏）。改成：
//! - **成对比较**：同一次运行里每一帧两个解码器交替各解一遍，取每帧的差，看差的平均和标准误差；
//!   平均值加两倍标准误差仍小于 0 才算“不慢于”（显著地慢才失败）；
//! - **对记录的基线**：只在超过基线加两倍标准误差时失败，标准误差取自本次运行里的帧间波动。
//!
//! 不放宽门槛的数字，只是让噪声不再误判，真的变慢仍会被抓到。

/// 一组数的均值、样本标准差、均值的标准误差。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Summary {
    pub n: usize,
    pub mean: f64,
    pub sd: f64,
    /// 均值的标准误差（`sd / sqrt(n)`）。
    pub se: f64,
}

/// 样本均值和标准误差。少于 2 个数时标准误差是无穷大（什么都判不了，调用方当作“数据不够”）。
#[must_use]
pub fn summarize(v: &[f64]) -> Summary {
    let n = v.len();
    if n == 0 {
        return Summary {
            n,
            mean: 0.0,
            sd: f64::INFINITY,
            se: f64::INFINITY,
        };
    }
    #[allow(clippy::cast_precision_loss)]
    let nf = n as f64;
    let mean = v.iter().sum::<f64>() / nf;
    if n < 2 {
        return Summary {
            n,
            mean,
            sd: f64::INFINITY,
            se: f64::INFINITY,
        };
    }
    let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (nf - 1.0);
    let sd = var.sqrt();
    Summary {
        n,
        mean,
        sd,
        se: sd / nf.sqrt(),
    }
}

/// 成对的差（`ours[i] - base[i]`，按较短的对齐）的统计。
#[must_use]
pub fn paired(ours: &[f64], base: &[f64]) -> Summary {
    let diffs: Vec<f64> = ours.iter().zip(base).map(|(a, b)| a - b).collect();
    summarize(&diffs)
}

/// 显著地更慢：平均差大于 0，而且减去两倍标准误差之后仍大于 0（`mean - 2 se > 0` 才算慢）。
/// 注意方向：要求“不慢于”的门槛，失败条件是“显著地慢”，即 `mean - 2·se > 0`；
/// 噪声大时（`se` 大）不判慢，也不判快，由调用方看到数据不够时去加帧数。
#[must_use]
pub fn significantly_slower(diff: &Summary) -> bool {
    diff.mean - 2.0 * diff.se > 0.0
}

/// 中位数的标准误差（正态近似：`1.2533 · sd / sqrt(n)`），用于“p50 对记录的基线”。
#[must_use]
pub fn median_se(v: &[f64]) -> f64 {
    1.253_314 * summarize(v).se
}

/// 第 `p` 百分位（0–100，取下标 `p·(n-1)/100`，和 `hw_quality` 的 `quantile` 一样）。
#[must_use]
pub fn percentile(v: &[f64], p: usize) -> f64 {
    let mut v = v.to_vec();
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    v.get(p * (v.len() - 1) / 100).copied().unwrap_or(0.0)
}

/// 超过记录的基线：p50 大于 `baseline + 2·se`（`se` 是本次运行里 p50 的标准误差）才算慢。
#[must_use]
pub fn above_baseline(p50: f64, baseline: f64, se: f64) -> bool {
    p50 > baseline + 2.0 * se
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_of_known_numbers() {
        let s = summarize(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]);
        assert_eq!(s.n, 8);
        assert!((s.mean - 5.0).abs() < 1e-12);
        assert!((s.sd - 2.138_089_935).abs() < 1e-6);
        assert!((s.se - s.sd / 8f64.sqrt()).abs() < 1e-12);
        assert!(summarize(&[]).se.is_infinite());
        assert!(summarize(&[1.0]).se.is_infinite());
        assert!((summarize(&[1.0]).mean - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_real_slowdown_is_caught_and_noise_is_not() {
        // 每帧差：真的慢 0.5 ms，波动 ±0.3
        let slow: Vec<f64> = (0..100)
            .map(|i| 0.5 + 0.3 * f64::from(i % 5 - 2) / 2.0)
            .collect();
        assert!(significantly_slower(&summarize(&slow)));
        // 没有差别，只有同样的波动：不判慢
        let noise: Vec<f64> = (0..100).map(|i| 0.3 * f64::from(i % 5 - 2) / 2.0).collect();
        assert!(!significantly_slower(&summarize(&noise)));
        // 更快：不判慢
        let fast: Vec<f64> = noise.iter().map(|x| x - 0.8).collect();
        assert!(!significantly_slower(&summarize(&fast)));
        // 只有一对数据：没有标准误差，判不了，不判慢
        assert!(!significantly_slower(&summarize(&[5.0])));
    }

    #[test]
    fn pairing_removes_the_shared_noise() {
        // 两个解码器同时受同一个干扰（每帧共同的抖动很大），自己只差 0.1 ms
        let shared: Vec<f64> = (0..60).map(|i| 5.0 + f64::from(i % 7) * 2.0).collect();
        let base = shared.clone();
        let ours: Vec<f64> = shared.iter().map(|x| x + 0.1).collect();
        let d = paired(&ours, &base);
        assert!((d.mean - 0.1).abs() < 1e-9);
        assert!(d.sd < 1e-9, "成对之后共同的抖动没有了");
        // 差 0.1 且没有噪声：判慢（0.1 > 0），这是成对比较能分辨小差别的原因
        assert!(significantly_slower(&d));
        // 对齐按较短的
        assert_eq!(paired(&[1.0, 2.0, 3.0], &[1.0, 2.0]).n, 2);
    }

    #[test]
    fn baseline_check_uses_the_in_run_spread() {
        let v: Vec<f64> = (0..100).map(|i| 8.0 + f64::from(i % 10) * 0.1).collect();
        let p50 = percentile(&v, 50);
        let se = median_se(&v);
        assert!(se > 0.0 && se < 0.1);
        assert!(!above_baseline(p50, p50, se));
        assert!(!above_baseline(p50, p50 - se, se));
        assert!(above_baseline(p50, p50 - 3.0 * se, se));
        assert_eq!(percentile(&[], 50), 0.0);
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 0), 1.0);
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 100), 3.0);
    }
}
