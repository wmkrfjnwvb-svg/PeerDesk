//! 发送端（WebRTC `VideoSendStream`、`VideoStreamEncoder`、`RtpVideoSender`、`PacingController`；加设计里远程桌面特有的位置）。
//!
//! | 子模块 | 对应 | 现在 |
//! |---|---|---|
//! | [`allocator`] | WebRTC `BitrateAllocator` | 目标码率全给视频 |
//! | [`content`] | 设计：内容状态 | 一律当作有变化 |
//! | [`deficit`] | 设计：不足信号 | 都够 |
//! | [`adaptation`] | WebRTC `VideoStreamAdapter`、`ResourceAdaptationProcessor`；设计：适配策略、降级表 | 只按用户设置限 |
//! | [`adjuster`] | WebRTC `EncoderBitrateAdjuster` | 透传 |
//! | [`encoder`] | WebRTC `VideoStreamEncoder` 定编码参数 | 固定 QP 上限，每帧上限 = 码率 ÷ 帧率 |
//! | [`drop`] | WebRTC 丢帧判断、`FrameDropper`；设计：放行 | 全放行 |
//! | [`fec`] | WebRTC `UlpfecGenerator` / `FlexfecSender` | 不加纠错 |
//! | [`history`] | WebRTC `RtpPacketHistory` | 要什么补什么 |
//! | [`pacer`] | WebRTC `PacingController`、`PrioritizedPacketQueue` | 先进先出，不控速 |
//!
//! 每一拍的顺序（不回头）：网络控制 → 码率分配 → 连接阶段、内容状态、不足信号 → 适配 → 码率校正 → 编码参数 → 丢帧判断。
//! 清晰度第一：放不下时不把 QP 升过上限，而是少发帧（由 [`drop`] 跳到最新帧）。延迟第二：不让旧帧排队。

pub mod adaptation;
pub mod adjuster;
pub mod allocator;
pub mod content;
pub mod deficit;
pub mod drop;
pub mod encoder;
pub mod fec;
pub mod history;
pub mod pacer;

use super::config::UserConstraints;
use super::net::{NetworkController, NetworkUpdate};
use super::phase::ConnectionPhase;
use super::types::Bytes;
use crate::time::Time;
use encoder::EncodeParams;

/// 发送端。
#[derive(Debug)]
pub struct SendSide<N> {
    /// 网络控制。
    pub net: N,
    phase: ConnectionPhase,
    allocator: allocator::BitrateAllocator,
    /// 内容状态。
    pub content: content::ContentAnalyzer,
    deficit: deficit::DeficitDetector,
    adaptation: adaptation::VideoStreamAdapter,
    adjuster: adjuster::EncoderBitrateAdjuster,
    encoder: encoder::EncoderSettings,
    drop: drop::FrameDropper,
    /// 纠错。
    pub fec: fec::FecGenerator,
    /// 重传用的发包记录。
    pub history: history::PacketHistory,
    /// 节奏器。
    pub pacer: pacer::Pacer,
}

impl<N: NetworkController> SendSide<N> {
    /// `fps` 是帧率上限，`qp_max` 是 QP 上限（占位，之后按量法定），`constraints` 是用户设置。
    pub fn new(net: N, fps: u32, qp_max: u8, constraints: UserConstraints) -> Self {
        Self {
            net,
            phase: ConnectionPhase,
            allocator: allocator::BitrateAllocator,
            content: content::ContentAnalyzer,
            deficit: deficit::DeficitDetector,
            adaptation: adaptation::VideoStreamAdapter::new(constraints),
            adjuster: adjuster::EncoderBitrateAdjuster,
            encoder: encoder::EncoderSettings::new(fps, qp_max),
            drop: drop::FrameDropper,
            fec: fec::FecGenerator,
            history: history::PacketHistory,
            pacer: pacer::Pacer::default(),
        }
    }

    /// 有新画面要发时调用一次。被拦时返回 `None`（这一帧不编）。
    pub fn tick(&mut self, now: Time, in_flight: Bytes) -> Option<EncodeParams> {
        let update: NetworkUpdate = self.net.update();
        let video = self.allocator.allocate(update.target());
        let restrictions = self.adaptation.restrictions(
            self.phase.phase(now),
            self.content.state(),
            self.deficit.current(),
        );
        let target = self.adjuster.adjust(video);
        let params = self.encoder.decide(target, restrictions);
        match self
            .drop
            .admit(now, &params, in_flight, update.congestion_window())
        {
            drop::Admit::Send => Some(params),
            drop::Admit::Skip => None,
        }
    }

    /// 一帧编完：实际大小、编码耗时（CPU）、用的 QP。
    pub fn on_encoded(&mut self, params: &EncodeParams, size: Bytes, encode_us: u64, qp: u8) {
        self.deficit.on_frame(
            size,
            params.frame_bytes_cap(),
            encode_us,
            params.frame_interval_us(),
        );
        self.adaptation.on_frame(encode_us, qp);
    }
}
