//! 只把独立的 NV12 快照交给显示线程。解码器的 Rc<Slot>、参考帧和纹理数组绝不跨线程。
//! 同一立即上下文保证先拷贝再复用解码槽，先提交采样再复用快照。所有外部 Arc 释放后才能重写。

use std::sync::Arc;
use std::time::Instant;

use peerdesk_core::error::Error;
use peerdesk_core::frame::{GpuFrame, GpuHandle, Nv12};
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D10::ID3D10Multithread;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11ShaderResourceView, ID3D11Texture2D, D3D11_BIND_SHADER_RESOURCE,
    D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8_UNORM,
};

use crate::d3d_readback::StagingReader;
use crate::dec_surface::ReadbackMode;
use crate::{DirectState, DirectStatus};

const MAX_SNAPSHOTS: usize = 3;

#[derive(Debug)]
pub(crate) struct Pool {
    status: DirectStatus,
    slots: Vec<Arc<Snapshot>>,
    busy_frames: u64,
    resumed: bool,
}

#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) device: ID3D11Device,
    texture: ID3D11Texture2D,
    coded: (u32, u32),
    shown: (u16, u16),
    pub(crate) views: [Option<ID3D11ShaderResourceView>; 2],
    pub(crate) started: Instant,
    status: DirectStatus,
}

impl Pool {
    pub(crate) fn new(status: DirectStatus) -> Self {
        Self {
            status,
            slots: Vec::new(),
            busy_frames: 0,
            resumed: false,
        }
    }

    pub(super) fn disabled(&self) -> bool {
        self.status.state() == DirectState::Fallback
    }

    pub(crate) fn snapshot(
        &mut self,
        texture: &ID3D11Texture2D,
        slice: u32,
        shown: (usize, usize),
        size: (u16, u16),
        started: Instant,
    ) -> Option<Arc<Snapshot>> {
        if self.status.state() == DirectState::Fallback {
            return None;
        }
        if usize::from(size.0) > shown.0
            || usize::from(size.1) > shown.1
            || size.0 == 0
            || size.1 == 0
            || (size.0 | size.1) & 1 != 0
        {
            self.status.fallback("帧头与解码输出尺寸不符");
            return None;
        }
        let Some(slot) = self.status.snapshot_slot(&self.slots, MAX_SNAPSHOTS) else {
            if !self.disabled() {
                self.busy_frames = self.busy_frames.saturating_add(1);
                if self.busy_frames == 1 {
                    log::info!("D3D11 三张快照仍在使用，本帧读回，保留直显池");
                }
            }
            return None;
        };
        match self.copy(texture, slice, size, started, slot) {
            Ok(image) => {
                if self.busy_frames > 0 && !self.resumed {
                    self.resumed = true;
                    log::info!("D3D11 已重新提交快照，此前临时读回 {} 帧", self.busy_frames);
                }
                Some(image)
            }
            Err(why) => {
                self.status.fallback(&why);
                None
            }
        }
    }

    fn copy(
        &mut self,
        source: &ID3D11Texture2D,
        slice: u32,
        size: (u16, u16),
        started: Instant,
        slot: usize,
    ) -> Result<Arc<Snapshot>, String> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: 输出参数指向栈变量。source 在拷贝命令提交前仍由解码器持有。
        unsafe { source.GetDesc(&mut desc) };
        if desc.Format != DXGI_FORMAT_NV12
            || desc.ArraySize <= slice
            || desc.MipLevels != 1
            || desc.SampleDesc.Count != 1
            || desc.Width < u32::from(size.0)
            || desc.Height < u32::from(size.1)
        {
            return Err("不支持该解码纹理的格式或尺寸".into());
        }
        // SAFETY: 从源纹理取得同一设备的立即上下文，首次发布前检查多线程保护。
        let device = unsafe { source.GetDevice() }.map_err(|e| e.to_string())?;
        let context = unsafe { device.GetImmediateContext() }.map_err(|e| e.to_string())?;
        let coded = (desc.Width, desc.Height);
        let image = if slot < self.slots.len() {
            let entry = self.slots.get_mut(slot).ok_or("无法复用快照")?;
            if entry.device != device || entry.coded != coded {
                *entry = Arc::new(Snapshot::new(device, desc, started, self.status.clone())?);
            }
            entry
        } else {
            let image = Snapshot::new(device, desc, started, self.status.clone())?;
            self.slots.push(Arc::new(image));
            self.slots.last_mut().ok_or("无法取得快照")?
        };
        let dst = Arc::get_mut(image).ok_or("快照仍在使用")?;
        dst.started = started;
        dst.shown = size;
        // SAFETY: 同一设备、同尺寸同格式、切片有效。拷全子资源，UV 从编码高度处开始。
        unsafe { context.CopySubresourceRegion(&dst.texture, 0, 0, 0, 0, source, slice, None) };
        Ok(image.clone())
    }
}

