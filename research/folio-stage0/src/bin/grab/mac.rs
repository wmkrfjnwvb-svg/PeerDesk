//! macOS 后端：ScreenCaptureKit，像素格式 32BGRA，按显示器的像素尺寸输出（不缩放），不画光标。
//!
//! 结构照抄产品的 crates/platform/src/macos.rs（流的回调对象、异步调用的等待、帧状态；那部分改编自
//! Airhand，MIT 许可，见仓库根目录的 THIRD_PARTY_NOTICES.md）。和产品不同的只有一处：产品让系统直接输出
//! 420v（色度减半，给视频编码器），这里要无损，取 BGRA。色彩空间和产品一样标成 sRGB。

use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_core_foundation::{CFArray, CFDictionary, CFRetained};
use objc2_core_graphics::{
    kCGColorSpaceSRGB, kCGDisplayShowDuplicateLowResolutionModes, CGBeginDisplayConfiguration,
    CGCompleteDisplayConfiguration, CGConfigureDisplayWithDisplayMode, CGConfigureOption,
    CGDirectDisplayID, CGDisplayBounds, CGDisplayConfigRef, CGDisplayCopyAllDisplayModes,
    CGDisplayCopyDisplayMode, CGDisplayMode, CGError, CGMainDisplayID,
    CGPreflightScreenCaptureAccess,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    kCVPixelFormatType_32BGRA, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString,
};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamOutput, SCStreamOutputType,
};

use crate::Backend;

const SCK_TIMEOUT: Duration = Duration::from_secs(5);

fn error_code(e: &NSError) -> String {
    format!("{} {}（{}）", e.domain(), e.code(), e.localizedDescription())
}

/// 把不是 `Send` 的对象交给另一个线程（只在交接时用，之后只有一个线程访问）。
struct Handoff<T>(T);

// SAFETY: 只用于把 SCShareableContent 从回调队列交给等待它的线程，交接后只有接收方访问。
unsafe impl<T> Send for Handoff<T> {}

/// 回调线程和录制线程之间共享的：最新一帧的像素（bgr0）、它是第几帧、流被系统停止的原因。
#[derive(Default)]
struct Latest {
    pixels: Vec<u8>,
    seq: u64,
    /// 收到但没法用的样本（格式或尺寸不对）的说明，只留最后一条。
    bad: Option<String>,
    stopped: Option<String>,
}

type OnSample = Box<dyn Fn(&CMSampleBuffer, SCStreamOutputType) + Send + Sync>;
type OnStop = Box<dyn Fn(String) + Send + Sync>;

struct Handlers {
    on_sample: OnSample,
    on_stop: OnStop,
}

define_class!(
    // SAFETY: NSObject 没有特殊的子类化要求；本类没有实现 Drop，实例变量随对象正常释放。
    #[unsafe(super(NSObject))]
    #[name = "FolioGrabStreamOutput"]
    #[ivars = Handlers]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            (self.ivars().on_sample)(sample, kind);
        }
    }

    unsafe impl SCStreamDelegate for StreamOutput {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop(&self, _stream: &SCStream, error: &NSError) {
            (self.ivars().on_stop)(error_code(error));
        }
    }
);

impl StreamOutput {
    fn new(handlers: Handlers) -> Retained<Self> {
        let this = Self::alloc().set_ivars(handlers);
        // SAFETY: 调用父类 NSObject 的 init，返回初始化好的对象。
        unsafe { msg_send![super(this), init] }
    }
}

