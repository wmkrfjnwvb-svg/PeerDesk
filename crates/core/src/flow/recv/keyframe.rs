//! 关键帧请求：解码失败就请求（WebRTC 的做法）。

/// 记下要不要请求关键帧。
#[derive(Debug, Default)]
pub struct KeyframeRequester {
    pending: bool,
}

impl KeyframeRequester {
    /// 解码失败。
    pub fn on_decode_error(&mut self) {
        self.pending = true;
    }

    /// 取走请求（只报一次）。
    pub fn take(&mut self) -> bool {
        std::mem::take(&mut self.pending)
    }
}