impl Snapshot {
    fn new(
        device: ID3D11Device,
        mut desc: D3D11_TEXTURE2D_DESC,
        started: Instant,
        status: DirectStatus,
    ) -> Result<Self, String> {
        // SAFETY: 在解码线程打开保护，只有确认成功才允许别的线程访问立即上下文。
        unsafe {
            let context = device.GetImmediateContext().map_err(|e| e.to_string())?;
            let mt = context
                .cast::<ID3D10Multithread>()
                .or_else(|_| device.cast())
                .map_err(|e| format!("无法保护立即上下文：{e}"))?;
            if !mt.GetMultithreadProtected().as_bool() {
                let _ = mt.SetMultithreadProtected(true);
                if !mt.GetMultithreadProtected().as_bool() {
                    return Err("D3D11 不支持多线程保护".into());
                }
            }
        }
        desc.ArraySize = 1;
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.BindFlags = D3D11_BIND_SHADER_RESOURCE.0.cast_unsigned();
        desc.CPUAccessFlags = 0;
        desc.MiscFlags = 0;
        let mut texture = None;
        // SAFETY: 只创建普通单张 NV12 纹理，不继承解码器绑定或共享标志。
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(|e| format!("无法创建 NV12 快照：{e}"))?;
        let texture = texture.ok_or("未返回 NV12 快照")?;
        let view = |format: DXGI_FORMAT| -> Result<_, String> {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut out = None;
            // SAFETY: NV12 平面按 D3D11.1 规范用 R8 / R8G8 取样，只使用 mip 0。
            unsafe { device.CreateShaderResourceView(&texture, Some(&desc), Some(&mut out)) }
                .map_err(|e| format!("无法读取 NV12 平面：{e}"))?;
            out.ok_or_else(|| "没有返回 NV12 平面".to_owned())
        };
        let views = [
            Some(view(DXGI_FORMAT_R8_UNORM)?),
            Some(view(DXGI_FORMAT_R8G8_UNORM)?),
        ];
        Ok(Self {
            device,
            texture,
            coded: (desc.Width, desc.Height),
            shown: (0, 0),
            views,
            started,
            status,
        })
    }

    pub(crate) fn activate(&self) {
        self.status.activate();
    }

    pub(crate) fn disable(&self, why: &str) {
        self.status.fallback(why);
    }

    pub(crate) fn disabled(&self) -> bool {
        self.status.state() == DirectState::Fallback
    }
}

impl GpuFrame for Snapshot {
    fn size(&self) -> (u16, u16) {
        self.shown
    }

    fn handle(&self) -> GpuHandle {
        // 解码快照只给本模块的显示管线，不作为外部共享采集纹理。
        GpuHandle::None
    }

    fn read_nv12(&self) -> Result<Nv12, Error> {
        let shown = (usize::from(self.shown.0), usize::from(self.shown.1));
        StagingReader::new(ReadbackMode::Staging)
            .read(&self.texture, 0, shown)
            .map_err(|why| {
                log::warn!("D3D11 显示快照读回失败：{why}");
                Error::Inconsistent("D3D11 显示快照读回失败")
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
        D3D11_SUBRESOURCE_DATA,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

    #[test]
    #[ignore = "需要支持 NV12 SRV 的 Windows D3D11 WARP"]
    fn warp_same_frame_readback_preserves_crop_slice_lifetime_and_backpressure() {
        let mut device = None;
        // SAFETY: WARP 不指定适配器，输出参数有效。
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )
        }
        .unwrap();
        let device = device.unwrap();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 32,
            Height: 16,
            ArraySize: 2,
            MipLevels: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            ..Default::default()
        };
        let blank = [0u8; 32 * 24];
        let pixels: Vec<_> = (0..32 * 24)
            .map(|i| u8::try_from((i * 37 + 17) % 256).unwrap())
            .collect();
        let source = |data: &[u8]| D3D11_SUBRESOURCE_DATA {
            pSysMem: data.as_ptr().cast(),
            SysMemPitch: 32,
            SysMemSlicePitch: 0,
        };
        let data = [source(&blank), source(&pixels)];
        let mut texture = None;
        // SAFETY: 两个切片均按 32 字节一行，16 行亮度、8 行色度，创建期间持续有效。
        unsafe { device.CreateTexture2D(&desc, Some(data.as_ptr()), Some(&mut texture)) }.unwrap();
        let texture = texture.unwrap();
        let status = DirectStatus::default();
        status.request(Some(true));
        let mut pool = Pool::new(status.clone());
        let capture =
            |pool: &mut Pool| pool.snapshot(&texture, 1, (32, 16), (26, 10), Instant::now());
        let reference = StagingReader::new(ReadbackMode::Staging)
            .read(&texture, 1, (26, 10))
            .unwrap();
        let original = capture(&mut pool).unwrap();
        // SAFETY: 模拟解码器立刻复用同一切片，旧快照必须保持不变。
        unsafe {
            device.GetImmediateContext().unwrap().UpdateSubresource(
                &texture,
                1,
                None,
                blank.as_ptr().cast(),
                32,
                0,
            );
        }
        let replacement = capture(&mut pool).unwrap();
        assert_eq!(original.read_nv12().unwrap(), reference);
        assert_ne!(replacement.read_nv12().unwrap(), reference);
        drop(replacement);
        let b = capture(&mut pool).unwrap();
        let _c = capture(&mut pool).unwrap();
        assert_eq!(pool.slots.len(), MAX_SNAPSHOTS);
        status.activate();
        assert!(capture(&mut pool).is_none());
        assert!(!pool.disabled());
        assert_eq!(pool.busy_frames, 1);
        assert!(!pool.resumed);
        assert!(!original.disabled());
        assert_eq!(status.state(), DirectState::Active);
        drop(b);
        let recovered = capture(&mut pool).unwrap();
        assert!(pool.resumed);
        assert_eq!(pool.slots.len(), MAX_SNAPSHOTS);
        assert_ne!(recovered.read_nv12().unwrap(), reference);
        assert_eq!(original.read_nv12().unwrap(), reference);
        assert!(pool
            .snapshot(&texture, 1, (32, 16), (33, 10), Instant::now())
            .is_none());
        assert!(pool.disabled());
        assert!(original.disabled());
        assert_eq!(status.state(), DirectState::Fallback);
        drop(pool);
        assert_eq!(original.read_nv12().unwrap(), reference);
    }
}
