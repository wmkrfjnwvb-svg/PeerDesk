//! Windows 硬件 H.264 编码（系统胶水）：Media Foundation 的硬件编码器 MFT。
//!
//! 显卡厂商的编码器（NVIDIA NVENC、Intel Quick Sync、AMD AMF）都以“硬件 MFT”的形式注册在系统里，
//! 这里只枚举硬件的那一类（`MFT_ENUM_FLAG_HARDWARE`），没有就不用，交回 OpenH264 软件编码。
//!
//! 要点：
//! - 输出 **Baseline** 档次：接收端用 OpenH264 解码，它不支持 High 档次的 CABAC 等工具；
//! - 低延迟模式、不用 B 帧、关键帧只在需要时（丢包、换尺寸）由我们强制；
//! - 码率每帧按传输层给的预算调（`CODECAPI_AVEncCommonMeanBitRate`）；
//! - 硬件 MFT 是异步的：靠事件（要输入 / 有输出）推进。这里一帧一帧同步地等，每次等待都有时限，
//!   超时算失败，由调用方改用软件编码（不卡住会话）。
//! - 所有调用都在编码线程上（第一次编码时才打开），COM 按多线程套间初始化。
//! - 编码器声明支持 D3D11 时，给它一个建在**它所在显卡**上的 D3D11 设备（按 `MFT_ENUM_ADAPTER_LUID`
//!   找显卡；双显卡笔记本上默认显卡不一定是编码器那块）。AMD 的编码器没有设备打不开；
//!   NVIDIA、Intel 有设备时走显存更省。给了设备打不开时再不给设备试一次。
//!
//! 只在 Windows 上编译，覆盖率统计不含这个文件（Linux 上不编译），由 Windows 实机测试验证。

#![allow(unsafe_code)]

use std::mem::ManuallyDrop;
use std::sync::Once;
use std::time::{Duration, Instant};

use peerdesk_core::frame::Nv12;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_Quality, eAVEncH264VProfile_Base,
    eAVScenarioInfo_DisplayRemoting, CODECAPI_AVDecVideoAcceleration_H264,
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
    CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoContentType, CODECAPI_AVEncVideoEncodeFrameTypeQP,
    CODECAPI_AVEncVideoEncodeQP, CODECAPI_AVEncVideoForceKeyFrame,
    CODECAPI_AVEncVideoLTRBufferControl, CODECAPI_AVEncVideoMarkLTRFrame, CODECAPI_AVEncVideoMaxQP,
    CODECAPI_AVEncVideoMinQP, CODECAPI_AVEncVideoUseLTRFrame, CODECAPI_AVLowLatencyMode,
    CODECAPI_AVScenarioInfo, ICodecAPI, IMFActivate, IMFMediaEventGenerator, IMFMediaType,
    IMFSample, IMFTransform, METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
    MFSampleExtension_CleanPoint, MFSampleExtension_Discontinuity, MFStartup, MFTEnumEx,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFSTARTUP_NOSOCKET,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MF_EVENT_FLAG_NO_WAIT, MF_E_NOTACCEPTING, MF_E_NO_EVENTS_AVAILABLE,
    MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION,
};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, IMF2DBuffer, IMFDXGIDeviceManager, MFCreateDXGIDeviceManager,
    MFT_ENUM_ADAPTER_LUID, MFT_MESSAGE_SET_D3D_MANAGER, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_MT_DEFAULT_STRIDE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_SA_D3D11_AWARE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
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
    // SAFETY: 读属性。
    let adapter = unsafe { activate.GetUINT64(&MFT_ENUM_ADAPTER_LUID) }
        .ok()
        .and_then(adapter_by_luid);
    d3d_device(adapter)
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

