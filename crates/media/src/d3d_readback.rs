//! 把显卡上的 NV12 纹理读回内存（系统接口胶水）。`mf.rs`（系统解码器）和 `d3d11dec.rs`（我们的 D3D11 解码器）共用。
//!
//! 为什么不用 Media Foundation 的 `Lock2D`（2026-12-05 办公室实机，Intel Iris Xe，QSV 编的码流）：
//! 2240×1400 一帧 4.7 MB，`Lock2D` 读回要 13 ms（约 360 MB/s），占总时间 90% 以上，DXVA 解码本身只要 0.9 ms，
//! 比 CPU 解码还慢。`Lock2D` 多半是直接读未缓存的显存映射，或被内部同步拖慢。
//! 这里照 FFmpeg 读回 D3D11 NV12 的做法：在显卡上把纹理拷进自己的 `D3D11_USAGE_STAGING` 纹理（CPU 可读，
//! 驱动会放在可缓存的内存里），`Map` 之后一次拷出亮度和色度。暂存纹理复用，尺寸变了才重建。
//!
//! 可选的 [`ReadbackMode::ViaDefault`]：先拷进一张普通（非数组）默认纹理，再拷进暂存纹理——有的驱动从纹理数组
//! 切片直接拷到暂存很慢，测量时对比用（`decode_latency`）。
//!
//! 只在 Windows 上编译；换算和裁剪的部分（[`crate::dec_surface::nv12_from_mapped`]）在 Linux 上有单元测试。

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::time::{Duration, Instant};

use peerdesk_core::frame::Nv12;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};

use crate::dec_surface::{nv12_from_mapped, ReadbackMode};
use crate::uswc_copy::{copy_plain, copy_streaming, streaming_available};

fn err(what: &str, e: &windows::core::Error) -> String {
    format!("{what}：{e}")
}

/// 缓存的一张纹理：属于哪个设备、多大。
struct Cached {
    texture: ID3D11Texture2D,
    device: *mut c_void,
    size: (u32, u32),
}

/// 读回用的暂存纹理（和可选的中间纹理）。一个解码器一个，只在解码线程上用。
pub struct StagingReader {
    via_default: bool,
    staging: Option<Cached>,
    intermediate: Option<Cached>,
    /// 从映射内存拷出的函数（普通，或 SSE4.1 流式读）。
    copy: fn(&mut [u8], &[u8]),
    /// 测量用：从发出拷贝到 `Map` 返回（等显卡拷完）累计的时间。
    map_wait: Duration,
    /// 测量用：CPU 从映射内存拷出累计的时间。
    cpu_copy: Duration,
}

// SAFETY: 里面的 COM 对象按多线程套间创建，可以在线程之间移动；设备打开了多线程保护，实际只在解码线程上用。
// `*mut c_void` 只是用来比较设备是不是同一个，从不解引用。
unsafe impl Send for StagingReader {}

impl std::fmt::Debug for StagingReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagingReader")
            .field("via_default", &self.via_default)
            .finish_non_exhaustive()
    }
}

/// 建一张 NV12 纹理（暂存用或中间用）。
fn make_texture(
    device: &ID3D11Device,
    size: (u32, u32),
    staging: bool,
) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: if staging {
            D3D11_USAGE_STAGING
        } else {
            D3D11_USAGE_DEFAULT
        },
        BindFlags: if staging {
            0
        } else {
            u32::try_from(D3D11_BIND_SHADER_RESOURCE.0).unwrap_or(0)
        },
        CPUAccessFlags: if staging {
            u32::try_from(D3D11_CPU_ACCESS_READ.0).unwrap_or(0)
        } else {
            0
        },
        MiscFlags: 0,
    };
    let mut tex: Option<ID3D11Texture2D> = None;
    // SAFETY: 描述完整填写，输出参数指向局部变量。
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }.map_err(|e| {
        err(
            &format!(
                "建{}纹理 {}×{}",
                if staging { "暂存" } else { "中间" },
                size.0,
                size.1
            ),
            &e,
        )
    })?;
    tex.ok_or_else(|| "CreateTexture2D 没有返回纹理".to_owned())
}

impl StagingReader {
    /// 按读回方式建（`Lock2d` 不该来这里：调用方走旧路径）。
    #[must_use]
    pub fn new(mode: ReadbackMode) -> Self {
        let streaming = mode == ReadbackMode::StagingStream;
        if streaming && !streaming_available() {
            log::warn!("Windows 解码读回：这台机器没有 SSE4.1，流式读拷贝改用普通拷贝");
        }
        Self {
            via_default: mode == ReadbackMode::ViaDefault,
            staging: None,
            intermediate: None,
            copy: if streaming {
                copy_streaming
            } else {
                copy_plain
            },
            map_wait: Duration::ZERO,
            cpu_copy: Duration::ZERO,
        }
    }

