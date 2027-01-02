//! MediaCodec 解码到 Surface：系统硬件解码器，解完直接交给系统合成到屏幕，像素不经过我们（见 `R-android.md` 1.1）。
//!
//! 这里只有“怎么调系统”：两条路径（[`RawCodec`] 和 `ndk` 的封装）的创建、送帧、取帧。什么时候打开、按什么设置、
//! 新路径不行时怎么换，在 [`crate::backend`]；一解完就显示在 [`crate::pump`]。
#![allow(unsafe_code)]

use std::time::Duration;

use ndk::media::media_codec::{
    DequeuedInputBufferResult, DequeuedOutputBufferInfoResult, MediaCodec, MediaCodecDirection,
};
use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;

use super::rawcodec::RawCodec;
use crate::backend::{Backend, OpenError, Platform, Setup};
use crate::pump::SystemCodec;
use crate::timing::PhoneTimer;

const MIME: &str = "video/avc";

/// 系统解码器，画面直接画到 `window`（界面的 SurfaceView）。
pub struct MediaCodecs {
    window: NativeWindow,
    /// 上屏的时间记在这里。
    timer: PhoneTimer,
}

impl MediaCodecs {
    /// 画到 `window` 上。
    #[must_use]
    pub const fn new(window: NativeWindow, timer: PhoneTimer) -> Self {
        Self { window, timer }
    }
}

impl Platform for MediaCodecs {
    fn default_name(&self) -> Option<String> {
        MediaCodec::from_decoder_type(MIME).and_then(|c| c.name().ok())
    }

    fn open(
        &self,
        backend: Backend,
        setup: &Setup<'_>,
    ) -> Result<Box<dyn SystemCodec + Send>, OpenError> {
        let mut format = MediaFormat::new();
        format.set_str("mime", MIME);
        format.set_i32("width", i32::from(setup.size.0));
        format.set_i32("height", i32::from(setup.size.1));
        format.set_buffer("csd-0", setup.sps);
        format.set_buffer("csd-1", setup.pps);
        for (key, value) in setup.options {
            format.set_i32(key, *value);
        }
        Ok(match backend {
            Backend::Raw => Box::new(RawCodec::open(
                setup.name,
                &format,
                &self.window,
                &self.timer,
            )?),
            Backend::Compat => Box::new(CompatCodec::open(setup.name, &format, &self.window)?),
        })
    }
}

/// `ndk` 的封装：新路径出现之前一直用的调法，不报上屏时间。丢弃时停掉并释放。
struct CompatCodec(MediaCodec);

// SAFETY: `AMediaCodec` 没有线程亲和性要求；它整个归一个解码器所有、只在解码线程上用（DecodeWorker 独占），
// 从创建它的线程移交到解码线程是安全的。不实现 Sync：从不跨线程共享。
unsafe impl Send for CompatCodec {}

impl CompatCodec {
    fn open(name: &str, format: &MediaFormat, window: &NativeWindow) -> Result<Self, OpenError> {
        let error = |stage, detail| OpenError { stage, detail };
        let codec = MediaCodec::from_codec_name(name)
            .ok_or_else(|| error("create", "系统没有给".to_owned()))?;
        codec
            .configure(format, Some(window), MediaCodecDirection::Decoder)
            .map_err(|e| error("configure", format!("{e:?}")))?;
        codec
            .start()
            .map_err(|e| error("start", format!("{e:?}")))?;
        Ok(Self(codec))
    }
}

impl Drop for CompatCodec {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

impl SystemCodec for CompatCodec {
    fn submit(&mut self, data: &[u8], pts_us: u64, wait: Duration) -> Result<bool, String> {
        match self.0.dequeue_input_buffer(wait) {
            Ok(DequeuedInputBufferResult::Buffer(mut buffer)) => {
                let dst = buffer.buffer_mut();
                if dst.len() < data.len() {
                    return Err(format!(
                        "一帧 {} 字节，输入缓冲只有 {}",
                        data.len(),
                        dst.len()
                    ));
                }
                for (d, s) in dst.iter_mut().zip(data) {
                    d.write(*s);
                }
                self.0
                    .queue_input_buffer(buffer, 0, data.len(), pts_us, 0)
                    .map_err(|e| format!("送进解码器失败：{e:?}"))?;
                Ok(true)
            }
            Ok(DequeuedInputBufferResult::TryAgainLater) => Ok(false),
            Err(e) => Err(format!("取输入缓冲失败：{e:?}")),
        }
    }

    fn show_next(&mut self, wait: Duration) -> Result<Option<u64>, String> {
        loop {
            match self.0.dequeue_output_buffer(wait) {
                Ok(DequeuedOutputBufferInfoResult::Buffer(buffer)) => {
                    let pts = u64::try_from(buffer.info().presentation_time_us()).unwrap_or(0);
                    self.0
                        .release_output_buffer(buffer, true)
                        .map_err(|e| format!("画到屏幕失败：{e:?}"))?;
                    return Ok(Some(pts));
                }
                Ok(DequeuedOutputBufferInfoResult::TryAgainLater) => return Ok(None),
                Ok(
                    DequeuedOutputBufferInfoResult::OutputFormatChanged
                    | DequeuedOutputBufferInfoResult::OutputBuffersChanged,
                ) => {}
                Err(e) => return Err(format!("取解码结果失败：{e:?}")),
            }
        }
    }
}
