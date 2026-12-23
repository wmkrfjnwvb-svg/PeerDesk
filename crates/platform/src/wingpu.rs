//! Windows 采集的显卡通路（系统胶水）：桌面复制的 BGRA 画面在显卡里拷一份，用显卡的视频处理器
//! （`ID3D11VideoProcessor`）转成 NV12、缩到编码尺寸，交出显卡画面；CPU 不碰像素。
//!
//! 依据（`docs/research/K-pipeline.md` P15）：微软 Learn 的 Video Processor / `VideoProcessorBlt` 文档；
//! FFmpeg `libavfilter/vf_scale_d3d11.c`（同样的接口）；Sunshine `src/platform/windows/display_vram.cpp`
//! （桌面复制的纹理先 `CopyResource` 再转换，因为它只在 `ReleaseFrame` 之前有效）。
//!
//! 颜色：输入按 sRGB 全范围，输出 BT.601 有限范围（`DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601`），
//! 和全链路一致（macOS 采集、解码端、界面着色器都按 BT.601）。默认值不可靠（FFmpeg 不设，结果看驱动），
//! 这里显式设。
//!
//! 交给编码器（`peerdesk_media` 的 Media Foundation 编码器有自己的 D3D11 设备）：NV12 纹理建成**共享纹理**
//! （NT 句柄 + 键控互斥锁，照 Chrome `media/base/win/mf_helpers.cc` 给编码器的纹理），编码器在同一块显卡上时
//! 在它的设备上打开、拷进它自己的纹理，不读回内存。同步：转换在拿着锁时交给显卡、交完放开锁之后才交出这一帧；
//! 谁要读都先拿锁（见 [`lock`]），显卡按拿锁的先后做各个设备的命令。建不了共享纹理时（驱动不支持）写一次日志，
//! 之后建普通纹理，编码器读回。
//!
//! 软件编码（或编码器在另一块显卡上）时 [`WinFrame`] 读回一次 NV12（只拷贝）。
//! 只在 Windows 上编译，覆盖率统计不含这个文件，由 Windows 实机测试验证。

#![allow(unsafe_code)]

use std::mem::ManuallyDrop;
use std::sync::{Arc, OnceLock};

use peerdesk_core::frame::{Frame, GpuFrame, GpuHandle, Nv12};
use peerdesk_core::screen::Screen;
use peerdesk_media::gpu_quirks::Workarounds;
use windows::core::Interface;
use windows::Win32::Foundation::{CloseHandle, HANDLE, RECT, S_OK};
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoContext1, ID3D11VideoDevice,
    ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CPU_ACCESS_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX, D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_TEX2D_VPIV,
    D3D11_TEX2D_VPOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT, D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIKeyedMutex, IDXGIResource1, DXGI_SHARED_RESOURCE_READ, DXGI_SHARED_RESOURCE_WRITE,
};

/// 建不了共享纹理的原因（整个进程只记一次：之后都建普通纹理，编码器读回）。
static SHARE_OFF: OnceLock<String> = OnceLock::new();

fn share_off(why: &str) {
    if SHARE_OFF.set(why.to_owned()).is_ok() {
        log::warn!(
            "采集的画面不能共享给编码器（{why}）：编码器在显卡上直接取画面这条路用不了，改为读回内存再交"
        );
    }
}

/// 键控互斥锁用的键：谁都用 0（拿到就用、用完放回 0），和 Chrome `media/base/win/mf_helpers.cc` 一样。
const KEY: u64 = 0;
/// 等锁最多这么久（Chrome 用 100 ms）。
const LOCK_MS: u32 = 100;

/// 拿键控互斥锁。不用 `AcquireSync` 的封装：它把等超时（`WAIT_TIMEOUT`）、对方没放锁就没了（`WAIT_ABANDONED`）
/// 都当成功（这两个不是错误码），而没拿到锁时运行时会**悄悄丢掉**之后对这张纹理的命令。所以直接调接口、只认 `S_OK`。
fn acquire(mutex: &IDXGIKeyedMutex, timeout_ms: u32) -> windows::core::HRESULT {
    // SAFETY: 接口有效；直接调它虚表里的 AcquireSync（和封装调的是同一个函数），参数是常量。
    unsafe { (Interface::vtable(mutex).AcquireSync)(Interface::as_raw(mutex), KEY, timeout_ms) }
}

