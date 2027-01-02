//! macOS 硬件 H.264 编解码（系统胶水）：VideoToolbox。
//!
//! - 编码：`VTCompressionSession`，要求硬件编码器（没有就失败，交回 OpenH264）；Baseline、实时、
//!   不重排帧、按预算调平均码率；需要时强制关键帧。输出是 AVCC，转成 Annex B，关键帧前补 SPS、PPS
//!   （接收端是 OpenH264 时也解得了）。编码结果由回调异步交付，正常路径不强制逐帧排空。
//! - 解码：`VTDecompressionSession`，同步解码。默认取原样的 NV12（IOSurface 缓冲），
//!   桌面 GL 可直接取样 IOSurface。设 PEERDESK_VT_IOSURFACE=0 可回退到拷两个平面后上传。
//!   `PEERDESK_VT_NV12_POOL=1` 试验复用已释放的内存画面，尚待实机对照读锁、拷贝与缺页。
//!   `PEERDESK_VT_NV12=0` 时让 VideoToolbox 转成 BGRA，回调里在 CPU 上打包成 RGB。
//!   SPS、PPS 变了（换分辨率）就重建会话；还没收到关键帧时不出画面、也不算出错。
//!   每个会话记一行“建会话耗时、是不是硬件解码、输出缓冲的样子”，每 5 秒记一行解码分段耗时。
//!
//! 直接声明 C 接口（CoreFoundation、CoreMedia、CoreVideo、VideoToolbox），只依赖标准库、`libc`（进程用量、
//! 线程 CPU 时间）、[`crate::annexb`] 和 NV12 类型。只在 macOS 上编译，覆盖率统计不含这个文件，由 macOS 实机测试验证。

#![allow(unsafe_code, non_upper_case_globals, non_snake_case)]

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use peerdesk_core::frame::Nv12;

use crate::annexb;
use crate::nv12_pool::Nv12Pool;
use std::sync::atomic::AtomicBool;
mod avcc;
mod completion;
pub(crate) mod surface;
use surface::Surface;

type CFTypeRef = *const c_void;
type OSStatus = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

type CompressionCallback =
    Option<unsafe extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, CFTypeRef)>;
type DecompressionCallback = Option<
    unsafe extern "C" fn(*mut c_void, *mut c_void, OSStatus, u32, CFTypeRef, CMTime, CMTime),
>;

#[repr(C)]
struct DecompressionCallbackRecord {
    callback: DecompressionCallback,
    refcon: *mut c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    static kCFBooleanTrue: CFTypeRef;
    static kCFBooleanFalse: CFTypeRef;
    static kCFAllocatorNull: CFTypeRef;
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFNumberCreate(allocator: CFTypeRef, number_type: isize, value: *const c_void) -> CFTypeRef;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFDictionaryContainsKey(dict: CFTypeRef, key: CFTypeRef) -> u8;
    static kCFTypeArrayCallBacks: u8;
    fn CFArrayCreate(
        allocator: CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFStringCreateWithCString(
        allocator: CFTypeRef,
        c_str: *const std::ffi::c_char,
        encoding: u32,
    ) -> CFTypeRef;
}

/// `kCFStringEncodingUTF8`
const CF_UTF8: u32 = 0x0800_0100;

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    static kCMTimeInvalid: CMTime;
    static kCMSampleAttachmentKey_NotSync: CFTypeRef;
    fn CMTimeMake(value: i64, timescale: i32) -> CMTime;
    fn CMSampleBufferGetDataBuffer(sample: CFTypeRef) -> CFTypeRef;
    fn CMSampleBufferGetFormatDescription(sample: CFTypeRef) -> CFTypeRef;
    fn CMSampleBufferGetSampleAttachmentsArray(sample: CFTypeRef, create: u8) -> CFTypeRef;
    fn CMBlockBufferGetDataLength(buffer: CFTypeRef) -> usize;
    fn CMBlockBufferCopyDataBytes(
        buffer: CFTypeRef,
        offset: usize,
        length: usize,
        dest: *mut c_void,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        desc: CFTypeRef,
        index: usize,
        ptr: *mut *const u8,
        size: *mut usize,
        count: *mut usize,
        nal_header_len: *mut i32,
    ) -> OSStatus;
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFTypeRef,
        count: usize,
        pointers: *const *const u8,
        sizes: *const usize,
        nal_header_len: i32,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMBlockBufferCreateWithMemoryBlock(
        allocator: CFTypeRef,
        memory: *mut c_void,
        block_length: usize,
        block_allocator: CFTypeRef,
        custom_source: *const c_void,
        offset: usize,
        data_length: usize,
        flags: u32,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn CMSampleBufferCreateReady(
        allocator: CFTypeRef,
        data: CFTypeRef,
        desc: CFTypeRef,
        samples: isize,
        timing_entries: isize,
        timing: *const c_void,
        size_entries: isize,
        sizes: *const usize,
        out: *mut CFTypeRef,
    ) -> OSStatus;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFTypeRef;
    static kCVImageBufferColorPrimaries_ITU_R_709_2: CFTypeRef;
    static kCVImageBufferTransferFunction_ITU_R_709_2: CFTypeRef;
    static kCVImageBufferYCbCrMatrix_ITU_R_601_4: CFTypeRef;
    fn CVPixelBufferCreate(
        allocator: CFTypeRef,
        width: usize,
        height: usize,
        format: u32,
        attributes: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddressOfPlane(buffer: CFTypeRef, plane: usize) -> *mut u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(buffer: CFTypeRef, plane: usize) -> usize;
    fn CVPixelBufferGetBaseAddress(buffer: CFTypeRef) -> *mut u8;
    fn CVPixelBufferGetBytesPerRow(buffer: CFTypeRef) -> usize;
    fn CVPixelBufferGetWidth(buffer: CFTypeRef) -> usize;
    fn CVPixelBufferGetHeight(buffer: CFTypeRef) -> usize;
    static kCVPixelBufferIOSurfacePropertiesKey: CFTypeRef;
    fn CVPixelBufferGetPixelFormatType(buffer: CFTypeRef) -> u32;
    fn CVPixelBufferGetPlaneCount(buffer: CFTypeRef) -> usize;
    fn CVPixelBufferGetWidthOfPlane(buffer: CFTypeRef, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(buffer: CFTypeRef, plane: usize) -> usize;
    /// 不加引用计数；不是 IOSurface 时为空。
    fn CVPixelBufferGetIOSurface(buffer: CFTypeRef) -> CFTypeRef;
    fn CVPixelBufferPoolCreatePixelBuffer(
        allocator: CFTypeRef,
        pool: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTCompressionPropertyKey_RealTime: CFTypeRef;
    static kVTCompressionPropertyKey_ProfileLevel: CFTypeRef;
    static kVTCompressionPropertyKey_AllowFrameReordering: CFTypeRef;
    static kVTCompressionPropertyKey_AverageBitRate: CFTypeRef;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFTypeRef;
    static kVTCompressionPropertyKey_ExpectedFrameRate: CFTypeRef;
    static kVTProfileLevel_H264_Baseline_AutoLevel: CFTypeRef;
    static kVTEncodeFrameOptionKey_ForceKeyFrame: CFTypeRef;
    static kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: CFTypeRef;
    static kVTVideoEncoderSpecification_EnableLowLatencyRateControl: CFTypeRef;
    static kVTCompressionPropertyKey_MaxFrameDelayCount: CFTypeRef;
    static kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: CFTypeRef;
    static kVTCompressionPropertyKey_DataRateLimits: CFTypeRef;
    static kVTCompressionPropertyKey_ColorPrimaries: CFTypeRef;
    static kVTCompressionPropertyKey_TransferFunction: CFTypeRef;
    static kVTCompressionPropertyKey_YCbCrMatrix: CFTypeRef;
    fn VTCompressionSessionGetPixelBufferPool(session: CFTypeRef) -> CFTypeRef;
    fn VTCompressionSessionCreate(
        allocator: CFTypeRef,
        width: i32,
        height: i32,
        codec: u32,
        spec: CFTypeRef,
        source_attributes: CFTypeRef,
        data_allocator: CFTypeRef,
        callback: CompressionCallback,
        refcon: *mut c_void,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTSessionSetProperty(session: CFTypeRef, key: CFTypeRef, value: CFTypeRef) -> OSStatus;
    /// 取到的值是 +1 引用，用完要释放。
    fn VTSessionCopyProperty(
        session: CFTypeRef,
        key: CFTypeRef,
        allocator: CFTypeRef,
        value_out: *mut c_void,
    ) -> OSStatus;
    fn VTCompressionSessionPrepareToEncodeFrames(session: CFTypeRef) -> OSStatus;
    fn VTCompressionSessionEncodeFrame(
        session: CFTypeRef,
        image: CFTypeRef,
        pts: CMTime,
        duration: CMTime,
        properties: CFTypeRef,
        refcon: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    fn VTCompressionSessionCompleteFrames(session: CFTypeRef, until: CMTime) -> OSStatus;
    fn VTCompressionSessionInvalidate(session: CFTypeRef);
    fn VTDecompressionSessionCreate(
        allocator: CFTypeRef,
        desc: CFTypeRef,
        spec: CFTypeRef,
        destination_attributes: CFTypeRef,
        callback: *const DecompressionCallbackRecord,
        out: *mut CFTypeRef,
    ) -> OSStatus;
    fn VTDecompressionSessionDecodeFrame(
        session: CFTypeRef,
        sample: CFTypeRef,
        flags: u32,
        refcon: *mut c_void,
        info: *mut u32,
    ) -> OSStatus;
    fn VTDecompressionSessionInvalidate(session: CFTypeRef);
}

/// `'avc1'`
const CODEC_H264: u32 = u32::from_be_bytes(*b"avc1");
/// `'420v'`：NV12，视频范围（和我们的 RGB→YUV 转换一致）。
const PIXEL_NV12: u32 = u32::from_be_bytes(*b"420v");
/// `'BGRA'`
const PIXEL_BGRA: u32 = u32::from_be_bytes(*b"BGRA");
/// `kCFNumberSInt32Type`
const CF_SINT32: isize = 3;
/// `kCFNumberSInt64Type`
const CF_SINT64: isize = 4;

/// 自己持有的 Core Foundation 对象：丢掉时 `CFRelease`。
struct Owned(CFTypeRef);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 由本结构独占的 +1 引用。
            unsafe { CFRelease(self.0) };
        }
    }
}

fn number_i32(v: i32) -> Owned {
    // SAFETY: 指向局部变量，类型与 kCFNumberSInt32Type 一致。
    Owned(unsafe { CFNumberCreate(std::ptr::null(), CF_SINT32, std::ptr::from_ref(&v).cast()) })
}

/// kCFNumberFloat64Type。
const CF_FLOAT64: isize = 6;

fn number_f64(v: f64) -> Owned {
    // SAFETY: 值是局部变量，CFNumberCreate 复制它。
    Owned(unsafe { CFNumberCreate(std::ptr::null(), CF_FLOAT64, std::ptr::from_ref(&v).cast()) })
}

fn number_i64(v: i64) -> Owned {
    // SAFETY: 同上（64 位）。
    Owned(unsafe { CFNumberCreate(std::ptr::null(), CF_SINT64, std::ptr::from_ref(&v).cast()) })
}

/// 按名字造一个 CFString（新系统才有的属性键：不链接符号，老系统上启动不会因为找不到符号失败）。
fn cf_string(name: &std::ffi::CStr) -> Owned {
    // SAFETY: name 是以 0 结尾的 UTF-8 字符串，调用期间有效；CFStringCreateWithCString 复制它。
    Owned(unsafe { CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), CF_UTF8) })
}

/// 一个键值对的字典。
fn dict1(key: CFTypeRef, value: CFTypeRef) -> Owned {
    dict(&[(key, value)])
}

/// 几个键值对的字典。
fn dict(pairs: &[(CFTypeRef, CFTypeRef)]) -> Owned {
    let keys: Vec<CFTypeRef> = pairs.iter().map(|(k, _)| *k).collect();
    let values: Vec<CFTypeRef> = pairs.iter().map(|(_, v)| *v).collect();
    let count = isize::try_from(pairs.len()).unwrap_or(0);
    // SAFETY: 数组在调用期间有效；回调表是系统常量，字典会持有键和值。
    Owned(unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            count,
            std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks).cast(),
            std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks).cast(),
        )
    })
}

