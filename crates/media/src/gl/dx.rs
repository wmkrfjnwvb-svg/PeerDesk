//! WGL_NV_DX_interop2 只共享两张普通纹理，不注册解码器纹理。GPU 拆出 Y/UV，继续使用
//! 原来的 BT.601、线性采样和放大着色器。一个窗口只有一对输出，在 GL 解锁后才能写入下一帧。
//! 首帧与原来的读回路径逐字节校验，驱动不支持、跨卡、通道或方向错误都退回当前帧。

use std::ffi::{c_void, CStr};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use glow::HasContext as _;
use peerdesk_core::frame::GpuFrame;
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11ComputeShader, ID3D11Device, ID3D11Texture2D, ID3D11UnorderedAccessView,
    D3D11_BIND_SHADER_RESOURCE, D3D11_BIND_UNORDERED_ACCESS, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::OpenGL::{wglGetCurrentContext, wglGetCurrentDC, wglGetProcAddress};

use crate::d3d11dec::display::Snapshot;

type Bindings = (glow::Program, glow::Texture, glow::Texture, u32, (i32, i32));

// 输出纹理恰好是帧头的可见大小，输入可能有右侧和底部补齐。Load 不插值、不换色域。
const SPLIT: &str = r"
Texture2D<float> y : register(t0);
Texture2D<float2> uv : register(t1);
RWTexture2D<unorm float> luma : register(u0);
RWTexture2D<unorm float2> chroma : register(u1);
[numthreads(8,8,1)]
void main(uint3 p : SV_DispatchThreadID) {
    uint w,h;
    luma.GetDimensions(w,h);
    if (p.x >= w || p.y >= h) return;
    luma[p.xy] = y.Load(int3(p.xy, 0));
    if (p.x < w/2 && p.y < h/2) chroma[p.xy] = uv.Load(int3(p.xy, 0));
}
";

fn compile() -> Result<Vec<u8>, String> {
    let mut blob = None;
    // SAFETY: 输入为只读的静态 HLSL。复制字节码前不释放 blob。
    unsafe {
        D3DCompile(
            SPLIT.as_ptr().cast(),
            SPLIT.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            s!("cs_5_0"),
            0,
            0,
            &mut blob,
            None,
        )
        .map_err(|e| format!("编译 NV12 拆分程序：{e}"))?;
        let blob = blob.ok_or("没有返回 NV12 拆分程序")?;
        let ptr = blob.GetBufferPointer().cast::<u8>();
        let size = blob.GetBufferSize();
        if ptr.is_null() || size == 0 {
            return Err("NV12 拆分程序为空".into());
        }
        Ok(std::slice::from_raw_parts(ptr, size).to_vec())
    }
}

#[test]
fn nv12_shader_compiles_on_windows_without_a_gpu() -> Result<(), String> {
    assert!(compile()?.starts_with(b"DXBC"));
    Ok(())
}

static CODE: OnceLock<Result<Vec<u8>, String>> = OnceLock::new();

/// 编译着色器不依赖设备或窗口。第一次连接时并行准备，不让首图或 UI 等待编译。
pub(crate) fn prepare() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        if let Err(error) = std::thread::Builder::new()
            .name("peerdesk-dx-shader".into())
            .spawn(|| {
                let _ = CODE.set(compile());
            })
        {
            let _ = CODE.set(Err(format!("无法启动着色器编译线程：{error}")));
        }
    });
}

pub(crate) fn prepared() -> bool {
    CODE.get().is_some()
}

fn shader(device: &ID3D11Device) -> Result<ID3D11ComputeShader, String> {
    let code = CODE
        .get()
        .ok_or("尚未准备好 NV12 着色器")?
        .as_deref()
        .map_err(Clone::clone)?;
    let mut shader = None;
    // SAFETY: 字节码由 D3DCompile 生成并由 CODE 持有。
    unsafe {
        device
            .CreateComputeShader(code, None, Some(&mut shader))
            .map_err(|e| format!("创建 NV12 拆分程序：{e}"))?;
    }
    shader.ok_or_else(|| "显卡不支持 NV12 拆分".into())
}

