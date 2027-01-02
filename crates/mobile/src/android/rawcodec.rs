//! 系统解码器 `AMediaCodec` 的最小封装，只有 [`super::codec`] 用到的几个动作。
//!
//! 为什么不用 `ndk` 的 `MediaCodec`：要知道一帧什么时候真的上屏，得注册 `AMediaCodec_setOnFrameRenderedCallback`，
//! 它要原始指针，`ndk` 0.9 没有包装这个函数，也不给指针。调用的顺序和参数与 `ndk` 的封装一致。
//!
//! 上屏回调是 Android 13（API 33）才有的，应用最低支持 API 29，所以运行时到 `libmediandk.so` 里找，
//! 找不到就没有上屏时间，其他照常。
#![allow(unsafe_code)]

use std::ffi::{c_void, CString};
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

use ndk::media::media_format::MediaFormat;
use ndk::native_window::NativeWindow;
use ndk_sys as ffi;

use crate::backend::OpenError;
use crate::pump::SystemCodec;
use crate::timing::PhoneTimer;

/// 上屏回调：解码器、`userdata`、帧的时间戳（微秒）、上屏的时间（`CLOCK_MONOTONIC` 纳秒）。
type OnRendered = unsafe extern "C" fn(*mut ffi::AMediaCodec, *mut c_void, i64, i64);
/// `AMediaCodec_setOnFrameRenderedCallback`。
type SetOnRendered = unsafe extern "C" fn(
    *mut ffi::AMediaCodec,
    Option<OnRendered>,
    *mut c_void,
) -> ffi::media_status_t;

/// 系统的返回码换成结果。
fn check(status: ffi::media_status_t, what: &str) -> Result<(), String> {
    if status == ffi::media_status_t::AMEDIA_OK {
        Ok(())
    } else {
        Err(format!("{what}：{status:?}"))
    }
}

fn wait_us(wait: Duration) -> i64 {
    i64::try_from(wait.as_micros()).unwrap_or(i64::MAX)
}

/// 取缓冲的返回值：不小于 0 是缓冲的编号，否则是状态码。
fn index(result: isize) -> Result<usize, isize> {
    usize::try_from(result).map_err(|_| result)
}

const fn code(c: i32) -> isize {
    // `AMEDIACODEC_INFO_*` 是 -1、-2、-3
    c as isize
}

/// 一个打开了的系统解码器，画面直接画到界面的 Surface。丢弃时停掉并释放。
pub struct RawCodec {
    ptr: NonNull<ffi::AMediaCodec>,
    /// 上屏回调的 `userdata`（`Box<PhoneTimer>`）。解码器删掉以后才能放。
    rendered: *mut PhoneTimer,
}

// SAFETY: `AMediaCodec` 没有线程亲和性要求；它整个归一个解码器所有、只在解码线程上用，从创建它的线程移交过去是安全的。
// `rendered` 指向的 `PhoneTimer` 是 Send + Sync 的。不实现 Sync：从不跨线程共享。
unsafe impl Send for RawCodec {}

impl RawCodec {
    /// 按名字创建，按 `format` 配置、画到 `window`，并启动。上屏的时间记进 `timer`。
    ///
    /// # Errors
    /// 系统没有这个解码器，或者不接受这些设置。
    pub fn open(
        name: &str,
        format: &MediaFormat,
        window: &NativeWindow,
        timer: &PhoneTimer,
    ) -> Result<Self, OpenError> {
        let error = |stage| move |detail| OpenError { stage, detail };
        let c_name =
            CString::new(name).map_err(|_| error("create")("名字里有空字符".to_owned()))?;
        // SAFETY: `c_name` 是以空字符结尾的字符串，调用期间有效；返回的指针归我们，`drop` 里删。
        let ptr = unsafe { ffi::AMediaCodec_createCodecByName(c_name.as_ptr()) };
        let mut codec = Self {
            ptr: NonNull::new(ptr).ok_or_else(|| error("create")("系统没有给".to_owned()))?,
            rendered: ptr::null_mut(),
        };
        // SAFETY: 三个指针在调用期间都有效；系统自己增加 window 的引用计数；没有加密，传空；0 表示解码。
        let status = unsafe {
            ffi::AMediaCodec_configure(
                codec.ptr.as_ptr(),
                format.as_ptr(),
                window.ptr().as_ptr(),
                ptr::null_mut(),
                0,
            )
        };
        check(status, "configure").map_err(error("configure"))?;
        codec.watch_rendered(timer);
        // SAFETY: 指针有效，已经配置好。
        check(
            unsafe { ffi::AMediaCodec_start(codec.ptr.as_ptr()) },
            "start",
        )
        .map_err(error("start"))?;
        Ok(codec)
    }

    /// 让系统报告每一帧上屏的时间。老系统没有这个函数就不报。
    fn watch_rendered(&mut self, timer: &PhoneTimer) {
        let Some(set) = set_on_rendered() else {
            return;
        };
        let data = Box::into_raw(Box::new(timer.clone()));
        // SAFETY: `set` 是系统库里的这个函数（类型见 `SetOnRendered`）；`data` 活到解码器删掉之后（见 `drop`）。
        let status = unsafe { set(self.ptr.as_ptr(), Some(on_rendered), data.cast()) };
        // 没注册上也留着，和解码器一起放，不用分两种情况
        self.rendered = data;
        if let Err(why) = check(status, "上屏回调") {
            log::info!("视频解码：没有上屏时间（{why}）");
        }
    }
}

