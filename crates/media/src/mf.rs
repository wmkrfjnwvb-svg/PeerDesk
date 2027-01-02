//! Windows 硬件 H.264 编码（系统胶水）：Media Foundation 的硬件编码器 MFT。
//!
//! 显卡厂商的编码器（NVIDIA NVENC、Intel Quick Sync、AMD AMF）都以“硬件 MFT”的形式注册在系统里，
//! 这里只枚举硬件的那一类（`MFT_ENUM_FLAG_HARDWARE`），没有就不用，交回 OpenH264 软件编码。
//!
//! 要点：
//! - 请求 **Baseline** 档次：编码器实际出什么由码流里的 SPS 检查把关（`sps.rs`；实测接收端的 OpenH264 能解 Baseline、Main、High，
//!   带 B 帧的 High 不行）；
//! - 低延迟模式、不用 B 帧、关键帧只在需要时（丢包、换尺寸）由我们强制；
//! - 码率每帧按传输层给的预算调（`CODECAPI_AVEncCommonMeanBitRate`）；
//! - 硬件 MFT 是异步的：靠事件（要输入 / 有输出）推进。这里一帧一帧同步地等，每次等待都有时限，
//!   超时算失败，由调用方改用软件编码（不卡住会话）。
//! - 所有调用都在编码线程上（第一次编码时才打开），COM 按多线程套间初始化。
//! - 编码器声明支持 D3D11 时，给它一个建在**它所在显卡**上的 D3D11 设备（按 `MFT_ENUM_ADAPTER_LUID`
//!   找显卡；双显卡笔记本上默认显卡不一定是编码器那块）。AMD 的编码器没有设备打不开；
//!   NVIDIA、Intel 有设备时走显存更省。给了设备打不开时再不给设备试一次。
//! - 采集交来的显卡画面和编码器的设备在同一块显卡上时，在显卡上把它拷进编码器自己的纹理再交（[`MfEncoder::encode_shared`]），
//!   不读回内存；顺序和同步见 `copy_shared`。
//!
//! - 显卡的毛病按 Chromium 的办法处理（移植自 Chromium `media/gpu/windows/media_foundation_video_encode_accelerator_win.cc`、
//!   `mf_video_encoder_util.cc` 和 `gpu/config/gpu_driver_bug_list.json`，BSD-3-Clause，见 `THIRD_PARTY_NOTICES.md`）：
//!   按显卡查驱动问题清单（[`crate::gpu_quirks`]）、按厂商选场景和档次、查最小尺寸和最大吞吐；
//!   按采集所在的显卡（`MFTEnum2` 加 `MFT_ENUM_ADAPTER_LUID`）找编码器。不合格的编码器不用，原因写日志，由调用方回落到软件编码。
//!
//! 只在 Windows 上编译，覆盖率统计不含这个文件（Linux 上不编译），由 Windows 实机测试验证。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::{Mutex, MutexGuard, Once, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::d3d_readback::StagingReader;
use crate::dec_surface::ReadbackMode;
use crate::gpu_quirks::{self, GpuIdentity, Vendor, Verdict, Workarounds};
use crate::texture_gate::TextureGate;
use peerdesk_core::frame::Nv12;
use windows::core::{s, w, Interface};
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{HANDLE, HMODULE, LUID, S_OK};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Device1, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIKeyedMutex,
};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_Quality, eAVEncH264VProfile_Base,
    eAVScenarioInfo_CameraRecord, eAVScenarioInfo_DisplayRemoting,
    CODECAPI_AVDecVideoAcceleration_H264, CODECAPI_AVEncCommonBufferSize,
    CODECAPI_AVEncCommonMaxBitRate, CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
    CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoContentType, CODECAPI_AVEncVideoEncodeFrameTypeQP,
    CODECAPI_AVEncVideoEncodeQP, CODECAPI_AVEncVideoForceKeyFrame,
    CODECAPI_AVEncVideoLTRBufferControl, CODECAPI_AVEncVideoMarkLTRFrame, CODECAPI_AVEncVideoMaxQP,
    CODECAPI_AVEncVideoMinQP, CODECAPI_AVEncVideoUseLTRFrame, CODECAPI_AVLowLatencyMode,
    CODECAPI_AVScenarioInfo, ICodecAPI, IMFActivate, IMFMediaBuffer, IMFMediaEventGenerator,
    IMFMediaType, IMFSample, IMFTransform, METransformDrainComplete, METransformHaveOutput,
    METransformNeedInput, MFCreateAttributes, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSampleExtension_CleanPoint,
    MFSampleExtension_Discontinuity, MFStartup, MFTEnumEx, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, IMF2DBuffer, IMFAttributes, IMFDXGIBuffer, IMFDXGIDeviceManager,
    MFCreateDXGIDeviceManager, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, MFT_ENUM_ADAPTER_LUID,
    MFT_MESSAGE_SET_D3D_MANAGER, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_MT_DEFAULT_STRIDE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_SA_D3D11_AWARE, MF_VIDEO_MAX_MB_PER_SEC,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::Variant::VARIANT;

/// 第一帧等编码器要输入最多这么久（硬件要初始化）。
const FIRST_WAIT: Duration = Duration::from_secs(3);
/// 交了活之后编码器这么久没有任何动静（不要输入、不交帧）才算卡住。静止时没人交活，不计时（见 [`crate::stall`]）。
const STALL: Duration = Duration::from_secs(2);
/// 交帧之后等编好的帧最多这么久（等不到下次再取，不算出错）。
const OUTPUT_WAIT: Duration = Duration::from_millis(20);
/// 排空最多等这么久。
const DRAIN_WAIT: Duration = Duration::from_millis(500);

/// 属性值写成文字（数、布尔；别的类型写不出就说明）。
fn variant_text(v: &VARIANT) -> String {
    if let Ok(n) = u64::try_from(v) {
        format!("{n}（0x{n:x}）")
    } else if let Ok(b) = bool::try_from(v) {
        b.to_string()
    } else if let Ok(n) = i64::try_from(v) {
        n.to_string()
    } else {
        "（不是数）".to_owned()
    }
}

/// 质量模式（码控关掉、逐帧给 QP）下 QP 的下限：微软文档写 `AVEncVideoEncodeQP` 的取值是 16–51。
const QUALITY_MIN_QP: u8 = 16;
/// 质量模式打开时先给的 QP（文档的默认值是 24；第一帧之前调用方会给真正要的）。
const QUALITY_START_QP: u8 = 26;
/// 这台机器的编码器不认逐帧 QP（码流里的 QP 和要的对不上，见 `H264Encoder::hardware_qp_frame`）：之后打开都用它自己的码控。
static QP_MODE_BROKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 运行中改码率成功，头这么多次记日志。
const RATE_SETS_LOGGED: u32 = 8;
/// 属性清单只在第一次打开时写进日志（每次重开都写太长）。
static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `PEERDESK_MF_QUALITY_VS_SPEED`：测量时给编码器设的“画质/速度”档（0–100）；没有或不是这个范围的数时不设。
fn quality_vs_speed_from_env() -> Option<u32> {
    std::env::var("PEERDESK_MF_QUALITY_VS_SPEED")
        .ok()?
        .parse()
        .ok()
        .filter(|level| *level <= 100)
}

/// `PEERDESK_HW_QP=0`：不用质量模式（对照测试用）。
fn qp_mode_disabled() -> bool {
    std::env::var_os("PEERDESK_HW_QP").is_some_and(|v| v == "0")
        || QP_MODE_BROKEN.load(std::sync::atomic::Ordering::Relaxed)
}

/// `AVEncVideoEncodeQP` 的值：64 位里四个 16 位字段（默认、I、P、B）。文档说“应当假设编码器只看默认 QP”，只填最低那一个。
fn encode_qp_value(qp: u8) -> VARIANT {
    VARIANT::from(u64::from(qp))
}

fn err(what: &str, e: &windows::core::Error) -> String {
    format!("{what}：{e}")
}

/// “在显卡上直接交画面”这条路的开关（状态机见 [`TextureGate`]）。整个进程一个：失败的原因（驱动、显卡）不跟着某一个
/// 编码器实例走，换分辨率重开编码器之后连续失败的次数要接着算。
static TEXTURE_GATE: Mutex<TextureGate> = Mutex::new(TextureGate::new());

fn texture_gate() -> MutexGuard<'static, TextureGate> {
    // 拿着锁的代码只改几个数、写日志，不会中途崩；万一崩过，里面的状态照样能用
    TEXTURE_GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 现在不在显卡上直接交画面的原因：失败过、还没到再试的时间（见 [`TextureGate`]），或者 `PEERDESK_HW_TEXTURE=0`
/// （对照测试用）。`None` 表示可以直接交。
pub(crate) fn texture_off() -> Option<String> {
    // 每帧都问：环境变量只读一次
    static BY_ENV: OnceLock<bool> = OnceLock::new();
    if *BY_ENV.get_or_init(|| std::env::var_os("PEERDESK_HW_TEXTURE").is_some_and(|v| v == "0")) {
        return Some("已用 PEERDESK_HW_TEXTURE=0 关掉".to_owned());
    }
    texture_gate().off(Instant::now())
}

/// 记下在显卡上直接交画面失败了一次（写警告日志，过一阵再试，见 [`TextureGate`]），返回原因。
fn turn_texture_off(why: String) -> String {
    texture_gate().failed(Instant::now(), &why);
    why
}

/// 采集纹理的键控互斥锁用的键：谁都用 0（拿到就用、用完放回 0），和 Chrome `media/base/win/mf_helpers.cc` 一样。
/// 采集那边转换完、放开锁之后才交出这一帧，所以一般不用等。
const TEXTURE_KEY: u64 = 0;
/// 等采集纹理的锁最多这么久（Chrome 用 100 ms，`kMaxSyncTimeMs`）。
const TEXTURE_LOCK_MS: u32 = 100;

/// LUID 写成一个数：高 32 位 `HighPart`，低 32 位 `LowPart`（和采集那边一样）。
fn luid_value(luid: LUID) -> u64 {
    let high = u64::from(u32::from_ne_bytes(luid.HighPart.to_ne_bytes()));
    (high << 32) | u64::from(luid.LowPart)
}

/// 拿键控互斥锁（键 [`TEXTURE_KEY`]，最多等 [`TEXTURE_LOCK_MS`]）。
///
/// 不用 `IDXGIKeyedMutex::AcquireSync` 的封装：它把返回值转成 `Result` 时，等超时（`WAIT_TIMEOUT`，0x102）和
/// 对方没放锁就没了（`WAIT_ABANDONED`，0x80）都不是错误码，会被当成拿到了锁。没拿到锁时运行时会**悄悄丢掉**后面的
/// 拷贝命令，编出去的是没初始化的显存（Chrome `PerformD3DCopy` 的注释）。所以直接调接口、只认 `S_OK`。
fn lock_texture(mutex: &IDXGIKeyedMutex) -> Result<(), String> {
    // SAFETY: 接口有效；直接调它虚表里的 AcquireSync（和封装调的是同一个函数），参数是常量。
    let hr = unsafe {
        (Interface::vtable(mutex).AcquireSync)(
            Interface::as_raw(mutex),
            TEXTURE_KEY,
            TEXTURE_LOCK_MS,
        )
    };
    if hr == S_OK {
        Ok(())
    } else {
        Err(format!(
            "{TEXTURE_LOCK_MS} ms 内拿不到采集纹理的锁（0x{:08x}）",
            hr.0
        ))
    }
}

/// 编码器的 D3D11 设备上，在显卡上拷画面要用的东西。
struct TextureDevice {
    device: ID3D11Device1,
    ctx: ID3D11DeviceContext,
    /// 设备所在显卡的 LUID（采集的纹理要在同一块显卡上才能打开）。
    luid: u64,
}

impl TextureDevice {
    /// 从交给编码器的设备取。设备不支持 D3D11.1（打不开 NT 共享句柄）时返回原因。
    fn of(device: &ID3D11Device) -> Result<Self, String> {
        let device1: ID3D11Device1 = device
            .cast()
            .map_err(|e| err("设备不支持 D3D11.1（打不开共享纹理）", &e))?;
        // SAFETY: 设备有效；取立即上下文、设备所在的显卡和它的描述，都是查询。
        unsafe {
            let ctx = device
                .GetImmediateContext()
                .map_err(|e| err("取设备上下文", &e))?;
            let desc = device
                .cast::<IDXGIDevice>()
                .and_then(|d| d.GetAdapter())
                .and_then(|a| a.GetDesc())
                .map_err(|e| err("查设备在哪块显卡上", &e))?;
            Ok(Self {
                device: device1,
                ctx,
                luid: luid_value(desc.AdapterLuid),
            })
        }
    }
}