/// ScreenCaptureKit 里与某个显示器编号对应的对象。
fn shareable_display(id: CGDirectDisplayID) -> Result<Retained<SCDisplay>, String> {
    let (tx, rx) = mpsc::channel::<Result<Handoff<Retained<SCShareableContent>>, String>>();
    let block = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: 系统传来的指针要么为空，要么指向有效对象；retain 一份交给等待的线程。
            let result = match unsafe { Retained::retain(content) } {
                Some(c) => Ok(Handoff(c)),
                // SAFETY: 同上，`error` 为空或指向有效的 NSError。
                None => {
                    Err(unsafe { error.as_ref() }.map_or_else(|| "未知错误".into(), error_code))
                }
            };
            let _ = tx.send(result);
        },
    );
    // SAFETY: 完成回调是一个有效的 block，系统在任意队列上调用它一次。
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            false, true, &block,
        );
    }
    let content = rx
        .recv_timeout(SCK_TIMEOUT)
        .map_err(|_| "ScreenCaptureKit 没有及时响应".to_owned())?
        .map_err(|e| format!("列不出可以采集的屏幕（SCShareableContent：{e}）"))?
        .0;
    // SAFETY: `content` 是有效的 SCShareableContent。
    let list = unsafe { content.displays() };
    (0..list.count())
        .map(|i| list.objectAtIndex(i))
        // SAFETY: `d` 是有效的 SCDisplay。
        .find(|d| unsafe { d.displayID() } == id)
        .ok_or_else(|| format!("ScreenCaptureKit 不认识显示器 {id}"))
}

/// 调用一个带完成回调的异步方法并等待结果。
fn wait_completion(
    call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<Option<String>>();
    let block = RcBlock::new(move |e: *mut NSError| {
        // SAFETY: `e` 为空或指向有效的 NSError。
        let _ = tx.send(unsafe { e.as_ref() }.map(error_code));
    });
    call(&block);
    match rx.recv_timeout(SCK_TIMEOUT) {
        Ok(None) => Ok(()),
        Ok(Some(e)) => Err(e),
        Err(_) => Err("超时".into()),
    }
}

/// 画面样本的状态：只有 `Complete` 的样本带着新画面，`Idle` 表示画面没有变化。
fn frame_status(sample: &CMSampleBuffer) -> Option<isize> {
    // SAFETY: 读取样本的附加信息，不创建新的。
    let array = unsafe { sample.sample_attachments_array(false) }?;
    // SAFETY: CFArray 与 NSArray、CFDictionary 与 NSDictionary 是“免费桥接”的同一种对象，
    // 这里的数组元素是以字符串为键的字典；引用借自 `array`，在它被释放之前用完。
    let array: &NSArray<NSDictionary<NSString, NSNumber>> =
        unsafe { &*CFRetained::as_ptr(&array).as_ptr().cast() };
    if array.count() == 0 {
        return None;
    }
    let info = array.objectAtIndex(0);
    // SAFETY: 系统定义的常量字符串。
    let key: &NSString = unsafe { objc2_screen_capture_kit::SCStreamFrameInfoStatus };
    info.objectForKey(key).map(|n| n.integerValue())
}

/// 把样本里的 BGRA 像素拷成紧排的 bgr0。尺寸或格式和预期不符时返回原因。
fn copy_pixels(sample: &CMSampleBuffer, w: usize, h: usize, out: &mut Vec<u8>) -> Result<(), String> {
    // SAFETY: `sample` 在回调期间有效。
    let image = unsafe { sample.image_buffer() }.ok_or("画面样本里没有图像")?;
    let format = CVPixelBufferGetPixelFormatType(&image);
    if format != kCVPixelFormatType_32BGRA {
        return Err(format!("交来的像素格式不是 BGRA（是 0x{format:08x}）"));
    }
    let (gw, gh) = (CVPixelBufferGetWidth(&image), CVPixelBufferGetHeight(&image));
    if (gw, gh) != (w, h) {
        return Err(format!("交来的画面是 {gw}×{gh}，应当是 {w}×{h}"));
    }
    let ro = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: 锁住像素缓冲区以便读取，下面一定解锁。
    if unsafe { CVPixelBufferLockBaseAddress(&image, ro) } != 0 {
        return Err("无法锁定画面缓冲区".into());
    }
    let base = CVPixelBufferGetBaseAddress(&image).cast::<u8>();
    let stride = CVPixelBufferGetBytesPerRow(&image);
    let ok = !base.is_null() && stride >= w * 4;
    if ok {
        // SAFETY: 锁定期间 `base` 指向 行宽 × 行数 字节的可读内存。
        let bytes = unsafe { std::slice::from_raw_parts(base, stride * h) };
        out.clear();
        out.reserve(w * h * 4);
        for row in bytes.chunks(stride).take(h) {
            out.extend_from_slice(row.get(..w * 4).unwrap_or_default());
        }
        for p in out.chunks_exact_mut(4) {
            p[3] = 0;
        }
    }
    // SAFETY: 与上面成功的加锁配对。
    unsafe { CVPixelBufferUnlockBaseAddress(&image, ro) };
    if ok {
        Ok(())
    } else {
        Err("画面缓冲区的行宽不对".into())
    }
}

