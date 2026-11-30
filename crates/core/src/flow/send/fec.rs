//! 前向纠错（WebRTC `UlpfecGenerator` / `FlexfecSender`）：加多少纠错。空实现。

/// 空实现：不加。
#[derive(Debug, Default)]
pub struct FecGenerator;

impl FecGenerator {
    /// 纠错比例（‰）。
    #[must_use]
    pub const fn protection_permille(&self) -> u16 {
        0
    }
}