/// 在显卡上把采集的纹理（采集设备上的共享纹理）拷进一张新的、编码器设备上的 NV12 纹理。CPU 不碰像素。
/// `waited` 记下等锁的时间。照 Chrome 的做法（`media_foundation_video_encode_accelerator_win.cc` 的
/// `PerformD3DCopy`、`media/base/win/mf_helpers.cc` 的 `CreateSampleFromTexture`）：
///
/// 1. 在编码器的设备上用 `OpenSharedResource1` 打开采集交来的共享句柄；
/// 2. 拿纹理的键控互斥锁（[`lock_texture`]）。采集那边在**放开锁之前**交给显卡的转换命令，显卡保证做完了我们的命令
///    才开始（键控互斥锁就是跨设备排先后用的），所以 CPU 不用等它们做完；
/// 3. `CopySubresourceRegion` 拷进新纹理，放开锁，`Flush` 让显卡马上开始拷（不等它拷完：编码器用的是同一个设备，
///    设备上的命令按交的先后做，编码器读这张纹理一定在拷完之后）。采集那边以后要再写这张纹理（现在每帧都是新纹理，
///    以后换成纹理池也一样），得先拿到锁，显卡同样保证我们的拷贝先做完。
///
/// 为什么不直接把采集的纹理交给编码器：硬件编码器 `ProcessInput` 返回时不一定用完了输入（`mf_helpers.cc`：
/// “Hardware encoders are not guaranteed to be done with the texture when ProcessInput returns”），直接交就得在整个编码期间
/// 拿着锁，而编码时间长、拿锁会阻塞别人（`PerformD3DCopy` 前的注释，crbug.com/1462315 并发使用出过花屏）。
/// 每帧拷进一张**新**纹理：编码器可能还拿着上一张（它会攒帧），不能覆盖。
fn copy_shared(
    dev: &TextureDevice,
    shared: HANDLE,
    (width, height): (u32, u32),
    waited: &mut Duration,
) -> Result<ID3D11Texture2D, String> {
    // SAFETY: 句柄是采集交来的共享句柄，在这一帧（`GpuFrame`）活着时有效，调用方拿着这一帧；
    // 打开得到的是编码器设备上的新对象，句柄本身不归我们。
    let src: ID3D11Texture2D = unsafe { dev.device.OpenSharedResource1(shared) }
        .map_err(|e| err("在编码器的设备上打开采集的共享纹理", &e))?;
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: 读纹理的描述，输出参数指向局部变量。
    unsafe { src.GetDesc(&mut desc) };
    if desc.Format != DXGI_FORMAT_NV12 || desc.Width < width || desc.Height < height {
        return Err(format!(
            "采集的纹理不是 {width}×{height} 的 NV12（{}×{}，格式 {}）",
            desc.Width, desc.Height, desc.Format.0
        ));
    }
    let mutex: IDXGIKeyedMutex = src
        .cast()
        .map_err(|e| err("采集的纹理没有键控互斥锁", &e))?;
    // 先建好目标纹理再拿锁：锁拿得越短越好
    let dst = nv12_texture(&dev.device, (width, height))?;
    let waiting = Instant::now();
    lock_texture(&mutex)?;
    *waited = waiting.elapsed();
    let region = D3D11_BOX {
        left: 0,
        top: 0,
        front: 0,
        right: width,
        bottom: height,
        back: 1,
    };
    // SAFETY: 两张纹理都在编码器的设备上（src 是刚打开的）、格式相同，区域不超出两张纹理（上面查过尺寸，宽高是偶数）；
    // 拿着 src 的锁。
    unsafe {
        dev.ctx
            .CopySubresourceRegion(&dst, 0, 0, 0, 0, &src, 0, Some(&region));
    }
    // SAFETY: 和上面成功的 lock_texture 配对。
    let released = unsafe { mutex.ReleaseSync(TEXTURE_KEY) };
    // SAFETY: 只是把已经交的命令提交给显卡，不等。
    unsafe { dev.ctx.Flush() };
    released.map_err(|e| err("放开采集纹理的锁", &e))?;
    Ok(dst)
}

/// 编码器设备上的一张 NV12 纹理（拷贝的目标、交给编码器的输入）。绑定方式照 Chrome 拷给编码器用的那张
/// （`InitializeD3DCopying`：可做着色器资源、渲染目标，默认用法，不共享）。
fn nv12_texture(
    device: &ID3D11Device1,
    (width, height): (u32, u32),
) -> Result<ID3D11Texture2D, String> {
    let bind = D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0;
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: u32::try_from(bind).unwrap_or(0),
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    // SAFETY: 描述完整填写，输出参数指向局部变量。
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| err(&format!("建编码器的输入纹理 {width}×{height}"), &e))?;
    tex.ok_or_else(|| "CreateTexture2D 没有返回纹理".to_owned())
}

/// 微秒数（装不下时取最大）。
fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// 交给编码器的一帧画面。
#[derive(Clone, Copy)]
enum Picture<'a> {
    /// 内存里的 NV12（亮度后面接交错的色度，每行按宽度紧排）。
    Memory(&'a [u8]),
    /// 采集交来的显卡画面：共享句柄（见 `peerdesk_core::frame::GpuHandle::D3d11Texture`）。
    Shared(HANDLE),
}

/// 进程内只初始化一次 Media Foundation。
fn startup() -> Result<(), String> {
    static ONCE: Once = Once::new();
    static mut RESULT: Option<String> = None;
    ONCE.call_once(|| {
        // SAFETY: 参数都是常量；只在第一次调用时执行。
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) } {
            // SAFETY: 只在 call_once 里写一次，之后只读。
            unsafe { RESULT = Some(err("MFStartup", &e)) };
        }
    });
    // SAFETY: call_once 之后不再写。
    match unsafe { (*std::ptr::addr_of!(RESULT)).clone() } {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// 编码器所在显卡（按 LUID 找；找不到时用默认显卡）上的 D3D11 设备和 DXGI 设备管理器。
fn d3d_manager(activate: &IMFActivate) -> Result<(ID3D11Device, IMFDXGIDeviceManager), String> {
    // 显卡的 LUID 在 `MFT_ENUM_ADAPTER_LUID` 里，是 8 字节的 `LUID` 结构（blob），不是 64 位整数：
    // 以前用 `GetUINT64` 读，读不到、悄悄落到默认显卡（Chromium 用 `GetBlob`，见 `activate_luid`）
    d3d_device(activate_luid(activate).and_then(adapter_by_luid))
}

/// 在显卡 `adapter`（`None` 为默认显卡）上建 D3D11 设备和 DXGI 设备管理器。
fn d3d_device(
    adapter: Option<IDXGIAdapter>,
) -> Result<(ID3D11Device, IMFDXGIDeviceManager), String> {
    // SAFETY: 建设备、建管理器，输出参数都指向局部变量。
    unsafe {
        let driver = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        let mut device: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            adapter.as_ref(),
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map_err(|e| err("建 D3D11 设备", &e))?;
        let device = device.ok_or("D3D11CreateDevice 没有返回设备")?;
        // 编码器在自己的线程上用这个设备：打开多线程保护
        if let Ok(mt) = device.cast::<ID3D10Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut token = 0u32;
        let mut manager: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut manager)
            .map_err(|e| err("建 DXGI 设备管理器", &e))?;
        let manager = manager.ok_or("MFCreateDXGIDeviceManager 没有返回管理器")?;
        manager
            .ResetDevice(&device, token)
            .map_err(|e| err("设备交给管理器", &e))?;
        Ok((device, manager))
    }
}

// ---------------------------------------------------------------------------------------------
// 显卡身份、按显卡找编码器（移植自 Chromium，BSD-3-Clause，见 THIRD_PARTY_NOTICES.md）
// ---------------------------------------------------------------------------------------------

/// 系统版本（主、次、编译号、补丁号 0）：用 `RtlGetVersion`，不会像 `GetVersionEx` 那样按程序清单撒谎。
/// 驱动问题清单的系统条件用它（Chromium `gpu/config/gpu_info_collector_win.cc` 同样取系统的真实版本）。
fn os_version() -> Option<[u32; 4]> {
    static OS: OnceLock<Option<[u32; 4]>> = OnceLock::new();
    *OS.get_or_init(|| {
        let mut info = OSVERSIONINFOW {
            dwOSVersionInfoSize: u32::try_from(size_of::<OSVERSIONINFOW>()).unwrap_or(0),
            ..OSVERSIONINFOW::default()
        };
        // SAFETY: 结构体大小字段已填，输出写进局部变量。
        let status = unsafe { RtlGetVersion(&mut info) };
        status.is_ok().then_some([
            info.dwMajorVersion,
            info.dwMinorVersion,
            info.dwBuildNumber,
            0,
        ])
    })
}

/// 一块显卡的身份（DXGI 描述、驱动版本）。驱动版本读 `CheckInterfaceSupport(IDXGIDevice)` 给的 UMD 版本，
/// 和 Chromium 一样（`gpu/config/gpu_util.cc` 的 `DriverVersionToString` 那一路）。
fn identity_of(adapter: &IDXGIAdapter1) -> Option<GpuIdentity> {
    // SAFETY: 读显卡描述和驱动版本，输出都是返回值。
    let (desc, umd) = unsafe {
        (
            adapter.GetDesc1().ok()?,
            adapter.CheckInterfaceSupport(&IDXGIDevice::IID).ok(),
        )
    };
    let end = desc
        .Description
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(desc.Description.len());
    Some(GpuIdentity {
        vendor_id: desc.VendorId,
        device_id: desc.DeviceId,
        driver_version: umd.map(gpu_quirks::driver_version_from_umd),
        os_version: os_version(),
        description: String::from_utf16_lossy(desc.Description.get(..end).unwrap_or_default()),
    })
}

/// 系统里的显卡（不含微软的软件显卡 Basic Render Driver，厂商号 0x1414），按 DXGI 枚举的顺序：
/// （LUID、身份）。第一块是默认显卡。
fn adapters() -> Vec<(u64, GpuIdentity)> {
    let mut out = Vec::new();
    // SAFETY: 枚举显卡，输出都是返回值。
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return out;
        };
        let mut i = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };
            if desc.VendorId == 0x1414 {
                continue;
            }
            if let Some(identity) = identity_of(&adapter) {
                out.push((luid_value(desc.AdapterLuid), identity));
            }
        }
    }
    out
}

/// 按 LUID 找显卡的身份。
fn identity_by_luid(luid: u64) -> Option<GpuIdentity> {
    adapters()
        .into_iter()
        .find_map(|(l, identity)| (l == luid).then_some(identity))
}

/// 没有 LUID 时（旧的枚举方式在多块显卡上不给）：这个厂商的第一块显卡。找不到时为 `None`，不猜。
fn identity_by_vendor(vendor: Vendor) -> Option<GpuIdentity> {
    if vendor == Vendor::Other {
        return None;
    }
    adapters()
        .into_iter()
        .find_map(|(_, identity)| (identity.vendor() == vendor).then_some(identity))
}

/// 这块显卡（按 LUID）命中驱动问题清单的哪些条目：（显卡说明，结果）。给显卡转换（`peerdesk-platform` 的 `wingpu`）用。
pub(crate) fn verdict_for_adapter(luid: u64) -> Option<(String, Verdict)> {
    let identity = identity_by_luid(luid)?;
    let verdict = gpu_quirks::evaluate(&identity);
    Some((identity.describe(), verdict))
}

/// 激活对象上的显卡 LUID：`MFT_ENUM_ADAPTER_LUID` 是 8 字节的 `LUID` 结构（blob），要用 `GetBlob` 读。
/// 以前用 `GetUINT64`：类型不对，读不到。没有（旧的枚举方式在多块显卡上不填）或长度不对时为 `None`。
fn activate_luid(activate: &IMFActivate) -> Option<u64> {
    let mut buf = [0u8; 8];
    let mut len = 0u32;
    // SAFETY: 读属性，缓冲区是局部变量；blob 比缓冲区大时调用失败。
    unsafe { activate.GetBlob(&MFT_ENUM_ADAPTER_LUID, &mut buf, Some(&mut len)) }.ok()?;
    if len != 8 {
        return None;
    }
    gpu_quirks::luid_from_blob(&buf).filter(|luid| *luid != 0)
}

/// 编码器的厂商（`MFT_ENUM_HARDWARE_VENDOR_ID_Attribute`，形如 `VEN_10DE`）；读不到算“其他”。
fn activate_vendor(activate: &IMFActivate) -> Vendor {
    let mut buf = [0u16; 32];
    let mut len = 0u32;
    // SAFETY: 读属性，缓冲区是局部变量。
    let got = unsafe {
        activate.GetString(
            &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
            &mut buf,
            Some(&mut len),
        )
    };
    match got {
        Ok(()) => Vendor::from_mft_vendor_id(&String::from_utf16_lossy(
            buf.get(..usize::try_from(len).unwrap_or(0))
                .unwrap_or_default(),
        )),
        Err(_) => Vendor::Other,
    }
}

