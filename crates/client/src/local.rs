//! 本机的画面来源和输入去向：图形界面作为被控端时从这里取。
//!
//! 用平台层的真实屏幕采集和键鼠注入。打不开（没有显示器、没有权限）就报错：
//! 没有权限就不提供远程，绝不拿演示画面顶替真实屏幕。
//! 测试构建里换成合成桌面和只记录的输入：单元测试不能去动开发者电脑的屏幕和键鼠。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use peerdesk_core::input::InputEvent;
use peerdesk_net::host::{InputSink, ScreenSource};
use peerdesk_platform::{CaptureOptions, PlatformError};

use crate::unattended::SasDetector;

type SessionDevices = (Box<dyn ScreenSource>, Box<dyn InputSink>);
type OpenScreen = fn(CaptureOptions) -> Result<Box<dyn ScreenSource>, PlatformError>;
type OpenInput = fn() -> Result<Box<dyn InputSink>, PlatformError>;

/// 系统的屏幕采集和键鼠注入；测试构建里换成合成桌面和只记录的输入。
const SYSTEM: (OpenScreen, OpenInput) = if cfg!(test) {
    (test_screen, test_input)
} else {
    (
        peerdesk_platform::open_screen,
        peerdesk_platform::open_input,
    )
};

fn test_screen(_: CaptureOptions) -> Result<Box<dyn ScreenSource>, PlatformError> {
    Ok(Box::new(peerdesk_net::demo::DemoDesktop::new(1280, 720, 1)))
}

/// 测试用：数据目录里有这个文件时，这个被控端的屏幕打不开（模拟锁屏）。按数据目录区分，
/// 并行的其他测试不受影响（原来用全局开关，其他测试的被控端也被当成锁屏）。
#[cfg(test)]
pub const TEST_LOCK_FILE: &str = "test-screen-locked";
/// 测试用：同上，模拟没有“屏幕录制”权限。
#[cfg(test)]
pub const TEST_DENIED_FILE: &str = "test-screen-denied";

/// 被控端用的屏幕：`data_dir` 是被控端的数据目录（测试用来模拟锁屏）。
pub fn local_screen_in(data_dir: &std::path::Path) -> Result<Box<dyn ScreenSource>, String> {
    opened_screen(open_screen_in(data_dir))
}

fn open_screen_in(data_dir: &std::path::Path) -> Result<Box<dyn ScreenSource>, PlatformError> {
    let started = std::time::Instant::now();
    let opened = try_screen_in(data_dir);
    log_capture(&opened, started.elapsed());
    opened
}

/// 连续失败时每 30 秒会再试一次：第 1、2、4、8……次才写，恢复时写一行。
fn log_capture(opened: &Result<Box<dyn ScreenSource>, PlatformError>, took: std::time::Duration) {
    static FAILED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let why = opened.as_ref().err().map(screen_error);
    let failed = if why.is_some() {
        FAILED.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        FAILED.swap(0, Ordering::Relaxed)
    };
    if why.is_none() || failed.is_power_of_two() {
        let kind = opened
            .as_ref()
            .err()
            .map(|e| match LocalProblem::of(e, String::new()) {
                LocalProblem::Denied(_) => "denied",
                LocalProblem::Failing(_) => "failing",
            });
        let perms = peerdesk_platform::check_permissions();
        peerdesk_net::conn!(
            "capture",
            "ok={} kind={} failed_tries={failed} took_ms={} perm_screen={} perm_input={} why={}",
            u8::from(why.is_none()),
            kind.unwrap_or("none"),
            took.as_millis(),
            u8::from(perms.screen_capture),
            u8::from(perms.input_injection),
            why.as_deref()
                .map_or_else(|| "none".to_owned(), peerdesk_net::connlog::quote)
        );
    }
    peerdesk_net::connlog::set_capture(why.map_or(Ok(()), Err));
}

fn try_screen_in(data_dir: &std::path::Path) -> Result<Box<dyn ScreenSource>, PlatformError> {
    #[cfg(test)]
    {
        if data_dir.join(TEST_LOCK_FILE).exists() {
            return Err(PlatformError::Os("屏幕已锁定（测试）".into()));
        }
        if data_dir.join(TEST_DENIED_FILE).exists() {
            return Err(PlatformError::Permission(
                "没有“屏幕录制”权限（测试）".into(),
            ));
        }
    }
    let _ = data_dir;
    (SYSTEM.0)(CaptureOptions::default())
}

