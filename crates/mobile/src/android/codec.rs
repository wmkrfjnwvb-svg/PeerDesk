//! MediaCodec 解码到 Surface：系统硬件解码器，解完直接交给系统合成到屏幕，像素不经过我们（见 `R-android.md` 1.1）。
//!
//! - 打开：先试系统默认的 H.264 解码器（一般是硬件的），打不开再试系统自带的软件解码器（厂商付过专利许可）。
//!   每个解码器按 [`decoder_setup::options`] 从最激进的低延迟设置试起，`configure` 失败就退一档。
//! - 关键帧带着 SPS、PPS：用它打开解码器（`csd-0`、`csd-1`）；画面尺寸变了就重开。没打开前的增量帧不解（等关键帧）。
//! - 解一帧：送进输入缓冲，解完立刻取出来画到屏幕上（`render = true`），不等下一帧（见 [`crate::pump`]）。出错时关掉解码器、报错，
//!   控制端会请求关键帧，下一个关键帧重新打开。

use std::time::{Duration, Instant};

use ndk::media::media_codec::MediaCodec;
use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;
use peerdesk_core::error::Error;
use peerdesk_core::frame::Picture;
use peerdesk_core::screen::Screen;
use peerdesk_core::video::{Codec, FrameHeader, VideoDecoder};

use super::rawcodec::RawCodec;
use crate::decoder_setup::{self, codec_params, is_software, SOFTWARE_DECODERS, TRIES};
use crate::pump::Pump;
use crate::timing::PhoneTimer;

const MIME: &str = "video/avc";
/// 打开了的解码器。
struct Open {
    codec: RawCodec,
    name: String,
    size: (u16, u16),
    pump: Pump,
}

/// 系统解码器，画面直接画到 `window`（界面的 SurfaceView）。
pub struct SurfaceDecoder {
    window: NativeWindow,
    open: Option<Open>,
    /// 记每一帧在系统解码器里待了多久。
    timer: PhoneTimer,
    /// 打开失败的原因（日志和工具条用）。
    last_error: Option<String>,
}

impl std::fmt::Debug for SurfaceDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SurfaceDecoder")
            .field("decoder", &self.open.as_ref().map(|o| o.name.as_str()))
            .finish_non_exhaustive()
    }
}

impl SurfaceDecoder {
    /// 画到 `window` 上。解码器在第一个关键帧来时才打开。
    #[must_use]
    pub const fn new(window: NativeWindow, timer: PhoneTimer) -> Self {
        Self {
            window,
            open: None,
            timer,
            last_error: None,
        }
    }

    /// 打开一个解码器：先默认的，再系统软件解码器；每个按低延迟设置从多到少试。
    fn open(&self, size: (u16, u16), sps: &[u8], pps: &[u8]) -> Result<Open, String> {
        let default_name = MediaCodec::from_decoder_type(MIME).and_then(|c| c.name().ok());
        let names: Vec<String> = default_name
            .into_iter()
            .chain(SOFTWARE_DECODERS.iter().map(|n| (*n).to_owned()))
            .collect();
        let mut why = String::from("系统没有 H.264 解码器");
        for name in names {
            for attempt in 0..TRIES {
                let mut format = MediaFormat::new();
                format.set_str("mime", MIME);
                format.set_i32("width", i32::from(size.0));
                format.set_i32("height", i32::from(size.1));
                format.set_buffer("csd-0", sps);
                format.set_buffer("csd-1", pps);
                for (key, value) in decoder_setup::options(&name, attempt) {
                    format.set_i32(key, value);
                }
                let began = Instant::now();
                match RawCodec::open(&name, &format, &self.window, &self.timer) {
                    Ok(codec) => {
                        log::info!("视频解码：{name}（低延迟设置第 {attempt} 档）");
                        let kind = if is_software(&name) {
                            "software"
                        } else {
                            "hardware"
                        };
                        self.timer.decoder_opened(
                            &name,
                            kind,
                            attempt,
                            size,
                            Some(began.elapsed()),
                        );
                        return Ok(Open {
                            codec,
                            name,
                            size,
                            pump: Pump::new(self.timer.clone()),
                        });
                    }
                    Err(e) => why = format!("{name} 第 {attempt} 档打不开：{e}"),
                }
            }
        }
        Err(why)
    }

    /// 一次进出的结果换成画面；出错就关掉解码器，等关键帧重新打开。
    fn settle(
        &mut self,
        size: (u16, u16),
        shown: Result<u32, String>,
    ) -> Result<Option<Picture>, Error> {
        match shown {
            Ok(0) => Ok(None),
            Ok(_) => Ok(Some(Picture::Presented {
                width: size.0,
                height: size.1,
            })),
            Err(why) => {
                log::warn!("视频解码：{why}，关掉解码器，等关键帧重新打开");
                self.open = None;
                self.timer.decoder_failed(&why);
                self.last_error = Some(why);
                Err(Error::Inconsistent("系统解码器出错"))
            }
        }
    }
}

impl VideoDecoder for SurfaceDecoder {
    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        // 画面直接到屏幕上，没有像素可以交出去
        self.decode_picture(header, data).map(|_| None)
    }

    fn screen(&self) -> Option<&Screen> {
        None
    }

    fn decode_picture(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<Picture>, Error> {
        if header.codec != Codec::H264 {
            return Err(Error::InvalidArgument("手机端只解 H.264"));
        }
        let size = (header.width, header.height);
        if self.open.as_ref().is_none_or(|o| o.size != size) {
            if !header.key {
                // 还没打开（或者尺寸变了）：等关键帧
                return Ok(None);
            }
            let Some((sps, pps)) = codec_params(data) else {
                return Err(Error::Inconsistent("关键帧里没有 SPS、PPS"));
            };
            self.open = None;
            match self.open(size, &sps, &pps) {
                Ok(open) => {
                    self.open = Some(open);
                    self.last_error = None;
                }
                Err(why) => {
                    log::warn!("视频解码：{why}");
                    self.last_error = Some(why);
                    return Err(Error::Inconsistent("打不开系统的 H.264 解码器"));
                }
            }
        }
        let Some(open) = self.open.as_mut() else {
            return Ok(None);
        };
        let shown = open.pump.feed(&mut open.codec, data);
        self.settle(size, shown)
    }

    fn awaiting_output(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.pump.awaiting())
    }

    fn wait_output(&mut self, wait: Duration) -> Result<Option<Picture>, Error> {
        let Some(open) = self.open.as_mut() else {
            return Ok(None);
        };
        let size = open.size;
        let shown = open.pump.wait(&mut open.codec, wait);
        self.settle(size, shown)
    }

    fn backend(&self) -> String {
        match &self.open {
            Some(o) if is_software(&o.name) => format!("系统软件解码 {}", o.name),
            Some(o) => format!("硬件解码 {}", o.name),
            None => self.last_error.clone().map_or_else(
                || "系统解码器（还没打开）".to_owned(),
                |e| format!("解码器打不开：{e}"),
            ),
        }
    }
}