/// 一个待试的硬件编码器：激活对象、它所在显卡的 LUID（知道时）、厂商。
struct Candidate {
    activate: IMFActivate,
    luid: Option<u64>,
    vendor: Vendor,
}

impl Candidate {
    fn new(activate: IMFActivate) -> Self {
        let luid = activate_luid(&activate);
        let vendor = activate_vendor(&activate);
        Self {
            activate,
            luid,
            vendor,
        }
    }
}

/// 按显卡打开一个编码器时用的“这块显卡的毛病”（见 [`gpu_quirks`]）。软件 MFT（只给测量用）用 [`Quirks::software`]：不查。
#[derive(Debug, Clone)]
struct Quirks {
    vendor: Vendor,
    flags: Workarounds,
    /// 写进打开日志的几行：显卡、命中的条目、暂不启用的规则。
    lines: Vec<String>,
}

impl Quirks {
    fn software() -> Self {
        Self {
            vendor: Vendor::Other,
            flags: Workarounds::NONE,
            lines: Vec::new(),
        }
    }
}

/// `MFTEnum2` 的原型（`mfapi.h`）。
type MftEnum2Fn = unsafe extern "system" fn(
    windows::core::GUID,
    u32,
    *const MFT_REGISTER_TYPE_INFO,
    *const MFT_REGISTER_TYPE_INFO,
    *mut c_void,
    *mut *mut Option<IMFActivate>,
    *mut u32,
) -> windows::core::HRESULT;

/// `MFTEnum2`（按显卡枚举，Windows 10 1703 起才有）：像 Chromium 一样在运行时取，没有就是 `None`。
/// 不能静态链接：`windows` 库的导入在加载时解析，旧系统上整个程序起不来。
fn mft_enum2() -> Option<MftEnum2Fn> {
    static F: OnceLock<Option<MftEnum2Fn>> = OnceLock::new();
    *F.get_or_init(|| {
        // SAFETY: 加载系统目录里的 mfplat.dll（MFStartup 之后本来就在进程里）、取函数地址；函数原型见 `MftEnum2Fn`。
        unsafe {
            let module =
                LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let proc = GetProcAddress(module, s!("MFTEnum2"))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                MftEnum2Fn,
            >(proc))
        }
    })
}

/// 把 `MFTEnumEx`/`MFTEnum2` 交回的数组取走：逐个取出所有权，数组本身释放。
///
/// # Safety
/// `list` 必须是这两个函数交回的、有 `count` 个元素的数组（或空指针）。
unsafe fn take_activates(list: *mut Option<IMFActivate>, count: u32) -> Vec<IMFActivate> {
    let mut found: Vec<IMFActivate> = Vec::new();
    for i in 0..usize::try_from(count).unwrap_or(0) {
        // SAFETY: i < count，数组由枚举函数分配；read 取走所有权，之后由 found 持有。
        if let Some(a) = unsafe { std::ptr::read(list.add(i)) } {
            found.push(a);
        }
    }
    if !list.is_null() {
        // SAFETY: 数组本身用 CoTaskMemAlloc 分配，元素已经取走。
        unsafe { CoTaskMemFree(Some(list.cast())) };
    }
    found
}

/// 只在 `luid` 这块显卡上枚举 NV12 → H.264 的硬件编码器（`MFTEnum2` 加 `MFT_ENUM_ADAPTER_LUID`，Chromium 的做法）。
/// 每个交回的激活对象也写上这个 LUID（后面按它建 D3D11 设备）。
fn enumerate_on_adapter(enum2: MftEnum2Fn, luid: u64) -> Result<Vec<IMFActivate>, String> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let blob = gpu_quirks::luid_to_blob(luid);
    let mut attributes: Option<IMFAttributes> = None;
    // SAFETY: 建属性对象、写 8 字节的 LUID；枚举的输出参数指向局部变量，数组由 take_activates 释放。
    unsafe {
        MFCreateAttributes(&mut attributes, 1).map_err(|e| err("建枚举属性", &e))?;
        let attributes = attributes.ok_or("MFCreateAttributes 没有返回属性")?;
        attributes
            .SetBlob(&MFT_ENUM_ADAPTER_LUID, &blob)
            .map_err(|e| err("写显卡 LUID", &e))?;
        let flags =
            u32::try_from((MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER).0).unwrap_or(0);
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        enum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            &input,
            &output,
            attributes.as_raw(),
            &mut list,
            &mut count,
        )
        .ok()
        .map_err(|e| err("按显卡枚举硬件编码器（MFTEnum2）", &e))?;
        let found = take_activates(list, count);
        for a in &found {
            let _ = a.SetBlob(&MFT_ENUM_ADAPTER_LUID, &blob);
        }
        Ok(found)
    }
}

/// LUID（低 32 位 `LowPart`，高 32 位 `HighPart`）对应的显卡。
fn adapter_by_luid(luid: u64) -> Option<IDXGIAdapter> {
    // SAFETY: 枚举显卡，输出都是返回值。
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut i = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            if let Ok(desc) = adapter.GetDesc1() {
                if luid_value(desc.AdapterLuid) == luid {
                    return adapter.cast().ok();
                }
            }
            i += 1;
        }
        None
    }
}

/// 怎么打开一个编码器 MFT。
#[derive(Debug, Clone, Copy)]
struct How {
    /// 给它 D3D11 设备。
    with_d3d: bool,
    /// 同步 MFT（软件编码器，只给测量用）。
    sync: bool,
    /// 认的话用质量模式（逐帧 QP）。
    allow_qp: bool,
}

/// 编码器交出的一帧。
#[derive(Debug)]
pub struct EncodedSample {
    /// H.264 码流（Annex B）。
    pub data: Vec<u8>,
    /// 是关键帧。
    pub key: bool,
    /// 样本时间（100 ns 为单位）：编码器把交进去时给的时间带到输出上，按它能对回是哪一帧（Chrome 也这样对，
    /// `media_foundation_video_encode_accelerator_win.cc` 取输出时的 `GetSampleTime`）。编码器没带时为 `None`。
    pub time: Option<i64>,
}

/// 一个打开的硬件编码器。
pub struct MfEncoder {
    activate: IMFActivate,
    transform: IMFTransform,
    /// 异步 MFT（硬件编码器）的事件接口；同步 MFT（微软的软件编码器，只给测量用）没有。
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    name: String,
    fps: u32,
    width: u32,
    height: u32,
    frame: i64,
    /// 编码器要了几次输入还没给。
    need_input: u32,
    /// 发了排空（DRAIN）还没收到 DrainComplete：这期间编码器不要输入。
    draining: bool,
    /// 排空之后的第一帧要标成不连续（微软对异步 MFT 的要求）。
    discontinuity: bool,
    /// 上一次交的帧编码器没收（`MF_E_NOTACCEPTING`）。
    rejected: bool,
    /// 编码器交出的帧（按顺序；硬件编码器可能攒几帧才交出，交出时可能一次好几帧）。
    ready: std::collections::VecDeque<EncodedSample>,
    /// 上一次交给编码器的那一帧的样本时间（编码器没收时为 `None`）：测量编码延迟时拿它对输出（见 [`EncodedSample::time`]）。
    submitted: Option<i64>,
    /// 交了活之后多久没动静（见 [`crate::stall`]）：超过 [`STALL`] 才算编码器卡住。
    stall: crate::stall::StallClock,
    /// 打开时每一步用了多久（见 [`crate::stages`]），试编完就不再记。
    stages: crate::stages::Stages,
    testing: bool,
    bps: u64,
    /// 质量模式：码控关掉，逐帧给 QP（打开时编码器接受了才是）。
    quality: bool,
    /// 上一次给的 QP。
    qp: u8,
    /// 打开时各项设置的结果（写进日志）。
    setup: Vec<String>,
    /// 设属性失败的次数（调用方取走后清零）。
    set_failures: u32,
    /// 已经为“改码率失败”记过日志（每个编码器只记一次，之后只计数）。
    failure_logged: bool,
    /// 改码率成功已经记了几次日志。
    rate_sets_logged: u32,
    provides_samples: bool,
    output_size: u32,
    /// 在显卡上把采集的画面拷给编码器要用的东西（给了编码器 D3D11 设备时才有）。
    texture: Option<TextureDevice>,
    /// 上一次在显卡上准备画面用的时间：（总共, 其中等锁），微秒（调用方取走后清零）。
    input_timing: (u64, u64),
    /// 打开时显卡的说明和驱动问题清单命中的条目，写进 [`Self::describe`]。
    quirk_lines: Vec<String>,
    /// 驱动问题清单说这块显卡不能直接交显卡上的画面时的原因（总是读回内存再交）。
    texture_quirk: Option<String>,
    /// 给编码器的 D3D11 设备和管理器（没给时为 `None`）。编码器用着，要活得比它长。
    _d3d: Option<(ID3D11Device, IMFDXGIDeviceManager)>,
}

impl std::fmt::Debug for MfEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MfEncoder")
            .field("name", &self.name)
            .field("size", &(self.width, self.height))
            .finish_non_exhaustive()
    }
}

// SAFETY: COM 对象按多线程套间创建，可以在线程之间移动；实际只在编码线程上使用。
unsafe impl Send for MfEncoder {}

/// 码控缓冲的大小：[`crate::BIG_FRAME_US`]（100 ms）按码率能发的量，**单位是字节**。
/// 微软文档（`AVEncCommonBufferSize`）：“For H.264 video ... the property defines the hypothetical reference decoder (HRD) size.
/// The size of the buffer is in bytes.” 2026-11-29 之前这里给的是比特数，缓冲实际是 800 ms，
/// 1 Mbps 起步时关键帧有 25–35 KB（预算的 13–18 倍）。
fn buffer_bytes(bps: u64) -> u32 {
    u32::try_from(bps.saturating_mul(crate::BIG_FRAME_US) / 8_000_000).unwrap_or(u32::MAX)
}

fn media_type(
    subtype: &windows::core::GUID,
    width: u32,
    height: u32,
    fps: u32,
) -> Result<IMFMediaType, String> {
    // SAFETY: 创建和设置媒体类型的属性，参数都是本地值。
    unsafe {
        let t = MFCreateMediaType().map_err(|e| err("MFCreateMediaType", &e))?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
            .map_err(|e| err("类型", &e))?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)
            .map_err(|e| err("子类型", &e))?;
        t.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(width) << 32) | u64::from(height),
        )
        .map_err(|e| err("尺寸", &e))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)
            .map_err(|e| err("帧率", &e))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)
            .map_err(|e| err("像素比例", &e))?;
        t.SetUINT32(
            &MF_MT_INTERLACE_MODE,
            u32::try_from(MFVideoInterlace_Progressive.0).unwrap_or(2),
        )
        .map_err(|e| err("扫描方式", &e))?;
        Ok(t)
    }
}