fn lock(mutex: &IDXGIKeyedMutex) -> Result<(), String> {
    let hr = acquire(mutex, LOCK_MS);
    if hr == S_OK {
        Ok(())
    } else {
        Err(format!("{LOCK_MS} ms 内拿不到纹理的锁（0x{:08x}）", hr.0))
    }
}

/// 共享句柄（NT 句柄），输出纹理销毁时关掉。
struct SharedHandle(HANDLE);

impl Drop for SharedHandle {
    fn drop(&mut self) {
        // SAFETY: 句柄是 CreateSharedHandle 给的、只归这里，只关这一次；打开过它的设备各自拿着自己的引用，不受影响。
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// 显卡上的格式转换和缩放：桌面尺寸 `src` 的 BGRA → 编码尺寸 `dst` 的 NV12。
pub(crate) struct GpuConverter {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    video: ID3D11VideoDevice,
    video_ctx: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    outputs: crate::output_pool::OutputPool<WinFrame>,
    /// 桌面画面的拷贝（桌面复制给的纹理只在 ReleaseFrame 之前有效）。
    copy: ID3D11Texture2D,
    src: (u32, u32),
    dst: (u16, u16),
    luid: u64,
}

impl GpuConverter {
    /// 在采集用的设备上建转换器。显卡不支持时返回原因，调用方改在 CPU 上转（并写日志）。
    pub(crate) fn new(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        luid: u64,
        src: (u32, u32),
        dst: (u16, u16),
    ) -> Result<Self, String> {
        Self::with_desktop(device, ctx, luid, src, dst, None)
    }

    /// 同一设备上切换输出尺寸时保留原始 BGRA，不重新申请整屏纹理。
    pub(crate) fn resized(&self, dst: (u16, u16)) -> Result<Self, String> {
        Self::with_desktop(
            &self.device,
            &self.ctx,
            self.luid,
            self.src,
            dst,
            Some(self.copy.clone()),
        )
    }

    fn with_desktop(
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        luid: u64,
        src: (u32, u32),
        dst: (u16, u16),
        desktop: Option<ID3D11Texture2D>,
    ) -> Result<Self, String> {
        // 驱动问题清单（移植自 Chromium `gpu/config/gpu_driver_bug_list.json`，BSD-3-Clause，见 THIRD_PARTY_NOTICES.md）：
        // 这块显卡的视频处理器做颜色转换或缩放有问题时不用，调用方改在 CPU 上转（并写日志）
        if luid != 0 {
            if let Some((card, verdict)) = peerdesk_media::gpu_workarounds(luid) {
                let scaling = src != (u32::from(dst.0), u32::from(dst.1));
                let flags = verdict.flags;
                let broken = if flags.contains(Workarounds::NO_GPU_COLOR_CONVERT) {
                    Some("颜色转换")
                } else if scaling && flags.contains(Workarounds::NO_VIDEO_PROCESSOR_SCALING) {
                    Some("缩放")
                } else {
                    None
                };
                if let Some(what) = broken {
                    return Err(format!(
                        "驱动问题清单说 {card} 的视频处理器做{what}有问题，改在 CPU 上转（{}）",
                        verdict.lines().join("；")
                    ));
                }
            }
        }
        let video: ID3D11VideoDevice = device
            .cast()
            .map_err(|e| format!("设备不支持视频处理（{e}）"))?;
        let video_ctx: ID3D11VideoContext1 = ctx
            .cast()
            .map_err(|e| format!("设备上下文不支持视频处理（{e}）"))?;
        // 采集线程转换、编码线程读回和编码：同一个设备在两个线程上用，打开多线程保护
        if let Ok(mt) = device.cast::<ID3D10Multithread>() {
            // SAFETY: 只是打开设备的多线程保护。
            let _ = unsafe { mt.SetMultithreadProtected(true) };
        }
        let rate = DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: src.0,
            InputHeight: src.1,
            OutputFrameRate: rate,
            OutputWidth: u32::from(dst.0),
            OutputHeight: u32::from(dst.1),
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        // SAFETY: 描述是完整填写的局部变量；返回的对象由本结构持有。
        let enumerator = unsafe { video.CreateVideoProcessorEnumerator(&desc) }
            .map_err(|e| format!("建视频处理器枚举（{e}）"))?;
        for (format, need, what) in [
            (
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0,
                "输入 BGRA",
            ),
            (
                DXGI_FORMAT_NV12,
                D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0,
                "输出 NV12",
            ),
        ] {
            // SAFETY: 只是查询。
            let support = unsafe { enumerator.CheckVideoProcessorFormat(format) }
                .map_err(|e| format!("查询视频处理格式（{e}）"))?;
            let need = u32::try_from(need).unwrap_or(0);
            if support & need == 0 {
                return Err(format!("显卡的视频处理器不支持{what}"));
            }
        }
        // SAFETY: 枚举是上面建的。
        let processor = unsafe { video.CreateVideoProcessor(&enumerator, 0) }
            .map_err(|e| format!("建视频处理器（{e}）"))?;
        let src_rect = rect(src.0, src.1);
        let dst_rect = rect(u32::from(dst.0), u32::from(dst.1));
        // SAFETY: 处理器是上面建的；矩形是局部变量。
        unsafe {
            video_ctx.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            video_ctx.VideoProcessorSetStreamColorSpace1(
                &processor,
                0,
                DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            );
            video_ctx.VideoProcessorSetOutputColorSpace1(
                &processor,
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
            );
            video_ctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&src_rect));
            video_ctx.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dst_rect));
            video_ctx.VideoProcessorSetOutputTargetRect(&processor, true, Some(&dst_rect));
        }
        let copy = match desktop {
            Some(copy) => copy,
            None => texture(
                device,
                src,
                DXGI_FORMAT_B8G8R8A8_UNORM,
                D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0,
                0,
            )?,
        };
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        // SAFETY: 输入纹理与枚举属于同一设备，在本转换器的整个生命周期内不变。
        let mut input = None;
        unsafe {
            video.CreateVideoProcessorInputView(&copy, &enumerator, &in_desc, Some(&mut input))
        }
        .map_err(|e| format!("建视频处理输入（{e}）"))?;
        Ok(Self {
            device: device.clone(),
            ctx: ctx.clone(),
            video,
            video_ctx,
            enumerator,
            processor,
            input: input.ok_or("没有建出视频处理输入")?,
            outputs: crate::output_pool::OutputPool::nv12(dst),
            copy,
            src,
            dst,
            luid,
        })
    }

    /// 桌面尺寸和编码尺寸。
    pub(crate) const fn sizes(&self) -> ((u32, u32), (u16, u16)) {
        (self.src, self.dst)
    }

    /// 保留原始 BGRA 纹理的引用，供当前采集线程在原位更新矩形。
    pub(crate) fn desktop(&self) -> ID3D11Texture2D {
        self.copy.clone()
    }

    /// 拷下桌面复制交来的画面（在 ReleaseFrame 之前调用）。
    pub(crate) fn copy_desktop(&self, desktop: &ID3D11Texture2D) {
        // SAFETY: 两个纹理尺寸、格式相同（调用方按桌面尺寸建的转换器），都在同一个设备上。
        unsafe { self.ctx.CopyResource(&self.copy, desktop) };
    }

    /// 新输出仍走原共享纹理或普通纹理路径，输出视图与纹理一起复用。
    fn new_output(&self) -> Result<Arc<WinFrame>, String> {
        let size = (u32::from(self.dst.0), u32::from(self.dst.1));
        let plain = || {
            texture(
                &self.device,
                size,
                DXGI_FORMAT_NV12,
                D3D11_BIND_RENDER_TARGET.0,
                0,
            )
        };
        let (nv12, share) = if SHARE_OFF.get().is_some() {
            (plain()?, None)
        } else {
            match shared_texture(&self.device, size) {
                Ok((tex, share)) => (tex, Some(share)),
                Err(why) => {
                    share_off(&why);
                    (plain()?, None)
                }
            }
        };
        let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut output = None;
        // SAFETY: 纹理、枚举都在同一个设备上；描述和输出参数是局部变量。
        unsafe {
            self.video
                .CreateVideoProcessorOutputView(
                    &nv12,
                    &self.enumerator,
                    &out_desc,
                    Some(&mut output),
                )
                .map_err(|e| format!("建视频处理输出（{e}）"))?;
        }
        Ok(Arc::new(WinFrame {
            output: output.ok_or("没有建出视频处理输出")?,
            texture: nv12,
            device: self.device.clone(),
            ctx: self.ctx.clone(),
            luid: self.luid,
            size: self.dst,
            share,
        }))
    }

    /// 缓存只说明用户态已无人持有，跨设备命令还可能在飞。共享纹理必须立即拿到
    /// 键控锁才能复用，否则丢弃缓存项并按原路径申请新纹理，不等编码器。
    pub(crate) fn convert(&self) -> Result<(Arc<WinFrame>, bool), String> {
        let idle = self.outputs.take_idle().filter(|f| {
            f.share
                .as_ref()
                .is_none_or(|s| acquire(&s.mutex, 0) == S_OK)
        });
        let reused = idle.is_some();
        let frame = match idle {
            Some(frame) => frame,
            None => self.new_output()?,
        };
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ..D3D11_VIDEO_PROCESSOR_STREAM::default()
        };
        // SAFETY: 处理器、输出视图、输入视图都有效；结构里多持有的输入视图引用在下面释放。
        let blt = unsafe {
            self.video_ctx.VideoProcessorBlt(
                &self.processor,
                &frame.output,
                0,
                std::slice::from_ref(&stream),
            )
        };
        // SAFETY: 上面放进去的引用只释放这一次。
        unsafe { ManuallyDrop::drop(&mut stream.pInputSurface) };
        if let Some(share) = &frame.share {
            // SAFETY: 只是把已经交的命令提交给显卡，不等；之后放开写入前拿的锁（只放这一次）。
            // 放不开（不会发生：锁是这个设备刚拿的）时这一帧报错，别的设备拿不到锁、也就不会读到它。
            unsafe {
                self.ctx.Flush();
                share
                    .mutex
                    .ReleaseSync(KEY)
                    .map_err(|e| format!("放开共享纹理的锁（{e}）"))?;
            }
        }
        blt.map_err(|e| format!("显卡转换颜色和缩放（{e}）"))?;
        self.outputs.track(&frame);
        Ok((frame, reused))
    }
}

