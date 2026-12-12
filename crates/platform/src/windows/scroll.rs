//! Windows 实验入口。只向原前台文档控件发送一条定向滚轮消息，不走系统全局输入或无人值守桌面。
use peerdesk_net::scroll::{screen_digest, Approval, Step, LIFETIME};
use std::mem::size_of;
use std::time::Instant;
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TokenUIAccess, TOKEN_QUERY};
use windows::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSActive, WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx,
    WTSINFOEXW, WTS_SESSIONSTATE_UNLOCK,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
    DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetProcessTimes, OpenProcess,
    OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    AreDpiAwarenessContextsEqual, GetThreadDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, IsWindowEnabled, LASTINPUTINFO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetCursorInfo, GetForegroundWindow, GetGUIThreadInfo,
    GetSystemMetrics, GetWindowDisplayAffinity, GetWindowThreadProcessId, IsWindowVisible,
    SendMessageTimeoutW, WindowFromPoint, CURSORINFO, CURSOR_SHOWING, GA_ROOTOWNER, GUITHREADINFO,
    GUI_INMENUMODE, GUI_INMOVESIZE, GUI_POPUPMENUMODE, GUI_SYSTEMMENUMODE, SMTO_ABORTIFHUNG,
    SMTO_BLOCK, SMTO_ERRORONEXIT, SM_CMONITORS, SM_REMOTESESSION, WM_MOUSEWHEEL,
};

use crate::scroll::{document, wheel, LocalApproval};

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: 仅持有 OpenProcess 和 OpenProcessToken 成功返回的自有句柄，各关闭一次。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn ordinary(process: HANDLE) -> Option<()> {
    let mut token = HANDLE::default();
    // SAFETY: 进程句柄有效，输出指向可写句柄；只请求查询权限。
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let token = Owned(token);
    for kind in [TokenElevation, TokenUIAccess] {
        let (mut flag, mut used) = (0u32, 0u32);
        // SAFETY: TOKEN_ELEVATION 和 TokenUIAccess 都返回一个 DWORD。
        unsafe { GetTokenInformation(token.0, kind, Some((&raw mut flag).cast()), 4, &mut used) }
            .ok()?;
        if used != 4 || flag != 0 {
            return None;
        }
    }
    Some(())
}

fn named_default(desk: HDESK) -> Option<()> {
    let mut name = [0u16; 32];
    // SAFETY: 句柄为借用，缓冲区字节数为 32 个 UTF-16 单元。
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desk.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            64,
            None,
        )
    }
    .ok()?;
    name.into_iter()
        .take_while(|c| *c != 0)
        .eq("Default".encode_utf16())
        .then_some(())
}

fn console() -> Option<u32> {
    let id = crate::winsession::active_console_session()?;
    let (mut current, mut raw, mut len) = (0, PWSTR::null(), 0);
    // SAFETY: 所有输出均指向有效的局部变量；成功取得的桌面和 WTS 结果在下方各释放一次。
    unsafe {
        ProcessIdToSessionId(GetCurrentProcessId(), &mut current).ok()?;
        if id == 0
            || current != id
            || GetSystemMetrics(SM_REMOTESESSION) != 0
            || GetSystemMetrics(SM_CMONITORS) != 1
            || !AreDpiAwarenessContextsEqual(
                GetThreadDpiAwarenessContext(),
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
            .as_bool()
        {
            return None;
        }
        ordinary(GetCurrentProcess())?;
        named_default(GetThreadDesktop(GetCurrentThreadId()).ok()?)?;
        let input = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS).ok()?;
        let ok = named_default(input);
        CloseDesktop(input).ok()?;
        ok?;
        WTSQuerySessionInformationW(None, id, WTSSessionInfoEx, &mut raw, &mut len).ok()?;
    }
    if raw.is_null() {
        return None;
    }
    // SAFETY: 只读取长度足够的 WTSINFOEXW，按 Level 选择联合体成员，拷贝后释放。
    unsafe {
        let data = (usize::try_from(len).ok() >= Some(size_of::<WTSINFOEXW>()))
            .then(|| raw.0.cast::<WTSINFOEXW>().read_unaligned());
        WTSFreeMemory(raw.0.cast());
        let data = data?;
        if data.Level != 1 {
            return None;
        }
        let s = data.Data.WTSInfoExLevel1;
        (s.SessionId == id
            && s.SessionState == WTSActive
            && u32::try_from(s.SessionFlags).ok() == Some(WTS_SESSIONSTATE_UNLOCK))
        .then_some(id)
    }
}

fn class(hwnd: HWND) -> Option<String> {
    let mut name = [0u16; 128];
    // SAFETY: 绑定根据切片长度传入可写字符数。
    let len = usize::try_from(unsafe { GetClassNameW(hwnd, &mut name) }).ok()?;
    String::from_utf16(name.get(..len)?).ok()
}

