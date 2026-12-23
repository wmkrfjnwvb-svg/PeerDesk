#![allow(unsafe_code)]
use crate::desktop_update::Update;
use windows::Win32::Graphics::Direct3D11::{ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX};

/// 源是本帧的完整桌面，目标是独立的同尺寸 BGRA 纹理。所有更新都在 ReleaseFrame 之前提交。
pub(crate) fn copy_regions(
    ctx: &ID3D11DeviceContext,
    dst: &ID3D11Texture2D,
    src: &ID3D11Texture2D,
    plan: &Update,
    cpu: bool,
) {
    for r in plan.copies(cpu) {
        let area = D3D11_BOX {
            left: u32::from(r.x),
            top: u32::from(r.y),
            front: 0,
            right: u32::from(r.x + r.w),
            bottom: u32::from(r.y + r.h),
            back: 1,
        };
        // SAFETY: plan 的坐标已按源和目标的共同尺寸检查，两个资源不同。
        unsafe { ctx.CopySubresourceRegion(dst, 0, area.left, area.top, 0, src, 0, Some(&area)) };
    }
}
