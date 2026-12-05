//! Windows 后端：DXGI 桌面复制（BGRA，和产品同一个系统接口），读回内存；桌面复制打不开或中断时退到 GDI。
//!
//! 结构照抄产品的 crates/platform/src/windows.rs。和产品不同的只有一处：产品在显卡上把 BGRA 转成 NV12
//! （色度减半）交给编码器，这里要无损，停在 BGRA。画面里不含鼠标光标（桌面复制和 GDI 都不画）。
//!
//! 另外带几个摆场景用的小命令（换分辨率、改缩放、开 ClearType、把窗口提到最前、挪窗口），
//! 都只改显示设置和窗口位置，不注入键鼠。

use std::ffi::c_void;
use std::time::Duration;

use windows::core::{Interface, BOOL, PCWSTR};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutputDuplication,
    IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, ChangeDisplaySettingsW, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC,
    DeleteObject, EnumDisplaySettingsW, GetDC, GetDIBits, MonitorFromPoint, ReleaseDC,
    SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, CDS_UPDATEREGISTRY, DEVMODEW,
    DIB_RGB_COLORS, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH,
    ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, MONITOR_DEFAULTTOPRIMARY, SRCCOPY,
};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetSystemMetrics, GetWindowRect, GetWindowTextW, IsWindowVisible,
    SetForegroundWindow, SetWindowPos, ShowWindow, SystemParametersInfoW, HWND_NOTOPMOST,
    HWND_TOPMOST, SM_CXSCREEN, SM_CYSCREEN, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SW_RESTORE, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

use crate::Backend;

fn os(what: &str, e: &windows::core::Error) -> String {
    format!("{what} 失败：{e}")
}

fn dpi_aware() {
    // SAFETY: 只修改本进程的 DPI 感知设置，参数是系统定义的常量。重复设置会失败，无妨。
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// 主显示器的尺寸（物理像素；本进程已经声明 DPI 感知）。
fn screen_size() -> (i32, i32) {
    // SAFETY: 无指针参数。
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// 系统定时器精度调到 1 ms：默认 15.6 ms 时 30 fps 的节拍睡不准。
struct FineTimer(bool);

impl FineTimer {
    fn hold() -> Self {
        // SAFETY: 没有指针参数；成功时配对 timeEndPeriod（见 Drop）。
        Self(unsafe { timeBeginPeriod(1) } == 0)
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 和 hold 里成功的 timeBeginPeriod(1) 配对。
            let _ = unsafe { timeEndPeriod(1) };
        }
    }
}

struct Dxgi {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: Option<ID3D11Texture2D>,
    hz: f64,
    in_memory: bool,
}

struct Win {
    /// 桌面复制；打不开或中断后是 `None`，之后每个节拍用 GDI 读。
    dxgi: Option<Dxgi>,
    why_gdi: Option<String>,
    first: bool,
    size: (i32, i32),
    _timer: FineTimer,
}

fn open_dxgi() -> Result<Dxgi, String> {
    // SAFETY: 创建 DXGI 工厂，无指针参数。
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(|e| os("CreateDXGIFactory1", &e))?;
    let mut found: Option<(IDXGIAdapter1, IDXGIOutput1)> = None;
    'adapters: for a in 0..16u32 {
        // SAFETY: 枚举适配器，越界时返回错误。
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(a) }) else {
            break;
        };
        for o in 0..16u32 {
            // SAFETY: 枚举输出，越界时返回错误。
            let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else {
                break;
            };
            if let Ok(o1) = output.cast::<IDXGIOutput1>() {
                found = Some((adapter.clone(), o1));
                break 'adapters;
            }
        }
    }
    let (adapter, output) = found.ok_or("没有接在桌面上的显示输出")?;
    let levels: [D3D_FEATURE_LEVEL; 4] = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    let mut device: Option<ID3D11Device> = None;
    let mut ctx: Option<ID3D11DeviceContext> = None;
    // SAFETY: 输出参数指向本函数里的局部变量；指定了适配器时驱动类型必须是 UNKNOWN。
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut ctx),
        )
    }
    .map_err(|e| os("D3D11CreateDevice", &e))?;
    let (device, ctx) = match (device, ctx) {
        (Some(d), Some(c)) => (d, c),
        _ => return Err("D3D11CreateDevice 没有返回设备".into()),
    };
    // SAFETY: `device` 是刚在这个输出所属的适配器上创建的设备。
    let dup = unsafe { output.DuplicateOutput(&device) }.map_err(|e| os("DuplicateOutput", &e))?;
    // SAFETY: 读刚打开的复制的描述。
    let desc = unsafe { dup.GetDesc() };
    let rate = desc.ModeDesc.RefreshRate;
    Ok(Dxgi {
        device,
        ctx,
        dup,
        staging: None,
        hz: f64::from(rate.Numerator) / f64::from(rate.Denominator.max(1)),
        in_memory: desc.DesktopImageInSystemMemory.as_bool(),
    })
}

