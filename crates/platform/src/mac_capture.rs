//! macOS 有两套采集：ScreenCaptureKit（12.3 起，依赖系统的 replayd 服务）和旧的 CGDisplayStream
//! （WindowServer 直接给画面）。这里决定用哪套、出错时怎么说，不碰系统接口，各平台都能测。
//!
//! 实机问题（2027-01-01，老的 Intel MacBook Pro）：权限都开了，仍然“5 秒内没有采集到第一帧画面”。
//! 原来只有 ScreenCaptureKit 一条路，里外两层都等 5 秒，里层“哪一步没回应”的原因总被外层盖掉，
//! 日志里也没有。现在每一步都写日志，不出画面就换 CGDisplayStream，两套都不行时把两个原因一起报出来。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::PlatformError;

/// 一套采集启动之后最多等多久第一帧（桌面静止时两套都会先给一帧）。
pub(crate) const FIRST_SAMPLE: Duration = Duration::from_secs(2);

/// 本次运行里 ScreenCaptureKit 出不了画面：之后直接用 CGDisplayStream，不再每次连接都白等几秒。
#[cfg(target_os = "macos")]
static USE_LEGACY: AtomicBool = AtomicBool::new(false);

/// 先开 `modern`，启动失败或者一直没有第一帧就换 `legacy`。`first` 等第一帧，到了返回 `true`。
#[cfg(target_os = "macos")]
pub(crate) fn open<G>(
    modern: impl FnOnce() -> Result<G, PlatformError>,
    legacy: impl FnOnce() -> Result<G, PlatformError>,
    first: impl Fn(&mut G, Duration) -> Result<bool, PlatformError>,
) -> Result<G, PlatformError> {
    open_with(&USE_LEGACY, modern, legacy, first)
}

fn open_with<G>(
    use_legacy: &AtomicBool,
    modern: impl FnOnce() -> Result<G, PlatformError>,
    legacy: impl FnOnce() -> Result<G, PlatformError>,
    first: impl Fn(&mut G, Duration) -> Result<bool, PlatformError>,
) -> Result<G, PlatformError> {
    // 每试一套写一行：哪套、停在哪一步、系统给的错误、用了多久
    let ready = |api: &str, open: &mut dyn FnMut() -> Result<G, PlatformError>| {
        let started = Instant::now();
        let (step, result) = match open() {
            Err(e) => ("start", Err(e.to_string())),
            Ok(mut grabber) => (
                "first_frame",
                match first(&mut grabber, FIRST_SAMPLE) {
                    Ok(true) => Ok(grabber),
                    Ok(false) => Err(format!(
                        "启动成功，但 {} 秒内没有给出画面",
                        FIRST_SAMPLE.as_secs()
                    )),
                    Err(e) => Err(e.to_string()),
                },
            ),
        };
        peerdesk_net::conn!(
            "capture_try",
            "api={api} ok={} step={step} took_ms={} why={}",
            u8::from(result.is_ok()),
            started.elapsed().as_millis(),
            result.as_ref().err().map_or_else(
                || "none".to_owned(),
                |why| peerdesk_net::connlog::quote(why)
            )
        );
        result
    };
    let (mut modern, mut legacy) = (Some(modern), Some(legacy));
    let gone = || Err(PlatformError::Os("已经试过".into()));
    let modern = if use_legacy.load(Ordering::Relaxed) {
        Err("这次运行里已经确认不可用".to_owned())
    } else {
        ready("screencapturekit", &mut || {
            modern.take().map_or_else(gone, |open| open())
        })
    };
    let why = match modern {
        Ok(grabber) => return Ok(grabber),
        Err(why) => why,
    };
    log::warn!("屏幕采集：ScreenCaptureKit 用不了（{why}），改用 CGDisplayStream");
    let legacy = ready("cgdisplaystream", &mut || {
        legacy.take().map_or_else(gone, |open| open())
    });
    match legacy {
        Ok(grabber) => {
            use_legacy.store(true, Ordering::Relaxed);
            log::info!("屏幕采集：CGDisplayStream 已出画面");
            Ok(grabber)
        }
        Err(other) => {
            log::warn!("屏幕采集：CGDisplayStream 也用不了（{other}）");
            // 两套都不行可能只是暂时的（例如屏幕睡着了）：下次仍从头试
            use_legacy.store(false, Ordering::Relaxed);
            Err(PlatformError::Os(format!(
                "权限已经打开，但系统没有交出画面。ScreenCaptureKit：{why}；CGDisplayStream：{other}"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::unreachable)]
    use super::*;

    /// 假读取器：名字，给不给第一帧。
    type Fake = (&'static str, bool);
    fn first(g: &mut Fake, _: Duration) -> Result<bool, PlatformError> {
        Ok(g.1)
    }

    #[test]
    fn the_modern_backend_is_used_when_it_delivers() {
        let flag = AtomicBool::new(false);
        let g = open_with(&flag, || Ok(("sck", true)), || unreachable!(), first).unwrap();
        assert_eq!(g.0, "sck");
        assert!(!flag.load(Ordering::Relaxed));
    }

    #[test]
    fn a_silent_or_hanging_modern_backend_falls_back_and_is_remembered() {
        for modern in [
            Ok(("sck", false)),
            Err(PlatformError::Timeout("列出屏幕没有回应".into())),
        ] {
            let flag = AtomicBool::new(false);
            let g = open_with(&flag, || modern, || Ok(("cg", true)), first).unwrap();
            assert_eq!(g.0, "cg");
            // 下一次连接不再等 ScreenCaptureKit
            let g = open_with(&flag, || unreachable!(), || Ok(("cg", true)), first).unwrap();
            assert_eq!(g.0, "cg");
        }
    }

    #[test]
    fn both_failing_names_both_reasons_and_does_not_blame_permissions() {
        let flag = AtomicBool::new(true);
        let e = open_with(
            &flag,
            || Ok(("sck", true)),
            || Err(PlatformError::Os("创建失败".into())),
            first,
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("CGDisplayStream：") && e.contains("创建失败"),
            "{e}"
        );
        assert!(e.contains("权限已经打开"), "{e}");
        assert!(!flag.load(Ordering::Relaxed), "下次从头再试");
        let e = open_with(&flag, || Ok(("sck", false)), || Ok(("cg", false)), first)
            .unwrap_err()
            .to_string();
        assert_eq!(e.matches("没有给出画面").count(), 2, "{e}");
    }
}
