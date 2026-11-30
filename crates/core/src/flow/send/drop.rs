//! 丢帧判断（WebRTC `VideoStreamEncoder` 的丢帧判断和 `FrameDropper`）：这一帧现在编不编。
//!
//! 延迟第二：以后在这里做在途上限、关键帧没确认时拦帧、被拦时跳到最新一帧（不让旧帧排队）。空实现。

use super::encoder::EncodeParams;
use crate::flow::types::Bytes;
use crate::time::Time;

/// 结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admit {
    /// 编这一帧。
    Send,
    /// 这一帧不编（等下一帧，下一帧是最新的画面）。
    Skip,
}

/// 空实现：全放行。
#[derive(Debug, Default)]
pub struct FrameDropper;

impl FrameDropper {
    /// 这一帧编不编：在途字节、在途上限。
    pub fn admit(
        &mut self,
        _now: Time,
        _params: &EncodeParams,
        _in_flight: Bytes,
        _window: Option<Bytes>,
    ) -> Admit {
        Admit::Send
    }
}