fn check(status: OSStatus, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what}失败（OSStatus {status}）"))
    }
}

// ───────────────────────────── 编码 ─────────────────────────────

/// 一帧的编码结果：Annex B 码流和是否关键帧。
type Encoded = Result<(Vec<u8>, bool), String>;

/// 编码器自己持有，地址固定，跨 FFI 传的是槽的指针和不解引用的提交号。
type EncodeSlot = completion::Completions<Encoded>;
/// VTEncodeInfoFlags.kVTEncodeInfo_FrameDropped，可能在提交时同步报告。
const FRAME_DROPPED: u32 = 1 << 1;

/// 编码线程取走结果时再统计，回调不打日志。
#[derive(Default)]
struct EncodeStats {
    submit: Span,
    wait: Span,
    empty: u64,
    callback: Span,
    package: Span,
    queued: Span,
    order_wait: Span,
    head_wait: Span,
    polled: u64,
    dropped: u64,
    over_wait: u64,
    last_id: u64,
    last_pts_us: i64,
    since: Option<std::time::Instant>,
}

impl EncodeStats {
    fn collected(&mut self, frame: &completion::Output<Encoded>) {
        self.last_id = frame.id;
        self.last_pts_us = frame.pts_us;
        if matches!(&frame.result, Ok((bytes, _)) if bytes.is_empty()) {
            // 同步丢帧可能只有系统回执，不把它算作真实输出回调，避免拉低分段均值。
            self.dropped += 1;
            return;
        }
        self.callback.add(micros(frame.callback));
        self.package.add(micros(frame.package));
        self.queued.add(micros(frame.queued));
        self.over_wait += u64::from(frame.callback > OUTPUT_WAIT);
        // 旧统计口径不变。只有非空码流能用来判断成品在队首等了多久。
        if frame.result.is_ok() {
            let order = micros(frame.order_wait());
            let head = micros(frame.head_wait);
            self.order_wait.add(order);
            self.head_wait.add(head);
            #[cfg(feature = "input-trace")]
            {
                log::info!(target: "peerdesk::input_trace", "vt_order_us,{},{order}", frame.id);
                log::info!(target: "peerdesk::input_trace", "vt_head_us,{},{head}", frame.id);
            }
        }
    }

    fn report(&mut self) {
        if self
            .since
            .get_or_insert_with(std::time::Instant::now)
            .elapsed()
            < STATS_EVERY
        {
            return;
        }
        // 分段是提交→回调→封装→取走。提交调用本身和等待与这几段重叠，不能再相加。
        log::info!(
            "VideoToolbox 编码分段（次数/平均/最长 us）vt_submit={}/{}/{} vt_wait={}/{}/{} vt_package={}/{}/{} vt_queue={}/{}/{} vt_empty={} vt_poll={} vt_submit_to_callback={}/{}/{} vt_callback_over_20ms={} vt_dropped={} vt_output_id={} vt_pts_us={} vt_order_wait={}/{}/{} vt_head_wait={}/{}/{}",
            self.submit.n, self.submit.avg(), self.submit.max,
            self.wait.n, self.wait.avg(), self.wait.max,
            self.package.n, self.package.avg(), self.package.max,
            self.queued.n, self.queued.avg(), self.queued.max, self.empty, self.polled,
            self.callback.n, self.callback.avg(), self.callback.max, self.over_wait, self.dropped,
            self.last_id, self.last_pts_us,
            self.order_wait.n, self.order_wait.avg(), self.order_wait.max,
            self.head_wait.n, self.head_wait.avg(), self.head_wait.max,
        );
        *self = Self::default();
    }
}

/// 帧间隔的下限（微秒，1/120 秒）：间隔再短也按这么长分码率（Chrome 远程桌面 `kMinFrameDuration`）。
const MIN_FRAME_US: i64 = 1_000_000 / 120;
/// 帧间隔的上限（微秒，1/15 秒）：静止后的第一帧最多按这么长分码率，不会一帧用掉几秒的量
/// （Chrome 远程桌面 `kMaxFrameDuration`）。
const MAX_FRAME_US: i64 = 1_000_000 / 15;

/// 一个硬件编码会话。
pub struct VtEncoder {
    session: CFTypeRef,
    slot: Box<EncodeSlot>,
    stats: EncodeStats,
    submission_id: u64,
    output_id: Option<u64>,
    width: u32,
    height: u32,
    fps: i32,
    /// 下一帧的时间戳（微秒）。
    pts_us: i64,
    /// 上一帧交给编码器的时刻。
    last_submit: Option<std::time::Instant>,
    /// 现在设着的每帧 QP 上限（0 表示没设过）。
    max_qp: u8,
    /// 现在设着的每帧最低 QP（1 是不限）。
    min_qp: u8,
    bps: u64,
    opts: VtOptions,
    /// 最近一次设 `DataRateLimits` 的结果（0 成功；不成功时码控缓冲没设上，日志写一次）。
    limits_status: i32,
}

impl std::fmt::Debug for VtEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VtEncoder")
            .field("size", &(self.width, self.height))
            .finish_non_exhaustive()
    }
}

// SAFETY: VideoToolbox 会话和像素缓冲可以在线程之间移动；实际只在编码线程上使用。
unsafe impl Send for VtEncoder {}

/// 编码器的设置（产品用 [`VtOptions::DEFAULT`]，`hw-check` 对比其他几种）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VtOptions {
    /// 最大关键帧间隔（帧数）；`None` 不设，由编码器决定。
    pub max_key_interval: Option<i32>,
    /// 每帧编完都强制完成（旧做法；怀疑会让下一帧变成关键帧）。
    pub complete_each_frame: bool,
    /// 要求 Baseline 档次（OpenH264 解得了）；否则由编码器选。
    pub baseline: bool,
    /// 最多攒几帧才交出（`None` 不设）。
    pub max_frame_delay: Option<i32>,
    /// 低延迟码控（编码器规格里打开）。
    pub low_latency: bool,
    /// 只用于体检：不等也不强制，量编码器攒几帧。
    pub pipelined: bool,
}

impl VtOptions {
    /// 产品现在用的设置。
    pub const DEFAULT: Self = Self {
        // 和 WebRTC 一样：最多 7200 帧或 240 秒一个关键帧（实际上关键帧由我们按需要求）
        max_key_interval: Some(7200),
        complete_each_frame: false,
        baseline: true,
        max_frame_delay: None,
        // 苹果给实时场景的低延迟模式（WWDC21），去掉编码器攒的那一帧；系统不支持时 open 退回普通模式
        low_latency: true,
        pipelined: false,
    };