impl Drop for RawCodec {
    fn drop(&mut self) {
        // SAFETY: 指针有效，之后不再用；`AMediaCodec_delete` 停掉并等完它自己的回调线程，返回后不会再有上屏回调。
        unsafe {
            let _ = ffi::AMediaCodec_stop(self.ptr.as_ptr());
            let _ = ffi::AMediaCodec_delete(self.ptr.as_ptr());
        }
        if !self.rendered.is_null() {
            // SAFETY: 来自 `watch_rendered` 的 `Box::into_raw`，只放这一次；解码器已经删了，没有人再用。
            drop(unsafe { Box::from_raw(self.rendered) });
        }
    }
}

/// 系统在自己的线程上调：一帧上屏了。只记时间，不做别的。
unsafe extern "C" fn on_rendered(
    _codec: *mut ffi::AMediaCodec,
    data: *mut c_void,
    pts_us: i64,
    at_ns: i64,
) {
    // SAFETY: `data` 是 `watch_rendered` 给的 `PhoneTimer`，解码器删掉之前一直有效；只读地共用。
    let Some(timer) = (unsafe { data.cast::<PhoneTimer>().as_ref() }) else {
        return;
    };
    let now = Instant::now();
    let ago =
        super::monotonic().saturating_sub(Duration::from_nanos(u64::try_from(at_ns).unwrap_or(0)));
    timer.codec_rendered(
        u64::try_from(pts_us).unwrap_or(0),
        now.checked_sub(ago).unwrap_or(now),
    );
}

/// 在系统库里找注册上屏回调的函数。
fn set_on_rendered() -> Option<SetOnRendered> {
    // SAFETY: 两个字符串都以空字符结尾。这个库应用已经链接了，这里只是多拿一个引用，不关（进程结束前一直要用）。
    let found = unsafe {
        let lib = libc::dlopen(c"libmediandk.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return None;
        }
        libc::dlsym(lib, c"AMediaCodec_setOnFrameRenderedCallback".as_ptr())
    };
    if found.is_null() {
        return None;
    }
    // SAFETY: 这个名字的函数签名由 NDK 的 `NdkMediaCodec.h` 固定，和 `SetOnRendered` 一致。
    Some(unsafe { std::mem::transmute::<*mut c_void, SetOnRendered>(found) })
}

impl SystemCodec for RawCodec {
    fn submit(&mut self, data: &[u8], pts_us: u64, wait: Duration) -> Result<bool, String> {
        // SAFETY: 指针有效，解码器在运行。
        let got = unsafe { ffi::AMediaCodec_dequeueInputBuffer(self.ptr.as_ptr(), wait_us(wait)) };
        let slot = match index(got) {
            Ok(slot) => slot,
            Err(e) if e == code(ffi::AMEDIACODEC_INFO_TRY_AGAIN_LATER) => return Ok(false),
            Err(e) => return Err(format!("取输入缓冲失败：{e}")),
        };
        let mut size = 0;
        // SAFETY: `slot` 刚从系统取得，归我们用到交回为止；`size` 是有效的输出参数。
        let dst = unsafe { ffi::AMediaCodec_getInputBuffer(self.ptr.as_ptr(), slot, &mut size) };
        if dst.is_null() || size < data.len() {
            return Err(format!("一帧 {} 字节，输入缓冲只有 {size}", data.len()));
        }
        // SAFETY: `dst` 有 `size` 字节可写，不小于 `data.len()`；它是系统的缓冲，和 `data` 不重叠。
        unsafe { ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len()) };
        // SAFETY: 缓冲编号有效，内容的长度不超过它的大小。
        let status = unsafe {
            ffi::AMediaCodec_queueInputBuffer(self.ptr.as_ptr(), slot, 0, data.len(), pts_us, 0)
        };
        check(status, "送进解码器失败")?;
        Ok(true)
    }

    fn show_next(&mut self, wait: Duration) -> Result<Option<u64>, String> {
        loop {
            let mut info = ffi::AMediaCodecBufferInfo {
                offset: 0,
                size: 0,
                presentationTimeUs: 0,
                flags: 0,
            };
            // SAFETY: 指针有效，解码器在运行；`info` 是有效的输出参数。
            let got = unsafe {
                ffi::AMediaCodec_dequeueOutputBuffer(self.ptr.as_ptr(), &mut info, wait_us(wait))
            };
            match index(got) {
                Ok(slot) => {
                    // SAFETY: `slot` 刚从系统取得，交回以后不再用；`true` 表示画到 Surface。
                    let status = unsafe {
                        ffi::AMediaCodec_releaseOutputBuffer(self.ptr.as_ptr(), slot, true)
                    };
                    check(status, "画到屏幕失败")?;
                    return Ok(Some(u64::try_from(info.presentationTimeUs).unwrap_or(0)));
                }
                Err(e) if e == code(ffi::AMEDIACODEC_INFO_TRY_AGAIN_LATER) => return Ok(None),
                // 输出格式或缓冲换了：不影响画到 Surface，接着取
                Err(e)
                    if e == code(ffi::AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED)
                        || e == code(ffi::AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED) => {}
                Err(e) => return Err(format!("取解码结果失败：{e}")),
            }
        }
    }
}