fn test_input() -> Result<Box<dyn InputSink>, PlatformError> {
    Ok(Box::new(Discard))
}

/// 仅观看连接不打开系统输入设备，连测试记录器也不经过。
pub fn host_input(tap: Arc<Tap>, view_only: bool) -> Result<Box<dyn InputSink>, String> {
    if view_only {
        Ok(Box::new(Discard))
    } else {
        local_input(tap)
    }
}

/// 一次会话的屏幕和键鼠。采集快慢只由本机的开关决定（见 `peerdesk_net::latency`），不听控制端的选择：
/// 2027-01-01 实机七场桌面控制都因控制端没勾“低延迟测试”退到旧的采集基准（`sck_baseline=true`）。
pub(crate) fn session_devices(
    data_dir: &std::path::Path,
    tap: Arc<Tap>,
    view_only: bool,
) -> Result<SessionDevices, String> {
    Ok((local_screen_in(data_dir)?, host_input(tap, view_only)?))
}

/// 仅观看和测试共用的空输入设备。
struct Discard;

impl InputSink for Discard {
    fn inject(&mut self, _: &InputEvent) {}
}

/// 本机现在为什么不能被控制。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalProblem {
    /// 用户没有授权，或者这个系统、桌面环境不支持：不提供远程。
    Denied(String),
    /// 有权限，但系统这一刻没给画面、键鼠（锁屏、采集服务没回应……）：可能自己恢复。
    /// 照常登记，连接来了再打开一次，打不开就带着原因拒绝那一次。
    Failing(String),
}

impl LocalProblem {
    fn of(e: &PlatformError, text: String) -> Self {
        match e {
            PlatformError::Permission(_)
            | PlatformError::Unsupported(_)
            | PlatformError::NoDisplay { .. }
            | PlatformError::InvalidOptions(_) => Self::Denied(text),
            PlatformError::Os(_) | PlatformError::Lost(_) | PlatformError::Timeout(_) => {
                Self::Failing(text)
            }
        }
    }
}

/// 检查本机屏幕和键鼠能不能用（打开后马上关掉）。开启被控之前调用。
/// 屏幕按被控端的数据目录打开（测试用来模拟锁屏）。
pub fn check_local_in(data_dir: &std::path::Path, view_only: bool) -> Result<(), LocalProblem> {
    drop(open_screen_in(data_dir).map_err(|e| LocalProblem::of(&e, screen_error(&e)))?);
    if !view_only {
        drop((SYSTEM.1)().map_err(|e| LocalProblem::of(&e, input_error(&e)))?);
    }
    Ok(())
}

/// Windows 上锁屏、登录界面、管理员权限提示（安全桌面）时普通程序采集不到屏幕。
const LOCKED_HINT: &str = if cfg!(windows) {
    "。锁屏、登录界面或系统安全提示期间，屏幕共享可能暂时不可用。请在本机解锁或完成提示后重试。"
} else {
    ""
};

/// 本机屏幕的画面来源。打不开时返回给用户看的原因。
pub fn local_screen() -> Result<Box<dyn ScreenSource>, String> {
    opened_screen((SYSTEM.0)(CaptureOptions::default()))
}

fn opened_screen(
    opened: Result<Box<dyn ScreenSource>, PlatformError>,
) -> Result<Box<dyn ScreenSource>, String> {
    opened.map_err(|e| screen_error(&e))
}

fn screen_error(e: &PlatformError) -> String {
    format!("无法采集本机屏幕：{e}{LOCKED_HINT}")
}

fn input_error(e: &PlatformError) -> String {
    format!("无法控制本机键鼠：{e}")
}

/// 本机的输入注入：先交给 `tap` 记录（界面上显示收到了什么），再注入系统。
/// 打不开时返回给用户看的原因。
pub fn local_input(tap: Arc<Tap>) -> Result<Box<dyn InputSink>, String> {
    opened_input(tap, (SYSTEM.1)())
}