// WGL 的 HANDLE 是不透明指针大小的值，保存为 usize，不解引用。只在 GL 回调里操作。
type Open = unsafe extern "system" fn(*mut c_void) -> usize;
type Close = unsafe extern "system" fn(usize) -> i32;
type Register = unsafe extern "system" fn(usize, *mut c_void, u32, u32, u32) -> usize;
type Unregister = unsafe extern "system" fn(usize, usize) -> i32;
type Lock = unsafe extern "system" fn(usize, i32, *const usize) -> i32;
type Extensions = unsafe extern "system" fn(HDC) -> *const std::ffi::c_char;

#[derive(Debug)]
struct Wgl {
    open: Open,
    close: Close,
    register: Register,
    unregister: Unregister,
    lock: Lock,
    unlock: Lock,
}

impl Wgl {
    fn load() -> Result<Self, String> {
        // SAFETY: 仅当前 WGL 上下文，按扩展规范匹配每个入口的 ABI，拒绝特殊失败值。
        unsafe {
            if wglGetCurrentContext().0.is_null() {
                return Err("当前窗口没有 WGL 上下文".into());
            }
            macro_rules! proc {
                ($name:literal, $ty:ty) => {{
                    let f = wglGetProcAddress(s!($name))
                        .filter(|f| !matches!(*f as usize, 0..=3 | usize::MAX))
                        .ok_or(concat!("缺少 ", $name))?;
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(f)
                }};
            }
            let extensions = proc!("wglGetExtensionsStringARB", Extensions)(wglGetCurrentDC());
            if extensions.is_null()
                || !CStr::from_ptr(extensions)
                    .to_bytes()
                    .split(|c| *c == b' ')
                    .any(|s| s == b"WGL_NV_DX_interop2")
            {
                return Err("驱动不支持 WGL_NV_DX_interop2".into());
            }
            Ok(Self {
                open: proc!("wglDXOpenDeviceNV", Open),
                close: proc!("wglDXCloseDeviceNV", Close),
                register: proc!("wglDXRegisterObjectNV", Register),
                unregister: proc!("wglDXUnregisterObjectNV", Unregister),
                lock: proc!("wglDXLockObjectsNV", Lock),
                unlock: proc!("wglDXUnlockObjectsNV", Lock),
            })
        }
    }
}

#[derive(Debug)]
struct Plane {
    texture: ID3D11Texture2D,
    view: ID3D11UnorderedAccessView,
}

impl Plane {
    fn new(device: &ID3D11Device, w: u16, h: u16, format: DXGI_FORMAT) -> Result<Self, String> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: u32::from(w),
            Height: u32::from(h),
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_UNORDERED_ACCESS.0 | D3D11_BIND_SHADER_RESOURCE.0)
                .cast_unsigned(),
            ..Default::default()
        };
        let mut texture = None;
        let mut view = None;
        // SAFETY: 使用普通的单级、非多重采样 D3D11 纹理。输出视图继承纹理格式。
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(|e| format!("创建共享平面：{e}"))?;
        let texture = texture.ok_or("创建共享平面失败")?;
        unsafe { device.CreateUnorderedAccessView(&texture, None, Some(&mut view)) }
            .map_err(|e| format!("创建写入视图：{e}"))?;
        Ok(Self {
            texture,
            view: view.ok_or("创建写入视图失败")?,
        })
    }
}

#[derive(Debug)]
struct Bridge {
    device: ID3D11Device,
    size: (u16, u16),
    shader: ID3D11ComputeShader,
    y: Plane,
    uv: Plane,
    wgl: Wgl,
    handle: usize,
    textures: Vec<(glow::Texture, usize)>,
    locked: bool,
}

