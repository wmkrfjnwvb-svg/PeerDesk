//! 可选的单方向、有限时长串行链路。只给仿真网络层使用，控制器不持有本对象或容量轨迹。
//! 外层在入队前处理断连与随机丢包，在发完后添加传播延迟。两个方向各建一条。

use super::{
    Aqm, Bottleneck, BottleneckConfig, Capacity, LayerRng, QueueLimit, Trace, Verdict, NS,
};
use crate::path::rng::{layer, Dir};
use crate::{Error, Time};

#[cfg(test)]
mod tests;

/// 仿真网络据此安排送达事件或记账。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Serialization {
    /// 已发完，尚未加传播延迟。
    Done(Time),
    /// 等待开始发送的时长已超过本次入队上限。
    QueueDropped,
    /// 观察期内未发完。既不安排送达，也不假设已经丢失。
    Unfinished,
}

/// 将预先给定的容量变化编译成一条不重复的瓶颈轨迹。时间从仿真零点算起。
#[derive(Debug, Clone)]
pub struct FluidLink {
    queue: Bottleneck,
    rng: LayerRng,
    end: Time,
    last: Time,
}

impl FluidLink {
    /// `changes` 的每项为（生效时刻，bit/s），须从零时刻开始严格递增。
    /// 速率 0 表示这一段没有服务。最后一个速率只保持到观察期末 `end`。
    pub fn new(changes: &[(Time, u64)], end: Time) -> Result<Self, Error> {
        if end.micros().checked_mul(NS).is_none() || end == Time::ZERO {
            return Err(Error::InvalidArgument("观察时长必须为正且能用纳秒表示"));
        }
        let Some(&(Time::ZERO, _)) = changes.first() else {
            return Err(Error::InvalidArgument("容量轨迹必须从零时刻开始"));
        };
        let mut segments = Vec::new();
        let ends = changes.iter().skip(1).map(|&(t, _)| t).chain([end]);
        for (&(start, rate), until) in changes.iter().zip(ends) {
            if until <= start {
                return Err(Error::InvalidArgument("容量变化必须严格递增且早于观察期末"));
            }
            segments.push((until.since(start), rate));
        }
        // 非循环 Trace 走完后延续最后的速率。显式零速尾让跨界包停在未完成状态，
        // 也避免向不可表示的时刻推进。不会再用零速尾接收观察期外的新包。
        segments.push((0, 0));
        let cfg = BottleneckConfig {
            capacity: Capacity::Trace(Trace {
                segments,
                repeat: false,
            }),
            limit: QueueLimit::delay(0),
            aqm: Aqm::TailDrop,
        };
        Ok(Self {
            queue: Bottleneck::new(cfg, Time::ZERO),
            // Trace 与丢尾不抽随机数，不影响外层的任何随机流。
            rng: LayerRng::new(0, Dir::Forward, layer::BOTTLENECK),
            end,
            last: Time::ZERO,
        })
    }

    /// 按非递减时刻提交整个数据报的字节数。上限只约束排队等待，等于上限时可入队。
    pub fn arrive(
        &mut self,
        at: Time,
        bytes: u64,
        max_queue_us: u64,
    ) -> Result<Serialization, Error> {
        if at < self.last || at >= self.end || bytes == 0 {
            return Err(Error::InvalidArgument("入队时间倒退、越界或数据报为空"));
        }
        self.last = at;
        if self.queue.cursor_ns == u64::MAX {
            // 前一包已用尽剩余服务。只有观察期内已能确定超限的包才算丢尾。
            return Ok(if self.end.since(at) > max_queue_us {
                Serialization::QueueDropped
            } else {
                Serialization::Unfinished
            });
        }
        self.queue.cfg.limit = QueueLimit::delay(max_queue_us);
        Ok(match self.queue.arrive(&mut self.rng, at, bytes) {
            Verdict::TailDropped | Verdict::AqmDropped => Serialization::QueueDropped,
            Verdict::Departs { .. } if self.queue.cursor_ns == u64::MAX => {
                Serialization::Unfinished
            }
            // 只对外部事件向上取整，队列游标保留纳秒，避免提前交付或逐包积累整微秒偏差。
            Verdict::Departs { .. } => Serialization::Done(Time(self.queue.cursor_ns.div_ceil(NS))),
        })
    }
}