/// 共享纹理的锁和句柄。
struct Share {
    mutex: IDXGIKeyedMutex,
    handle: SharedHandle,
}

/// 建一张共享的 NV12 纹理（NT 句柄 + 键控互斥锁，照 Chrome `mf_helpers.cc` 给编码器的纹理），建好时已经拿着锁。
fn shared_texture(
    device: &ID3D11Device,
    size: (u32, u32),
) -> Result<(ID3D11Texture2D, Share), String> {
    let misc = D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0;
    let tex = texture(
        device,
        size,
        DXGI_FORMAT_NV12,
        D3D11_BIND_RENDER_TARGET.0,
        misc,
    )
    .map_err(|why| format!("建共享的 NV12 纹理：{why}"))?;
    let mutex: IDXGIKeyedMutex = tex
        .cast()
        .map_err(|e| format!("共享纹理没有键控互斥锁（{e}）"))?;
    let resource: IDXGIResource1 = tex
        .cast()
        .map_err(|e| format!("共享纹理不支持 NT 句柄（{e}）"))?;
    // 编码器只读它，但要拿锁：读写都给，免得哪家驱动拿锁要写权限
    let access = DXGI_SHARED_RESOURCE_READ.0 | DXGI_SHARED_RESOURCE_WRITE.0;
    // SAFETY: 不给安全属性和名字（只在本进程里用）；句柄交给 SharedHandle，由它关。
    let handle =
        unsafe { resource.CreateSharedHandle(None, access, windows::core::PCWSTR::null()) }
            .map(SharedHandle)
            .map_err(|e| format!("建共享句柄（{e}）"))?;
    lock(&mutex)?;
    Ok((tex, Share { mutex, handle }))
}