impl MfEncoder {
    /// 找一个硬件 H.264 编码器并按 `width`×`height`、`fps`、`bps` 打开。没有硬件编码器时返回原因。
    ///
    /// 采集所在的显卡已知时（[`crate::capture_adapter`]），先在这块显卡上找编码器（`MFTEnum2`，Chromium 的做法），
    /// 画面不用跨显卡拷；找不到或都打不开再按旧办法（所有显卡）找。每个编码器打开之前先过一道关（移植自 Chromium，
    /// 见 [`gpu_quirks`]）：驱动问题清单说这块显卡不能硬编的、尺寸超出范围的，都不用，
    /// 原因进返回的错误（调用方写日志，改用软件编码）。
    pub fn open(width: u32, height: u32, fps: u32, bps: u64) -> Result<Self, String> {
        let (found, notes) = Self::enumerate_hardware(crate::capture_adapter())?;
        for note in notes {
            log::info!("{note}");
        }
        let mut reasons: Vec<String> = Vec::new();
        let reject = |reasons: &mut Vec<String>, why: String| {
            if !reasons.contains(&why) {
                reasons.push(why);
            }
        };
        for candidate in found {
            let identity = match candidate.luid {
                Some(luid) => identity_by_luid(luid),
                None => identity_by_vendor(candidate.vendor),
            };
            let verdict = identity
                .as_ref()
                .map(gpu_quirks::evaluate)
                .unwrap_or_default();
            let label = identity.as_ref().map_or_else(
                || format!("{} 的编码器", candidate.vendor.name()),
                GpuIdentity::describe,
            );
            let mut lines = vec![format!("硬件编码器所在显卡：{label}")];
            lines.extend(verdict.lines());
            lines.extend(
                gpu_quirks::held_vendor_rules(candidate.vendor)
                    .iter()
                    .map(|rule| format!("Chromium 对 Intel 的规则暂不启用：{rule}")),
            );
            for line in &lines {
                log::info!("{line}");
            }
            if verdict.flags.contains(Workarounds::NO_HARDWARE_ENCODE) {
                reject(
                    &mut reasons,
                    format!(
                        "{label}：驱动问题清单说这块显卡的硬件编码有问题（见上面的条目），不用"
                    ),
                );
                continue;
            }
            // Chromium 在这里跳过 NVIDIA（受约束的 Baseline，crbug 1088650，因为 WebRTC 的档次协商要求它）：
            // 我们不采用，接收端实测能解 Main 和 High，见 `gpu_quirks::NOT_PORTED` 的 0 号和 `sps.rs`
            // 编码器没打开时只能查最小尺寸和奇偶；最大吞吐要等设好输出格式才读得到（open_one）
            if let Err(why) =
                gpu_quirks::check_encode_size(candidate.vendor, (width, height), fps, None)
            {
                reject(&mut reasons, format!("{label}：{why}"));
                continue;
            }
            let quirks = Quirks {
                vendor: candidate.vendor,
                flags: verdict.flags,
                lines,
            };
            // 先给 D3D11 设备试，不行再不给设备试（同一个激活对象要先关掉才能重新激活）
            for with_d3d in [true, false] {
                match Self::open_one(
                    &candidate.activate,
                    width,
                    height,
                    fps,
                    bps,
                    How {
                        with_d3d,
                        sync: false,
                        allow_qp: true,
                    },
                    &quirks,
                )
                .and_then(Self::self_test)
                {
                    Ok(enc) => return Ok(enc),
                    Err(why) => reject(&mut reasons, why),
                }
                // SAFETY: 释放这次激活出来的对象，下一次重新激活。
                let _ = unsafe { candidate.activate.ShutdownObject() };
            }
        }
        if reasons.is_empty() {
            Err("系统里没有硬件 H.264 编码器（显卡驱动不支持或没装）".into())
        } else {
            Err(format!("硬件编码器都打不开：{}", reasons.join("；")))
        }
    }

    /// 硬件编码器的候选，按试的先后：采集所在显卡上的（`MFTEnum2`），再是旧办法枚举出的其余的。
    /// 返回的第二项是要写进日志的说明（走了哪条路、为什么没走）。
    fn enumerate_hardware(capture: Option<u64>) -> Result<(Vec<Candidate>, Vec<String>), String> {
        let mut found = Vec::new();
        let mut notes = Vec::new();
        // 先让 COM 和 MF 起来（`enumerate` 里也会做，这里要在 MFTEnum2 之前）
        // SAFETY: 按多线程套间初始化 COM；已经初始化过时返回的错误可以忽略。
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        startup()?;
        if let Some(luid) = capture {
            match mft_enum2() {
                Some(enum2) => match enumerate_on_adapter(enum2, luid) {
                    Ok(list) if list.is_empty() => notes.push(format!(
                        "采集所在的显卡（LUID {luid:#x}）上没有硬件 H.264 编码器，改在所有显卡上找"
                    )),
                    Ok(list) => {
                        notes.push(format!(
                            "在采集所在的显卡（LUID {luid:#x}）上找到 {} 个硬件编码器",
                            list.len()
                        ));
                        found.extend(list.into_iter().map(Candidate::new));
                    }
                    Err(why) => {
                        notes.push(format!("按显卡找编码器失败（{why}），改在所有显卡上找"))
                    }
                },
                None => notes.push(
                    "系统没有 MFTEnum2（早于 Windows 10 1703），不能按显卡找编码器，在所有显卡上找"
                        .to_owned(),
                ),
            }
        }
        let tried_on_capture = !found.is_empty();
        for activate in Self::enumerate(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER)? {
            let candidate = Candidate::new(activate);
            // 采集那块显卡上的已经在前面了；旧办法在单显卡的机器上才给 LUID，其余的没有
            if tried_on_capture && candidate.luid.is_some() && candidate.luid == capture {
                continue;
            }
            found.push(candidate);
        }
        Ok((found, notes))
    }

    /// 打开系统自带的**软件** H.264 编码器 MFT（同步 MFT，微软的 `H264 Encoder MFT`）。**只给测量用，产品不用它**
    /// （产品的软件编码是 OpenH264）：GitHub 的 Windows 机器没有显卡，硬件 MFT 一个也没有，但这个软件 MFT 走的是
    /// 同一套 `ICodecAPI` 属性，能在 CI 上量“属性设不设得上、运行中改码率起不起作用”。它的码控不是 Quick Sync 的码控，
    /// 量出来的画质数字不能代替真机。
    ///
    /// # Errors
    /// 系统里没有（Windows N 版没装媒体功能包），或者打不开。`allow_qp` 为假时不用质量模式（量恒定码率那条路）。
    pub fn open_software(
        width: u32,
        height: u32,
        fps: u32,
        bps: u64,
        allow_qp: bool,
    ) -> Result<Self, String> {
        let found = Self::enumerate(MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER)?;
        let mut reasons = Vec::new();
        for activate in found {
            match Self::open_one(
                &activate,
                width,
                height,
                fps,
                bps,
                How {
                    with_d3d: false,
                    sync: true,
                    allow_qp,
                },
                &Quirks::software(),
            )
            .and_then(Self::self_test)
            {
                Ok(enc) => return Ok(enc),
                Err(why) => reasons.push(why),
            }
            // SAFETY: 释放这次激活出来的对象。
            let _ = unsafe { activate.ShutdownObject() };
        }
        if reasons.is_empty() {
            Err("系统里没有软件 H.264 编码器 MFT".into())
        } else {
            Err(format!("软件编码器 MFT 都打不开：{}", reasons.join("；")))
        }
    }

