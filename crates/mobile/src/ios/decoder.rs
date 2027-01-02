//! iOS uses AVFoundation's low latency sample buffer renderer. Convert Annex B once on the
//! decoder worker, and let the renderer consume the borrowed AVCC packet synchronously.
use peerdesk_core::error::Error;
use peerdesk_core::frame::Picture;
use peerdesk_core::screen::Screen;
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};
use std::sync::Arc;

use crate::timing::{DecoderInfo, PhoneTimer};

#[repr(C)]
pub(super) struct Packet {
    pub video: *const u8,
    pub video_len: usize,
    pub sps: *const u8,
    pub sps_len: usize,
    pub pps: *const u8,
    pub pps_len: usize,
    pub width: u16,
    pub height: u16,
    pub key: bool,
}

pub(super) type Present = extern "C" fn(usize, *const Packet) -> bool;
pub(super) type Release = extern "C" fn(usize);

pub(super) struct Output {
    pub context: usize,
    pub show: Present,
    pub release: Release,
}

impl Drop for Output {
    fn drop(&mut self) {
        (self.release)(self.context);
    }
}

pub(super) struct AppleDecoder {
    output: Arc<Output>,
    size: Option<(u16, u16)>,
    timer: PhoneTimer,
    /// 已经写过日志的尺寸。
    described: Option<(u16, u16)>,
}

impl AppleDecoder {
    pub fn new(output: Arc<Output>, timer: PhoneTimer) -> Self {
        Self {
            output,
            size: None,
            timer,
            described: None,
        }
    }
}

impl VideoDecoder for AppleDecoder {
    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        self.decode_picture(header, data).map(|_| None)
    }

    fn screen(&self) -> Option<&Screen> {
        None
    }

    fn backend(&self) -> String {
        "AVFoundation H.264".into()
    }

    fn decode_picture(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<Picture>, Error> {
        if header.codec != Codec::H264 {
            return Err(Error::InvalidArgument("iOS 仅支持 H.264"));
        }
        let size = (header.width, header.height);
        if !header.key && self.size != Some(size) {
            return Ok(None);
        }
        self.size = None;
        let (video, sps, pps) = peerdesk_media::annexb::to_avcc(data);
        let sps = sps.as_deref().unwrap_or_default();
        let pps = pps.as_deref().unwrap_or_default();
        if video.is_empty() || (header.key && (sps.is_empty() || pps.is_empty())) {
            return Err(Error::Inconsistent("H.264 帧缺少画面或解码参数"));
        }
        let packet = Packet {
            video: video.as_ptr(),
            video_len: video.len(),
            sps: sps.as_ptr(),
            sps_len: sps.len(),
            pps: pps.as_ptr(),
            pps_len: pps.len(),
            width: size.0,
            height: size.1,
            key: header.key,
        };
        if !(self.output.show)(self.output.context, &packet) {
            return Err(Error::Inconsistent("iOS 渲染队列不可用，需要新的关键帧"));
        }
        self.size = Some(size);
        if self.described != Some(size) {
            self.described = Some(size);
            self.timer.decoder_opened(&DecoderInfo {
                name: "AVSampleBufferDisplayLayer",
                kind: "avfoundation",
                attempt: 0,
                size,
                configure: None,
                backend: "system",
                why: "default",
            });
        }
        Ok(Some(Picture::Presented {
            width: size.0,
            height: size.1,
        }))
    }
}