fn rect(w: u32, h: u32) -> RECT {
    RECT {
        left: 0,
        top: 0,
        right: i32::try_from(w).unwrap_or(i32::MAX),
        bottom: i32::try_from(h).unwrap_or(i32::MAX),
    }
}

/// 在显卡上建一张纹理（`misc`：共享等标志，普通纹理为 0）。
fn texture(
    device: &ID3D11Device,
    (w, h): (u32, u32),
    format: DXGI_FORMAT,
    bind: i32,
    misc: i32,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: u32::try_from(bind).unwrap_or(0),
        CPUAccessFlags: 0,
        MiscFlags: u32::try_from(misc).unwrap_or(0),
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    // SAFETY: 描述完整填写，输出参数指向局部变量。
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }
        .map_err(|e| format!("建纹理 {w}×{h}（{e}）"))?;
    tex.ok_or_else(|| "CreateTexture2D 没有返回纹理".to_owned())
}

/// 显卡里的一帧 NV12（编码尺寸）。硬件编码器在同一块显卡上时在显卡上取（共享纹理）；否则读回一次。
pub(crate) struct WinFrame {
    output: ID3D11VideoProcessorOutputView,
    texture: ID3D11Texture2D,
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    luid: u64,
    size: (u16, u16),
    /// 共享纹理的锁和句柄（建不了共享纹理时为 `None`）。
    share: Option<Share>,
}