    /// `hw-check` 对比的几种设置：（名称, 设置）。
    pub const VARIANTS: [(&'static str, Self); 5] = [
        (
            "默认：异步 + 低延迟码控（和 WebRTC 一样的设置）",
            Self::DEFAULT,
        ),
        (
            "异步、不开低延迟码控（老系统退回的模式）",
            Self {
                low_latency: false,
                ..Self::DEFAULT
            },
        ),
        (
            "低延迟码控、不限 Baseline",
            Self {
                baseline: false,
                ..Self::DEFAULT
            },
        ),
        (
            "流水线：不等也不强制（量编码器攒几帧）",
            Self {
                max_frame_delay: None,
                low_latency: false,
                pipelined: true,
                ..Self::DEFAULT
            },
        ),
        (
            "旧做法：每帧强制交出",
            Self {
                max_frame_delay: None,
                low_latency: false,
                complete_each_frame: true,
                ..Self::DEFAULT
            },
        ),
    ];
}

/// 流水线方式：按 30 帧/秒交帧、不等结果，量编码器最多攒几帧、出的是不是关键帧。
fn pipeline_line(name: &str, enc: &mut VtEncoder, frames: &[Vec<u8>]) -> String {
    let (mut got, mut lag, mut keys, mut errors) = (0usize, 0usize, 0u32, 0u32);
    let count = |out: Vec<Encoded>, keys: &mut u32, errors: &mut u32| {
        for one in &out {
            match one {
                Ok((_, k)) => *keys += u32::from(*k),
                Err(_) => *errors += 1,
            }
        }
        out.len()
    };
    for (i, nv12) in frames.iter().enumerate() {
        if let Err(why) = enc.submit(nv12, 4_000_000, i == 0) {
            return format!("{name}：第 {i} 帧交不进去：{why}");
        }
        std::thread::sleep(std::time::Duration::from_millis(33));
        got += count(enc.take_ready(), &mut keys, &mut errors);
        lag = lag.max((i + 1).saturating_sub(got));
    }
    let before_flush = got;
    let flushed = enc.flush().map(|out| count(out, &mut keys, &mut errors));
    format!(
        "{name}：交了 {} 帧，强制之前出了 {before_flush} 帧，最多攒 {lag} 帧，强制交出 {} 帧，关键帧 {keys}，出错 {errors}",
        frames.len(),
        flushed.map_or_else(|e| format!("失败（{e}）"), |n| n.to_string()),
    )
}

/// 用几种设置分别编 `frames`（NV12，第一帧要求关键帧），每种一行结果：
/// 关键帧数、平均/最长编码耗时、平均每帧字节、软件解码器（`decodes`）能不能解。
pub fn probe(
    width: u32,
    height: u32,
    frames: &[Vec<u8>],
    decodes: &mut dyn FnMut(&[u8]) -> bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (name, opts) in VtOptions::VARIANTS {
        let mut enc = match VtEncoder::open_with(width, height, 30, 4_000_000, opts) {
            Ok(enc) => enc,
            Err(why) => {
                lines.push(format!("{name}：打不开：{why}"));
                continue;
            }
        };
        if opts.pipelined {
            lines.push(pipeline_line(name, &mut enc, frames));
            continue;
        }
        let (mut keys, mut bytes, mut total, mut worst, mut empty) =
            (0u32, 0usize, 0u128, 0u128, 0u32);
        let mut decoded_ok = true;
        let mut sizes = Vec::new();
        for (i, nv12) in frames.iter().enumerate() {
            let started = std::time::Instant::now();
            match enc.encode(nv12, 4_000_000, i == 0) {
                // 异步：这一次还没编好，下一次再取
                Ok(None) => empty += 1,
                Ok(Some((data, key))) => {
                    let took = started.elapsed().as_micros();
                    total += took;
                    worst = worst.max(took);
                    keys += u32::from(key);
                    bytes += data.len();
                    if data.is_empty() {
                        empty += 1;
                    } else {
                        decoded_ok &= decodes(&data);
                    }
                    if i < 12 {
                        sizes.push(format!(
                            "{}{}",
                            data.len() / 1024,
                            if key { "K" } else { "" }
                        ));
                    }
                }
                Err(why) => {
                    lines.push(format!("{name}：第 {i} 帧编码失败：{why}"));
                    break;
                }
            }
        }
        let n = u128::try_from(frames.len().max(1)).unwrap_or(1);
        lines.push(format!(
            "{name}：关键帧 {keys}/{}，编码平均 {} ms、最长 {} ms，平均 {} KB/帧，当时没取到 {empty}，软件解码 {}，前 12 帧 KB（K=关键帧）{}",
            frames.len(),
            total / n / 1000,
            worst / 1000,
            bytes / frames.len().max(1) / 1024,
            if decoded_ok { "正常" } else { "失败" },
            sizes.join(" "),
        ));
    }
    lines
}

/// 未注册回调通知时，提交调用返回后最多等这么久（等不到也不强制，下一次再取）。
const OUTPUT_WAIT: std::time::Duration = std::time::Duration::from_millis(20);

/// 编码输出回调：取出码流（AVCC → Annex B），判断是否关键帧，放进 `refcon` 指向的槽。
unsafe extern "C" fn on_encoded(
    refcon: *mut c_void,
    frame: *mut c_void,
    status: OSStatus,
    flags: u32,
    sample: CFTypeRef,
) {
    // SAFETY: refcon 是编码器里 Box<EncodeSlot> 的地址，编码器活着时一直有效。
    let slot = unsafe { &*refcon.cast::<EncodeSlot>() };
    let started = std::time::Instant::now();
    let result = if status != 0 {
        Err(format!("编码失败（OSStatus {status}）"))
    } else if flags & FRAME_DROPPED != 0 || sample.is_null() {
        // 码率控制丢了这一帧：没有画面
        Ok((Vec::new(), false))
    } else {
        // SAFETY: sample 在回调期间有效；只读取其中的数据。
        unsafe { read_sample(sample) }
    };
    slot.finish(frame.addr() as u64, started, result);
}

/// 从编码输出里读出 Annex B 码流和关键帧标志。
unsafe fn read_sample(sample: CFTypeRef) -> Result<(Vec<u8>, bool), String> {
    // SAFETY: 调用方保证 sample 有效；以下都是只读的查询。
    unsafe {
        let block = CMSampleBufferGetDataBuffer(sample);
        if block.is_null() {
            return Err("编码输出没有数据".into());
        }
        let len = CMBlockBufferGetDataLength(block);
        // 附件里没有 NotSync 就是关键帧
        let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, 0);
        let key = attachments.is_null()
            || CFArrayGetCount(attachments) == 0
            || CFDictionaryContainsKey(
                CFArrayGetValueAtIndex(attachments, 0),
                kCMSampleAttachmentKey_NotSync,
            ) == 0;
        let mut data = Vec::with_capacity(len.saturating_add(if key { 64 } else { 0 }));
        if key {
            let desc = CMSampleBufferGetFormatDescription(sample);
            for index in 0..2 {
                let (mut ptr, mut size, mut count, mut nal) =
                    (std::ptr::null(), 0usize, 0usize, 0i32);
                let status = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                    desc, index, &mut ptr, &mut size, &mut count, &mut nal,
                );
                if status == 0 && !ptr.is_null() {
                    data.extend_from_slice(&[0, 0, 0, 1]);
                    data.extend_from_slice(std::slice::from_raw_parts(ptr, size));
                }
            }
        }
        let start = data.len();
        data.resize(start.checked_add(len).ok_or("编码输出过大")?, 0);
        let payload = data.get_mut(start..).ok_or("编码输出过大")?;
        check(
            CMBlockBufferCopyDataBytes(block, 0, len, payload.as_mut_ptr().cast()),
            "读取编码输出",
        )?;
        // 附件只决定是否带上参数集，关键帧仍由 NAL 类型决定。
        let idr = avcc::rewrite(payload).ok_or("编码输出格式不对")?;
        Ok((data, idr))
    }
}

impl VtEncoder {
    /// 按 `width`×`height`、`fps`、`bps` 打开硬件编码会话。没有硬件编码器时返回原因。
    pub fn open(width: u32, height: u32, fps: u32, bps: u64) -> Result<Self, String> {
        // 低延迟码控要 macOS 11.3+、并且编码器支持；打不开时退回普通模式
        // （如果每帧都是关键帧，H264Encoder 会改用软件编码，详情面板写明原因，实机测试判失败）
        Self::open_with(width, height, fps, bps, VtOptions::DEFAULT).or_else(|why| {
            log::info!("视频编码：低延迟码控打不开（{why}），用普通模式");
            Self::open_with(
                width,
                height,
                fps,
                bps,
                VtOptions {
                    low_latency: false,
                    ..VtOptions::DEFAULT
                },
            )
        })
    }

    pub(super) fn open_foreground(
        width: u32,
        height: u32,
        fps: u32,
        bps: u64,
    ) -> Result<Self, String> {
        // 被控端默认请求，`PEERDESK_VT_ZERO_DELAY=0` 关掉。MaxFrameDelayCount 约束保留帧数，
        // 不是限时返回。设置失败会写入 vt_max_delay_status，仍按原顺序收结果。
        let options = VtOptions {
            max_frame_delay: Some(0),
            ..VtOptions::DEFAULT
        };
        Self::open_with(width, height, fps, bps, options).or_else(|why| {
            log::info!("视频编码：前台零积压请求失败（{why}），使用默认 VideoToolbox 配置");
            Self::open(width, height, fps, bps)
        })
    }