struct Sck {
    stream: Retained<SCStream>,
    // 流只弱引用回调对象，需要自己持有；队列同理。
    _output: Retained<StreamOutput>,
    _queue: DispatchRetained<DispatchQueue>,
    latest: Arc<Mutex<Latest>>,
    seen: u64,
    size: (u32, u32),
    points: (f64, f64),
}

/// 主显示器当前模式的像素尺寸，和它的大小（点）。
fn main_display() -> Result<(CGDirectDisplayID, (u32, u32), (f64, f64)), String> {
    let id = CGMainDisplayID();
    let mode = CGDisplayCopyDisplayMode(id).ok_or("读不到主显示器的显示模式")?;
    let (pw, ph) = (
        CGDisplayMode::pixel_width(Some(&mode)),
        CGDisplayMode::pixel_height(Some(&mode)),
    );
    let b = CGDisplayBounds(id);
    let size = (
        u32::try_from(pw).map_err(|_| "显示器宽度不对")?,
        u32::try_from(ph).map_err(|_| "显示器高度不对")?,
    );
    if size.0 == 0 || size.1 == 0 {
        return Err("显示器尺寸是 0".into());
    }
    Ok((id, size, (b.size.width, b.size.height)))
}

pub fn open() -> Result<Box<dyn Backend>, String> {
    if !CGPreflightScreenCaptureAccess() {
        return Err("没有“屏幕录制”权限（CGPreflightScreenCaptureAccess 返回否）".into());
    }
    let (id, size, points) = main_display()?;
    let target = shareable_display(id)?;
    let (w, h) = (size.0 as usize, size.1 as usize);
    // SAFETY: 新建并填写一个采集配置，所有参数都在系统允许的范围内；键是系统常量。
    let config = unsafe {
        let c = SCStreamConfiguration::new();
        c.setWidth(w);
        c.setHeight(h);
        c.setPixelFormat(kCVPixelFormatType_32BGRA);
        c.setColorSpaceName(kCGColorSpaceSRGB);
        c.setShowsCursor(false);
        // 让系统最快每 1/60 秒交一帧；录制按自己的节拍（30 fps）取最新的。
        c.setMinimumFrameInterval(CMTime::new(1, 60));
        c.setQueueDepth(3);
        c
    };
    let latest = Arc::new(Mutex::new(Latest::default()));
    let (rx, stop) = (Arc::clone(&latest), Arc::clone(&latest));
    let scratch = Mutex::new(Vec::new());
    let output = StreamOutput::new(Handlers {
        on_sample: Box::new(move |sample, kind| {
            if kind != SCStreamOutputType::Screen
                || frame_status(sample) != Some(SCFrameStatus::Complete.0)
            {
                return;
            }
            let mut buf = scratch.lock().unwrap_or_else(PoisonError::into_inner);
            let result = copy_pixels(sample, w, h, &mut buf);
            let mut st = rx.lock().unwrap_or_else(PoisonError::into_inner);
            match result {
                Ok(()) => {
                    std::mem::swap(&mut st.pixels, &mut buf);
                    st.seq += 1;
                }
                Err(why) => st.bad = Some(why),
            }
        }),
        on_stop: Box::new(move |why| {
            stop.lock().unwrap_or_else(PoisonError::into_inner).stopped = Some(why);
        }),
    });
    let queue = DispatchQueue::new("com.peerdesk.folio-grab", None);
    // SAFETY: 用整个显示器（不排除任何窗口）、上面的配置和回调对象创建采集流。
    let stream = unsafe {
        let filter = SCContentFilter::initWithDisplay_excludingWindows(
            SCContentFilter::alloc(),
            &target,
            &NSArray::new(),
        );
        SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            &filter,
            &config,
            Some(ProtocolObject::from_ref(&*output)),
        )
    };
    // SAFETY: 回调对象和队列都由 Sck 持有，生命周期不短于流。
    unsafe {
        stream.addStreamOutput_type_sampleHandlerQueue_error(
            ProtocolObject::from_ref(&*output),
            SCStreamOutputType::Screen,
            Some(&queue),
        )
    }
    .map_err(|e| format!("SCStream addStreamOutput 失败：{}", error_code(&e)))?;
    // SAFETY: 完成回调是有效的 block。
    wait_completion(|done| unsafe { stream.startCaptureWithCompletionHandler(Some(done)) })
        .map_err(|e| format!("无法开始 ScreenCaptureKit 采集：{e}"))?;
    Ok(Box::new(Sck {
        stream,
        _output: output,
        _queue: queue,
        latest,
        seen: 0,
        size,
        points,
    }))
}