fn application(pid: u32, root: HWND, child: HWND) -> Option<FILETIME> {
    let mut path = [0u16; 1024];
    let mut len = u32::try_from(path.len()).ok()?;
    let mut created = FILETIME::default();
    // SAFETY: 仅查询指定进程；句柄由 Owned 关闭，时间和名称缓冲区都是独立的局部变量。
    unsafe {
        let process = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        ordinary(process.0)?;
        QueryFullProcessImageNameW(
            process.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
        let (mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(process.0, &mut created, &mut exit, &mut kernel, &mut user).ok()?;
    }
    let path = String::from_utf16(path.get(..usize::try_from(len).ok()?)?).ok()?;
    let app = path.rsplit('\\').next()?;
    document(app, &class(root)?, &class(child)?).then_some(created)
}

#[derive(PartialEq)]
struct Target {
    root: HWND,
    child: HWND,
    created: FILETIME,
    thread: u32,
    session: u32,
    point: (u16, u16),
    input: u32,
}

fn target(step: Step, pid: u32) -> Option<Target> {
    let session = console()?;
    let mut cursor = CURSORINFO {
        cbSize: u32::try_from(size_of::<CURSORINFO>()).ok()?,
        ..Default::default()
    };
    let mut gui = GUITHREADINFO {
        cbSize: u32::try_from(size_of::<GUITHREADINFO>()).ok()?,
        ..Default::default()
    };
    let mut last = LASTINPUTINFO {
        cbSize: u32::try_from(size_of::<LASTINPUTINFO>()).ok()?,
        ..Default::default()
    };
    // SAFETY: 系统返回的窗口句柄仅借用；结构大小、输出缓冲区和所有权由本函数保证。
    unsafe {
        GetCursorInfo(&mut cursor).ok()?;
        let p = cursor.ptScreenPos;
        let point = (u16::try_from(p.x).ok()?, u16::try_from(p.y).ok()?);
        if cursor.flags != CURSOR_SHOWING
            || !step.contains(point)
            || !GetLastInputInfo(&mut last).as_bool()
        {
            return None;
        }
        let root = GetForegroundWindow();
        let child = WindowFromPoint(p);
        if root.is_invalid()
            || child.is_invalid()
            || root == child
            || GetAncestor(child, GA_ROOTOWNER) != root
        {
            return None;
        }
        let mut affinity = 0;
        GetWindowDisplayAffinity(root, &mut affinity).ok()?;
        if affinity != 0 {
            return None;
        }
        let mut thread = 0;
        for hwnd in [root, child] {
            let mut owner = 0;
            thread = GetWindowThreadProcessId(hwnd, Some(&mut owner));
            if thread == 0
                || owner != pid
                || !IsWindowVisible(hwnd).as_bool()
                || !IsWindowEnabled(hwnd).as_bool()
            {
                return None;
            }
        }
        GetGUIThreadInfo(thread, &mut gui).ok()?;
        if gui.hwndActive != root
            || gui.hwndFocus != child
            || !gui.hwndCapture.is_invalid()
            || (gui.flags
                & (GUI_INMENUMODE | GUI_INMOVESIZE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE))
                .0
                != 0
        {
            return None;
        }
        // 左右中键、侧键、Shift、Ctrl、Alt、两侧 Windows 键。
        if [1, 2, 4, 5, 6, 16, 17, 18, 91, 92]
            .into_iter()
            .any(|key| GetAsyncKeyState(key) < 0)
        {
            return None;
        }
        let created = application(pid, root, child)?;
        Some(Target {
            root,
            child,
            created,
            thread,
            session,
            point,
            input: last.dwTime,
        })
    }
}

fn observe(step: Step, pid: u32) -> Option<(Target, String, u64, [u8; 32])> {
    let displays = super::displays().ok()?;
    let [d] = displays.as_slice() else {
        return None;
    };
    let (w, h) = step.size();
    if !d.primary || d.x != 0 || d.y != 0 || d.width != u32::from(w) || d.height != u32::from(h) {
        return None;
    }
    let before = target(step, pid)?;
    let image = super::capture_gdi(
        RECT {
            left: 0,
            top: 0,
            right: i32::from(w),
            bottom: i32::from(h),
        },
        None,
    )
    .ok()?;
    let digest = screen_digest(&image)?;
    (target(step, pid)? == before).then(|| (before, d.name.clone(), d.scale.to_bits(), digest))
}

pub(crate) fn approve(step: Step, pid: u32) -> Option<LocalApproval> {
    let started = Instant::now();
    let initial = observe(step, pid)?;
    let digest = initial.3;
    let act = move || {
        if observe(step, pid).as_ref() != Some(&initial) || started.elapsed() >= LIFETIME {
            return false;
        }
        let (delta, point) = wheel(step.direction(), initial.0.point);
        let (Ok(w), Ok(l)) = (usize::try_from(delta), isize::try_from(point)) else {
            return false;
        };
        // SAFETY: 定向发到再次确认的原文档子窗口；参数仅含一格和正坐标，不传指针、不模拟点击。
        unsafe {
            SendMessageTimeoutW(
                initial.0.child,
                WM_MOUSEWHEEL,
                WPARAM(w),
                LPARAM(l),
                SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT,
                250,
                None,
            )
            .0 != 0
        }
    };
    Some(Approval::new(step, digest, Box::new(act)))
}