    /// 按 `flags` 枚举 NV12 → H.264 的编码器 MFT。
    fn enumerate(
        flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG,
    ) -> Result<Vec<IMFActivate>, String> {
        // SAFETY: 按多线程套间初始化 COM；已经初始化过（同一种或另一种）时返回的错误可以忽略。
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        startup()?;
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        // SAFETY: 输出参数指向本地变量；返回的数组用 CoTaskMemFree 释放，元素逐个取出释放。
        unsafe {
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                flags,
                Some(&input),
                Some(&output),
                &mut list,
                &mut count,
            )
        }
        .map_err(|e| err("枚举硬件编码器", &e))?;
        // SAFETY: 数组是 MFTEnumEx 交回的，count 个元素。
        let found = unsafe { take_activates(list, count) };
        Ok(found)
    }

    /// 编一帧黑画面试试：有的编码器打开时不报错，第一帧才失败（例如给了设备却不收内存里的画面）。
    /// 试的这一帧不发出去；之后第一帧照样是关键帧（尺寸变了要重开时调用方会强制关键帧）。
    fn self_test(mut self) -> Result<Self, String> {
        if std::env::var_os("PEERDESK_MF_SELF_TEST").is_some_and(|v| v == "0") {
            // 只给真机对照用：不试编，第一帧真画面直接交，看打开时省了多少、第一帧晚不晚出来
            return Ok(self);
        }
        self.testing = true;
        let (w, h) = (
            usize::try_from(self.width).unwrap_or(0),
            usize::try_from(self.height).unwrap_or(0),
        );
        let mut black = vec![16u8; w * h];
        black.resize(w * h + w * h / 2, 128);
        let bps = self.bps;
        let name = self.name.clone();
        let got = self.encode(&black, bps, true).and_then(|got| match got {
            Some(_) => Ok(()),
            // 攒着：让它交出来，确认真的编得出（刚打开时这样做不影响之后）
            None => self
                .drain()
                .and_then(|()| self.poll()?.map(drop).ok_or_else(|| "交不出帧".to_owned())),
        });
        self.step("排空取帧");
        self.testing = false;
        got.map_err(|e| format!("{name}：试编一帧失败：{e}"))?;
        self.ready.clear();
        Ok(self)
    }

    /// 试编时记一步用了多久。
    fn step(&mut self, name: &'static str) {
        if self.testing {
            self.stages.mark(name, Instant::now());
        }
    }

    fn open_one(
        activate: &IMFActivate,
        width: u32,
        height: u32,
        fps: u32,
        bps: u64,
        how: How,
        quirks: &Quirks,
    ) -> Result<Self, String> {
        let How {
            with_d3d,
            sync,
            allow_qp,
        } = how;
        let mut stages = crate::stages::Stages::new(Instant::now());
        // SAFETY: 以下都是对刚创建的 COM 对象的方法调用，参数是本地值。
        unsafe {
            let name = {
                let mut buf = [0u16; 256];
                let mut len = 0u32;
                match activate.GetString(
                    &windows::Win32::Media::MediaFoundation::MFT_FRIENDLY_NAME_Attribute,
                    &mut buf,
                    Some(&mut len),
                ) {
                    Ok(()) => String::from_utf16_lossy(
                        buf.get(..usize::try_from(len).unwrap_or(0))
                            .unwrap_or_default(),
                    ),
                    Err(_) => "硬件编码器".to_owned(),
                }
            };
            let transform: IMFTransform = activate.ActivateObject().map_err(|e| err(&name, &e))?;
            stages.mark("激活", Instant::now());
            let mut d3d_aware = false;
            if let Ok(attrs) = transform.GetAttributes() {
                // 硬件 MFT 是异步的，要先“解锁”才能用；低延迟。
                let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                d3d_aware = attrs.GetUINT32(&MF_SA_D3D11_AWARE).is_ok_and(|v| v != 0);
            }
            let d3d = if with_d3d && d3d_aware {
                let made = d3d_manager(activate)?;
                stages.mark("建显卡设备", Instant::now());
                transform
                    .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, made.1.as_raw() as usize)
                    .map_err(|e| err(&format!("{name}：交给 D3D11 设备"), &e))?;
                Some(made)
            } else if with_d3d {
                return Err(format!("{name}：不支持 D3D11，直接用内存"));
            } else {
                None
            };
            let name = if d3d.is_some() {
                format!("{name}（D3D11）")
            } else {
                name
            };
            stages.mark("交设备", Instant::now());
            // 同步 MFT 没有事件：交一帧、取一帧（见 encode_picture）
            let events: Option<IMFMediaEventGenerator> = if sync {
                None
            } else {
                Some(transform.cast().map_err(|e| err("事件接口", &e))?)
            };
            let codec: Option<ICodecAPI> = transform.cast().ok();
            let mut setup = Vec::new();
            // 在设属性的闭包用着 `setup` 期间要记的说明
            let mut notes: Vec<String> = Vec::new();
            let mut quality = false;
            if let Some(c) = &codec {
                let mut set = |what: &str, guid: &windows::core::GUID, value: VARIANT| {
                    let result = c.SetValue(guid, &value);
                    setup.push(match &result {
                        Ok(()) => format!("{what} 设上了"),
                        Err(e) => format!("{what} 没设上（{e}）"),
                    });
                    result.is_ok()
                };
                set("低延迟", &CODECAPI_AVLowLatencyMode, VARIANT::from(true));
                // 测量用（`PEERDESK_MF_QUALITY_VS_SPEED=0..100`，hw_quality 的扫描）：编码器的“画质/速度”档，
                // 0 最快、100 画质最好，不设时是编码器的默认值（Quick Sync 上读出来是 50）。产品不设它。
                if let Some(level) = quality_vs_speed_from_env() {
                    set(
                        &format!("画质/速度 {level}"),
                        &CODECAPI_AVEncCommonQualityVsSpeed,
                        VARIANT::from(level),
                    );
                }
                // 码控：编码器认质量模式和逐帧 QP 时，码控关掉、QP 由我们给（和软件编码同一个控制器；Chromium 对
                // Media Foundation 的 H.264 也是自己管 QP）。`AVEncVideoEncodeQP` 是认证的硬件编码器必须支持的属性，
                // 文档写它“在质量模式下起作用”。不认时用恒定码率，和以前一样。
                // 2026-11-29 用户实测：Quick Sync 的恒定码率只用了我们给的预算的两三成，画质卡在它自己的码控上
                // （docs/research/H-hw-encoder-quality.md）。
                let mode = |m: i32| VARIANT::from(u32::try_from(m).unwrap_or(0));
                if quirks.flags.contains(Workarounds::NO_QP_MODE) {
                    // Chromium 条目 #448、#449：这个厂商的驱动不认软件码控（质量模式加逐帧 QP），用它自己的码控
                    notes.push("驱动问题清单：不用质量模式".to_owned());
                }
                if allow_qp
                    && !quirks.flags.contains(Workarounds::NO_QP_MODE)
                    && !qp_mode_disabled()
                    && c.IsSupported(&CODECAPI_AVEncVideoEncodeQP).is_ok()
                    && set(
                        "质量模式",
                        &CODECAPI_AVEncCommonRateControlMode,
                        mode(eAVEncCommonRateControlMode_Quality.0),
                    )
                    && set(
                        "逐帧 QP",
                        &CODECAPI_AVEncVideoEncodeQP,
                        encode_qp_value(QUALITY_START_QP),
                    )
                {
                    quality = true;
                } else {
                    set(
                        "恒定码率",
                        &CODECAPI_AVEncCommonRateControlMode,
                        mode(eAVEncCommonRateControlMode_CBR.0),
                    );
                }
                set(
                    "不用 B 帧",
                    &CODECAPI_AVEncMPVDefaultBPictureCount,
                    VARIANT::from(0u32),
                );
                // 不按固定间隔出关键帧：需要时（丢包、换尺寸）我们强制
                set(
                    "不定期出关键帧",
                    &CODECAPI_AVEncMPVGOPSize,
                    VARIANT::from(u32::MAX),
                );
                // 场景按厂商（Chromium `media_foundation_video_encode_accelerator_win.cc`）：Intel 的远程桌面场景是为
                // 屏幕内容调的；高通要“摄像头录制”（crbug 343757695）；NVIDIA、AMD 不设（它们的驱动对场景不敏感，
                // 设了也没有收益，Chromium 不设）。软件 MFT（只给测量用）保持原来的远程桌面。
                // 测量或排错时 `PEERDESK_MF_SCENARIO=display|camera|none` 可以覆盖。
                let scenario = if sync {
                    gpu_quirks::Scenario::DisplayRemoting
                } else {
                    gpu_quirks::scenario_for(
                        quirks.vendor,
                        std::env::var("PEERDESK_MF_SCENARIO").ok().as_deref(),
                    )
                };
                match scenario {
                    gpu_quirks::Scenario::DisplayRemoting => {
                        set(
                            "远程桌面场景",
                            &CODECAPI_AVScenarioInfo,
                            VARIANT::from(
                                u32::try_from(eAVScenarioInfo_DisplayRemoting.0).unwrap_or(1),
                            ),
                        );
                    }
                    gpu_quirks::Scenario::CameraRecord => {
                        set(
                            "摄像头录制场景",
                            &CODECAPI_AVScenarioInfo,
                            VARIANT::from(
                                u32::try_from(eAVScenarioInfo_CameraRecord.0).unwrap_or(5),
                            ),
                        );
                    }
                    gpu_quirks::Scenario::Unset => notes.push("场景不设".to_owned()),
                }
                // 码控缓冲 100 ms（大帧规则，见 set_bitrate）：开编之前设，运行中改不改得动看编码器
                if !quality {
                    set(
                        "码控缓冲 100 ms",
                        &CODECAPI_AVEncCommonBufferSize,
                        VARIANT::from(buffer_bytes(bps)),
                    );
                }
            }
            setup.append(&mut notes);
            stages.mark("设属性", Instant::now());
            let out = media_type(&MFVideoFormat_H264, width, height, fps)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, u32::try_from(bps).unwrap_or(u32::MAX))
                .map_err(|e| err("码率", &e))?;
            // 档次：所有厂商都请求 Base（移植之前就是这样，Intel 实测过）。Chromium 要受约束的 Baseline 是因为 WebRTC 的
            // 档次协商，我们没有这个约束，也没有数据说请求 ConstrainedBase 更好。实际出的档次由码流里的 SPS 检查把关（`sps.rs`）。
            out.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                u32::try_from(eAVEncH264VProfile_Base.0).unwrap_or(66),
            )
            .map_err(|e| err("档次", &e))?;
            transform
                .SetOutputType(0, &out, 0)
                .map_err(|e| err("设置输出格式（H.264 Baseline）", &e))?;
            stages.mark("输出格式", Instant::now());
            // 设好输出格式之后才读得到编码器的最大吞吐（宏块每秒，只有低 28 位有效）：和尺寸、帧率对一下
            // （Chromium `IsFrameSizeAllowed`）。同步的软件 MFT 不报这个值，也不查。
            if !sync {
                let max_mb = transform
                    .GetAttributes()
                    .ok()
                    .and_then(|a| a.GetUINT32(&MF_VIDEO_MAX_MB_PER_SEC).ok());
                setup.push(format!(
                    "请求 Base 档次，编码器报的最大吞吐 {}",
                    max_mb.map_or_else(
                        || "未报".to_owned(),
                        |v| format!("每秒 {} 个宏块", gpu_quirks::mask_max_mb_per_sec(v))
                    )
                ));
                match gpu_quirks::check_encode_size(quirks.vendor, (width, height), fps, max_mb) {
                    Ok(check) => {
                        if let Some(warning) = check.warning {
                            log::warn!("{name}：{warning}");
                            setup.push(warning);
                        }
                    }
                    Err(why) => return Err(format!("{name}：{why}")),
                }
            }
            let input = media_type(&MFVideoFormat_NV12, width, height, fps)?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(|e| err("设置输入格式（NV12）", &e))?;
            stages.mark("输入格式", Instant::now());
            let info = transform
                .GetOutputStreamInfo(0)
                .map_err(|e| err("输出信息", &e))?;
            let provides = info.dwFlags
                & u32::try_from(
                    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0,
                )
                .unwrap_or(0)
                != 0;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| err("开始", &e))?;
            transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| err("开始", &e))?;
            stages.mark("开始流", Instant::now());
            // 采集的纹理要拷进这个设备：设备在哪块显卡上、能不能打开共享纹理，写进设置说明（打开时的日志）
            let texture = match d3d.as_ref().map(|(device, _)| TextureDevice::of(device)) {
                Some(Ok(t)) => {
                    setup.push(format!(
                        "在显卡上直接取画面可以（设备在显卡 LUID {:#x}）",
                        t.luid
                    ));
                    Some(t)
                }
                Some(Err(why)) => {
                    setup.push(format!("在显卡上直接取画面不行（{why}），读回内存再交"));
                    None
                }
                None => None,
            };
            stages.mark("纹理设备", Instant::now());
            Ok(Self {
                activate: activate.clone(),
                transform,
                events,
                codec,
                name,
                fps: fps.max(1),
                width,
                height,
                frame: 0,
                need_input: 0,
                draining: false,
                discontinuity: false,
                rejected: false,
                ready: std::collections::VecDeque::new(),
                submitted: None,
                stall: crate::stall::StallClock::new(STALL, Instant::now()),
                stages,
                testing: false,
                bps,
                quality,
                qp: QUALITY_START_QP,
                setup,
                set_failures: 0,
                failure_logged: false,
                rate_sets_logged: 0,
                provides_samples: provides,
                output_size: info.cbSize.max(width.saturating_mul(height)),
                texture,
                input_timing: (0, 0),
                quirk_lines: quirks.lines.clone(),
                texture_quirk: quirks.flags.contains(Workarounds::NO_TEXTURE_INPUT).then(|| {
                    "驱动问题清单：这块显卡不能直接交显卡上的画面（Chromium 的 NV12 或零拷贝条目）".to_owned()
                }),
                _d3d: d3d,
            })
        }
    }

    /// 现在不在显卡上直接交画面的原因：驱动问题清单说这块显卡不行（一直关），或者全局的开关关着（见 [`texture_off`]）。
    /// `None` 表示可以直接交。
    #[must_use]
    pub fn texture_off(&self) -> Option<String> {
        self.texture_quirk.clone().or_else(texture_off)
    }

    /// 交给编码器的 D3D11 设备在哪块显卡上（LUID）；没给设备、或设备不能用来拷纹理时为 `None`（只收内存里的画面）。
    #[must_use]
    pub fn adapter_luid(&self) -> Option<u64> {
        self.texture.as_ref().map(|t| t.luid)
    }

    /// 取走上一次在显卡上准备画面用的时间：（总共, 其中等采集纹理的锁），微秒。
    pub fn take_input_timing(&mut self) -> (u64, u64) {
        std::mem::take(&mut self.input_timing)
    }

    /// 这个编码器认哪些画质、码控的 `ICodecAPI` 属性：每个属性一行（支持不支持、运行中能不能改、现在的值、取值范围）。
    /// 测量用（见 `docs/research/H-hw-encoder-quality.md`）：微软的文档只说“认证的硬件编码器可以选择支持”，
    /// 具体到某个厂商的驱动要问它自己。
    #[must_use]
    pub fn codec_api_report(&self) -> Vec<String> {
        let Some(c) = &self.codec else {
            return vec![format!("{}：没有 ICodecAPI 接口", self.name)];
        };
        let props: [(&str, windows::core::GUID); 17] = [
            (
                "AVEncCommonRateControlMode",
                CODECAPI_AVEncCommonRateControlMode,
            ),
            ("AVEncCommonMeanBitRate", CODECAPI_AVEncCommonMeanBitRate),
            ("AVEncCommonMaxBitRate", CODECAPI_AVEncCommonMaxBitRate),
            ("AVEncCommonBufferSize", CODECAPI_AVEncCommonBufferSize),
            ("AVEncCommonQuality", CODECAPI_AVEncCommonQuality),
            (
                "AVEncCommonQualityVsSpeed",
                CODECAPI_AVEncCommonQualityVsSpeed,
            ),
            ("AVEncVideoEncodeQP", CODECAPI_AVEncVideoEncodeQP),
            (
                "AVEncVideoEncodeFrameTypeQP",
                CODECAPI_AVEncVideoEncodeFrameTypeQP,
            ),
            ("AVEncVideoMinQP", CODECAPI_AVEncVideoMinQP),
            ("AVEncVideoMaxQP", CODECAPI_AVEncVideoMaxQP),
            (
                "AVEncVideoLTRBufferControl",
                CODECAPI_AVEncVideoLTRBufferControl,
            ),
            ("AVEncVideoMarkLTRFrame", CODECAPI_AVEncVideoMarkLTRFrame),
            ("AVEncVideoUseLTRFrame", CODECAPI_AVEncVideoUseLTRFrame),
            ("AVEncVideoContentType", CODECAPI_AVEncVideoContentType),
            ("AVEncVideoForceKeyFrame", CODECAPI_AVEncVideoForceKeyFrame),
            ("AVScenarioInfo", CODECAPI_AVScenarioInfo),
            ("AVLowLatencyMode", CODECAPI_AVLowLatencyMode),
        ];
        let mut lines = vec![format!("{} 的 ICodecAPI 属性：", self.name)];
        for (name, guid) in props {
            // SAFETY: 接口有效，GUID 是常量；输出参数指向本地变量。
            let line = unsafe {
                if c.IsSupported(&guid).is_err() {
                    format!("  {name}：不支持")
                } else {
                    // 有的编码器这个查询没实现（返回 E_NOTIMPL），不等于真的不能改：把返回码一起写出来
                    let modifiable = c.IsModifiable(&guid);
                    let dynamic = if modifiable.is_ok() {
                        format!("运行中可改（{modifiable:?}）")
                    } else {
                        format!("运行中不可改（{modifiable:?}）")
                    };
                    let value = c
                        .GetValue(&guid)
                        .map_or_else(|e| format!("读不出（{e}）"), |v| variant_text(&v));
                    let (mut lo, mut hi, mut step) =
                        (VARIANT::default(), VARIANT::default(), VARIANT::default());
                    let range = match c.GetParameterRange(&guid, &mut lo, &mut hi, &mut step) {
                        Ok(()) => format!("，范围 {}–{}", variant_text(&lo), variant_text(&hi)),
                        Err(_) => String::new(),
                    };
                    format!("  {name}：支持，{dynamic}，现在 {value}{range}")
                }
            };
            lines.push(line);
        }
        lines
    }

    /// 编码器名称（日志用）。
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 尺寸。
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn set_bitrate(&mut self, bps: u64) {
        // 质量模式下码率不起作用（文档：“This property is ignored if the rate control mode is Quality”）
        if self.quality || bps.abs_diff(self.bps).saturating_mul(10) <= self.bps {
            return;
        }
        let Some(c) = &self.codec else {
            return;
        };
        // SAFETY: 接口有效，VARIANT 是本地值。
        let rate = unsafe {
            c.SetValue(
                &CODECAPI_AVEncCommonMeanBitRate,
                &VARIANT::from(u32::try_from(bps).unwrap_or(u32::MAX)),
            )
        };
        // 大帧规则（见 crate::BIG_FRAME_US）：码控缓冲只放 100 ms 按平均码率能发的量（一帧缓冲的码控，
        // Sunshine 的 FFmpeg 路径 rc_buffer_size = 码率 / 帧率）。关键帧、整屏变化时编码器自己把 QP 提上去，
        // 先发粗的、之后补清晰。不设时默认缓冲约 1 秒，窄带上一个关键帧能有几十 KB。
        // 有的编码器运行中不接受改（文档没写是否动态），失败时保持原来的缓冲，不影响编码。
        // SAFETY: 接口有效，VARIANT 是本地值。
        let buffer = unsafe {
            c.SetValue(
                &CODECAPI_AVEncCommonBufferSize,
                &VARIANT::from(buffer_bytes(bps)),
            )
        };
        match &rate {
            Ok(()) => {
                // 头几次成功也记：接口说成功不等于编码器照办（Quick Sync 实测一直按打开时的码率编），
                // 日志里要能对上“我们要过什么”。之后不逐条记，免得刷屏。
                if self.rate_sets_logged < RATE_SETS_LOGGED {
                    self.rate_sets_logged += 1;
                    log::info!(
                        "视频编码：{} 运行中改码率 {} → {} kbps：接口返回成功（缓冲{}；头 {RATE_SETS_LOGGED} 次记日志）",
                        self.name,
                        self.bps / 1000,
                        bps / 1000,
                        if buffer.is_ok() { "也设上了" } else { "没设上" }
                    );
                }
                self.bps = bps;
            }
            // 没设上：编码器还按原来的码率编。以前不记日志，分不清“码率没送到”和“编码器不肯用”。
            Err(e) => {
                self.set_failures = self.set_failures.saturating_add(1);
                if !std::mem::replace(&mut self.failure_logged, true) {
                    log::warn!(
                        "视频编码：{} 运行中改码率失败（{} → {} kbps：{e}），它还按原来的码率编；之后的失败只计数",
                        self.name,
                        self.bps / 1000,
                        bps / 1000
                    );
                }
            }
        }
        if buffer.is_err() {
            self.set_failures = self.set_failures.saturating_add(1);
        }
    }

    /// 质量模式下能用的最小 QP；不是质量模式时为 `None`。
    #[must_use]
    pub fn qp_floor(&self) -> Option<u8> {
        self.quality.then_some(QUALITY_MIN_QP)
    }

    /// 下一帧用的 QP（质量模式）。和上一次一样时不重复设。
    pub fn set_qp(&mut self, qp: u8) {
        let qp = qp.clamp(QUALITY_MIN_QP, 51);
        if !self.quality || qp == self.qp {
            return;
        }
        let Some(c) = &self.codec else {
            return;
        };
        // SAFETY: 接口有效，VARIANT 是本地值。
        match unsafe { c.SetValue(&CODECAPI_AVEncVideoEncodeQP, &encode_qp_value(qp)) } {
            Ok(()) => self.qp = qp,
            Err(e) => {
                self.set_failures = self.set_failures.saturating_add(1);
                if !std::mem::replace(&mut self.failure_logged, true) {
                    log::warn!(
                        "视频编码：{} 运行中改 QP 失败（{} → {qp}：{e}）；之后的失败只计数",
                        self.name,
                        self.qp
                    );
                }
            }
        }
    }

    /// 这台机器的编码器不认逐帧 QP：之后打开都用它自己的码控。
    pub fn give_up_qp() {
        QP_MODE_BROKEN.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// 取走设属性失败的次数。
    pub fn take_set_failures(&mut self) -> u32 {
        std::mem::take(&mut self.set_failures)
    }

    /// 打开时的说明：各项设置的结果、实际的码控模式；这个进程第一次打开时加上属性清单。
    #[must_use]
    pub fn describe(&self) -> Vec<String> {
        let mut lines = self.quirk_lines.clone();
        lines.push(format!("打开分步：{}", self.stages.line()));
        lines.push(format!(
            "{} 的设置：{}；码控模式：{}",
            self.name,
            self.setup.join("，"),
            if self.quality {
                "质量模式（逐帧 QP）"
            } else {
                "恒定码率"
            }
        ));
        // 设上了不等于生效：把现在读回来的值也写出来（低延迟是布尔值，读回 0xffff 就是“真”）
        if let Some(c) = &self.codec {
            let read = |guid: &windows::core::GUID| {
                // SAFETY: 接口有效，GUID 是常量。
                unsafe { c.GetValue(guid) }
                    .map_or_else(|e| format!("读不出（{e}）"), |v| variant_text(&v))
            };
            lines.push(format!(
                "  读回：低延迟 {}，画质/速度 {}",
                read(&CODECAPI_AVLowLatencyMode),
                read(&CODECAPI_AVEncCommonQualityVsSpeed)
            ));
        }
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            lines.extend(self.codec_api_report());
        }
        lines
    }

    /// 内存里的一帧 NV12 拷进 Media Foundation 的内存缓冲区。
    fn memory_buffer(nv12: &[u8]) -> Result<IMFMediaBuffer, String> {
        let len = u32::try_from(nv12.len()).map_err(|_| "画面太大".to_owned())?;
        // SAFETY: 缓冲区按长度创建；Lock 返回的指针在 Unlock 之前有效，拷贝长度不超过缓冲区。
        unsafe {
            let buffer = MFCreateMemoryBuffer(len).map_err(|e| err("建缓冲区", &e))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| err("锁缓冲区", &e))?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), ptr, nv12.len());
            buffer.Unlock().map_err(|e| err("解锁缓冲区", &e))?;
            buffer
                .SetCurrentLength(len)
                .map_err(|e| err("缓冲区长度", &e))?;
            Ok(buffer)
        }
    }

    /// 采集交来的显卡画面在显卡上拷进编码器自己的纹理（见 [`copy_shared`]），包成 DXGI 缓冲区。
    /// 用的时间记进 `input_timing`（失败时也记）。
    fn texture_buffer(&mut self, shared: HANDLE) -> Result<IMFMediaBuffer, String> {
        let dev = self
            .texture
            .as_ref()
            .ok_or("编码器没有可以拷纹理的显卡设备")?;
        let started = Instant::now();
        let mut waited = Duration::ZERO;
        let buffer =
            copy_shared(dev, shared, (self.width, self.height), &mut waited).and_then(|tex| {
                // SAFETY: 纹理有效；缓冲区持有它的引用，样本交给编码器后由编码器用完再放。
                // 有的编码器（Chrome 注释里的高通）要缓冲区的当前长度有效：照 Chrome 设成最大长度。
                unsafe {
                    let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &tex, 0, false)
                        .map_err(|e| err("把纹理包成样本缓冲区", &e))?;
                    let len = buffer.GetMaxLength().map_err(|e| err("缓冲区长度", &e))?;
                    buffer
                        .SetCurrentLength(len)
                        .map_err(|e| err("缓冲区长度", &e))?;
                    Ok(buffer)
                }
            });
        self.input_timing = (micros(started.elapsed()), micros(waited));
        buffer
    }

    /// 包着这一帧画面的样本：时间戳、时长，排空之后的第一帧标成不连续。返回样本和它的时间戳。
    fn input_sample(&mut self, buffer: &IMFMediaBuffer) -> Result<(IMFSample, i64), String> {
        // SAFETY: 样本是新建的，缓冲区有效；参数是本地值。
        unsafe {
            let sample = MFCreateSample().map_err(|e| err("建样本", &e))?;
            sample.AddBuffer(buffer).map_err(|e| err("样本", &e))?;
            let duration = 10_000_000 / i64::from(self.fps);
            let time = self.frame.saturating_mul(duration);
            sample.SetSampleTime(time).map_err(|e| err("时间戳", &e))?;
            sample
                .SetSampleDuration(duration)
                .map_err(|e| err("时长", &e))?;
            if std::mem::take(&mut self.discontinuity) {
                sample
                    .SetUINT32(&MFSampleExtension_Discontinuity, 1)
                    .map_err(|e| err("不连续标记", &e))?;
            }
            self.frame = self.frame.saturating_add(1);
            Ok((sample, time))
        }
    }

    /// 取一帧输出：H.264 码流（Annex B）、是否关键帧、样本时间。输出格式变了时返回 `None`：
    /// 异步 MFT 重新协商后会再发 HaveOutput，在那之前再调 ProcessOutput 会得到 E_UNEXPECTED
    /// （“灾难性故障 0x8000FFFF”，用户的 Intel 核显上试编一帧就这样失败过）。Chromium 也是这样等下一个事件。
    fn output(&mut self) -> Result<Option<EncodedSample>, String> {
        let sample = if self.provides_samples {
            None
        } else {
            // SAFETY: 按编码器要求的大小建输出缓冲区。
            unsafe {
                let buffer =
                    MFCreateMemoryBuffer(self.output_size).map_err(|e| err("输出缓冲区", &e))?;
                let s = MFCreateSample().map_err(|e| err("输出样本", &e))?;
                s.AddBuffer(&buffer).map_err(|e| err("输出样本", &e))?;
                Some(s)
            }
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        // SAFETY: 输出数组只有一项，按约定填好；调用后取走其中的样本和事件集合释放。
        let result = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
        let (sample, events) = match buffers.first_mut() {
            // SAFETY: 每个 ManuallyDrop 只取一次。
            Some(b) => unsafe {
                (
                    ManuallyDrop::take(&mut b.pSample),
                    ManuallyDrop::take(&mut b.pEvents),
                )
            },
            None => (None, None),
        };
        drop(events);
        match result {
            Ok(()) => {
                let sample = sample.ok_or_else(|| "编码器没有给出样本".to_owned())?;
                // SAFETY: 样本有效；Lock 的指针和长度在 Unlock 之前有效。
                unsafe {
                    let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
                    let buffer = sample
                        .ConvertToContiguousBuffer()
                        .map_err(|e| err("输出缓冲区", &e))?;
                    let mut ptr: *mut u8 = std::ptr::null_mut();
                    let mut len = 0u32;
                    buffer
                        .Lock(&mut ptr, None, Some(&mut len))
                        .map_err(|e| err("锁输出", &e))?;
                    let data =
                        std::slice::from_raw_parts(ptr, usize::try_from(len).unwrap_or(0)).to_vec();
                    buffer.Unlock().map_err(|e| err("解锁输出", &e))?;
                    let time = sample.GetSampleTime().ok();
                    Ok(Some(EncodedSample { data, key, time }))
                }
            }
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // 编码器要重新协商输出格式（有些硬件编码器在第一帧时这样做）：用它给的第一种。
                // SAFETY: 接口有效。
                unsafe {
                    let t = self
                        .transform
                        .GetOutputAvailableType(0, 0)
                        .map_err(|e| err("可用输出格式", &e))?;
                    self.transform
                        .SetOutputType(0, &t, 0)
                        .map_err(|e| err("重设输出格式", &e))?;
                }
                Ok(None)
            }
            // 同步 MFT：没有更多输出了（异步 MFT 只在收到 HaveOutput 之后才来取，不会走到这里，照旧算出错）
            Err(e) if self.events.is_none() && e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                Ok(None)
            }
            Err(e) => Err(err("取编码结果", &e)),
        }
    }

    /// 收下编码器发来的所有事件（不等）：要输入就记下，有输出就取出来排队。返回是否排空了（DrainComplete）。
    fn pump(&mut self) -> Result<bool, String> {
        // 同步 MFT 没有事件
        let Some(events) = self.events.clone() else {
            return Ok(false);
        };
        let mut drained = false;
        loop {
            // SAFETY: 不等待地取事件；没有事件时返回 MF_E_NO_EVENTS_AVAILABLE。
            let kind = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                // SAFETY: 事件对象有效。
                Ok(event) => unsafe { event.GetType() }.map_err(|e| err("事件类型", &e))?,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(drained),
                Err(e) => return Err(err("取事件", &e)),
            };
            let kind = i32::try_from(kind).unwrap_or(-1);
            if kind == METransformNeedInput.0 {
                self.need_input = self.need_input.saturating_add(1);
                self.stall.progress(Instant::now());
            } else if kind == METransformHaveOutput.0 {
                // 输出格式变了时这次没有帧：编码器重新协商后会再发 HaveOutput
                if let Some(frame) = self.output()? {
                    self.ready.push_back(frame);
                }
                self.stall.progress(Instant::now());
            } else if kind == METransformDrainComplete.0 {
                drained = true;
                self.resume_after_drain()?;
            }
        }
    }

    /// 排空完成后继续编码。微软的异步 MFT 文档：排空之后编码器不再要输入，直到收到
    /// `MFT_MESSAGE_NOTIFY_START_OF_STREAM`；之前记下的“要输入”作废；排空后的第一帧标成不连续。
    /// 以前少了这一步：画面停下排空后，下一帧一直等不到编码器要输入，2 秒后判卡住、改用软件编码。
    fn resume_after_drain(&mut self) -> Result<(), String> {
        self.draining = false;
        self.need_input = 0;
        self.discontinuity = true;
        self.stall.progress(Instant::now());
        // SAFETY: 对象有效。
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
        }
        .map_err(|e| err("排空后重新开始", &e))
    }

    /// 上一次交的帧编码器没收。
    pub const fn last_rejected(&self) -> bool {
        self.rejected
    }

    /// 等事件，直到 `done` 为真或者过了 `limit`；编码器很久没有任何进展时报错（卡住了）。
    fn pump_until(&mut self, limit: Duration, done: impl Fn(&Self) -> bool) -> Result<(), String> {
        let started = Instant::now();
        loop {
            let _ = self.pump()?;
            if done(self) || started.elapsed() >= limit {
                break;
            }
            if self.stall.stalled(Instant::now()) {
                return Err(format!(
                    "{} 没有响应（{} 秒没有任何进展）",
                    self.name,
                    STALL.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// 交一帧 NV12，取回一个编好的帧（码流和是否关键帧）。**异步**（和 FFmpeg、Chromium 一样）：
    /// 编码器要输入时才交；编好的帧随时取，可能是之前交的；还没有就返回 `None`，之后用 [`Self::poll`]。
    /// 不再一帧一帧等结果：硬件编码器常常攒一两帧，同步等必然超时、然后整个改用软件编码。
    pub fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.encode_sample(nv12, bps, force_key)
            .map(|got| got.map(|s| (s.data, s.key)))
    }

    /// 同 [`Self::encode`]，交出的帧带着样本时间（测量编码延迟用，见 `crate::MfLatencyProbe`）；
    /// 这一帧自己的样本时间看 [`Self::last_submitted`]。
    ///
    /// # Errors
    /// 同 [`Self::encode`]。
    pub fn encode_sample(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<EncodedSample>, String> {
        self.encode_picture(Picture::Memory(nv12), bps, force_key)
    }

    /// 上一次交给编码器的那一帧的样本时间；编码器没收（`MF_E_NOTACCEPTING`）或交之前就出错时为 `None`。
    #[must_use]
    pub const fn last_submitted(&self) -> Option<i64> {
        self.submitted
    }

    /// 同 [`Self::encode`]，画面是采集交来的显卡画面（共享句柄，见 `peerdesk_core::frame::GpuHandle::D3d11Texture`）：
    /// 在显卡上拷进编码器自己的纹理再交，不读回内存。只在 `crate::texture_input` 说可以时调用。
    ///
    /// 在显卡上准备画面失败、或者编码器不收显卡上的画面时，记下原因（之后先读回、过一阵再试，[`texture_off`]）并报错，
    /// 编码器本身没受影响：调用方这一帧改为读回再交（见 `HardwareEncoder::encode_gpu`）。
    ///
    /// # Errors
    /// 同 [`Self::encode`]，加上上面说的准备画面失败。
    pub fn encode_shared(
        &mut self,
        shared: *const c_void,
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.encode_picture(Picture::Shared(HANDLE(shared.cast_mut())), bps, force_key)
            .map(|got| got.map(|s| (s.data, s.key)))
    }

    fn encode_picture(
        &mut self,
        picture: Picture<'_>,
        bps: u64,
        force_key: bool,
    ) -> Result<Option<EncodedSample>, String> {
        self.submitted = None;
        self.set_bitrate(bps);
        if force_key {
            if let Some(c) = &self.codec {
                // SAFETY: 接口有效，VARIANT 是本地值。
                let _ =
                    unsafe { c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32)) };
            }
        }
        self.rejected = false;
        // 同步 MFT（软件编码器，只给测量用）：交一帧，把它已经编好的都取出来
        if self.events.is_none() {
            self.submit(picture)?;
            self.take_sync_outputs()?;
            return Ok(self.ready.pop_front());
        }
        // 从现在开始等它：之前画面静止、没人交帧的那段时间不算“没有进展”
        self.stall.asked(Instant::now());
        // 等编码器要输入（第一帧硬件要初始化，给长一点）；还在排空时先等排空完成
        let limit = if self.frame == 0 { FIRST_WAIT } else { STALL };
        self.pump_until(limit, |e| !e.draining && e.need_input > 0)?;
        if self.need_input == 0 {
            return Err(format!("{} 一直不要输入", self.name));
        }
        self.step("试编等它要输入");
        self.submit(picture)?;
        self.step("交帧");
        // 编好的帧一般马上就到：等一小会儿（低延迟），等不到下次再取
        self.pump_until(OUTPUT_WAIT, |e| !e.ready.is_empty())?;
        self.step("等它出帧");
        Ok(self.ready.pop_front())
    }

    /// 把这一帧交给编码器（异步 MFT 要等它要输入之后再调）。显卡画面这条路失败时记下原因，编码器的状态
    /// （要输入的计数、时间戳、不连续标记）和没交时一样，调用方这一帧改为读回再交（见 [`Self::encode_shared`]）。
    fn submit(&mut self, picture: Picture<'_>) -> Result<(), String> {
        let buffer = match picture {
            Picture::Memory(nv12) => Self::memory_buffer(nv12)?,
            Picture::Shared(handle) => self.texture_buffer(handle).map_err(turn_texture_off)?,
        };
        let (frame, discontinuity) = (self.frame, self.discontinuity);
        let (sample, time) = self.input_sample(&buffer)?;
        // SAFETY: 样本有效。
        match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            // 同步 MFT 没有“要输入”的计数（一直是 0），减不下去
            Ok(()) => {
                self.need_input = self.need_input.saturating_sub(1);
                self.submitted = Some(time);
                // 显卡上的画面交进去了：之前失败过的话，这条路恢复了
                if matches!(picture, Picture::Shared(_)) {
                    texture_gate().worked();
                }
            }
            // 编码器还没准备好收：这一帧不编（下一帧再说），不算出错；调用方不等它的输出
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.need_input = 0;
                self.rejected = true;
            }
            // 编码器不收显卡上的画面（有的编码器开头收了内存里的画面，之后就只认内存：Chrome 的注释说编码器
            // “generally expect consistency”）：这一帧没交出去，时间戳和不连续标记还给下一帧，调用方改为读回再交
            Err(e) if matches!(picture, Picture::Shared(_)) => {
                self.frame = frame;
                self.discontinuity = discontinuity;
                return Err(turn_texture_off(err("编码器不收显卡上的画面", &e)));
            }
            Err(e) => return Err(err("送入画面", &e)),
        }
        Ok(())
    }

    /// 同步 MFT：取到没有为止。输出格式变了的那一次没有帧（见 [`Self::output`]），所以空的要连着两次才算取完。
    fn take_sync_outputs(&mut self) -> Result<(), String> {
        let mut empty = 0;
        while empty < 2 {
            match self.output()? {
                Some(frame) => {
                    self.ready.push_back(frame);
                    empty = 0;
                }
                None => empty += 1,
            }
        }
        Ok(())
    }

    /// 取走一个编好的帧（不等）。
    pub fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.poll_sample().map(|got| got.map(|s| (s.data, s.key)))
    }

    /// 同 [`Self::poll`]，交出的帧带着样本时间（测量编码延迟用）。
    ///
    /// # Errors
    /// 同 [`Self::poll`]。
    pub fn poll_sample(&mut self) -> Result<Option<EncodedSample>, String> {
        let _ = self.pump()?;
        Ok(self.ready.pop_front())
    }

    /// 让编码器交出攒着的帧（画面停下后用；和 FFmpeg 结束时一样发 DRAIN，等 DrainComplete）。
    pub fn drain(&mut self) -> Result<(), String> {
        // SAFETY: 对象有效。
        unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| err("排空", &e))?;
        if self.events.is_none() {
            return self.take_sync_outputs();
        }
        self.draining = true;
        let started = Instant::now();
        while started.elapsed() < DRAIN_WAIT {
            if self.pump()? {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        // SAFETY: 对象有效；结束流、关掉激活对象（释放显卡上的编码会话）。
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// Windows H.264 解码：系统自带的 Microsoft H.264 解码器 MFT。给了 D3D11 设备时用显卡解码（DXVA），
/// 解出的画面由 Media Foundation 拷回内存；不支持时在 CPU 上解（名称里写明）。输出 NV12，转成 RGB。
pub struct MfDecoder {
    transform: IMFTransform,
    name: String,
    provides_samples: bool,
    output_size: u32,
    /// 解码器输出的尺寸（高度按 16 对齐，例如 1080 → 1088）。
    coded: (usize, usize),
    /// 实际画面的尺寸（裁掉对齐的部分）。
    shown: (usize, usize),
    /// 每行字节数（没有 2D 缓冲区接口时用）。
    stride: usize,
    frame: i64,
    /// 测量用：读回（取画面、Lock2D、拷进内存）累计用的时间，见 [`Self::take_read_time`]。
    read_time: Duration,
    /// 显卡画面怎么读回（默认暂存纹理，`PEERDESK_MF_READBACK=lock2d` 退回旧路径）。
    readback: ReadbackMode,
    staging: StagingReader,
    /// 暂存纹理读回失败过（原因已经记过一条日志）：这一路画面之后用 `Lock2D`，直到输出格式变了再试。
    staging_failed: bool,
    _d3d: Option<(ID3D11Device, IMFDXGIDeviceManager)>,
}

impl std::fmt::Debug for MfDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MfDecoder")
            .field("name", &self.name)
            .field("shown", &self.shown)
            .finish_non_exhaustive()
    }
}

