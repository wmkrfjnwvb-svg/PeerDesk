//! 发送端的网络控制设施：到达报告（[`report`]）、探测组（[`probe`]）、应用受限的预算桶（[`alr`]）。
//!
//! 码率怎么定在 [`crate::framecc`]（frame-v1）：每个够大的帧、每组探测的到达报告就是一次测量。
//! 这里原来照 WebRTC GoogCC 做的网络控制器（延迟趋势、AIMD、丢包限制、探测控制）已经删了：
//! 产品只用 frame-v1，见 `docs/research/L-framework.md` 里的试验记录。

pub mod alr;
pub mod delivery;
pub mod probe;
pub mod report;
