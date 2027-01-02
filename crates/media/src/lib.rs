//! PeerDesk 的视频编解码：实现 [`peerdesk_core::video`] 里的接口。
//!
//! 现在只有 H.264（OpenH264 软件编码，屏幕内容模式）。硬件编码（Media Foundation、VideoToolbox、
//! VA-API）和 AV1 以后加在这里，接口不变。
//!
//! 编码器听传输层的指挥：
//! - 每帧的字节预算换算成目标码率，码率变化超过一成才通知编码器（避免频繁调整）。
//! - 画面不变就不编；画面停下约 200 ms 后把最后一帧再编几次，只补残差，几帧之内补清晰
//!   （[`REFINE_FRAMES`]）。画面一直在变（打字、拖动）时不补：补了也马上被新内容盖掉，白费流量。
//! - 丢了帧：下一帧编关键帧。以后改为从长期参考帧恢复。

#[cfg(feature = "soft")]
use openh264::decoder::Decoder;
#[cfg(feature = "soft")]
use openh264::formats::YUVSource;

mod worker;
pub use worker::foreground_worker;
mod encode_log;
pub use encode_log::with_h264_encode_log;

pub mod annexb;
pub mod audio;
pub mod backend;
pub mod checkup;
pub mod clarity;
mod color;
pub mod content;
pub mod converge;
#[cfg(windows)]
mod d3d11dec;
#[cfg(windows)]
mod d3d_readback;
pub mod dec_surface;
mod direct_status;
pub use direct_status::{DirectState, DirectStatus};
#[cfg(any(windows, target_os = "linux"))]
pub mod dxva_h264;
pub mod fake;
pub mod fitted;
pub mod fitted_v2;
/// Linux 的显卡和 VA-API 能力（检测和给用户的说明）。
#[cfg(target_os = "linux")]
pub mod gpu;
pub mod gpu_quirks;
#[cfg(any(windows, target_os = "linux"))]
pub mod h264_dec;
pub mod hw_chain;
#[cfg(any(target_os = "macos", test))]
mod nv12_pool;
pub mod qp;
mod refine;
pub mod slice_qp;
#[cfg(feature = "soft")]
pub mod soft;
pub mod sps;
#[cfg(any(windows, test))]
mod stages;
pub mod stall;
#[cfg(any(windows, test))]
mod texture_gate;
#[cfg(target_os = "linux")]
mod va_libs;
#[cfg(target_os = "linux")]
mod vaapi;
#[cfg(target_os = "linux")]
mod vadl;
use backend::{EncoderBackend, Finished, FrameAsk, FrameInput, Rates, Submitted};
use peerdesk_core::error::Error;
#[cfg(feature = "soft")]
use peerdesk_core::frame::Picture;
use peerdesk_core::frame::{ContentDesc, Frame, GpuFrame, GpuHandle, LumaDesc, Nv12};
use peerdesk_core::policy::ContentPolicy;
use peerdesk_core::scale::encode_size;
use peerdesk_core::screen::Screen;
use peerdesk_core::time::Time;
#[cfg(feature = "soft")]
use peerdesk_core::video::VideoDecoder;
use peerdesk_core::video::{
    Codec, EncodeTiming, EncodedFrame, FrameHeader, InputPath, Pace, VideoEncoder,
};

/// 硬件编码器按原来的规则补清晰时（没标 [`HardwareEncoder::own_rate_control_needs_help`] 的，例如 VideoToolbox、VA-API），
/// 画面停下后最多再编几帧来补清晰。标了的按码流里的 QP 判断收敛（见 [`converge`]）；软件编码补到最小 QP（见 [`qp`]）。
pub const REFINE_FRAMES: u8 = 12;
/// 补清晰的一帧小于这么多字节，说明已经补不出什么了，提前停下（硬件编码器按原来的规则补时）。
const REFINE_DONE_BYTES: usize = 64;
/// 画面停了这么久（微秒）才开始补清晰：确认真的停了，免得打字的间隙也去补。
const REFINE_AFTER_US: u64 = 200_000;
use peerdesk_core::media::REFINE_STEP_US;
/// 逐帧给 QP 的硬件编码器：码流里读到的片 QP 和我们要的差这么多以内算照办了（有的编码器给 I、P 帧各加一点偏移）。
const HW_QP_TOLERANCE: u8 = 3;
/// 连续这么多帧对不上，就认为它不认逐帧 QP。
const HW_QP_MISS_LIMIT: u32 = 5;
/// 码率下限（比特每秒）。
const MIN_BPS: u64 = 64_000;
/// 硬件编码器运行中出错、改用软件编码之后，过这么久再试一次硬件。
/// 硬件出错多半是一时的（驱动忙、显卡在切换），整场会话都用软件编码代价太大（1080p 以上帧率、耗电都差一截）；
/// 但每次换编码器要出一个关键帧，不能试得太勤。RustDesk 是连续失败 3 次才停用硬件（`P-industry.md` 主题 2）。
#[cfg(feature = "soft")]
const HW_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
/// 一场会话里最多再试这么多次，还出错就一直用软件编码。
const HW_RETRY_MAX: u32 = 3;
/// 提前编的清晰帧最多在自己的线程上等这么久。真机（Intel Mac）新会话的第一帧连打开约 82 毫秒，慢的一次 471 毫秒；
/// 接收端总共只等 600 毫秒，再晚也用不上了。
const REHEARSAL_WAIT: std::time::Duration = std::time::Duration::from_millis(300);
/// 等的时候隔这么久问一次。
const REHEARSAL_POLL: std::time::Duration = std::time::Duration::from_millis(1);
/// 硬件编码器的码率不能低到放不下一帧：每个像素至少按这么多分之一字节算一帧的量（0.02 比特每像素，
/// 2880×1800 约 13 KB、1080p 约 5 KB），码控窗口（[`BIG_FRAME_US`]）里至少放得下这么多。
///
/// 为什么：硬件编码器的码控是硬上限，窗口里放不下就把整帧丢掉。2026-11-27 用户日志（Mac，2880×1800）：
/// 码率 344 kbps 时 100 ms 的窗口只有 4.3 KB，编码器每秒编 30–50 帧、出帧 0，画面停了 8 秒
/// （`docs/research/P-fps-bitrate.md` M2）。链路窄时该让的是帧率（帧大、发得慢，由发送端的在途上限和帧率调节管），
/// 不是“一帧也不出”。这个数是按日志里放不下、放得下的帧大小定的，真机上还要按分辨率核对。
const HW_FRAME_FLOOR_PIXELS_PER_BYTE: u64 = 400;
/// 码率上限的默认值。
pub const DEFAULT_MAX_BPS: u64 = 50_000_000;
/// 大帧规则默认的时限（微秒）：关键帧、大面积变化要在这么久里按目标码率发得完，发不完就粗编、之后补清晰
/// （照 Chromium 远程桌面 `ShouldDropQualityForLargeFrame`，它用一帧间隔）。办公策略的值（[`ContentPolicy::OFFICE`]）；
/// 硬件编码器的码控缓冲（VideoToolbox `DataRateLimits`、Media Foundation `AVEncCommonBufferSize`）也按它设。
///
/// 为什么 100 ms（2026-11 微软 8 条真实轨迹实测，经典估计器）：200 ms 正好压在“卡顿”的门限上，
/// 再加传输延迟就超过 200 ms，ms-09401 卡顿 7 次；50 ms 太粗，窄带上关键帧反复补；100 ms 时
/// 三条门槛轨迹最长等待 1519→457、1531→304、322→290 ms，首帧快 4–5 倍，卡顿也少了。
pub const BIG_FRAME_US: u64 = ContentPolicy::OFFICE.big_frame_us;

/// 刚连上的这些帧可以先糊后清楚（起步码率低、先出半分辨率；20–60 帧每秒时约 1–3 秒）；之后变化帧按
/// [`qp::WIDE_MAX_QP`] 限住。
const STARTUP_FRAMES: u32 = 60;
/// 码率到这么多才限 QP（宽带）：窄带上限住 QP 会让一帧要传很久，窄带的规则已经按微软轨迹量过、调过，不动。
const WIDE_BPS: u64 = 8_000_000;
/// 开了以后码率低于这个才关（滞回）：11-30 局域网日志里码率在 8 Mbps 上下来回，上限开关切了 38 次。
const WIDE_OFF_BPS: u64 = 5_000_000;
/// 大片变化的帧最多占线这么久（见 `H264Encoder::short_change`）。
const SHORT_CHANGE_US: u64 = 10_000;
/// 变化按细节算占画面的多少（千分比）以上才收紧。打字、滚动几行都在这以下。
const SHORT_CHANGE_AREA_PERMILLE: u64 = 30;
/// 收紧时 QP 最多抬到这里，再往上视频就看得出变糊了。
const SHORT_CHANGE_MAX_QP: u8 = 20;
/// 最小 QP：补清晰时能达到的画质上限。
const MIN_QP: u8 = qp::MIN_QP;
#[cfg(feature = "soft")]
fn codec_error(what: &'static str) -> impl Fn(openh264::Error) -> Error {
    move |_| Error::Inconsistent(what)
}

/// OpenH264 要求宽高都是偶数：奇数时补一行（列），复制边上的像素。
/// 用 `open` 打开的硬件编码器编 `frames`：一行结果（Windows；macOS 用 `vt::probe` 对比几种设置）。
#[cfg(feature = "soft")]
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn report_with(
    open: HardwareOpener,
    width: u32,
    height: u32,
    frames: &[Vec<u8>],
    decodes: &mut dyn FnMut(&[u8]) -> bool,
) -> Vec<String> {
    let mut enc = match open(width, height, 30, 4_000_000) {
        Ok(enc) => enc,
        Err(why) => return vec![format!("没有可用的硬件编码器：{why}")],
    };
    let name = enc.name().to_owned();
    let (mut keys, mut total, mut ok) = (0u32, 0u128, true);
    for (i, nv12) in frames.iter().enumerate() {
        let started = std::time::Instant::now();
        let (data, key) = match enc.encode(nv12, 4_000_000, i == 0) {
            Ok(done) => done.unwrap_or_default(),
            Err(why) => return vec![format!("{name}：第 {i} 帧编码失败：{why}")],
        };
        total += started.elapsed().as_micros();
        keys += u32::from(key);
        ok &= data.is_empty() || decodes(&data);
    }
    let n = u128::try_from(frames.len().max(1)).unwrap_or(1);
    vec![format!(
        "{name}：关键帧 {keys}/{}，编码平均 {} ms，软件解码 {}",
        frames.len(),
        total / n / 1000,
        if ok { "正常" } else { "失败" }
    )]
}

/// 画面转成 I420（宽高补成偶数）：（宽, 高, 亮度, 色度 U, 色度 V）。和编码器转换画面用的是同一套代码；
/// M2 的测量工具（`crates/e2e/examples/measure.rs`）用它，保证量的是产品喂给后端的那份数据。
#[must_use]
pub fn screen_to_i420(screen: &Screen) -> (usize, usize, Vec<u8>, Vec<u8>, Vec<u8>) {
    let (w, h, pixels) = even_pixels(screen);
    let (mut y, mut u, mut v) = (Vec::new(), Vec::new(), Vec::new());
    color::rgb_to_i420(&pixels, w, &mut y, &mut u, &mut v);
    (w, h, y, u, v)
}

/// 画面转成 NV12（宽高补成偶数）：（宽, 高, NV12）。`hw-check` 用它准备硬件编码器的输入。
#[must_use]
pub fn screen_to_nv12(screen: &Screen) -> (u32, u32, Vec<u8>) {
    let (w, h, y, u, v) = screen_to_i420(screen);
    let mut nv12 = Vec::new();
    color::i420_to_nv12(&y, &u, &v, &mut nv12);
    (
        u32::try_from(w).unwrap_or(0),
        u32::try_from(h).unwrap_or(0),
        nv12,
    )
}

/// 软件解码器解不解得了这一帧（Annex B）。
#[cfg(feature = "soft")]
fn soft_decodes(dec: Option<&mut H264Decoder>, width: u32, height: u32, data: &[u8]) -> bool {
    let header = FrameHeader {
        codec: Codec::H264,
        key: annexb::has_idr(data),
        width: u16::try_from(width).unwrap_or(u16::MAX),
        height: u16::try_from(height).unwrap_or(u16::MAX),
    };
    dec.is_some_and(|d| d.decode(&header, data).is_ok())
}

/// 硬件编码器体检：用本系统的硬件编码器（macOS 对比几种设置）编 `frames`（NV12，第一帧要求关键帧），
/// 每种设置一行结果。没有硬件编码器时说明原因。
#[cfg(feature = "soft")]
#[must_use]
pub fn hardware_report(width: u32, height: u32, frames: &[Vec<u8>]) -> Vec<String> {
    // 软件解码器能不能接上硬件编出的码流（接收端在 Linux 上用它）
    let mut soft = H264Decoder::new().ok();
    let mut decodes = |data: &[u8]| soft_decodes(soft.as_mut(), width, height, data);
    #[cfg(target_os = "macos")]
    {
        vt::probe(width, height, frames, &mut decodes)
    }
    #[cfg(not(target_os = "macos"))]
    {
        report_with(open_system_hardware, width, height, frames, &mut decodes)
    }
}

// 整帧转换只读 RGB。偶数尺寸可免去整屏复制。回环长尾仍需验证，暂时单独开启。
fn even_pixels(screen: &Screen) -> (usize, usize, std::borrow::Cow<'_, [u32]>) {
    let (w, h) = (usize::from(screen.width()), usize::from(screen.height()));
    let (ew, eh) = (w + w % 2, h + h % 2);
    if (ew, eh) == (w, h) {
        let pixels = if cfg!(feature = "borrow-rgb") {
            std::borrow::Cow::Borrowed(screen.pixels())
        } else {
            std::borrow::Cow::Owned(screen.pixels().to_vec())
        };
        return (w, h, pixels);
    }
    let src = screen.pixels();
    let mut out = Vec::with_capacity(ew * eh);
    for y in 0..eh {
        let row = src.get(y.min(h - 1) * w..).unwrap_or_default();
        let row = row.get(..w).unwrap_or_default();
        out.extend_from_slice(row);
        if ew > w {
            out.push(row.last().copied().unwrap_or(0));
        }
    }
    (ew, eh, std::borrow::Cow::Owned(out))
}

pub mod gl;
#[cfg(windows)]
mod mf;
#[cfg(target_os = "macos")]
mod vt;
#[cfg(all(test, not(target_os = "macos")))]
#[path = "vt/avcc.rs"]
mod vt_avcc;
#[cfg(all(test, not(target_os = "macos")))]
#[path = "vt/completion.rs"]
mod vt_completion;

mod hw_start;
mod output_wait;
pub use output_wait::CapturePressure;

#[cfg(target_os = "macos")]
impl HardwareEncoder for vt::VtEncoder {
    /// 真机日志见 [`H264Encoder::overshot_key`]。
    fn drops_over_budget(&self) -> bool {
        true
    }
    fn enable_wake(&mut self, wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> bool {
        self.set_output_wake(Some(wake));
        true
    }

    fn submission_ids(&self) -> (Option<u64>, Option<u64>) {
        (Some(self.submission_id()), self.output_id())
    }

    fn name(&self) -> &str {
        "VideoToolbox"
    }
    fn set_max_qp(&mut self, qp: Option<u8>) {
        vt::VtEncoder::set_max_qp(self, qp);
    }
    fn set_min_qp(&mut self, qp: Option<u8>) -> bool {
        vt::VtEncoder::set_min_qp(self, qp)
    }
    fn size(&self) -> (u32, u32) {
        vt::VtEncoder::size(self)
    }
    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        vt::VtEncoder::encode(self, nv12, bps, force_key)
    }
    fn accepts(&self, handle: &GpuHandle) -> bool {
        matches!(handle, GpuHandle::CvPixelBuffer(p) if !p.is_null())
    }
    fn encode_gpu(
        &mut self,
        frame: &dyn GpuFrame,
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        match frame.handle() {
            GpuHandle::CvPixelBuffer(image) => {
                vt::VtEncoder::encode_image(self, image, bps, force_key)
            }
            GpuHandle::D3d11Texture { .. } | GpuHandle::None => {
                Err("VideoToolbox 只认 CVPixelBuffer".into())
            }
        }
    }
    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        vt::VtEncoder::poll(self)
    }
    fn drain(&mut self) -> Result<(), String> {
        vt::VtEncoder::complete(self)
    }
}

/// 硬件解码器出错的两类（决定调用方怎么办，见 `docs/research/P-win-d3d11-decoder.md` 的状态表）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HwError {
    /// 码流的问题（丢帧、参考帧断了、刚换了解码器）：解码器还好，请求关键帧、等关键帧，不换解码器。
    Stream(String),
    /// 这个解码器用不了（设备丢了、连续多帧解不出来、码流用了它不支持的特性）：换下一级，最后是软解。
    Hardware(String),
}

impl std::fmt::Display for HwError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stream(why) => write!(f, "码流问题：{why}"),
            Self::Hardware(why) => write!(f, "硬件故障：{why}"),
        }
    }
}

/// 硬件解码器（系统胶水实现，例如 macOS 的 VideoToolbox）。输入 Annex B 码流。
pub trait HardwareDecoder: Send + std::fmt::Debug {
    /// 名称（日志、详情面板用）。
    fn name(&self) -> &str;
    /// 解一帧，返回（宽, 高, `0x00RRGGBB` 像素）；还没收到关键帧时返回 `None`。
    ///
    /// # Errors
    /// 解码出错：调用方改用软件解码。
    fn decode(&mut self, data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String>;

    /// 解一帧，交出 NV12（解码器本来就出 NV12：只拷贝，不在 CPU 上转颜色，界面在显卡上转）。
    /// 返回 `Ok(None)` 的情况同 [`Self::decode`]。默认不支持（交 RGB 的解码器，例如 macOS 默认让系统转成 BGRA）。
    ///
    /// # Errors
    /// 不支持，或解码出错。
    fn decode_nv12(&mut self, _data: &[u8]) -> Result<Option<Nv12>, String> {
        Err("这个解码器不出 NV12".into())
    }

    /// 同 [`Self::decode_nv12`]，但把出错分成码流问题和硬件故障（[`HwError`]）。默认：出错都算硬件故障
    /// （不会分的解码器照旧整个换掉）；能分的（Windows 的 D3D11 解码器）覆盖它。
    ///
    /// # Errors
    /// [`HwError::Stream`]：请求关键帧；[`HwError::Hardware`]：换解码器。
    fn decode_nv12_classified(&mut self, data: &[u8]) -> Result<Option<Nv12>, HwError> {
        self.decode_nv12(data).map_err(HwError::Hardware)
    }

    /// 显示管线可共享只读画面，让解码器在界面释放后复用像素缓冲。
    ///
    /// # Errors
    /// 同 [`Self::decode_nv12_classified`]。
    fn decode_nv12_shared(&mut self, data: &[u8]) -> Result<Option<std::sync::Arc<Nv12>>, HwError> {
        self.decode_nv12_classified(data)
            .map(|frame| frame.map(std::sync::Arc::new))
    }

    /// 显示用解码。允许返回能直接取样的 NV12 表面，其他后端仍交出内存画面。
    ///
    /// # Errors
    /// 同 [`Self::decode_nv12_shared`]。
    #[cfg(feature = "soft")]
    fn decode_display(
        &mut self,
        data: &[u8],
        _size: (u16, u16),
    ) -> Result<Option<Picture>, HwError> {
        self.decode_nv12_shared(data).map(|p| p.map(Picture::Nv12))
    }

    /// 能用 [`Self::decode_nv12`]。
    fn gives_nv12(&self) -> bool {
        false
    }
}

#[cfg(target_os = "macos")]
impl HardwareDecoder for vt::VtDecoder {
    fn name(&self) -> &str {
        "VideoToolbox"
    }
    fn decode(&mut self, data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
        vt::VtDecoder::decode(self, data)
    }
    // 出 NV12 时（默认；PEERDESK_VT_NV12=0 退回 BGRA，见 docs/research/M-mac-decode.md）走和 Windows 一样的显卡显示
    fn decode_nv12(&mut self, data: &[u8]) -> Result<Option<Nv12>, String> {
        vt::VtDecoder::decode_nv12(self, data)
    }
    fn decode_nv12_shared(&mut self, data: &[u8]) -> Result<Option<std::sync::Arc<Nv12>>, HwError> {
        vt::VtDecoder::decode_nv12_shared(self, data).map_err(HwError::Hardware)
    }
    #[cfg(feature = "soft")]
    fn decode_display(
        &mut self,
        data: &[u8],
        size: (u16, u16),
    ) -> Result<Option<Picture>, HwError> {
        self.display_picture(data, size).map_err(HwError::Hardware)
    }
    fn gives_nv12(&self) -> bool {
        vt::VtDecoder::gives_nv12(self)
    }
}

#[cfg(windows)]
impl HardwareDecoder for mf::MfDecoder {
    fn name(&self) -> &str {
        mf::MfDecoder::name(self)
    }
    fn decode(&mut self, data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
        mf::MfDecoder::decode(self, data)
    }
    fn decode_nv12(&mut self, data: &[u8]) -> Result<Option<Nv12>, String> {
        mf::MfDecoder::decode_nv12(self, data)
    }
    fn gives_nv12(&self) -> bool {
        true
    }
}

#[cfg(windows)]
impl HardwareDecoder for d3d11dec::D3d11Decoder {
    fn name(&self) -> &str {
        d3d11dec::D3d11Decoder::name(self)
    }
    fn decode(&mut self, data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
        d3d11dec::D3d11Decoder::decode(self, data)
    }
    fn decode_nv12(&mut self, data: &[u8]) -> Result<Option<Nv12>, String> {
        d3d11dec::D3d11Decoder::decode_nv12(self, data)
    }
    fn decode_nv12_classified(&mut self, data: &[u8]) -> Result<Option<Nv12>, HwError> {
        d3d11dec::D3d11Decoder::decode_classified(self, data)
    }
    #[cfg(feature = "soft")]
    fn decode_display(
        &mut self,
        data: &[u8],
        size: (u16, u16),
    ) -> Result<Option<Picture>, HwError> {
        self.display_picture(data, size)
    }
    fn gives_nv12(&self) -> bool {
        true
    }
}

/// 我们自己的 D3D11 解码器，带降级链（D3D11 → Media Foundation），不看 `PEERDESK_D3D11_DECODE`
/// （办公室的注入测试 `hw_quality` 用它走和产品一样的路）。
///
/// # Errors
/// D3D11 解码器打不开（原因里写明）。
#[cfg(windows)]
pub fn open_d3d11_hardware_decoder() -> Result<Box<dyn HardwareDecoder>, String> {
    let status = DirectStatus::default();
    status.request(None);
    d3d11_chain(status)
}

#[cfg(windows)]
fn d3d11_chain(status: DirectStatus) -> Result<Box<dyn HardwareDecoder>, String> {
    let first = d3d11dec::D3d11Decoder::open()?;
    #[cfg(feature = "soft")]
    let first = first.with_direct(status.clone());
    Ok(Box::new(hw_chain::HardwareChain::new(
        Box::new(first),
        Box::new(move || {
            status.fallback("D3D11 硬件解码故障，切换备用解码器");
            mf::MfDecoder::open().map(|m| -> Box<dyn HardwareDecoder> { Box::new(m) })
        }),
    )))
}

#[cfg(windows)]
fn windows_decoder(status: DirectStatus) -> Result<Box<dyn HardwareDecoder>, String> {
    // D3D11 → Media Foundation → OpenH264（最后一级由 AutoH264Decoder 接手）。
    if dec_surface::d3d11_decode_enabled(std::env::var("PEERDESK_D3D11_DECODE").ok().as_deref()) {
        match d3d11_chain(status.clone()) {
            Ok(d) => return Ok(d),
            Err(why) => {
                status.fallback(&why);
                log::warn!("D3D11 硬件解码打不开，改用系统解码器（Media Foundation）：{why}");
            }
        }
    } else {
        status.fallback("已用 PEERDESK_D3D11_DECODE=0 关掉 D3D11 硬解");
    }
    Ok(Box::new(mf::MfDecoder::open()?))
}

/// 本系统的硬件解码器。`PEERDESK_HW=0` 关掉。
///
/// # Errors
/// 被关掉，或者这个系统还没接硬件解码。
pub fn open_system_hardware_decoder() -> Result<Box<dyn HardwareDecoder>, String> {
    if hardware_disabled(std::env::var_os("PEERDESK_HW").as_deref()) {
        return Err("已用 PEERDESK_HW=0 关掉".into());
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(vt::VtDecoder::new()))
    }
    #[cfg(windows)]
    {
        let status = DirectStatus::default();
        status.request(None);
        windows_decoder(status)
    }
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(vaapi::VaapiDecoder::open()?))
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Err("这个系统还没接硬件解码".into())
    }
}

/// H.264 解码：有硬件解码器就用（macOS），出错时改用 OpenH264 并且不再换回。
#[cfg(feature = "soft")]
pub struct AutoH264Decoder {
    hw: Option<Box<dyn HardwareDecoder>>,
    soft: H264Decoder,
    /// 硬件解出的最近一幅画面。
    screen: Option<Screen>,
}

#[cfg(feature = "soft")]
impl std::fmt::Debug for AutoH264Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutoH264Decoder")
            .field("hw", &self.hw)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "soft")]
impl AutoH264Decoder {
    /// 用本系统的硬件解码器（没有就只用软件）。
    ///
    /// # Errors
    /// OpenH264 解码器创建失败。
    pub fn new() -> Result<Self, Error> {
        Self::with_hardware(open_system_hardware_decoder().ok())
    }

    /// 桌面 GL 窗口专用。其他调用方、体检和无窗口模式仍取得内存画面。
    ///
    /// # Errors
    /// 软件解码器创建失败。
    pub fn for_display() -> Result<Self, Error> {
        Self::for_display_with_direct(None, DirectStatus::default())
    }

    /// 为本次连接选择 Windows 直显。None 沿用环境默认值，显式开关仅覆盖本次会话。
    /// 硬解关闭和驱动降级优先于直显请求。其他平台保持原来的显示路径。
    ///
    /// # Errors
    /// 软件解码器创建失败。
    pub fn for_display_with_direct(
        direct: Option<bool>,
        status: DirectStatus,
    ) -> Result<Self, Error> {
        #[cfg(windows)]
        {
            status.request(direct);
            if hardware_disabled(std::env::var_os("PEERDESK_HW").as_deref()) {
                status.fallback("已用 PEERDESK_HW=0 关掉硬件解码");
                return Self::with_hardware(None);
            }
            Self::with_hardware(windows_decoder(status).ok())
        }
        #[cfg(not(windows))]
        {
            let _ = (direct, status);
            #[cfg(target_os = "macos")]
            if !hardware_disabled(std::env::var_os("PEERDESK_HW").as_deref()) {
                return Self::with_hardware(Some(Box::new(vt::VtDecoder::for_display())));
            }
            Self::new()
        }
    }

    /// 指定硬件解码器（测试用假的）。
    ///
    /// # Errors
    /// OpenH264 解码器创建失败。
    pub fn with_hardware(hw: Option<Box<dyn HardwareDecoder>>) -> Result<Self, Error> {
        if let Some(h) = &hw {
            log::info!("视频解码：{}", decoder_label(h.name()));
        }
        Ok(Self {
            hw,
            soft: H264Decoder::new()?,
            screen: None,
        })
    }
}

#[cfg(feature = "soft")]
impl VideoDecoder for AutoH264Decoder {
    fn prepare_output(&mut self) {
        if self.hw.is_none() {
            self.soft.prepare_output();
        }
    }

    fn synchronous_pixels(&self) -> bool {
        self.hw.is_none()
    }

    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        if let Some(hw) = self.hw.as_mut() {
            match hw.decode(data) {
                Ok(None) => return Ok(None),
                Ok(Some((w, h, pixels))) => {
                    let (hw_w, hh) = (usize::from(header.width), usize::from(header.height));
                    if w < hw_w || h < hh {
                        return Err(Error::Inconsistent("解出的画面比帧头说的小"));
                    }
                    // 硬件按 16 对齐时多出的边裁掉
                    let mut cropped = Vec::with_capacity(hw_w * hh);
                    for y in 0..hh {
                        cropped
                            .extend_from_slice(pixels.get(y * w..y * w + hw_w).unwrap_or_default());
                    }
                    self.screen = Some(Screen::from_pixels(header.width, header.height, cropped)?);
                    return Ok(self.screen.as_ref());
                }
                Err(why) => {
                    log::warn!("硬件解码失败，改用软件解码（OpenH264）：{why}");
                    self.hw = None;
                    self.screen = None;
                }
            }
        }
        self.soft.decode(header, data)
    }

    fn screen(&self) -> Option<&Screen> {
        self.screen.as_ref().or_else(|| self.soft.screen())
    }

    fn decode_picture(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<Picture>, Error> {
        if let Some(hw) = self.hw.as_mut().filter(|h| h.gives_nv12()) {
            let (w, h) = (header.width & !1, header.height & !1);
            match hw.decode_display(data, (w, h)) {
                Ok(None) => return Ok(None),
                Err(HwError::Stream(why)) => {
                    // 码流的问题：留着硬件解码器，让接收端请求关键帧（解码出错就是这个信号）
                    log::info!("硬件解码：{why}；请求关键帧");
                    return Err(Error::Inconsistent("硬件解码器丢了参考帧，等关键帧"));
                }
                Ok(Some(p @ Picture::Gpu(_))) => {
                    if p.size() != (w, h) {
                        return Err(Error::Inconsistent("显卡画面尺寸与帧头不符"));
                    }
                    return Ok(Some(p));
                }
                Ok(Some(Picture::Rgb(_) | Picture::Presented { .. } | Picture::Described(_))) => {
                    return Err(Error::Inconsistent("硬解码器没有返回 NV12 画面"));
                }
                Ok(Some(Picture::Nv12(nv12))) => {
                    if nv12.width() < w || nv12.height() < h {
                        return Err(Error::Inconsistent("解出的画面比帧头说的小"));
                    }
                    // 硬件按 16 对齐时多出的边裁掉（只拷贝）
                    let nv12 = if (nv12.width(), nv12.height()) == (w, h) {
                        nv12
                    } else {
                        let (y, uv) = nv12.planes();
                        let pitch = usize::from(nv12.width());
                        std::sync::Arc::new(Nv12::from_planes(w, h, y, pitch, uv, pitch)?)
                    };
                    return Ok(Some(Picture::Nv12(nv12)));
                }
                Err(HwError::Hardware(why)) => {
                    log::warn!("硬件解码失败，改用软件解码（OpenH264）：{why}");
                    self.hw = None;
                    self.screen = None;
                }
            }
        }
        if self.hw.is_some() {
            // 出 RGB 的硬件解码器（macOS）
            return Ok(self
                .decode(header, data)?
                .map(|s| Picture::Rgb(std::sync::Arc::new(s.clone()))));
        }
        self.soft.decode_picture(header, data)
    }

    fn backend(&self) -> String {
        self.hw
            .as_ref()
            .map_or_else(|| "软件 OpenH264".to_owned(), |h| decoder_label(h.name()))
    }
}

/// 系统解码器的显示名：在 CPU 上解的（例如没有显卡解码时的 Media Foundation）不能叫“硬件”。
#[cfg(feature = "soft")]
fn decoder_label(name: &str) -> String {
    if name.contains("CPU") {
        format!("系统 {name}")
    } else {
        format!("硬件 {name}")
    }
}

/// 显卡画面怎么交给硬件编码器（[`HardwareEncoder::gpu_input`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuInput {
    /// 系统句柄原样交给编码器（VideoToolbox 收采集交来的 CVPixelBuffer）。
    AsIs,
    /// 在显卡上把采集的纹理拷进编码器自己的纹理再交（Media Foundation：采集和编码器各用各的 D3D11 设备）。
    GpuCopy,
    /// 读回内存再交，后面是原因（调用方写一次日志）。
    Readback(String),
}

/// Media Foundation 编码器能不能在显卡上直接取这一帧（拷进它自己的纹理），不能时为什么。
///
/// - `encoder_luid`：交给编码器的 D3D11 设备在哪块显卡上（编码器打开时没给设备为 `None`，只收内存里的画面）；
/// - `off`：现在不在显卡上直接交的原因（之前失败过、还没到再试的时间，或者已经关掉；见 [`texture_gate`]）。
///
/// 只有采集的纹理和编码器的设备在**同一块显卡**上（LUID 相同）才行：共享纹理不能跨显卡打开，跨显卡只能经过内存。
/// 依据：Chrome 的 Media Foundation 编码器同样先比较 LUID（`media_foundation_video_encode_accelerator_win.cc`
/// 的 `IsMatchingDevice`、`MFT_ENUM_ADAPTER_LUID`），对不上就走“读回内存再交”。
#[cfg(any(windows, test))]
fn texture_input(encoder_luid: Option<u64>, off: Option<&str>, handle: &GpuHandle) -> GpuInput {
    let readback = GpuInput::Readback;
    let GpuHandle::D3d11Texture {
        adapter_luid,
        shared,
        ..
    } = *handle
    else {
        return readback("采集交来的不是 D3D11 纹理".to_owned());
    };
    let Some(encoder) = encoder_luid else {
        return readback("编码器打开时没有用显卡设备（只收内存里的画面）".to_owned());
    };
    if let Some(why) = off {
        return readback(why.to_owned());
    }
    if adapter_luid == 0 {
        return readback("不知道采集在哪块显卡上（读不到显卡的 LUID）".to_owned());
    }
    if adapter_luid != encoder {
        return readback(format!(
            "采集和编码器不在同一块显卡上（采集 LUID {adapter_luid:#x}，编码器 {encoder:#x}）"
        ));
    }
    if shared.is_null() {
        return readback("采集的纹理没有共享句柄（建不了共享纹理，原因见采集的日志）".to_owned());
    }
    GpuInput::GpuCopy
}

/// 硬件编码器（系统胶水实现，例如 Windows 的 Media Foundation）。输入 NV12，输出 H.264 Annex B。
pub trait HardwareEncoder: Send + std::fmt::Debug {
    /// 支持时切到非阻塞提交。结果就绪时唤醒编码线程，取帧仍按提交顺序。
    fn enable_wake(&mut self, _wake: std::sync::Arc<dyn Fn() + Send + Sync>) -> bool {
        false
    }
    /// 支持回调关联的硬件返回最近提交及实际取出的编号。
    fn submission_ids(&self) -> (Option<u64>, Option<u64>) {
        (None, None)
    }

    /// 名称（日志用），例如“NVIDIA H.264 Encoder MFT”。
    fn name(&self) -> &str;
    /// 用自己码控的编码器：每帧 QP 上限（`None` 不限，见 [`qp::QpControl::set_cap`]）。不支持的编码器忽略。
    fn set_max_qp(&mut self, _qp: Option<u8>) {}
    /// 用自己码控的编码器：每帧最低 QP（`None` 不限），码率给得再多也不编得更细。返回设上没有。
    fn set_min_qp(&mut self, _qp: Option<u8>) -> bool {
        false
    }
    /// 打开时的尺寸。
    fn size(&self) -> (u32, u32);
    /// 交一帧，取回一个编好的帧（码流和是否关键帧）。异步的编码器（VideoToolbox）可能攒着帧：
    /// 取回的可以是之前交的帧；还没编好时为 `None`，之后用 [`Self::poll`] 取。
    /// 码流为空表示编码器丢了这一帧。
    ///
    /// # Errors
    /// 编码器出错：调用方改用软件编码。
    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String>;

    /// 取走一个之前交的、现在编好了的帧（同步的编码器没有，总是 `None`）。
    ///
    /// # Errors
    /// 编码器出错。
    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        Ok(None)
    }

    /// 画面停下后让编码器交出攒着的帧，之后用 [`Self::poll`] 取。
    ///
    /// # Errors
    /// 编码器出错。
    fn drain(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// 认得这个显卡句柄：能不拷贝、直接编系统交来的显卡画面（见 [`Self::encode_gpu`]）。
    fn accepts(&self, _handle: &GpuHandle) -> bool {
        false
    }

    /// 这一帧显卡画面怎么交给这个编码器（见 [`GpuInput`]）。默认看 [`Self::accepts`]：认得就原样交，认不得读回。
    fn gpu_input(&self, handle: &GpuHandle) -> GpuInput {
        if self.accepts(handle) {
            GpuInput::AsIs
        } else {
            GpuInput::Readback(format!("{} 认不得这种显卡画面", self.name()))
        }
    }

    /// 直接编一帧显卡画面（只在 [`Self::gpu_input`] 不是读回时调用），结果和 [`Self::encode`] 一样。
    ///
    /// 在显卡上准备画面失败、但编码器本身没坏时（例如打不开共享纹理），编码器记下原因、之后 [`Self::gpu_input`]
    /// 改为读回，这次报错：调用方看到 `gpu_input` 变了，这一帧改为读回再交。
    ///
    /// # Errors
    /// 编码器出错（调用方改用软件编码），或者上面说的准备画面失败。
    fn encode_gpu(
        &mut self,
        _frame: &dyn GpuFrame,
        _bps: u64,
        _force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        Err("这个硬件编码器不能直接用显卡画面".into())
    }

    /// 取走上一次 [`Self::encode_gpu`] 在显卡上准备画面（拷进编码器的纹理）用的时间：（总共, 其中等别的设备放开纹理的锁），
    /// 微秒。原样交、不用准备的编码器为 0（默认）。准备失败时也报，调用方照样记进统计。
    fn take_input_timing(&mut self) -> (u64, u64) {
        (0, 0)
    }

    /// 上一次 [`Self::encode`] 交的这一帧编码器没收（例如 Media Foundation 的 `MF_E_NOTACCEPTING`）：
    /// 这一帧不会有输出，它带的关键帧要求也没有送到，调用方下一帧重新要求。
    fn last_rejected(&self) -> bool {
        false
    }

    /// 这个编码器的码控关掉了、由调用方逐帧给 QP（Media Foundation 的质量模式）：返回它能用的最小 QP。
    /// 用编码器自己的码控时为 `None`（默认）。
    fn qp_floor(&self) -> Option<u8> {
        None
    }

    /// 下一帧用的 QP（只在 [`Self::qp_floor`] 有值时调用）。
    fn set_qp(&mut self, _qp: u8) {}

    /// 码流里读到的 QP 和要的一直对不上：这个编码器不认逐帧 QP。之后再打开时不用这种模式（调用方接着会重开）。
    fn give_up_qp(&mut self) {}

    /// 打开时的说明（认哪些属性、实际用的码控模式），写进日志。
    fn describe(&self) -> Vec<String> {
        Vec::new()
    }

    /// 取走“设属性失败”的次数（从上次取之后算）。失败不影响编码，但说明我们要的码率、QP 没送到。
    fn take_set_failures(&mut self) -> u32 {
        0
    }

    /// 码控放不下就把整帧丢掉、不是编得更粗（VideoToolbox 低延迟码控）。首个关键帧远超码率时，
    /// 后面几帧都会被丢，要马上抬码率下限（见 [`H264Encoder::overshot_key`]）。
    fn drops_over_budget(&self) -> bool {
        false
    }

    /// 这个编码器自己管码控时要我们帮着管：补清晰按码流里的 QP 判断收敛（[`converge::RefineMonitor`]），
    /// 补清晰的帧用不满预算就临时抬码率（[`converge::RefineBoost`]），不跟着码率走就按现在的码率重开（[`converge::RateFollow`]）。
    ///
    /// 只有 Media Foundation 是 `true`。证据（`docs/research/H-hw-encoder-quality.md` 第 4、10、11 节，2026-11-29 Quick Sync 实测）：
    /// 运行中改码率对它不起作用，14 场会话里编码器一直按打开时的码率编（打开时码率够的 7 场，平均帧大小是打开时每帧预算的
    /// 0.95–0.99 倍）；补 12 帧就停时 96% 的情况最后一帧还有 1 KB 以上的残差，画面没补清晰就不发了。微软的软件 MFT 也一样
    /// （属性都报运行中不可改）。
    ///
    /// 默认 `false`（VideoToolbox、VA-API）：留在原来的规则——补 [`REFINE_FRAMES`] 帧、一帧小于 64 字节就停，不抬码率、
    /// 不因为不跟码率重开。macOS 上产品负责人看过画面是好的，原来的规则是证明过的；这两种编码器单独量过之前不换。
    /// 码流里的 QP、填充数据照样读、照样写日志（只是诊断，不影响怎么编），给以后量它们用。
    fn own_rate_control_needs_help(&self) -> bool {
        false
    }
}

#[cfg(windows)]
impl HardwareEncoder for mf::MfEncoder {
    fn name(&self) -> &str {
        mf::MfEncoder::name(self)
    }
    fn size(&self) -> (u32, u32) {
        mf::MfEncoder::size(self)
    }
    fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        mf::MfEncoder::encode(self, nv12, bps, force_key)
    }
    fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        mf::MfEncoder::poll(self)
    }
    fn drain(&mut self) -> Result<(), String> {
        mf::MfEncoder::drain(self)
    }
    fn last_rejected(&self) -> bool {
        mf::MfEncoder::last_rejected(self)
    }
    fn qp_floor(&self) -> Option<u8> {
        mf::MfEncoder::qp_floor(self)
    }
    fn set_qp(&mut self, qp: u8) {
        mf::MfEncoder::set_qp(self, qp);
    }
    fn give_up_qp(&mut self) {
        mf::MfEncoder::give_up_qp();
    }
    fn describe(&self) -> Vec<String> {
        mf::MfEncoder::describe(self)
    }
    fn take_set_failures(&mut self) -> u32 {
        mf::MfEncoder::take_set_failures(self)
    }
    /// Quick Sync 实测运行中改码率不起作用、补 12 帧补不清晰（见接口上的说明）。
    fn own_rate_control_needs_help(&self) -> bool {
        true
    }
    fn gpu_input(&self, handle: &GpuHandle) -> GpuInput {
        texture_input(self.adapter_luid(), self.texture_off().as_deref(), handle)
    }
    fn encode_gpu(
        &mut self,
        frame: &dyn GpuFrame,
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        match frame.handle() {
            GpuHandle::D3d11Texture { shared, .. } if !shared.is_null() => {
                mf::MfEncoder::encode_shared(self, shared, bps, force_key)
            }
            GpuHandle::D3d11Texture { .. } | GpuHandle::CvPixelBuffer(_) | GpuHandle::None => {
                Err("Media Foundation 只能直接用带共享句柄的 D3D11 纹理".into())
            }
        }
    }
    fn take_input_timing(&mut self) -> (u64, u64) {
        mf::MfEncoder::take_input_timing(self)
    }
}

/// `PEERDESK_HW_PROFILE_CHECK=0` 关掉“硬件编码器出的码流接收端解不解得了”的检查（只写警告）：检查误伤（例如某个编码器
/// 的 SPS 写法特别，但码流其实解得了）时，用户和测试可以绕开，不用等我们发版。
fn profile_check_off(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "0")
}

/// `PEERDESK_HW=0` 关掉硬件编码（对照测试用）。
fn hardware_disabled(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|v| v == "0")
}

/// 采集所在的显卡（LUID，0 为不知道）：整个进程一个。采集和编码器各自用自己的 D3D11 设备，要在同一块显卡上才能在显卡上
/// 直接交画面（见 [`texture_input`]）；所以打开编码器时先在采集那块显卡上找（Media Foundation 的 `MFTEnum2`），
/// 不然双显卡笔记本上编码器可能落在另一块显卡上，每帧读回内存。第一帧显卡画面交来时记下（[`note_capture_adapter`]）。
static CAPTURE_ADAPTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 记下采集所在的显卡；LUID 为 0（不知道）时不改。
fn note_capture_adapter(luid: u64) {
    if luid != 0 {
        CAPTURE_ADAPTER.store(luid, std::sync::atomic::Ordering::Relaxed);
    }
}

/// 采集所在的显卡，不知道时为 `None`。
#[cfg(any(windows, test))]
fn capture_adapter() -> Option<u64> {
    Some(CAPTURE_ADAPTER.load(std::sync::atomic::Ordering::Relaxed)).filter(|luid| *luid != 0)
}

/// Linux：硬件编解码要的系统库（libva、libva-drm、libgbm）有没有装。它们运行时才加载，没装不影响启动，
/// 只是用软件编码；`peerdesk hw-check` 和日志用这个说明原因。
///
/// # Errors
/// 缺库（缺哪个、装哪个包）或者库太旧。
#[cfg(target_os = "linux")]
pub fn hardware_libs() -> Result<(), String> {
    vadl::ensure()
}

/// 打开硬件编码器的函数：（宽, 高, 帧率, 码率）。
pub type HardwareOpener = fn(u32, u32, u32, u64) -> Result<Box<dyn HardwareEncoder>, String>;

/// Mac 前台试验在首次提交前请求不积压帧。系统不支持时沿用已有会话设置，
/// 不能逐帧调用 CompleteFrames，否则可能使参考序列反复重置。
#[cfg(target_os = "macos")]
pub fn open_foreground_vt(
    width: u32,
    height: u32,
    fps: u32,
    bps: u64,
) -> Result<Box<dyn HardwareEncoder>, String> {
    if hardware_disabled(std::env::var_os("PEERDESK_HW").as_deref()) {
        return Err("已用 PEERDESK_HW=0 关掉".into());
    }
    Ok(Box::new(vt::VtEncoder::open_foreground(
        width, height, fps, bps,
    )?))
}

/// 本系统的硬件编码器。`PEERDESK_HW=0` 关掉（对照测试用）。
///
/// # Errors
/// 没有硬件编码器、被关掉，或者这个系统还没接硬件编码（目前只有 Windows）。
pub fn open_system_hardware(
    width: u32,
    height: u32,
    fps: u32,
    bps: u64,
) -> Result<Box<dyn HardwareEncoder>, String> {
    if hardware_disabled(std::env::var_os("PEERDESK_HW").as_deref()) {
        return Err("已用 PEERDESK_HW=0 关掉".into());
    }
    #[cfg(windows)]
    {
        Ok(Box::new(mf::MfEncoder::open(width, height, fps, bps)?))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(vt::VtEncoder::open(width, height, fps, bps)?))
    }
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(vaapi::VaapiEncoder::open(
            width, height, fps, bps,
        )?))
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (width, height, fps, bps);
        Err("这个系统还没接硬件编码".into())
    }
}

/// Windows 自带的**软件** H.264 编码器 MFT，接成 [`HardwareOpener`] 的样子。**只给测量用，产品不用它**
/// （产品的软件编码是 OpenH264）：没有显卡的机器（CI）上用它量 Media Foundation 的 `ICodecAPI` 属性，
/// 见 `docs/research/H-hw-encoder-quality.md`。
///
/// # Errors
/// 系统里没有这个 MFT，或者打不开。
#[cfg(windows)]
pub fn open_software_mft(
    width: u32,
    height: u32,
    fps: u32,
    bps: u64,
) -> Result<Box<dyn HardwareEncoder>, String> {
    Ok(Box::new(mf::MfEncoder::open_software(
        width, height, fps, bps, true,
    )?))
}

/// 同 [`open_software_mft`]，但不用质量模式（逐帧 QP），留在恒定码率：量“编码器自己管码控”那条路。
///
/// # Errors
/// 系统里没有这个 MFT，或者打不开。
#[cfg(windows)]
pub fn open_software_mft_cbr(
    width: u32,
    height: u32,
    fps: u32,
    bps: u64,
) -> Result<Box<dyn HardwareEncoder>, String> {
    Ok(Box::new(mf::MfEncoder::open_software(
        width, height, fps, bps, false,
    )?))
}

/// 本机的 Media Foundation H.264 编码器认哪些画质、码控属性（硬件的和系统自带软件的各一段），测量用。
#[cfg(windows)]
#[must_use]
pub fn mf_codec_api_report(width: u32, height: u32) -> Vec<String> {
    let mut lines = Vec::new();
    match mf::MfEncoder::open(width, height, 30, 4_000_000) {
        Ok(enc) => lines.extend(enc.codec_api_report()),
        Err(why) => lines.push(format!("没有可用的硬件编码器：{why}")),
    }
    match mf::MfEncoder::open_software(width, height, 30, 4_000_000, true) {
        Ok(enc) => lines.extend(enc.codec_api_report()),
        Err(why) => lines.push(format!("没有可用的软件编码器 MFT：{why}")),
    }
    lines
}

#[cfg(windows)]
pub use mf::EncodedSample;

/// 这块显卡（按 LUID）命中驱动问题清单（[`gpu_quirks`]，移植自 Chromium）的哪些条目：（显卡说明，结果）。
/// 找不到这块显卡时为 `None`。给显卡上的颜色转换（`peerdesk-platform`）用：它在采集的设备上做，
/// 要按同一张清单判断这块显卡的视频处理器能不能用。
#[cfg(windows)]
#[must_use]
pub fn gpu_workarounds(luid: u64) -> Option<(String, gpu_quirks::Verdict)> {
    mf::verdict_for_adapter(luid)
}

/// 测量用（`crates/e2e/tests/hw_quality.rs` 的编码延迟），产品不用：Media Foundation 编码器，每一帧带着交进去时给的
/// 样本时间，交出的帧按样本时间对回是哪一帧（Chrome 也这样对，`media_foundation_video_encode_accelerator_win.cc`
/// 取输出时的 `GetSampleTime`）。打开、交帧、取帧、排空和产品是同一个 `MfEncoder`：交帧时同样等它要输入、
/// 交完同样最多等 20 ms（`OUTPUT_WAIT`），一次只交出一个帧。
#[cfg(windows)]
#[derive(Debug)]
pub struct MfLatencyProbe(mf::MfEncoder);

#[cfg(windows)]
impl MfLatencyProbe {
    /// 本机的硬件编码器（和 [`open_system_hardware`] 打开的一样）。
    ///
    /// # Errors
    /// 没有硬件编码器，或者打不开。
    pub fn hardware(width: u32, height: u32, fps: u32, bps: u64) -> Result<Self, String> {
        mf::MfEncoder::open(width, height, fps, bps).map(Self)
    }

    /// 系统自带的软件 H.264 MFT（同步 MFT，和 [`open_software_mft`] 打开的一样）。
    ///
    /// # Errors
    /// 系统里没有，或者打不开。
    pub fn software(width: u32, height: u32, fps: u32, bps: u64) -> Result<Self, String> {
        mf::MfEncoder::open_software(width, height, fps, bps, true).map(Self)
    }

    /// 编码器名称。
    #[must_use]
    pub fn name(&self) -> &str {
        self.0.name()
    }

    /// 交一帧 NV12（同 [`HardwareEncoder::encode`]）：返回这一帧的样本时间（编码器没收时为 `None`）和这次交出的帧
    /// （可能是之前交的）。
    ///
    /// # Errors
    /// 编码器出错。
    pub fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<(Option<i64>, Option<EncodedSample>), String> {
        let got = self.0.encode_sample(nv12, bps, force_key)?;
        Ok((self.0.last_submitted(), got))
    }

    /// 取走一个编好的帧，不等（同 [`HardwareEncoder::poll`]）。
    ///
    /// # Errors
    /// 编码器出错。
    pub fn poll(&mut self) -> Result<Option<EncodedSample>, String> {
        self.0.poll_sample()
    }

    /// 让编码器交出攒着的帧（同 [`HardwareEncoder::drain`]：发排空，最多等 500 ms 排空完成），之后用 [`Self::poll`] 取。
    ///
    /// # Errors
    /// 编码器出错。
    pub fn drain(&mut self) -> Result<(), String> {
        self.0.drain()
    }
}

/// 一次读回用的时间（测量用）：总共，其中等显卡拷完（`Map` 返回前）、CPU 从映射内存拷出。
/// `Lock2D` 路径不分段，后两项是 0。
#[cfg(windows)]
#[derive(Debug, Clone, Copy, Default)]
pub struct ReadSplit {
    pub total: std::time::Duration,
    pub map_wait: std::time::Duration,
    pub cpu_copy: std::time::Duration,
}

#[cfg(windows)]
impl ReadSplit {
    /// 累加另一次的用时。
    pub fn add(&mut self, other: Self) {
        self.total += other.total;
        self.map_wait += other.map_wait;
        self.cpu_copy += other.cpu_copy;
    }
}

/// 测量用（`crates/e2e/tests/hw_quality/decode_latency.rs`），产品不用：产品的 `MfDecoder`（另外能强制在 CPU 上解，
/// 不交 D3D 管理器，做对照），或我们自己的 D3D11 解码器（`d3d11dec.rs`）；把读回画面（取画面、Lock2D、拷贝）的时间单独交出来。
#[cfg(windows)]
#[derive(Debug)]
pub struct MfDecodeProbe(Probed);

#[cfg(windows)]
#[derive(Debug)]
enum Probed {
    Mf(mf::MfDecoder),
    D3d11(Box<d3d11dec::D3d11Decoder>),
}

#[cfg(windows)]
impl MfDecodeProbe {
    /// 产品打开解码器的方式（`MfDecoder::open`：支持时交 D3D 管理器走显卡）。
    ///
    /// # Errors
    /// 打不开系统的解码器。
    pub fn product() -> Result<Self, String> {
        mf::MfDecoder::open().map(|d| Self(Probed::Mf(d)))
    }

    /// 交 D3D 管理器走显卡，读回方式由调用方指定（对比 `Lock2D`、暂存纹理、经中间纹理）。
    ///
    /// # Errors
    /// 打不开系统的解码器。
    pub fn with_readback(mode: dec_surface::ReadbackMode) -> Result<Self, String> {
        mf::MfDecoder::open_with_readback(mode).map(|d| Self(Probed::Mf(d)))
    }

    /// 强制 CPU 解码（不交 D3D 管理器）。
    ///
    /// # Errors
    /// 打不开系统的解码器。
    pub fn cpu_only() -> Result<Self, String> {
        mf::MfDecoder::open_cpu_only().map(|d| Self(Probed::Mf(d)))
    }

    /// 我们自己的 D3D11 解码器（状态机加 D3D11 后端）。
    ///
    /// # Errors
    /// 显卡没有 H.264 解码，或建不出设备（原因里写明）。
    pub fn d3d11() -> Result<Self, String> {
        d3d11dec::D3d11Decoder::open().map(|d| Self(Probed::D3d11(Box::new(d))))
    }

    /// 解码器名称（写明显卡 DXVA 还是 CPU）。
    #[must_use]
    pub fn name(&self) -> &str {
        match &self.0 {
            Probed::Mf(d) => d.name(),
            Probed::D3d11(d) => d.name(),
        }
    }

    /// 解一帧（同 [`HardwareDecoder::decode_nv12`]）。返回这一帧和这次调用里读回画面用的时间。
    ///
    /// # Errors
    /// 解码器出错。
    pub fn decode(&mut self, data: &[u8]) -> Result<(Option<Nv12>, ReadSplit), String> {
        self.reset_timers();
        let got = match &mut self.0 {
            Probed::Mf(d) => d.decode_nv12(data)?,
            Probed::D3d11(d) => d.decode_nv12(data)?,
        };
        Ok((got, self.split()))
    }

    /// 不送码流、只问有没有画面。返回画面和读回用的时间。
    ///
    /// # Errors
    /// 解码器出错。
    pub fn poll(&mut self) -> Result<(Option<Nv12>, ReadSplit), String> {
        self.reset_timers();
        let got = match &mut self.0 {
            Probed::Mf(d) => d.poll_nv12()?,
            Probed::D3d11(d) => d.poll_nv12()?,
        };
        Ok((got, self.split()))
    }

    fn reset_timers(&mut self) {
        let _ = self.split();
    }

    fn split(&mut self) -> ReadSplit {
        let (total, (map_wait, cpu_copy)) = match &mut self.0 {
            Probed::Mf(d) => (d.take_read_time(), d.take_read_split()),
            Probed::D3d11(d) => (d.take_read_time(), d.take_read_split()),
        };
        ReadSplit {
            total,
            map_wait,
            cpu_copy,
        }
    }

    /// 让解码器交出攒着的帧，之后用 [`Self::poll`] 取。
    ///
    /// # Errors
    /// 解码器出错。
    pub fn drain(&mut self) -> Result<(), String> {
        match &mut self.0 {
            Probed::Mf(d) => d.drain(),
            Probed::D3d11(d) => d.drain(),
        }
    }
}

/// H.264 编码器（OpenH264）。
pub struct H264Encoder {
    fps: u32,
    max_bps: u64,
    /// 软件编码后端（现在是 openh264；硬件编码器搬到同一个接口之后，硬件、软件走同一条路）。
    soft: Box<dyn EncoderBackend>,
    /// 交给软件后端的帧的编号（对号用）。
    soft_token: u64,
    bps: u64,
    force_key: bool,
    refine_left: u8,
    /// 画面连续没变的帧数：发送端没给时间时（见 [`Self::stopped`]）够了 [`Self::refine_after`] 才开始补清晰。
    still: u32,
    /// 当前这一帧开始编的时刻（发送端给的，见 [`Pace::at`]）。
    frame_at: Option<Time>,
    /// 画面上一次变（或编关键帧）的时刻：停了多久按它算（见 [`Self::stopped`]）。
    changed_at: Option<Time>,
    /// 转换好的 Y、U、V 平面，每帧复用。
    planes: (Vec<u8>, Vec<u8>, Vec<u8>),
    /// 对应 planes 的原尺寸 CPU 画面。弱引用不妨碍采集线程收回旧缓冲。
    plane_source: std::sync::Weak<Screen>,
    static_restore: bool,
    restored_size: Option<(u16, u16)>,
    /// 限制只暂存一幅原尺寸画面，避免采集源在两次编码之间释放唯一强引用。
    #[cfg(feature = "retain-rgb")]
    plane_owner: Option<std::sync::Arc<Screen>>,
    /// 硬件编码器（打开了就优先用）。
    hw: Option<Box<dyn HardwareEncoder>>,
    /// 硬件编码现在不用（没有、打不开或失败过）；到了 `hw_retry_at` 会再试。
    hw_off: bool,
    /// 硬件编码器运行中出过几次错。
    hw_failures: u32,
    /// 什么时候再试硬件（`None`：不再试）。
    hw_retry_at: Option<std::time::Instant>,
    /// 出错后隔多久再试（测试里改短）。
    hw_retry_after: std::time::Duration,
    /// 硬件编码器丢过帧之后学到的码率下限（这个尺寸下低于它放不下一帧；0：还没丢过）。
    hw_floor: u64,
    /// 上一次交给硬件编码器的码率。
    hw_last_bps: u64,
    hw_open: HardwareOpener,
    pressure: Option<CapturePressure>,
    wake_enabled: bool,
    /// 这是提前编清晰帧的第二个硬件会话，那一帧还没出来：原地等它（见 [`REHEARSAL_WAIT`]），
    /// 回调也不接到会话上，免得和正在用的那个编码器抢通知。出来之后就和平常一样。
    rehearsing: bool,
    /// 现在这个硬件会话：第一个关键帧的最低 QP，和交了、出了、丢了几帧。
    hw_start: Option<hw_start::HwStart>,
    /// 这一帧给硬件的 QP 范围（最低、最高），和码率一起写日志。
    hw_qp_range: (Option<u8>, Option<u8>),
    /// 仅协商 B 的回调硬编可选。首幅同尺寸关键帧已就绪时避免重复提交。
    collect_first: bool,
    /// 硬件编码器的输入（NV12），每帧复用。
    nv12: Vec<u8>,
    /// 上一次编出来的尺寸（不管用的哪个编码器）。
    encoded_size: Option<(u16, u16)>,
    /// 上一帧颜色转换的耗时（微秒）。
    convert_us: u64,
    /// 硬件编码器连续出了几个没要求的关键帧。
    unasked_keys: u32,
    /// 这个硬件编码器出的码流的档次、级别已经核对过了（见 [`sps`]）：没核对过就读头一个带 SPS 的关键帧。
    hw_profile_checked: bool,
    /// 用软件编码的原因（打不开硬件编码器，或硬件中途出错），显示在详情面板里。
    soft_reason: Option<String>,
    /// 按源画面的多少编码（千分比，见 [`VideoEncoder::set_scale`]）。
    scale_permille: u16,
    /// 控制端显示画面的区域（见 [`VideoEncoder::set_view`]）。
    view: Option<(u16, u16)>,
    /// 为什么要求了关键帧（出了关键帧时记进 `timing`）。
    key_reason: &'static str,
    /// 编码分辨率或控制端窗口变了（原因）：CPU 画面的编码尺寸可能跟着变，下一次要编（真变了才出关键帧）。
    resize_reason: Option<&'static str>,
    /// 这一次编码各步骤的耗时（见 [`EncodeTiming`]）。
    timing: EncodeTiming,
    /// 交给硬件编码器、还没取回的帧：每帧是否要求了关键帧（按顺序；异步编码器会攒帧）。
    hw_sent: std::collections::VecDeque<bool>,
    /// 和 `hw_sent` 一一对应：逐帧给 QP 的编码器，这一帧的种类和要的 QP（编码器自己管码控时为 `None`）。
    hw_sent_qp: std::collections::VecDeque<Option<(qp::Kind, u8)>>,
    /// 刚取回的这一帧交的时候要的 QP（交给 `finish`）。
    hw_out_qp: Option<(qp::Kind, u8)>,
    /// `finish` 正在处理的这一帧是硬件编码器按自己的码控编的。
    hw_out_was_own_rc: bool,
    /// 码流里读到的 QP 和要的连续几帧对不上。
    hw_qp_miss: u32,
    /// 上一次写进日志的“显卡画面怎么交给硬件编码器”（变了才再写，见 [`Self::note_gpu_input`]）。
    gpu_input_note: Option<String>,
    /// 读硬件编码器码流里的片 QP 和填充数据（见 [`slice_qp`]）。
    hw_slice: slice_qp::SliceQp,
    /// 硬件编码器（自己管码控的）这一次补清晰的进度和结论（见 [`converge`]）。
    hw_refine: converge::RefineMonitor,
    /// 补清晰时临时抬给硬件编码器的码率（见 [`converge::RefineBoost`]）。
    hw_boost: converge::RefineBoost,
    /// 硬件编码器（自己管码控的）有没有跟着我们给的码率走（见 [`converge::RateFollow`]）。
    hw_follow: converge::RateFollow,
    /// 硬件编码器打开时的码率。
    hw_open_bps: u64,
    /// 现在这个硬件编码器自己管码控时要不要我们帮着管（打开时问的，见 [`HardwareEncoder::own_rate_control_needs_help`]）。
    /// 不要时补清晰按原来的规则，不抬码率、不因为不跟码率重开。
    hw_needs_help: bool,
    /// 这一次任务的每帧预算。
    last_budget: usize,
    /// 软件编码的逐帧 QP 控制（openh264 自己的码控关掉，见 [`qp`]）。
    qp: qp::QpControl,
    /// 这场会话最近一帧的帧号（从 1 起）：前 [`STARTUP_FRAMES`] 帧算“刚连上”，可以先糊后清楚。
    /// 用帧号不用墙上时钟：仿真按虚拟时间跑，结果不能随机器快慢变。
    frame_id: u32,
    /// 现在算不算宽带（[`WIDE_BPS`] 开、低于 [`WIDE_OFF_BPS`] 才关）。
    wide: bool,
    hw_clarity: clarity::HardwareClarity,
    /// 下一帧强制用的 QP（见 [`H264Encoder::coarse_next`]）。
    coarse_qp: Option<u8>,
    /// 下一个关键帧指定的 QP（清晰起步，见 [`VideoEncoder::set_key_qp`]）。
    key_qp: Option<u8>,
    /// 链路空着时补清晰一步到位（见 [`VideoEncoder::set_direct_refine`]）。
    direct_refine: bool,
    /// 软件编码刚编完的一帧：补清晰补完了没有（交给 `finish` 定还要不要补）。
    soft_converged: Option<bool>,
    /// 大帧规则的时限（微秒）：关键帧要在这么久里按目标码率发得完。0：不限。
    big_frame_us: u64,
    /// 码率估计过期了（发送端判断，见 `VideoEncoder::set_rate_stale`）：大帧不按时限放宽，最多一帧的预算。
    rate_stale: bool,
    service: Option<peerdesk_core::media::ServiceBudget>,
    refine_cost: refine::History,
    deferred: bool,
    /// 原尺寸静止细化停在单步上限时，再试所需的最低链路估计。
    refine_rate: Option<u64>,
    retry_refine: bool,
    burst_limit: Option<usize>,
    /// 大片变化的帧占线短一些（见 [`Self::short_change`]）。
    short_changes: bool,
    /// 发送端给的码率（bit/s，见 [`Pace::rate_bps`]）；没给过时按每帧预算 × 帧率换算（见 [`Self::encode_bps`]）。
    rate_bps: Option<u64>,
    /// 发送端给的链路码率（bit/s，见 [`Pace::link_bps`]）：补清晰一帧最多补多少按它算（见 [`Self::refine_step`]）。
    link_bps: Option<u64>,
    /// 估计画面变了多少（变化面积，见 [`content`]）。
    area: content::AreaSampler,
}

/// 硬件编码这一步的结果。
enum Hw {
    /// 不用硬件（没有、打不开或刚出错）：用软件编。
    Off,
    /// 交给硬件了，还没有编好的帧。
    Pending,
    /// 决定这一帧不编（补清晰补不动了，见 [`H264Encoder::hw_plan`]）：没有交给硬件，不会有它的帧。
    Skipped,
    /// 取回一个编好的帧：码流（空表示编码器丢了这一帧）、是否关键帧、是否刚打开。
    Frame(Vec<u8>, bool, bool),
}

/// 交来编码的一帧。
#[derive(Clone, Copy)]
enum Input<'a> {
    /// CPU 上的 RGB 画面：编码器缩放、转颜色。
    Rgb(&'a Screen, Option<&'a std::sync::Arc<Screen>>),
    /// 显卡画面：已经是编码尺寸的 NV12。
    Gpu(&'a dyn GpuFrame),
    /// 内容描述（没有像素，全模型仿真用）：变化面积和细节的抽样都在里面，不转换、不读回。
    Described(&'a ContentDesc),
}

/// 硬件编码器连续这么多帧给出没要求的关键帧，就认为它不能用。
const UNASKED_KEY_LIMIT: u32 = 5;

impl std::fmt::Debug for H264Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H264Encoder")
            .field("fps", &self.fps)
            .field("bps", &self.bps)
            .field("force_key", &self.force_key)
            .field("refine_left", &self.refine_left)
            .finish_non_exhaustive()
    }
}

impl H264Encoder {
    /// 仅供实时会话的独立编码线程启用。离线仿真、硬件自检沿用原路径。
    pub fn live_capture_pressure(
        &mut self,
        callback: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<CapturePressure> {
        self.collect_first = cfg!(target_os = "macos")
            && callback
            && std::env::var_os("PEERDESK_VT_COLLECT_FIRST").is_some_and(|v| v == "1");
        if cfg!(target_os = "macos") && callback {
            Some(
                self.pressure
                    .get_or_insert_with(|| CapturePressure::new(wake))
                    .clone(),
            )
        } else {
            None
        }
    }

    #[cfg(feature = "soft")]
    /// 创建。`fps` 是发送端的帧率，用来把每帧预算换算成码率。
    #[must_use]
    pub fn new(fps: u32) -> Self {
        Self::with_max_bps(fps, DEFAULT_MAX_BPS)
    }

    #[cfg(feature = "soft")]
    /// 创建，指定码率上限。
    #[must_use]
    pub fn with_max_bps(fps: u32, max_bps: u64) -> Self {
        Self {
            fps: fps.max(1),
            max_bps: max_bps.clamp(MIN_BPS, u64::from(u32::MAX)),
            soft: Box::new(soft::OpenH264Backend::new()),
            soft_token: 0,
            bps: 0,
            force_key: false,
            refine_left: 0,
            still: 0,
            frame_at: None,
            changed_at: None,
            planes: (Vec::new(), Vec::new(), Vec::new()),
            plane_source: std::sync::Weak::new(),
            static_restore: false,
            restored_size: None,
            #[cfg(feature = "retain-rgb")]
            plane_owner: None,
            hw: None,
            hw_off: false,
            hw_failures: 0,
            hw_retry_at: None,
            hw_retry_after: HW_RETRY_AFTER,
            hw_floor: 0,
            hw_last_bps: 0,
            hw_open: open_system_hardware,
            pressure: None,
            wake_enabled: false,
            rehearsing: false,
            hw_start: None,
            hw_qp_range: (None, None),
            collect_first: false,
            nv12: Vec::new(),
            encoded_size: None,
            convert_us: 0,
            unasked_keys: 0,
            hw_profile_checked: false,
            soft_reason: None,
            scale_permille: peerdesk_core::scale::FULL_PERMILLE,
            view: None,
            key_reason: "",
            resize_reason: None,
            timing: EncodeTiming::default(),
            hw_sent: std::collections::VecDeque::new(),
            hw_sent_qp: std::collections::VecDeque::new(),
            hw_out_qp: None,
            hw_out_was_own_rc: false,
            hw_qp_miss: 0,
            gpu_input_note: None,
            hw_slice: slice_qp::SliceQp::new(),
            hw_refine: converge::RefineMonitor::default(),
            hw_boost: converge::RefineBoost::default(),
            hw_follow: converge::RateFollow::default(),
            hw_open_bps: 0,
            hw_needs_help: false,
            last_budget: 0,
            qp: qp::QpControl::default(),
            frame_id: 0,
            wide: false,
            hw_clarity: clarity::HardwareClarity::default(),
            coarse_qp: None,
            key_qp: None,
            direct_refine: false,
            soft_converged: None,
            big_frame_us: BIG_FRAME_US,
            rate_stale: false,
            service: None,
            refine_cost: refine::History::default(),
            deferred: false,
            refine_rate: None,
            retry_refine: false,
            burst_limit: None,
            short_changes: false,
            rate_bps: None,
            link_bps: None,
            area: content::AreaSampler::new(),
        }
    }

    /// 换掉软件编码后端（默认是 openh264）。仿真里换成假后端（[`fake::FakeBackend`]）：码控、补清晰、大帧规则、
    /// 超限重编这些上层逻辑一行不变，只有“编出多少字节”由后端定。后端要收 I420、按 QP 编（[`backend::RateControl::PerFrameQp`]），
    /// 否则软件这条路用不了（交帧时报错）。要在第一帧之前换。
    #[must_use]
    pub fn with_soft_backend(mut self, backend: Box<dyn EncoderBackend>) -> Self {
        self.soft = backend;
        self
    }

    /// 大帧规则的时限（微秒，0 不限）：关键帧要在这么久里按目标码率发得完，发不完就粗编、之后补清晰。
    /// 默认 [`BIG_FRAME_US`]。
    #[must_use]
    pub const fn with_big_frame_us(mut self, us: u64) -> Self {
        self.big_frame_us = us;
        self
    }

    /// 下一帧（软件编码）强制用 QP `qp` 编（测量、以后按画面变化面积判断大帧时用），之后照常逐帧控制。
    pub fn coarse_next(&mut self, qp: u8) {
        self.coarse_qp = Some(qp.clamp(MIN_QP, qp::MAX_QP));
    }

    /// 指定软件编码的最大 QP（夹在 [`MIN_QP`, 51]）。默认 51：大帧粗编、之后补清晰。
    #[must_use]
    pub fn with_max_qp(mut self, qp: u8) -> Self {
        self.qp = qp::QpControl::new(qp);
        self
    }

    /// 按内容策略设 QP 上限和大帧时限（见 [`ContentPolicy`]）。
    #[must_use]
    pub fn with_policy(self, policy: &ContentPolicy) -> Self {
        self.with_max_qp(policy.max_qp)
            .with_big_frame_us(policy.big_frame_us)
    }

    /// 软件编码实验。静止预览升回原尺寸时，在本次额度内尝试一次补清。
    /// 后续原尺寸共享画面在转换期间直接读取，避免复制整幅 RGB。
    pub fn enable_static_restore(&mut self) {
        self.static_restore = true;
    }

    /// 指定打开硬件编码器的函数（测试用假的编码器）。
    #[must_use]
    pub fn with_hardware(mut self, open: HardwareOpener) -> Self {
        self.hw_open = open;
        self
    }

    /// 现在用的是哪个编码器（日志、统计用）。
    #[must_use]
    pub fn backend_name(&self) -> String {
        match (&self.hw, &self.soft_reason) {
            (Some(e), _) => format!("硬件 {}", e.name()),
            (None, Some(why)) => format!("软件 OpenH264（{why}）"),
            (None, None) => "软件 OpenH264".to_owned(),
        }
    }

    /// 交给硬件编码器的码率：不低于“放得下一帧”的下限（按尺寸算的，和丢过帧之后学到的，取大的）。
    fn hw_bps(&self, bps: u64, w: usize, h: usize) -> u64 {
        bps.max(hw_floor_bps(w, h)).max(self.hw_floor)
    }

    /// 会整帧丢弃的硬件编码器（[`HardwareEncoder::drops_over_budget`]）出了一个 `bytes` 字节的关键帧：
    /// 它超出码控窗口（[`BIG_FRAME_US`]）的量，后面的帧就会被整个丢掉，码率下限直接抬到最高码率。
    ///
    /// 第一个关键帧在 [`hw_start`] 里已经按最高码率交了，走到这里的是最低 QP 设不上的系统。
    ///
    /// 为什么是最高码率：2027-01-01 真机日志里 20 场 Mac 被控会话，按 1036 kbps 打开，首个关键帧照样 61–143 KB，
    /// 每场都紧接着连丢 5 帧，下限 2、4、8、16 Mbps 一路翻到 30 Mbps（最高码率）才再出帧；和首帧多大、
    /// 隔了多久（0.35–1.4 秒）都没有关系。第一次到最后一次丢帧中位 96 ms、最长 405 ms。
    /// 停下来的地方和今天一样，省掉的是中间丢的几帧。首帧没有超出时什么也不做。
    fn overshot_key(&mut self, bytes: usize) {
        let bits = u64::try_from(bytes).unwrap_or(u64::MAX).saturating_mul(8);
        let window = self.hw_last_bps.saturating_mul(BIG_FRAME_US) / 1_000_000;
        if bits > window && self.max_bps > self.hw_floor.max(self.hw_last_bps) {
            log::info!(
                "视频编码：硬件关键帧 {bytes} B 超出 {} kbps 的码控窗口；码率下限直接抬到 {} kbps，免得后面的帧被丢掉",
                self.hw_last_bps / 1000,
                self.max_bps / 1000
            );
            self.hw_floor = self.max_bps;
        }
    }

    /// 硬件出错：改用软件编码（从关键帧开始）；过一阵再试硬件，试够了次数就一直用软件。
    fn hardware_failed(&mut self, why: &str) {
        self.timing.submitted = None;
        self.timing.completed = None;
        self.timing.awaiting_output = false;
        self.hw_failures = self.hw_failures.saturating_add(1);
        if self.hw_failures <= HW_RETRY_MAX {
            self.hw_retry_at = std::time::Instant::now().checked_add(self.hw_retry_after);
            log::warn!(
                "硬件编码失败，改用软件编码（OpenH264），{} 秒后再试硬件（第 {} 次出错，最多再试 {HW_RETRY_MAX} 次）：{why}",
                self.hw_retry_after.as_secs(),
                self.hw_failures
            );
        } else {
            self.hw_retry_at = None;
            log::warn!(
                "硬件编码失败，改用软件编码（OpenH264），已经出错 {} 次，这次会话不再试硬件：{why}",
                self.hw_failures
            );
        }
        self.soft_reason = Some(format!("硬件出错：{why}"));
        self.hw = None;
        self.hw_start = None;
        self.hw_off = true;
        self.hw_sent.clear();
        self.hw_sent_qp.clear();
        self.force_key = true;
        self.key_reason = "硬件编码出错，改用软件编码";
    }

    /// 核对硬件编码器实际出的码流：读关键帧里的 SPS，看接收端（最弱的是 OpenH264，实测能解 Baseline、Main、High，见 `sps.rs` 文件头）
    /// 解不解得了（见 [`sps::check_for_receivers`]）。码流里没有 SPS 就等下一个关键帧再读。
    /// 解不了时返回原因（调用方当作硬件编码器出错）；能解但 Windows 上会走 CPU 的只写警告。
    ///
    /// 为什么要查：硬件编码器收到“要 Baseline”的请求，不一定照办（有的 MFT 不认就悄悄出 Main、High），
    /// 而控制端黑屏或花屏时，被控端什么也不知道。
    fn check_hardware_profile(&mut self, data: &[u8]) -> Option<String> {
        let sps = sps::find_sps(data)?;
        self.hw_profile_checked = true;
        let name = self.hw.as_ref().map_or("硬件编码器", |e| e.name());
        match sps::check_for_receivers(&sps) {
            sps::ProfileCheck::Fine => {
                log::info!(
                    "视频编码：{name} 出的码流是 {}，接收端都解得了",
                    sps.describe()
                );
                None
            }
            sps::ProfileCheck::Slow(why) => {
                log::warn!("视频编码：{name} {why}");
                None
            }
            sps::ProfileCheck::Unusable(why)
                if profile_check_off(std::env::var_os("PEERDESK_HW_PROFILE_CHECK").as_deref()) =>
            {
                log::warn!(
                    "视频编码：{name} {why}；已用 PEERDESK_HW_PROFILE_CHECK=0 关掉这项检查，照常发出（接收端可能黑屏、花屏）"
                );
                None
            }
            sps::ProfileCheck::Unusable(why) => Some(format!("{name} {why}")),
        }
    }

    /// 取回了一个硬件编好的帧：对上它交的时候是否要求了关键帧，检查“没要求却是关键帧”。
    fn hardware_output(&mut self, data: Vec<u8>, key: bool, fresh: bool) -> Hw {
        if key && !self.hw_profile_checked {
            if let Some(why) = self.check_hardware_profile(&data) {
                // 接收端解不了这样的码流：这一帧不能发。当作硬件编码器出错，走同样的改用软件、过一阵再试的规则
                self.hardware_failed(&why);
                return Hw::Off;
            }
        }
        let asked = self.hw_sent.pop_front().unwrap_or(true);
        self.hw_out_qp = self.hw_sent_qp.pop_front().flatten();
        // 编码器把这一帧丢了（码控放不下）：告诉发送端，这是预算不够，不是没东西要发；
        // 同时把给它的码率下限翻倍——丢帧必须有出口，不能一直丢下去（每丢一次翻一倍，几帧之内一定放得下）
        self.timing.dropped = data.is_empty();
        let now = std::time::Instant::now();
        for line in self
            .hw_start
            .as_mut()
            .map_or_else(Vec::new, |s| s.output(now, data.len(), key))
        {
            log::info!("{line}");
        }
        if data.is_empty() && self.hw_last_bps > 0 {
            let raised = self
                .hw_floor
                .max(self.hw_last_bps)
                .saturating_mul(2)
                .min(self.max_bps);
            if raised > self.hw_floor {
                log::info!(
                    "视频编码：硬件编码器在 {} kbps 下把帧丢了（码控放不下一帧），给它的码率下限抬到 {} kbps",
                    self.hw_last_bps / 1000,
                    raised / 1000
                );
                self.hw_floor = raised;
            }
        }
        if key && self.hw.as_ref().is_some_and(|e| e.drops_over_budget()) {
            self.overshot_key(data.len());
        }
        // 要了关键帧、编码器却交出空帧（码率控制把它丢了：2026-11-25 CI 实测 VideoToolbox 低延迟码控
        // 300 kbps 时丢掉了强制要的关键帧）：要求还没满足，下一帧接着要；否则接收端一直等不到关键帧。
        if asked && data.is_empty() && !self.force_key {
            log::info!("视频编码：硬件编码器丢掉了要求的关键帧（码率控制），下一帧再要");
            self.force_key = true;
        }
        // 没要求却一直出关键帧：每帧都是整幅画面（几百 KB），码率和帧率都垮掉，画面忽糊忽清。
        // 这是用法或编码器的问题，记日志说明，改用软件编码（这一帧本身是完整的关键帧，照常发出）。
        self.unasked_keys = if key && !asked {
            self.unasked_keys + 1
        } else {
            0
        };
        if self.unasked_keys >= UNASKED_KEY_LIMIT {
            let name = self.backend_name();
            log::warn!(
                "硬件编码器 {name} 连续 {UNASKED_KEY_LIMIT} 帧都是没要求的关键帧，改用软件编码"
            );
            self.soft_reason = Some(format!("{name} 每帧都是关键帧"));
            self.hw = None;
            self.hw_off = true;
            self.hw_sent.clear();
            self.hw_sent_qp.clear();
            self.force_key = true;
            self.key_reason = "硬件编码器每帧都是关键帧，改用软件编码";
        }
        Hw::Frame(data, key, fresh)
    }

    /// 准备硬件编码器：没打开或尺寸变了就（重新）打开。返回 `None` 表示不用硬件，否则是否刚打开。
    fn hardware_ready(&mut self, w: usize, h: usize, bps: u64) -> Option<bool> {
        if self.hw_off {
            // 运行中出过错：到时间了再试一次（打不开、每帧都是关键帧的不试，那不是一时的毛病）
            match self.hw_retry_at {
                Some(at) if std::time::Instant::now() >= at => {
                    self.hw_retry_at = None;
                    self.hw_off = false;
                    log::info!(
                        "视频编码：再试一次硬件编码（之前出错 {} 次）",
                        self.hw_failures
                    );
                }
                Some(_) | None => return None,
            }
        }
        let size = (u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0));
        // 码率不能低到放不下一帧（见 HW_FRAME_FLOOR_PIXELS_PER_BYTE）。提前编清晰帧的会话一开始就给最高码率：
        // 真机上按 1036 kbps 打开的，第一个关键帧之后必定连丢 15 帧；30 Mbps 下的清晰关键帧之后一帧不丢（19 场都是）
        let bps = if self.rehearsing {
            self.max_bps
        } else {
            self.hw_bps(bps, w, h)
        };
        let reopen = self.hw.as_ref().is_none_or(|e| e.size() != size);
        if reopen {
            self.hw_clarity = clarity::HardwareClarity::default();
            self.hw = None;
            self.hw_sent.clear();
            self.hw_sent_qp.clear();
            // 学到的下限是这个尺寸的，换了尺寸重新学
            self.hw_floor = if self.rehearsing { bps } else { 0 };
            let opening = std::time::Instant::now();
            let opened = (self.hw_open)(size.0, size.1, self.fps, bps);
            self.timing.open_us = micros_since(opening);
            match opened {
                Ok(mut e) => {
                    self.wake_enabled = !self.rehearsing
                        && self
                            .pressure
                            .as_ref()
                            .is_some_and(|p| e.enable_wake(p.notifier()));
                    if self.wake_enabled {
                        log::info!(
                            "视频编码：vt_callback=1，已有新画面时沿用 20 ms，空闲上限 33333 us"
                        );
                    }
                    log::info!(
                        "视频编码：硬件 {}（{}×{}），打开用了 {} ms",
                        e.name(),
                        size.0,
                        size.1,
                        self.timing.open_us / 1000
                    );
                    for line in e.describe() {
                        log::info!("视频编码：{line}");
                    }
                    // 画质由谁管（见 docs/research/H-hw-encoder-quality.md）：写明走的是哪条路
                    let boost = converge::BOOST_MAX_PERMILLE / 1000;
                    let helped = e.own_rate_control_needs_help();
                    match e.qp_floor() {
                        Some(floor) => log::info!(
                            "视频编码：硬件编码器的码控关掉，由我们逐帧给 QP（和软件编码同一个控制器，最小 QP {floor}）"
                        ),
                        None if helped => log::info!(
                            "视频编码：硬件编码器用自己的码控；补清晰按码流里的 QP 判断收敛，用不满预算时临时抬高码率（最多 {boost} 倍），不跟码率就重开"
                        ),
                        None => log::info!(
                            "视频编码：硬件编码器用自己的码控；补清晰按原来的规则（最多 {REFINE_FRAMES} 帧，一帧小于 {REFINE_DONE_BYTES} B 就停），不抬码率、不因为不跟码率重开（码流里的 QP 只记日志）"
                        ),
                    }
                    self.hw_qp_miss = 0;
                    self.hw_profile_checked = false;
                    self.hw_follow.reset();
                    self.hw_open_bps = bps;
                    self.hw_needs_help = helped;
                    // 第一个关键帧之前就把码率给够，不等它欠了码控的账再抬（见 [`hw_start`]）。
                    // 最低 QP 设不上的系统上不抬：关键帧会比以前大几倍，照原来的走
                    let room = !self.rehearsing
                        && e.drops_over_budget()
                        && e.set_min_qp(Some(hw_start::FIRST_KEY_QP));
                    if room {
                        self.hw_floor = self.max_bps.max(bps);
                        log::info!(
                            "视频编码：第一个关键帧就按 {} kbps 交，最低 QP {}，免得后面的帧被丢掉",
                            self.hw_floor / 1000,
                            hw_start::FIRST_KEY_QP
                        );
                    }
                    self.hw_start = Some(hw_start::HwStart::new(opening, room, self.rehearsing));
                    self.hw = Some(e);
                    self.soft_reason = None;
                    if self.key_reason.is_empty() && self.hw_failures > 0 {
                        self.key_reason = "再试硬件编码";
                    }
                }
                Err(why) => {
                    log::info!("视频编码：软件 OpenH264（不用硬件编码：{why}）");
                    self.soft_reason = Some(why);
                    self.hw_off = true;
                    return None;
                }
            }
        }
        Some(reopen)
    }

    /// 交给硬件之后：记下要求了关键帧没有，取回的帧对上号；出错时改用软件编码。
    fn hardware_result(
        &mut self,
        reopen: bool,
        force_key: bool,
        plan: Option<(qp::Kind, u8)>,
        got: Result<Option<(Vec<u8>, bool)>, String>,
    ) -> Hw {
        let got = if self.wake_enabled {
            got.and_then(|immediate| {
                let Some((hw, pressure)) = self.hw.as_mut().zip(self.pressure.as_ref()) else {
                    return Err("硬编通知状态不完整".into());
                };
                let backlog = !self.hw_sent.is_empty();
                let output = if immediate.is_none() && !hw.last_rejected() {
                    let start = std::time::Instant::now();
                    let result = pressure.wait(backlog, || hw.poll())?;
                    self.timing.wait_us = self.timing.wait_us.saturating_add(micros_since(start));
                    result
                } else {
                    immediate
                };
                let (submitted, completed) = hw.submission_ids();
                if !backlog && output.is_some() && (submitted.is_none() || submitted != completed) {
                    return Err("硬编输出与提交号不符".into());
                }
                Ok(output)
            })
        } else if self.rehearsing {
            got.and_then(|immediate| self.await_rehearsed(immediate))
        } else {
            got
        };
        match got {
            Ok(got) => {
                if let Some(e) = self.hw.as_ref() {
                    (self.timing.submitted, self.timing.completed) = e.submission_ids();
                }
                if self.hw.as_ref().is_some_and(|e| e.last_rejected()) {
                    // 编码器没收这一帧：不会有它的输出；关键帧要求留到下一帧
                    self.force_key = force_key;
                } else {
                    self.hw_sent.push_back(force_key);
                    if let Some(start) = self.hw_start.as_mut() {
                        let (min_qp, max_qp) = self.hw_qp_range;
                        start.submitted(hw_start::Limits {
                            bps: self.hw_last_bps,
                            min_qp,
                            max_qp,
                        });
                    }
                    self.hw_sent_qp.push_back(plan);
                    // 要求已经交给编码器了：不再对后面的帧重复要求
                    self.force_key = false;
                }
                self.timing.awaiting_output =
                    self.wake_enabled && self.hw_sent.len() > usize::from(got.is_some());
                match got {
                    Some((data, key)) => self.hardware_output(data, key, reopen),
                    None => Hw::Pending,
                }
            }
            Err(why) => {
                self.hardware_failed(&why);
                Hw::Off
            }
        }
    }

    /// 提前编的那一帧：在自己的线程上等它出来，最多等 [`REHEARSAL_WAIT`]。出来了才把回调接到会话上，
    /// 换用这个编码器之后和原来的一样。
    fn await_rehearsed(
        &mut self,
        immediate: Option<(Vec<u8>, bool)>,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        let Some(hw) = self.hw.as_mut() else {
            return Ok(immediate);
        };
        let start = std::time::Instant::now();
        let mut output = immediate;
        while output.is_none() && !hw.last_rejected() && start.elapsed() < REHEARSAL_WAIT {
            std::thread::sleep(REHEARSAL_POLL);
            output = hw.poll()?;
        }
        self.timing.wait_us = self.timing.wait_us.saturating_add(micros_since(start));
        if output.is_some() {
            self.rehearsing = false;
            self.wake_enabled = self
                .pressure
                .as_ref()
                .is_some_and(|p| hw.enable_wake(p.notifier()));
        }
        Ok(output)
    }

    /// 能不能另开一个编码器提前编清晰帧：确定用软件编时能；硬件只有会整帧丢弃的要这样，
    /// 首帧超了它的码控，原来的会话接着会丢掉清晰帧（2027-01-02 真机 19 场，晚 147–313 毫秒），新会话没有这笔账。
    /// 别的硬件不丢帧，再开一次还要几百毫秒（Windows 核显 620–760 毫秒），不值得。
    fn can_rehearse(&self) -> bool {
        match &self.hw {
            Some(hw) => hw.drops_over_budget(),
            None => self.hw_off,
        }
    }

    /// 用硬件编 CPU 上转好的一帧（I420 打包成 NV12 交给编码器，取回一个编好的帧）。
    fn encode_hardware(&mut self, w: usize, h: usize, bps: u64, changed: bool) -> Hw {
        let Some(reopen) = self.hardware_ready(w, h, bps) else {
            return Hw::Off;
        };
        let bps = self.hw_bps(bps, w, h);
        self.hw_last_bps = bps;
        let Some((bps, plan)) = self.hw_plan(changed, self.force_key || reopen, bps, w, h) else {
            return Hw::Skipped;
        };
        let packing = std::time::Instant::now();
        color::i420_to_nv12(
            &self.planes.0,
            &self.planes.1,
            &self.planes.2,
            &mut self.nv12,
        );
        self.convert_us = self.convert_us.saturating_add(micros_since(packing));
        let force_key = self.force_key || reopen;
        let nv12 = &self.nv12;
        let got = self
            .hw
            .as_mut()
            .map_or(Ok(None), |enc| enc.encode(nv12, bps, force_key));
        self.hardware_result(reopen, force_key, plan, got)
    }

    /// 宽带、连上以后变化帧的 QP 上限（产品负责人 11-30：“刚连接上可以模糊变清晰，但是连接成功后不应该这样”）。
    fn wide_cap(&mut self, bps: u64) -> Option<u8> {
        self.wide = bps >= if self.wide { WIDE_OFF_BPS } else { WIDE_BPS };
        (self.frame_id > STARTUP_FRAMES && self.wide).then_some(qp::WIDE_MAX_QP)
    }

    /// 交给硬件编码器之前定这一帧怎么编：返回给它的码率，和逐帧 QP 模式下这一帧的种类、QP。
    /// 返回 `None`：补清晰补不动了，这一帧不编（和软件编码同一个出口，见 `encode_input` 里软件那一段）。
    ///
    /// - 编码器由我们给 QP（[`HardwareEncoder::qp_floor`]）：和软件编码用同一个 [`qp::QpControl`]。不知道变化面积
    ///   （硬件路径不抽样），按上一帧的实际大小修正；不能像软件那样超了重编，大帧靠发送端的在途上限兜着。
    /// - 编码器自己管码控、要我们帮着管（[`HardwareEncoder::own_rate_control_needs_help`]）：补清晰的帧按
    ///   [`converge::RefineBoost`] 临时抬高码率，别的帧原样。不要帮的（原来的规则）码率一律原样。
    fn hw_plan(
        &mut self,
        changed: bool,
        key: bool,
        bps: u64,
        w: usize,
        h: usize,
    ) -> Option<(u64, Option<(qp::Kind, u8)>)> {
        let kind = if key {
            qp::Kind::Key
        } else if changed {
            qp::Kind::Change
        } else {
            qp::Kind::Refine
        };
        // 用自己码控的硬件编码器（VideoToolbox）：连上以后宽带上限住每帧 QP
        let cap = self.wide_cap(bps);
        // 自己管码控的硬件不能逐帧指定 QP：用 QP 上限表达同一个清晰度
        let limit = self.key_qp.filter(|_| key).or(cap);
        let min = self.hw_start.as_ref().and_then(|s| s.min_qp(limit));
        if let Some(e) = self.hw.as_mut() {
            if self.hw_qp_range.0.is_some() || min.is_some() {
                e.set_min_qp(min);
            }
            e.set_max_qp(limit);
        }
        self.hw_qp_range = (min, limit);
        self.timing.asked_qp = limit;
        let Some(floor) = self.hw.as_ref().and_then(|e| e.qp_floor()) else {
            let bps = if kind == qp::Kind::Refine && self.hw_needs_help {
                self.hw_boost.apply(bps, self.max_bps)
            } else {
                bps
            };
            return Some((bps, None));
        };
        let pixels = u64::try_from(w.saturating_mul(h)).unwrap_or(u64::MAX);
        let target = u64::try_from(self.last_budget).unwrap_or(u64::MAX);
        let key_allowed = self.burst_bytes(kind, target, self.encode_bps(self.last_budget));
        let (target, key_allowed, _) = if self.hw_sent_qp.is_empty() {
            self.qp.startup_budget(
                kind,
                pixels,
                target,
                key_allowed,
                self.service.map(|s| s.startup()).unwrap_or_default(),
            )
        } else {
            (target, key_allowed, false)
        };
        // 原尺寸显卡首图没有前帧可参考。常规 100 ms 额度连 QP 51 的
        // 预计大小都装不下时，只为首次关键帧放宽估算，最多多给四级 QP。
        // 不借用硬编码率下限，不改变发送节奏或覆盖显式限额。
        let key_allowed = if self.frame_id == 1
            && key
            && self.timing.nv12_direct
            && self.scale_permille == peerdesk_core::scale::FULL_PERMILLE
            && !self.rate_stale
            && self.burst_limit.is_none()
            && key_allowed < self.qp.key_bytes(pixels, qp::MAX_QP)
        {
            let one_second = self.link_bps.unwrap_or(0) / 8;
            key_allowed.max(one_second.min(self.qp.key_bytes(pixels, qp::MAX_QP - 4)))
        } else {
            key_allowed
        };
        // 硬编打开时的最小码率不证明链路有余量。只用发送端实际给的额度。
        let protect = self.hw_clarity.protect(
            kind,
            self.frame_at,
            self.rate_bps.unwrap_or(0),
            self.link_bps.unwrap_or(0),
            self.scale_permille == peerdesk_core::scale::FULL_PERMILLE
                && !self.rate_stale
                && self.burst_limit.is_none(),
        );
        let cap = if protect {
            // 异步编码器还有未出结果的任务时，不重复借用同一次静止的额度。
            Some(if self.hw_sent_qp.is_empty() {
                self.qp.resume_cap(pixels, self.rate_bps.unwrap_or(0))
            } else {
                qp::WIDE_MAX_QP
            })
        } else {
            cap
        };
        self.qp.set_limits(cap, self.refine_step());
        let qp = match self.key_qp.filter(|_| key) {
            Some(q) => q,
            None => self.qp.next(kind, target, key_allowed, pixels, None, None),
        }
        .max(floor);
        // 静止或光标小帧后的带宽可能已变。原尺寸硬编既看不到变化面积，
        // 也不能像软编那样重编。避免把上一帧的高精度直接用于整屏新内容。
        let qp = if kind == qp::Kind::Change
            && self.rate_stale
            && self.big_frame_us > 0
            && self.scale_permille == peerdesk_core::scale::FULL_PERMILLE
            && self.rate_bps.is_some_and(|rate| rate >= WIDE_BPS)
            && self.link_bps.is_some_and(|link| link >= WIDE_BPS)
        {
            self.qp.stale_change_qp(qp, pixels, key_allowed)
        } else {
            qp
        };
        if kind == qp::Kind::Refine && self.qp.top().is_some_and(|now| qp >= now) {
            self.refine_left = 0;
            return None;
        }
        (self.timing.asked_qp, self.timing.qp_source) = (Some(qp), "hardware");
        if let Some(enc) = self.hw.as_mut() {
            enc.set_qp(qp);
        }
        Some((bps, Some((kind, qp))))
    }

    /// 用硬件编一帧显卡画面：编码器能直接用就直接交（原样交，或在显卡上拷进它自己的纹理，见 [`GpuInput`]）；
    /// 不能（例如不在同一块显卡上），或者在显卡上准备画面失败了，读回一次 NV12 再交。
    ///
    /// # Errors
    /// 要读回时读不出来。
    fn encode_hardware_gpu(
        &mut self,
        frame: &dyn GpuFrame,
        bps: u64,
        changed: bool,
    ) -> Result<Hw, Error> {
        let (w, h) = frame.size();
        // 采集在哪块显卡上：打开编码器时先在这块显卡上找（见 [`capture_adapter`]）
        if let GpuHandle::D3d11Texture { adapter_luid, .. } = frame.handle() {
            note_capture_adapter(adapter_luid);
        }
        let Some(reopen) = self.hardware_ready(usize::from(w), usize::from(h), bps) else {
            return Ok(Hw::Off);
        };
        let bps = self.hw_bps(bps, usize::from(w), usize::from(h));
        self.hw_last_bps = bps;
        let Some((bps, plan)) = self.hw_plan(
            changed,
            self.force_key || reopen,
            bps,
            usize::from(w),
            usize::from(h),
        ) else {
            return Ok(Hw::Skipped);
        };
        let force_key = self.force_key || reopen;
        let handle = frame.handle();
        let input = self.gpu_input(&handle);
        let direct = match input {
            GpuInput::AsIs => Some(InputPath::AsIs),
            GpuInput::GpuCopy => Some(InputPath::GpuCopy),
            GpuInput::Readback(_) => None,
        };
        self.note_gpu_input(&input);
        if let Some(path) = direct {
            self.timing.input = path;
            let (got, (copy_us, wait_us)) = self.hw.as_mut().map_or((Ok(None), (0, 0)), |enc| {
                let got = enc.encode_gpu(frame, bps, force_key);
                (got, enc.take_input_timing())
            });
            // 在显卡上拷贝也是交命令、等锁（`wait_us` 是其中等采集那边放开纹理的部分），记在“准备画面”里，
            // 和读回时一样：编码器本身的时间（`encode_us`）不含它
            self.convert_us = self.convert_us.saturating_add(copy_us);
            self.timing.wait_us = self.timing.wait_us.saturating_add(wait_us);
            // 失败了、编码器改说读回：在显卡上准备画面没成，编码器本身没坏（见 `HardwareEncoder::encode_gpu`），
            // 这一帧改为读回再交；还说直接交的是编码器出错，照常改用软件编码
            match got.is_err().then(|| self.gpu_input(&handle)) {
                Some(now @ GpuInput::Readback(_)) => self.note_gpu_input(&now),
                Some(GpuInput::AsIs | GpuInput::GpuCopy) | None => {
                    return Ok(self.hardware_result(reopen, force_key, plan, got));
                }
            }
        }
        self.timing.input = InputPath::Readback;
        let reading = std::time::Instant::now();
        let nv12 = frame.read_nv12()?;
        // 读回是在等显卡（和它的锁），不是 CPU 在算：单独记，CPU 过载的判断不算它
        self.timing.wait_us = self.timing.wait_us.saturating_add(micros_since(reading));
        self.convert_us = self.convert_us.saturating_add(micros_since(reading));
        let got = self
            .hw
            .as_mut()
            .map_or(Ok(None), |enc| enc.encode(nv12.data(), bps, force_key));
        Ok(self.hardware_result(reopen, force_key, plan, got))
    }

    /// 这一帧显卡画面怎么交给现在的硬件编码器。
    fn gpu_input(&self, handle: &GpuHandle) -> GpuInput {
        self.hw.as_ref().map_or_else(
            || GpuInput::Readback("没有硬件编码器".to_owned()),
            |e| e.gpu_input(handle),
        )
    }

    /// 显卡画面怎么交给硬件编码器，写进日志：和上一次写的不一样才写（一场会话里一般只写一次；
    /// 直接交失败改为读回时再写一次，带上原因）。
    fn note_gpu_input(&mut self, input: &GpuInput) {
        let text = match input {
            GpuInput::AsIs => InputPath::AsIs.describe().to_owned(),
            GpuInput::GpuCopy => format!("{}（不读回内存）", InputPath::GpuCopy.describe()),
            GpuInput::Readback(why) => format!("{}（{why}）", InputPath::Readback.describe()),
        };
        if self.gpu_input_note.as_deref() != Some(text.as_str()) {
            log::info!("视频编码：{text}");
            self.gpu_input_note = Some(text);
        }
    }

    /// CPU 画面缩到编码尺寸、转成 I420（放进 `planes`）。返回编码用的宽高（奇数尺寸裁掉一行一列）。
    fn rgb_planes(
        &mut self,
        screen: &Screen,
        shared: Option<&std::sync::Arc<Screen>>,
        size: (u16, u16),
    ) -> Result<(usize, usize), Error> {
        // 只缓存确有所有权标识的、无需补边或缩放的画面。静止细化时 Arc
        // 通常完全相同。变化帧只在上一幅像素仍在时增量转换，其他情况全转。
        let previous = std::mem::take(&mut self.plane_source);
        #[cfg(feature = "retain-rgb")]
        let _keep = self.plane_owner.take();
        if let Some(current) = shared.filter(|s| {
            size == (s.width(), s.height())
                && size.0 >= 2
                && size.1 >= 2
                && size.0.is_multiple_of(2)
                && size.1.is_multiple_of(2)
        }) {
            self.plane_source = std::sync::Arc::downgrade(current);
            #[cfg(feature = "retain-rgb")]
            if current.pixels().len() <= 1920 * 1080 {
                self.plane_owner = Some(std::sync::Arc::clone(current));
            }
            if let Some(old) = previous
                .upgrade()
                .filter(|s| (s.width(), s.height()) == size)
            {
                let dimensions = (usize::from(size.0), usize::from(size.1));
                if !std::sync::Arc::ptr_eq(&old, current) {
                    color::update_i420(
                        old.pixels(),
                        current.pixels(),
                        dimensions.0,
                        &mut self.planes,
                    );
                }
                return Ok(dimensions);
            }
            if self.restored_size == Some(size) {
                let width = usize::from(size.0);
                color::capture_i420(current.pixels(), width, &mut self.planes);
                return Ok((width, usize::from(size.1)));
            }
        }
        let shrunk;
        let screen = if size == (screen.width(), screen.height()) {
            screen
        } else {
            let scaling = std::time::Instant::now();
            shrunk = screen.downscale(size.0, size.1)?;
            self.timing.scale_us = micros_since(scaling);
            &shrunk
        };
        let (w, h, pixels) = even_pixels(screen);
        color::rgb_to_i420(
            &pixels,
            w,
            &mut self.planes.0,
            &mut self.planes.1,
            &mut self.planes.2,
        );
        Ok((w, h))
    }

    /// 编一帧（CPU 画面或显卡画面）。
    fn encode_input(
        &mut self,
        input: Input<'_>,
        changed: bool,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        // 这一次没有转换（画面没变、只取硬件攒着的帧）时报 0，不沿用上一次的
        // （以前沿用：统计里出现“编码 31 ms（其中颜色转换 184 ms）”这种转换比总时间还大的数）
        self.deferred = false;
        let single_step = std::mem::take(&mut self.retry_refine)
            && !changed
            && !self.force_key
            && self.resize_reason.is_none()
            && !self.rate_stale
            && self.burst_limit.is_none()
            && self
                .refine_rate
                .is_some_and(|needed| self.link_bps.is_some_and(|rate| rate >= needed));
        self.refine_rate = None;
        // 重试不增加待补帧数。暂缓、无输出或异常也不能重新排一轮。
        self.convert_us = 0;
        self.timing = EncodeTiming::default();
        self.last_budget = budget;
        #[cfg(feature = "retain-rgb")]
        if !matches!(input, Input::Rgb(_, Some(_))) {
            self.plane_owner = None;
        }
        let size = match input {
            // CPU 画面：按发送端定的比例和控制端窗口算编码尺寸（见 peerdesk_core::scale::encode_size）
            Input::Rgb(screen, _) => encode_size(
                (screen.width(), screen.height()),
                self.scale_permille,
                self.view,
            ),
            // 显卡画面：采集端已经按编码尺寸准备好了
            Input::Gpu(frame) => frame.size(),
            // 内容描述：和 CPU 画面一样按比例和窗口算
            Input::Described(content) => encode_size(content.size, self.scale_permille, self.view),
        };
        // 按“上一次编出来的尺寸”判断，和用的是硬件还是软件编码器无关
        let fresh = self.encoded_size != Some(size);
        // 编码分辨率、控制端窗口变了：尺寸真的变了，关键帧的原因写它
        if let Some(why) = self.resize_reason.take() {
            if fresh && self.key_reason.is_empty() {
                self.key_reason = why;
            }
        }
        // 已获正常准入。首图还没有成功输出时 encoded_size 仍旧，不能仅凭 fresh
        // 就把同一画面再提交一遍。只试取一次，不等、不强制清空硬件队列。
        // 没有结果则仍可正常提交，兼容确实需要下一幅输入才出图的硬件。
        if self.collect_first && fresh && !changed && !self.force_key {
            if let Some(id) = self.pending_first_key(size) {
                let polled = self.poll_hardware(Some(id));
                // vt_ids,0,N 也会出现在原任务的等待窗口里。只在此处单列跨任务回收。
                #[cfg(feature = "input-trace")]
                {
                    let event = match &polled {
                        Hw::Frame(data, _, _) if !data.is_empty() => "vt_first_hit",
                        Hw::Frame(..) => "vt_first_drop",
                        Hw::Pending => "vt_first_wait",
                        Hw::Off | Hw::Skipped => "vt_first_failed",
                    };
                    log::info!(target: "peerdesk::input_trace", "{event},{id},{}", self.frame_id);
                }
                if let Hw::Frame(data, key, _) = polled {
                    self.timing.hardware = true;
                    self.still = self.still.saturating_add(1);
                    return Ok((!data.is_empty())
                        .then(|| self.finish(&data, key, size, false, true, None)));
                }
            }
        }
        if !fresh && !changed && !self.force_key {
            // 画面停下了：先等一会儿，确认真的停了再补清晰。
            self.still = self.still.saturating_add(1);
            // 硬件编码器还攒着之前交的帧：先把它们取回来
            if !self.hw_sent.is_empty() {
                return Ok(match self.poll_hardware(None) {
                    Hw::Frame(data, key, fresh) if !data.is_empty() => {
                        Some(self.finish(&data, key, size, false, fresh, None))
                    }
                    Hw::Frame(..) | Hw::Pending | Hw::Skipped | Hw::Off => None,
                });
            }
            if (self.refine_left == 0 && !single_step) || !self.stopped() {
                if self.hw.is_none() {
                    let outcome = if self.refine_left == 0 {
                        "inactive"
                    } else {
                        "wait"
                    };
                    encode_log::record(
                        self.frame_id,
                        self.frame_at,
                        format_args!("outcome={outcome}"),
                    );
                }
                return Ok(None);
            }
        } else {
            // 停过一阵之后的第一帧变化：不按停下前最后一帧变化推 QP（见 qp::QpControl::on_still）
            if changed && self.stopped() {
                self.qp.on_still();
            }
            self.still = 0;
            self.changed_at = self.frame_at;
        }
        self.timing.width = size.0;
        self.timing.height = size.1;
        let bps = self.encode_bps(budget);
        // 有硬件编码器就用它（快得多、几乎不占 CPU）；没有或失败时用 OpenH264
        let converting = std::time::Instant::now();
        let (w, h, hw) = match input {
            Input::Rgb(screen, shared) => {
                #[cfg(feature = "input-trace")]
                let source_alive = self.plane_source.strong_count() > 0;
                let (w, h) = self.rgb_planes(screen, shared, size)?;
                #[cfg(feature = "input-trace")]
                log::info!(target: "peerdesk::input_trace", "convert,0,{}", u8::from(source_alive));
                self.convert_us = micros_since(converting);
                let encoding = std::time::Instant::now();
                let hw = self.encode_hardware(w, h, bps, changed);
                self.timing.encode_us = micros_since(encoding);
                (w, h, hw)
            }
            Input::Gpu(frame) => {
                self.timing.nv12_direct = true;
                let encoding = std::time::Instant::now();
                let hw = self.encode_hardware_gpu(frame, bps, changed)?;
                // 读回或在显卡上拷贝的时间记在“准备画面”（`convert_us`）里，其余是编码器本身
                self.timing.encode_us = micros_since(encoding).saturating_sub(self.convert_us);
                (usize::from(size.0), usize::from(size.1), hw)
            }
            // 内容描述没有像素：不转换，也不走硬件（模型后端接在软件后端的位置上）
            Input::Described(_) => (usize::from(size.0), usize::from(size.1), Hw::Off),
        };
        self.timing.hardware = !matches!(hw, Hw::Off);
        self.timing.set_failures = self.hw.as_mut().map_or(0, |e| e.take_set_failures());
        match hw {
            Hw::Frame(data, key, fresh_hw) if !data.is_empty() => {
                self.timing.convert_us = self.convert_us.saturating_sub(self.timing.scale_us);
                return Ok(Some(self.finish(&data, key, size, changed, fresh_hw, None)));
            }
            // 还没编好，或编码器丢了这一帧：这一次没有帧发（之后再取）
            Hw::Frame(..) | Hw::Pending => {
                self.timing.convert_us = self.convert_us.saturating_sub(self.timing.scale_us);
                return Ok(None);
            }
            // 决定不编。显卡画面是先定怎么编、再准备画面，这一次什么都没干：不算编码任务（宽高为 0，和只取硬件
            // 攒着的帧那几次一样），不然诊断里多出一次“准备画面 0 ms、交法是默认的 CPU 转换”的任务。
            // CPU 画面定之前已经转过颜色，那是真花的时间，照实报。
            Hw::Skipped => {
                if matches!(input, Input::Gpu(_)) {
                    self.timing.width = 0;
                    self.timing.height = 0;
                }
                self.timing.convert_us = self.convert_us.saturating_sub(self.timing.scale_us);
                return Ok(None);
            }
            Hw::Off => {}
        }
        if let Input::Gpu(frame) = input {
            self.plane_source = std::sync::Weak::new();
            // 软件编码：显卡画面读回一次（只拷贝、拆平面，不转颜色、不缩放）
            self.timing.input = InputPath::Readback;
            let reading = std::time::Instant::now();
            let nv12 = frame.read_nv12()?;
            // 读回是在等显卡（和它的锁），不是 CPU 在算；后面拆平面才是 CPU 的活
            self.timing.wait_us = self.timing.wait_us.saturating_add(micros_since(reading));
            color::nv12_to_i420(
                nv12.data(),
                w,
                h,
                &mut self.planes.0,
                &mut self.planes.1,
                &mut self.planes.2,
            );
            self.convert_us = self.convert_us.saturating_add(micros_since(reading));
        }
        self.timing.convert_us = self.convert_us.saturating_sub(self.timing.scale_us);
        let encoding = std::time::Instant::now();
        // 后端按实际编的尺寸配置：奇数的宽高在转换时已经补成偶数（`w`、`h`），帧头里写的还是原来的 `size`
        let coded = (
            u16::try_from(w).unwrap_or(u16::MAX),
            u16::try_from(h).unwrap_or(u16::MAX),
        );
        let previous_size = self.soft.size();
        let fresh = previous_size != Some(coded);
        // 尺寸变了（或上一帧出错复位了）：重新配置，从关键帧开始；否则只告诉后端现在的码率、帧率。
        self.bps = self.encode_bps(budget);
        let rates = Rates {
            bps: self.bps,
            fps: self.fps,
        };
        if fresh {
            self.soft
                .reconfigure(coded, rates)
                .map_err(|_| Error::Inconsistent("创建 H.264 编码器失败"))?;
        } else {
            self.soft
                .set_rates(rates)
                .map_err(|_| Error::Inconsistent("H.264 编码失败"))?;
        }
        let area = match input {
            Input::Rgb(screen, _) if changed && !fresh && !self.force_key => {
                Some(self.area.observe(screen))
            }
            Input::Rgb(screen, _) if fresh || self.force_key => {
                let _ = self.area.observe(screen);
                None
            }
            // 内容描述：抽样已经在描述里，比较和记账走同一段代码
            Input::Described(c) if changed && !fresh && !self.force_key => Some(
                self.area
                    .observe_sample(c.size, &c.area_pixels, &c.area_detail),
            ),
            Input::Described(c) if fresh || self.force_key => {
                let _ = self
                    .area
                    .observe_sample(c.size, &c.area_pixels, &c.area_detail);
                None
            }
            Input::Rgb(..) | Input::Gpu(_) | Input::Described(_) => None,
        };
        // 交给软件后端的是转好的平面，还是内容描述里这个编码尺寸的那一份
        let source = match input {
            Input::Described(c) => Some((
                c.version,
                c.luma_at(coded).ok_or(Error::InvalidArgument(
                    "内容描述里没有这个编码尺寸的亮度抽样",
                ))?,
            )),
            Input::Rgb(..) | Input::Gpu(_) => None,
        };
        // 这一帧的 QP（见 qp 模块）：关键帧按大帧规则装进时限，在变的帧跟着目标，停下的帧往下补
        let kind = if fresh || self.force_key {
            qp::Kind::Key
        } else if changed {
            qp::Kind::Change
        } else {
            qp::Kind::Refine
        };
        let pixels = u64::from(size.0).saturating_mul(u64::from(size.1));
        let target = u64::try_from(budget).unwrap_or(u64::MAX);
        let usual = self.burst_bytes(kind, target, self.bps);
        let (target, key_allowed, mut direct) = self.qp.startup_budget(
            kind,
            pixels,
            target,
            usual,
            self.service.map(|s| s.startup()).unwrap_or_default(),
        );
        let limit = if self
            .burst_limit
            .is_some_and(|bytes| u64::try_from(bytes) == Ok(key_allowed))
        {
            "input"
        } else if self.big_frame_us == 0 {
            "unlimited"
        } else if self.rate_stale && kind != qp::Kind::Refine {
            "stale"
        } else {
            "rate"
        };
        let cap = self.wide_cap(self.bps);
        self.qp.set_limits(cap, self.refine_step());
        let queue = match self.service {
            Some(s) if s.queue_full() => self.qp.full_queue(
                s.prior_parity(),
                |input, actual| s.covers_growth(input, actual, target),
                |n| s.can_repeat(n),
            ),
            // 空报告可能只在催更早的参考。只有上一帧独自在途才把超支归给它。
            Some(s) if !s.queue_sampled() => match s.pending() {
                peerdesk_core::media::PendingReference::Previous => qp::Queue::Unreported,
                peerdesk_core::media::PendingReference::Earlier
                | peerdesk_core::media::PendingReference::Partial
                | peerdesk_core::media::PendingReference::Drained => qp::Queue::Unknown,
            },
            Some(s) if kind == qp::Kind::Refine && s.partial_sample() => qp::Queue::Recovering,
            Some(_) => qp::Queue::Below,
            None => qp::Queue::Unknown,
        };
        let qp_budget = qp::Budget {
            target,
            key_allowed,
            queue,
        };
        // 上一帧没确认、还有排队或没有回报时照旧按预算一级级降
        self.qp.set_direct(
            self.direct_refine && !self.rate_stale && self.service.is_some_and(|s| s.idle()),
        );
        // 变了的抽样点（QP 表里它们不算静止的部分，见 qp::QpMap）
        let moved = area.is_some().then(|| self.area.changed());
        let mut choice = match self.coarse_qp.take() {
            Some(q) => qp::Choice {
                source: "override",
                candidate: q,
                qp: self.qp.capped(kind, q),
                step: None,
                refine: "",
            },
            None if kind == qp::Kind::Key && self.key_qp.is_some() => {
                let q = self.key_qp.unwrap_or(qp::MAX_QP);
                direct = true;
                qp::Choice {
                    source: "sharp",
                    candidate: q,
                    qp: q.clamp(MIN_QP, qp::MAX_QP),
                    step: None,
                    refine: "",
                }
            }
            None => self
                .qp
                .choose(kind, qp_budget, pixels, area.map(|a| a.by_detail), moved),
        };
        if kind == qp::Kind::Change && choice.source != "override" {
            if let Some(short) = self.short_change(target, area.map(|a| a.by_detail)) {
                let budget = qp::Budget {
                    target: short,
                    ..qp_budget
                };
                let shorter =
                    self.qp
                        .choose(kind, budget, pixels, area.map(|a| a.by_detail), moved);
                let q = shorter.qp.min(SHORT_CHANGE_MAX_QP);
                if q > choice.qp {
                    (choice.qp, choice.source) = (q, "short");
                }
            }
        }
        self.timing.asked_qp = Some(choice.qp);
        self.timing.qp_source = choice.source;
        self.timing.refine = match choice.refine {
            "busy" if !self.direct_refine => "off",
            "busy" if self.rate_stale => "stale",
            other => other,
        };
        let plan = encode_log::Plan {
            kind,
            fresh,
            force_key: self.force_key,
            rate_from_sender: self.rate_bps.is_some(),
            bps: self.bps,
            target,
            limit,
            allowed: key_allowed,
            cap,
            choice,
        };
        let qp = choice.qp;
        // 补清晰补不动了（降一步的量链路一次装不下，见 qp::REFINE_STEP_KEY_TIMES）：这个码率下就算补完，
        // 不再编（否则画面不动也一直按同一个 QP 编空帧）。画面再变时重新开始补。
        if kind == qp::Kind::Refine && !fresh && self.qp.top().is_some_and(|now| qp >= now) {
            self.refine_left = 0;
            if !single_step
                && self.scale_permille == peerdesk_core::scale::FULL_PERMILLE
                && self.big_frame_us != 0
                && self.link_bps.is_some()
            {
                self.refine_rate = choice
                    .step
                    .and_then(qp::Step::near_miss)
                    .map(|bytes| bytes.saturating_mul(8_000_000).div_ceil(REFINE_STEP_US));
            }
            encode_log::record(
                self.frame_id,
                self.frame_at,
                format_args!("outcome=no_improvement {plan}"),
            );
            return Ok(None);
        }
        let quote = refine::Quote(self.refine_estimate(choice, target));
        if quote.0.is_some_and(|q| self.defer_refine(q)) {
            self.deferred = !single_step;
            encode_log::record(
                self.frame_id,
                self.frame_at,
                format_args!("outcome=defer_refine {plan}{quote}"),
            );
            return Ok(None);
        }
        // 已核实能一次送清的原尺寸关键帧按选定的 QP 初始化，其余仍省掉额外的初始化。
        // 后端新开之后第一帧只能按它的默认 QP 编、要别的就得多编一次初始化时（见 BackendTraits::first_frame_qp，
        // openh264 就是这样）：只有要明显更粗（窄带宽上的大帧规则）才值得多编这一次；要更细或差不多时就按默认的编，
        // 之后补清晰补上（局域网上省掉一次编码：会话开头本来就忙）。
        let default_qp = self.soft.info().traits.first_frame_qp;
        let qp = match default_qp {
            Some(default) if fresh && !direct && qp < default.saturating_add(PRIME_ABOVE) => {
                default
            }
            Some(_) | None => qp,
        };
        let detail = if kind == qp::Kind::Refine
            && !single_step
            && source.is_none()
            && !self.rate_stale
            && self.burst_limit.is_none()
            && self.scale_permille == peerdesk_core::scale::FULL_PERMILLE
            && self.qp.top() == Some(qp::DEFAULT_LAYER_QP)
            && self.service.is_none_or(|s| s.idle())
        {
            self.try_static_detail(budget)
        } else {
            None
        };
        let refined = detail.is_some();
        // 静止预览恢复原尺寸时，后续 P 帧可能一直跳过关键帧中的静止块。
        // 只在原计划会受初始化默认值限制时试一次，不扩大本次额度。
        let restore = self.static_restore
            && !changed
            && !direct
            && source.is_none()
            && self.scale_permille == peerdesk_core::scale::FULL_PERMILLE
            && previous_size.is_some_and(|(w, h)| w < coded.0 && h < coded.1)
            && default_qp == Some(qp)
            && choice.qp < qp
            && self.burst_limit.is_none()
            && !self.rate_stale
            && self.service.is_none_or(|s| !s.queue_full())
            && self.planes.0.len() <= 1920 * 1080;
        let mut retry_cost = 0;
        let detail = if restore {
            let started = std::time::Instant::now();
            let trial = self
                .submit_soft(None, budget, qp::MIN_QP, true)
                .ok()
                .filter(|out| out.key && self.restore_fits(out.data.len(), budget, key_allowed));
            if trial.is_none() {
                // 超额的关键帧已经改变后端参考，重建后才能按原计划发送。
                self.soft
                    .reconfigure(coded, rates)
                    .map_err(|_| Error::Inconsistent("重置 H.264 编码器失败"))?;
                retry_cost = micros_since(started);
            }
            trial
        } else {
            detail
        };
        let restored = restore && detail.is_some();
        let qp = if refined || restored { qp::MIN_QP } else { qp };
        let asked = qp;
        let prime = fresh && default_qp.is_some_and(|q| q != asked);
        let mut first = detail
            .map_or_else(
                || self.submit_soft(source, budget, qp, self.force_key || fresh),
                Ok,
            )
            .inspect_err(|_| {
                encode_log::record(
                    self.frame_id,
                    self.frame_at,
                    format_args!("outcome=first_error {plan} asked={asked} prime={prime}"),
                )
            })?;
        // 多编的那一次是初始化的开销（和打开编码器一样），不算进编码耗时：帧率调节按编码耗时判断 CPU
        // 跟不跟得上，算进去的话每次新开编码器都像 CPU 过载（实测 100 帧时被降到 50 帧）。
        first.timing.compute_us = first.timing.compute_us.saturating_add(retry_cost);
        let primed = first.timing.setup_us > 0;
        let mut computed = first.timing.compute_us;
        let (mut key, mut data) = (first.key, first.data);
        let mut qp = qp;
        // 整屏变化（切换窗口这类“场景切换”）编出来远超大帧时限：上一帧的大小推算不出这种帧。按它的实际大小
        // 推一个装得进的 QP 重编（照 libvpx 屏幕内容实时模式的 vp9_encodedframe_overshoot）。openh264 编完
        // 参考帧就更新了，不能原样重编，只能重编成关键帧——整屏都换了，关键帧和增量帧差不多大。openh264 自己
        // 检测到场景切换出的关键帧（用的还是我们给的 QP）也一样处理。
        let whole = area.is_none_or(|a| a.by_points >= qp::LARGE_CHANGE_PERMILLE);
        let bytes = u64::try_from(data.len()).unwrap_or(u64::MAX);
        let eligible = kind == qp::Kind::Change && whole && self.big_frame_us != 0;
        let retry_qp = eligible
            .then(|| self.qp.overshoot_qp(bytes, qp, key_allowed))
            .flatten();
        let mut retry_us = None;
        if let Some(q) = retry_qp.filter(|q| self.qp.allows(*q)) {
            let again = self.submit_soft(source, budget, q, true).inspect_err(|_| {
                encode_log::record(
                    self.frame_id,
                    self.frame_at,
                    format_args!(
                        "outcome=retry_error {plan} asked={asked} first_bytes={bytes} retry_qp={q}"
                    ),
                )
            })?;
            retry_us = Some(again.timing.compute_us);
            computed = computed.saturating_add(again.timing.compute_us);
            (key, data) = (again.key, again.data);
            qp = q;
            self.key_reason = "整屏变化编出来远超大帧时限，按实际大小重编成关键帧";
        }
        #[cfg(feature = "input-trace")]
        log::info!(target: "peerdesk::input_trace", "soft_us,0,{computed}");
        self.timing.encode_us = if primed {
            computed
        } else {
            micros_since(encoding)
        };
        // 只有这次静止升档实际成功，才沿用共享图转换。后续关键帧重新判定。
        if key {
            self.restored_size = restored.then_some(size);
        }
        let kind = if key { qp::Kind::Key } else { kind };
        // 这一帧编了画面的哪些地方（更新 QP 表）：关键帧整幅，变化帧按抽样点，补清晰的帧画面没变；没抽样时不知道
        let coded = match (kind, area) {
            (qp::Kind::Key, _) => qp::Coded::Whole(self.area.detail()),
            (qp::Kind::Change, Some(_)) => {
                qp::Coded::Changed(self.area.changed(), self.area.detail())
            }
            (qp::Kind::Refine, _) => qp::Coded::Unchanged,
            (qp::Kind::Change, None) => qp::Coded::Unknown,
        };
        let actual = u64::try_from(data.len()).unwrap_or(u64::MAX);
        if refined {
            // 整幅补足的开销不能归给原计划中的单步。
            self.refine_cost = refine::History::default();
        } else {
            self.refine_cost.observe(kind, choice, target, actual, area);
        }
        self.qp
            .commit_frame(kind, actual, qp, pixels, coded, qp_budget);
        let converged = self.qp.converged();
        self.soft_converged = Some(converged);
        let retry = if retry_us.is_some() {
            "encoded"
        } else if retry_qp.is_some() {
            "blocked_by_cap"
        } else if eligible {
            "not_needed"
        } else {
            "ineligible"
        };
        encode_log::record(self.frame_id, self.frame_at, format_args!(
            "outcome=encoded {plan} asked={asked} prime={prime} setup_us={} first_us={} first_key={} first_bytes={bytes} whole={whole} retry={retry} retry_qp={} retry_us={} final_qp={qp} final_bytes={} key={key} converged={converged} detail={refined}{quote} area_points={} area_detail={}",
            first.timing.setup_us, first.timing.compute_us, first.key, encode_log::Value(retry_qp),
            encode_log::Value(retry_us), data.len(),
            encode_log::Value(area.map(|a| a.by_points)), encode_log::Value(area.map(|a| a.by_detail))
        ));
        let frame = self.finish(&data, key, size, changed, fresh, Some(qp));
        if single_step && kind == qp::Kind::Refine && !key {
            self.refine_left = 0;
        }
        Ok(Some(frame))
    }

    /// 只有单个在途请求时，最近提交号才一定是队首。用实际硬编尺寸核对，
    /// 防止换尺寸时把旧会话的帧挂到新帧头上。
    fn pending_first_key(&self, size: (u16, u16)) -> Option<u64> {
        let enc = self.hw.as_ref()?;
        if !self.wake_enabled
            || self.hw_sent.len() != 1
            || self.hw_sent.front() != Some(&true)
            || enc.size() != (u32::from(size.0), u32::from(size.1))
        {
            return None;
        }
        enc.submission_ids().0.filter(|id| *id != 0)
    }

    /// 画面没变时取硬件攒着的帧。普通补清停了一阵可强制交出，首图试取不能强制。
    fn poll_hardware(&mut self, first: Option<u64>) -> Hw {
        let idle = first.is_none() && self.stopped();
        let Some(enc) = self.hw.as_mut() else {
            return Hw::Off;
        };
        let mut got = enc.poll();
        if matches!(got, Ok(None)) && idle {
            got = enc.drain().and_then(|()| enc.poll());
        }
        self.timing.completed = enc.submission_ids().1;
        if let (Some(id), Ok(Some((data, key)))) = (first, &got) {
            if self.timing.completed != Some(id) || (!data.is_empty() && !*key) {
                self.hardware_failed("首图与待取关键帧不符");
                return Hw::Off;
            }
        }
        self.timing.awaiting_output =
            self.wake_enabled && self.hw_sent.len() > usize::from(matches!(got, Ok(Some(_))));
        match got {
            Ok(Some((data, key))) => self.hardware_output(data, key, false),
            Ok(None) => Hw::Pending,
            Err(why) => {
                self.hardware_failed(&why);
                Hw::Off
            }
        }
    }

    /// 编好一帧之后：更新补清晰的状态，加上帧头。
    fn finish(
        &mut self,
        data: &[u8],
        key: bool,
        size: (u16, u16),
        changed: bool,
        fresh: bool,
        qp: Option<u8>,
    ) -> EncodedFrame {
        if key {
            // 为什么出了关键帧：要求的原因，或者第一帧 / 尺寸变了，或者编码器自己出的
            self.timing.key_reason = if !self.key_reason.is_empty() {
                std::mem::take(&mut self.key_reason)
            } else if fresh || self.encoded_size != Some(size) {
                "第一帧或尺寸变了"
            } else {
                "编码器自己出的"
            };
        }
        self.force_key = false;
        self.encoded_size = Some(size);
        let pixels = u64::from(size.0).saturating_mul(u64::from(size.1));
        // 硬件编码：QP 不是我们给的（或者要核对给的有没有照办），从码流里读
        let read = qp.is_none().then(|| self.hw_slice.frame(data));
        self.timing.qp = qp.or_else(|| read.and_then(|r| r.qp));
        self.timing.filler_bytes =
            read.map_or(0, |r| u32::try_from(r.filler_bytes).unwrap_or(u32::MAX));
        self.timing.budget_bytes = u32::try_from(self.last_budget).unwrap_or(u32::MAX);
        // 编码器自己管码控的帧（不是我们逐帧给 QP 的）：之后核对它有没有跟着码率走
        self.hw_out_was_own_rc = read.is_some() && self.hw_out_qp.is_none();
        if let Some((kind, asked)) = self.hw_out_qp.take() {
            self.hardware_qp_frame(
                if key { qp::Kind::Key } else { kind },
                asked,
                data.len(),
                pixels,
                read.and_then(|r| r.qp),
            );
        }
        // 画面在变：之后要补清晰；没变：这是补清晰的一帧。
        // 软件编码、逐帧给 QP 的硬件编码按我们给的 QP 判断补完没有（补到最小 QP，照 Chromium）；
        // 自己管码控、要我们帮着管的硬件编码按码流里读到的 QP 判断收敛（见 converge 模块）；
        // 不要帮的（VideoToolbox、VA-API）按原来的规则：补 REFINE_FRAMES 帧，或者帧很小就停。
        self.refine_left = match self.soft_converged.take() {
            Some(true) => 0,
            Some(false) => u8::MAX,
            None if changed || fresh || key => {
                self.hw_refine.reset();
                self.hw_boost.reset();
                if self.hw_needs_help {
                    u8::MAX
                } else {
                    REFINE_FRAMES
                }
            }
            None if self.hw_needs_help => {
                self.hardware_refine_frame(data.len(), pixels, read.unwrap_or_default())
            }
            None => self.legacy_refine_frame(data.len(), read.unwrap_or_default()),
        };
        if let (Some(read), false, true, true) =
            (read, key, self.hw_out_was_own_rc, self.hw_needs_help)
        {
            self.hardware_rate_check(data.len(), read.qp);
        }
        let header = FrameHeader {
            codec: Codec::H264,
            key,
            width: size.0,
            height: size.1,
        };
        EncodedFrame {
            payload: header.frame(data),
            key,
            qp,
        }
    }

    /// 逐帧给 QP 的硬件编码器出了一帧：记进 QP 控制器，定补清晰补完没有；核对码流里的 QP 是不是我们要的。
    fn hardware_qp_frame(
        &mut self,
        kind: qp::Kind,
        asked: u8,
        bytes: usize,
        pixels: u64,
        got: Option<u8>,
    ) {
        // 异步编码时，此处才知道实际输出的片 QP，不能拿本次请求代替。
        self.hw_clarity.observe(kind, got);
        // 硬件路径不抽样：不知道编了哪些地方，按整幅画面估计
        self.qp.on_frame(
            kind,
            u64::try_from(bytes).unwrap_or(u64::MAX),
            asked,
            pixels,
            qp::Coded::Unknown,
        );
        let floor = self
            .hw
            .as_ref()
            .and_then(|e| e.qp_floor())
            .unwrap_or(MIN_QP);
        self.soft_converged = Some(asked <= floor.max(MIN_QP));
        // 编码器没照我们要的 QP 编（差得多，连续几帧）：它不认逐帧 QP。记日志，改回它自己的码控（重开，出一个关键帧）。
        // 读不出 QP 的帧不算对上也不算对不上。
        match got {
            Some(got) if got.abs_diff(asked) > HW_QP_TOLERANCE => self.hw_qp_miss += 1,
            Some(_) => self.hw_qp_miss = 0,
            None => {}
        }
        if self.hw_qp_miss >= HW_QP_MISS_LIMIT {
            log::warn!(
                "视频编码：硬件编码器没有按我们给的 QP 编（要 {asked}，码流里是 {got:?}，连续 {HW_QP_MISS_LIMIT} 帧），改回它自己的码控"
            );
            if let Some(enc) = self.hw.as_mut() {
                enc.give_up_qp();
            }
            self.hw = None;
            self.hw_sent.clear();
            self.hw_sent_qp.clear();
            self.hw_qp_miss = 0;
            self.soft_converged = None;
            self.key_reason = "硬件编码器不认逐帧 QP，改回它自己的码控";
        }
    }

    /// 自己管码控的硬件编码器出了一帧：它有没有跟着我们给的码率走。没跟（见 [`converge::RateFollow`]）就按现在的码率重开，
    /// 下一帧是关键帧。重开之后“打开时的码率”就是现在的，不会连着重开。
    fn hardware_rate_check(&mut self, bytes: usize, qp: Option<u8>) {
        let (asked, opened) = (self.hw_last_bps, self.hw_open_bps);
        let Some(mismatch) = self
            .hw_follow
            .on_frame(bytes, self.last_budget, qp, asked, opened)
        else {
            return;
        };
        let (budget, frames) = (self.last_budget, converge::FOLLOW_FRAMES);
        log::warn!(
            "视频编码：硬件编码器没有跟着码率走（打开时 {} kbps，现在要 {} kbps，连续 {frames} 帧{}；这一帧 {bytes} B、预算 {budget} B、QP {qp:?}）：运行中改码率对它不起作用，按现在的码率重开",
            opened / 1000,
            asked / 1000,
            match mismatch {
                converge::Mismatch::Starved => "不到预算的一半而且 QP 还高",
                converge::Mismatch::Overfed => "超过预算的两倍",
            }
        );
        self.hw = None;
        self.hw_sent.clear();
        self.hw_sent_qp.clear();
        self.key_reason = "硬件编码器不跟码率，按现在的码率重开";
    }

    /// 自己管码控的硬件编码器出了一个补清晰的帧：还要不要接着补（返回新的 `refine_left`）。每次结束都记一行结论。
    fn hardware_refine_frame(&mut self, bytes: usize, pixels: u64, read: slice_qp::FrameQp) -> u8 {
        self.hw_boost.on_refine(bytes, self.last_budget);
        let Some(verdict) =
            self.hw_refine
                .on_refine(read.qp, bytes, read.filler_bytes, pixels, self.fps)
        else {
            return u8::MAX;
        };
        let (frames, total, first, last) = self.hw_refine.progress();
        let (why, kb, filler, boost) = (
            verdict.text(),
            total / 1000,
            read.filler_bytes,
            self.hw_boost.permille(),
        );
        log::info!(
            "视频编码：补清晰结束（{why}）：{frames} 帧共 {kb} KB，QP {first:?} → {last:?}，最后一帧 {bytes} B（其中填充 {filler} B），码率抬到 {boost}‰"
        );
        self.hw_refine.reset();
        0
    }

    /// 不要我们帮着管码控的硬件编码器（VideoToolbox、VA-API，见 [`HardwareEncoder::own_rate_control_needs_help`]）
    /// 出了一个补清晰的帧：按原来的规则定还要补几帧（返回新的 `refine_left`）——一帧小于 [`REFINE_DONE_BYTES`] 就停，
    /// 否则少一帧，补够 [`REFINE_FRAMES`] 帧停。码流里的 QP、填充数据只记账，结束时写一行日志，不影响什么时候停。
    fn legacy_refine_frame(&mut self, bytes: usize, read: slice_qp::FrameQp) -> u8 {
        self.hw_refine.record(read.qp, bytes);
        let left = if bytes < REFINE_DONE_BYTES {
            0
        } else {
            self.refine_left.saturating_sub(1)
        };
        // 只在这一帧让补清晰结束时写（已经停了之后才取回的攒着的帧不再写）
        if left == 0 && self.refine_left > 0 {
            let (frames, total, first, last) = self.hw_refine.progress();
            let why = if bytes < REFINE_DONE_BYTES {
                converge::Verdict::Tiny.text()
            } else {
                "按原来的规则停：补够了帧数"
            };
            let (kb, filler) = (total / 1000, read.filler_bytes);
            log::info!(
                "视频编码：补清晰结束（{why}）：{frames} 帧共 {kb} KB，QP {first:?} → {last:?}，最后一帧 {bytes} B（其中填充 {filler} B），码率没抬（原来的规则）"
            );
            self.hw_refine.reset();
        }
        left
    }

    /// 画面停下多少帧之后开始补清晰（约 [`REFINE_AFTER_US`]，按编码器的帧率；发送端没给时间时用）。
    const fn refine_after(&self) -> u32 {
        self.fps / 5
    }

    /// 画面停够了没有（够了才补清晰，再变时算“停过之后的第一帧变化”）。发送端给了时间（[`Pace::at`]）就按
    /// 停了多久算：发送端降帧率时帧来得稀，按帧数（编码器的帧率固定）会把 200 ms 算成 600 ms，补清晰晚开始。
    /// 没给时间（直接用编码器的测试、工具）按停了几帧。
    fn stopped(&self) -> bool {
        match (self.frame_at, self.changed_at) {
            (Some(now), Some(changed)) => now.since(changed) >= REFINE_AFTER_US,
            (Some(_) | None, None) | (None, Some(_)) => self.still >= self.refine_after(),
        }
    }

    /// 补清晰一帧最多补多少字节：链路 [`REFINE_STEP_US`] 传得完的量（按链路码率，不按扣过余量的编码码率）。
    /// 发送端没给链路码率、或者不限大帧时（`big_frame_us` 为 0）为 `None`，按大帧时限（见 qp::REFINE_STEP_KEY_TIMES）。
    fn refine_step(&self) -> Option<u64> {
        self.link_bps
            .filter(|_| self.big_frame_us != 0)
            .map(|bps| bps.saturating_mul(REFINE_STEP_US) / 8_000_000)
    }

    /// 大片变化的帧按 [`SHORT_CHANGE_US`] 占线该有多大；不收紧（没打开、变化小、本来就更小）时为 `None`。
    fn short_change(&self, target: u64, area_permille: Option<u64>) -> Option<u64> {
        if !self.short_changes || area_permille? < SHORT_CHANGE_AREA_PERMILLE {
            return None;
        }
        let bytes = self.link_bps?.saturating_mul(SHORT_CHANGE_US) / 8_000_000;
        (bytes < target).then_some(bytes)
    }

    fn restore_fits(&self, bytes: usize, budget: usize, key_allowed: u64) -> bool {
        bytes
            .checked_add(peerdesk_core::video::FRAME_HEADER_LEN)
            .is_some_and(|n| n <= budget)
            && u64::try_from(bytes).is_ok_and(|n| n <= key_allowed)
            && self.service.is_none_or(|s| {
                s.wire_bytes(bytes)
                    .is_some_and(|wire| wire <= s.available(REFINE_STEP_US))
            })
    }

    /// 原尺寸首次静止。试编时间随本次编码一并计入，回退时也不扣掉。
    fn try_static_detail(&mut self, budget: usize) -> Option<backend::EncodedOut> {
        let limit = self.refine_step()?;
        let service = self.service;
        let fits = |n: usize| match service {
            Some(s) => s
                .wire_bytes(n)
                .is_some_and(|wire| wire <= s.available(REFINE_STEP_US)),
            None => u64::try_from(n).is_ok_and(|bytes| bytes <= limit),
        };
        let token = self.soft_token.wrapping_add(1);
        let ask = FrameAsk {
            token,
            budget,
            qp: Some(qp::MIN_QP),
            keyframe: false,
        };
        let input = FrameInput::I420 {
            y: &self.planes.0,
            u: &self.planes.1,
            v: &self.planes.2,
        };
        let result = self.soft.try_static_detail(input, ask, &fits)?;
        self.soft_token = token;
        Some(result)
    }

    /// 把这一帧交给软件后端，按 `qp` 编；`keyframe` 要关键帧。`described` 为 `None` 时交 `planes` 里转好的平面，
    /// 否则交内容描述（版本号和这个编码尺寸的亮度抽样）。
    ///
    /// # Errors
    /// 后端出错（它已经复位，下一帧会重新配置、从关键帧开始）。
    fn submit_soft(
        &mut self,
        described: Option<(u64, &LumaDesc)>,
        budget: usize,
        qp: u8,
        keyframe: bool,
    ) -> Result<backend::EncodedOut, Error> {
        self.soft_token = self.soft_token.wrapping_add(1);
        let ask = FrameAsk {
            token: self.soft_token,
            budget,
            qp: Some(qp),
            keyframe,
        };
        let input = match described {
            Some((version, luma)) => FrameInput::Described {
                version,
                sample: &luma.sample,
                detail_permille: luma.detail_permille,
                mb_edges: &luma.mb_edges,
            },
            None => FrameInput::I420 {
                y: &self.planes.0,
                u: &self.planes.1,
                v: &self.planes.2,
            },
        };
        match self.soft.submit(input, ask) {
            Ok(Submitted::Ready(Finished::Frame(frame))) if frame.token == ask.token => Ok(frame),
            // 软件后端按 QP 同步编：不攒帧、不丢帧。别的回答都是后端违约
            Ok(Submitted::Ready(_) | Submitted::Pending) | Err(_) => {
                Err(Error::Inconsistent("H.264 编码失败"))
            }
        }
    }

    /// 首次变化可以按大帧时限取额，补清晰仍要保留单步空间。
    /// 只有显式借用时再收窄，不改变长期码率和链路样本的年龄。
    fn burst_bytes(&self, kind: qp::Kind, target: u64, bps: u64) -> u64 {
        let window = if self.big_frame_us == 0 {
            u64::MAX
        } else if self.rate_stale && kind != qp::Kind::Refine {
            target
        } else {
            bps.saturating_mul(self.big_frame_us) / 8_000_000
        };
        self.burst_limit
            .and_then(|n| u64::try_from(n).ok())
            .map_or(window, |limit| window.min(limit))
    }

    /// 编码用的码率：发送端给了（[`Pace::rate_bps`]）就用它；没给过时（直接用编码器的测试、工具）
    /// 按每帧预算 × 帧率换算。发送端的每帧预算按实际帧间隔给，帧来得稀时比“码率 ÷ 帧率”大，不能再乘帧率。
    fn encode_bps(&self, budget: usize) -> u64 {
        self.rate_bps
            .unwrap_or_else(|| {
                u64::try_from(budget)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(8)
                    .saturating_mul(u64::from(self.fps))
            })
            .clamp(MIN_BPS, self.max_bps)
    }
}

/// 硬件编码器在这个尺寸下的码率下限：码控窗口里至少放得下一帧（见 [`HW_FRAME_FLOOR_PIXELS_PER_BYTE`]）。
fn hw_floor_bps(w: usize, h: usize) -> u64 {
    let pixels = u64::try_from(w.saturating_mul(h)).unwrap_or(u64::MAX);
    let frame_bytes = pixels / HW_FRAME_FLOOR_PIXELS_PER_BYTE;
    frame_bytes
        .saturating_mul(8)
        .saturating_mul(1_000_000)
        .checked_div(BIG_FRAME_US)
        .unwrap_or(0)
}

/// 后端新开之后的第一帧，要比它的默认 QP 粗这么多以上才多编一次去改第一帧的 QP。
const PRIME_ABOVE: u8 = 4;

fn micros_since(t: std::time::Instant) -> u64 {
    u64::try_from(t.elapsed().as_micros()).unwrap_or(u64::MAX)
}

impl VideoEncoder for H264Encoder {
    fn codec(&self) -> Codec {
        Codec::H264
    }

    fn encode(
        &mut self,
        frame_id: u32,
        screen: &Screen,
        changed: bool,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        self.frame_id = frame_id;
        self.encode_input(Input::Rgb(screen, None), changed, budget)
    }

    fn encode_frame(
        &mut self,
        frame_id: u32,
        frame: &Frame,
        changed: bool,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        self.frame_id = frame_id;
        match frame {
            Frame::Rgb(screen) => {
                self.encode_input(Input::Rgb(screen, Some(screen)), changed, budget)
            }
            Frame::Gpu(gpu) => self.encode_input(Input::Gpu(gpu.as_ref()), changed, budget),
        }
    }

    fn encode_described(
        &mut self,
        frame_id: u32,
        content: &ContentDesc,
        changed: bool,
        budget: usize,
    ) -> Result<Option<EncodedFrame>, Error> {
        self.frame_id = frame_id;
        self.encode_input(Input::Described(content), changed, budget)
    }

    fn on_feedback(&mut self, _floor: u32, _mask: u32) {}

    fn convert_micros(&self) -> u64 {
        self.convert_us
    }

    fn timing(&self) -> EncodeTiming {
        EncodeTiming {
            rehearses: cfg!(feature = "soft") && self.can_rehearse(),
            ..self.timing
        }
    }

    fn on_lost(&mut self, _frame_id: u32) {
        // 之后的增量帧都参考了丢的那一帧，接收端解不了：下一帧编关键帧。
        self.force_key = true;
        self.key_reason = "有帧丢了（接收端解不了后面的帧）";
    }

    fn refine_status(&self) -> peerdesk_core::video::RefineStatus {
        if let Some(needed) = self.refine_rate {
            peerdesk_core::video::RefineStatus::WaitingForRate(needed)
        } else if self.deferred {
            peerdesk_core::video::RefineStatus::Deferred
        } else {
            self.wants_refine().into()
        }
    }

    fn wants_refine(&self) -> bool {
        // 硬件编码器还攒着帧时也要接着调用，把它们取回来
        self.force_key
            || self.resize_reason.is_some()
            || self.refine_left > 0
            || !self.hw_sent.is_empty()
    }

    fn backend(&self) -> String {
        self.backend_name()
    }

    fn set_scale(&mut self, permille: u16) {
        // 比例变了：CPU 画面的编码尺寸可能跟着变，画面不动也要编这一帧（例如升回原尺寸）；
        // 尺寸真的变了才出关键帧（显卡画面的尺寸由采集端决定，见 encode_input）
        if permille != self.scale_permille && self.encoded_size.is_some() {
            self.resize_reason = Some("编码分辨率变了");
        }
        self.scale_permille = permille;
    }

    fn set_view(&mut self, view: Option<(u16, u16)>) {
        let view = view.filter(|(w, h)| *w > 0 && *h > 0);
        if view != self.view && self.encoded_size.is_some() {
            self.resize_reason = Some("控制端窗口大小变了");
        }
        self.view = view;
    }

    fn set_refine_retry(&mut self, retry: bool) {
        self.retry_refine = retry;
    }

    fn set_key_qp(&mut self, qp: Option<u8>) {
        // 会话一直带着它，直到清晰帧发出去。只在第一次带来时要关键帧：异步硬编交进去还没取回时
        // 不能再要一个；编码器把它丢了会自己接着要（见 `hardware_output`）
        if qp.is_some() && self.key_qp.is_none() && !self.force_key {
            self.force_key = true;
            self.key_reason = "清晰起步";
        }
        self.key_qp = qp;
    }

    fn set_direct_refine(&mut self, on: bool) {
        self.direct_refine = on;
    }

    #[cfg(feature = "soft")]
    fn spare(&self) -> Option<Box<dyn VideoEncoder>> {
        if !self.can_rehearse() {
            return None;
        }
        Some(Box::new(Self {
            soft: self.soft.fresh()?,
            hw_open: self.hw_open,
            hw_off: self.hw_off,
            rehearsing: self.hw.is_some(),
            pressure: self.pressure.clone(),
            collect_first: self.collect_first,
            hw_failures: self.hw_failures,
            hw_retry_at: self.hw_retry_at,
            hw_retry_after: self.hw_retry_after,
            soft_reason: self.soft_reason.clone(),
            static_restore: self.static_restore,
            big_frame_us: self.big_frame_us,
            qp: self.qp.fresh(),
            ..Self::with_max_bps(self.fps, self.max_bps)
        }))
    }

    fn set_short_changes(&mut self, on: bool) {
        self.short_changes = on;
    }

    fn set_burst_limit(&mut self, bytes: Option<usize>) {
        self.burst_limit = bytes;
    }

    fn set_service_budget(&mut self, budget: Option<peerdesk_core::media::ServiceBudget>) {
        self.service = budget;
    }

    fn set_rate_stale(&mut self, stale: bool) {
        self.rate_stale = stale;
    }

    fn set_pace(&mut self, pace: Pace) {
        self.rate_bps = Some(pace.rate_bps);
        self.link_bps = Some(pace.link_bps);
        self.frame_at = Some(pace.at);
    }
}

/// H.264 解码器（OpenH264）。
#[cfg(feature = "soft")]
pub struct H264Decoder {
    last_nv12_bytes: usize,
    spare: Vec<u8>,
    decoder: Decoder,
    rgb: Vec<u8>,
    #[cfg(not(feature = "direct-rgb"))]
    screen: Option<Screen>,
    #[cfg(feature = "direct-rgb")]
    screen: Option<std::sync::Arc<Screen>>,
    // 前一幅可能仍在显示。只保留一个可回收槽，禁止修改未交回的像素。
    #[cfg(feature = "direct-rgb")]
    previous: Option<std::sync::Arc<Screen>>,
}

#[cfg(feature = "soft")]
impl std::fmt::Debug for H264Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H264Decoder").finish_non_exhaustive()
    }
}

#[cfg(feature = "soft")]
impl H264Decoder {
    /// 创建。
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            last_nv12_bytes: 0,
            spare: Vec::new(),
            decoder: Decoder::new().map_err(codec_error("创建 H.264 解码器失败"))?,
            rgb: Vec::new(),
            screen: None,
            #[cfg(feature = "direct-rgb")]
            previous: None,
        })
    }
}

#[cfg(feature = "soft")]
impl VideoDecoder for H264Decoder {
    fn prepare_output(&mut self) {
        // 仅预备上一幅实际解出的大小，永远不按未经验证的帧头分配。
        // 写入非零值让首次触页发生在空闲段。内存不足时仍走原有按需分配。
        let n = self.last_nv12_bytes;
        if n > 0 && self.spare.is_empty() && self.spare.try_reserve_exact(n).is_ok() {
            self.spare.resize(n, 128);
        }
    }

    fn synchronous_pixels(&self) -> bool {
        true
    }

    fn decode(&mut self, header: &FrameHeader, data: &[u8]) -> Result<Option<&Screen>, Error> {
        let Some(yuv) = self
            .decoder
            .decode(data)
            .map_err(codec_error("H.264 解码失败"))?
        else {
            return Ok(None);
        };
        let (dw, dh) = yuv.dimensions();
        let (w, h) = (usize::from(header.width), usize::from(header.height));
        if dw < w || dh < h {
            return Err(Error::Inconsistent("解出的画面比帧头说的小"));
        }
        #[cfg(feature = "direct-rgb")]
        if (dw, dh) == (w, h) {
            // 同步调用通常已放下当前帧。异步显示仍持有时，尝试回收再前一帧。
            let mut words = self
                .screen
                .take()
                .and_then(|current| match std::sync::Arc::try_unwrap(current) {
                    Ok(screen) => {
                        self.previous = None;
                        Some(screen)
                    }
                    Err(held) => self
                        .previous
                        .replace(held)
                        .and_then(std::sync::Arc::into_inner),
                })
                .filter(|screen| screen.pixels().len() == w * h)
                .map_or_else(|| vec![0u32; w * h], Screen::into_pixels);
            // 只在整幅重写时复用，裁边仍通过带行距的原始路径。
            yuv.write_rgba8(bytemuck::cast_slice_mut(&mut words));
            self.screen = Some(std::sync::Arc::new(Screen::from_rgba_words(
                header.width,
                header.height,
                words,
            )?));
            return Ok(self.screen.as_deref());
        }
        #[cfg(feature = "direct-rgb")]
        {
            self.previous = None;
        }
        self.rgb.resize(dw * dh * 3, 0);
        yuv.write_rgb8(&mut self.rgb);
        let mut pixels = Vec::with_capacity(w * h);
        for y in 0..h {
            let row = self
                .rgb
                .get(y * dw * 3..(y * dw + w) * 3)
                .unwrap_or_default();
            color::pack_rgb(row, &mut pixels);
        }
        let screen = Screen::from_pixels(header.width, header.height, pixels)?;
        #[cfg(feature = "direct-rgb")]
        let screen = std::sync::Arc::new(screen);
        self.screen = Some(screen);
        Ok(self.screen())
    }

    fn screen(&self) -> Option<&Screen> {
        #[cfg(feature = "direct-rgb")]
        return self.screen.as_deref();
        #[cfg(not(feature = "direct-rgb"))]
        self.screen.as_ref()
    }

    #[cfg(feature = "direct-rgb")]
    fn decode_shared_rgb(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<std::sync::Arc<Screen>>, Error> {
        if self.decode(header, data)?.is_none() {
            return Ok(None);
        }
        Ok(self.screen.clone())
    }

    fn decode_picture(
        &mut self,
        header: &FrameHeader,
        data: &[u8],
    ) -> Result<Option<Picture>, Error> {
        let Some(yuv) = self
            .decoder
            .decode(data)
            .map_err(codec_error("H.264 解码失败"))?
        else {
            return Ok(None);
        };
        let (dw, dh) = yuv.dimensions();
        if dw < usize::from(header.width) || dh < usize::from(header.height) {
            return Err(Error::Inconsistent("解出的画面比帧头说的小"));
        }
        // OpenH264 出的是 I420：亮度照拷、色度交错成 NV12，不转颜色（界面在显卡上转）
        #[cfg(feature = "input-trace")]
        log::info!(target: "peerdesk::input_trace", "h264,0,0");
        let (ys, us, vs) = yuv.strides();
        let nv12 = Nv12::from_i420_in(
            header.width,
            header.height,
            (yuv.y(), ys),
            (yuv.u(), us),
            (yuv.v(), vs),
            std::mem::take(&mut self.spare),
        )?;
        self.last_nv12_bytes = nv12.data().len();
        #[cfg(feature = "input-trace")]
        log::info!(target: "peerdesk::input_trace", "nv12,0,0");
        Ok(Some(Picture::Nv12(std::sync::Arc::new(nv12))))
    }

    fn backend(&self) -> String {
        "软件 OpenH264".to_owned()
    }
}

#[cfg(all(test, feature = "soft"))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use peerdesk_core::frame::{Nv12, TestGpuFrame};
    use std::ffi::c_void;
    use std::sync::Arc;

    #[test]
    fn direct_capture_preserves_planes_across_source_lifetimes_and_scaling() {
        let mut a = H264Encoder::new(30);
        let mut b = H264Encoder::new(30);
        b.enable_static_restore();
        b.restored_size = Some((66, 48));
        for (w, h, size) in [
            (66, 48, (66, 48)),
            (66, 48, (66, 48)),
            (66, 48, (32, 24)),
            (65, 47, (65, 47)),
        ] {
            let image = Arc::new(picture(w, h));
            for shared in [Some(&image), Some(&image), None] {
                assert_eq!(
                    a.rgb_planes(&image, shared, size),
                    b.rgb_planes(&image, shared, size)
                );
                assert_eq!(a.planes, b.planes);
            }
            assert_eq!(Arc::strong_count(&image), 1);
        }
    }

    #[test]
    fn static_restore_fits_or_rebuilds_the_original_reference() {
        let run = |opt_in, changed, bytes| {
            let office = ContentPolicy::OFFICE;
            let mut enc = H264Encoder::with_max_bps(60, office.max_bps)
                .with_policy(&office)
                .with_hardware(fake_none);
            if opt_in {
                enc.enable_static_restore();
            }
            let mut image = Screen::new(640, 360, 0xffffff);
            for row in 0..12u16 {
                image.fill(23, 153 + row * 15, 180 + row * 193 % 400, 2, 0x4a4a4a);
            }
            let mut frames = Vec::new();
            for id in 1..=3 {
                if id == 3 {
                    image.fill(0, 64, 64, 64, 0);
                }
                enc.set_scale(if id == 1 { 500 } else { 1000 });
                enc.set_pace(Pace {
                    at: Time(u64::from(id - 1) * 230_000),
                    rate_bps: 630_000,
                    link_bps: 700_000,
                });
                let out = enc
                    .encode_frame(id, &Frame::rgb(image.clone()), id != 2 || changed, bytes)
                    .unwrap()
                    .unwrap();
                if id == 2 {
                    assert_eq!(
                        enc.restored_size,
                        (opt_in && !changed && bytes == 2000).then_some((640, 360))
                    );
                }
                frames.push((out.qp, out.payload));
            }
            frames
        };
        let default = run(false, false, 2000);
        let clear = run(true, false, 2000);
        assert_eq!(default[0], clear[0]);
        assert_eq!(default[1].0, Some(qp::DEFAULT_LAYER_QP));
        assert_eq!(clear[1].0, Some(qp::MIN_QP));
        assert!(clear[1].1.len() <= 2000);
        assert_eq!(run(true, true, 2000), run(false, true, 2000));
        // 试编结果装不下时，关键帧和后续依赖帧都必须与原实现逐字节相同。
        assert_eq!(run(true, false, 1200), run(false, false, 1200));
    }

    #[test]
    fn prepared_software_output_matches_regular_decode_and_preserves_held_pictures(
    ) -> Result<(), &'static str> {
        let mut regular = H264Decoder::new().unwrap();
        let mut ready = AutoH264Decoder::with_hardware(None).unwrap();
        ready.prepare_output();
        assert!(ready.soft.spare.is_empty());
        let mut held = Vec::new();
        for (w, h) in [(320, 192), (320, 192), (128, 96), (640, 360)] {
            let frame = H264Encoder::new(30)
                .with_hardware(fake_none)
                .encode(1, &picture(w, h), true, 50_000)
                .unwrap()
                .unwrap();
            let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
            let Picture::Nv12(expected) = regular.decode_picture(&header, data).unwrap().unwrap()
            else {
                return Err("常规软件解码没有输出 NV12");
            };
            let old = ready.soft.spare.as_ptr();
            let available = ready.soft.spare.capacity();
            let Picture::Nv12(got) = ready.decode_picture(&header, data).unwrap().unwrap() else {
                return Err("预分配缓冲的软件解码没有输出 NV12");
            };
            assert!(ready.soft.spare.is_empty());
            assert_eq!(expected, got);
            if available >= got.data().len() {
                assert_eq!(got.data().as_ptr(), old);
            }
            held.push((expected, got));
            ready.prepare_output();
            let prepared = ready.soft.spare.as_ptr();
            assert_eq!(
                ready.soft.spare.len(),
                usize::from(w) * usize::from(h) * 3 / 2
            );
            ready.prepare_output();
            assert_eq!(prepared, ready.soft.spare.as_ptr());
        }
        for (expected, got) in held {
            assert_eq!(expected, got);
        }
        Ok(())
    }

    #[cfg(feature = "direct-rgb")]
    #[test]
    fn shared_rgb_matches_rgb8_including_crop_and_retained_frames() {
        let mut decoder = H264Decoder::new().unwrap();
        let mut reference = Decoder::new().unwrap();
        let mut held = Vec::new();
        for (w, h, crop) in [
            (320, 192, false),
            (328, 192, false),
            (642, 358, false),
            (640, 360, true),
        ] {
            let mut encoder = H264Encoder::new(30).with_hardware(fake_none);
            let mut scene = picture(w, h);
            for id in 1..=3 {
                scene.fill(20, 30, 60, 60, id * 0x0020_5010);
                let frame = encoder.encode(id, &scene, true, 50_000).unwrap().unwrap();
                let (mut header, data) = FrameHeader::parse(&frame.payload).unwrap();
                if crop {
                    header.width -= 1;
                    header.height -= 1;
                }
                let yuv = reference.decode(data).unwrap().unwrap();
                let (dw, dh) = yuv.dimensions();
                let mut bytes = vec![0; dw * dh * 3];
                yuv.write_rgb8(&mut bytes);
                let mut pixels = Vec::new();
                for line in bytes.chunks_exact(dw * 3).take(usize::from(header.height)) {
                    color::pack_rgb(&line[..usize::from(header.width) * 3], &mut pixels);
                }
                let actual = decoder.decode_shared_rgb(&header, data).unwrap().unwrap();
                assert!(std::ptr::eq(decoder.screen().unwrap(), actual.as_ref()));
                assert_eq!(
                    (actual.width(), actual.height()),
                    (header.width, header.height)
                );
                held.push((pixels, actual));
            }
        }
        for (expected, got) in held {
            assert_eq!(expected, got.pixels());
        }
    }

    #[cfg(feature = "direct-rgb")]
    #[test]
    fn recycles_only_rgb_buffers_no_longer_on_display() {
        let mut decoder = H264Decoder::new().unwrap();
        let mut encoder = H264Encoder::new(30).with_hardware(fake_none);
        let mut scene = picture(320, 240);
        let mut next = |id| {
            scene.fill(8, 8, 36, 36, id * 0x0010_1010);
            let f = encoder.encode(id, &scene, true, 50_000).unwrap().unwrap();
            let (header, data) = FrameHeader::parse(&f.payload).unwrap();
            decoder.decode_shared_rgb(&header, data).unwrap().unwrap()
        };
        let first = next(1);
        let buffer = first.pixels().as_ptr();
        let second = next(2);
        let saved = second.as_ref().clone();
        assert_ne!(buffer, second.pixels().as_ptr());
        drop(first);
        let third = next(3);
        assert_eq!(buffer, third.pixels().as_ptr());
        assert_eq!(saved, *second);
        drop(third);
        assert_eq!(buffer, next(4).pixels().as_ptr());
        assert_eq!(saved, *second);
    }

    #[test]
    fn even_rgb_respects_copy_mode_and_odd_edges_are_replicated() {
        for width in [2u16, 3, 16, 17] {
            for height in [2u16, 3, 4, 5] {
                let source =
                    Screen::from_pixels(width, height, (0..u32::from(width * height)).collect())
                        .unwrap();
                let (w, h, pixels) = even_pixels(&source);
                let (sw, sh) = (usize::from(width), usize::from(height));
                assert_eq!((w, h), (sw.next_multiple_of(2), sh.next_multiple_of(2)));
                assert_eq!(pixels.len(), w * h);
                if (w, h) == (sw, sh) {
                    assert_eq!(
                        std::ptr::eq(&*pixels, source.pixels()),
                        cfg!(feature = "borrow-rgb")
                    );
                }
                for (i, p) in pixels.iter().enumerate() {
                    let index = (i / w).min(sh - 1) * sw + (i % w).min(sw - 1);
                    assert_eq!(*p, source.pixels()[index]);
                }
            }
        }
    }

    #[cfg(feature = "borrow-rgb")]
    #[test]
    #[ignore = "全帧转换计时，单独运行。先校验所有平面，再看耗时"]
    #[allow(clippy::print_stderr)]
    fn compare_rgb_copy_and_borrow() {
        use std::hint::black_box;
        use std::time::Instant;

        let mut samples = [Vec::new(), Vec::new()];
        let mut planes = [
            (Vec::new(), Vec::new(), Vec::new()),
            (Vec::new(), Vec::new(), Vec::new()),
        ];
        for i in 0..256u16 {
            let mut source = Screen::new(640, 360, 0xf7f7f7);
            source.fill(i, 17, 300, 127, 0x435971);
            for n in 0..2 {
                // 同一幅图交替先后，包含分配、转换和释放。首轮为两套平面分配空间。
                let k = (n + usize::from(i)) % 2;
                let (y, u, v) = &mut planes[k];
                let start = Instant::now();
                {
                    let pixels = if k == 0 {
                        std::borrow::Cow::Owned(black_box(source.pixels()).to_vec())
                    } else {
                        even_pixels(black_box(&source)).2
                    };
                    color::rgb_to_i420(black_box(&pixels), 640, y, u, v);
                }
                if i >= 16 {
                    samples[k].push(start.elapsed().as_nanos());
                }
            }
            assert_eq!(planes[0], planes[1]);
        }
        for (name, times) in ["copy", "borrow"].iter().zip(&mut samples) {
            times.sort_unstable();
            eprintln!(
                "{name} ns p50={} p95={} max={}",
                times[119], times[227], times[239]
            );
        }
    }

    pub(super) fn busy_service() -> peerdesk_core::media::ServiceBudget {
        use peerdesk_core::media::{MediaSender, SenderConfig};
        use peerdesk_core::pacer::Pacer;
        use peerdesk_core::transport::Fec;
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_fec(Fec::Rs);
        let job = tx.start_frame(Time::ZERO, 50_000);
        let size = job.link_bps.div_ceil(8 * 5);
        let data = vec![1; usize::try_from(size).unwrap()];
        let payload = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 320,
            height: 192,
        }
        .frame(&data);
        let frame = EncodedFrame {
            key: true,
            qp: Some(29),
            payload,
        };
        let mut queue = Pacer::new(Time::ZERO);
        queue.push(
            tx.finish_frame(Time::ZERO, &job, Some(frame), false)
                .unwrap(),
        );
        tx.start_frame(tx.send_budget(&queue).at(Time(240_000)), 50_000)
            .service
            .unwrap()
    }

    #[test]
    fn a_fresh_but_exhausted_path_cannot_accelerate_background_work() {
        use peerdesk_core::adaptive::Feedback;
        use peerdesk_core::media::{encode_feedback_v2, MediaSender, SenderConfig};
        use peerdesk_core::transport::Fec;
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_fec(Fec::Rs);
        tx.set_reports(true);
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        enc.changed_at = Some(Time::ZERO);
        enc.set_rate_stale(false);
        for at in [Time::ZERO, Time(66_666)] {
            let job = tx.start_frame(at, 50_000);
            let frame = EncodedFrame {
                key: at == Time::ZERO,
                qp: Some(26),
                payload: FrameHeader {
                    codec: Codec::H264,
                    key: at == Time::ZERO,
                    width: 320,
                    height: 192,
                }
                .frame(&[1; 256]),
            };
            tx.finish_frame(at, &job, Some(frame), true).unwrap();
        }
        let feedback = encode_feedback_v2(
            &Feedback {
                queue_delay_us: 219_631,
                ..Feedback::default()
            },
            &[],
            None,
        );
        tx.on_feedback_datagram(Time(85_000), &feedback).unwrap();
        for (at, expected) in [(Time(99_999), true), (Time(133_332), false)] {
            let job = tx.start_frame(at, 50_000);
            let service = job.service.unwrap();
            enc.frame_at = Some(at);
            enc.set_service_budget(Some(service));
            let quote = refine::Estimate {
                pending: service.pending(),
                center: 321,
                reserve: 321,
                wire_bytes: service.wire_bytes(321).unwrap(),
                available: service.available(REFINE_STEP_US),
            };
            let near = refine::Estimate {
                available: quote.wire_bytes - 1,
                ..quote
            };
            assert_eq!(enc.defer_refine(near), expected);
            let exact = refine::Estimate {
                available: quote.wire_bytes,
                ..quote
            };
            assert!(!enc.defer_refine(exact));
            assert_eq!(quote.available, 0);
            assert_eq!(
                enc.defer_refine(quote),
                expected,
                "{at:?}, interval {}",
                job.interval_us
            );
        }
    }

    pub(super) fn sampled_service(queue_delay_us: u32) -> peerdesk_core::media::ServiceBudget {
        use peerdesk_core::adaptive::Feedback;
        use peerdesk_core::cc::report::ArrivalReport;
        use peerdesk_core::media::{encode_feedback_v2, MediaSender, SenderConfig};
        use peerdesk_core::transport::Fec;
        let mut tx = MediaSender::detached(SenderConfig::default(), Codec::H264);
        tx.set_fec(Fec::Rs);
        tx.set_reports(true);
        let first = tx.start_frame(Time::ZERO, 50_000);
        let frame = EncodedFrame {
            key: true,
            qp: Some(30),
            payload: FrameHeader {
                codec: Codec::H264,
                key: true,
                width: 320,
                height: 192,
            }
            .frame(&[1; 512]),
        };
        let packets = tx
            .finish_frame(Time::ZERO, &first, Some(frame), false)
            .unwrap();
        tx.on_packet_sent(Time(1), 1, packets.first().unwrap());
        let receipt = encode_feedback_v2(
            &Feedback {
                floor: 1,
                delivered: 1,
                queue_delay_us,
                ..Feedback::default()
            },
            &[],
            Some(&ArrivalReport {
                base_seq: 1,
                arrivals: vec![Some(Time(25_000))],
            }),
        );
        tx.on_feedback_datagram(Time(50_000), &receipt).unwrap();
        tx.start_frame(Time(240_000), 50_000).service.unwrap()
    }

    #[test]
    fn a_drained_path_does_not_wait_for_another_receipt_to_confirm_old_cost() {
        let mut enc = H264Encoder::new(15).with_hardware(fake_none);
        enc.frame_at = Some(Time(240_000));
        enc.changed_at = Some(Time::ZERO);
        enc.set_rate_stale(true);
        let service = sampled_service(1701);
        enc.set_service_budget(Some(service));
        let quote = refine::Estimate {
            pending: service.pending(),
            center: 1938,
            reserve: 6597,
            wire_bytes: service.wire_bytes(6597).unwrap(),
            available: 4404,
        };
        assert!(!enc.defer_refine(quote));
        let too_large = refine::Estimate {
            available: service.wire_bytes(1938).unwrap() - 1,
            ..quote
        };
        assert!(enc.defer_refine(too_large));
    }

    #[test]
    fn stale_refine_waits_before_submit_without_spending_its_reference_or_blocking_input() {
        let budget = busy_service();
        assert_eq!(budget.available(REFINE_STEP_US), 0);
        for next in ["fresh", "changed", "key", "idle", "no_service"] {
            let mut enc = H264Encoder::new(30).with_hardware(fake_none);
            let screen = picture(320, 192);
            let pace = |at| Pace {
                at: Time(at),
                rate_bps: 64_000,
                link_bps: 128_497,
            };
            enc.set_pace(pace(0));
            enc.coarse_next(40);
            let _first = enc.encode(1, &screen, true, 300).unwrap().unwrap();
            let before = enc.qp.clone();
            enc.set_service_budget(Some(budget));
            enc.set_rate_stale(true);
            enc.set_pace(pace(240_000));
            let (pending, log) =
                with_h264_encode_log(|| enc.encode(2, &screen, false, 214).unwrap());
            assert!(pending.is_none(), "{log}");
            assert!(log.contains("outcome=defer_refine"), "{log}");
            assert!(log.contains("reserve_bytes="), "{log}");
            assert_eq!(
                enc.refine_status(),
                peerdesk_core::video::RefineStatus::Deferred
            );
            assert_eq!(before, enc.qp);
            assert!(enc.wants_refine());
            if next == "key" {
                enc.on_lost(1);
            }
            if next == "no_service" {
                enc.set_service_budget(None);
            }
            enc.set_rate_stale(next != "fresh");
            enc.set_pace(pace(if next == "idle" {
                peerdesk_core::scale::LONG_IDLE_US
            } else {
                300_000
            }));
            let out = enc.encode(2, &screen, next == "changed", 214).unwrap();
            assert!(out.is_some(), "{next}");
            assert_ne!(
                enc.refine_status(),
                peerdesk_core::video::RefineStatus::Deferred
            );
            assert_eq!(out.unwrap().key, next == "key");
        }
    }

    #[test]
    fn refine_plan_quotes_the_accepted_step_even_when_the_next_one_was_declined() {
        let mut control = qp::QpControl::default();
        let pixels = 1_000_000;
        control.on_frame(qp::Kind::Key, 10_000, 34, pixels, qp::Coded::Unknown);
        control.set_refine_step(Some(1_500));
        let choice = control.choose(
            qp::Kind::Refine,
            qp::Budget {
                target: 1_500,
                key_allowed: 2_000,
                queue: qp::Queue::Unknown,
            },
            pixels,
            None,
            None,
        );
        assert_eq!(choice.qp, 33);
        let plan = encode_log::Plan {
            kind: qp::Kind::Refine,
            fresh: false,
            force_key: false,
            rate_from_sender: true,
            bps: 60_000,
            target: 1_500,
            limit: "rate",
            allowed: 2_000,
            cap: None,
            choice,
        };
        let accepted = control.key_bytes(pixels, 33) - control.key_bytes(pixels, 34);
        assert!(
            plan.to_string()
                .contains(&format!("step_accepted_bytes={accepted}")),
            "{plan}"
        );
    }

    #[test]
    fn encode_log_explains_first_frame_stillness_and_forced_recovery() {
        let run = || {
            let mut enc = H264Encoder::new(30).with_hardware(fake_none);
            let screen = picture(320, 192);
            let mut frames = Vec::new();
            for (id, at) in [
                (1, 0),
                (2, 199_999),
                (2, 200_000),
                (2, 210_000),
                (2, 220_000),
            ] {
                enc.set_pace(Pace {
                    at: Time(at),
                    rate_bps: 1_000_000,
                    link_bps: 1,
                });
                if id == 1 {
                    enc.coarse_next(29);
                }
                if at == 220_000 {
                    enc.on_lost(1);
                    enc.set_rate_stale(true);
                }
                let out = enc.encode(id, &screen, id == 1, 300).unwrap();
                frames.push(out.map(|f| (f.payload, f.key, f.qp)));
            }
            frames
        };
        let plain = run();
        let (traced, log) = with_h264_encode_log(run);
        assert_eq!(plain, traced);
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 5, "{log}");
        for expected in [
            "frame_id=1",
            "kind=Key",
            "fresh=true",
            "candidate=29",
            "asked=26",
            "prime=false",
            "limit=rate",
            "allowed=12500",
        ] {
            assert!(lines[0].contains(expected), "{log}");
        }
        assert!(lines[1].contains("at_us=199999 outcome=wait"), "{log}");
        assert!(lines[2].contains("outcome=no_improvement"), "{log}");
        assert!(lines[2].contains("step_limit=0"), "{log}");
        assert!(lines[2].contains("step_stop=cap"), "{log}");
        assert!(lines[3].contains("outcome=inactive"), "{log}");
        for expected in [
            "frame_id=2",
            "fresh=false",
            "force_key=true",
            "limit=stale",
            "allowed=300",
        ] {
            assert!(lines[4].contains(expected), "{log}");
        }
    }

    #[test]
    fn encode_log_preserves_scopes_and_keeps_nested_runs_separate() {
        let encode = |id| {
            let mut enc = H264Encoder::new(30).with_hardware(fake_none);
            enc.coarse_next(30);
            let _ = enc.encode(id, &picture(64, 64), true, 1_000).unwrap();
        };
        encode(1);
        let ((_, inner), outer) = with_h264_encode_log(|| {
            encode(2);
            let inner = with_h264_encode_log(|| encode(3));
            let _ = std::panic::catch_unwind(|| {
                with_h264_encode_log(|| std::panic::resume_unwind(Box::new(())))
            });
            encode(4);
            inner
        });
        encode(5);
        assert_eq!(outer.lines().count(), 2, "{outer}");
        assert!(outer.contains("frame_id=2 ") && outer.contains("frame_id=4 "));
        assert!(outer.contains("prime=true") && outer.contains("asked=30"));
        assert_eq!(inner.lines().count(), 1);
        assert!(inner.contains("frame_id=3 "));
        assert!(with_h264_encode_log(|| ()).1.is_empty());
    }

    /// 码率由发送端直接给（R6：每帧预算按实际帧间隔给，乘帧率会把码率放大）；没给时按预算 × 帧率换算。
    #[test]
    fn the_encoding_rate_comes_from_the_sender_not_from_the_budget() {
        let mut e = H264Encoder::new(30);
        assert_eq!(e.encode_bps(10_000), 10_000 * 8 * 30);
        assert_eq!(e.refine_step(), None);
        let pace = |rate_bps, link_bps| Pace {
            at: Time(0),
            rate_bps,
            link_bps,
        };
        e.set_pace(pace(1_500_000, 2_000_000));
        assert_eq!(e.encode_bps(10_000), 1_500_000);
        assert_eq!(e.encode_bps(100_000), 1_500_000);
        // 补清晰单步按链路码率：2 Mbps 的 200 ms
        assert_eq!(e.refine_step(), Some(50_000));
        e.big_frame_us = 0;
        assert_eq!(e.refine_step(), None, "不限大帧时也不限补清晰");
        // 仍然限在编码器的上下限里
        e.set_pace(pace(1, 1));
        assert_eq!(e.encode_bps(10_000), MIN_BPS);
    }

    /// 停了多久：发送端给了时间就按时间（发送端降到 10 帧时 2 帧就是 200 ms），没给时按帧数。
    #[test]
    fn the_picture_counts_as_stopped_by_time_when_the_sender_gives_it() {
        let mut e = H264Encoder::new(30);
        assert!(!e.stopped());
        e.still = e.refine_after();
        assert!(e.stopped(), "没给时间：按帧数");
        e.still = 2;
        e.changed_at = Some(Time(1_000_000));
        e.frame_at = Some(Time(1_000_000 + REFINE_AFTER_US - 1));
        assert!(!e.stopped());
        e.frame_at = Some(Time(1_000_000 + REFINE_AFTER_US));
        assert!(e.stopped(), "给了时间：按停了多久，不管帧数");
    }

    #[test]
    fn the_wide_cap_has_hysteresis_and_waits_for_the_startup_frames() {
        let mut e = H264Encoder::new(30);
        e.frame_id = STARTUP_FRAMES;
        assert_eq!(e.wide_cap(WIDE_BPS), None, "刚连上的帧不限");
        e.frame_id = STARTUP_FRAMES + 1;
        assert_eq!(e.wide_cap(WIDE_BPS), Some(qp::WIDE_MAX_QP));
        assert_eq!(
            e.wide_cap(WIDE_OFF_BPS),
            Some(qp::WIDE_MAX_QP),
            "开了以后到 5 Mbps 还开着"
        );
        assert_eq!(e.wide_cap(WIDE_OFF_BPS - 1), None);
        assert_eq!(e.wide_cap(WIDE_BPS - 1), None, "关了以后要回到 8 Mbps 才开");
        assert_eq!(e.wide_cap(WIDE_BPS), Some(qp::WIDE_MAX_QP));
    }

    /// 亮度的 PSNR：H.264 用 4:2:0，色度的损失不算在内。
    fn psnr(a: &Screen, b: &Screen) -> f64 {
        let luma = |p: u32| {
            0.299 * f64::from((p >> 16) & 0xff)
                + 0.587 * f64::from((p >> 8) & 0xff)
                + 0.114 * f64::from(p & 0xff)
        };
        let sum: f64 = a
            .pixels()
            .iter()
            .zip(b.pixels())
            .map(|(x, y)| (luma(*x) - luma(*y)).powi(2))
            .sum();
        let mse = sum / a.pixels().len() as f64;
        10.0 * (255.0f64 * 255.0 / mse.max(1e-9)).log10()
    }

    /// 带纹理的画面：渐变加噪点（像照片），上面一块白底“文字”。
    fn picture(w: u16, h: u16) -> Screen {
        let mut px = Vec::new();
        let mut seed = 7u64;
        for y in 0..u32::from(h) {
            for x in 0..u32::from(w) {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let n = u32::try_from(seed >> 60).unwrap();
                let r = (x * 255 / u32::from(w) + n).min(255);
                let g = (y * 255 / u32::from(h) + n).min(255);
                px.push(r << 16 | g << 8 | (0x80 + n));
            }
        }
        let mut s = Screen::from_pixels(w, h, px).unwrap();
        s.fill(4, 4, w / 2, h / 2, 0x00ff_ffff);
        for c in 0..(w / 2 - 8) / 7 {
            s.fill(8 + c * 7, 8, 4, 6, 0x0030_3030);
        }
        s
    }

    fn decode(dec: &mut H264Decoder, frame: &EncodedFrame) -> Option<Screen> {
        let (h, data) = FrameHeader::parse(&frame.payload).unwrap();
        dec.decode(&h, data).unwrap().cloned()
    }

    /// 假的硬件编码器：第 `fail_at` 帧（从 1 数）出错；码流用 OpenH264 编，接收端照常能解。
    #[derive(Debug)]
    struct FakeHw {
        size: (u32, u32),
        frames: u32,
        fail_at: u32,
        soft: H264Encoder,
        /// 每帧都说是关键帧（模拟出问题的编码器）。
        always_key: bool,
        /// 攒一帧（异步编码器）。
        hold_back: bool,
        held: Option<(Vec<u8>, bool)>,
        ready: Option<(Vec<u8>, bool)>,
        /// 取攒着的帧时出错。
        poll_error: bool,
        /// 码控丢掉前几个要求的关键帧（输出空帧，像 VideoToolbox 低延迟码控在窄带上那样）。
        drop_keys: u32,
    }

    impl HardwareEncoder for FakeHw {
        fn name(&self) -> &str {
            "假硬件"
        }
        fn size(&self) -> (u32, u32) {
            self.size
        }
        fn encode(
            &mut self,
            nv12: &[u8],
            _bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.frames += 1;
            if self.frames == self.fail_at {
                return Err("模拟显卡出错".into());
            }
            assert_eq!(
                nv12.len(),
                self.size.0 as usize * self.size.1 as usize * 3 / 2
            );
            // 关键帧要求必须传到
            assert!(self.frames > 1 || force_key);
            if force_key && self.drop_keys > 0 {
                self.drop_keys -= 1;
                return Ok(Some((Vec::new(), false)));
            }
            let screen = picture(
                u16::try_from(self.size.0).unwrap(),
                u16::try_from(self.size.1).unwrap(),
            );
            let f = self
                .soft
                .encode(self.frames, &screen, true, 100_000)
                .unwrap()
                .unwrap();
            let (_, data) = FrameHeader::parse(&f.payload).unwrap();
            if self.hold_back {
                // 像 Intel Mac 的编码器：收到下一帧才交出上一帧
                let out = self.held.take();
                self.held = Some((data.to_vec(), f.key));
                return Ok(out);
            }
            Ok(Some((data.to_vec(), f.key || self.always_key)))
        }
        fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
            if self.poll_error {
                return Err("模拟取帧出错".into());
            }
            Ok(self.ready.take())
        }
        fn drain(&mut self) -> Result<(), String> {
            self.ready = self.held.take();
            Ok(())
        }
    }

    fn fake_ok(w: u32, h: u32, fps: u32, _bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(Box::new(FakeHw {
            size: (w, h),
            frames: 0,
            fail_at: 0,
            soft: H264Encoder::new(fps).with_hardware(fake_none),
            always_key: false,
            hold_back: false,
            held: None,
            ready: None,
            poll_error: false,
            drop_keys: 0,
        }))
    }

    /// 打开编码器的时间只算在打开的那一帧上，单独报出来：之后的帧不用再打开。
    #[test]
    fn opening_the_encoder_is_reported_apart_from_encoding() {
        let mut enc = H264Encoder::new(30).with_hardware(|w, h, f, b| {
            std::thread::sleep(std::time::Duration::from_millis(30));
            fake_ok(w, h, f, b)
        });
        let screen = picture(320, 180);
        enc.encode(1, &screen, true, 100_000).unwrap();
        assert!(enc.timing().open_us >= 30_000);
        enc.encode(2, &screen, true, 100_000).unwrap();
        assert_eq!(enc.timing().open_us, 0);
    }

    struct CallbackHw {
        base: Box<dyn HardwareEncoder>,
        wake: Option<Arc<dyn Fn() + Send + Sync>>,
        id: u64,
        result: Option<(Vec<u8>, bool)>,
        mismatch: bool,
    }

    impl std::fmt::Debug for CallbackHw {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_tuple("CallbackHw").field(&self.id).finish()
        }
    }

    impl HardwareEncoder for CallbackHw {
        fn name(&self) -> &str {
            "回调测试"
        }
        fn size(&self) -> (u32, u32) {
            self.base.size()
        }
        fn enable_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) -> bool {
            self.wake = Some(wake);
            true
        }
        fn encode(
            &mut self,
            nv12: &[u8],
            bps: u64,
            key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.id += 1;
            self.result = self.base.encode(nv12, bps, key)?;
            self.wake.as_ref().ok_or("未安装回调")?();
            Ok(None)
        }
        fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
            Ok(self.result.take())
        }
        fn submission_ids(&self) -> (Option<u64>, Option<u64>) {
            (Some(self.id), Some(self.id + u64::from(self.mismatch)))
        }
    }

    /// 从「首个硬编任务已返回空，首幅回调刚到」继续，不靠线程睡眠模拟时序。
    #[derive(Debug)]
    struct LateKey {
        ready: Option<(Vec<u8>, bool)>,
        submitted: u64,
        completed: Option<u64>,
        mismatch: bool,
        needs_submit: bool,
    }

    impl HardwareEncoder for LateKey {
        fn name(&self) -> &str {
            "首图迟到"
        }
        fn size(&self) -> (u32, u32) {
            (320, 180)
        }
        fn submission_ids(&self) -> (Option<u64>, Option<u64>) {
            (Some(self.submitted), self.completed)
        }
        fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
            if self.needs_submit && self.submitted == 7 {
                return Ok(None);
            }
            let frame = self.ready.take();
            self.completed = frame.as_ref().map(|_| 7 + u64::from(self.mismatch));
            Ok(frame)
        }
        fn encode(&mut self, _: &[u8], _: u64, _: bool) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.submitted += 1;
            self.poll()
        }
    }

    fn late_key(collect: bool, bytes: &[u8], mismatch: bool) -> H264Encoder {
        let mut enc = H264Encoder::new(30).with_hardware(fake_ok);
        enc.pressure = Some(CapturePressure::default());
        enc.wake_enabled = true;
        enc.collect_first = collect;
        enc.hw = Some(Box::new(LateKey {
            ready: Some((bytes.to_vec(), !bytes.is_empty())),
            submitted: 7,
            completed: None,
            mismatch,
            needs_submit: false,
        }));
        enc.force_key = false;
        enc.hw_sent.push_back(true);
        enc.hw_sent_qp.push_back(None);
        enc
    }

    /// 最后一次非阻塞查询刚错过回调，回调先于 watch_late_output 登记到达。
    /// 与手工构造在途队列的测试互补，走正常 GPU 首次提交、空回执及二次派发。
    #[test]
    fn late_first_key_reaches_gpu_collection_after_the_actual_empty_job() {
        struct LateGpu {
            hw: Box<dyn HardwareEncoder>,
            wake: Option<Arc<dyn Fn() + Send + Sync>>,
            output: Option<(Vec<u8>, bool)>,
            completed: Option<u64>,
        }
        impl std::fmt::Debug for LateGpu {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_tuple("LateGpu").field(&self.completed).finish()
            }
        }
        impl HardwareEncoder for LateGpu {
            fn name(&self) -> &str {
                "GPU 首图超时"
            }
            fn size(&self) -> (u32, u32) {
                self.hw.size()
            }
            fn accepts(&self, handle: &GpuHandle) -> bool {
                self.hw.accepts(handle)
            }
            fn enable_wake(&mut self, wake: Arc<dyn Fn() + Send + Sync>) -> bool {
                self.wake = Some(wake);
                true
            }
            fn submission_ids(&self) -> (Option<u64>, Option<u64>) {
                (Some(7), self.completed)
            }
            fn encode(
                &mut self,
                _: &[u8],
                _: u64,
                _: bool,
            ) -> Result<Option<(Vec<u8>, bool)>, String> {
                Err("不能读回".to_owned())
            }
            fn encode_gpu(
                &mut self,
                frame: &dyn GpuFrame,
                bps: u64,
                key: bool,
            ) -> Result<Option<(Vec<u8>, bool)>, String> {
                assert!(key && self.output.is_none() && self.completed.is_none());
                self.output = self.hw.encode_gpu(frame, bps, key)?;
                Ok(None)
            }
            fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
                if let Some(wake) = self.wake.take() {
                    // 等待超时，刚查过空队首时才有结果，留给下一次任务。
                    wake();
                    return Ok(None);
                }
                self.completed = Some(7);
                Ok(self.output.take())
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let gate = CapturePressure::new(move || {
            let _ = tx.send(());
        });
        let mut enc = H264Encoder::new(60).with_hardware(|w, h, f, b| {
            Ok(Box::new(LateGpu {
                hw: fake_direct(w, h, f, b)?,
                wake: None,
                output: None,
                completed: None,
            }))
        });
        // 仅注入会话配置。实际待取状态、尺寸及关键帧标志由提交路径产生。
        enc.pressure = Some(gate.clone());
        enc.collect_first = true;
        let gpu = gpu_frame(320, 180);
        let image = Frame::Gpu(gpu.clone());
        gate.set_newer(false);
        assert!(enc
            .encode_frame(1, &image, true, 100_000)
            .unwrap()
            .is_none());
        let first = enc.timing();
        assert_eq!((first.submitted, first.completed), (Some(7), None));
        assert!(first.hardware && first.awaiting_output && enc.wants_refine());
        assert_eq!(enc.encoded_size, None);
        assert!(!enc.force_key);
        assert_eq!(enc.pending_first_key(image.size()), Some(7));
        gate.watch_late_output();
        assert_eq!(rx.try_recv(), Ok(()));
        assert!(gate.output_ready());
        gate.set_newer(false);
        assert!(!gate.output_ready());
        let key = enc
            .encode_frame(1, &image, false, 100_000)
            .unwrap()
            .unwrap();
        let second = enc.timing();
        assert_eq!((second.submitted, second.completed), (None, Some(7)));
        assert!(key.key && second.hardware && !second.awaiting_output);
        assert_eq!(enc.encoded_size, Some(image.size()));
        assert!(enc.hw_sent.is_empty() && enc.hw_sent_qp.is_empty());
        assert_eq!(gpu.reads(), 0);
        assert!(decode(&mut H264Decoder::new().unwrap(), &key).is_some());
    }

    #[test]
    fn late_first_key_avoids_only_the_duplicate_submission() {
        let screen = picture(320, 180);
        let mut source = H264Encoder::new(30).with_hardware(fake_none);
        let first = source.encode(1, &screen, true, 100_000).unwrap().unwrap();
        let (_, data) = FrameHeader::parse(&first.payload).unwrap();
        for (collect, changed) in [(false, false), (true, false), (true, true)] {
            let mut enc = late_key(collect, data, false);
            let frame = enc.encode(1, &screen, changed, 100_000).unwrap().unwrap();
            let t = enc.timing();
            assert_eq!(frame.payload, first.payload);
            assert!(t.hardware && frame.key);
            assert_eq!(t.completed, Some(7));
            let submitted = !collect || changed;
            assert_eq!(t.submitted, submitted.then_some(8));
            assert_eq!(t.awaiting_output, submitted);
            assert_eq!(enc.hw_sent.len(), usize::from(submitted));
            assert_eq!(enc.hw_sent_qp.len(), usize::from(submitted));
            if !submitted {
                assert_eq!(enc.convert_micros(), 0);
                assert_eq!(enc.hw.as_ref().unwrap().submission_ids().0, Some(7));
                assert!(decode(&mut H264Decoder::new().unwrap(), &frame).is_some());
            }
        }
    }

    #[test]
    fn late_first_key_needing_more_input_keeps_the_normal_submission() {
        let screen = picture(320, 180);
        let mut source = H264Encoder::new(30).with_hardware(fake_none);
        let first = source.encode(1, &screen, true, 100_000).unwrap().unwrap();
        let (_, data) = FrameHeader::parse(&first.payload).unwrap();
        let mut enc = late_key(true, data, false);
        enc.hw = Some(Box::new(LateKey {
            ready: Some((data.to_vec(), true)),
            submitted: 7,
            completed: None,
            mismatch: false,
            needs_submit: true,
        }));
        let frame = enc.encode(1, &screen, false, 100_000).unwrap().unwrap();
        assert_eq!(frame.payload, first.payload);
        let t = enc.timing();
        assert_eq!((t.submitted, t.completed), (Some(8), Some(7)));
        assert!(t.awaiting_output && t.hardware);
        assert_eq!(enc.hw_sent.len(), 1);
    }

    #[test]
    fn late_first_key_keeps_recovery_and_size_guards() {
        let screen = picture(320, 180);
        let mut dropped = late_key(true, &[], false);
        assert!(dropped
            .encode(1, &screen, false, 100_000)
            .unwrap()
            .is_none());
        assert!(dropped.timing().dropped && dropped.force_key);
        assert!(dropped.hw_sent.is_empty() && dropped.hw_sent_qp.is_empty());
        assert_eq!(dropped.timing().submitted, None);
        assert_eq!(dropped.timing().completed, Some(7));
        let mut bad = late_key(true, &[1], true);
        let recovered = bad.encode(1, &screen, false, 100_000).unwrap().unwrap();
        assert!(recovered.key && !bad.timing().hardware);
        assert_eq!(bad.timing().completed, None);
        let mut guarded = late_key(true, &[], false);
        assert_eq!(guarded.pending_first_key((640, 360)), None);
        guarded.on_lost(1);
        assert!(guarded
            .encode(1, &screen, false, 100_000)
            .unwrap()
            .is_none());
        assert_eq!(guarded.timing().submitted, Some(8));
        let mut queued = late_key(true, &[], false);
        queued.hw_sent.push_back(false);
        queued.hw_sent_qp.push_back(None);
        assert_eq!(queued.pending_first_key((320, 180)), None);
    }

    #[test]
    fn callback_preserves_bitstream_and_mismatched_id_recovers_with_software_key() {
        let mut control = H264Encoder::new(30).with_hardware(fake_ok);
        let mut candidate = H264Encoder::new(30).with_hardware(|w, h, f, b| {
            Ok(Box::new(CallbackHw {
                base: fake_ok(w, h, f, b)?,
                wake: None,
                id: 0,
                result: None,
                mismatch: false,
            }))
        });
        candidate.pressure = Some(CapturePressure::default());
        let mut decoder = H264Decoder::new().unwrap();
        for id in 1..=8 {
            let screen = picture(320, 180);
            let previous = control.encode(id, &screen, true, 100_000).unwrap().unwrap();
            let frame = candidate
                .encode(id, &screen, true, 100_000)
                .unwrap()
                .unwrap();
            assert_eq!(frame.payload, previous.payload);
            let t = candidate.timing();
            assert!(t.hardware && !t.awaiting_output);
            assert_eq!(
                (t.submitted, t.completed),
                (Some(u64::from(id)), Some(u64::from(id)))
            );
            assert!(decode(&mut decoder, &frame).is_some());
        }
        let mut broken = H264Encoder::new(30).with_hardware(|w, h, f, b| {
            Ok(Box::new(CallbackHw {
                base: fake_ok(w, h, f, b)?,
                wake: None,
                id: 0,
                result: None,
                mismatch: true,
            }))
        });
        broken.pressure = Some(CapturePressure::default());
        let recovered = broken
            .encode(1, &picture(320, 180), true, 100_000)
            .unwrap()
            .unwrap();
        assert!(recovered.key && !broken.timing().hardware);
        assert!(decode(&mut decoder, &recovered).is_some());
    }

    fn fake_always_key(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(Box::new(FakeHw {
            size: (w, h),
            frames: 0,
            fail_at: 0,
            soft: H264Encoder::new(fps).with_hardware(fake_none),
            always_key: true,
            hold_back: false,
            held: None,
            ready: None,
            poll_error: false,
            drop_keys: 0,
        }))
    }

    /// I420 和 NV12 是同一份数据的两种排法；奇数尺寸补成偶数。
    #[test]
    fn i420_and_nv12_hold_the_same_planes() {
        let screen = picture(321, 193);
        let (w, h, y, u, v) = screen_to_i420(&screen);
        assert_eq!((w, h), (322, 194));
        assert_eq!((y.len(), u.len(), v.len()), (322 * 194, 161 * 97, 161 * 97));
        let (nw, nh, nv12) = screen_to_nv12(&screen);
        assert_eq!((usize::try_from(nw), usize::try_from(nh)), (Ok(w), Ok(h)));
        assert_eq!(nv12.get(..y.len()), Some(&y[..]));
        let chroma: Vec<u8> = u.iter().zip(&v).flat_map(|(a, b)| [*a, *b]).collect();
        assert_eq!(nv12.get(y.len()..), Some(&chroma[..]));
    }

    #[test]
    fn hardware_report_lines() {
        let frames: Vec<Vec<u8>> = (0..4)
            .map(|_| screen_to_nv12(&picture(320, 192)).2)
            .collect();
        let mut yes = |_: &[u8]| true;
        let ok = report_with(fake_ok, 320, 192, &frames, &mut yes);
        assert!(ok[0].contains("假硬件") && ok[0].contains("正常"), "{ok:?}");
        let mut no = |_: &[u8]| false;
        assert!(report_with(fake_ok, 320, 192, &frames, &mut no)[0].contains("失败"));
        assert!(report_with(fake_none, 320, 192, &frames, &mut yes)[0].contains("没有可用"));
        assert!(report_with(fake_failing, 320, 192, &frames, &mut yes)[0].contains("第 2 帧"));
        // 软件解码器的检查：真的 H.264 帧解得了，没有解码器时算失败
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let f = enc
            .encode(1, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        let (_, data) = FrameHeader::parse(&f.payload).unwrap();
        let mut dec = H264Decoder::new().unwrap();
        assert!(soft_decodes(Some(&mut dec), 320, 192, data));
        assert!(!soft_decodes(None, 320, 192, data));
        // 接口的默认实现：自己管码控，没有说明，没有设属性失败
        let mut plain = fake_ok(320, 192, 30, 0).unwrap();
        plain.set_qp(20);
        plain.give_up_qp();
        assert!(plain.qp_floor().is_none() && plain.describe().is_empty());
        assert_eq!(plain.take_set_failures(), 0);
        assert!(
            !plain.own_rate_control_needs_help(),
            "默认按原来的规则补清晰"
        );
        // 本系统（CI 的 Linux 没有硬件编码器；Windows、macOS 上真的测）
        assert!(!hardware_report(320, 192, &frames).is_empty());
    }

    /// 假硬件编码器：码流和 `FakeHw` 一样，但把 SPS 里的档次、级别改成指定的值（模拟不照办的编码器）。
    #[derive(Debug)]
    struct PatchedProfile {
        inner: Box<dyn HardwareEncoder>,
        profile: u8,
        flags: u8,
        level: u8,
    }

    impl HardwareEncoder for PatchedProfile {
        fn name(&self) -> &str {
            "改了档次的假硬件"
        }
        fn size(&self) -> (u32, u32) {
            self.inner.size()
        }
        fn encode(
            &mut self,
            nv12: &[u8],
            bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            let got = self.inner.encode(nv12, bps, force_key)?;
            Ok(got.map(|(mut data, key)| {
                // 起始码之后第一个 SPS（NAL 头 0x67）：后面三个字节是档次、约束标志、级别
                if let Some(at) = data.windows(4).position(|w| w == [0, 0, 1, 0x67]) {
                    data[at + 4] = self.profile;
                    data[at + 5] = self.flags;
                    data[at + 6] = self.level;
                }
                (data, key)
            }))
        }
    }

    fn patched(
        w: u32,
        h: u32,
        fps: u32,
        profile: u8,
        flags: u8,
        level: u8,
    ) -> Box<dyn HardwareEncoder> {
        Box::new(PatchedProfile {
            inner: fake_ok(w, h, fps, 0).unwrap(),
            profile,
            flags,
            level,
        })
    }

    fn fake_main_profile(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(patched(w, h, fps, 77, 0x00, 40))
    }

    /// Extended 档次：没测过接收端解不解得了，不接受。
    fn fake_extended_profile(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(patched(w, h, fps, 88, 0x00, 40))
    }

    /// High 10：10 位，没测过，不接受。
    fn fake_high10_profile(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(patched(w, h, fps, 110, 0x00, 40))
    }

    fn fake_baseline_no_set1(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(patched(w, h, fps, 66, 0x00, 40))
    }

    /// 硬件编码器出了没测过的档次（Extended、High 10）：第一个关键帧就不能发，当作硬件出错，改用软件编码。
    #[test]
    fn hardware_with_a_profile_receivers_cannot_decode_is_a_failure() {
        let openers: [HardwareOpener; 2] = [fake_extended_profile, fake_high10_profile];
        for open in openers {
            let mut enc = H264Encoder::new(30).with_hardware(open);
            let f = enc
                .encode(1, &picture(320, 192), true, 50_000)
                .unwrap()
                .unwrap();
            // 发出去的是软件（OpenH264）编的关键帧，接收端解得了
            assert!(f.key);
            let (_, data) = FrameHeader::parse(&f.payload).unwrap();
            let sps = sps::find_sps(data).unwrap();
            assert_eq!(
                sps::check_for_receivers(&sps),
                sps::ProfileCheck::Fine,
                "发出的码流：{}",
                sps.describe()
            );
            let name = enc.backend_name();
            assert!(name.starts_with("软件 OpenH264（硬件出错："), "{name}");
            assert!(name.contains("OpenH264"), "{name}");
            assert_eq!(enc.hw_failures, 1, "走现有的出错、再试规则");
            assert!(enc.hw_retry_at.is_some());
        }
    }

    /// 档次合格的硬件编码器照常用；Main、Baseline 没带 constraint_set1 只警告（Windows 的接收端会用 CPU 解），也照常用。
    #[test]
    fn hardware_with_good_or_merely_slow_profile_stays() {
        let cases: [(HardwareOpener, &str); 3] = [
            (fake_ok, "硬件 假硬件"),
            (fake_main_profile, "硬件 改了档次的假硬件"),
            (fake_baseline_no_set1, "硬件 改了档次的假硬件"),
        ];
        for (open, want) in cases {
            let mut enc = H264Encoder::new(30).with_hardware(open);
            for id in 1..4u32 {
                enc.encode(id, &picture(320, 192), true, 50_000)
                    .unwrap()
                    .unwrap();
            }
            assert!(enc.hw_profile_checked);
            assert_eq!(enc.backend_name(), want);
            assert_eq!(enc.hw_failures, 0);
        }
    }

    #[test]
    fn profile_check_can_be_switched_off() {
        assert!(profile_check_off(Some(std::ffi::OsStr::new("0"))));
        assert!(!profile_check_off(Some(std::ffi::OsStr::new("1"))));
        assert!(!profile_check_off(None));
    }

    #[test]
    fn capture_adapter_hint() {
        // 0（不知道）不改；记下之后读得到
        let before = capture_adapter();
        note_capture_adapter(0);
        assert_eq!(capture_adapter(), before);
        note_capture_adapter(0x1_86a3);
        assert_eq!(capture_adapter(), Some(0x1_86a3));
        note_capture_adapter(0);
        assert_eq!(capture_adapter(), Some(0x1_86a3), "不会被 0 清掉");
    }

    fn fake_holds_back(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(Box::new(FakeHw {
            size: (w, h),
            frames: 0,
            fail_at: 0,
            soft: H264Encoder::new(fps).with_hardware(fake_none),
            always_key: false,
            hold_back: true,
            held: None,
            ready: None,
            poll_error: false,
            drop_keys: 0,
        }))
    }

    fn fake_poll_fails(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(Box::new(FakeHw {
            size: (w, h),
            frames: 0,
            fail_at: 0,
            soft: H264Encoder::new(fps).with_hardware(fake_none),
            always_key: false,
            hold_back: true,
            held: None,
            ready: None,
            poll_error: true,
            drop_keys: 0,
        }))
    }

    /// 原尺寸时不看控制端窗口（控制端显卡缩放，文字最清楚）；按比例缩小时再放进窗口；尺寸真的变了才出关键帧。
    #[test]
    fn view_only_matters_when_scaled_down() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let size = |f: &EncodedFrame| {
            let (h, _) = FrameHeader::parse(&f.payload).unwrap();
            (h.width, h.height)
        };
        enc.set_view(Some((120, 72)));
        let f = enc
            .encode(1, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        assert_eq!(size(&f), (320, 192), "原尺寸");
        enc.set_view(Some((100, 60)));
        assert!(enc.wants_refine(), "窗口变了：画面不动也要编一次");
        let f = enc.encode(2, &picture(320, 192), false, 50_000).unwrap();
        assert!(f.is_none_or(|f| !f.key), "尺寸没变：不出关键帧");
        enc.set_scale(500);
        let f = enc
            .encode(3, &picture(320, 192), false, 50_000)
            .unwrap()
            .unwrap();
        assert!(f.key);
        assert_eq!(size(&f), (100, 60), "半分辨率 160×96 再放进窗口");
        assert_eq!(enc.timing().key_reason, "编码分辨率变了");
        enc.set_view(None);
        let f = enc
            .encode(4, &picture(320, 192), false, 50_000)
            .unwrap()
            .unwrap();
        assert!(f.key);
        assert_eq!(size(&f), (160, 96));
        assert_eq!(enc.timing().key_reason, "控制端窗口大小变了");
    }

    /// 第一帧不收（像 Media Foundation 的 `MF_E_NOTACCEPTING`），之后照常编。
    #[derive(Debug)]
    struct RejectsFirst {
        calls: u32,
        rejected: bool,
        soft: H264Encoder,
    }

    impl HardwareEncoder for RejectsFirst {
        fn name(&self) -> &str {
            "不收第一帧"
        }
        fn size(&self) -> (u32, u32) {
            (320, 192)
        }
        fn encode(
            &mut self,
            _nv12: &[u8],
            _bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.calls += 1;
            self.rejected = self.calls == 1;
            if self.rejected {
                return Ok(None);
            }
            // 第一帧的关键帧要求没送到：第二帧必须重新要求
            assert!(self.calls != 2 || force_key, "关键帧要求丢了");
            let f = self
                .soft
                .encode(self.calls, &picture(320, 192), true, 100_000)
                .unwrap()
                .unwrap();
            let (_, data) = FrameHeader::parse(&f.payload).unwrap();
            Ok(Some((data.to_vec(), f.key)))
        }
        fn last_rejected(&self) -> bool {
            self.rejected
        }
    }

    fn fake_rejects_first(
        _w: u32,
        _h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(Box::new(RejectsFirst {
            calls: 0,
            rejected: false,
            soft: H264Encoder::new(fps).with_hardware(fake_none),
        }))
    }

    /// 诊断日志用的分步耗时和关键帧原因。
    #[test]
    fn timing_and_keyframe_reasons() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let f = enc
            .encode(1, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        assert!(f.key);
        let t = enc.timing();
        assert_eq!((t.width, t.height, t.hardware), (320, 192, false));
        assert_eq!(t.key_reason, "第一帧或尺寸变了");
        enc.on_lost(1);
        enc.encode(2, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        assert_eq!(enc.timing().key_reason, "有帧丢了（接收端解不了后面的帧）");
        enc.encode(3, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        assert_eq!(enc.timing().key_reason, "", "不是关键帧");
        enc.set_scale(500);
        enc.encode(4, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        let t = enc.timing();
        assert_eq!(t.key_reason, "编码分辨率变了");
        assert_eq!((t.width, t.height), (160, 96));
        // 画面没变、什么都不编：耗时清零，不沿用上一次的
        let _ = enc.encode(5, &picture(320, 192), false, 50_000).unwrap();
        assert_eq!(enc.convert_micros(), 0);
    }

    /// 编码器没收的帧不等它的输出（不算攒着），它带的关键帧要求留给下一帧。
    #[test]
    fn rejected_frame_keeps_the_keyframe_request() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_rejects_first);
        assert_eq!(enc.backend_name(), "软件 OpenH264", "还没开始编码");
        assert!(enc
            .encode(1, &picture(320, 192), true, 50_000)
            .unwrap()
            .is_none());
        assert!(enc.hw_sent.is_empty(), "没收的帧不算攒着");
        let f = enc
            .encode(2, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        assert!(f.key);
        assert_eq!(enc.backend_name(), "硬件 不收第一帧");
    }

    /// 画面停下后取攒着的帧时编码器出错：改用软件编码（说明原因），之后照常出画面。
    #[test]
    fn hardware_error_while_draining_falls_back_to_software() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_poll_fails);
        assert!(enc
            .encode(1, &picture(320, 192), true, 50_000)
            .unwrap()
            .is_none());
        assert!(enc
            .encode(2, &picture(320, 192), true, 50_000)
            .unwrap()
            .is_some());
        // 画面不变：去取攒着的帧，出错
        assert!(enc
            .encode(3, &picture(320, 192), false, 50_000)
            .unwrap()
            .is_none());
        assert_eq!(
            enc.backend_name(),
            "软件 OpenH264（硬件出错：模拟取帧出错）"
        );
        let f = enc
            .encode(4, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        assert!(f.key, "改用软件后从关键帧开始");
    }

    /// 同步的编码器（Media Foundation）不攒帧：默认的 poll、drain 什么都不做。
    #[test]
    fn synchronous_hardware_has_nothing_pending() {
        #[derive(Debug)]
        struct Sync;
        impl HardwareEncoder for Sync {
            fn name(&self) -> &str {
                "同步"
            }
            fn size(&self) -> (u32, u32) {
                (2, 2)
            }
            fn encode(
                &mut self,
                _: &[u8],
                _: u64,
                _: bool,
            ) -> Result<Option<(Vec<u8>, bool)>, String> {
                Ok(Some((vec![1], true)))
            }
        }
        let mut e = Sync;
        assert_eq!(e.poll(), Ok(None));
        assert_eq!(e.drain(), Ok(()));
        assert_eq!(e.encode(&[], 0, true), Ok(Some((vec![1], true))));
        assert_eq!((e.name(), e.size()), ("同步", (2, 2)));
    }

    /// 异步编码器攒一帧（像 Intel Mac）：每次取回上一帧，只有第一帧是关键帧，软件解码接得上；
    /// 画面停下后把攒着的最后一帧取出来，不会丢。
    #[test]
    fn asynchronous_hardware_is_drained_in_order() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_holds_back);
        let mut dec = H264Decoder::new().unwrap();
        let mut got = Vec::new();
        for id in 1..8u32 {
            let f = enc.encode(id, &picture(320, 192), true, 50_000).unwrap();
            if id == 1 {
                assert!(f.is_none(), "第一帧还攒在编码器里");
                assert!(enc.wants_refine(), "有攒着的帧：要接着调用");
            }
            got.extend(f);
        }
        assert_eq!(got.len(), 6);
        assert!(
            got[0].key && got.iter().skip(1).all(|f| !f.key),
            "只有第一帧是关键帧"
        );
        for f in &got {
            decode(&mut dec, f).unwrap();
        }
        // 画面停下：先取不到，停够了让编码器交出最后一帧
        let mut last = None;
        for id in 8..40u32 {
            if let Some(f) = enc.encode(id, &picture(320, 192), false, 50_000).unwrap() {
                last = Some(f);
                break;
            }
        }
        decode(&mut dec, &last.expect("最后一帧要取出来")).unwrap();
        assert_eq!(enc.backend_name(), "硬件 假硬件");
    }

    #[test]
    fn hardware_that_only_makes_keyframes_is_dropped() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_always_key);
        let mut keys = 0;
        for id in 1..12u32 {
            // 画面一直在变（鼠标在动）
            let f = enc
                .encode(id, &picture(320, 192), true, 50_000)
                .unwrap()
                .unwrap();
            keys += u32::from(f.key);
        }
        // 第一帧（要求的）加 5 个没要求的之后改用软件，之后是增量帧
        assert!(enc.backend_name().starts_with("软件 OpenH264（"));
        assert!(keys <= 1 + UNASKED_KEY_LIMIT + 1, "{keys}");
    }

    /// 测试用的显卡画面：`picture` 转成 NV12。
    /// 假硬件编码器的剧本（每个测试线程一份）：按剧本出假的码流（片 QP、字节数、填充数据照剧本来），记下收到的码率和 QP。
    #[derive(Debug, Default)]
    struct Script {
        /// 逐帧给 QP 的模式：最小 QP（`None`：编码器自己管码控）。
        floor: Option<u8>,
        /// 逐帧给 QP 时照不照办（不照办：码流里一直是 QP 45）。
        honest: bool,
        /// 编码器自己管码控时依次出的 QP（用完了重复最后一个）。
        qps: std::collections::VecDeque<u8>,
        bytes: usize,
        filler: usize,
        /// 出读不出 QP 的码流。
        garbage: bool,
        /// 下一次取“设属性失败次数”时报这么多。
        set_failures: u32,
        /// 不要我们帮着管码控（像 VideoToolbox、VA-API）：按原来的规则补清晰。默认要（像 Media Foundation）。
        old_rule: bool,
        /// 码控放不下就丢整帧（像 VideoToolbox）。
        drops: bool,
        opens: u32,
        gave_up: bool,
        /// 每帧收到的码率。
        bps: Vec<u64>,
        /// 每次收到的 QP。
        asked: Vec<u8>,
    }

    thread_local! {
        static SCRIPT: std::cell::RefCell<Script> = std::cell::RefCell::new(Script::default());
    }

    fn script<T>(f: impl FnOnce(&mut Script) -> T) -> T {
        SCRIPT.with(|s| f(&mut s.borrow_mut()))
    }

    #[derive(Debug)]
    struct Scripted {
        size: (u32, u32),
        last: u8,
    }

    impl HardwareEncoder for Scripted {
        fn name(&self) -> &str {
            "按剧本的假硬件"
        }
        fn size(&self) -> (u32, u32) {
            self.size
        }
        fn encode(
            &mut self,
            _nv12: &[u8],
            bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            let asked = self.last;
            Ok(Some(script(|s| {
                s.bps.push(bps);
                if s.garbage {
                    return (vec![0x55; s.bytes], force_key);
                }
                let qp = match s.floor.filter(|_| !s.gave_up) {
                    Some(_) if s.honest => asked,
                    Some(_) => 45,
                    None => {
                        let q = s.qps.front().copied().unwrap_or(30);
                        if s.qps.len() > 1 {
                            s.qps.pop_front();
                        }
                        q
                    }
                };
                (
                    slice_qp::tests::frame(qp, force_key, s.bytes, s.filler),
                    force_key,
                )
            })))
        }
        fn accepts(&self, _handle: &GpuHandle) -> bool {
            true
        }
        fn encode_gpu(
            &mut self,
            _frame: &dyn GpuFrame,
            bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.encode(&[], bps, force_key)
        }
        fn qp_floor(&self) -> Option<u8> {
            script(|s| s.floor.filter(|_| !s.gave_up))
        }
        fn set_qp(&mut self, qp: u8) {
            self.last = qp;
            script(|s| s.asked.push(qp));
        }
        fn give_up_qp(&mut self) {
            script(|s| s.gave_up = true);
        }
        fn describe(&self) -> Vec<String> {
            vec!["假硬件的说明".to_owned()]
        }
        fn take_set_failures(&mut self) -> u32 {
            script(|s| std::mem::take(&mut s.set_failures))
        }
        fn drops_over_budget(&self) -> bool {
            script(|s| s.drops)
        }
        fn own_rate_control_needs_help(&self) -> bool {
            script(|s| !s.old_rule)
        }
    }

    fn scripted(w: u32, h: u32, _fps: u32, _bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
        script(|s| s.opens += 1);
        Ok(Box::new(Scripted {
            size: (w, h),
            last: 0,
        }))
    }

    /// 画面停下之后一直调用，直到编码器说不用再补；返回补清晰出了几帧。
    fn refine_until_quiet(enc: &mut H264Encoder, screen: &Screen, budget: usize) -> usize {
        let mut frames = 0;
        for id in 0..400 {
            if enc.encode(id, screen, false, budget).unwrap().is_some() {
                frames += 1;
            } else if !enc.wants_refine() {
                break;
            }
        }
        assert!(!enc.wants_refine(), "补清晰一定有出口");
        frames
    }

    /// 回归（2026-11-29 用户日志，Windows Quick Sync，`H-hw-encoder-quality.md`）：硬件编码器补清晰以前补 12 帧就停，
    /// 96% 的情况编码器还在出残差。现在按码流里的 QP 判断：没降到门限就接着补，用不满预算时把码率抬上去；
    /// 编码器出填充数据就停。
    #[test]
    fn hardware_refine_follows_the_qp_in_the_stream_and_raises_the_rate() {
        script(|s| {
            *s = Script {
                // 关键帧 QP 40，之后每帧降 1 到 16
                qps: (16..=40).rev().collect(),
                bytes: 1000,
                ..Script::default()
            };
        });
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        let screen = picture(320, 192);
        let key = enc.encode(1, &screen, true, 4000).unwrap().unwrap();
        assert!(key.key);
        assert_eq!(enc.timing().qp, Some(40));
        assert_eq!(enc.timing().budget_bytes, 4000);
        // QP 39、38……16：24 帧，是以前 12 帧的两倍；最后一帧的 QP 到了门限
        assert_eq!(refine_until_quiet(&mut enc, &screen, 4000), 24);
        assert_eq!(enc.timing().qp, None, "最后一次没出帧");
        // 每帧只有预算的四分之一：码率一步步抬到 4 倍
        let base = 4000 * 8 * 30;
        let bps = script(|s| std::mem::take(&mut s.bps));
        assert_eq!(
            bps[..7],
            [
                base,
                base,
                base * 3 / 2,
                base * 9 / 4,
                base * 27 / 8,
                base * 4,
                base * 4
            ]
        );
        // 画面又变了：码率回到 1 倍，补清晰重新开始
        script(|s| {
            s.qps = [30, 29].into();
            s.set_failures = 2;
        });
        assert!(enc.encode(50, &screen, true, 4000).unwrap().is_some());
        assert_eq!(enc.timing().set_failures, 2, "设属性失败的次数报上来");
        assert_eq!(script(|s| s.bps.pop()), Some(base));
        // 这回编码器出的一大半是填充数据：补一帧就停
        script(|s| s.filler = 600);
        assert_eq!(refine_until_quiet(&mut enc, &screen, 4000), 1);
        assert_eq!(enc.timing().filler_bytes, 0, "最后一次没出帧");
        // 显卡画面走同一套
        script(|s| {
            s.filler = 0;
            s.qps = [18, 17, 16].into();
        });
        let frame = Frame::Gpu(gpu_frame(320, 192));
        assert!(enc.encode_frame(60, &frame, true, 4000).unwrap().is_some());
        let mut frames = 0;
        for id in 61..100 {
            frames += usize::from(enc.encode_frame(id, &frame, false, 4000).unwrap().is_some());
        }
        assert_eq!(frames, 2, "QP 17、16");
        assert!(!enc.wants_refine());
    }

    /// 首个关键帧已经是原尺寸（显卡采集）：带着 QP 的任务来了就要一个关键帧，一直带着也只要一次。
    /// 自己管码控的编码器只收到 QP 上限，逐帧给 QP 的直接按它编；软件编码一样。
    #[test]
    fn a_key_qp_asks_for_exactly_one_key_at_the_same_size() {
        for floor in [None, Some(16)] {
            script(|s| {
                *s = Script {
                    qps: [38].into(),
                    bytes: 2000,
                    floor,
                    honest: true,
                    ..Script::default()
                };
            });
            let mut enc = H264Encoder::new(30).with_hardware(scripted);
            let screen = picture(320, 192);
            assert!(enc.encode(1, &screen, true, 500).unwrap().unwrap().key);
            enc.set_key_qp(Some(25));
            assert!(enc.encode(2, &screen, false, 500).unwrap().unwrap().key);
            if floor.is_some() {
                assert_eq!(script(|s| s.asked.last().copied()), Some(25));
            }
            enc.set_key_qp(Some(25));
            assert!(!enc.encode(3, &screen, true, 500).unwrap().unwrap().key);
            enc.set_key_qp(None);
            assert!(!enc.encode(4, &screen, true, 500).unwrap().unwrap().key);
        }
        let mut soft = H264Encoder::new(30).with_hardware(fake_none);
        let screen = picture(320, 192);
        soft.encode(1, &screen, true, 500).unwrap();
        soft.set_key_qp(Some(25));
        let sharp = soft.encode(2, &screen, false, 500).unwrap().unwrap();
        assert!(sharp.key && sharp.qp == Some(25), "{:?}", sharp.qp);
    }

    /// 2027-01-01 真机日志：VideoToolbox 首个关键帧远超码率，之后连丢 5 帧。下限一次抬够；
    /// 不丢帧的编码器不抬。
    #[test]
    fn a_dropping_encoder_gets_room_for_its_key_at_once() {
        for drops in [true, false] {
            script(|s| {
                *s = Script {
                    qps: [38].into(),
                    bytes: 20_000,
                    old_rule: true,
                    drops,
                    ..Script::default()
                };
            });
            let mut enc = H264Encoder::new(30).with_hardware(scripted);
            let screen = picture(320, 192);
            assert!(enc.encode(1, &screen, true, 500).unwrap().unwrap().key);
            assert!(enc.encode(2, &screen, true, 500).unwrap().is_some());
            let bps = script(|s| std::mem::take(&mut s.bps));
            assert_eq!(bps[1], if drops { enc.max_bps } else { bps[0] });
            assert!(bps[0] < 2_000_000);
        }
    }

    /// 回归（2026-11-29，Quick Sync）：运行中改码率对编码器不起作用，它一直按打开时的码率（1 Mbps 起步）编，整场都糊。
    /// 码率抬了、帧还是小而且 QP 高：按现在的码率重开一次，之后不再重开。
    #[test]
    fn hardware_stuck_at_its_opening_rate_is_reopened_once() {
        script(|s| {
            *s = Script {
                qps: [38].into(),
                bytes: 1000,
                ..Script::default()
            };
        });
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        let screen = picture(320, 192);
        // 按每帧 500 字节打开，之后预算升到 4000：帧还是 1000 字节、QP 38
        assert!(enc.encode(1, &screen, true, 500).unwrap().unwrap().key);
        let mut keys = Vec::new();
        for id in 2..60 {
            let f = enc.encode(id, &screen, true, 4000).unwrap().unwrap();
            if f.key {
                keys.push(id);
                assert_eq!(
                    enc.timing().key_reason,
                    "硬件编码器不跟码率，按现在的码率重开"
                );
            }
        }
        assert_eq!(keys, [14], "第 12 帧判出来，下一帧重开，只重开一次");
        assert_eq!(script(|s| s.opens), 2);
        // 码率降到打开时的三分之二以下、帧还超过预算两倍：也重开一次
        for id in 60..100 {
            let f = enc.encode(id, &screen, true, 400).unwrap().unwrap();
            if f.key {
                keys.push(id);
            }
        }
        assert_eq!(keys, [14, 72]);
        assert_eq!(script(|s| s.opens), 3);
    }

    /// 没标“要我们帮着管码控”的硬件编码器（VideoToolbox、VA-API）：和第 2a 步之前一样——补 12 帧或者一帧小于 64 B 就停，
    /// 码率原样交给编码器，不因为不跟码率重开；码流里的 QP 照样读进诊断。同一个剧本标了的话走新的规则（对照）。
    #[test]
    fn hardware_without_help_keeps_the_old_refine_rule() {
        let screen = picture(320, 192);
        let base = 4000 * 8 * 30;
        // QP 每帧降 1：原来的规则补 12 帧（QP 39 到 28）就停，新的补到 QP 16（24 帧）；
        // 一大半是填充数据：原来的规则不看，照样补 12 帧，新的补一帧就停
        for (old_rule, filler, want) in [
            (true, 0, 12),
            (false, 0, 24),
            (true, 600, 12),
            (false, 600, 1),
        ] {
            script(|s| {
                *s = Script {
                    old_rule,
                    qps: (16..=40).rev().collect(),
                    bytes: 1000,
                    filler,
                    ..Script::default()
                };
            });
            let mut enc = H264Encoder::new(30).with_hardware(scripted);
            assert!(enc.encode(1, &screen, true, 4000).unwrap().unwrap().key);
            assert_eq!(enc.timing().qp, Some(40), "QP 照样读进诊断");
            assert_eq!(enc.timing().budget_bytes, 4000);
            assert_eq!(
                refine_until_quiet(&mut enc, &screen, 4000),
                want,
                "原来的规则：{old_rule}，填充 {filler} B"
            );
            // 原来的规则：码率一律原样；新的：补清晰时抬上去（补一帧就停的那次还没来得及抬）
            let bps = script(|s| std::mem::take(&mut s.bps));
            assert!(bps.iter().all(|b| *b >= base), "{bps:?}");
            let boosted = bps.iter().any(|b| *b > base);
            assert_eq!(boosted, !old_rule && filler == 0, "{bps:?}");
            // 帧很小：两种规则都补一帧就停
            script(|s| (s.bytes, s.filler) = (63, 0));
            assert!(enc.encode(50, &screen, true, 4000).unwrap().is_some());
            assert_eq!(refine_until_quiet(&mut enc, &screen, 4000), 1);
        }
        // 码率抬了、编码器还按打开时的码率出（帧小、QP 高）：原来的规则不重开，新的第 14 帧重开
        for (old_rule, want, opens) in [(true, vec![1], 1), (false, vec![1, 14], 2)] {
            script(|s| {
                *s = Script {
                    old_rule,
                    qps: [38].into(),
                    bytes: 1000,
                    ..Script::default()
                };
            });
            let mut enc = H264Encoder::new(30).with_hardware(scripted);
            let mut keys = Vec::new();
            for id in 1..60 {
                let budget = if id == 1 { 500 } else { 4000 };
                if enc.encode(id, &screen, true, budget).unwrap().unwrap().key {
                    keys.push(id);
                }
            }
            assert_eq!(keys, want, "原来的规则：{old_rule}");
            assert_eq!(script(|s| s.opens), opens);
            let bps = script(|s| std::mem::take(&mut s.bps));
            assert_eq!(bps.first(), Some(&(500 * 8 * 30)));
            assert!(
                bps.iter().skip(1).all(|b| *b == base),
                "码率原样交给编码器：{bps:?}"
            );
        }
    }

    #[test]
    fn a_stale_wide_estimate_cannot_fund_an_unknown_full_screen_change_at_qp16() {
        let plan = |stale, rate, link, scale, budget, last_qp| {
            script(|s| {
                *s = Script {
                    floor: Some(16),
                    honest: true,
                    ..Script::default()
                };
            });
            let mut enc = H264Encoder::new(30);
            enc.hw = Some(scripted(2240, 1400, 30, rate).unwrap());
            enc.set_pace(Pace {
                at: Time(9_999_900),
                rate_bps: rate,
                link_bps: link,
            });
            enc.set_scale(scale);
            enc.set_rate_stale(stale);
            enc.last_budget = budget;
            enc.qp.on_frame(
                qp::Kind::Refine,
                82_578,
                last_qp,
                2240 * 1400,
                qp::Coded::Unknown,
            );
            let (_, request) = enc.hw_plan(true, false, rate, 2240, 1400).unwrap();
            request.unwrap().1
        };
        let rate = 11_650_560;
        let link = 14_563_589;
        assert_eq!(plan(true, rate, link, 1000, 60_734, 16), 22);
        assert_eq!(plan(true, rate, link, 1000, 60_734, 28), 28);
        assert_eq!(plan(false, rate, link, 1000, 60_734, 16), 16);
        assert_eq!(plan(true, 3_500_000, link, 1000, 60_734, 16), 16);
        assert_eq!(plan(true, rate, 4_000_000, 1000, 60_734, 16), 16);
        assert_eq!(plan(true, rate, link, 500, 60_734, 16), 16);
        assert_eq!(plan(true, rate, link, 1000, 1_000_000, 16), 16);
    }

    #[test]
    fn native_gpu_first_key_avoids_maximum_quantization_within_startup_budget() {
        let frame = Frame::Gpu(gpu_frame(2240, 1400));
        let first_qp = |link_bps, limit, scale, id| {
            script(|s| {
                *s = Script {
                    floor: Some(16),
                    honest: true,
                    bytes: 23847,
                    ..Script::default()
                };
            });
            let mut enc = H264Encoder::new(60).with_hardware(scripted);
            enc.set_scale(scale);
            enc.set_pace(Pace {
                at: Time::ZERO,
                rate_bps: link_bps,
                link_bps,
            });
            enc.set_burst_limit(limit);
            enc.encode_frame(id, &frame, true, 1312).unwrap().unwrap();
            script(|s| s.asked[0])
        };
        let full = peerdesk_core::scale::FULL_PERMILLE;
        let first = first_qp(700_000, None, full, 1);
        assert!(first < qp::MAX_QP, "起步 QP {first}");
        assert_eq!(first_qp(100_000, None, full, 1), qp::MAX_QP);
        assert_eq!(first_qp(700_000, Some(1312), full, 1), qp::MAX_QP);
        assert_eq!(first_qp(700_000, None, 500, 1), qp::MAX_QP);
        assert_eq!(first_qp(700_000, None, full, 2), qp::MAX_QP);
    }

    /// 编码器认逐帧 QP 时（Media Foundation 的质量模式），QP 由我们给，和软件编码同一个控制器：补到它的最小 QP 为止。
    #[test]
    fn hardware_that_takes_qp_is_driven_by_our_qp_control() {
        script(|s| {
            *s = Script {
                floor: Some(16),
                honest: true,
                bytes: 2000,
                ..Script::default()
            };
        });
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        let screen = picture(320, 192);
        assert!(enc.encode(1, &screen, true, 3000).unwrap().unwrap().key);
        let frames = refine_until_quiet(&mut enc, &screen, 3000);
        let asked = script(|s| std::mem::take(&mut s.asked));
        assert!(frames >= 2, "补了 {frames} 帧：{asked:?}");
        assert!(
            asked.windows(2).all(|w| w[1] <= w[0]),
            "QP 只降不升：{asked:?}"
        );
        assert_eq!(asked.last(), Some(&16), "补到编码器的最小 QP");
        assert!(asked.iter().all(|q| *q >= 16));
        // 码率不抬（码控是关着的）
        assert!(script(|s| s.bps.iter().all(|b| *b == 3000 * 8 * 30)));
        // 画面变了、码率估计过期、读不出 QP 的帧：照常编，不算对不上
        enc.set_rate_stale(true);
        script(|s| s.garbage = true);
        assert!(enc.encode(100, &screen, true, 20_000).unwrap().is_some());
        script(|s| s.garbage = false);
        // 画面大、预算小到一步也补不动：不编空帧，直接停（和软件编码同一个出口）
        script(|s| s.bytes = 200_000);
        let big = Screen::new(1280, 720, 0x0080_8080);
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        assert!(enc.encode(1, &big, true, 1).unwrap().is_some());
        assert_eq!(refine_until_quiet(&mut enc, &big, 1), 0);
        // 显卡画面：同样的出口
        let frame = Frame::Gpu(gpu_frame(1280, 720));
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        assert!(enc.encode_frame(1, &frame, true, 1).unwrap().is_some());
        let mut out = 0;
        for id in 2..60 {
            out += usize::from(enc.encode_frame(id, &frame, false, 1).unwrap().is_some());
        }
        assert_eq!(out, 0);
        assert!(!enc.wants_refine());
        // 不限大帧时限的设置也走得通
        let mut enc = H264Encoder::new(30)
            .with_hardware(scripted)
            .with_big_frame_us(0);
        assert!(enc.encode(1, &screen, true, 3000).unwrap().is_some());
        assert_eq!(script(|s| s.opens), 4);
    }

    /// 回归（2026-11-29 办公室 Quick Sync 机器，`hw_quality` 的显卡上拷测量）：105 个硬件编码任务里有 1 个报的是
    /// “CPU 转换颜色”。那一个是补清晰补不动的那一次（再降一步 QP 的量链路一次装不下，Quick Sync 在 7.4 Mbps 上
    /// 停在 QP 18）：决定不编，显卡画面没准备、也没交给编码器，却照样报成一次编码任务（有宽高、交法是默认值）。
    /// 没干活的这一次不算编码任务（宽为 0，和只取攒着的帧那几次一样）；真交给编码器的每一次都报实际走的那条路。
    #[test]
    fn a_refine_that_is_declined_is_not_reported_as_an_encode_task() {
        // 画面大、预算小到一步也补不动（和 hardware_that_takes_qp_is_driven_by_our_qp_control 里的出口同一个）
        script(|s| {
            *s = Script {
                floor: Some(16),
                honest: true,
                bytes: 200_000,
                ..Script::default()
            };
        });
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        let g = gpu_frame(1280, 720);
        let frame = Frame::Gpu(g.clone());
        assert!(enc.encode_frame(1, &frame, true, 1).unwrap().is_some());
        let t = enc.timing();
        assert!(t.hardware && (t.width, t.height) == (1280, 720), "{t:?}");
        assert_eq!(t.input, InputPath::AsIs);
        let mut declined = 0;
        for id in 2..60 {
            let wanted = enc.wants_refine();
            let before = script(|s| s.bps.len());
            assert!(enc.encode_frame(id, &frame, false, 1).unwrap().is_none());
            assert_eq!(script(|s| s.bps.len()), before, "没有交给编码器");
            // 之前还想补、这一次之后不想了：就是决定不编的那一次
            declined += u32::from(wanted && !enc.wants_refine());
            let t = enc.timing();
            assert_eq!((t.width, t.height), (0, 0), "第 {id} 次不是编码任务：{t:?}");
            assert_eq!((t.convert_us, t.wait_us), (0, 0), "{t:?}");
        }
        assert_eq!(declined, 1, "补不动的那一次走到了");
        assert_eq!(g.reads(), 0);
        // CPU 画面：决定不编之前已经转过颜色（先转换、后定怎么编），这一次干了活，照实报
        let screen = Screen::new(1280, 720, 0x0080_8080);
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        assert!(enc.encode(1, &screen, true, 1).unwrap().is_some());
        let mut worked = 0;
        for id in 2..60 {
            assert!(enc.encode(id, &screen, false, 1).unwrap().is_none());
            let t = enc.timing();
            if t.width > 0 {
                assert!(t.hardware && t.input == InputPath::Cpu, "{t:?}");
                worked += 1;
            }
        }
        assert_eq!(worked, 1);
    }

    /// 编码器说认逐帧 QP、实际不照办（码流里的 QP 和要的差很多）：几帧之后改回它自己的码控，重开、出关键帧。
    #[test]
    fn hardware_that_ignores_our_qp_goes_back_to_its_own_rate_control() {
        script(|s| {
            *s = Script {
                floor: Some(16),
                honest: false,
                bytes: 2000,
                ..Script::default()
            };
        });
        let mut enc = H264Encoder::new(30).with_hardware(scripted);
        let screen = picture(320, 192);
        let mut keys = 0;
        for id in 1..=8 {
            let f = enc.encode(id, &screen, true, 20_000).unwrap().unwrap();
            keys += u32::from(f.key);
        }
        assert!(script(|s| s.gave_up), "对不上 {HW_QP_MISS_LIMIT} 帧就放弃");
        assert_eq!(script(|s| s.opens), 2, "重开一次");
        assert_eq!(keys, 2, "重开后从关键帧开始");
        assert_eq!(
            enc.timing().key_reason,
            "",
            "原因记在重开后的那个关键帧上，后面的帧没有"
        );
        // 之后是它自己的码控：按码流里的 QP 补清晰
        script(|s| s.qps = [17, 16].into());
        assert!(enc.encode(20, &screen, true, 20_000).unwrap().is_some());
        assert_eq!(refine_until_quiet(&mut enc, &screen, 20_000), 1);
    }

    fn gpu_frame(w: u16, h: u16) -> Arc<TestGpuFrame> {
        let screen = picture(w, h);
        let (mut y, mut u, mut v, mut nv12) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        color::rgb_to_i420(screen.pixels(), usize::from(w), &mut y, &mut u, &mut v);
        color::i420_to_nv12(&y, &u, &v, &mut nv12);
        Arc::new(TestGpuFrame::new(Nv12::new(w, h, nv12).unwrap()))
    }

    /// 回归（2026-11-27 Windows 局域网日志，`P-fps-bitrate.md` W1）：硬件编码器运行中出错改用软件之后，过一阵再试硬件；
    /// 每次换编码器从关键帧开始，接收端一路都解得出；出错次数多了就一直用软件。
    #[test]
    fn hardware_is_tried_again_after_a_failure_and_given_up_after_a_few() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_failing);
        // 默认隔 30 秒才再试：出错后紧接着的帧还是软件
        let mut dec = H264Decoder::new().unwrap();
        let mut id = 0u32;
        let mut next = |enc: &mut H264Encoder, dec: &mut H264Decoder| {
            id += 1;
            let f = enc
                .encode(id, &picture(320, 192), true, 5000)
                .unwrap()
                .unwrap();
            decode(dec, &f).unwrap();
            (f.key, enc.timing().hardware)
        };
        assert_eq!(next(&mut enc, &mut dec), (true, true));
        assert_eq!(next(&mut enc, &mut dec), (false, true));
        assert_eq!(
            next(&mut enc, &mut dec),
            (true, false),
            "第 3 帧出错，软件从关键帧开始"
        );
        assert_eq!(next(&mut enc, &mut dec), (false, false), "没到时间，不试");
        assert!(enc.backend_name().starts_with("软件 OpenH264（硬件出错"));
        // 到时间了（测试里把间隔改成 0）：再试硬件，从关键帧开始
        enc.hw_retry_after = std::time::Duration::ZERO;
        enc.hw_retry_at = Some(std::time::Instant::now());
        assert_eq!(next(&mut enc, &mut dec), (true, true));
        assert_eq!(enc.timing().key_reason, "再试硬件编码");
        assert_eq!(enc.backend_name(), "硬件 假硬件");
        assert_eq!(next(&mut enc, &mut dec), (false, true));
        // 假硬件每次打开后的第 3 帧都出错：第 2、3、4 次出错
        for failures in 2..=4u32 {
            assert_eq!(
                next(&mut enc, &mut dec),
                (true, false),
                "第 {failures} 次出错"
            );
            assert_eq!(enc.hw_failures, failures);
            if failures <= HW_RETRY_MAX {
                assert_eq!(next(&mut enc, &mut dec), (true, true), "再试");
                assert_eq!(next(&mut enc, &mut dec), (false, true));
            }
        }
        // 出错 4 次（再试了 3 次）：这场会话一直用软件
        assert!(enc.hw_retry_at.is_none());
        for _ in 0..3 {
            assert_eq!(next(&mut enc, &mut dec), (false, false));
        }
    }

    /// 回归（2026-11-27 Mac 日志，`P-fps-bitrate.md` M2）：码率低到硬件编码器的码控放不下一帧时，它把帧整个丢掉；
    /// 不能一直丢下去——每丢一次把给它的码率下限翻倍，几帧之内一定出帧；丢的那几帧告诉发送端“是预算不够”。
    #[test]
    fn a_hardware_encoder_that_drops_frames_for_lack_of_bitrate_is_given_more() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST_BPS: AtomicU64 = AtomicU64::new(0);
        /// 码率不到 1 Mbps 就把帧丢掉的硬件编码器（像 VideoToolbox 带 100 ms 的 DataRateLimits）。
        #[derive(Debug)]
        struct Starved(FakeHw);
        impl HardwareEncoder for Starved {
            fn name(&self) -> &str {
                "码率不够就丢帧"
            }
            fn size(&self) -> (u32, u32) {
                self.0.size
            }
            fn encode(
                &mut self,
                nv12: &[u8],
                bps: u64,
                force_key: bool,
            ) -> Result<Option<(Vec<u8>, bool)>, String> {
                LAST_BPS.store(bps, Ordering::Relaxed);
                if bps < 1_000_000 {
                    return Ok(Some((Vec::new(), false)));
                }
                // 之前要的关键帧都被丢了：出帧的这一次必须还带着关键帧要求（假硬件的第一帧会检查）
                self.0.encode(nv12, bps, force_key)
            }
        }
        fn starved(w: u32, h: u32, fps: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
            Ok(Box::new(Starved(FakeHw {
                size: (w, h),
                frames: 0,
                fail_at: 0,
                soft: H264Encoder::new(fps).with_hardware(fake_none),
                always_key: false,
                hold_back: false,
                held: None,
                ready: None,
                poll_error: false,
                drop_keys: 0,
            })))
        }
        let mut enc = H264Encoder::new(30).with_hardware(starved);
        let screen = picture(64, 64);
        // 预算 100 字节一帧：24 kbps，按下限是 64 kbps。64 → 128 → 256 → 512 kbps 都被丢，1024 kbps 出帧
        let mut seen = Vec::new();
        let mut out = None;
        for id in 1..=8 {
            let f = enc.encode(id, &screen, true, 100).unwrap();
            seen.push((LAST_BPS.load(Ordering::Relaxed), enc.timing().dropped));
            if f.is_some() {
                out = f;
                break;
            }
            assert!(enc.wants_refine(), "丢了的帧还要接着编");
        }
        assert_eq!(
            seen,
            [
                (64_000, true),
                (128_000, true),
                (256_000, true),
                (512_000, true),
                (1_024_000, false)
            ]
        );
        assert!(out.unwrap().key);
        assert!(enc.timing().hardware, "不因为丢帧换软件");
        // 学到的下限留着：之后预算再小也不低于它
        assert!(enc.encode(9, &screen, true, 100).unwrap().is_some());
        assert_eq!(LAST_BPS.load(Ordering::Relaxed), 1_024_000);
        // 按尺寸算的下限：码控的 100 ms 窗口里放得下 0.02 比特每像素的一帧
        assert_eq!(hw_floor_bps(2880, 1800), 1_036_800);
        assert_eq!(hw_floor_bps(1920, 1080), 414_720);
        assert_eq!(hw_floor_bps(0, 0), 0);
    }

    /// 读回显卡画面的时间单独记（等显卡，不是 CPU 在算）；CPU 上转换的画面没有这一项。
    #[test]
    fn gpu_readback_time_is_reported_separately_from_cpu_work() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let frame = Frame::Gpu(gpu_frame(320, 192));
        enc.encode_frame(1, &frame, true, 50_000).unwrap().unwrap();
        let t = enc.timing();
        assert!(t.wait_us <= t.convert_us, "读回包含在转换里：{t:?}");
        assert!(!t.dropped);
        enc.encode(2, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        assert_eq!(enc.timing().wait_us, 0, "CPU 画面没有读回");
        // 硬件编码器不认这个句柄：读回一次再交，也记在等待里
        let mut hw = H264Encoder::new(30).with_hardware(fake_ok);
        hw.encode_frame(1, &frame, true, 50_000).unwrap().unwrap();
        let t = hw.timing();
        assert!(t.hardware && t.wait_us <= t.convert_us, "{t:?}");
    }

    /// 软件编码一段固定的操作，返回每一帧的（是否出帧、是否关键帧、字节数、码流的哈希）。
    /// 覆盖软件路径的每个分支：新开编码器（按默认 QP、窄带上先初始化再按粗 QP 编）、在变的帧、静止后补清晰、
    /// 丢帧后要关键帧、整屏变化超出大帧时限重编、换尺寸、显卡画面读回、码率估计过期。
    fn software_script() -> Vec<(bool, bool, usize, u64)> {
        fn hash(data: &[u8]) -> u64 {
            data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
                (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3)
            })
        }
        let mut out = Vec::new();
        let mut push = |f: Option<EncodedFrame>| {
            out.push(f.map_or((false, false, 0, 0), |f| {
                (true, f.key, f.payload.len(), hash(&f.payload))
            }));
        };
        let a = picture(640, 360);
        let mut b = a.clone();
        b.fill(40, 40, 200, 120, 0x0020_40ff);
        let mut c = Screen::new(640, 360, 0x00f0_f0f0);
        for i in 0..40u16 {
            c.fill(
                i * 16,
                (i * 7) % 300,
                12,
                40,
                0x0010_1010 + u32::from(i) * 0x0003_0507,
            );
        }
        // 宽带：新开按默认 QP；变化；静止补清晰直到不再出帧
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        push(enc.encode(1, &a, true, 50_000).unwrap());
        push(enc.encode(2, &b, true, 50_000).unwrap());
        for id in 3..30 {
            push(enc.encode(id, &b, false, 50_000).unwrap());
        }
        // 丢帧后要关键帧；整屏变化（预算小，触发按实际大小重编）；再变回来
        enc.on_lost(30);
        push(enc.encode(31, &b, true, 20_000).unwrap());
        push(enc.encode(32, &c, true, 1_500).unwrap());
        push(enc.encode(33, &a, true, 1_500).unwrap());
        // 码率估计过期时的变化和补清晰
        enc.set_rate_stale(true);
        push(enc.encode(34, &b, true, 3_000).unwrap());
        for id in 35..45 {
            push(enc.encode(id, &b, false, 3_000).unwrap());
        }
        enc.set_rate_stale(false);
        // 换尺寸（编码比例减半）：重新打开；再换回来
        enc.set_scale(500);
        push(enc.encode(45, &a, true, 8_000).unwrap());
        push(enc.encode(46, &b, true, 8_000).unwrap());
        enc.set_scale(peerdesk_core::scale::FULL_PERMILLE);
        push(enc.encode(47, &b, true, 8_000).unwrap());
        // 窄带：新开时要明显更粗的 QP（先初始化一次再编）；之后在变、补清晰
        let mut narrow = H264Encoder::new(30).with_hardware(fake_none);
        push(narrow.encode(1, &a, true, 300).unwrap());
        push(narrow.encode(2, &b, true, 300).unwrap());
        for id in 3..12 {
            push(narrow.encode(id, &b, false, 300).unwrap());
        }
        // 奇数的宽高（转换时补成偶数再编）
        let mut odd = H264Encoder::new(30).with_hardware(fake_none);
        let o = picture(641, 361);
        push(odd.encode(1, &o, true, 20_000).unwrap());
        let mut o2 = o.clone();
        o2.fill(100, 100, 301, 151, 0x00a0_2020);
        push(odd.encode(2, &o2, true, 20_000).unwrap());
        push(odd.encode(3, &o2, true, 400).unwrap());
        // 显卡画面：读回 NV12 再编
        let mut gpu = H264Encoder::new(60).with_hardware(fake_none);
        let g = Frame::Gpu(gpu_frame(320, 192));
        push(gpu.encode_frame(1, &g, true, 20_000).unwrap());
        push(gpu.encode_frame(2, &g, true, 20_000).unwrap());
        push(gpu.encode_frame(3, &g, false, 20_000).unwrap());
        out
    }

    #[cfg(feature = "retain-rgb")]
    #[test]
    fn previous_shared_source_is_retained_for_one_conversion_only() {
        let mut enc = H264Encoder::new(30);
        let src = Arc::new(picture(320, 192));
        let first = Arc::downgrade(&src);
        enc.rgb_planes(&src, Some(&src), (320, 192)).unwrap();
        drop(src);
        assert_eq!(first.strong_count(), 1);
        let mut current = picture(320, 192);
        current.fill(5, 7, 19, 23, 0xaa_77_04);
        let next = Arc::new(current);
        enc.rgb_planes(&next, Some(&next), (320, 192)).unwrap();
        assert!(first.upgrade().is_none());
        let (_, _, y, u, v) = screen_to_i420(&next);
        assert_eq!(enc.planes, (y, u, v));
        assert_eq!(Arc::strong_count(&next), 2);
        enc.rgb_planes(&next, Some(&next), (160, 96)).unwrap();
        assert_eq!(Arc::strong_count(&next), 1);
        let large = Arc::new(Screen::new(1920, 1082, 0));
        enc.rgb_planes(&large, Some(&large), (1920, 1082)).unwrap();
        assert_eq!(Arc::strong_count(&large), 1);
    }

    #[test]
    fn incremental_planes_match_full_conversion_across_transitions() {
        let mut enc = H264Encoder::new(30);
        let a = Arc::new(picture(128, 72));
        let mut changed = (*a).clone();
        changed.fill(0, 0, 1, 1, 0x01_02_03);
        changed.fill(127, 71, 1, 1, 0x04_05_06);
        changed.fill(43, 11, 15, 1, 0xff_00_ff);
        let b = Arc::new(changed);
        let odd = Arc::new(picture(129, 73));
        let mut check = |src: &Arc<Screen>, shared: bool, size| {
            let result = enc.rgb_planes(src, shared.then_some(src), size).unwrap();
            let full = src.downscale(size.0, size.1).unwrap();
            let (w, h, y, u, v) = screen_to_i420(&full);
            assert_eq!(result, (w, h));
            assert_eq!(enc.planes, (y, u, v));
        };
        check(&a, true, (128, 72));
        check(&b, true, (128, 72));
        check(&b, true, (128, 72));
        check(&a, false, (128, 72));
        check(&b, true, (128, 72));
        check(&a, true, (64, 36));
        check(&b, true, (128, 72));
        check(&odd, true, (129, 73));
        check(&a, true, (128, 72));
        check(&Arc::new(Screen::new(128, 72, 0)), true, (128, 72));
        check(&a, true, (128, 72));
    }

    #[test]
    fn incremental_rgb_keeps_software_h264_bitstream_identical() {
        let mut full = H264Encoder::new(30).with_hardware(fake_none);
        let mut cached = H264Encoder::new(30).with_hardware(fake_none);
        let a = Arc::new(picture(320, 192));
        let mut other = (*a).clone();
        other.fill(5, 7, 19, 23, 0xaa_77_04);
        let b = Arc::new(other);
        let c = Arc::new(Screen::new(320, 192, 0x11_22_33));
        let mut previous = None;
        for (id, src) in (1..).zip([&a, &b, &b, &b, &b, &a, &c, &c, &b, &a]) {
            let changed = previous.is_none_or(|p| !Arc::ptr_eq(src, p));
            let expected = full.encode(id, src, changed, 50_000).unwrap();
            let output = cached
                .encode_frame(id, &Frame::Rgb(src.clone()), changed, 50_000)
                .unwrap();
            assert_eq!(
                output.map(|f| (f.key, f.payload)),
                expected.map(|f| (f.key, f.payload))
            );
            previous = Some(src);
        }
    }

    /// 搬到后端接口（整体重新设计 C1）前后，软件编码逐字节不变。基准是在搬迁之前的提交（dev 2513645）上
    /// 用同一段 [`software_script`] 录的：每一帧是否出帧、是否关键帧、字节数、码流的哈希。
    /// 2026-12-04 有意改了 QP（QP 表，见 [`qp::QpMap`]：补清晰和变化帧里静止部分的代价按各处实际的 QP 估计），
    /// 第 31–32、38–42、58–59 帧不同，重录。
    /// 只在 Linux x86_64 上比：openh264 在别的系统、别的指令集上不保证每个字节都一样，那里只检查跑得通。
    #[test]
    fn software_encoding_is_byte_identical_to_before_the_backend_interface() {
        let got = software_script();
        assert_eq!(got.len(), 63);
        assert!(
            got.iter().filter(|r| r.0).count() > 20,
            "多数分支都要真的出帧"
        );
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            let before: [(bool, bool, usize, u64); 63] = [
                (true, true, 10140, 12467316667972714207),
                (true, false, 64957, 11245756257944888205),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (true, true, 28622, 14855844185393296398),
                (true, true, 1730, 8188028110477398655),
                (true, true, 5559, 12542659087682250570),
                (true, false, 2007, 2908745114908326196),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (true, false, 14010, 3346179922187040110),
                (true, false, 12980, 7917109570577908819),
                (true, false, 11859, 5381001490703594939),
                (true, false, 10243, 7337941515506967568),
                (true, false, 8922, 14918235586541207904),
                (true, true, 1384, 13416966219816767039),
                (true, false, 10580, 14652061378435444301),
                (true, true, 10175, 14646049696086142616),
                (true, true, 1352, 5247130174107880173),
                (true, false, 244, 10110679835351519157),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (false, false, 0, 0),
                (true, false, 35, 16337137600208355028),
                (true, false, 185, 10120661390380055447),
                (true, false, 78, 9882511896813594477),
                (true, false, 123, 17342484993396303408),
                (true, true, 10556, 10426616145667090634),
                (true, false, 48806, 1850473987577036423),
                (true, false, 19, 7887879680790525847),
                (true, true, 3254, 2722084851986203129),
                (true, false, 18, 12542253289644810899),
                (false, false, 0, 0),
            ];
            for (i, (now, was)) in got.iter().zip(before.iter()).enumerate() {
                assert_eq!(now, was, "第 {i} 帧和搬迁之前不一样");
            }
        }
    }

    /// 显卡画面 + 软件编码：读回一次 NV12（只拷贝、拆平面，不转颜色、不缩放），尺寸就是画面的尺寸
    /// （采集端已经按编码尺寸采好，比例和窗口不再管）；画面没变不读；读不出来报错。
    #[test]
    fn gpu_frames_with_software_encoding_read_back_once() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        assert_eq!(
            enc.gpu_input(&GpuHandle::None),
            GpuInput::Readback("没有硬件编码器".to_owned())
        );
        enc.set_scale(500);
        enc.set_view(Some((100, 60)));
        let g = gpu_frame(320, 192);
        let frame = Frame::Gpu(g.clone());
        // GPU 读回会覆盖同一组 I420 平面。切回相同的 CPU 画面也必须重算。
        let prior = Arc::new(Screen::new(320, 192, 0));
        enc.rgb_planes(&prior, Some(&prior), (320, 192)).unwrap();
        let f = enc.encode_frame(1, &frame, true, 50_000).unwrap().unwrap();
        assert!(enc.plane_source.upgrade().is_none());
        let (h, data) = FrameHeader::parse(&f.payload).unwrap();
        assert_eq!((h.width, h.height), (320, 192));
        assert!(f.key);
        assert_eq!(g.reads(), 1);
        let t = enc.timing();
        assert!(t.nv12_direct && !t.hardware, "{t:?}");
        assert_eq!(t.input, InputPath::Readback);
        assert_eq!(t.scale_us, 0, "不缩放");
        // 解出来和原画面一致（只是 H.264 的损失）
        let mut dec = H264Decoder::new().unwrap();
        let seen = dec.decode(&h, data).unwrap().unwrap().clone();
        assert!(psnr(&picture(320, 192), &seen) > 30.0);
        let _ = enc.encode_frame(2, &frame, false, 50_000).unwrap();
        assert_eq!(g.reads(), 1, "画面没变不读");
        let bad = Frame::Gpu(Arc::new(
            TestGpuFrame::new(Nv12::new(320, 192, vec![16; 320 * 192 * 3 / 2]).unwrap()).failing(),
        ));
        assert!(enc.encode_frame(3, &bad, true, 50_000).is_err());
    }

    /// 认得显卡句柄的硬件编码器：直接交，不读回；认不得的：读回一次 NV12 交给它。
    #[test]
    fn gpu_frames_go_straight_to_hardware_that_accepts_them() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_direct);
        let g = gpu_frame(320, 192);
        let frame = Frame::Gpu(g.clone());
        let f = enc.encode_frame(1, &frame, true, 50_000).unwrap().unwrap();
        assert!(f.key);
        assert_eq!(g.reads(), 0, "直接交给硬件，不读回");
        assert!(enc.timing().hardware && enc.timing().nv12_direct);
        assert_eq!(enc.timing().input, InputPath::AsIs);
        assert_eq!(enc.timing().convert_us, 0, "原样交，没有准备这一步");
        assert!(enc.backend_name().contains("假硬件"));
        assert_eq!(
            enc.gpu_input_note.as_deref(),
            Some(InputPath::AsIs.describe())
        );
        assert!(
            enc.encode_frame(2, &frame, true, 50_000).is_ok(),
            "同一个编码器接着编"
        );
        // 认不得句柄
        let mut enc = H264Encoder::new(30).with_hardware(fake_ok);
        let g = gpu_frame(320, 192);
        let frame = Frame::Gpu(g.clone());
        assert!(enc.encode_frame(1, &frame, true, 50_000).unwrap().is_some());
        assert_eq!(g.reads(), 1);
        assert!(enc.timing().hardware);
        assert_eq!(enc.timing().input, InputPath::Readback);
        assert!(
            enc.gpu_input_note
                .as_deref()
                .is_some_and(|n| n.contains("假硬件 认不得这种显卡画面")),
            "读回的原因写进日志：{:?}",
            enc.gpu_input_note
        );
        // 默认的硬件编码器不接显卡画面
        let mut hw = fake_ok(2, 2, 30, 1).unwrap();
        assert!(!hw.accepts(&GpuHandle::None));
        assert!(hw.encode_gpu(g.as_ref(), 1, false).is_err());
        assert_eq!(hw.take_input_timing(), (0, 0));
        // CPU 画面照常
        let mut enc = H264Encoder::new(30).with_hardware(fake_direct);
        let rgb = Frame::rgb(picture(320, 192));
        assert!(enc.encode_frame(1, &rgb, true, 50_000).unwrap().is_some());
    }

    /// 认得显卡句柄的假硬件编码器（像 VideoToolbox 认 CVPixelBuffer）。
    #[derive(Debug)]
    struct FakeDirect {
        size: (u32, u32),
        soft: H264Encoder,
        frames: u32,
    }

    impl FakeDirect {
        fn out(&mut self) -> Option<(Vec<u8>, bool)> {
            self.frames += 1;
            let screen = picture(
                u16::try_from(self.size.0).unwrap(),
                u16::try_from(self.size.1).unwrap(),
            );
            let f = self
                .soft
                .encode(self.frames, &screen, true, 100_000)
                .unwrap()?;
            let (_, data) = FrameHeader::parse(&f.payload).unwrap();
            Some((data.to_vec(), f.key))
        }
    }

    impl HardwareEncoder for FakeDirect {
        fn name(&self) -> &str {
            "假硬件（直接收显卡画面）"
        }
        fn size(&self) -> (u32, u32) {
            self.size
        }
        fn encode(
            &mut self,
            _nv12: &[u8],
            _bps: u64,
            _force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            Ok(self.out())
        }
        fn accepts(&self, handle: &GpuHandle) -> bool {
            *handle == GpuHandle::None
        }
        fn encode_gpu(
            &mut self,
            frame: &dyn GpuFrame,
            _bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            assert_eq!(
                frame.size(),
                (
                    u16::try_from(self.size.0).unwrap(),
                    u16::try_from(self.size.1).unwrap()
                )
            );
            assert!(self.frames > 0 || force_key, "第一帧要求关键帧");
            Ok(self.out())
        }
    }

    fn fake_direct(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(Box::new(FakeDirect {
            size: (w, h),
            soft: H264Encoder::new(fps).with_hardware(fake_none),
            frames: 0,
        }))
    }

    /// 在显卡上把画面拷进自己纹理的假硬件编码器（像 Media Foundation）。
    #[derive(Debug)]
    struct FakeCopy {
        inner: FakeDirect,
        /// 直接交时怎么失败：`None` 不失败；`Some(true)` 准备画面失败（之后改说读回）；`Some(false)` 编码器本身出错。
        fail: Option<bool>,
        /// 准备画面失败过：之后都读回。
        off: bool,
        timing: (u64, u64),
    }

    impl HardwareEncoder for FakeCopy {
        fn name(&self) -> &str {
            "假硬件（在显卡上拷）"
        }
        fn size(&self) -> (u32, u32) {
            self.inner.size
        }
        fn encode(
            &mut self,
            nv12: &[u8],
            bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            self.inner.encode(nv12, bps, force_key)
        }
        fn gpu_input(&self, _handle: &GpuHandle) -> GpuInput {
            if self.off {
                GpuInput::Readback("假的：拷贝失败过".to_owned())
            } else {
                GpuInput::GpuCopy
            }
        }
        fn encode_gpu(
            &mut self,
            frame: &dyn GpuFrame,
            bps: u64,
            force_key: bool,
        ) -> Result<Option<(Vec<u8>, bool)>, String> {
            assert!(!self.off, "改为读回之后不该再直接交");
            self.timing = (700, 200);
            match self.fail {
                Some(true) => {
                    self.off = true;
                    Err("假的：打不开共享纹理".into())
                }
                Some(false) => Err("假的：编码器坏了".into()),
                None => self.inner.encode_gpu(frame, bps, force_key),
            }
        }
        fn take_input_timing(&mut self) -> (u64, u64) {
            std::mem::take(&mut self.timing)
        }
    }

    fn fake_copy_with(w: u32, h: u32, fps: u32, fail: Option<bool>) -> Box<dyn HardwareEncoder> {
        Box::new(FakeCopy {
            inner: FakeDirect {
                size: (w, h),
                soft: H264Encoder::new(fps).with_hardware(fake_none),
                frames: 0,
            },
            fail,
            off: false,
            timing: (0, 0),
        })
    }

    fn fake_copy(w: u32, h: u32, fps: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(fake_copy_with(w, h, fps, None))
    }

    fn fake_copy_cannot_prepare(
        w: u32,
        h: u32,
        fps: u32,
        _: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(fake_copy_with(w, h, fps, Some(true)))
    }

    fn fake_copy_breaks(
        w: u32,
        h: u32,
        fps: u32,
        _: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(fake_copy_with(w, h, fps, Some(false)))
    }

    /// 在显卡上拷给编码器（Media Foundation 那条路）：不读回；拷贝的时间记在“准备画面”里（不算编码器本身），
    /// 其中等锁的部分记在等待里（不算 CPU 忙）；这条路写一次日志。
    #[test]
    fn gpu_frames_copied_on_the_gpu_are_timed_as_preparation() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_copy);
        let g = gpu_frame(320, 192);
        let frame = Frame::Gpu(g.clone());
        assert!(enc.encode_frame(1, &frame, true, 50_000).unwrap().is_some());
        assert_eq!(g.reads(), 0, "不读回");
        assert_eq!(enc.backend_name(), "硬件 假硬件（在显卡上拷）");
        let t = enc.timing();
        assert!(t.hardware && t.nv12_direct, "{t:?}");
        assert_eq!(t.input, InputPath::GpuCopy);
        assert_eq!((t.convert_us, t.wait_us), (700, 200), "{t:?}");
        assert_eq!(enc.convert_micros(), 700);
        assert_eq!(
            enc.gpu_input_note.as_deref(),
            Some("显卡画面在显卡上拷给编码器（不读回内存）")
        );
        assert!(enc.encode_frame(2, &frame, true, 50_000).unwrap().is_some());
        assert_eq!(g.reads(), 0);
    }

    /// 在显卡上准备画面失败、编码器没坏（它改说读回）：同一帧马上改为读回再交，不丢帧、不改用软件编码；
    /// 之后都读回，原因写进日志。
    #[test]
    fn a_failed_gpu_copy_falls_back_to_reading_back_the_same_frame() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_copy_cannot_prepare);
        let g = gpu_frame(320, 192);
        let frame = Frame::Gpu(g.clone());
        let f = enc.encode_frame(1, &frame, true, 50_000).unwrap().unwrap();
        assert!(f.key, "这一帧照样出（关键帧要求带到读回的那一次）");
        assert_eq!(g.reads(), 1, "同一帧读回再交");
        let t = enc.timing();
        assert!(t.hardware, "不改用软件编码：{t:?}");
        assert_eq!(t.input, InputPath::Readback);
        assert!(
            t.convert_us >= 700 && t.wait_us >= 200,
            "失败的那次拷贝也算在准备画面里：{t:?}"
        );
        assert!(
            enc.gpu_input_note
                .as_deref()
                .is_some_and(|n| n.contains("假的：拷贝失败过")),
            "{:?}",
            enc.gpu_input_note
        );
        // 之后直接读回，不再试（再试会触发假编码器里的断言）
        assert!(enc.encode_frame(2, &frame, true, 50_000).unwrap().is_some());
        assert_eq!(g.reads(), 2);
        assert!(enc.timing().hardware);
    }

    /// 直接交时编码器本身出错（它还说直接交）：和别的硬件错误一样，改用软件编码。
    #[test]
    fn an_encoder_error_on_the_gpu_path_switches_to_software() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_copy_breaks);
        let g = gpu_frame(320, 192);
        let frame = Frame::Gpu(g.clone());
        assert!(enc.encode_frame(1, &frame, true, 50_000).unwrap().is_some());
        let t = enc.timing();
        assert!(!t.hardware, "{t:?}");
        assert_eq!(t.input, InputPath::Readback, "软件编码读回");
        assert_eq!(g.reads(), 1);
        assert!(enc.backend_name().starts_with("软件 OpenH264（硬件出错"));
    }

    /// Media Foundation 在显卡上直接取画面的条件：采集的纹理和编码器的设备在同一块显卡上、有共享句柄、
    /// 编码器有显卡设备、之前没失败过；不满足时说明原因。
    #[test]
    fn media_foundation_takes_the_texture_only_on_the_same_adapter() {
        let some = std::ptr::dangling::<c_void>();
        let none = std::ptr::null::<c_void>();
        let tex = |adapter_luid: u64, shared: *const c_void| GpuHandle::D3d11Texture {
            texture: some,
            adapter_luid,
            shared,
        };
        assert_eq!(
            texture_input(Some(7), None, &tex(7, some)),
            GpuInput::GpuCopy
        );
        // 读回的原因（不读回时是别的名字，下面的包含判断会失败）
        let why = |encoder: Option<u64>, off: Option<&str>, handle: GpuHandle| {
            format!("{:?}", texture_input(encoder, off, &handle))
        };
        for (got, want) in [
            (
                why(Some(7), None, tex(8, some)),
                "不在同一块显卡上（采集 LUID 0x8，编码器 0x7）",
            ),
            (why(Some(7), None, tex(0, some)), "不知道采集在哪块显卡上"),
            (why(Some(7), None, tex(7, none)), "没有共享句柄"),
            (why(None, None, tex(7, some)), "没有用显卡设备"),
            (
                why(Some(7), Some("失败过（打不开），30 秒后再试"), tex(7, some)),
                "失败过（打不开），30 秒后再试",
            ),
            (why(Some(7), None, GpuHandle::None), "不是 D3D11 纹理"),
            (
                why(Some(7), None, GpuHandle::CvPixelBuffer(some)),
                "不是 D3D11 纹理",
            ),
        ] {
            assert!(got.contains(want), "{want} 不在：{got}");
        }
    }

    fn fake_failing(
        w: u32,
        h: u32,
        fps: u32,
        _bps: u64,
    ) -> Result<Box<dyn HardwareEncoder>, String> {
        Ok(Box::new(FakeHw {
            size: (w, h),
            frames: 0,
            fail_at: 3,
            soft: H264Encoder::new(fps).with_hardware(fake_none),
            always_key: false,
            hold_back: false,
            held: None,
            ready: None,
            poll_error: false,
            drop_keys: 0,
        }))
    }

    fn fake_none(_: u32, _: u32, _: u32, _: u64) -> Result<Box<dyn HardwareEncoder>, String> {
        Err("没有".into())
    }

    /// 假的硬件解码器：先说“还没关键帧”，再给一幅比帧头大的画面（对齐），之后出错。
    #[derive(Debug)]
    struct FakeHwDec(u32);

    impl HardwareDecoder for FakeHwDec {
        fn name(&self) -> &str {
            "假硬件"
        }
        fn decode(&mut self, _data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
            self.0 += 1;
            match self.0 {
                1 => Ok(None),
                2 => Ok(Some((32, 18, vec![0x00ff_0000; 32 * 18]))),
                3 => Ok(Some((8, 8, vec![0; 64]))),
                _ => Err("模拟出错".into()),
            }
        }
    }

    /// 出 NV12 的假硬件解码器（像 Media Foundation）：第一次没画面，第二次按 16 对齐多出边，
    /// 第三次正好，第四次比帧头小，之后出错。
    #[derive(Debug)]
    struct FakeNv12Dec(u32);

    impl HardwareDecoder for FakeNv12Dec {
        fn name(&self) -> &str {
            "假硬件 NV12"
        }
        fn decode(&mut self, _data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
            Err("应当用 decode_nv12".into())
        }
        fn gives_nv12(&self) -> bool {
            true
        }
        fn decode_nv12(&mut self, _data: &[u8]) -> Result<Option<Nv12>, String> {
            self.0 += 1;
            let gray = |w: u16, h: u16| {
                let n = usize::from(w) * usize::from(h);
                Nv12::new(w, h, [vec![200; n], vec![128; n / 2]].concat()).unwrap()
            };
            match self.0 {
                1 => Ok(None),
                2 => Ok(Some(gray(32, 18))),
                3 => Ok(Some(gray(30, 16))),
                4 => Ok(Some(gray(8, 8))),
                _ => Err("模拟出错".into()),
            }
        }
    }

    #[test]
    fn a_surface_passes_through_without_readback_and_must_fit_the_header() {
        #[derive(Debug)]
        struct Native(Arc<TestGpuFrame>);
        impl HardwareDecoder for Native {
            fn name(&self) -> &str {
                "测试表面"
            }
            fn gives_nv12(&self) -> bool {
                true
            }
            fn decode(&mut self, _data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
                Err("不应转成 RGB".into())
            }
            fn decode_display(
                &mut self,
                _: &[u8],
                _: (u16, u16),
            ) -> Result<Option<Picture>, HwError> {
                Ok(Some(Picture::Gpu(self.0.clone())))
            }
        }
        let image = Arc::new(TestGpuFrame::new(
            Nv12::new(32, 16, vec![128; 768]).unwrap(),
        ));
        let mut decoder =
            AutoH264Decoder::with_hardware(Some(Box::new(Native(image.clone())))).unwrap();
        let mut header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 32,
            height: 16,
        };
        let output = decoder.decode_picture(&header, b"x").unwrap().unwrap();
        assert!(matches!(output, Picture::Gpu(_)));
        assert_eq!(output.size(), (32, 16));
        header.width = 30;
        assert!(decoder.decode_picture(&header, b"x").is_err());
        assert_eq!(image.reads(), 0);
    }

    /// 解码交给界面的画面：硬件出 NV12 的直接交（只裁对齐多出的边，不转颜色）；出 RGB 的交 RGB；
    /// 软件解码（OpenH264）把 I420 拼成 NV12。
    #[test]
    fn decoders_hand_nv12_to_the_display() {
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 30,
            height: 16,
        };
        let mut dec = AutoH264Decoder::with_hardware(Some(Box::new(FakeNv12Dec(0)))).unwrap();
        assert!(dec.decode_picture(&header, b"x").unwrap().is_none());
        for _ in 0..2 {
            let shown = dec.decode_picture(&header, b"x").unwrap().unwrap();
            assert!(matches!(shown, Picture::Nv12(_)), "应当是 NV12");
            assert_eq!(shown.size(), (30, 16), "对齐多出的边裁掉");
        }
        assert!(dec.decode_picture(&header, b"x").is_err(), "比帧头小");
        // 硬件出错：改用软件，真的码流解出 NV12
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let frame = enc
            .encode(1, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        let (h, data) = FrameHeader::parse(&frame.payload).unwrap();
        let shown = dec.decode_picture(&h, data).unwrap().unwrap();
        assert!(matches!(shown, Picture::Nv12(_)));
        assert!(psnr(&picture(320, 192), &shown.to_screen().unwrap()) > 30.0);
        assert_eq!(dec.backend(), "软件 OpenH264");
        // 帧头说的比解出来的大：报错
        let mut soft = H264Decoder::new().unwrap();
        let big = FrameHeader {
            width: 640,
            height: 384,
            ..h
        };
        assert!(soft.decode_picture(&big, data).is_err());
        // 没有完整的帧：没有画面
        assert!(soft.decode_picture(&h, &[]).unwrap().is_none());
        // 出 RGB 的硬件解码器（macOS）：交 RGB
        let mut rgb = AutoH264Decoder::with_hardware(Some(Box::new(FakeHwDec(1)))).unwrap();
        assert!(matches!(
            rgb.decode_picture(&header, b"x").unwrap(),
            Some(Picture::Rgb(_))
        ));
        let mut fake = FakeHwDec(0);
        assert!(!fake.gives_nv12());
        assert!(fake.decode_nv12(b"x").is_err());
        assert!(FakeNv12Dec(0).decode(b"x").is_err());
    }

    /// 会分类的硬件解码器：按剧本出结果。
    #[derive(Debug)]
    struct ClassifiedDec(Vec<Result<Option<Nv12>, HwError>>);

    impl HardwareDecoder for ClassifiedDec {
        fn name(&self) -> &str {
            "假分类硬件"
        }
        fn decode(&mut self, _: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
            Err("应当用 decode_nv12_classified".into())
        }
        fn gives_nv12(&self) -> bool {
            true
        }
        fn decode_nv12_classified(&mut self, _: &[u8]) -> Result<Option<Nv12>, HwError> {
            self.0.remove(0)
        }
    }

    /// 码流问题：返回解码错误（接收端据此请求关键帧），硬件解码器留着；硬件故障：才改用软解。
    #[test]
    fn stream_problems_keep_the_hardware_decoder_and_hardware_faults_drop_it() {
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 16,
            height: 16,
        };
        let gray = || Nv12::new(16, 16, [vec![200; 256], vec![128; 128]].concat()).unwrap();
        let mut dec = AutoH264Decoder::with_hardware(Some(Box::new(ClassifiedDec(vec![
            Err(HwError::Stream("帧号缺口".into())),
            Ok(Some(gray())),
            Err(HwError::Hardware("设备丢了".into())),
        ]))))
        .unwrap();
        assert!(
            dec.decode_picture(&header, b"x").is_err(),
            "丢帧：报错，接收端请求关键帧"
        );
        assert_eq!(dec.backend(), decoder_label("假分类硬件"), "解码器留着");
        assert!(matches!(
            dec.decode_picture(&header, b"x").unwrap(),
            Some(Picture::Nv12(_))
        ));
        // 硬件故障：改用软件（软件解不了这个假码流，所以这一次报错；要看的是解码器换了）
        let _ = dec.decode_picture(&header, b"x");
        assert_eq!(dec.backend(), "软件 OpenH264");
        assert_eq!(
            HwError::Stream("a".into()).to_string() + &HwError::Hardware("b".into()).to_string(),
            "码流问题：a硬件故障：b"
        );
    }

    #[test]
    fn hardware_decoder_then_software_fallback() {
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 30,
            height: 16,
        };
        let mut dec = AutoH264Decoder::with_hardware(Some(Box::new(FakeHwDec(0)))).unwrap();
        assert_eq!(dec.backend(), "硬件 假硬件");
        assert_eq!(
            decoder_label("Media Foundation（CPU）"),
            "系统 Media Foundation（CPU）"
        );
        assert!(format!("{dec:?}").contains("AutoH264Decoder"));
        // 增量帧可以暂时没有画面
        let delta = FrameHeader {
            key: false,
            ..header
        };
        assert!(dec.decode(&delta, b"x").unwrap().is_none());
        // 对齐多出的边被裁掉
        let shown = dec.decode(&header, b"x").unwrap().unwrap();
        assert_eq!((shown.width(), shown.height()), (30, 16));
        assert!(dec.screen().is_some());
        // 比帧头小：报错
        assert!(dec.decode(&header, b"x").is_err());
        // 硬件出错：改用软件，用真的 OpenH264 码流能解出来，之后一直是软件
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let frame = enc
            .encode(1, &picture(320, 192), true, 50_000)
            .unwrap()
            .unwrap();
        let (h, data) = FrameHeader::parse(&frame.payload).unwrap();
        assert!(dec.decode(&h, data).unwrap().is_some());
        assert_eq!(dec.backend(), "软件 OpenH264");
        // 没有硬件解码器：直接软件
        let mut soft = AutoH264Decoder::with_hardware(None).unwrap();
        assert_eq!(soft.backend(), "软件 OpenH264");
        assert!(soft.decode(&h, data).unwrap().is_some());
        assert_eq!(H264Decoder::new().unwrap().backend(), "软件 OpenH264");
        // 本系统的入口：Linux 上没有硬件解码；macOS 上有（实机测试另测）
        let _ = AutoH264Decoder::new().unwrap();
        // CI 的 Linux 没有显卡：打不开并说明原因
        #[cfg(not(any(windows, target_os = "macos")))]
        assert!(open_system_hardware_decoder().is_err());
    }

    #[test]
    fn hardware_encoder_is_preferred_and_failures_fall_back_to_software() {
        let screen = picture(320, 192);
        // 能用：一直用硬件，画面不变时照样停发
        let mut enc = H264Encoder::new(30).with_hardware(fake_ok);
        let big = picture(1280, 720);
        let first = enc.encode(1, &big, true, 50_000).unwrap().unwrap();
        assert!(first.key);
        assert_eq!(enc.backend_name(), "硬件 假硬件");
        // 颜色转换单独计时（RGB → I420 → NV12），720p 一定要花时间
        assert!(enc.convert_micros() > 0);
        assert!(enc.convert_micros() < 5_000_000);
        let mut quiet = false;
        for id in 2..80 {
            if enc.encode(id, &screen, false, 5000).unwrap().is_none() {
                quiet = true;
                break;
            }
        }
        assert!(quiet, "画面不变时应当停发");
        // 第 3 帧出错：这一帧改用软件编码，从关键帧开始，之后一直用软件
        let mut enc = H264Encoder::new(30).with_hardware(fake_failing);
        let mut dec = H264Decoder::new().unwrap();
        for id in 1..3 {
            let f = enc
                .encode(id, &picture(320, 192), true, 5000)
                .unwrap()
                .unwrap();
            decode(&mut dec, &f).unwrap();
        }
        let f = enc
            .encode(3, &picture(320, 192), true, 5000)
            .unwrap()
            .unwrap();
        assert!(f.key, "换成软件编码要从关键帧开始");
        assert!(enc.backend_name().starts_with("软件 OpenH264（"));
        decode(&mut dec, &f).unwrap();
        // 打不开：直接用软件
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        assert!(enc.encode(1, &screen, true, 5000).unwrap().unwrap().key);
        assert!(enc.backend_name().starts_with("软件 OpenH264（"));
        // 这个系统的硬件编码入口：Linux 上没有（Windows、macOS 的实机测试另测）
        #[cfg(not(any(windows, target_os = "macos")))]
        assert!(open_system_hardware(64, 64, 30, 1_000_000).is_err());
        assert!(hardware_disabled(Some(std::ffi::OsStr::new("0"))));
        assert!(!hardware_disabled(Some(std::ffi::OsStr::new("1"))) && !hardware_disabled(None));
    }

    /// 原生回调按提交号取回。高码率单独隔离回调交付，避免把码控丢帧算成队列丢失。
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_videotoolbox_callback_pairs_each_submission() -> Result<(), String> {
        let rate = 8_000_000;
        let mut encoder = match vt::VtEncoder::open(640, 360, 30, rate) {
            Ok(encoder) => encoder,
            Err(why) => {
                eprintln!("此机无法打开 VT，未测硬编码回调：{why}");
                return Ok(());
            }
        };
        let gate = CapturePressure::default();
        encoder.set_output_wake(Some(gate.notifier()));
        let mut submitted = Vec::new();
        let mut completed = Vec::new();
        let mut usable = 0;
        let (_, _, mut pixels) = screen_to_nv12(&picture(640, 360));
        for i in 0..12 {
            pixels[10 * 640 + i] ^= 0x5a;
            let output = encoder.encode(&pixels, rate, i == 0)?;
            submitted.push(encoder.submission_id());
            let output = match output {
                Some(bytes) => Some(bytes),
                None => gate.wait(false, || encoder.poll())?,
            };
            if let Some((bytes, _)) = output {
                completed.push(encoder.output_id().ok_or("回调缺少提交号")?);
                usable += usize::from(!bytes.is_empty());
            }
        }
        encoder.complete()?;
        while let Some((bytes, _)) = encoder.poll()? {
            completed.push(encoder.output_id().ok_or("排空时缺少提交号")?);
            usable += usize::from(!bytes.is_empty());
        }
        assert_eq!(submitted, completed);
        assert!(usable > 0);
        Ok(())
    }

    /// macOS 实机：VideoToolbox 设成出 NV12（IOSurface）时，经 `AutoH264Decoder` 直接交 NV12 给界面，
    /// 裁掉按 16 对齐多出的行（360 → 368），两个平面和 OpenH264 解出的一样（H.264 解码按标准是逐位确定的，
    /// 留 2 的余量）；仍是硬件解码，没有退回软件。
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_videotoolbox_hands_nv12() {
        let screen = picture(640, 360);
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let frame = enc.encode(1, &screen, true, 200_000).unwrap().unwrap();
        let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
        let mut soft = H264Decoder::new().unwrap();
        let Some(Picture::Nv12(reference)) = soft.decode_picture(&header, data).unwrap() else {
            panic!("OpenH264 应当交 NV12");
        };
        let hw: Box<dyn HardwareDecoder> = Box::new(vt::VtDecoder::with_output(true));
        assert!(hw.gives_nv12());
        let mut auto = AutoH264Decoder::with_hardware(Some(hw)).unwrap();
        let started = std::time::Instant::now();
        let Some(Picture::Nv12(shown)) = auto.decode_picture(&header, data).unwrap() else {
            panic!("应当直接交 NV12");
        };
        eprintln!(
            "VideoToolbox NV12 关键帧（含建会话）{:?}",
            started.elapsed()
        );
        assert_eq!(auto.backend(), "硬件 VideoToolbox", "不能退回软件解码");
        assert_eq!((shown.width(), shown.height()), (640, 360));
        let (ry, ruv) = reference.planes();
        let (sy, suv) = shown.planes();
        assert_eq!((sy.len(), suv.len()), (ry.len(), ruv.len()));
        let pairs = || ry.iter().chain(ruv).zip(sy.iter().chain(suv));
        let worst = pairs().map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
        let same = pairs().filter(|(a, b)| a == b).count();
        eprintln!(
            "VideoToolbox NV12 和 OpenH264：{same}/{} 字节相同，最大差 {worst}",
            ry.len() + ruv.len()
        );
        assert!(worst <= 2, "和 OpenH264 解出的差 {worst}");
        // 设成出 NV12 时，RGB 接口（体检用）也照常能用
        let mut plain = vt::VtDecoder::with_output(true);
        let (w, h, pixels) = plain.decode(data).unwrap().unwrap();
        assert!(w >= 640 && h >= 360 && pixels.len() == w * h);
    }

    /// macOS 实机：VideoToolbox 解 OpenH264 的码流（验证格式转换、颜色）；有硬件编码器时
    /// 编几帧并用 OpenH264 解出来（验证是 Baseline，接收端解得了）。
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_videotoolbox_decode_and_encode() {
        let screen = picture(640, 360);
        let mut soft_enc = H264Encoder::new(30).with_hardware(fake_none);
        let frame = soft_enc.encode(1, &screen, true, 200_000).unwrap().unwrap();
        let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
        let mut hw = open_system_hardware_decoder().unwrap();
        let decoded = hw.decode(data).unwrap();
        assert!(decoded.is_some(), "关键帧应当解出画面");
        let (w, h, pixels) = decoded.unwrap();
        assert!(w >= 640 && h >= 360);
        // 和 OpenH264 解出来的差不多（颜色转换一致）
        let mut soft = H264Decoder::new().unwrap();
        let reference = soft.decode(&header, data).unwrap().unwrap().clone();
        let cropped: Vec<u32> = (0..360)
            .flat_map(|y| pixels[y * w..y * w + 640].to_vec())
            .collect();
        let hw_screen = Screen::from_pixels(640, 360, cropped).unwrap();
        assert!(
            psnr(&hw_screen, &reference) > 30.0,
            "{}",
            psnr(&hw_screen, &reference)
        );
        match open_system_hardware(640, 360, 30, 2_000_000) {
            Ok(mut enc) => {
                let (mut y, mut u, mut v, mut nv12) =
                    (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                let (pw, _, px) = even_pixels(&screen);
                color::rgb_to_i420(&px, pw, &mut y, &mut u, &mut v);
                color::i420_to_nv12(&y, &u, &v, &mut nv12);
                // 异步：这一次没取到就让编码器交出来
                let (bytes, key) = match enc.encode(&nv12, 2_000_000, true).unwrap() {
                    Some(got) => got,
                    None => {
                        enc.drain().unwrap();
                        enc.poll().unwrap().expect("交出攒着的帧")
                    }
                };
                assert!(key && annexb::has_idr(&bytes));
                let header = FrameHeader {
                    codec: Codec::H264,
                    key,
                    width: 640,
                    height: 360,
                };
                let mut dec = H264Decoder::new().unwrap();
                assert!(
                    dec.decode(&header, &bytes).unwrap().is_some(),
                    "OpenH264 要解得了硬件编出的码流"
                );
                // 画面一直在变（模拟鼠标移动）：之后必须是增量帧，并且软件解码器接得上。
                // 以前每帧都调 CompleteFrames，Intel Mac 上每帧都成了关键帧。
                let mut keys = 0;
                for i in 1..10u16 {
                    // 一个小方块（光标）每帧挪一点
                    let mut px = screen.pixels().to_vec();
                    let left = usize::from(i) * 24;
                    for row in 100..116 {
                        for p in px.iter_mut().skip(row * 640 + left).take(16) {
                            *p = 0x00ff_ffff;
                        }
                    }
                    color::rgb_to_i420(&px, 640, &mut y, &mut u, &mut v);
                    color::i420_to_nv12(&y, &u, &v, &mut nv12);
                    let (bytes, key) = enc
                        .encode(&nv12, 2_000_000, false)
                        .unwrap()
                        .unwrap_or_default();
                    keys += u32::from(key);
                    if !bytes.is_empty() {
                        let header = FrameHeader {
                            codec: Codec::H264,
                            key,
                            width: 640,
                            height: 360,
                        };
                        assert!(dec.decode(&header, &bytes).is_ok(), "第 {i} 帧软件解不了");
                    }
                }
                eprintln!("硬件编码器 {}：9 个变化帧里关键帧 {keys} 个", enc.name());
                assert!(keys <= 1, "没要求却出了 {keys} 个关键帧");
                log::info!("硬件编码器可用：{}", enc.name());
            }
            Err(why) => assert!(!why.is_empty()),
        }
    }

    /// Windows 实机回归（2026-11-27 两台 Intel 核显的日志，`P-fps-bitrate.md` W1）：画面静止超过卡住的时限（2 秒）
    /// 之后再交帧，硬件编码器不能被判成“没有响应”。没有硬件编码器的机器（CI 的虚拟机）什么都不测。
    #[cfg(windows)]
    #[test]
    fn windows_hardware_encoder_survives_a_pause_longer_than_the_stall_limit() {
        let Ok(mut hw) = open_system_hardware(640, 360, 30, 2_000_000) else {
            return;
        };
        let screen = picture(640, 360);
        let (mut y, mut u, mut v, mut nv12) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (w, _, pixels) = even_pixels(&screen);
        color::rgb_to_i420(&pixels, w, &mut y, &mut u, &mut v);
        color::i420_to_nv12(&y, &u, &v, &mut nv12);
        let mut got = 0usize;
        // 三轮之间各静止 2.5 秒、其间不碰编码器：第一次停之前不排空，第二次像会话里一样先把攒着的帧取走
        for round in 0..3 {
            for i in 0..5 {
                let out = hw
                    .encode(&nv12, 2_000_000, round == 0 && i == 0)
                    .map_err(|e| format!("第 {round} 轮第 {i} 帧：{e}"));
                got += usize::from(out.unwrap().is_some());
            }
            if round == 1 {
                hw.drain().unwrap();
                while hw.poll().unwrap().is_some() {
                    got += 1;
                }
            }
            if round < 2 {
                std::thread::sleep(std::time::Duration::from_millis(2_500));
            }
        }
        assert!(got > 0, "编码器一帧都没交出");
    }

    /// Windows 实机：真的调 Media Foundation。有硬件编码器就编几帧并用 OpenH264 解出来（验证是 Baseline、
    /// 接收端解得了）；没有（例如 CI 的虚拟机没有显卡）就要给出原因，并且会话照常用软件编码。
    #[cfg(windows)]
    #[test]
    fn windows_hardware_encoder_or_a_clear_reason() {
        match open_system_hardware(640, 360, 30, 2_000_000) {
            Ok(mut hw) => {
                let mut dec = H264Decoder::new().unwrap();
                let screen = picture(640, 360);
                let (mut y, mut u, mut v, mut nv12) =
                    (Vec::new(), Vec::new(), Vec::new(), Vec::new());
                let (w, _, pixels) = even_pixels(&screen);
                color::rgb_to_i420(&pixels, w, &mut y, &mut u, &mut v);
                color::i420_to_nv12(&y, &u, &v, &mut nv12);
                // 异步：交 5 帧，取回多少算多少，最后让编码器交出攒着的；第一帧是关键帧，软件解码接得上
                let mut got = Vec::new();
                for i in 0..5 {
                    got.extend(hw.encode(&nv12, 2_000_000, i == 0).unwrap());
                }
                hw.drain().unwrap();
                while let Some(frame) = hw.poll().unwrap() {
                    got.push(frame);
                }
                assert!(!got.is_empty(), "编码器一帧都没交出");
                assert!(got[0].1, "第一帧要是关键帧");
                for (data, key) in &got {
                    let header = FrameHeader {
                        codec: Codec::H264,
                        key: *key,
                        width: 640,
                        height: 360,
                    };
                    let _ = dec.decode(&header, data).unwrap();
                }
                log::info!("硬件编码器可用：{}", hw.name());
            }
            Err(why) => assert!(!why.is_empty()),
        }
        // 无论有没有硬件编码器，编码器都能编出画面
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        assert!(enc
            .encode(1, &picture(640, 360), true, 50_000)
            .unwrap()
            .is_some());
    }

    /// 720p 文字画面（白底、一行行深色小块，接近真实的办公桌面），NV12。
    #[cfg(any(windows, target_os = "macos"))]
    fn text_nv12() -> Vec<u8> {
        let mut screen = Screen::new(1280, 720, 0x00f0_f0f0);
        for row in 0..40u16 {
            for col in 0..150u16 {
                if (u32::from(row) * 7 + u32::from(col) * 13) % 5 != 0 {
                    screen.fill(20 + col * 8, 12 + row * 17, 5, 9, 0x0020_2020);
                }
            }
        }
        let (mut y, mut u, mut v, mut nv12) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (w, _, pixels) = even_pixels(&screen);
        color::rgb_to_i420(&pixels, w, &mut y, &mut u, &mut v);
        color::i420_to_nv12(&y, &u, &v, &mut nv12);
        nv12
    }

    /// 实机（macOS VideoToolbox、Windows Media Foundation）测量：低码率下 720p 文字画面的关键帧多大，
    /// 和大帧规则的时限（[`BIG_FRAME_US`] 按码率能发的量）对照；会话第一帧和中途要的关键帧分别量。
    ///
    /// 只量不卡：2026-11-25 CI 的 Apple 芯片虚拟机上 300 kbps 时第一个关键帧 94786 字节（100 ms 的量
    /// 3750 字节），VideoToolbox 的码控缓冲管不住关键帧。各种码率上限组合的对照见 `vt_keyframe_under_rate_limits`。
    /// 没有硬件编码器（CI 的 Windows 虚拟机）时说明原因、跳过。
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn hardware_keyframe_size_at_low_bitrate() {
        let nv12 = text_nv12();
        let keys = |bps: u64| -> Option<(String, Vec<usize>)> {
            let mut hw = match open_system_hardware(1280, 720, 30, bps) {
                Ok(hw) => hw,
                Err(why) => {
                    eprintln!("没有硬件编码器，跳过：{why}");
                    return None;
                }
            };
            let mut got = Vec::new();
            for i in 0..31 {
                got.extend(hw.encode(&nv12, bps, i == 0 || i == 30).unwrap());
            }
            hw.drain().unwrap();
            while let Some(frame) = hw.poll().unwrap() {
                got.push(frame);
            }
            assert!(got.first().is_some_and(|(_, key)| *key), "第一帧要是关键帧");
            let sizes = got
                .iter()
                .filter(|(_, key)| *key)
                .map(|(d, _)| d.len())
                .collect();
            Some((hw.name().to_owned(), sizes))
        };
        let Some((name, low)) = keys(300_000) else {
            return;
        };
        let high = keys(20_000_000).map(|(_, s)| s).unwrap_or_default();
        let window = 300_000 * BIG_FRAME_US / 8_000_000;
        eprintln!(
            "{name}：720p 文字画面关键帧（第一帧、第 30 帧）300 kbps 时 {low:?} 字节（100 ms 的量 {window} 字节），\
             20 Mbps 时 {high:?} 字节"
        );
    }

    /// macOS 实机测量：VideoToolbox 的码率上限 `DataRateLimits` 几种设法下，300 kbps 时 720p 文字画面的
    /// 关键帧多大、系统接不接受这个设置（结果码 0 为接受）。低延迟码控开、关各量一遍。
    #[cfg(target_os = "macos")]
    #[test]
    fn vt_keyframe_under_rate_limits() {
        let nv12 = text_nv12();
        let bps = 300_000u64;
        let window = bps * BIG_FRAME_US / 8_000_000;
        let product = [(bps * 3 / 16, 1_000_000), (window, BIG_FRAME_US)];
        let short = [(window, BIG_FRAME_US)];
        let webrtc = [(bps * 3 / 16, 1_000_000)];
        let none: [(u64, u64); 0] = [];
        let variants: [(&str, &[(u64, u64)]); 4] = [
            ("1 秒 1.5 倍 + 100 ms（不开低延迟码控时的产品）", &product),
            ("只有 100 ms", &short),
            ("只有 1 秒 1.5 倍（WebRTC）", &webrtc),
            ("不设（低延迟码控时的产品，照 Chrome）", &none),
        ];
        for low_latency in [true, false] {
            for (name, pairs) in variants {
                let opts = vt::VtOptions {
                    low_latency,
                    ..vt::VtOptions::DEFAULT
                };
                let mut enc = match vt::VtEncoder::open_with(1280, 720, 30, bps, opts) {
                    Ok(enc) => enc,
                    Err(why) => {
                        eprintln!("低延迟码控 {low_latency}，{name}：打不开（{why}）");
                        continue;
                    }
                };
                let status = if pairs.is_empty() {
                    0
                } else {
                    enc.set_rate_limits(pairs)
                };
                for i in 0..31 {
                    enc.submit(&nv12, bps, i == 0 || i == 30).unwrap();
                }
                let (mut keys, mut total) = (Vec::new(), 0usize);
                for one in enc.flush().unwrap() {
                    let (data, key) = one.unwrap();
                    total += data.len();
                    if key {
                        keys.push(data.len());
                    }
                }
                eprintln!(
                    "VideoToolbox 300 kbps，低延迟码控 {low_latency}，{name}：设置结果 {status}（开会话时 {}），\
                     关键帧 {keys:?} 字节（100 ms 的量 {window}），31 帧共 {total} 字节",
                    enc.limits_status()
                );
            }
        }
    }

    /// macOS 实机测量：300 kbps 下编 90 帧（第 0、30、60 帧要关键帧），看码率控制丢了哪些帧、要的关键帧出没出来、
    /// 每帧最低 QP（`MinAllowedFrameQP`）能不能把关键帧压小。低延迟码控开、关各量一遍。
    #[cfg(target_os = "macos")]
    #[test]
    fn vt_keyframe_rate_control_and_qp_floor() {
        let nv12 = text_nv12();
        let bps = 300_000u64;
        for low_latency in [true, false] {
            for floor in [None, Some(30u8), Some(40), Some(48)] {
                let opts = vt::VtOptions {
                    low_latency,
                    ..vt::VtOptions::DEFAULT
                };
                let mut enc = match vt::VtEncoder::open_with(1280, 720, 30, bps, opts) {
                    Ok(enc) => enc,
                    Err(why) => {
                        eprintln!("VideoToolbox 低延迟码控 {low_latency}：打不开（{why}）");
                        continue;
                    }
                };
                let status = floor.map(|q| enc.set_min_frame_qp(q));
                // 连发 90 帧只在最后取会占满有界回调队列。像实时路径一样按序
                // 收取结果，保留空码流丢帧标记。只在结尾强制排空，避免额外关键帧。
                let mut out = Vec::with_capacity(90);
                for i in 0..90 {
                    if let Some(frame) = enc.encode(&nv12, bps, i % 30 == 0).unwrap() {
                        out.push(Ok(frame));
                    }
                }
                out.extend(enc.flush().unwrap());
                assert_eq!(out.len(), 90, "每次提交必须收到输出或明确的丢帧回执");
                let (mut dropped, mut keys, mut total) = (Vec::new(), Vec::new(), 0usize);
                for (i, one) in out.iter().enumerate() {
                    let (data, key) = one.as_ref().unwrap();
                    total += data.len();
                    if data.is_empty() {
                        dropped.push(i);
                    }
                    if *key {
                        keys.push((i, data.len()));
                    }
                }
                eprintln!(
                    "VideoToolbox 300 kbps 90 帧（第 0/30/60 帧要关键帧），低延迟码控 {low_latency}，最低 QP {floor:?}\
                     （设置结果 {status:?}）：交出 {} 帧，丢 {} 帧 {dropped:?}，关键帧（帧号, 字节）{keys:?}，共 {total} 字节",
                    out.len(),
                    dropped.len()
                );
            }
        }
    }

    /// Windows 实机：系统 H.264 解码器解 OpenH264 的码流（验证 NV12 读取、对齐裁剪、颜色），
    /// 连着解几帧；尺寸不是 16 的倍数（360 行 → 解码器输出 368 行）。打不开时要给出原因。
    #[cfg(windows)]
    #[test]
    fn windows_media_foundation_decodes() {
        let mut hw = match open_system_hardware_decoder() {
            Ok(hw) => hw,
            Err(why) => {
                assert!(!why.is_empty());
                eprintln!("没有系统 H.264 解码器：{why}");
                return;
            }
        };
        eprintln!("解码器：{}", hw.name());
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let mut soft = H264Decoder::new().unwrap();
        for id in 1..6u32 {
            let screen = picture(640, 360);
            let frame = enc.encode(id, &screen, true, 200_000).unwrap().unwrap();
            let (header, data) = FrameHeader::parse(&frame.payload).unwrap();
            let reference = soft.decode(&header, data).unwrap().unwrap().clone();
            let started = std::time::Instant::now();
            let Some((w, h, pixels)) = hw.decode(data).unwrap() else {
                continue;
            };
            eprintln!("第 {id} 帧 {w}×{h} 解码 {:?}", started.elapsed());
            assert_eq!((w, h), (640, 360), "要裁掉对齐的行");
            let hw_screen = Screen::from_pixels(640, 360, pixels).unwrap();
            let quality = psnr(&hw_screen, &reference);
            assert!(quality > 30.0, "和软件解码的差太多：{quality}");
        }
    }

    #[test]
    fn big_keyframes_are_coarse_then_topped_off_until_sharp() {
        let size = (320u16, 192u16);
        // 低码率下的第一帧：比不限时（大帧规则关掉）时小得多，仍是关键帧
        let screen = picture(size.0, size.1);
        let mut plain = H264Encoder::new(30)
            .with_hardware(fake_none)
            .with_big_frame_us(0);
        let big = plain.encode(1, &screen, true, 300).unwrap().unwrap();
        let mut enc = H264Encoder::new(30)
            .with_hardware(fake_none)
            .with_max_qp(51);
        let mut dec = H264Decoder::new().unwrap();
        let first = enc.encode(1, &screen, true, 300).unwrap().unwrap();
        assert!(first.key);
        assert!(
            first.payload.len() * 5 < big.payload.len() * 4,
            "粗编 {} B，照常 {} B",
            first.payload.len(),
            big.payload.len()
        );
        let mut shown = decode(&mut dec, &first).unwrap();
        let coarse = psnr(&shown, &screen);
        // 画面停下：一直补到收敛（超过普通的 REFINE_FRAMES 帧也继续），之后不再发
        let mut frames = 0;
        for id in 2..400 {
            if let Some(f) = enc.encode(id, &screen, false, 300).unwrap() {
                assert!(!f.key, "补清晰不出关键帧");
                shown = decode(&mut dec, &f).unwrap_or(shown);
                frames += 1;
            }
            if !enc.wants_refine() {
                break;
            }
        }
        assert!(!enc.wants_refine(), "补到收敛就停");
        let sharp = psnr(&shown, &screen);
        assert!(
            sharp > coarse + 3.0,
            "补了 {frames} 帧：{coarse:.1} → {sharp:.1} dB"
        );
        // 已有的编码器上要求粗编下一帧（码控照常之后恢复）：这一帧小得多，不出关键帧
        let noise = |salt: u32| {
            let px = (0..u32::from(size.0) * u32::from(size.1))
                .map(|i| (i.wrapping_mul(2_654_435_761) ^ salt) & 0x00ff_ffff)
                .collect();
            Screen::from_pixels(size.0, size.1, px).unwrap()
        };
        let normal = enc.encode(500, &noise(1), true, 50_000).unwrap().unwrap();
        enc.coarse_next(51);
        let small = enc.encode(501, &noise(2), true, 50_000).unwrap().unwrap();
        assert!(!small.key && small.payload.len() < normal.payload.len());
    }

    #[test]
    fn encodes_decodes_refines_and_goes_quiet() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let mut dec = H264Decoder::new().unwrap();
        assert_eq!(enc.codec(), Codec::H264);
        assert!(format!("{enc:?} {dec:?}").contains("H264"));
        let screen = picture(320, 192);
        // 先在很小的预算下把画面编几帧：糊
        let first = enc.encode(1, &screen, true, 300).unwrap().unwrap();
        assert!(first.key);
        let mut shown = decode(&mut dec, &first).unwrap();
        let moving = picture(320, 192);
        for id in 2..5 {
            if let Some(f) = enc.encode(id, &moving, true, 300).unwrap() {
                shown = decode(&mut dec, &f).unwrap_or(shown);
            }
        }
        let blurry = psnr(&shown, &screen);
        // 画面不再变，预算放宽：补清晰，几帧之后停发
        let mut frames = 0;
        let mut waited = 0;
        for id in 2..60 {
            match enc.encode(id, &screen, false, 50_000).unwrap() {
                Some(f) => {
                    assert!(!f.key);
                    shown = decode(&mut dec, &f).unwrap_or(shown);
                    frames += 1;
                }
                None if frames == 0 => waited += 1,
                None => break,
            }
        }
        assert_eq!(waited, 30 / 5 - 1, "停下约 200 ms 才开始补");
        assert!(
            frames <= usize::from(REFINE_FRAMES),
            "补清晰最多 {REFINE_FRAMES} 帧，实际 {frames}"
        );
        assert!(!enc.wants_refine());
        let sharp = psnr(&shown, &screen);
        assert!(
            sharp > blurry + 1.0 && sharp > 36.0,
            "补清晰之后 {sharp:.1} dB，之前 {blurry:.1} dB"
        );
        assert!(
            enc.encode(99, &screen, false, 50_000).unwrap().is_none(),
            "静止且已清晰：不发"
        );
        // 丢包：下一帧是关键帧
        enc.on_feedback(1, 1);
        enc.on_lost(5);
        assert!(enc.wants_refine());
        let key = enc.encode(100, &screen, false, 50_000).unwrap().unwrap();
        assert!(key.key);
        // 新解码器只从关键帧开始也能解
        let mut fresh = H264Decoder::new().unwrap();
        assert!(fresh.screen().is_none());
        assert!(psnr(&decode(&mut fresh, &key).unwrap(), &screen) > 30.0);
        assert!(fresh.screen().is_some());
    }

    #[test]
    fn odd_sizes_and_resizes_work() {
        let mut enc = H264Encoder::new(60).with_hardware(fake_none);
        let mut dec = H264Decoder::new().unwrap();
        for (w, h) in [(33u16, 17u16), (64, 48)] {
            let screen = picture(w, h);
            let f = enc.encode(1, &screen, true, 100_000).unwrap().unwrap();
            assert!(f.key, "尺寸变了要从关键帧开始");
            let shown = decode(&mut dec, &f).unwrap();
            assert_eq!((shown.width(), shown.height()), (w, h));
            assert!(psnr(&shown, &screen) > 30.0);
        }
    }

    #[test]
    fn garbage_and_inconsistent_frames_are_rejected() {
        let mut dec = H264Decoder::new().unwrap();
        let header = FrameHeader {
            codec: Codec::H264,
            key: true,
            width: 64,
            height: 48,
        };
        // 不是 H.264、空的：解码器不出画面或报错，都不能崩
        let _ = dec.decode(&header, &[0, 0, 0, 1, 0xff, 0xff, 0xff]);
        assert!(dec.decode(&header, &[]).is_ok_and(|s| s.is_none()));
        // 帧头说的尺寸比码流大
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let f = enc
            .encode(1, &picture(32, 32), true, 100_000)
            .unwrap()
            .unwrap();
        let (_, data) = FrameHeader::parse(&f.payload).unwrap();
        assert!(dec.decode(&header, data).is_err());
    }

    /// 大片变化的帧收紧到占线 10 毫秒；小变化、目标本来就更小、没打开时都不动。
    #[test]
    fn only_large_changes_are_shortened() {
        let mut enc = H264Encoder::new(30);
        enc.set_pace(Pace {
            at: Time(0),
            rate_bps: 16_000_000,
            link_bps: 20_000_000,
        });
        assert_eq!(enc.short_change(60_000, Some(500)), None, "默认关");
        enc.set_short_changes(true);
        assert_eq!(enc.short_change(60_000, Some(30)), Some(25_000));
        assert_eq!(enc.short_change(60_000, Some(29)), None);
        assert_eq!(enc.short_change(60_000, None), None, "不知道面积");
        assert_eq!(enc.short_change(25_000, Some(500)), None);
    }

    #[test]
    fn budget_changes_reach_the_encoder() {
        let mut enc = H264Encoder::with_max_bps(30, 1_000_000).with_hardware(fake_none);
        let _ = enc.encode(1, &picture(64, 64), true, 1000).unwrap();
        assert_eq!(enc.bps, 240_000, "预算换算成码率");
        let _ = enc.encode(2, &picture(64, 64), true, usize::MAX).unwrap();
        assert_eq!(enc.bps, 1_000_000, "不超过上限");
        let _ = enc.encode(3, &picture(64, 64), true, 0).unwrap();
        assert_eq!(enc.bps, MIN_BPS);
        // 简单画面静止后补清晰：补到最小 QP 就停
        let plain = Screen::new(64, 64, 0x0012_3456);
        let _ = enc.encode(2, &plain, true, 10_000).unwrap();
        let mut n = 0;
        for id in 3..60 {
            if enc.encode(id, &plain, false, 10_000).unwrap().is_some() {
                n += 1;
            }
        }
        assert!(n < 30, "补了 {n} 帧");
        assert!(!enc.wants_refine());
    }

    #[test]
    fn borrowed_frame_cannot_use_the_larger_burst_even_with_fresh_rate() {
        let screen = picture(320, 192);
        let size = |limit: Option<usize>| {
            let mut enc = H264Encoder::new(30).with_hardware(fake_none);
            enc.set_rate_stale(false);
            enc.set_burst_limit(Some(2_000));
            enc.set_burst_limit(limit);
            enc.encode(1, &screen, true, 2_000)
                .unwrap()
                .unwrap()
                .payload
                .len()
        };
        let normal = size(None);
        let borrowed = size(Some(2_000));
        assert!(
            borrowed < normal,
            "提前帧 {borrowed} 字节，普通大帧 {normal} 字节"
        );
        assert_eq!(size(Some(usize::MAX)), normal);
    }

    /// 码率估计过期（发送端判断）：关键帧不按大帧时限放宽，最多一帧的预算，比新鲜时小。
    #[test]
    fn a_stale_rate_does_not_stretch_the_keyframe() {
        let screen = picture(320, 192);
        let size = |stale: bool| {
            let mut enc = H264Encoder::new(30).with_hardware(fake_none);
            enc.set_rate_stale(stale);
            enc.encode(1, &screen, true, 2_000)
                .unwrap()
                .unwrap()
                .payload
                .len()
        };
        let (fresh, stale) = (size(false), size(true));
        assert!(stale < fresh, "过期 {stale} 字节，新鲜 {fresh} 字节");
    }

    /// 拖动小块（预算宽裕，QP 降到很低）之后突然整屏换成新内容、预算又很小：编出来远超大帧时限，
    /// 按实际大小重编成关键帧，写明原因。
    #[test]
    fn a_scene_change_far_over_the_limit_is_re_encoded_as_a_keyframe() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_none);
        let mut screen = Screen::new(320, 192, 0x00f0_f0f0);
        let first = enc.encode(1, &screen, true, 100_000).unwrap().unwrap();
        assert!(first.key);
        for id in 2..12u16 {
            screen.fill(id * 8, 20, 6, 6, 0x0020_2020);
            let frame = enc.encode(u32::from(id), &screen, true, 100_000).unwrap();
            assert!(frame.is_some_and(|f| !f.key));
        }
        let (changed, log) = with_h264_encode_log(|| {
            enc.encode(12, &picture(320, 192), true, 300)
                .unwrap()
                .unwrap()
        });
        for expected in [
            "frame_id=12",
            "kind=Change",
            "retry=encoded",
            "first_bytes=",
            "retry_qp=",
        ] {
            assert!(log.contains(expected), "{log}");
        }
        assert!(log.contains(&format!(
            "final_bytes={}",
            changed.payload.len() - peerdesk_core::video::FRAME_HEADER_LEN
        )));
        assert!(changed.key, "{} 字节", changed.payload.len());
        assert_eq!(
            enc.timing().key_reason,
            "整屏变化编出来远超大帧时限，按实际大小重编成关键帧"
        );
    }

    /// 有硬件编码器就一直用硬件，码率再低也不换软件（软件编码只在硬件打不开或出错时兜底）。
    /// 以前窄带时换软件：2026-11-26 用户实测 Mac 2880×1800，起步码率 1 Mbps 还没测过就判成窄带，
    /// 软件编码每帧 100–250 ms、4–9 帧每秒，48 秒后才换回硬件。窄带上关键帧太大交给降分辨率。
    #[test]
    fn hardware_stays_even_when_keyframes_are_too_big_for_the_rate() {
        let mut enc = H264Encoder::new(30).with_hardware(fake_ok);
        let screen = picture(640, 360);
        assert!(enc.encode(1, &screen, true, 100_000).unwrap().unwrap().key);
        assert!(enc.timing().hardware);
        // 丢了帧要关键帧，预算只有 100 字节一帧：照样用硬件
        enc.on_lost(1);
        assert!(enc.encode(2, &screen, true, 100).unwrap().is_some());
        assert!(enc.timing().hardware);
        assert!(
            enc.backend_name().starts_with("硬件"),
            "{}",
            enc.backend_name()
        );
    }

    /// 硬件编码器的码控丢掉了要求的关键帧（交出空帧）：下一帧接着要，直到真的出了关键帧。
    #[test]
    fn a_keyframe_dropped_by_hardware_rate_control_is_asked_again() {
        fn dropping(
            w: u32,
            h: u32,
            fps: u32,
            _bps: u64,
        ) -> Result<Box<dyn HardwareEncoder>, String> {
            Ok(Box::new(FakeHw {
                size: (w, h),
                frames: 0,
                fail_at: 0,
                soft: H264Encoder::new(fps).with_hardware(fake_none),
                always_key: false,
                hold_back: false,
                held: None,
                ready: None,
                poll_error: false,
                drop_keys: 2,
            }))
        }
        let mut enc = H264Encoder::new(30).with_hardware(dropping);
        let screen = picture(64, 64);
        // 第一帧（要关键帧）被丢、第二帧又要也被丢，第三帧出来的是关键帧
        assert!(enc.encode(1, &screen, true, 10_000).unwrap().is_none());
        assert!(enc.wants_refine(), "还要接着编");
        assert!(enc.encode(2, &screen, false, 10_000).unwrap().is_none());
        let third = enc.encode(3, &screen, false, 10_000).unwrap().unwrap();
        assert!(third.key);
    }

    /// 会整帧丢弃的硬件编码器：清晰帧另开一个会话提前编。新会话一开始就给最高码率，结果晚到就原地等，
    /// 出来之后才把回调接到会话上；不丢帧的硬件不另开。
    #[test]
    fn a_dropping_hardware_encoder_rehearses_the_sharp_key_on_a_fresh_session() {
        /// 第一次取不到，过几次才给；记下打开时的码率。
        #[derive(Debug)]
        struct Slow {
            base: Box<dyn HardwareEncoder>,
            polls: u32,
            held: Option<(Vec<u8>, bool)>,
        }
        static OPENED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        static WAKES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        impl HardwareEncoder for Slow {
            fn name(&self) -> &str {
                "会丢帧的假硬件"
            }
            fn size(&self) -> (u32, u32) {
                self.base.size()
            }
            fn drops_over_budget(&self) -> bool {
                true
            }
            fn enable_wake(&mut self, _: Arc<dyn Fn() + Send + Sync>) -> bool {
                WAKES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                false
            }
            fn encode(
                &mut self,
                nv12: &[u8],
                bps: u64,
                key: bool,
            ) -> Result<Option<(Vec<u8>, bool)>, String> {
                self.held = self.base.encode(nv12, bps, key)?;
                self.polls = 0;
                Ok(None)
            }
            fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
                self.polls += 1;
                Ok(self.held.take_if(|_| self.polls >= 3))
            }
        }
        fn open(w: u32, h: u32, f: u32, bps: u64) -> Result<Box<dyn HardwareEncoder>, String> {
            OPENED.lock().unwrap().push(bps);
            Ok(Box::new(Slow {
                base: fake_ok(w, h, f, bps)?,
                polls: 0,
                held: None,
            }))
        }
        let screen = picture(320, 180);
        let mut enc = H264Encoder::with_max_bps(30, 20_000_000).with_hardware(open);
        enc.pressure = Some(CapturePressure::default());
        assert!(enc.encode(1, &screen, true, 2_000).unwrap().is_none());
        assert!(enc.timing().rehearses);
        let wakes = || WAKES.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(wakes(), 1);
        let mut spare = enc.spare().unwrap();
        spare.set_key_qp(Some(25));
        let key = spare.encode(2, &screen, true, 2_000).unwrap().unwrap();
        assert!(key.key && spare.backend() == enc.backend());
        assert!(spare.timing().hardware && !spare.timing().awaiting_output);
        assert_eq!(wakes(), 2, "出来之后才接回调");
        let opened = OPENED.lock().unwrap().clone();
        assert!(
            opened[0] < 20_000_000 && opened[1] == 20_000_000,
            "{opened:?}"
        );

        let mut steady = H264Encoder::new(30).with_hardware(fake_ok);
        steady.encode(1, &screen, true, 2_000).unwrap();
        assert!(!steady.timing().rehearses && steady.spare().is_none());
    }

    /// 会丢帧的硬件：第一个关键帧就按最高码率交，最低 QP 压着大小，出来就撤；设不上最低 QP 的照以前先按最低码率交。
    #[test]
    fn the_first_hardware_key_gets_room_only_when_its_size_can_be_held() {
        static SEEN: std::sync::Mutex<Vec<(u64, Option<u8>)>> = std::sync::Mutex::new(Vec::new());
        #[derive(Debug)]
        struct Floored {
            base: Box<dyn HardwareEncoder>,
            knows: bool,
            min: Option<u8>,
        }
        impl HardwareEncoder for Floored {
            fn name(&self) -> &str {
                "假硬件"
            }
            fn size(&self) -> (u32, u32) {
                self.base.size()
            }
            fn drops_over_budget(&self) -> bool {
                true
            }
            fn set_min_qp(&mut self, qp: Option<u8>) -> bool {
                self.min = qp.filter(|_| self.knows);
                self.knows
            }
            fn encode(
                &mut self,
                nv12: &[u8],
                bps: u64,
                key: bool,
            ) -> Result<Option<(Vec<u8>, bool)>, String> {
                SEEN.lock().unwrap().push((bps, self.min));
                self.base.encode(nv12, bps, key)
            }
        }
        fn floored(w: u32, h: u32, f: u32, bps: u64, knows: bool) -> Box<dyn HardwareEncoder> {
            Box::new(Floored {
                base: fake_ok(w, h, f, bps).unwrap(),
                knows,
                min: None,
            })
        }
        let screen = picture(320, 180);
        let first_two = |open: HardwareOpener| {
            SEEN.lock().unwrap().clear();
            let mut enc = H264Encoder::with_max_bps(30, 20_000_000).with_hardware(open);
            for id in 1..=2 {
                enc.encode(id, &screen, true, 2_000).unwrap();
            }
            SEEN.lock().unwrap().clone()
        };
        let new = first_two(|w, h, f, b| Ok(floored(w, h, f, b, true)));
        assert_eq!(new, [(20_000_000, Some(38)), (20_000_000, None)]);
        let old = first_two(|w, h, f, b| Ok(floored(w, h, f, b, false)));
        assert!(old[0].0 < 20_000_000 && old[0].1.is_none(), "{old:?}");
    }

    /// 720p 连续编码几帧：不能卡住，也不能 panic。在单独的线程里跑，10 秒没结束就判失败，
    /// 这样卡死和崩溃都能在 CI 上明确地报出来，而不是让会话测试莫名超时。
    #[test]
    fn hd_frames_encode_without_hanging() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut enc = H264Encoder::new(60).with_hardware(fake_none);
            let mut dec = H264Decoder::new().unwrap();
            let start = std::time::Instant::now();
            let mut sizes = Vec::new();
            for id in 1..=6u32 {
                let mut screen = picture(1280, 720);
                screen.fill(0, 0, 40 * u16::try_from(id).unwrap(), 40, 0x00ff_0000);
                let f = enc.encode(id, &screen, true, 200_000).unwrap().unwrap();
                decode(&mut dec, &f).unwrap();
                sizes.push(f.payload.len());
            }
            tx.send((start.elapsed(), sizes)).unwrap();
        });
        // Timeout：720p 编码 10 秒没有结束（卡住了）；Disconnected：编码线程 panic 了
        let (took, sizes) = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(sizes.iter().all(|s| *s > 0), "{took:?} {sizes:?}");
    }

    /// 内容描述这条路（L0）：面积、细节从描述里取，交给后端的是描述里这个编码尺寸的亮度抽样。
    /// 同一串画面，拿像素编（假后端从像素算）和拿描述编，每帧的大小和是不是关键帧都相同。
    #[test]
    fn described_content_is_encoded_like_the_same_pixels() {
        use crate::fake::{FakeBackend, FakeConfig, ManualClock};
        let make = |described: bool| {
            let mut cfg = FakeConfig::like_openh264();
            cfg.inputs.described = described;
            let backend = FakeBackend::with_default_model(cfg, Arc::new(ManualClock::new()));
            H264Encoder::with_max_bps(30, 30_000_000)
                .with_hardware(|_, _, _, _| Err("只测软件".into()))
                .with_soft_backend(Box::new(backend))
        };
        let first = picture(320, 192);
        let mut second = first.clone();
        second.fill(40, 100, 120, 60, 0x0020_4060);
        let mut by_pixels = make(false);
        let mut by_desc = make(true);
        // 第一帧（关键帧）、变了的一帧、没变的一帧（往下补清晰）
        for (version, screen, changed) in [
            (0u64, &first, true),
            (1, &second, true),
            (1, &second, false),
        ] {
            let desc = content::describe(screen, version, &[1000]).unwrap();
            let shape = |f: Option<EncodedFrame>| f.map(|f| (f.payload.len(), f.key));
            let p = shape(by_pixels.encode(0, screen, changed, 50_000).unwrap());
            let d = shape(by_desc.encode_described(0, &desc, changed, 50_000).unwrap());
            assert_eq!(p, d, "第 {version} 版，变了：{changed}");
            if changed {
                assert!(p.is_some(), "变了的帧要编出来");
            }
        }
        // 描述里没有编码尺寸的那一份：说清楚，不猜
        let empty = content::describe(&second, 2, &[]).unwrap();
        assert!(matches!(
            by_desc.encode_described(0, &empty, true, 50_000),
            Err(Error::InvalidArgument(_))
        ));
        // 后端不收内容描述却拿到了：后端违约，按编码失败报
        let desc = content::describe(&second, 2, &[1000]).unwrap();
        assert!(matches!(
            by_pixels.encode_described(0, &desc, true, 50_000),
            Err(Error::Inconsistent(_))
        ));
    }
}

/// Windows 的系统 H.264 解码器只对“和 Main 兼容”的码流用显卡（DXVA）：Baseline 要带
/// constraint_set1_flag（受约束的 Baseline），否则悄悄用 CPU 解。确认我们编出来的码流是这样。
#[cfg(all(test, feature = "soft"))]
mod sps_profile {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    #[test]
    fn openh264_output_is_constrained_baseline() {
        let mut enc = H264Encoder::new(30).with_hardware(|_, _, _, _| Err("只测软件".into()));
        let screen = Screen::new(320, 192, 0x0012_3456);
        let f = enc.encode(1, &screen, true, 50_000).unwrap().unwrap();
        let (_, data) = FrameHeader::parse(&f.payload).unwrap();
        let sps = annexb::nal_units(data)
            .into_iter()
            .find(|n| n.first().map(|b| b & 0x1f) == Some(7))
            .unwrap();
        assert_eq!(sps[1], 66, "Baseline");
        assert_ne!(
            sps[2] & 0b0100_0000,
            0,
            "constraint_set1_flag：和 Main 兼容"
        );
    }
}
