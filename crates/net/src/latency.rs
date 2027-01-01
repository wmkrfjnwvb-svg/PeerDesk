//! 低延迟路径的总开关。默认全开，只用环境变量关，各端只管自己这台机器。
//!
//! | 环境变量 | 关掉什么 |
//! |---|---|
//! | `PEERDESK_LOW_LATENCY=0` | 下面全部，连同 Windows 直显 |
//! | `PEERDESK_FOREGROUND=0` | 被控端前台调度，两端编解码线程提级，控制端提前回报关键帧 |
//! | `PEERDESK_SCK_BASELINE=1` | Mac 新采集和预建输入源 |
//! | `PEERDESK_VT_CALLBACK=0` | Mac 硬编回调唤醒 |
//! | `PEERDESK_VT_ZERO_DELAY=0` | Mac 硬编零积压请求 |
//! | `PEERDESK_D3D11_DIRECT=0` | Windows 控制端直显 |
//!
//! `PEERDESK_SHARP_START=0` 单独关清晰起步（它要两端都打开，不归总开关管）。
//!
//! 以前由界面的“低延迟测试”决定，没勾选时把 A 组发给被控端，两端都退回旧做法。旧控制端现在还会发 A，
//! 分不清是用户选的还是默认，所以新被控端只记下来，不照办。

use peerdesk_core::proto::Caps;

fn switch(value: Option<&str>, default: bool) -> bool {
    match value.map(str::trim) {
        Some("0") => false,
        Some("1") => true,
        Some(_) | None => default,
    }
}

fn read(name: &str, default: bool) -> bool {
    switch(std::env::var(name).ok().as_deref(), default)
}

/// 本机的低延迟路径整体开不开。
#[must_use]
pub fn enabled() -> bool {
    read("PEERDESK_LOW_LATENCY", true)
}

/// 前台调度：输入之后优先采集、编码和回报。
#[must_use]
pub fn foreground() -> bool {
    read("PEERDESK_FOREGROUND", enabled())
}

/// Mac 被控端：硬编成品一就绪就唤醒会话。
#[must_use]
pub fn vt_callback() -> bool {
    read("PEERDESK_VT_CALLBACK", enabled())
}

/// Mac 被控端：请求硬编不积压帧。系统不支持时沿用普通会话。
#[must_use]
pub fn vt_zero_delay() -> bool {
    read("PEERDESK_VT_ZERO_DELAY", enabled())
}

/// 本机声明的能力：清晰起步关掉时不声明，两端任一端关掉就照旧起步。
#[must_use]
pub(crate) fn advertise(caps: Caps) -> Caps {
    if read("PEERDESK_SHARP_START", true) {
        caps
    } else {
        Caps(caps.0 & !Caps::SHARP_START.0)
    }
}

/// 协商下来能不能清晰起步：结论要随到达报告的反馈带回，只有 H.264 分得出粗细。
#[must_use]
pub(crate) const fn sharp_start(caps: Caps) -> bool {
    caps.has(Caps::SHARP_START.with(Caps::TRANSPORT_CC).with(Caps::H264))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sharp_start_needs_both_ends_reports_and_h264() {
        assert!(sharp_start(Caps::ALL));
        for missing in [Caps::SHARP_START, Caps::TRANSPORT_CC, Caps::H264] {
            let old = Caps(Caps::ALL.0 & !missing.0);
            assert!(!sharp_start(Caps::ALL.common(old)));
        }
    }

    #[test]
    fn everything_is_on_until_an_environment_switch_says_otherwise() {
        assert!(switch(None, true), "产品默认开");
        assert!(!switch(Some("0"), true));
        assert!(!switch(Some(" 0 "), true));
        // 总开关关掉以后，单项还能各自打开做对照
        assert!(!switch(None, false));
        assert!(switch(Some("1"), false));
        assert!(switch(Some("x"), true), "写错了不改默认");
    }
}