    /// 测量用：取走（等显卡拷完用的时间，CPU 拷出用的时间）。
    pub fn take_split(&mut self) -> (Duration, Duration) {
        (
            std::mem::take(&mut self.map_wait),
            std::mem::take(&mut self.cpu_copy),
        )
    }

    /// 取（或重建）一张和 `device`、`size` 对得上的纹理。
    fn ensure<'a>(
        slot: &'a mut Option<Cached>,
        device: &ID3D11Device,
        size: (u32, u32),
        staging: bool,
    ) -> Result<&'a ID3D11Texture2D, String> {
        let raw = device.as_raw();
        let fits = slot
            .as_ref()
            .is_some_and(|c| c.device == raw && c.size == size);
        if !fits {
            *slot = Some(Cached {
                texture: make_texture(device, size, staging)?,
                device: raw,
                size,
            });
        }
        slot.as_ref()
            .map(|c| &c.texture)
            .ok_or_else(|| "纹理没有建出来".to_owned())
    }

    /// 读回 `texture` 的第 `subresource` 个子资源（解码器输出的纹理数组里的一张）。`shown` 是去掉裁剪的画面尺寸。
    ///
    /// # Errors
    /// 纹理不是 NV12；建暂存纹理、拷贝、映射失败；映射出的内存和尺寸对不上。调用方改用别的读回方式并写明原因。
    pub fn read(
        &mut self,
        texture: &ID3D11Texture2D,
        subresource: u32,
        shown: (usize, usize),
    ) -> Result<Nv12, String> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: 输出参数指向局部变量。
        unsafe { texture.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_NV12 {
            return Err(format!("解码输出的纹理不是 NV12（格式 {}）", desc.Format.0));
        }
        let size = (desc.Width, desc.Height);
        // SAFETY: 取纹理所在的设备和它的立即上下文；设备开了多线程保护（见 mf.rs 的 d3d_device）。
        let (device, context) = unsafe {
            let device = texture.GetDevice().map_err(|e| err("取纹理的设备", &e))?;
            let context = device
                .GetImmediateContext()
                .map_err(|e| err("取设备上下文", &e))?;
            (device, context)
        };
        let staging = Self::ensure(&mut self.staging, &device, size, true)?.clone();
        let issued = Instant::now();
        if self.via_default {
            let mid = Self::ensure(&mut self.intermediate, &device, size, false)?.clone();
            // SAFETY: 两张纹理都在同一个设备上，尺寸、格式相同；整个子资源拷贝（不给区域）。
            unsafe {
                context.CopySubresourceRegion(&mid, 0, 0, 0, 0, texture, subresource, None);
                context.CopyResource(&staging, &mid);
            }
        } else {
            // SAFETY: 同上；暂存纹理和解码纹理尺寸、格式相同。
            unsafe {
                context.CopySubresourceRegion(&staging, 0, 0, 0, 0, texture, subresource, None);
            }
        }
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: 暂存纹理允许 CPU 读；`Map` 会等显卡拷完；输出参数指向局部变量。
        unsafe { context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped)) }
            .map_err(|e| err("映射暂存纹理", &e))?;
        self.map_wait += issued.elapsed();
        let copying = Instant::now();
        let pitch = usize::try_from(mapped.RowPitch).unwrap_or(0);
        let rows = usize::try_from(size.1).unwrap_or(0);
        let total = pitch.saturating_mul(rows).saturating_mul(3) / 2;
        let result = if mapped.pData.is_null() || pitch == 0 {
            Err("映射出的暂存纹理是空的".to_owned())
        } else {
            // SAFETY: `Map` 成功后 `pData` 指向至少 `RowPitch × 高 × 3/2` 字节（NV12：亮度 `高` 行，色度 `高/2` 行，
            // 行距相同），在 `Unmap` 之前有效；下面在 `Unmap` 之前就拷完。
            let bytes = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total) };
            nv12_from_mapped(bytes, pitch, rows, shown, self.copy)
        };
        self.cpu_copy += copying.elapsed();
        // SAFETY: 和上面的 `Map` 配对。
        unsafe { context.Unmap(&staging, 0) };
        result
    }
}
