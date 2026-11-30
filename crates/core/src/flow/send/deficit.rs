//! 不足信号（设计 §4.3）：唯一回答“现在是网络不够、CPU 不够还是都够，差多少”。适配只读它。空实现：都够。

use crate::flow::types::Bytes;

/// 不足信号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deficit {
    /// 都够。
    None,
    /// 网络不够：在 QP 上限下，这一帧比预算多出多少。
    Network {
        /// 差多少。
        shortfall: Bytes,
    },
    /// CPU 不够：编码耗时占帧间隔的比例（‰）。
    Cpu {
        /// 负载。
        load_permille: u16,
    },
}

/// 空实现：都够。
#[derive(Debug, Default)]
pub struct DeficitDetector;

impl DeficitDetector {
    /// 一帧编完：实际大小、预算、编码耗时、帧间隔。
    pub fn on_frame(&mut self, _size: Bytes, _cap: Bytes, _encode_us: u64, _interval_us: u64) {}

    /// 现在的不足信号。
    #[must_use]
    pub const fn current(&self) -> Deficit {
        Deficit::None
    }
}
