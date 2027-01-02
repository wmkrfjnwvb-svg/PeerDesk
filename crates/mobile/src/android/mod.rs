//! Android 的系统接口胶水：MediaCodec 解码到 Surface（`codec.rs`）、给 Kotlin 调的 JNI 函数（`bridge.rs`）。
//! 只在 Android 上编译；系统解码器的封装在 `rawcodec.rs`，`unsafe` 只在它和 `bridge.rs` 里，每处写 SAFETY。逻辑都在平台无关的部分，这里只是接线。

mod bridge;
mod codec;
mod rawcodec;

/// 系统的单调时钟（`CLOCK_MONOTONIC`），和 `SystemClock.uptimeMillis`、上屏回调的时间是同一个钟。
fn monotonic() -> std::time::Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    std::time::Duration::new(
        u64::try_from(now.tv_sec).unwrap_or(0),
        u32::try_from(now.tv_nsec).unwrap_or(0),
    )
}