impl Bridge {
    fn new(gl: &glow::Context, image: &Snapshot) -> Result<Self, String> {
        if gl.version().is_embedded {
            return Err("OpenGL ES 不支持 WGL 纹理校验".into());
        }
        let wgl = Wgl::load()?;
        let device = image.device.clone();
        let (w, h) = image.size();
        let shader = shader(&device)?;
        let y = Plane::new(&device, w, h, DXGI_FORMAT_R8_UNORM)?;
        let uv = Plane::new(&device, w / 2, h / 2, DXGI_FORMAT_R8G8_UNORM)?;
        // SAFETY: device 为有效、已启用多线程保护的 D3D11 设备，活到 close 后。
        let handle = unsafe { (wgl.open)(device.as_raw()) };
        if handle == 0 {
            return Err("WGL 无法打开解码设备，可能使用了不同显卡".into());
        }
        let mut bridge = Self {
            device,
            size: (w, h),
            shader,
            y,
            uv,
            wgl,
            handle,
            textures: Vec::with_capacity(2),
            locked: false,
        };
        if let Err(why) = bridge.register(gl) {
            bridge.release(gl);
            return Err(why);
        }
        Ok(bridge)
    }

    fn register(&mut self, gl: &glow::Context) -> Result<(), String> {
        for plane in [&self.y, &self.uv] {
            // SAFETY: 新生成的 GL 名字尚未分配存储。WGL_ACCESS_READ_ONLY_NV=0。
            unsafe {
                let tex = gl.create_texture()?;
                let object = (self.wgl.register)(
                    self.handle,
                    plane.texture.as_raw(),
                    tex.0.get(),
                    glow::TEXTURE_2D,
                    0,
                );
                if object == 0 {
                    gl.delete_texture(tex);
                    return Err("WGL 注册平面失败".into());
                }
                self.textures.push((tex, object));
            }
        }
        Ok(())
    }

    fn objects(&self) -> Result<[usize; 2], String> {
        let [(_, y), (_, uv)] = self.textures.as_slice() else {
            return Err("WGL 纹理注册不完整".into());
        };
        Ok([*y, *uv])
    }

    fn unlock(&mut self) -> Result<(), String> {
        if self.locked {
            let objects = self.objects()?;
            // SAFETY: gl.draw_arrays 已提交且解绑。WGL 保证 GL 访问完成后才允许 D3D 重写。
            if unsafe { (self.wgl.unlock)(self.handle, 2, objects.as_ptr()) } == 0 {
                return Err("WGL 解锁失败".into());
            }
            self.locked = false;
        }
        Ok(())
    }

    fn update(&mut self, image: &Snapshot) -> Result<(), String> {
        self.unlock()?;
        let objects = self.objects()?;
        let (w, h) = self.size;
        let outputs = [Some(self.y.view.clone()), Some(self.uv.view.clone())];
        // SAFETY: 设备只做视频解码及此处 CS。两组视图均在同一设备且无重叠，提交后解绑。
        // 驱动保持命令顺序和资源引用，无需等 GPU 完成即可归还 NV12 快照。
        unsafe {
            let context = self
                .device
                .GetImmediateContext()
                .map_err(|e| e.to_string())?;
            context.CSSetShader(&self.shader, None);
            context.CSSetShaderResources(0, Some(&image.views));
            context.CSSetUnorderedAccessViews(0, 2, Some(outputs.as_ptr()), None);
            context.Dispatch(u32::from(w).div_ceil(8), u32::from(h).div_ceil(8), 1);
            context.CSSetUnorderedAccessViews(0, 2, Some([None, None].as_ptr()), None);
            context.CSSetShaderResources(0, Some(&[None, None]));
            context.CSSetShader(None, None);
            self.device
                .GetDeviceRemovedReason()
                .map_err(|e| e.to_string())?;
            // WGL 同步 D3D 写与 GL 读；在下次更新或关闭前保持锁定，允许窗口反复重绘。
            if (self.wgl.lock)(self.handle, 2, objects.as_ptr()) == 0 {
                return Err("WGL 锁定两平面失败".into());
            }
        }
        self.locked = true;
        Ok(())
    }