impl std::fmt::Debug for WinFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinFrame")
            .field("size", &self.size)
            .field("luid", &self.luid)
            .field("shared", &self.share.is_some())
            .finish_non_exhaustive()
    }
}

// SAFETY: D3D11 设备是线程安全的；立即上下文在两个线程（采集、编码）上用，设备打开了多线程保护
// （GpuConverter::new）；交给下游的纹理只读，重新写入前先确认 Arc 独占，跨设备访问还要拿键控锁。
// 输出视图只在采集线程上用于写入，NT 句柄由纹理持有直至销毁。
unsafe impl Send for WinFrame {}
// SAFETY: 同上。
unsafe impl Sync for WinFrame {}

impl GpuFrame for WinFrame {
    fn size(&self) -> (u16, u16) {
        self.size
    }

    fn handle(&self) -> GpuHandle {
        GpuHandle::D3d11Texture {
            texture: self.texture.as_raw().cast_const(),
            adapter_luid: self.luid,
            shared: self
                .share
                .as_ref()
                .map_or(std::ptr::null(), |s| s.handle.0 .0.cast_const()),
        }
    }

    fn read_nv12(&self) -> Result<Nv12, peerdesk_core::Error> {
        let fail = |_| peerdesk_core::Error::Inconsistent("显卡画面读不回来");
        let (w, h) = (u32::from(self.size.0), u32::from(self.size.1));
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: u32::try_from(D3D11_CPU_ACCESS_READ.0).unwrap_or(0),
            MiscFlags: 0,
        };
        let mut staging: Option<ID3D11Texture2D> = None;
        // SAFETY: 描述完整填写，输出参数指向局部变量。
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut staging)) }.map_err(fail)?;
        let staging = staging.ok_or(peerdesk_core::Error::Inconsistent("没有建出读回用的纹理"))?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // 共享纹理要先拿锁再拷：没拿锁时运行时会悄悄丢掉这次拷贝，读回来的是没写过的显存
        if let Some(share) = &self.share {
            lock(&share.mutex).map_err(|_| {
                peerdesk_core::Error::Inconsistent("显卡画面读不回来（拿不到纹理的锁）")
            })?;
        }
        // SAFETY: 两个纹理同尺寸、同格式、同设备；staging 允许 CPU 读，输出参数指向局部变量。
        // 拷贝命令交了就放锁（只放上面拿的这一次）：Map 等的是拷进 staging，和共享纹理的锁无关。
        unsafe {
            self.ctx.CopyResource(&staging, &self.texture);
            self.share
                .as_ref()
                .map_or(Ok(()), |s| s.mutex.ReleaseSync(KEY))
                .map_err(fail)?;
            self.ctx
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(fail)?;
        }
        let pitch = usize::try_from(mapped.RowPitch).unwrap_or(0);
        let rows = usize::from(self.size.1);
        let result = if mapped.pData.is_null() {
            Err(peerdesk_core::Error::Inconsistent("显卡画面读不回来"))
        } else {
            // SAFETY: NV12 映射出来是 亮度 行宽×高 字节、紧接着色度 行宽×高/2 字节，Unmap 之前有效。
            let bytes = unsafe {
                std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * rows * 3 / 2)
            };
            let (y, uv) = bytes.split_at(pitch * rows);
            Nv12::from_planes(self.size.0, self.size.1, y, pitch, uv, pitch)
        };
        // SAFETY: 与上面成功的 Map 配对。
        unsafe { self.ctx.Unmap(&staging, 0) };
        result
    }
}