fn opened_input(
    tap: Arc<Tap>,
    opened: Result<Box<dyn InputSink>, PlatformError>,
) -> Result<Box<dyn InputSink>, String> {
    let sink = opened.map_err(|e| input_error(&e))?;
    Ok(Box::new(TapSink(tap, Some(sink), SasDetector::default())))
}

/// 记录收到的输入：数量和最后一个事件。被控端界面用它确认输入确实到了。
#[derive(Debug, Default)]
pub struct Tap {
    count: AtomicU64,
    last: Mutex<Option<InputEvent>>,
}

impl Tap {
    /// 记录一个事件。
    pub fn record(&self, event: &InputEvent) {
        self.count.fetch_add(1, Ordering::Relaxed);
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(event.clone());
    }

    /// 收到的事件数。
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    /// 最后一个事件。
    pub fn last(&self) -> Option<InputEvent> {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// 收到 Ctrl+Alt+Del 时调用（无人值守的代理用它请求服务代发；普通注入触发不了安全界面）。
type SasHook = Box<dyn Fn() + Send + Sync>;
static SAS_HOOK: Mutex<Option<SasHook>> = Mutex::new(None);

/// 设置收到 Ctrl+Alt+Del 时做什么。
pub fn set_sas_hook(hook: SasHook) {
    *SAS_HOOK.lock().unwrap_or_else(PoisonError::into_inner) = Some(hook);
}

struct TapSink(Arc<Tap>, Option<Box<dyn InputSink>>, SasDetector);

impl InputSink for TapSink {
    fn inject(&mut self, event: &InputEvent) {
        self.0.record(event);
        if let InputEvent::Key { code, down } = event {
            if self.2.key(*code, *down) {
                if let Some(hook) = SAS_HOOK
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                {
                    hook();
                }
            }
        }
        if let Some(system) = self.1.as_mut() {
            system.inject(event);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn opens_or_explains_why_not() {
        check_local_in(std::path::Path::new(""), false).unwrap();
        let mut screen = local_screen().unwrap();
        assert!(screen.frame().is_some());

        let tap = Arc::new(Tap::default());
        assert!(tap.last().is_none());
        let mut input = local_input(Arc::clone(&tap)).unwrap();
        input.inject(&InputEvent::ReleaseAll);
        input.inject(&InputEvent::Key {
            code: 4,
            down: true,
        });
        assert_eq!(tap.count(), 2);
        assert_eq!(
            tap.last(),
            Some(InputEvent::Key {
                code: 4,
                down: true
            })
        );

        // 打不开：报错，说明是哪一项，不拿演示画面顶替
        let denied = || PlatformError::Permission("屏幕录制".into());
        let err = opened_screen(Err(denied())).err().unwrap();
        assert!(
            err.contains("无法采集本机屏幕") && err.contains("屏幕录制"),
            "{err}"
        );
        let err = opened_input(Arc::clone(&tap), Err(denied())).err().unwrap();
        assert!(err.contains("无法控制本机键鼠"), "{err}");
    }
}

/// 本机的电脑名：握手时告诉控制端，界面上也显示，用户一眼认出是哪台电脑。
/// 取不到时为空（对方就只显示设备码）。
#[must_use]
pub fn device_name() -> String {
    peerdesk_core::proto::clip_name(system_name().trim())
}

/// Windows：计算机名。
#[cfg(windows)]
fn system_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// macOS：“系统设置 → 通用 → 关于本机”里的名称（例如“张三的 MacBook Pro”），
/// 比主机名（Zhangsans-MacBook-Pro.local）好认。
#[cfg(target_os = "macos")]
fn system_name() -> String {
    std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .unwrap_or_default()
}

/// Linux 等：主机名。
#[cfg(not(any(windows, target_os = "macos")))]
fn system_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .unwrap_or_default()
}

#[cfg(test)]
mod name_tests {
    #[test]
    fn this_computer_has_a_short_name() {
        let name = super::device_name();
        assert!(!name.is_empty() && name.len() <= peerdesk_core::proto::MAX_NAME_LEN);
        assert_eq!(name, name.trim());
    }
}