    /// 按指定的设置打开（`peerdesk hw-check` 用它对比几种设置）。
    pub fn open_with(
        width: u32,
        height: u32,
        fps: u32,
        bps: u64,
        opts: VtOptions,
    ) -> Result<Self, String> {
        let w = i32::try_from(width).map_err(|_| "画面太大".to_owned())?;
        let h = i32::try_from(height).map_err(|_| "画面太大".to_owned())?;
        let slot: Box<EncodeSlot> = Box::default();
        // SAFETY: 键是系统常量；kCFBooleanTrue 是系统常量。
        let spec = unsafe {
            let mut pairs = vec![(
                kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
                kCFBooleanTrue,
            )];
            // 低延迟码控（macOS 11.3+，系统不支持时打开会话会失败，由调用方回退）
            if opts.low_latency {
                pairs.push((
                    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
                    kCFBooleanTrue,
                ));
            }
            dict(&pairs)
        };
        let opening = std::time::Instant::now();
        let mut session: CFTypeRef = std::ptr::null();
        // SAFETY: 输出参数指向局部变量；refcon 指向 Box 里的槽，地址在编码器活着时不变。
        let status = unsafe {
            VTCompressionSessionCreate(
                std::ptr::null(),
                w,
                h,
                CODEC_H264,
                spec.0,
                std::ptr::null(),
                std::ptr::null(),
                Some(on_encoded),
                std::ptr::from_ref::<EncodeSlot>(&slot).cast_mut().cast(),
                &mut session,
            )
        };
        check(
            status,
            "创建硬件编码会话（这台 Mac 可能没有 H.264 硬件编码器）",
        )?;
        let created = opening.elapsed();
        let mut enc = Self {
            session,
            slot,
            stats: EncodeStats::default(),
            submission_id: 0,
            output_id: None,
            width,
            height,
            fps: i32::try_from(fps.max(1)).unwrap_or(30),
            pts_us: 0,
            last_submit: None,
            max_qp: 0,
            min_qp: 1,
            bps: 0,
            opts,
            limits_status: 0,
        };
        // SAFETY: 会话有效；键和值都是系统常量或刚创建的数字。
        unsafe {
            let realtime =
                VTSessionSetProperty(session, kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
            if opts.baseline {
                check(
                    VTSessionSetProperty(
                        session,
                        kVTCompressionPropertyKey_ProfileLevel,
                        kVTProfileLevel_H264_Baseline_AutoLevel,
                    ),
                    "设置 Baseline 档次",
                )?;
            }
            // 不重排帧（不要 B 帧）：低延迟
            let no_reorder = VTSessionSetProperty(
                session,
                kVTCompressionPropertyKey_AllowFrameReordering,
                kCFBooleanFalse,
            );
            // 有序提交队列依赖无 B 帧。若非 Baseline 又不接受此设置，不能安全地按显示顺序发送。
            if !opts.baseline {
                check(no_reorder, "禁用编码帧重排")?;
            }
            // 最多攒几帧才交出：0 = 每收一帧就交出一帧（Intel Mac 默认要攒，等不到就只能强制完成，
            // 强制完成又让下一帧变成关键帧，hw-check 实测每帧 310 ms、全是关键帧）
            let delay_status = opts.max_frame_delay.map(|frames| {
                let delay = number_i32(frames);
                VTSessionSetProperty(
                    session,
                    kVTCompressionPropertyKey_MaxFrameDelayCount,
                    delay.0,
                )
            });
            if let Some(frames) = opts.max_key_interval {
                let interval = number_i32(frames);
                let _ = VTSessionSetProperty(
                    session,
                    kVTCompressionPropertyKey_MaxKeyFrameInterval,
                    interval.0,
                );
                let seconds = number_f64(240.0);
                let _ = VTSessionSetProperty(
                    session,
                    kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration,
                    seconds.0,
                );
            }
            // 色彩标记（写进码流的 VUI）：采集端按 BT.601 有限范围转 YUV（和全链路的解码、显示一致），
            // 原色和传递函数是 sRGB 屏幕（与 BT.709 相同）。Chromium、OBS 都显式标，不让解码端猜。
            let _ = VTSessionSetProperty(
                session,
                kVTCompressionPropertyKey_ColorPrimaries,
                kCVImageBufferColorPrimaries_ITU_R_709_2,
            );
            let _ = VTSessionSetProperty(
                session,
                kVTCompressionPropertyKey_TransferFunction,
                kCVImageBufferTransferFunction_ITU_R_709_2,
            );
            let _ = VTSessionSetProperty(
                session,
                kVTCompressionPropertyKey_YCbCrMatrix,
                kCVImageBufferYCbCrMatrix_ITU_R_601_4,
            );
            let rate = number_i32(enc.fps);
            let fps_status =
                VTSessionSetProperty(session, kVTCompressionPropertyKey_ExpectedFrameRate, rate.0);
            let configured = opening.elapsed();
            let prepare = VTCompressionSessionPrepareToEncodeFrames(session);
            log::info!(
                "encoder_open v=1 backend=videotoolbox size={width}x{height} create_us={} configure_us={} prepare_us={} start_kbps={}",
                created.as_micros(),
                configured.saturating_sub(created).as_micros(),
                opening.elapsed().saturating_sub(configured).as_micros(),
                bps / 1000,
            );
            log::info!(
                "VideoToolbox 编码会话 {}×{} vt_low_latency_requested={} vt_baseline={} vt_realtime_status={realtime} vt_no_reorder_status={no_reorder} vt_max_delay={:?} vt_max_delay_status={delay_status:?} vt_fps_status={fps_status} vt_prepare_status={prepare}",
                width, height, opts.low_latency, opts.baseline, opts.max_frame_delay,
            );
        }
        enc.set_bitrate(bps);
        Ok(enc)
    }

    /// 尺寸。
    #[must_use]
    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn set_bitrate(&mut self, bps: u64) {
        if self.bps != 0 && bps.abs_diff(self.bps).saturating_mul(10) <= self.bps {
            return;
        }
        let value = number_i64(i64::try_from(bps).unwrap_or(i64::MAX));
        // SAFETY: 会话有效，值是刚创建的数字。
        if unsafe {
            VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_AverageBitRate,
                value.0,
            )
        } == 0
        {
            self.bps = bps;
        }
        // 低延迟码控下不设 DataRateLimits：Chrome 的注释“NOT compatible with EnableLowLatencyRateControl even though
        // this fact is not documented”，而且“tends to make the encoder undershoot set bitrate”
        // （`media/gpu/mac/vt_video_encode_accelerator_mac.mm:1493-1497`）。我们自己 11-25 的实测也是设了不管用：
        // 300 kbps 时第一个关键帧仍有 94786 字节（见下）。单帧大小交给传输层的码控和在途上限。
        if self.opts.low_latency {
            return;
        }
        // 两个限制（字节数、秒数成对）：
        // - 和 WebRTC 一样，每秒最多平均码率的 1.5 倍（大帧不至于把链路塞爆）；
        // - 大帧规则（见 crate::BIG_FRAME_US）：任意 100 ms 里不超过这 100 ms 按平均码率能发的量——
        //   一帧缓冲的码控（Sunshine 的 NVENC 路径 vbvBufferSize = 码率 / 帧率）。
        // 实测（2026-11-25，CI 的 Apple 芯片虚拟机）：300 kbps 时 720p 文字画面的第一个关键帧仍有 94786 字节，
        // 远超 100 ms 的量（3750 字节）；设置是否被系统接受见 limits_status（日志写明），各种组合的对照见测试
        // `vt_keyframe_under_rate_limits`。
        let status = self.set_rate_limits(&[
            (bps.saturating_mul(3) / 16, 1_000_000),
            (
                bps.saturating_mul(crate::BIG_FRAME_US) / 8_000_000,
                crate::BIG_FRAME_US,
            ),
        ]);
        if status != 0 && self.limits_status == 0 {
            log::warn!(
                "视频编码：VideoToolbox 不接受码率上限 DataRateLimits（{status}），关键帧大小不受限"
            );
        }
        self.limits_status = status;
    }

    /// 设码率上限 `DataRateLimits`：每对是（字节数, 时间窗口微秒），任意这么长的窗口里不超过这么多字节。
    /// 返回系统的结果码（0 成功）。
    pub fn set_rate_limits(&mut self, pairs: &[(u64, u64)]) -> i32 {
        let numbers: Vec<Owned> = pairs
            .iter()
            .flat_map(|&(bytes, window_us)| {
                [
                    number_i64(i64::try_from(bytes).unwrap_or(i64::MAX)),
                    number_f64(
                        f64::from(u32::try_from(window_us).unwrap_or(u32::MAX)) / 1_000_000.0,
                    ),
                ]
            })
            .collect();
        let values: Vec<CFTypeRef> = numbers.iter().map(|n| n.0).collect();
        // SAFETY: 数组在调用期间有效（numbers 持有每个数字）；数组元素是成对的字节数、秒数；会话有效。
        unsafe {
            let limits = Owned(CFArrayCreate(
                std::ptr::null(),
                values.as_ptr(),
                isize::try_from(values.len()).unwrap_or(0),
                std::ptr::addr_of!(kCFTypeArrayCallBacks).cast(),
            ));
            VTSessionSetProperty(
                self.session,
                kVTCompressionPropertyKey_DataRateLimits,
                limits.0,
            )
        }
    }

    /// 设每帧 QP 上限（`kVTCompressionPropertyKey_MaxAllowedFrameQP`，macOS 12 起有；`None` 恢复成 51、不限）：
    /// 码控不能把帧编得比它更粗，宁可超码率（宽带、连上以后切换和滚动不出方块，见 `qp::WIDE_MAX_QP`）。
    /// 变了才设；系统不接受时日志写一次。
    pub fn set_max_qp(&mut self, qp: Option<u8>) {
        let want = qp.unwrap_or(51);
        if want == self.max_qp {
            return;
        }
        let key = cf_string(c"MaxAllowedFrameQP");
        let value = number_i32(i32::from(want));
        // SAFETY: 会话有效；键和值是刚创建的对象，调用期间有效。
        let status = unsafe { VTSessionSetProperty(self.session, key.0, value.0) };
        if status != 0 && self.max_qp == 0 {
            log::warn!("视频编码：VideoToolbox 不接受每帧 QP 上限 MaxAllowedFrameQP（{status}），连上以后的方块限不住");
        } else if status == 0 {
            log::info!("视频编码：VideoToolbox 每帧 QP 上限设成 {want}");
        }
        self.max_qp = want;
    }

    /// 设每帧最低 QP（`kVTCompressionPropertyKey_MinAllowedFrameQP`，macOS 13 起有）：码控不能把帧编得比它更细，
    /// 用来限住窄带上关键帧的大小。键按名字在运行时造（见 [`cf_string`]）。返回系统的结果码（0 成功；系统不支持时
    /// 是 `kVTPropertyNotSupportedErr`）。
    pub fn set_min_frame_qp(&mut self, qp: u8) -> i32 {
        let key = cf_string(c"MinAllowedFrameQP");
        let value = number_i32(i32::from(qp));
        // SAFETY: 会话有效；键和值是刚创建的对象，调用期间有效。
        unsafe { VTSessionSetProperty(self.session, key.0, value.0) }
    }

    /// 现在的每帧最低 QP（`None` 不限），变了才设。返回设上没有：macOS 13 之前没有这个属性，
    /// `PEERDESK_VT_KEY_ROOM=0` 当作没有（对照用：第一个关键帧照以前按最低码率交）。
    pub fn set_min_qp(&mut self, qp: Option<u8>) -> bool {
        let want = qp.unwrap_or(1);
        if want == self.min_qp {
            return true;
        }
        if std::env::var_os("PEERDESK_VT_KEY_ROOM").is_some_and(|v| v == "0") {
            log::info!("视频编码：PEERDESK_VT_KEY_ROOM=0，第一个关键帧照以前按最低码率交");
            return false;
        }
        let status = self.set_min_frame_qp(want);
        log::info!("视频编码：VideoToolbox 每帧最低 QP 设成 {want}，vt_min_qp_status={status}");
        if status == 0 {
            self.min_qp = want;
        }
        status == 0
    }

    /// 最近一次设码率上限的结果码（0 成功）。
    #[must_use]
    pub const fn limits_status(&self) -> i32 {
        self.limits_status
    }

