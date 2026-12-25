//! 设置当前专用媒体线程的调度级别。线程退出时系统回收设置。
//! 不用于共享执行器、音频、用户界面或网络任务。
#![allow(unsafe_code)]

/// 前台输入触发的采集和编解码使用同一等级，保留已有更高等级。
/// 返回值用于会话诊断。请求失败不影响解码和参考帧。
#[cfg(target_os = "macos")]
#[must_use]
pub fn foreground_worker() -> &'static str {
    use libc::qos_class_t::{
        QOS_CLASS_UNSPECIFIED, QOS_CLASS_USER_INITIATED, QOS_CLASS_USER_INTERACTIVE,
    };

    let mut current = QOS_CLASS_UNSPECIFIED;
    let mut relative = 0;
    // SAFETY: 查询当前存活线程，两个本地输出变量在调用期间可写。
    let rc = unsafe {
        libc::pthread_get_qos_class_np(libc::pthread_self(), &mut current, &mut relative)
    };
    if rc != 0 {
        return "query_failed";
    }
    if matches!(
        current,
        QOS_CLASS_USER_INTERACTIVE | QOS_CLASS_USER_INITIATED
    ) {
        return "inherited";
    }
    // SAFETY: 只影响当前专用线程，参数是系统支持的 QoS 和相对优先级。
    if unsafe { libc::pthread_set_qos_class_self_np(QOS_CLASS_USER_INITIATED, 0) } == 0 {
        "user_initiated"
    } else {
        "unchanged"
    }
}

/// 只提升默认优先级的专用前台编解码线程一级，不改变进程或其他线程。
#[cfg(windows)]
#[must_use]
pub fn foreground_worker() -> &'static str {
    use windows::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
        THREAD_PRIORITY_NORMAL,
    };
    // SAFETY: 当前线程的伪句柄只在本线程调用期间使用，无需释放。
    let thread = unsafe { GetCurrentThread() };
    // SAFETY: 线程仍存活。失败或级别非默认时均保留原设置。
    if unsafe { GetThreadPriority(thread) } != THREAD_PRIORITY_NORMAL.0 {
        return "unchanged";
    }
    // SAFETY: 只改当前专用线程，参数是标准的非实时级别。
    if unsafe { SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL) }.is_ok() {
        "above_normal"
    } else {
        "unchanged"
    }
}

/// 其余平台继续继承系统调度设置。
#[cfg(not(any(windows, target_os = "macos")))]
#[must_use]
pub fn foreground_worker() -> &'static str {
    "inherited"
}