/// 测量用（会话里不用）：把 CPU 上的一幅画面放进显卡（BGRA 纹理，和桌面复制交来的一样），用采集同一个
/// [`GpuConverter`] 转成 NV12，交出和采集一模一样的显卡画面（共享纹理、显卡的 LUID）。
/// 显卡是第一块硬件显卡，不要显示器、不用桌面复制（测量机器的运行程序在会话 0，没有显示输出）。
/// 不缩放：编码尺寸就是画面尺寸。
pub struct TextureSource {
    ctx: ID3D11DeviceContext,
    desktop: ID3D11Texture2D,
    converter: GpuConverter,
    size: (u16, u16),
}

impl std::fmt::Debug for TextureSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextureSource")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl TextureSource {
    /// 在第一块硬件显卡上准备 `size`（宽高是偶数）的画面。
    ///
    /// # Errors
    /// 没有硬件显卡、建不了设备，或者显卡做不了转换。
    pub fn open(size: (u16, u16)) -> Result<Self, String> {
        let (device, ctx, luid) = crate::windows::adapter_device().map_err(|e| e.to_string())?;
        let src = (u32::from(size.0), u32::from(size.1));
        let converter = GpuConverter::new(&device, &ctx, luid, src, size)?;
        let desktop = texture(
            &device,
            src,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0,
            0,
        )?;
        Ok(Self {
            ctx,
            desktop,
            converter,
            size,
        })
    }

    /// 一幅画面（尺寸和打开时一样）放进显卡，按采集的步骤（拷下桌面、转换）交出一帧显卡画面。
    ///
    /// # Errors
    /// 尺寸不对，或者显卡转换失败。
    pub fn frame(&self, screen: &Screen) -> Result<Frame, String> {
        if (screen.width(), screen.height()) != self.size {
            return Err(format!(
                "画面 {}×{} 和打开时的 {}×{} 不一样",
                screen.width(),
                screen.height(),
                self.size.0,
                self.size.1
            ));
        }
        // `0x00RRGGBB` 在内存里（小端）是 B、G、R、0，就是 BGRA；透明度补成不透明，和桌面一样
        let pixels: Vec<u32> = screen.pixels().iter().map(|p| p | 0xff00_0000).collect();
        let pitch = u32::from(self.size.0) * 4;
        if pixels.len() != usize::from(self.size.0) * usize::from(self.size.1) {
            return Err("画面的像素数和尺寸对不上".to_owned());
        }
        // SAFETY: 纹理是这个尺寸的 BGRA；数据是宽×高个紧排的 4 字节像素（上面查过个数），每行 pitch 字节，调用期间有效。
        unsafe {
            self.ctx
                .UpdateSubresource(&self.desktop, 0, None, pixels.as_ptr().cast(), pitch, 0);
        }
        self.converter.copy_desktop(&self.desktop);
        Ok(Frame::Gpu(self.converter.convert()?.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只上传一次原图。来回切换分辨率后，逐像素对比原尺寸画面，不能从半尺寸插值。
    #[test]
    #[ignore = "需要 Windows D3D11 硬件视频处理器"]
    #[allow(clippy::unwrap_used)]
    fn static_desktop_retains_native_detail() {
        let native = (1440, 900);
        let source = TextureSource::open(native).unwrap();
        let mut screen = Screen::new(native.0, native.1, 0);
        for x in (0..native.0).step_by(2) {
            screen.fill(x, 0, 1, native.1, 0x00ff_ffff);
        }
        let original = source.frame(&screen).unwrap().to_screen().unwrap();
        let half = source.converter.resized((720, 450)).unwrap();
        assert_eq!(half.convert().unwrap().0.size(), (720, 450));
        let restored = half.resized(native).unwrap();
        let frame = Frame::Gpu(restored.convert().unwrap().0);
        assert_eq!(frame.size(), native);
        assert!(original.pixels().iter().any(|&p| p != 0));
        assert_eq!(original.diff(&frame.to_screen().unwrap()), 0);
    }
}