    /// 把 NV12 拷进像素缓冲（按缓冲区的行宽）。
    /// 拿一个新的像素缓冲（编码器的缓冲池里取，没有池时新建）：异步编码时编码器可能还在读
    /// 上一帧的缓冲，不能覆盖（WebRTC 也是每帧从池里取）。
    fn buffer(&self) -> Result<Owned, String> {
        let mut out: CFTypeRef = std::ptr::null();
        // SAFETY: 会话有效；输出参数指向局部变量；池由会话持有。
        let status = unsafe {
            let pool = VTCompressionSessionGetPixelBufferPool(self.session);
            if pool.is_null() {
                CVPixelBufferCreate(
                    std::ptr::null(),
                    usize::try_from(self.width).unwrap_or(0),
                    usize::try_from(self.height).unwrap_or(0),
                    PIXEL_NV12,
                    std::ptr::null(),
                    &mut out,
                )
            } else {
                CVPixelBufferPoolCreatePixelBuffer(std::ptr::null(), pool, &mut out)
            }
        };
        if status != 0 || out.is_null() {
            return Err(format!("拿不到像素缓冲（{status}）"));
        }
        Ok(Owned(out))
    }

    fn fill(pixels: CFTypeRef, width: u32, height: u32, nv12: &[u8]) -> Result<(), String> {
        let (w, h) = (
            usize::try_from(width).unwrap_or(0),
            usize::try_from(height).unwrap_or(0),
        );
        if nv12.len() < w * h * 3 / 2 {
            return Err("画面数据不够".into());
        }
        // SAFETY: 加锁后基地址和行宽有效；每行拷 w 字节，不超过行宽和缓冲区；之后解锁。
        unsafe {
            check(CVPixelBufferLockBaseAddress(pixels, 0), "锁像素缓冲")?;
            for (plane, rows, offset) in [(0usize, h, 0usize), (1usize, h / 2, w * h)] {
                let base = CVPixelBufferGetBaseAddressOfPlane(pixels, plane);
                let stride = CVPixelBufferGetBytesPerRowOfPlane(pixels, plane);
                if base.is_null() || stride < w {
                    let _ = CVPixelBufferUnlockBaseAddress(pixels, 0);
                    return Err("像素缓冲格式不对".into());
                }
                for y in 0..rows {
                    let src = nv12
                        .get(offset + y * w..offset + (y + 1) * w)
                        .unwrap_or_default();
                    std::ptr::copy_nonoverlapping(src.as_ptr(), base.add(y * stride), src.len());
                }
            }
            let _ = CVPixelBufferUnlockBaseAddress(pixels, 0);
        }
        Ok(())
    }

    /// 交一帧 NV12 给编码器，不等结果（结果由输出回调放进队列）。
    pub fn submit(&mut self, nv12: &[u8], bps: u64, force_key: bool) -> Result<(), String> {
        self.output_id = None;
        let pixels = self.buffer()?;
        Self::fill(pixels.0, self.width, self.height, nv12)?;
        self.submit_image(pixels.0, bps, force_key)
    }

    /// 交一个现成的图像缓冲（`CVPixelBufferRef`，例如 ScreenCaptureKit 交来的显存画面）给编码器，不拷贝。
    /// 苹果文档：编码器自己 retain 缓冲区，用完才放；调用方返回后可以放掉自己的引用。
    fn submit_image(&mut self, image: CFTypeRef, bps: u64, force_key: bool) -> Result<(), String> {
        self.output_id = None;
        if image.is_null() {
            return Err("图像缓冲是空的".into());
        }
        // SAFETY: `image` 是调用方保证有效的 CVPixelBuffer，调用期间不释放。
        let size = unsafe { (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image)) };
        let expected = (
            usize::try_from(self.width).unwrap_or(0),
            usize::try_from(self.height).unwrap_or(0),
        );
        if size != expected {
            return Err(format!(
                "画面 {}×{} 和编码会话 {}×{} 不一致",
                size.0, size.1, expected.0, expected.1
            ));
        }
        self.set_bitrate(bps);
        // 时间戳按这一帧离上一帧的实际间隔给，夹在 1/120–1/15 秒（照 Chrome 远程桌面
        // `remoting/protocol/webrtc_video_encoder_wrapper.cc:236`、`:83-84`）。VideoToolbox 按时间戳分码率：
        // 以前固定按 1/帧率上限（1/60 秒）给，画面变了才出帧、实际间隔 30–75 ms，静止后的第一帧间隔好几秒，
        // 每帧都只分到 1/60 秒的量，切换、刷新、刚连上的那一帧 QP 39–42，满屏方块（2026-11-30 用户日志，
        // Mac 2880×1800 被控）。Chrome 自己按配置帧率造时间戳，但它的帧率是 WebRTC 量出来的实际输入帧率。
        let now = std::time::Instant::now();
        let step_us = self.last_submit.map_or(MAX_FRAME_US, |last| {
            i64::try_from(now.duration_since(last).as_micros())
                .unwrap_or(MAX_FRAME_US)
                .clamp(MIN_FRAME_US, MAX_FRAME_US)
        });
        self.last_submit = Some(now);
        self.pts_us = self.pts_us.saturating_add(step_us);
        let props = force_key.then(|| {
            dict1(unsafe { kVTEncodeFrameOptionKey_ForceKeyFrame }, unsafe {
                kCFBooleanTrue
            })
        });
        // 必须先登记再进入系统。回调可以同步发生，也可能在后一次提交后才发生。
        let id = self.slot.register(self.pts_us)?;
        let Ok(token) = usize::try_from(id) else {
            self.slot.cancel(id);
            return Err("硬编提交号超出可表示范围".into());
        };
        // SAFETY: 会话、图像缓冲有效；属性字典在调用期间有效。sourceFrameRefcon 由系统原样
        // 传回，从不解引用。即使系统同步丢帧或直接报错也没有需回收的指针。
        unsafe {
            let pts = CMTimeMake(self.pts_us, 1_000_000);
            let duration = CMTimeMake(step_us, 1_000_000);
            let mut info = 0u32;
            let submit = std::time::Instant::now();
            let status = VTCompressionSessionEncodeFrame(
                self.session,
                image,
                pts,
                duration,
                props.as_ref().map_or(std::ptr::null(), |p| p.0),
                std::ptr::without_provenance_mut(token),
                &mut info,
            );
            if let Err(error) = check(status, "编码") {
                self.slot.cancel(id);
                return Err(error);
            }
            self.submission_id = id;
            self.stats.submit.add(micros(submit.elapsed()));
            if info & FRAME_DROPPED != 0 {
                // 同步丢帧的回执本身足以结算；同一提交的重复回调会被忽略。
                self.slot
                    .finish(id, std::time::Instant::now(), Ok((Vec::new(), false)));
            }
        }
        Ok(())
    }

    pub(super) fn set_output_wake(&mut self, wake: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.slot.set_wake(wake);
    }

    pub(super) fn submission_id(&self) -> u64 {
        self.submission_id
    }

    pub(super) fn output_id(&self) -> Option<u64> {
        self.output_id
    }

    /// 取走已经交出的结果（不等）。
    pub fn take_ready(&self) -> Vec<Encoded> {
        let mut ready = Vec::new();
        while let Ok(Some(frame)) = self.slot.take(std::time::Duration::ZERO) {
            ready.push(frame.result);
        }
        ready
    }

    /// 让编码器交出所有攒着的帧（放进队列，由 [`Self::poll`] 取）。画面停下后用：
    /// 苹果文档里 CompleteFrames 就是干这个的；之后的第一帧会是关键帧，所以不能每帧都调。
    pub fn complete(&mut self) -> Result<(), String> {
        // SAFETY: 会话有效；返回前输出回调已执行。
        check(
            unsafe { VTCompressionSessionCompleteFrames(self.session, kCMTimeInvalid) },
            "完成编码",
        )
    }

    /// 交出所有攒着的帧并取走（hw-check 用）。
    pub fn flush(&mut self) -> Result<Vec<Encoded>, String> {
        self.complete()?;
        Ok(self.take_ready())
    }

    /// 取走一个编好的帧（不等）。
    pub fn poll(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.take(std::time::Duration::ZERO)
    }

    /// 编一帧 NV12：交给编码器，取回一个编好的帧（Annex B 和是否关键帧）。**异步**：编码器
    /// 可能攒着几帧才交出，取回的可以是之前交的帧；这一次还没有就返回空，下一次再取（编码器交出
    /// 的帧按顺序一个一个取，不拼在一起）。不强制完成：每帧都强制完成会结束参考帧序列，
    /// 下一帧又是关键帧（用户 Intel Mac 上实测每帧都是关键帧）。做法和 WebRTC 一样。
    pub fn encode(
        &mut self,
        nv12: &[u8],
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.submit(nv12, bps, force_key)?;
        self.collect()
    }

    /// 编一个现成的图像缓冲（`CVPixelBufferRef`，NV12、尺寸和会话一致），取回方式同 [`Self::encode`]。
    /// ScreenCaptureKit 交来的显存画面直接用它，不经过内存（FFmpeg 的 videotoolboxenc 也是这样交硬件帧）。
    pub fn encode_image(
        &mut self,
        image: *const c_void,
        bps: u64,
        force_key: bool,
    ) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.submit_image(image, bps, force_key)?;
        self.collect()
    }

    /// 有通知时只尝试一次。无通知时仍然允许等 20 ms，便于原路径对照。
    fn collect(&mut self) -> Result<Option<(Vec<u8>, bool)>, String> {
        if self.opts.complete_each_frame {
            // 只给 hw-check 对照旧做法用
            self.complete()?;
        }
        self.take(OUTPUT_WAIT)
    }

    fn take(&mut self, wait: std::time::Duration) -> Result<Option<(Vec<u8>, bool)>, String> {
        self.output_id = None;
        let start = std::time::Instant::now();
        let got = self.slot.take(wait)?;
        if !wait.is_zero() {
            self.stats.wait.add(micros(start.elapsed()));
            self.stats.empty += u64::from(got.is_none());
        } else if got.is_some() {
            self.stats.polled += 1;
        }
        if let Some(frame) = &got {
            self.stats.collected(frame);
            self.output_id = Some(frame.id);
        }
        if !wait.is_zero() || got.is_some() {
            // 任务帧号可能复用。按硬编提交号关联这次新提交和实际取回的画面，0 表示没有。
            #[cfg(feature = "input-trace")]
            {
                let submitted = if wait.is_zero() {
                    0
                } else {
                    self.submission_id
                };
                let completed = self.output_id.unwrap_or(0);
                log::info!(target: "peerdesk::input_trace", "vt_ids,{submitted},{completed}");
            }
            self.stats.report();
        }
        // None 是还没编好；Some(空) 是编码器丢帧，也要结算对应的提交号。
        got.map(|frame| frame.result).transpose()
    }
}