impl Drop for Sck {
    fn drop(&mut self) {
        let stream = &self.stream;
        // SAFETY: 完成回调是有效的 block。停止失败也没有别的办法，只能放弃。
        let _ =
            wait_completion(|done| unsafe { stream.stopCaptureWithCompletionHandler(Some(done)) });
    }
}

impl Backend for Sck {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn poll(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        let mut st = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(why) = st.stopped.take() {
            return Err(format!("系统停止了屏幕采集：{why}"));
        }
        if let Some(why) = st.bad.take() {
            return Err(why);
        }
        if st.seq == self.seen {
            return Ok(false);
        }
        self.seen = st.seq;
        out.clear();
        out.extend_from_slice(&st.pixels);
        Ok(true)
    }

    fn describe(&self) -> String {
        format!(
            "ScreenCaptureKit，32BGRA，显示器 {}×{} 像素（{}×{} 点，缩放 {:.2}），sRGB，不画光标",
            self.size.0,
            self.size.1,
            self.points.0,
            self.points.1,
            f64::from(self.size.0) / self.points.0.max(1.0)
        )
    }
}

// ───────────────────────────── 显示模式 ─────────────────────────────

/// 一个显示模式：大小（点）、像素、刷新率。HiDPI 模式的像素是点的两倍。
struct Mode {
    mode: CFRetained<CGDisplayMode>,
    points: (usize, usize),
    pixels: (usize, usize),
    hz: f64,
}

impl Mode {
    fn hidpi(&self) -> bool {
        self.pixels.0 == self.points.0 * 2 && self.pixels.1 == self.points.1 * 2
    }
}

