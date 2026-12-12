//! 只处理桌面复制的 CPU 副本。独立内存 DC 上的 PaintDesktop 用作严格比对的参考。
//! Explorer 的窗口层次不是系统契约。只接受已知层次，无法确认图标已隐藏时拒绝。

mod mask;

use super::{
    displays, ensure_dpi_aware, gdi_image, open_dxgi, CaptureOptions, DisplayInfo, Screen, E,
};
use mask::{Mask, Rect};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GetClassNameW, GetShellWindow, GetSystemMetrics, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SystemParametersInfoW, SM_CMONITORS,
    SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

fn unsupported() -> E {
    E::Unsupported("仅支持单屏、已隐藏桌面图标且能核对可见壁纸的 Windows 桌面".into())
}

fn layout() -> Result<RECT, E> {
    // SAFETY: 只读主显示器尺寸，使用固定的系统指标编号。
    let (count, right, bottom) = unsafe {
        (
            GetSystemMetrics(SM_CMONITORS),
            GetSystemMetrics(SM_CXSCREEN),
            GetSystemMetrics(SM_CYSCREEN),
        )
    };
    if count != 1 || right <= 0 || bottom <= 0 || right.saturating_mul(bottom) > 4096 * 2160 {
        return Err(unsupported());
    }
    Ok(RECT {
        left: 0,
        top: 0,
        right,
        bottom,
    })
}