impl Drop for VtEncoder {
    fn drop(&mut self) {
        self.slot.set_wake(None);
        // SAFETY: 会话和像素缓冲由本结构持有，只在这里释放一次。
        unsafe {
            VTCompressionSessionInvalidate(self.session);
            CFRelease(self.session);
        }
    }
}

// ───────────────────────────── 解码 ─────────────────────────────
//
// 每帧的路径和各段耗时的含义见 `docs/research/M-mac-decode.md`。解码线程上的“解码 ms”（控制端每秒统计）
// = 下面的 DecodeFrame 整个调用 + `AutoH264Decoder` 里的裁边、整幅复制；这里把 DecodeFrame 再拆成
// 回调里的锁缓冲、拷像素和余下的（硬件解码、系统转格式、等待），并记整个进程的缺页和 CPU。

/// 解出的画面：宽、高、`0x00RRGGBB` 像素。
pub type Picture = (usize, usize, Vec<u32>);

/// `kCVPixelBufferLock_ReadOnly`
const LOCK_READ_ONLY: u64 = 1;
/// 解码分段统计多久写一行日志。
const STATS_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// 输出回调交出的画面。
enum Output {
    /// VideoToolbox 转好的 BGRA，打包成 `0x00RRGGBB`。
    Rgb(Picture),
    /// 解码器原样的 NV12（默认）：只拷两个平面，颜色由界面在显卡上转。
    Nv12(Arc<Nv12>),
    /// 仅 GL 客户端请求且尺寸吻合时持有原始像素缓冲。
    Surface(Arc<Surface>),
}

/// 输出回调和解码线程之间交接的东西（解码器自己持有，地址固定）。
#[derive(Default)]
struct DecodeSlot {
    direct: Option<Arc<AtomicBool>>,
    wanted: Option<((u16, u16), std::time::Instant)>,
    pool: Option<Nv12Pool>,
    result: Option<Result<Output, String>>,
    /// 回调里 `CVPixelBufferLockBaseAddress` 用的时间（微秒）：缓冲在显存里时包含读回。
    lock_us: u64,
    /// 回调里拷出像素用的时间（微秒）：BGRA 逐像素打包，或 NV12 两个平面按行拷。
    copy_us: u64,
    /// 回调跑在哪个线程上（同步解码时应当就是解码线程）。
    thread: Option<std::thread::ThreadId>,
    /// 新会话的第一帧：描述一下输出缓冲（格式、尺寸、行宽、是不是 IOSurface），写一次日志。
    describe: bool,
    described: Option<String>,
}

type Slot = Mutex<DecodeSlot>;

fn micros(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// 微秒写成毫秒，一位小数。
fn tenth(us: u64) -> String {
    format!("{}.{}", us / 1000, us % 1000 / 100)
}

/// 四字符码（像素格式）写成文字，例如 `420v`、`BGRA`。
fn fourcc(code: u32) -> String {
    code.to_be_bytes()
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() {
                char::from(b)
            } else {
                '?'
            }
        })
        .collect()
}

/// 一个像素缓冲的样子（格式、尺寸、各平面行宽、是不是 IOSurface），写日志用。
///
/// # Safety
/// `image` 是有效的像素缓冲。
unsafe fn describe_buffer(image: CFTypeRef) -> String {
    // SAFETY: 调用方保证 image 有效；这些函数只读属性，不需要加锁；平面号小于平面数。
    unsafe {
        let format = fourcc(CVPixelBufferGetPixelFormatType(image));
        let (w, h) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
        let planes = CVPixelBufferGetPlaneCount(image);
        let rows = if planes == 0 {
            CVPixelBufferGetBytesPerRow(image).to_string()
        } else {
            (0..planes)
                .map(|i| CVPixelBufferGetBytesPerRowOfPlane(image, i).to_string())
                .collect::<Vec<_>>()
                .join("/")
        };
        let surface = if CVPixelBufferGetIOSurface(image).is_null() {
            "不是 IOSurface（普通内存）"
        } else {
            "IOSurface"
        };
        format!("{format} {w}×{h}，{planes} 个平面，行宽 {rows} 字节，{surface}")
    }
}

/// 已加锁的 BGRA 像素缓冲 → `0x00RRGGBB`（逐像素打包进一份新内存）。
///
/// # Safety
/// `image` 是有效、已加锁的非平面像素缓冲。
unsafe fn read_bgra(image: CFTypeRef) -> Result<Output, String> {
    // SAFETY: 调用方保证 image 有效、已加锁。
    let (w, h, base, stride) = unsafe {
        (
            CVPixelBufferGetWidth(image),
            CVPixelBufferGetHeight(image),
            CVPixelBufferGetBaseAddress(image),
            CVPixelBufferGetBytesPerRow(image),
        )
    };
    let mut pixels = Vec::with_capacity(w * h);
    if !base.is_null() && stride >= w * 4 {
        for y in 0..h {
            // SAFETY: 缓冲有 h 行、每行 stride 字节；每行只读 4×宽 个字节，不超过行宽。
            let row = unsafe { std::slice::from_raw_parts(base.add(y * stride), w * 4) };
            pixels.extend(row.chunks_exact(4).map(|p| match p {
                [b, g, r, _] => (u32::from(*r) << 16) | (u32::from(*g) << 8) | u32::from(*b),
                _ => 0,
            }));
        }
    }
    if pixels.len() == w * h {
        Ok(Output::Rgb((w, h, pixels)))
    } else {
        Err("解出的画面格式不对".into())
    }
}

/// 已加锁的像素缓冲的第 `index` 个平面：整块内存（行宽 × 行数）和行宽。
///
/// # Safety
/// `image` 是有效、已加锁的平面像素缓冲，`index` 小于平面数；返回的切片只能在解锁前用。
unsafe fn plane<'a>(image: CFTypeRef, index: usize) -> Result<(&'a [u8], usize), String> {
    // SAFETY: 调用方保证 image 有效、已加锁、平面号有效；切片正好是这个平面的内存。
    unsafe {
        let base = CVPixelBufferGetBaseAddressOfPlane(image, index);
        let pitch = CVPixelBufferGetBytesPerRowOfPlane(image, index);
        let rows = CVPixelBufferGetHeightOfPlane(image, index);
        let len = pitch
            .checked_mul(rows)
            .ok_or_else(|| format!("第 {index} 个平面大小溢出"))?;
        if base.is_null() {
            return Err(format!("取不到第 {index} 个平面的地址"));
        }
        Ok((std::slice::from_raw_parts(base, len), pitch))
    }
}

/// 已加锁的 NV12 像素缓冲 → [`Nv12`]：两个平面按行拷一次（去掉行尾对齐），不转颜色。
///
/// # Safety
/// `image` 是有效、已加锁的两平面像素缓冲。
unsafe fn read_nv12(image: CFTypeRef, pool: Option<&mut Nv12Pool>) -> Result<Output, String> {
    // SAFETY: 调用方保证 image 有效、已加锁。
    let (w, h, planes) = unsafe {
        (
            CVPixelBufferGetWidth(image),
            CVPixelBufferGetHeight(image),
            CVPixelBufferGetPlaneCount(image),
        )
    };
    if planes != 2 {
        return Err(format!("NV12 应当有 2 个平面，解出的有 {planes} 个"));
    }
    let (Ok(width), Ok(height)) = (u16::try_from(w), u16::try_from(h)) else {
        return Err(format!("解出的画面太大（{w}×{h}）"));
    };
    // SAFETY: 平面数是 2，平面号 0、1 有效；切片在本函数返回前（解锁前）用完。
    let ((y, y_pitch), (uv, uv_pitch)) = unsafe { (plane(image, 0)?, plane(image, 1)?) };
    match pool {
        Some(pool) => pool.copy((width, height), (y, y_pitch), (uv, uv_pitch)),
        None => Nv12::from_planes(width, height, y, y_pitch, uv, uv_pitch).map(Arc::new),
    }
    .map(Output::Nv12)
    .map_err(|e| format!("解出的 NV12 用不了：{e}"))
}

/// 解码输出回调：锁住解出的像素缓冲，按格式拷出来（BGRA → `0x00RRGGBB`，或 NV12 两个平面），
/// 记下锁和拷各用了多久、跑在哪个线程上。
unsafe extern "C" fn on_decoded(
    refcon: *mut c_void,
    _frame: *mut c_void,
    status: OSStatus,
    _flags: u32,
    image: CFTypeRef,
    _pts: CMTime,
    _dur: CMTime,
) {
    // SAFETY: refcon 是解码器里 Box<Slot> 的地址，解码器活着时一直有效。
    let slot = unsafe { &*refcon.cast::<Slot>() };
    let Ok(mut s) = slot.lock() else {
        return;
    };
    s.thread = Some(std::thread::current().id());
    if status != 0 || image.is_null() {
        s.result = Some(Err(format!("解码失败（OSStatus {status}）")));
        return;
    }
    if s.describe {
        s.describe = false;
        // SAFETY: image 在回调期间有效。
        s.described = Some(unsafe { describe_buffer(image) });
    }
    if let (Some((size, started)), Some(enabled)) = (s.wanted, s.direct.as_ref()) {
        // SAFETY: 在系统回调返回前持有这一个 CVPixelBuffer。
        if let Some(surface) = unsafe { Surface::retain(image, size, enabled, started) } {
            s.result = Some(Ok(Output::Surface(Arc::new(surface))));
            return;
        }
    }
    let started = std::time::Instant::now();
    // SAFETY: image 在回调期间有效；只读加锁，读完就解锁。
    if unsafe { CVPixelBufferLockBaseAddress(image, LOCK_READ_ONLY) } != 0 {
        s.result = Some(Err("锁不住解出的画面".into()));
        return;
    }
    let locked = std::time::Instant::now();
    // SAFETY: 已加锁；按实际的像素格式读，读的范围不超过各平面的 行宽×行数。
    let result = unsafe {
        match CVPixelBufferGetPixelFormatType(image) {
            PIXEL_NV12 => read_nv12(image, s.pool.as_mut()),
            PIXEL_BGRA => read_bgra(image),
            other => Err(format!("解出的画面格式不对（{}）", fourcc(other))),
        }
    };
    // SAFETY: 和上面的加锁配对。
    let _ = unsafe { CVPixelBufferUnlockBaseAddress(image, LOCK_READ_ONLY) };
    s.lock_us = micros(locked.duration_since(started));
    s.copy_us = micros(locked.elapsed());
    s.result = Some(result);
}

