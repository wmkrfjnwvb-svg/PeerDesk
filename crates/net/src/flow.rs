//! 画面、终端、文件三条连接之间的限速（F4，`docs/research/F4-flow-control.md`）。
//!
//! 现在只有测量：文件、终端连接上每 [`POLL`] 读一次 QUIC 的平滑往返（已经减掉对方报告的确认延迟），
//! 喂给排队估计（[`peerdesk_core::flow::QueueEstimate`]），每秒写一行日志。`scripts/flow-lab.sh`
//! 拿它和瓶颈里真实的排队对比，定延迟控制的目标值（量出来的抖动要明显小于目标）。

use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::flow::QueueEstimate;

use crate::node::Link;

/// 多久读一次往返。
pub const POLL: Duration = Duration::from_millis(5);

/// 多久写一行日志。
const REPORT_EVERY: Duration = Duration::from_secs(1);

/// 一秒里的样本（微秒）的汇总：中位、p95、最大。
fn spread(values: &mut [u64]) -> (u64, u64, u64) {
    values.sort_unstable();
    let at = |pct: usize| {
        let rank = values.len().saturating_mul(pct).div_ceil(100);
        values.get(rank.saturating_sub(1)).copied().unwrap_or(0)
    };
    (at(50), at(95), values.last().copied().unwrap_or(0))
}

/// 微秒写成带一位小数的毫秒。
fn ms(us: u64) -> String {
    format!("{}.{}", us / 1000, us % 1000 / 100)
}

/// 一秒的测量写成一行：哪条连接（`what`），原始的“往返 − 基准”和过滤后的排队估计，各自的中位、p95、最大（毫秒）。
fn report_line(what: &str, base_us: u64, raw: &mut [u64], filtered: &mut [u64]) -> String {
    let n = raw.len();
    let (r50, r95, rmax) = spread(raw);
    let (f50, f95, fmax) = spread(filtered);
    format!(
        "流控测量（{what}）：往返样本 {n} 个，基准 {} ms；往返−基准 中位 {} p95 {} 最大 {} ms；\
         排队估计 中位 {} p95 {} 最大 {} ms",
        ms(base_us),
        ms(r50),
        ms(r95),
        ms(rmax),
        ms(f50),
        ms(f95),
        ms(fmax)
    )
}

/// 一直测到连接结束（由调用方中止任务）。`what` 是这条连接做什么（日志里分开几条连接用）。
pub async fn watch(link: Arc<Link>, what: &'static str) {
    let mut estimate = QueueEstimate::new();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut next_report = tokio::time::Instant::now() + REPORT_EVERY;
    let (mut raw, mut filtered) = (Vec::new(), Vec::new());
    loop {
        tick.tick().await;
        let rtt = u64::try_from(link.rtt().as_micros()).unwrap_or(u64::MAX);
        estimate.add(link.now(), rtt);
        if let (Some(base), Some(queue)) = (estimate.base_us(), estimate.queue_us()) {
            raw.push(rtt.saturating_sub(base));
            filtered.push(queue);
        }
        if tokio::time::Instant::now() >= next_report {
            next_report += REPORT_EVERY;
            if let Some(base) = estimate.base_us() {
                crate::note!(info, "{}", report_line(what, base, &mut raw, &mut filtered));
            }
            raw.clear();
            filtered.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_is_summarised_in_tenths_of_ms() {
        let mut raw = vec![3_000, 1_000, 25_000, 2_000];
        let mut filtered = vec![1_000, 1_000, 1_500, 900];
        assert_eq!(
            report_line("文件", 40_250, &mut raw, &mut filtered),
            "流控测量（文件）：往返样本 4 个，基准 40.2 ms；往返−基准 中位 2.0 p95 25.0 最大 25.0 ms；\
             排队估计 中位 1.0 p95 1.5 最大 1.5 ms"
        );
        assert_eq!(spread(&mut []), (0, 0, 0));
    }
}