/// LUID（低 32 位 `LowPart`，高 32 位 `HighPart`）对应的显卡。
fn adapter_by_luid(luid: u64) -> Option<IDXGIAdapter> {
    // SAFETY: 枚举显卡，输出都是返回值。
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut i = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(i) {
            if let Ok(desc) = adapter.GetDesc1() {
                let high = u64::from(u32::from_ne_bytes(desc.AdapterLuid.HighPart.to_ne_bytes()));
                if (high << 32) | u64::from(desc.AdapterLuid.LowPart) == luid {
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
    ready: std::collections::VecDeque<(Vec<u8>, bool)>,
    /// 交了活之后多久没动静（见 [`crate::stall`]）：超过 [`STALL`] 才算编码器卡住。
    stall: crate::stall::StallClock,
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
    pub fn open(width: u32, height: u32, fps: u32, bps: u64) -> Result<Self, String> {
        let found = Self::enumerate(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER)?;
        let mut reasons = Vec::new();
        for activate in found {
            // 先给 D3D11 设备试，不行再不给设备试（同一个激活对象要先关掉才能重新激活）
            for with_d3d in [true, false] {
                match Self::open_one(
                    &activate,
                    width,
                    height,
                    fps,
                    bps,
                    How {
                        with_d3d,
                        sync: false,
                        allow_qp: true,
                    },
                )
                .and_then(Self::self_test)
                {
                    Ok(enc) => return Ok(enc),
                    Err(why) => reasons.push(why),
                }
                // SAFETY: 释放这次激活出来的对象，下一次重新激活。
                let _ = unsafe { activate.ShutdownObject() };
            }
        }
        if reasons.is_empty() {
            Err("系统里没有硬件 H.264 编码器（显卡驱动不支持或没装）".into())
        } else {
            Err(format!("硬件编码器都打不开：{}", reasons.join("；")))
        }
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
        let mut found: Vec<IMFActivate> = Vec::new();
        for i in 0..usize::try_from(count).unwrap_or(0) {
            // SAFETY: i < count，数组由 MFTEnumEx 分配；read 取走所有权，之后由 found 或这里释放。
            if let Some(a) = unsafe { std::ptr::read(list.add(i)) } {
                found.push(a);
            }
        }
        if !list.is_null() {
            // SAFETY: 数组本身由 MFTEnumEx 用 CoTaskMemAlloc 分配，元素已经取走。
            unsafe { CoTaskMemFree(Some(list.cast())) };
        }
        Ok(found)
    }

    /// 编一帧黑画面试试：有的编码器打开时不报错，第一帧才失败（例如给了设备却不收内存里的画面）。
    /// 试的这一帧不发出去；之后第一帧照样是关键帧（尺寸变了要重开时调用方会强制关键帧）。
    fn self_test(mut self) -> Result<Self, String> {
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
        got.map_err(|e| format!("{name}：试编一帧失败：{e}"))?;
        self.ready.clear();
        Ok(self)
    }

    fn open_one(
        activate: &IMFActivate,
        width: u32,
        height: u32,
        fps: u32,
        bps: u64,
        how: How,
    ) -> Result<Self, String> {
        let How {
            with_d3d,
            sync,
            allow_qp,
        } = how;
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
            let mut d3d_aware = false;
            if let Ok(attrs) = transform.GetAttributes() {
                // 硬件 MFT 是异步的，要先“解锁”才能用；低延迟。
                let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                d3d_aware = attrs.GetUINT32(&MF_SA_D3D11_AWARE).is_ok_and(|v| v != 0);
            }
            let d3d = if with_d3d && d3d_aware {
                let made = d3d_manager(activate)?;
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
            // 同步 MFT 没有事件：交一帧、取一帧（见 encode_sync）
            let events: Option<IMFMediaEventGenerator> = if sync {
                None
            } else {
                Some(transform.cast().map_err(|e| err("事件接口", &e))?)
            };
            let codec: Option<ICodecAPI> = transform.cast().ok();
            let mut setup = Vec::new();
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
                // 码控：编码器认质量模式和逐帧 QP 时，码控关掉、QP 由我们给（和软件编码同一个控制器；Chromium 对
                // Media Foundation 的 H.264 也是自己管 QP）。`AVEncVideoEncodeQP` 是认证的硬件编码器必须支持的属性，
                // 文档写它“在质量模式下起作用”。不认时用恒定码率，和以前一样。
                // 2026-11-29 用户实测：Quick Sync 的恒定码率只用了我们给的预算的两三成，画质卡在它自己的码控上
                // （docs/research/H-hw-encoder-quality.md）。
                let mode = |m: i32| VARIANT::from(u32::try_from(m).unwrap_or(0));
                if allow_qp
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
                // 场景：远程桌面（Sunshine 给高通的 Media Foundation 编码器也这么设）
                set(
                    "远程桌面场景",
                    &CODECAPI_AVScenarioInfo,
                    VARIANT::from(u32::try_from(eAVScenarioInfo_DisplayRemoting.0).unwrap_or(1)),
                );
                // 码控缓冲 100 ms（大帧规则，见 set_bitrate）：开编之前设，运行中改不改得动看编码器
                if !quality {
                    set(
                        "码控缓冲 100 ms",
                        &CODECAPI_AVEncCommonBufferSize,
                        VARIANT::from(buffer_bytes(bps)),
                    );
                }
            }
            let out = media_type(&MFVideoFormat_H264, width, height, fps)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, u32::try_from(bps).unwrap_or(u32::MAX))
                .map_err(|e| err("码率", &e))?;
            out.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                u32::try_from(eAVEncH264VProfile_Base.0).unwrap_or(66),
            )
            .map_err(|e| err("档次", &e))?;
            transform
                .SetOutputType(0, &out, 0)
                .map_err(|e| err("设置输出格式（H.264 Baseline）", &e))?;
            let input = media_type(&MFVideoFormat_NV12, width, height, fps)?;
            transform
                .SetInputType(0, &input, 0)
                .map_err(|e| err("设置输入格式（NV12）", &e))?;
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
                stall: crate::stall::StallClock::new(STALL, Instant::now()),
                bps,
                quality,
                qp: QUALITY_START_QP,
                setup,
                set_failures: 0,
                failure_logged: false,
                rate_sets_logged: 0,
                provides_samples: provides,
                output_size: info.cbSize.max(width.saturating_mul(height)),
                _d3d: d3d,
            })
        }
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
        let mut lines = vec![format!(
            "{} 的设置：{}；码控模式：{}",
            self.name,
            self.setup.join("，"),
            if self.quality {
                "质量模式（逐帧 QP）"
            } else {
                "恒定码率"
            }
        )];
        if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            lines.extend(self.codec_api_report());
        }
        lines
    }

    fn input_sample(&mut self, nv12: &[u8]) -> Result<IMFSample, String> {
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
            let sample = MFCreateSample().map_err(|e| err("建样本", &e))?;
            sample.AddBuffer(&buffer).map_err(|e| err("样本", &e))?;
            let duration = 10_000_000 / i64::from(self.fps);
            sample
                .SetSampleTime(self.frame.saturating_mul(duration))
                .map_err(|e| err("时间戳", &e))?;
            sample
                .SetSampleDuration(duration)
                .map_err(|e| err("时长", &e))?;
            if std::mem::take(&mut self.discontinuity) {
                sample
                    .SetUINT32(&MFSampleExtension_Discontinuity, 1)
                    .map_err(|e| err("不连续标记", &e))?;
            }
            self.frame = self.frame.saturating_add(1);
            Ok(sample)
        }
    }

    /// 取一帧输出：H.264 码流（Annex B）和是否关键帧。输出格式变了时返回 `None`：
    /// 异步 MFT 重新协商后会再发 HaveOutput，在那之前再调 ProcessOutput 会得到 E_UNEXPECTED
    /// （“灾难性故障 0x8000FFFF”，用户的 Intel 核显上试编一帧就这样失败过）。Chromium 也是这样等下一个事件。
    fn output(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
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
                    Ok(Some((data, key)))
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
        self.set_bitrate(bps);
        if force_key {
            if let Some(c) = &self.codec {
                // SAFETY: 接口有效，VARIANT 是本地值。
                let _ =
                    unsafe { c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32)) };
            }
        }
        self.rejected = false;
        if self.events.is_none() {
            return self.encode_sync(nv12);
        }
        // 从现在开始等它：之前画面静止、没人交帧的那段时间不算“没有进展”
        self.stall.asked(Instant::now());
        // 等编码器要输入（第一帧硬件要初始化，给长一点）；还在排空时先等排空完成
        let limit = if self.frame == 0 { FIRST_WAIT } else { STALL };
        self.pump_until(limit, |e| !e.draining && e.need_input > 0)?;
        if self.need_input == 0 {
            return Err(format!("{} 一直不要输入", self.name));
        }
        let sample = self.input_sample(nv12)?;
        // SAFETY: 样本有效。
        match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            Ok(()) => self.need_input = self.need_input.saturating_sub(1),
            // 编码器还没准备好收：这一帧不编（下一帧再说），不算出错；调用方不等它的输出
            Err(e) if e.code() == MF_E_NOTACCEPTING => {
                self.need_input = 0;
                self.rejected = true;
            }
            Err(e) => return Err(err("送入画面", &e)),
        }
        // 编好的帧一般马上就到：等一小会儿（低延迟），等不到下次再取
        self.pump_until(OUTPUT_WAIT, |e| !e.ready.is_empty())?;
        Ok(self.ready.pop_front())
    }

    /// 同步 MFT（软件编码器，只给测量用）：交一帧，把它已经编好的都取出来。
    fn encode_sync(&mut self, nv12: &[u8]) -> Result<Option<(Vec<u8>, bool)>, String> {
        let sample = self.input_sample(nv12)?;
        // SAFETY: 样本有效。
        match unsafe { self.transform.ProcessInput(0, &sample, 0) } {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_NOTACCEPTING => self.rejected = true,
            Err(e) => return Err(err("送入画面", &e)),
        }
        self.take_sync_outputs()?;
        Ok(self.ready.pop_front())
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
            let d3d = if aware {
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
                "Media Foundation（显卡 DXVA）"
            } else {
                "Media Foundation（CPU）"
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

    /// 选 NV12 输出，记下尺寸、每行字节、实际画面区域。开始时和画面尺寸变了（STREAM_CHANGE）时调用。
    fn select_output(&mut self) -> Result<(), String> {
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
    fn read(&self, sample: &IMFSample) -> Result<Nv12, String> {
        let (w, h) = self.shown;
        let size = (
            u16::try_from(w).map_err(|_| "画面太大".to_owned())?,
            u16::try_from(h).map_err(|_| "画面太大".to_owned())?,
        );
        let rows = self.coded.1;
        let picture;
        // SAFETY: Lock/Lock2D 返回的指针在对应的 Unlock 之前有效，读取长度按缓冲区实际长度截断。
        unsafe {
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| err("取画面", &e))?;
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