/// 本线程用过的 CPU 时间（微秒）；取不到时为 0。
fn thread_cpu_us() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: 输出参数指向局部变量。
    if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } != 0 {
        return 0;
    }
    let sec = u64::try_from(ts.tv_sec).unwrap_or(0);
    let nsec = u64::try_from(ts.tv_nsec).unwrap_or(0);
    sec.saturating_mul(1_000_000).saturating_add(nsec / 1000)
}

/// 整个进程到现在的用量：CPU 时间（用户 + 内核，微秒）、缺页次数（不需要读盘的）。
#[derive(Clone, Copy)]
struct Usage {
    cpu_us: u64,
    faults: u64,
}

fn process_usage() -> Option<Usage> {
    let mut ru = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: 输出参数指向本地缓冲。
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, ru.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: getrusage 成功时填好了它（而且一开始就清零了）。
    let ru = unsafe { ru.assume_init() };
    let us = |t: libc::timeval| {
        u64::try_from(t.tv_sec)
            .unwrap_or(0)
            .saturating_mul(1_000_000)
            .saturating_add(u64::try_from(t.tv_usec).unwrap_or(0))
    };
    Some(Usage {
        cpu_us: us(ru.ru_utime).saturating_add(us(ru.ru_stime)),
        faults: u64::try_from(ru.ru_minflt).unwrap_or(0),
    })
}

/// 进程的内存占用（活动监视器里的“内存”，`phys_footprint`，MB）。
fn footprint_mb() -> Option<u64> {
    let pid = i32::try_from(std::process::id()).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: 缓冲是 rusage_info_v2 大小，和 RUSAGE_INFO_V2 对应。
    let rc = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast::<libc::rusage_info_t>(),
        )
    };
    if rc != 0 {
        return None;
    }
    // SAFETY: 成功时已填好（而且一开始就清零了）。
    Some(unsafe { info.assume_init() }.ri_phys_footprint >> 20)
}

/// 系统内存压力（`kern.memorystatus_vm_pressure_level`：1 正常、2 警告、4 严重）。
fn memory_pressure() -> &'static str {
    let mut level: libc::c_int = 0;
    let mut len = size_of::<libc::c_int>();
    // SAFETY: 名字以 0 结尾；输出缓冲是一个 int，长度写在 len 里；不写入新值。
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            std::ptr::from_mut(&mut level).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    match (rc, level) {
        (0, 1) => "正常",
        (0, 2) => "警告",
        (0, 4) => "严重",
        (_, _) => "查不到",
    }
}

/// 一段时间里某个耗时（微秒）的总和、最大值、次数。
#[derive(Default, Clone, Copy)]
struct Span {
    sum: u64,
    max: u64,
    n: u64,
}

impl Span {
    fn add(&mut self, us: u64) {
        self.sum = self.sum.saturating_add(us);
        self.max = self.max.max(us);
        self.n = self.n.saturating_add(1);
    }

    fn avg(&self) -> u64 {
        self.sum.checked_div(self.n).unwrap_or(0)
    }

    /// “平均/最长”，毫秒一位小数。
    fn ms(&self) -> String {
        format!("{}/{}", tenth(self.avg()), tenth(self.max))
    }
}

/// 解码分段统计：每 [`STATS_EVERY`] 写一行，分清 VideoToolbox 自己（硬件解码、转格式、等待）、
/// 锁缓冲（读回）、拷像素各用多久，解码线程是在算还是在等（CPU 时间对墙上时间），
/// 以及整个进程每帧摸了多少新内存（缺页）、别的线程占多少 CPU。
struct DecodeStats {
    surfaces: u64,
    over_16_ms: u64,
    since: std::time::Instant,
    /// `VTDecompressionSessionDecodeFrame` 整个调用（同步：含输出回调）。
    call: Span,
    /// 同一段时间里解码线程自己用的 CPU。
    call_cpu: Span,
    lock: Span,
    copy: Span,
    /// 回调不在解码线程上的次数（那样解码线程的 CPU 时间不含回调里的拷贝）。
    elsewhere: u64,
    usage: Option<Usage>,
}

impl DecodeStats {
    fn new() -> Self {
        Self {
            since: std::time::Instant::now(),
            surfaces: 0,
            over_16_ms: 0,
            call: Span::default(),
            call_cpu: Span::default(),
            lock: Span::default(),
            copy: Span::default(),
            elsewhere: 0,
            usage: process_usage(),
        }
    }

    fn add(&mut self, call_us: u64, cpu_us: u64, lock_us: u64, copy_us: u64, same_thread: bool) {
        self.over_16_ms += u64::from(call_us > 16_000);
        self.call.add(call_us);
        self.call_cpu.add(cpu_us);
        self.lock.add(lock_us);
        self.copy.add(copy_us);
        if !same_thread {
            self.elsewhere = self.elsewhere.saturating_add(1);
        }
    }

    /// 到时间了就交出一行日志并重新开始。
    fn take_line(&mut self) -> Option<String> {
        let wall = self.since.elapsed();
        if wall < STATS_EVERY || self.call.n == 0 {
            return None;
        }
        let frames = self.call.n;
        let (faults, cpu) = if let (Some(a), Some(b)) = (self.usage, process_usage()) {
            (
                (b.faults.saturating_sub(a.faults) / frames).to_string(),
                format!(
                    "{}%",
                    b.cpu_us.saturating_sub(a.cpu_us).saturating_mul(100) / micros(wall).max(1)
                ),
            )
        } else {
            ("?".to_owned(), "?".to_owned())
        };
        let own = self
            .call
            .avg()
            .saturating_sub(self.lock.avg())
            .saturating_sub(self.copy.avg());
        let line = format!(
            "VideoToolbox 解码分段（近 {:.1} s，{frames} 帧，平均/最长 ms）：DecodeFrame 整个调用 {}（解码线程 CPU {}），\
             其中回调里锁缓冲 {}、拷出像素 {}，余下（硬件解码、系统转格式、等待）平均 {}；回调不在解码线程上 {} 次；\
             直接交出表面 {} 帧，DecodeFrame 超过 16 ms 共 {} 帧；整个进程：缺页 {faults} 次/帧、CPU {cpu}、内存占用 {} MB；系统内存压力 {}",
            wall.as_secs_f64(),
            self.call.ms(),
            self.call_cpu.ms(),
            self.lock.ms(),
            self.copy.ms(),
            tenth(own),
            self.elsewhere,
            self.surfaces,
            self.over_16_ms,
            footprint_mb().map_or_else(|| "?".to_owned(), |m| m.to_string()),
            memory_pressure(),
        );
        *self = Self::new();
        Some(line)
    }
}

/// 默认要解码器原样交 NV12（见 [`VtDecoder::with_output`]）；`PEERDESK_VT_NV12=0` 退回让系统转 BGRA。
///
/// 2026-11-29 产品负责人的 Intel Mac 实测（硬件解码都是“是”，2240×1400，同一台 Windows 被控）：
/// BGRA 解码每帧 22–40 ms，NV12 6.8 ms；“收到→解码完”从 31–58 ms 降到 10 ms，操作响应中位从 213–393 ms 降到 131 ms，
/// 颜色正常。所以改成默认。
fn wants_nv12(value: Option<&std::ffi::OsStr>) -> bool {
    !value.is_some_and(|v| v == "0")
}

/// 一个硬件解码会话。
pub struct VtDecoder {
    session: CFTypeRef,
    desc: CFTypeRef,
    params: (Vec<u8>, Vec<u8>),
    slot: Box<Slot>,
    /// 要解码器原样交 NV12（IOSurface 缓冲），不让 VideoToolbox 转 BGRA。
    nv12: bool,
    stats: DecodeStats,
}

impl std::fmt::Debug for VtDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VtDecoder")
            .field("open", &!self.session.is_null())
            .field("nv12", &self.nv12)
            .finish_non_exhaustive()
    }
}

// SAFETY: 同编码器，只在解码线程上使用。
unsafe impl Send for VtDecoder {}

impl VtDecoder {
    /// 新解码器；收到第一个关键帧时才建会话。输出格式看 `PEERDESK_VT_NV12`（默认 NV12，设成 0 时 BGRA）。
    #[must_use]
    pub fn new() -> Self {
        Self::with_output(wants_nv12(std::env::var_os("PEERDESK_VT_NV12").as_deref()))
    }

    #[cfg(feature = "soft")]
    pub(super) fn for_display() -> Self {
        let mut decoder = Self::new();
        if decoder.nv12
            && std::env::var_os("PEERDESK_VT_IOSURFACE").as_deref()
                != Some(std::ffi::OsStr::new("0"))
        {
            if let Ok(slot) = decoder.slot.get_mut() {
                slot.direct = Some(Arc::new(AtomicBool::new(true)));
            }
        }
        decoder
    }

    /// 指定输出：`nv12` 为真时要解码器原样的 NV12（`420v`，IOSurface 缓冲：解码器自己的缓冲直接交出来，
    /// 只拷一次、不转颜色，界面在显卡上转；Chromium、WebRTC、FFmpeg 都这样要），否则让 VideoToolbox 转成 BGRA
    /// （苹果 WWDC14 513：要解码器不原生输出的格式，系统要多拷一遍、转一遍）。
    #[must_use]
    pub fn with_output(nv12: bool) -> Self {
        Self {
            session: std::ptr::null(),
            desc: std::ptr::null(),
            params: (Vec::new(), Vec::new()),
            slot: Box::new(Mutex::new(DecodeSlot {
                pool: Nv12Pool::configured(std::env::var_os("PEERDESK_VT_NV12_POOL").as_deref()),
                ..DecodeSlot::default()
            })),
            nv12,
            stats: DecodeStats::new(),
        }
    }

    /// 交的是 NV12（[`Self::decode_nv12`]）。
    #[must_use]
    pub const fn gives_nv12(&self) -> bool {
        self.nv12
    }