// SAFETY: COM 对象按多线程套间创建，可以在线程之间移动；实际只在解码线程上使用。
unsafe impl Send for MfDecoder {}

/// 从小端字节里读一个 i32（`MFVideoArea` 的字段）。
fn le_i32(bytes: &[u8], at: usize) -> Option<i32> {
    let b: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(b))
}

impl MfDecoder {
    /// 打开系统的 H.264 解码器。
    pub fn open() -> Result<Self, String> {
        let mode = match ReadbackMode::parse(std::env::var("PEERDESK_MF_READBACK").ok().as_deref())
        {
            Ok(mode) => mode,
            Err(why) => {
                log::warn!("{why}");
                ReadbackMode::default()
            }
        };
        Self::open_with(true, mode)
    }

    /// 测量用：指定读回方式（`decode_latency` 对比 `Lock2D`、暂存纹理、经中间纹理三种）。产品只用 [`Self::open`]。
    ///
    /// # Errors
    /// 打不开系统的解码器。
    pub fn open_with_readback(mode: ReadbackMode) -> Result<Self, String> {
        Self::open_with(true, mode)
    }

    /// 测量用（`hw_quality/decode_latency.rs` 的对照）：不交 D3D 管理器，强制在 CPU 上解。产品只用 [`Self::open`]。
    ///
    /// # Errors
    /// 打不开系统的解码器。
    pub fn open_cpu_only() -> Result<Self, String> {
        Self::open_with(false, ReadbackMode::Lock2d)
    }

