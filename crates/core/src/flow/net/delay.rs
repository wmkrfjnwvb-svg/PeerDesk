//! 延迟检测（WebRTC `DelayBasedBwe`：`InterArrivalDelta`、`TrendlineEstimator`、`AimdRateControl`）。空实现。

use crate::flow::types::{Bps, PacketResult};
use crate::time::Time;

/// 延迟趋势的判断（WebRTC `BandwidthUsage`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    /// 正常。
    Normal,
    /// 过载：自己的流量在堆队。
    Over,
    /// 欠载：队列在排空。
    Under,
}

/// 排队是谁的（设计 §8.2）。只有自己的排队才降码率；别人的排队保持；抖动过滤掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueCause {
    /// 自己的流量堆的：延迟随自己发的量持续上升。
    Own,
    /// 别人的流量或路径变慢：抬高后持平，和自己发的量不相关。
    External,
    /// 抖动、Wi-Fi 省电：尖峰很快回落。
    Jitter,
}

/// 空实现：一直正常，没有估计。
#[derive(Debug, Default)]
pub struct DelayBasedBwe;

impl DelayBasedBwe {
    /// 一批反馈结果，带送达估计和探测结果。
    pub fn on_results(
        &mut self,
        _now: Time,
        _results: &[PacketResult],
        _acked: Option<Bps>,
        _probe: Option<Bps>,
    ) {
    }

    /// 延迟趋势。
    #[must_use]
    pub const fn usage(&self) -> Usage {
        Usage::Normal
    }

    /// 排队是谁的。
    #[must_use]
    pub const fn queue_cause(&self) -> QueueCause {
        QueueCause::Own
    }

    /// 按延迟算出的码率。
    #[must_use]
    pub const fn estimate(&self) -> Option<Bps> {
        None
    }
}