    fn close(&mut self) {
        // SAFETY: 由本结构持有；释放后置空，不会重复释放。
        unsafe {
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session);
            }
            if !self.desc.is_null() {
                CFRelease(self.desc);
            }
        }
        self.session = std::ptr::null();
        self.desc = std::ptr::null();
    }

    /// 会话实际用的是不是硬件解码器（`kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder`；
    /// 按名字查，和 Chromium 的 `vt_video_decode_accelerator_mac.cc` 一样）。
    fn hardware_label(&self) -> String {
        let key = cf_string(c"UsingHardwareAcceleratedVideoDecoder");
        let mut value: CFTypeRef = std::ptr::null();
        // SAFETY: 会话、键有效；输出参数指向局部变量，拿到的是 +1 引用，交给 Owned 释放。
        let status = unsafe {
            VTSessionCopyProperty(
                self.session,
                key.0,
                std::ptr::null(),
                std::ptr::from_mut(&mut value).cast(),
            )
        };
        let value = Owned(value);
        // SAFETY: 系统常量。CFBoolean 只有这两个实例，比较指针即可。
        let (yes, no) = unsafe { (kCFBooleanTrue, kCFBooleanFalse) };
        if status != 0 {
            format!("查不到（OSStatus {status}）")
        } else if value.0 == yes {
            "是".to_owned()
        } else if value.0 == no {
            "否（软件解码）".to_owned()
        } else {
            "查不到（不是布尔值）".to_owned()
        }
    }

    fn open(&mut self, sps: &[u8], pps: &[u8]) -> Result<(), String> {
        self.close();
        let pointers = [sps.as_ptr(), pps.as_ptr()];
        let sizes = [sps.len(), pps.len()];
        let mut desc: CFTypeRef = std::ptr::null();
        // SAFETY: 两个参数集在调用期间有效；输出参数指向成员。
        check(
            unsafe {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    std::ptr::null(),
                    2,
                    pointers.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut desc,
                )
            },
            "建格式描述",
        )?;
        self.desc = desc;
        let pixel = if self.nv12 { PIXEL_NV12 } else { PIXEL_BGRA };
        let format = number_i32(i32::from_be_bytes(pixel.to_be_bytes()));
        // 空字典：IOSurface 用默认设置（苹果文档 kCVPixelBufferIOSurfacePropertiesKey）
        let surface = dict(&[]);
        // SAFETY: 键是系统常量。
        let (format_key, surface_key) = unsafe {
            (
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferIOSurfacePropertiesKey,
            )
        };
        let attrs = if self.nv12 {
            dict(&[(format_key, format.0), (surface_key, surface.0)])
        } else {
            dict1(format_key, format.0)
        };
        let record = DecompressionCallbackRecord {
            callback: Some(on_decoded),
            refcon: std::ptr::from_ref::<Slot>(&self.slot).cast_mut().cast(),
        };
        // 明确要硬件解码器（`kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder`，按名字建键，
        // 和 hardware_label 一样）。Chrome 不分机型都设 YES（`media/gpu/mac/video_toolbox_decompression_session_manager.mm`
        // 209–218；Apple 芯片上还设“必须硬件”，Intel 上允许退回软件）。不设时系统不保证用硬件：用户的 Intel Mac
        // 解 2240×1400 一帧 38–55 ms（2026-11-29）。这里也只“要”不“必须”：没有硬件解码器时照样能解，日志里写着是不是硬件。
        // SAFETY: 系统常量。
        let yes = unsafe { kCFBooleanTrue };
        let enable = cf_string(c"EnableHardwareAcceleratedVideoDecoder");
        let spec = dict1(enable.0, yes);
        let mut session: CFTypeRef = std::ptr::null();
        let started = std::time::Instant::now();
        // SAFETY: 格式描述、解码器要求、属性字典、回调记录在调用期间有效；refcon 指向 Box 里的槽。
        check(
            unsafe {
                VTDecompressionSessionCreate(
                    std::ptr::null(),
                    self.desc,
                    spec.0,
                    attrs.0,
                    &record,
                    &mut session,
                )
            },
            "创建硬件解码会话",
        )?;
        let create_us = micros(started.elapsed());
        self.session = session;
        self.params = (sps.to_vec(), pps.to_vec());
        if let Ok(mut s) = self.slot.lock() {
            s.describe = true;
        }
        log::info!(
            "VideoToolbox 解码会话：建会话 {} ms，硬件解码：{}，要的输出 {}",
            tenth(create_us),
            self.hardware_label(),
            if self.nv12 {
                "NV12（420v，IOSurface，界面在显卡上转颜色）"
            } else {
                "BGRA（系统转颜色，CPU 打包成 RGB）"
            }
        );
        Ok(())
    }

    /// 解一帧 Annex B 码流，交出 RGB。还没收到关键帧时返回 `Ok(None)`。
    /// 设成出 NV12 时在 CPU 上转颜色（只给体检、测试用；界面用 [`Self::decode_nv12`]）。
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Picture>, String> {
        Ok(self.run(data, None)?.and_then(|out| match out {
            Output::Surface(_) => None,
            Output::Rgb(picture) => Some(picture),
            Output::Nv12(nv12) => {
                let (w, h) = (usize::from(nv12.width()), usize::from(nv12.height()));
                let (y, uv) = nv12.planes();
                let mut rgb = Vec::new();
                crate::color::nv12_to_rgb(y, uv, w, w, h, &mut rgb);
                Some((w, h, rgb))
            }
        }))
    }

    /// 解一帧，交出解码器原样的 NV12（只拷贝一次，不转颜色）。设成出 BGRA 时返回错误。
    pub fn decode_nv12(&mut self, data: &[u8]) -> Result<Option<Nv12>, String> {
        let frame = self.decode_nv12_shared(data)?;
        // 仅独占接口交出所有权。显示走共享接口，保留池中引用。
        if let Ok(mut s) = self.slot.lock() {
            if let Some(pool) = s.pool.as_mut() {
                *pool = Nv12Pool::default();
            }
        }
        Ok(frame.map(Arc::unwrap_or_clone))
    }

    pub fn decode_nv12_shared(&mut self, data: &[u8]) -> Result<Option<Arc<Nv12>>, String> {
        match self.run(data, None)? {
            None => Ok(None),
            Some(Output::Nv12(nv12)) => Ok(Some(nv12)),
            Some(Output::Surface(_)) => Err("内存解码不应交出表面".into()),
            Some(Output::Rgb(_)) => Err("解码器设成了出 BGRA，不出 NV12".into()),
        }
    }

    #[cfg(feature = "soft")]
    pub(super) fn display_picture(
        &mut self,
        data: &[u8],
        size: (u16, u16),
    ) -> Result<Option<peerdesk_core::frame::Picture>, String> {
        use peerdesk_core::frame::Picture as Display;
        match self.run(data, Some(size))? {
            None => Ok(None),
            Some(Output::Surface(image)) => Ok(Some(Display::Gpu(image))),
            Some(Output::Nv12(pixels)) => Ok(Some(Display::Nv12(pixels))),
            Some(Output::Rgb(_)) => Err("解码器设成了出 BGRA，不出 NV12".into()),
        }
    }

    /// 同步解码。只有显示接口提供要求的尺寸，其他接口始终获得内存画面。
    fn run(&mut self, data: &[u8], wanted: Option<(u16, u16)>) -> Result<Option<Output>, String> {
        let (avcc, sps, pps) = annexb::to_avcc(data);
        if let (Some(sps), Some(pps)) = (sps, pps) {
            if self.session.is_null()
                || (sps.as_slice(), pps.as_slice())
                    != (self.params.0.as_slice(), self.params.1.as_slice())
            {
                self.open(&sps, &pps)?;
            }
        }
        if self.session.is_null() || avcc.is_empty() {
            return Ok(None);
        }
        let mut block: CFTypeRef = std::ptr::null();
        // SAFETY: 块缓冲直接引用 avcc（kCFAllocatorNull：不复制、不释放），同步解码期间 avcc 一直有效。
        check(
            unsafe {
                CMBlockBufferCreateWithMemoryBlock(
                    std::ptr::null(),
                    avcc.as_ptr().cast_mut().cast(),
                    avcc.len(),
                    kCFAllocatorNull,
                    std::ptr::null(),
                    0,
                    avcc.len(),
                    0,
                    &mut block,
                )
            },
            "建数据块",
        )?;
        let block = Owned(block);
        let mut sample: CFTypeRef = std::ptr::null();
        let size = avcc.len();
        // SAFETY: 数据块、格式描述有效；大小数组在调用期间有效。
        check(
            unsafe {
                CMSampleBufferCreateReady(
                    std::ptr::null(),
                    block.0,
                    self.desc,
                    1,
                    0,
                    std::ptr::null(),
                    1,
                    &size,
                    &mut sample,
                )
            },
            "建样本",
        )?;
        let sample = Owned(sample);
        if let Ok(mut s) = self.slot.lock() {
            s.result = None;
            s.wanted = wanted.map(|size| (size, std::time::Instant::now()));
            s.thread = None;
            s.lock_us = 0;
            s.copy_us = 0;
        }
        let mut info = 0u32;
        let (started, cpu) = (std::time::Instant::now(), thread_cpu_us());
        // SAFETY: 会话、样本有效；flags = 0 表示同步解码，返回前输出回调已执行。
        check(
            unsafe {
                VTDecompressionSessionDecodeFrame(
                    self.session,
                    sample.0,
                    0,
                    std::ptr::null_mut(),
                    &mut info,
                )
            },
            "解码",
        )?;
        let call_us = micros(started.elapsed());
        let call_cpu = thread_cpu_us().saturating_sub(cpu);
        drop(sample);
        let (result, lock_us, copy_us, thread, described) = match self.slot.lock() {
            Ok(mut s) => (
                s.result.take(),
                s.lock_us,
                s.copy_us,
                s.thread,
                s.described.take(),
            ),
            Err(_) => (None, 0, 0, None, None),
        };
        if let Some(d) = described {
            log::info!("VideoToolbox 解码输出：{d}");
        }
        if result.is_some() {
            self.stats.surfaces += u64::from(matches!(result, Some(Ok(Output::Surface(_)))));
            let same_thread = thread == Some(std::thread::current().id());
            self.stats
                .add(call_us, call_cpu, lock_us, copy_us, same_thread);
        }
        if let Some(line) = self.stats.take_line() {
            log::info!("{line}");
        }
        result.transpose()
    }
}

impl Default for VtDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VtDecoder {
    fn drop(&mut self) {
        self.close();
    }
}
