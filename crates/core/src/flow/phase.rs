//! 连接阶段（设计 §4.6）：唯一管“刚连上”和换路。刚连上可以先糊后清，之后不行。空实现：一直是稳定。

use crate::time::Time;

/// 连接阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 刚连上：起步探测、首帧，有截止时间。
    Startup {
        /// 什么时候进的。
        since: Time,
    },
    /// 稳定。
    Steady,
    /// 换路中（中继 ↔ 直连），新路径重新起步。
    Migrating {
        /// 什么时候进的。
        since: Time,
    },
}

/// 空实现：一直是稳定。
#[derive(Debug, Default)]
pub struct ConnectionPhase;

impl ConnectionPhase {
    /// 现在的阶段。
    #[must_use]
    pub const fn phase(&self, _now: Time) -> Phase {
        Phase::Steady
    }
}