/// 主显示器的全部显示模式，包括系统默认不列出来的 HiDPI 模式。
fn modes(id: CGDirectDisplayID) -> Vec<Mode> {
    // SAFETY: 系统定义的常量字符串；CFString 与 NSString 免费桥接。
    let key: &NSString =
        unsafe { &*std::ptr::from_ref(kCGDisplayShowDuplicateLowResolutionModes).cast() };
    let options = NSDictionary::from_slices(&[key], &[&*NSNumber::new_bool(true)]);
    // SAFETY: NSDictionary 与 CFDictionary 免费桥接；引用借自 `options`，调用期间有效。
    let options: &CFDictionary = unsafe { &*Retained::as_ptr(&options).cast() };
    // SAFETY: `options` 是有效的字典，键是系统认识的选项。
    let Some(list) = (unsafe { CGDisplayCopyAllDisplayModes(id, Some(options)) }) else {
        return Vec::new();
    };
    // SAFETY: 这个数组的元素都是 CGDisplayMode（苹果文档）。
    let list: &CFArray<CGDisplayMode> = unsafe { list.cast_unchecked() };
    (0..list.len())
        .filter_map(|i| list.get(i))
        .filter(|m| CGDisplayMode::is_usable_for_desktop_gui(Some(m)))
        .map(|m| Mode {
            points: (
                CGDisplayMode::width(Some(&m)),
                CGDisplayMode::height(Some(&m)),
            ),
            pixels: (
                CGDisplayMode::pixel_width(Some(&m)),
                CGDisplayMode::pixel_height(Some(&m)),
            ),
            hz: CGDisplayMode::refresh_rate(Some(&m)),
            mode: m,
        })
        .collect()
}

pub fn env() -> Result<(), String> {
    println!("屏幕录制权限：{}", if CGPreflightScreenCaptureAccess() { "有" } else { "没有" });
    let (id, size, points) = main_display()?;
    println!(
        "显示器 {id}：{}x{} 像素，{}x{} 点，缩放 {:.2}",
        size.0,
        size.1,
        points.0,
        points.1,
        f64::from(size.0) / points.0.max(1.0)
    );
    for m in modes(id) {
        println!(
            "  模式 {}x{} 点，{}x{} 像素，{:.0} Hz{}",
            m.points.0,
            m.points.1,
            m.pixels.0,
            m.pixels.1,
            m.hz,
            if m.hidpi() { "，HiDPI" } else { "" }
        );
    }
    Ok(())
}

/// 换显示模式。`1x`：像素等于点、不超过 1920×1200 的最大的一个；`2x`：HiDPI、像素不超过 3840×2400 的
/// 最大的一个。没有合适的模式时报错（调用方据此改用“模拟 2x”）。
fn setmode(which: &str) -> Result<(), String> {
    let (id, _, _) = main_display()?;
    let all = modes(id);
    let pick = match which {
        "1x" => all
            .iter()
            .filter(|m| m.pixels == m.points && m.pixels.0 <= 1920 && m.pixels.1 <= 1200)
            .max_by_key(|m| m.pixels.0 * m.pixels.1),
        "2x" => all
            .iter()
            .filter(|m| m.hidpi() && m.pixels.0 <= 3840 && m.pixels.1 <= 2400)
            .max_by_key(|m| m.pixels.0 * m.pixels.1),
        _ => return Err("setmode 的参数是 1x 或 2x".into()),
    };
    let m = pick.ok_or_else(|| format!("这台机器没有合适的 {which} 显示模式"))?;
    let mut config: CGDisplayConfigRef = std::ptr::null_mut();
    // SAFETY: 标准的三步：开始配置、指定模式、提交。`config` 由系统分配，提交后失效。
    // 用“永久”提交：只对本进程有效的模式在进程退出时会被系统恢复，后面的录制进程就看不到了。
    let err = unsafe {
        let mut e = CGBeginDisplayConfiguration(&mut config);
        if e == CGError::Success {
            e = CGConfigureDisplayWithDisplayMode(config, id, Some(&m.mode), None);
        }
        if e == CGError::Success {
            e = CGCompleteDisplayConfiguration(config, CGConfigureOption::Permanently);
        }
        e
    };
    if err != CGError::Success {
        return Err(format!("换显示模式失败：{err:?}"));
    }
    println!(
        "显示模式换成 {}x{} 点，{}x{} 像素",
        m.points.0, m.points.1, m.pixels.0, m.pixels.1
    );
    Ok(())
}

pub fn command(cmd: &str, args: &[String]) -> Result<(), String> {
    match cmd {
        "setmode" => setmode(args.first().map(String::as_str).unwrap_or("")),
        _ => Err(format!("未知命令或这个系统上没有：{cmd}")),
    }
}