impl Dxgi {
    /// 问一次有没有新画面；有就读进 `out`。`Ok(false)`：没有新画面（或只是鼠标动了）。
    fn poll(&mut self, wait_ms: u32, size: (i32, i32), out: &mut Vec<u8>) -> Result<bool, String> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: 两个输出参数都指向局部变量；成功后必须 ReleaseFrame（见下面）。
        let got = unsafe { self.dup.AcquireNextFrame(wait_ms, &mut info, &mut resource) };
        if let Err(e) = got {
            if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                return Ok(false);
            }
            return Err(os("AcquireNextFrame", &e));
        }
        // 只有鼠标动了时 LastPresentTime 为 0：画面没变（画面里不含光标）。
        let presented = info.LastPresentTime != 0;
        let staged = match resource.take() {
            Some(r) if presented => self.stage(r, size).map(Some),
            _ => Ok(None),
        };
        // SAFETY: 与上面成功的 AcquireNextFrame 配对。
        let _ = unsafe { self.dup.ReleaseFrame() };
        match staged? {
            Some(tex) => self.read(&tex, size, out).map(|()| true),
            None => Ok(false),
        }
    }

    /// 把桌面复制交出来的纹理复制进 staging 纹理（可以读回内存的那种）。
    fn stage(&mut self, resource: IDXGIResource, size: (i32, i32)) -> Result<ID3D11Texture2D, String> {
        let tex: ID3D11Texture2D = resource
            .cast()
            .map_err(|e| os("IDXGIResource → ID3D11Texture2D", &e))?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` 是有效、可写的纹理描述。
        unsafe { tex.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(format!("桌面的像素格式不是 BGRA：{:?}", desc.Format));
        }
        if (desc.Width as i32, desc.Height as i32) != size {
            return Err(format!(
                "桌面复制交来 {}×{}，应当是 {}×{}（录制中途换了分辨率？）",
                desc.Width, desc.Height, size.0, size.1
            ));
        }
        let staging = match &self.staging {
            Some(t) => t.clone(),
            None => {
                let want = D3D11_TEXTURE2D_DESC {
                    Width: desc.Width,
                    Height: desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut made: Option<ID3D11Texture2D> = None;
                // SAFETY: `want` 是完整填写的纹理描述，输出参数指向局部变量。
                unsafe { self.device.CreateTexture2D(&want, None, Some(&mut made)) }
                    .map_err(|e| os("CreateTexture2D", &e))?;
                let made = made.ok_or("CreateTexture2D 没有返回纹理")?;
                self.staging = Some(made.clone());
                made
            }
        };
        // SAFETY: 两个纹理尺寸、格式相同，都属于同一个设备。
        unsafe { self.ctx.CopyResource(&staging, &tex) };
        Ok(staging)
    }

    fn read(&mut self, tex: &ID3D11Texture2D, size: (i32, i32), out: &mut Vec<u8>) -> Result<(), String> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: staging 纹理允许 CPU 读取，输出参数指向局部变量。
        unsafe { self.ctx.Map(tex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| os("Map", &e))?;
        let (w, h) = (size.0 as usize, size.1 as usize);
        let pitch = mapped.RowPitch as usize;
        let ok = !mapped.pData.is_null() && pitch >= w * 4;
        if ok {
            // SAFETY: Map 成功后 `pData` 指向至少 RowPitch × 高度 字节的可读内存，直到 Unmap。
            let data = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * h) };
            out.clear();
            out.reserve(w * h * 4);
            for row in data.chunks(pitch).take(h) {
                out.extend_from_slice(row.get(..w * 4).unwrap_or_default());
            }
            for p in out.chunks_exact_mut(4) {
                p[3] = 0;
            }
        }
        // SAFETY: 与上面成功的 Map 配对。
        unsafe { self.ctx.Unmap(tex, 0) };
        if ok {
            Ok(())
        } else {
            Err("Map 返回的数据不对".into())
        }
    }
}

/// 用 GDI 读整个主显示器。
fn read_gdi(size: (i32, i32), out: &mut Vec<u8>) -> Result<(), String> {
    let (w, h) = size;
    out.clear();
    out.resize((w as usize) * (h as usize) * 4, 0);
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            // 负数表示自上而下的行序
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: 标准的 GDI 截屏流程：屏幕 DC → 兼容位图 → BitBlt → GetDIBits，
    // 每个创建出来的对象都在本块末尾释放；`out` 的大小正好是 宽 × 高 × 4 字节。
    let lines = unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bitmap.into());
        let blit = BitBlt(mem, 0, 0, w, h, Some(screen), 0, 0, SRCCOPY | CAPTUREBLT);
        let lines = if blit.is_ok() {
            GetDIBits(
                mem,
                bitmap,
                0,
                h as u32,
                Some(out.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };
        SelectObject(mem, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        lines
    };
    if lines != h {
        return Err("GDI 读取屏幕失败".into());
    }
    for p in out.chunks_exact_mut(4) {
        p[3] = 0;
    }
    Ok(())
}

pub fn open() -> Result<Box<dyn Backend>, String> {
    dpi_aware();
    let size = screen_size();
    if size.0 <= 0 || size.1 <= 0 {
        return Err("读不到主显示器的尺寸".into());
    }
    let (dxgi, why_gdi) = match open_dxgi() {
        Ok(d) => (Some(d), None),
        Err(why) => (None, Some(why)),
    };
    Ok(Box::new(Win {
        dxgi,
        why_gdi,
        first: true,
        size,
        _timer: FineTimer::hold(),
    }))
}

impl Backend for Win {
    fn size(&self) -> (u32, u32) {
        (self.size.0 as u32, self.size.1 as u32)
    }

    fn poll(&mut self, out: &mut Vec<u8>) -> Result<bool, String> {
        let first = std::mem::replace(&mut self.first, false);
        if let Some(d) = &mut self.dxgi {
            match d.poll(if first { 200 } else { 0 }, self.size, out) {
                Ok(true) => return Ok(true),
                // 桌面复制只在画面变化时交帧：刚打开时屏幕静止就拿不到第一帧，用 GDI 读一次当前画面。
                Ok(false) if first => return read_gdi(self.size, out).map(|()| true),
                Ok(false) => return Ok(false),
                Err(why) => {
                    println!("桌面复制中断，之后改用 GDI：{why}");
                    self.why_gdi = Some(why);
                    self.dxgi = None;
                }
            }
        }
        read_gdi(self.size, out).map(|()| true)
    }

    fn describe(&self) -> String {
        match (&self.dxgi, &self.why_gdi) {
            (Some(d), _) => format!(
                "DXGI 桌面复制，BGRA，{}×{}，显示模式刷新率 {:.2} Hz，画面在{}",
                self.size.0,
                self.size.1,
                d.hz,
                if d.in_memory { "内存里" } else { "显存里" }
            ),
            (None, why) => format!(
                "GDI BitBlt（桌面复制不可用：{}）",
                why.as_deref().unwrap_or("未知")
            ),
        }
    }
}

// ───────────────────────────── 显示设置 ─────────────────────────────

fn devmode() -> DEVMODEW {
    DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    }
}

fn current_mode() -> Option<DEVMODEW> {
    let mut dm = devmode();
    // SAFETY: `dm` 是填好大小的 DEVMODEW，设备名为空表示当前显示设备。
    unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm) }
        .as_bool()
        .then_some(dm)
}

fn all_modes() -> Vec<DEVMODEW> {
    let mut list = Vec::new();
    for i in 0..4096u32 {
        let mut dm = devmode();
        // SAFETY: 同上；序号越界时返回 FALSE。
        if !unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_DISPLAY_SETTINGS_MODE(i), &mut dm) }
            .as_bool()
        {
            break;
        }
        list.push(dm);
    }
    list
}

/// 主显示器现在的缩放（每英寸点数，96 是 100%）。
fn monitor_dpi() -> u32 {
    let (mut dx, mut dy) = (0u32, 0u32);
    // SAFETY: 取主显示器；两个输出参数都是有效、可写的 u32。
    let ok = unsafe {
        let m = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy)
    };
    if ok.is_ok() && dx > 0 {
        dx
    } else {
        96
    }
}

const SPI_GETFONTSMOOTHING: u32 = 0x004A;
const SPI_SETFONTSMOOTHING: u32 = 0x004B;
const SPI_GETFONTSMOOTHINGTYPE: u32 = 0x200A;
const SPI_SETFONTSMOOTHINGTYPE: u32 = 0x200B;
/// 没写进文档、但系统“设置”里的缩放滑块用的就是这两个（Windows 10 起）：
/// 读出来的是“推荐缩放在档位表里的序号”的相反数，写进去的是“相对推荐档位移几档”。
const SPI_GETLOGICALDPIOVERRIDE: u32 = 0x009E;
const SPI_SETLOGICALDPIOVERRIDE: u32 = 0x009F;
const DPI_STEPS: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

fn spi(action: u32, param: u32, value: *mut c_void, flags: u32) -> Result<(), String> {
    // SAFETY: 调用方保证 `value` 对这个动作是合法的（可写的整数，或者直接当数值用）。
    unsafe {
        SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(action),
            param,
            Some(value),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(flags),
        )
    }
    .map_err(|e| format!("SystemParametersInfo 0x{action:04x} 失败：{e}"))
}

fn font_smoothing() -> (bool, u32) {
    let (mut on, mut kind) = (0i32, 0u32);
    let _ = spi(SPI_GETFONTSMOOTHING, 0, std::ptr::from_mut(&mut on).cast(), 0);
    let _ = spi(SPI_GETFONTSMOOTHINGTYPE, 0, std::ptr::from_mut(&mut kind).cast(), 0);
    (on != 0, kind)
}

pub fn env() -> Result<(), String> {
    dpi_aware();
    let (w, h) = screen_size();
    let dpi = monitor_dpi();
    let hz = current_mode().map_or(0, |m| m.dmDisplayFrequency);
    println!("显示器 0：{w}x{h}，{hz} Hz，缩放 {}%（{dpi} DPI）", dpi * 100 / 96);
    let mut sizes: Vec<(u32, u32)> = all_modes()
        .iter()
        .map(|m| (m.dmPelsWidth, m.dmPelsHeight))
        .collect();
    sizes.sort_unstable();
    sizes.dedup();
    let list: Vec<String> = sizes.iter().map(|(w, h)| format!("{w}x{h}")).collect();
    println!("  可选的分辨率：{}", list.join(" "));
    let (on, kind) = font_smoothing();
    println!(
        "字体平滑：{}，类型 {kind}（1 是普通灰度，2 是 ClearType）",
        if on { "开" } else { "关" }
    );
    match open_dxgi() {
        Ok(d) => println!(
            "桌面复制：能打开，刷新率 {:.2} Hz，画面在{}",
            d.hz,
            if d.in_memory { "内存里" } else { "显存里" }
        ),
        Err(why) => println!("桌面复制：打不开（{why}）"),
    }
    Ok(())
}

/// 换到 1920×1080（没有就取不超过 1920×1200 的最大的一个），刷新率取最高的。
fn setmode(which: &str) -> Result<(), String> {
    if which != "1x" {
        return Err("Windows 上 setmode 只有 1x（缩放用 dpi 命令）".into());
    }
    let pick = all_modes()
        .into_iter()
        .filter(|m| m.dmBitsPerPel == 32 && m.dmPelsWidth <= 1920 && m.dmPelsHeight <= 1200)
        .max_by_key(|m| {
            (
                (m.dmPelsWidth, m.dmPelsHeight) == (1920, 1080),
                m.dmPelsWidth * m.dmPelsHeight,
                m.dmDisplayFrequency,
            )
        });
    let mut dm = pick.ok_or("没有合适的显示模式")?;
    dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
    // SAFETY: `dm` 来自系统枚举出来的模式。写进注册表：进程退出后保持，后面的录制进程看到的是新分辨率。
    let r = unsafe { ChangeDisplaySettingsW(Some(&dm), CDS_UPDATEREGISTRY) };
    if r != DISP_CHANGE_SUCCESSFUL {
        return Err(format!("ChangeDisplaySettings 返回 {}", r.0));
    }
    println!(
        "显示模式换成 {}x{}，{} Hz",
        dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency
    );
    Ok(())
}

/// 把系统缩放改成 `percent`（100、125、150……）。改完要等新启动的程序才按新缩放画。
fn set_dpi(percent: u32) -> Result<(), String> {
    dpi_aware();
    let want = DPI_STEPS
        .iter()
        .position(|&p| p == percent)
        .ok_or("缩放只能是 100、125、150、175、200……")? as i32;
    let mut got = 0i32;
    spi(SPI_GETLOGICALDPIOVERRIDE, 0, std::ptr::from_mut(&mut got).cast(), 1)?;
    let recommended = -got;
    println!(
        "改之前：{} DPI；系统推荐的档位序号 {recommended}（{}%）",
        monitor_dpi(),
        usize::try_from(recommended)
            .ok()
            .and_then(|i| DPI_STEPS.get(i))
            .copied()
            .unwrap_or(0)
    );
    let relative = want - recommended;
    // 这个动作的数值放在第二个参数里（相对档位，可以是负数），指针参数不用。
    spi(SPI_SETLOGICALDPIOVERRIDE, relative as u32, std::ptr::null_mut(), 1)?;
    std::thread::sleep(Duration::from_millis(1500));
    println!("改之后：{} DPI（期望 {}）", monitor_dpi(), percent * 96 / 100);
    Ok(())
}

fn cleartype_on() -> Result<(), String> {
    let (on, kind) = font_smoothing();
    println!("改之前：字体平滑{}，类型 {kind}", if on { "开" } else { "关" });
    spi(SPI_SETFONTSMOOTHING, 1, std::ptr::null_mut(), 3)?;
    // 这个动作的数值放在指针参数里（2 = ClearType）。
    spi(SPI_SETFONTSMOOTHINGTYPE, 0, 2usize as *mut c_void, 3)?;
    let (on, kind) = font_smoothing();
    println!("改之后：字体平滑{}，类型 {kind}", if on { "开" } else { "关" });
    Ok(())
}

// ───────────────────────────── 窗口 ─────────────────────────────

struct Found {
    hwnd: HWND,
    title: String,
    rect: RECT,
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` 是 `windows()` 传进来的 `Vec<Found>` 的地址，枚举期间一直有效。
    let list = unsafe { &mut *(lparam.0 as *mut Vec<Found>) };
    let mut text = [0u16; 512];
    // SAFETY: `hwnd` 是系统枚举出来的窗口；缓冲区和矩形都是有效、可写的。
    unsafe {
        if IsWindowVisible(hwnd).as_bool() {
            let n = GetWindowTextW(hwnd, &mut text);
            let mut rect = RECT::default();
            if n > 0 && GetWindowRect(hwnd, &mut rect).is_ok() {
                list.push(Found {
                    hwnd,
                    title: String::from_utf16_lossy(&text[..n as usize]),
                    rect,
                });
            }
        }
    }
    BOOL(1)
}