    fn open_with(allow_d3d: bool, readback: ReadbackMode) -> Result<Self, String> {
        // SAFETY: 同 MfEncoder::open；以下是对刚创建的 COM 对象的方法调用，参数是本地值。
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            startup()?;
            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| err("打开系统 H.264 解码器", &e))?;
            let mut aware = false;
            if let Ok(attrs) = transform.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                aware = attrs.GetUINT32(&MF_SA_D3D11_AWARE).is_ok_and(|v| v != 0);
            }
            // 微软文档：低延迟解码（不攒帧，解出就交）；明确打开硬件加速
            if let Ok(c) = transform.cast::<ICodecAPI>() {
                let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
                let _ = c.SetValue(&CODECAPI_AVDecVideoAcceleration_H264, &VARIANT::from(1u32));
            }
            // 有 D3D11 设备才是显卡解码；给不了就在 CPU 上解（照样能用，名称里写明）
            // 驱动问题清单说默认显卡的 D3D11 解码有问题时（Chromium 的解码条目）：不给设备，在 CPU 上解
            let decode_quirk = adapters().into_iter().next().and_then(|(_, identity)| {
                let verdict = gpu_quirks::evaluate(&identity);
                verdict
                    .flags
                    .contains(Workarounds::NO_D3D11_DECODE)
                    .then(|| (identity.describe(), verdict.lines()))
            });
            let d3d = if let Some((card, lines)) = decode_quirk.filter(|_| aware && allow_d3d) {
                log::warn!(
                    "H.264 解码不用显卡：驱动问题清单说 {card} 的 D3D11 解码有问题，改在 CPU 上解。{}",
                    lines.join("；")
                );
                None
            } else if aware && allow_d3d {
                match d3d_device(None).and_then(|made| {
                    transform
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, made.1.as_raw() as usize)
                        .map_err(|e| err("交给 D3D11 设备", &e))
                        .map(|()| made)
                }) {
                    Ok(made) => Some(made),
                    Err(why) => {
                        log::info!("H.264 解码不用显卡：{why}");
                        None
                    }
                }
            } else {
                None
            };
            let name = if d3d.is_some() {
                match readback {
                    ReadbackMode::Staging => "Media Foundation（显卡 DXVA，暂存纹理读回）",
                    ReadbackMode::ViaDefault => {
                        "Media Foundation（显卡 DXVA，经中间纹理再暂存读回）"
                    }
                    ReadbackMode::Lock2d => "Media Foundation（显卡 DXVA，Lock2D 读回）",
                }
            } else if allow_d3d {
                "Media Foundation（CPU）"
            } else {
                "Media Foundation（CPU，测试强制不交 D3D 管理器）"
            };
            let input = MFCreateMediaType().map_err(|e| err("输入格式", &e))?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| err("输入格式", &e))?;
            input
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)
                .map_err(|e| err("输入格式", &e))?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(|e| err("设置输入格式（H.264）", &e))?;
            let mut dec = Self {
                transform,
                name: name.to_owned(),
                provides_samples: false,
                output_size: 0,
                coded: (0, 0),
                shown: (0, 0),
                stride: 0,
                frame: 0,
                read_time: Duration::ZERO,
                readback,
                staging: StagingReader::new(readback),
                staging_failed: false,
                _d3d: d3d,
            };
            dec.select_output()?;
            dec.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)
                .map_err(|e| err("开始", &e))?;
            dec.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)
                .map_err(|e| err("开始", &e))?;
            Ok(dec)
        }
    }

    /// 解码器名称。
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// 测量用：取走从上次取走到现在读回画面（取画面、Lock2D、拷贝）累计的时间。
    pub fn take_read_time(&mut self) -> Duration {
        std::mem::take(&mut self.read_time)
    }

    /// 测量用：取走读回里（等显卡拷完，CPU 拷出）两段各自累计的时间（`Lock2D` 路径不分，是 0）。
    pub fn take_read_split(&mut self) -> (Duration, Duration) {
        self.staging.take_split()
    }

    /// 测量用：不送码流、只问解码器有没有画面（交出的是最新的一帧）。
    ///
    /// # Errors
    /// 解码器出错。
    pub fn poll_nv12(&mut self) -> Result<Option<Nv12>, String> {
        let mut latest = None;
        for _ in 0..8 {
            match self.output()? {
                Step::Frame(f) => latest = Some(f),
                Step::Changed => self.select_output()?,
                Step::NeedInput => break,
            }
        }
        Ok(latest)
    }

    /// 测量用：让解码器交出攒着的帧，之后用 [`Self::poll_nv12`] 取。
    ///
    /// # Errors
    /// 解码器出错。
    pub fn drain(&mut self) -> Result<(), String> {
        // SAFETY: 对解码器发消息，没有指针参数。
        unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0) }
            .map_err(|e| err("排空解码器", &e))
    }

    /// 选 NV12 输出，记下尺寸、每行字节、实际画面区域。开始时和画面尺寸变了（STREAM_CHANGE）时调用。
    fn select_output(&mut self) -> Result<(), String> {
        // 输出格式变了：暂存读回再试一次（上次失败的原因可能是旧格式）
        self.staging_failed = false;
        // SAFETY: 对解码器和它给出的格式对象的方法调用，输出参数指向局部变量。
        unsafe {
            let mut i = 0u32;
            loop {
                let t = self
                    .transform
                    .GetOutputAvailableType(0, i)
                    .map_err(|e| err("解码器没有 NV12 输出", &e))?;
                i += 1;
                if t.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFVideoFormat_NV12) {
                    continue;
                }
                self.transform
                    .SetOutputType(0, &t, 0)
                    .map_err(|e| err("设置输出格式（NV12）", &e))?;
                let packed = t.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
                let w = usize::try_from(packed >> 32).unwrap_or(0);
                let h = usize::try_from(packed & 0xffff_ffff).unwrap_or(0);
                self.coded = (w, h);
                self.stride = t
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .ok()
                    .and_then(|s| usize::try_from(s).ok())
                    .filter(|s| *s >= w)
                    .unwrap_or(w);
                // 实际画面区域（H.264 的裁剪，例如 1088 行里只有 1080 行是画面）
                let mut area = [0u8; 16];
                let mut len = 0u32;
                let shown = t
                    .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, Some(&mut len))
                    .ok()
                    .and_then(|()| Some((le_i32(&area, 8)?, le_i32(&area, 12)?)))
                    .and_then(|(cw, ch)| {
                        Some((usize::try_from(cw).ok()?, usize::try_from(ch).ok()?))
                    })
                    .filter(|(cw, ch)| *cw > 0 && *ch > 0 && *cw <= w && *ch <= h);
                self.shown = shown.unwrap_or((w, h));
                let info = self
                    .transform
                    .GetOutputStreamInfo(0)
                    .map_err(|e| err("输出信息", &e))?;
                self.provides_samples = info.dwFlags
                    & u32::try_from(
                        MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                            | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0,
                    )
                    .unwrap_or(0)
                    != 0;
                let nv12 = u32::try_from(self.stride * h * 3 / 2).unwrap_or(u32::MAX);
                self.output_size = info.cbSize.max(nv12);
                return Ok(());
            }
        }
    }

    /// 解一帧（Annex B）。返回（宽, 高, `0x00RRGGBB`）；还没有画面时为 `None`。
    /// 颜色在 CPU 上转：界面用 [`Self::decode_nv12`]，这个只给体检、测试。
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<(usize, usize, Vec<u32>)>, String> {
        Ok(self.decode_nv12(data)?.map(|nv12| {
            let (w, h) = (usize::from(nv12.width()), usize::from(nv12.height()));
            let (y, uv) = nv12.planes();
            let mut rgb = Vec::new();
            crate::color::nv12_to_rgb(y, uv, w, w, h, &mut rgb);
            (w, h, rgb)
        }))
    }

    /// 画面在显卡纹理里时，拷进暂存纹理读回（比 `Lock2D` 快得多，见 `d3d_readback.rs`）。
    /// 不是显卡缓冲（CPU 解码的画面）、或要求用 `Lock2D` 时返回 `None`；暂存读回失败时写一条日志（原因和后果）、
    /// 之后这一路画面用 `Lock2D`，返回 `None`。
    fn read_via_texture(&mut self, buffer: &IMFMediaBuffer) -> Option<Nv12> {
        if self.readback == ReadbackMode::Lock2d || self.staging_failed {
            return None;
        }
        let dxgi = buffer.cast::<IMFDXGIBuffer>().ok()?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        // SAFETY: 输出参数指向局部变量；成功时 `raw` 是带一份引用计数的 `ID3D11Texture2D`，交给 `from_raw` 接管。
        let texture = unsafe {
            dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw)
                .map_err(|e| err("取解码输出的纹理", &e))
                .and_then(|()| {
                    if raw.is_null() {
                        Err("解码输出的纹理是空的".to_owned())
                    } else {
                        Ok(ID3D11Texture2D::from_raw(raw))
                    }
                })
        };
        // SAFETY: 读子资源下标。
        let index = unsafe { dxgi.GetSubresourceIndex() }.map_err(|e| err("取子资源下标", &e));
        let result = texture
            .and_then(|t| index.map(|i| (t, i)))
            .and_then(|(t, i)| self.staging.read(&t, i, self.shown));
        match result {
            Ok(nv12) => Some(nv12),
            Err(why) => {
                log::warn!(
                    "Windows 解码读回：暂存纹理失败（{why}），这一路画面改用 Lock2D（慢，4K 屏上一帧多花约 10 ms）"
                );
                self.staging_failed = true;
                None
            }
        }
    }

    /// 解一帧（Annex B），交出 NV12：显卡解出的画面拷回内存一次（只拷贝，不转颜色）。
    /// 还没有画面时为 `None`。
    pub fn decode_nv12(&mut self, data: &[u8]) -> Result<Option<Nv12>, String> {
        let len = u32::try_from(data.len()).map_err(|_| "数据太大".to_owned())?;
        // SAFETY: 缓冲区按长度创建；Lock 的指针在 Unlock 之前有效，拷贝长度不超过缓冲区。
        let sample = unsafe {
            let buffer = MFCreateMemoryBuffer(len).map_err(|e| err("建缓冲区", &e))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buffer
                .Lock(&mut ptr, None, None)
                .map_err(|e| err("锁缓冲区", &e))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
            buffer.Unlock().map_err(|e| err("解锁缓冲区", &e))?;
            buffer
                .SetCurrentLength(len)
                .map_err(|e| err("缓冲区长度", &e))?;
            let sample = MFCreateSample().map_err(|e| err("建样本", &e))?;
            sample.AddBuffer(&buffer).map_err(|e| err("样本", &e))?;
            let _ = sample.SetSampleTime(self.frame.saturating_mul(166_666));
            self.frame = self.frame.saturating_add(1);
            sample
        };
        // SAFETY: 样本有效。
        unsafe { self.transform.ProcessInput(0, &sample, 0) }.map_err(|e| err("送入码流", &e))?;
        let mut latest = None;
        for _ in 0..8 {
            match self.output()? {
                Step::Frame(f) => latest = Some(f),
                Step::Changed => self.select_output()?,
                Step::NeedInput => break,
            }
        }
        Ok(latest)
    }

    fn output(&mut self) -> Result<Step, String> {
        let sample = if self.provides_samples {
            None
        } else {
            // SAFETY: 按解码器要求的大小建输出缓冲区。
            unsafe {
                let buffer =
                    MFCreateMemoryBuffer(self.output_size).map_err(|e| err("输出缓冲区", &e))?;
                let s = MFCreateSample().map_err(|e| err("输出样本", &e))?;
                s.AddBuffer(&buffer).map_err(|e| err("输出样本", &e))?;
                Some(s)
            }
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        // SAFETY: 输出数组只有一项；调用后取走其中的样本和事件集合释放。
        let result = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
        let (sample, events) = match buffers.first_mut() {
            // SAFETY: 每个 ManuallyDrop 只取一次。
            Some(b) => unsafe {
                (
                    ManuallyDrop::take(&mut b.pSample),
                    ManuallyDrop::take(&mut b.pEvents),
                )
            },
            None => (None, None),
        };
        drop(events);
        match result {
            Ok(()) => {
                let sample = sample.ok_or_else(|| "解码器没有给出样本".to_owned())?;
                self.read(&sample).map(Step::Frame)
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Step::NeedInput),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Step::Changed),
            Err(e) => Err(err("取解码结果", &e)),
        }
    }

    /// 把一帧 NV12 读出来（只拷贝，不转颜色）。显卡上的画面由 2D 缓冲区接口拷回内存。
    fn read(&mut self, sample: &IMFSample) -> Result<Nv12, String> {
        let started = Instant::now();
        let picture = self.read_inner(sample);
        self.read_time += started.elapsed();
        picture
    }

    fn read_inner(&mut self, sample: &IMFSample) -> Result<Nv12, String> {
        let (w, h) = self.shown;
        let size = (
            u16::try_from(w).map_err(|_| "画面太大".to_owned())?,
            u16::try_from(h).map_err(|_| "画面太大".to_owned())?,
        );
        let rows = self.coded.1;
        let picture;
        // SAFETY: 取样本里的缓冲区。
        let buffer =
            unsafe { sample.ConvertToContiguousBuffer() }.map_err(|e| err("取画面", &e))?;
        if let Some(nv12) = self.read_via_texture(&buffer) {
            return Ok(nv12);
        }
        // SAFETY: Lock/Lock2D 返回的指针在对应的 Unlock 之前有效，读取长度按缓冲区实际长度截断。
        unsafe {
            if let Ok(two_d) = buffer.cast::<IMF2DBuffer>() {
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut pitch = 0i32;
                two_d
                    .Lock2D(&mut ptr, &mut pitch)
                    .map_err(|e| err("读画面", &e))?;
                let pitch = usize::try_from(pitch).unwrap_or(0);
                let total = pitch * rows * 3 / 2;
                let bytes = std::slice::from_raw_parts(ptr, total);
                let (y, uv) = bytes.split_at((pitch * rows).min(total));
                picture = Nv12::from_planes(size.0, size.1, y, pitch, uv, pitch);
                let _ = two_d.Unlock2D();
            } else {
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut len = 0u32;
                buffer
                    .Lock(&mut ptr, None, Some(&mut len))
                    .map_err(|e| err("读画面", &e))?;
                let bytes = std::slice::from_raw_parts(ptr, usize::try_from(len).unwrap_or(0));
                let split = (self.stride * rows).min(bytes.len());
                let (y, uv) = bytes.split_at(split);
                picture = Nv12::from_planes(size.0, size.1, y, self.stride, uv, self.stride);
                let _ = buffer.Unlock();
            }
        }
        picture.map_err(|e| format!("画面尺寸不对：{e}"))
    }
}

/// 取一次输出的结果。
enum Step {
    Frame(Nv12),
    Changed,
    NeedInput,
}