    fn release(mut self, gl: &glow::Context) {
        if let Err(why) = self.unlock() {
            log::warn!("D3D11 直显释放纹理时{why}");
        }
        // SAFETY: 仅清理成功注册的对象；底层 D3D 纹理持有到关闭互操作设备之后。
        unsafe {
            for (tex, object) in self.textures.drain(..) {
                if (self.wgl.unregister)(self.handle, object) == 0 {
                    // 不能删除仍由 WGL 注册的名字。由上下文销毁时回收。
                    log::warn!("WGL 注销平面失败，保留至 GL 上下文销毁");
                } else {
                    gl.delete_texture(tex);
                }
            }
            if (self.wgl.close)(self.handle) == 0 {
                log::warn!("WGL 关闭互操作设备失败");
            }
        }
    }
}

impl Bridge {
    fn verify(&self, gl: &glow::Context, image: &Snapshot) -> Result<(), String> {
        use windows::Win32::Graphics::OpenGL::glGetTexLevelParameteriv;

        let [(tex_y, _), (tex_uv, _)] = self.textures.as_slice() else {
            return Err("WGL 缺少输出平面".into());
        };
        let reference = image.read_nv12().map_err(|e| e.to_string())?;
        let (y, uv) = reference.planes();
        let (w, h) = (i32::from(reference.width()), i32::from(reference.height()));
        // SAFETY: 在持锁的 GL 纹理上读取。核对宽高、行距、跳过量和 PBO，确保写入不超出缓冲。
        unsafe {
            for param in [
                glow::PIXEL_PACK_BUFFER_BINDING,
                glow::PACK_ROW_LENGTH,
                glow::PACK_SKIP_PIXELS,
                glow::PACK_SKIP_ROWS,
            ] {
                if gl.get_parameter_i32(param) != 0 {
                    return Err("GL 像素读取状态不允许校验".into());
                }
            }
            let alignment = gl.get_parameter_i32(glow::PACK_ALIGNMENT);
            for (tex, format, width, height, expected) in [
                (*tex_y, glow::RED, w, h, y),
                (*tex_uv, glow::RG, w / 2, h / 2, uv),
            ] {
                gl.bind_texture(glow::TEXTURE_2D, Some(tex));
                let (mut tw, mut th) = (0, 0);
                glGetTexLevelParameteriv(glow::TEXTURE_2D, 0, glow::TEXTURE_WIDTH, &mut tw);
                glGetTexLevelParameteriv(glow::TEXTURE_2D, 0, glow::TEXTURE_HEIGHT, &mut th);
                if (tw, th) != (width, height) {
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    return Err("WGL 共享纹理尺寸不符".into());
                }
                super::texture_params(gl, glow::TEXTURE_2D);
                let mut bytes = vec![0u8; expected.len()];
                gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
                if gl.get_error() != glow::NO_ERROR
                    || gl.get_parameter_i32(glow::PACK_ALIGNMENT) != 1
                {
                    gl.pixel_store_i32(glow::PACK_ALIGNMENT, alignment);
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    return Err("无法安全读取 WGL 共享纹理".into());
                }
                gl.get_tex_image(
                    glow::TEXTURE_2D,
                    0,
                    format,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut bytes)),
                );
                gl.pixel_store_i32(glow::PACK_ALIGNMENT, alignment);
                gl.bind_texture(glow::TEXTURE_2D, None);
                if gl.get_error() != glow::NO_ERROR || bytes != expected {
                    return Err("WGL 与 NV12 同帧像素校验失败".into());
                }
            }
        }
        Ok(())
    }
}

pub(super) fn snapshot(frame: &dyn GpuFrame) -> Option<&Snapshot> {
    let any: &dyn std::any::Any = frame;
    any.downcast_ref()
}

#[derive(Debug)]
pub(super) struct Direct {
    program: glow::Program,
    bridge: Option<Bridge>,
    slow_updates: u8,
    updates: Updates,
}