/// 所有看得见、有标题的顶层窗口，从上到下（Z 序）。
fn windows() -> Vec<Found> {
    let mut list: Vec<Found> = Vec::new();
    // SAFETY: 回调只在这次调用期间被调，`list` 活得比它久。
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(std::ptr::from_mut(&mut list) as isize)) };
    list
}

fn find(title: &str) -> Result<Found, String> {
    windows()
        .into_iter()
        .find(|w| w.title.contains(title))
        .ok_or_else(|| format!("没有标题里带“{title}”的窗口"))
}

pub fn command(cmd: &str, args: &[String]) -> Result<(), String> {
    let pos = |i: usize| args.get(i).map(String::as_str).ok_or("参数不够");
    let num = |i: usize| pos(i).and_then(|s| s.parse::<i32>().map_err(|_| "不是数字"));
    match cmd {
        "setmode" => setmode(pos(0)?),
        "dpi" => set_dpi(num(0)? as u32),
        "cleartype-on" => cleartype_on(),
        "win-list" => {
            dpi_aware();
            for w in windows() {
                println!(
                    "{:?} {},{} {}x{} {}",
                    w.hwnd.0,
                    w.rect.left,
                    w.rect.top,
                    w.rect.right - w.rect.left,
                    w.rect.bottom - w.rect.top,
                    w.title
                );
            }
            Ok(())
        }
        // 把窗口提到最前：先设成“总在最前”再取消，窗口就留在普通窗口的最上面。
        // 后台进程调 SetForegroundWindow 常被系统拒绝，改 Z 序不受这个限制；画面上的效果一样（切到这个窗口）。
        "win-top" => {
            let w = find(pos(0)?)?;
            // SAFETY: `w.hwnd` 是刚枚举出来的窗口；只改 Z 序和显示状态。
            unsafe {
                let _ = ShowWindow(w.hwnd, SW_RESTORE);
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
                SetWindowPos(w.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags)
                    .map_err(|e| os("SetWindowPos", &e))?;
                SetWindowPos(w.hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags)
                    .map_err(|e| os("SetWindowPos", &e))?;
                let _ = SetForegroundWindow(w.hwnd);
            }
            Ok(())
        }
        "win-move" => {
            dpi_aware();
            let w = find(pos(0)?)?;
            // SAFETY: 同上；只改位置和大小。
            unsafe {
                let _ = ShowWindow(w.hwnd, SW_RESTORE);
                SetWindowPos(w.hwnd, None, num(1)?, num(2)?, num(3)?, num(4)?, SWP_NOZORDER)
            }
            .map_err(|e| os("SetWindowPos", &e))
        }
        _ => Err(format!("未知命令或这个系统上没有：{cmd}")),
    }
}