fn area(r: RECT) -> Rect {
    Rect {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

fn owner(hwnd: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: 句柄取自系统，只读所属进程号，失效时返回零。
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

fn has_class(hwnd: HWND, name: &str) -> bool {
    let mut buf = [0u16; 64];
    // SAFETY: 由绑定传入可写缓冲区的长度。
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    buf.get(..usize::try_from(n).unwrap_or_default())
        .is_some_and(|s| s.iter().copied().eq(name.encode_utf16()))
}

struct Layers {
    screen: RECT,
    shell: HWND,
    pid: u32,
    icons: Option<HWND>,
    protected: Vec<Rect>,
}

impl Layers {
    fn new(screen: RECT) -> Result<Self, E> {
        // SAFETY: 只查询本次桌面的外壳窗口。
        let shell = unsafe { GetShellWindow() };
        let pid = owner(shell);
        if pid == 0 || !has_class(shell, "Progman") {
            return Err(unsupported());
        }
        Ok(Self {
            screen,
            shell,
            pid,
            icons: None,
            protected: Vec::new(),
        })
    }

    fn record(&mut self, hwnd: HWND) -> bool {
        // SAFETY: 只读取当前枚举的顶层窗口，无跨进程读写。
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
        if !visible {
            return true;
        }
        let mut r = RECT::default();
        // SAFETY: r 是可写的局部输出参数。
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
            return false;
        }
        if r == self.screen
            && owner(hwnd) == self.pid
            && (hwnd == self.shell || has_class(hwnd, "WorkerW"))
        {
            return self.record_desktop(hwnd);
        }
        // 包括任务栏、无标题弹窗、工具窗口、分层窗口和覆盖整个屏幕的普通应用。
        self.protected.push(area(r));
        true
    }

    fn record_desktop(&mut self, hwnd: HWND) -> bool {
        // SAFETY: 限定同一桌面外壳、直接子窗口和静态类名，不能用整个桌面的搜索结果替代。
        let view =
            unsafe { FindWindowExW(Some(hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null()) };
        if let Ok(view) = view {
            // SAFETY: 同上，仅检查桌面视图的直接图标列表。
            let Ok(icons) =
                (unsafe { FindWindowExW(Some(view), None, w!("SysListView32"), PCWSTR::null()) })
            else {
                return false;
            };
            if owner(view) != self.pid || self.icons.replace(icons).is_some() {
                return false;
            }
        }
        true
    }

    fn icons_hidden(&self) -> bool {
        self.icons.is_some_and(|hwnd| {
            // SAFETY: 只读当前列表的可见性。窗口消失时也不接受。
            unsafe { !IsWindowVisible(hwnd).as_bool() && owner(hwnd) == self.pid }
        })
    }

    fn snapshot(&mut self) -> Result<Rect, E> {
        self.protected.clear();
        self.icons = None;
        let mut work = RECT::default();
        // SAFETY: 查询工作区写一个 RECT。EnumWindows 在本调用内同步回调，self 期间保持有效。
        unsafe {
            if GetShellWindow() != self.shell || layout()? != self.screen {
                return Err(unsupported());
            }
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(std::ptr::addr_of_mut!(work).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .map_err(|_| unsupported())?;
            EnumWindows(Some(record), LPARAM(std::ptr::from_mut(self) as isize))
                .map_err(|_| unsupported())?;
        }
        if !self.icons_hidden() {
            return Err(unsupported());
        }
        Ok(area(work))
    }
}

unsafe extern "system" fn record(hwnd: HWND, arg: LPARAM) -> BOOL {
    // SAFETY: snapshot 传入本次枚举独占的 Layers 地址，枚举结束前保持有效。
    let layers = unsafe { &mut *(arg.0 as *mut Layers) };
    BOOL::from(layers.record(hwnd))
}

pub(super) struct Wallpaper {
    layers: Layers,
    mask: Mask,
}

impl Wallpaper {
    fn new(rect: RECT) -> Result<Self, E> {
        let mut layers = Layers::new(rect)?;
        layers.snapshot()?;
        let reference = gdi_image(rect, None, true)?;
        Ok(Self {
            layers,
            mask: Mask::new(reference),
        })
    }

    pub(super) fn apply(&mut self, screen: &mut Screen) -> Result<(), E> {
        let work = self.layers.snapshot()?;
        if self.mask.apply(screen, work, &self.layers.protected) && self.layers.icons_hidden() {
            Ok(())
        } else {
            Err(unsupported())
        }
    }
}

/// 启用前检查真实可见区域。屏幕副本仅在本次检查中使用。
pub fn check_root_wallpaper() -> Result<(), E> {
    ensure_dpi_aware();
    let rect = layout()?;
    let mut wallpaper = Wallpaper::new(rect)?;
    wallpaper.apply(&mut gdi_image(rect, None, false)?)
}

/// 每次重新打开仍须验证选择的显示器和背景，绝不降级为未处理画面。
pub fn open_screen_without_wallpaper(
    opts: CaptureOptions,
    expected: Option<DisplayInfo>,
) -> Result<Box<dyn peerdesk_net::host::ScreenSource>, E> {
    opts.validate()?;
    let screen = crate::ScreenCapture::start_with_timer(
        opts.max_fps,
        Box::new(move || {
            let mut grabber = open_dxgi(&opts)?;
            if let Some(d) = &expected {
                if displays()?.get(opts.display) != Some(d) {
                    return Err(E::Lost("显示器已断开或布局已变，请重新连接".into()));
                }
            }
            if grabber.rect != layout()? {
                return Err(unsupported());
            }
            grabber.wallpaper = Some(Wallpaper::new(grabber.rect)?);
            Ok(Box::new(grabber))
        }),
        crate::capture::FIRST_FRAME_TIMEOUT,
        crate::FineTimer::hold(),
    )?;
    Ok(Box::new(screen))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 不修改桌面。仅在交互式 Windows 测试机上、单屏、隐藏图标、壁纸露出时运行。
    #[test]
    #[ignore = "requires a supported Windows desktop with hidden icons and exposed wallpaper"]
    fn wallpaper_windows_verifies_gdi_and_desktop_duplication() -> Result<(), E> {
        check_root_wallpaper()?;
        let monitor = displays()?.into_iter().next().ok_or_else(unsupported)?;
        let capture = open_screen_without_wallpaper(CaptureOptions::default(), Some(monitor))?;
        drop(capture);
        Ok(())
    }
}
