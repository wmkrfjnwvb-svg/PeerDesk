//! 补包请求（WebRTC `NackRequester`）。空实现。

/// 空实现：不要补包。
#[derive(Debug, Default)]
pub struct NackRequester;

impl NackRequester {
    /// 收到一个包。
    pub fn on_packet(&mut self, _seq: u64) {}

    /// 要对方补的序号。
    #[must_use]
    pub const fn missing(&self) -> Vec<u64> {
        Vec::new()
    }
}