/// 直显更新纹理用了多久，每十秒写一行。停用直显的依据就是这几个数。
#[derive(Debug, Default)]
struct Updates {
    since: Option<Instant>,
    count: u32,
    sum_us: u64,
    max_us: u64,
    slow: u32,
}

impl Updates {
    fn add(&mut self, now: Instant, took: std::time::Duration) {
        let us = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        self.count = self.count.saturating_add(1);
        self.sum_us = self.sum_us.saturating_add(us);
        self.max_us = self.max_us.max(us);
        self.slow = self.slow.saturating_add(u32::from(us > 16_000));
        let since = *self.since.get_or_insert(now);
        if now.saturating_duration_since(since) >= std::time::Duration::from_secs(10) {
            log::info!(
                "view_10s_d3d11 v=1 updates={} avg_us={} max_us={} over_16ms={}",
                self.count,
                self.sum_us / u64::from(self.count.max(1)),
                self.max_us,
                self.slow
            );
            *self = Self {
                since: Some(now),
                ..Self::default()
            };
        }
    }
}

impl Direct {
    pub(super) fn new(program: glow::Program) -> Self {
        Self {
            program,
            bridge: None,
            slow_updates: 0,
            updates: Updates::default(),
        }
    }

    pub(super) fn try_surface(
        &mut self,
        gl: &glow::Context,
        frame: &Arc<dyn GpuFrame>,
    ) -> Option<Instant> {
        let image = snapshot(frame.as_ref())?;
        if image.disabled() {
            return None;
        }
        if let Err(why) = self.update(gl, image) {
            image.disable(&why);
            self.retire(gl);
            return None;
        }
        Some(image.started)
    }

    fn update(&mut self, gl: &glow::Context, image: &Snapshot) -> Result<(), String> {
        if let Some(bridge) = &mut self.bridge {
            if bridge.device == image.device && bridge.size == image.size() {
                let start = Instant::now();
                bridge.update(image)?;
                // GL 锁可能要等驱动。只统计稳态，已完成的当前帧正常绘制。
                let took = start.elapsed();
                self.updates.add(start, took);
                if took > std::time::Duration::from_millis(16) {
                    self.slow_updates = self.slow_updates.saturating_add(1);
                    if self.slow_updates >= 3 {
                        image.disable(&format!(
                            "连续三次直显更新超过 16 ms（这次 {} us，这一段 {} 次里最长 {} us）",
                            took.as_micros(),
                            self.updates.count,
                            self.updates.max_us
                        ));
                    }
                } else {
                    self.slow_updates = 0;
                }
                return Ok(());
            }
            self.retire(gl);
        }
        let started = Instant::now();
        let mut bridge = Bridge::new(gl, image)?;
        if let Err(why) = bridge.update(image).and_then(|()| bridge.verify(gl, image)) {
            bridge.release(gl);
            return Err(why);
        }
        image.activate();
        if image.disabled() {
            // 可能在逐字节校验期间已由解码线程降级，不再记录启用日志。
            bridge.release(gl);
            return Err("解码线程已经停用直显".into());
        }
        self.slow_updates = 0;
        self.bridge = Some(bridge);
        log::info!(
            "D3D11 直显已启用：WGL_NV_DX_interop2，{:?}，两平面逐字节校验通过，初始化和校验 {} µs",
            image.size(),
            started.elapsed().as_micros()
        );
        Ok(())
    }

    pub(super) fn bindings(&self) -> Option<Bindings> {
        let bridge = self.bridge.as_ref()?;
        let [(y, _), (uv, _)] = bridge.textures.as_slice() else {
            return None;
        };
        let (w, h) = bridge.size;
        Some((
            self.program,
            *y,
            *uv,
            glow::TEXTURE_2D,
            (i32::from(w), i32::from(h)),
        ))
    }

    pub(super) fn retire(&mut self, gl: &glow::Context) {
        if let Some(bridge) = self.bridge.take() {
            bridge.release(gl);
        }
    }

    pub(super) fn destroy(mut self, gl: &glow::Context) {
        self.retire(gl);
    }
}
