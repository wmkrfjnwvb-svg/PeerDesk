//! Only the decoder may construct a Surface. Keep the CVPixelBuffer itself alive:
//! retaining its IOSurface alone does not keep VideoToolbox from recycling the pixels.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use peerdesk_core::{
    error::Error,
    frame::{GpuFrame, GpuHandle, Nv12},
};

use super::{
    read_nv12, CFRelease, CFRetain, CFTypeRef, CVPixelBufferGetHeight,
    CVPixelBufferGetHeightOfPlane, CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth, CVPixelBufferGetWidthOfPlane,
    CVPixelBufferLockBaseAddress, CVPixelBufferUnlockBaseAddress, Output, LOCK_READ_ONLY,
    PIXEL_NV12,
};

#[derive(Debug)]
pub(crate) struct Surface {
    image: CFTypeRef,
    surface: CFTypeRef,
    size: (u16, u16),
    enabled: Arc<AtomicBool>,
    reader: Mutex<()>,
    pub(crate) started: std::time::Instant,
}

// SAFETY: CoreFoundation retains/releases are thread-safe. The decoder hands out
// immutable frames. CPU reads are serialized and the GL context is never stored here.
unsafe impl Send for Surface {}
// SAFETY: All users share the same retained, read-only image. The only mutable
// state shared with the decoder is the atomic fallback flag.
unsafe impl Sync for Surface {}

impl Surface {
    /// SAFETY: image is a valid CVPixelBuffer for the duration of the callback.
    pub(super) unsafe fn retain(
        image: CFTypeRef,
        size: (u16, u16),
        enabled: &Arc<AtomicBool>,
        started: std::time::Instant,
    ) -> Option<Self> {
        // One reference belongs to the slot, one more per distinct retained buffer.
        // A blocked window must not pin the entire decoder pool.
        if !enabled.load(Ordering::Relaxed) || Arc::strong_count(enabled) > 6 {
            return None;
        }
        let (w, h) = (usize::from(size.0), usize::from(size.1));
        if w == 0 || h == 0 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
            return None;
        }
        // SAFETY: metadata access needs no CPU base-address lock. Check the plane
        // count before reading plane metadata. Cropped frames take the old path.
        unsafe {
            if CVPixelBufferGetPixelFormatType(image) != PIXEL_NV12
                || CVPixelBufferGetPlaneCount(image) != 2
                || CVPixelBufferGetWidth(image) != w
                || CVPixelBufferGetHeight(image) != h
                || CVPixelBufferGetWidthOfPlane(image, 0) != w
                || CVPixelBufferGetHeightOfPlane(image, 0) != h
                || CVPixelBufferGetWidthOfPlane(image, 1) != w / 2
                || CVPixelBufferGetHeightOfPlane(image, 1) != h / 2
            {
                return None;
            }
            let surface = CVPixelBufferGetIOSurface(image);
            if surface.is_null() {
                return None;
            }
            Some(Self {
                image: CFRetain(image),
                surface,
                size,
                enabled: Arc::clone(enabled),
                reader: Mutex::new(()),
                started,
            })
        }
    }

    pub(crate) fn io_surface(&self) -> CFTypeRef {
        self.surface
    }

    pub(crate) fn disable(&self) {
        self.enabled.store(false, Ordering::Relaxed);
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: exactly one retain per Surface. The IOSurface is borrowed.
        unsafe { CFRelease(self.image) };
    }
}

impl GpuFrame for Surface {
    fn size(&self) -> (u16, u16) {
        self.size
    }

    fn handle(&self) -> GpuHandle {
        GpuHandle::CvPixelBuffer(self.image)
    }

    fn read_nv12(&self) -> Result<Nv12, Error> {
        let _guard = self
            .reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // SAFETY: retained buffer, read-only lock held until both planes have been copied.
        unsafe {
            if CVPixelBufferLockBaseAddress(self.image, LOCK_READ_ONLY) != 0 {
                return Err(Error::Inconsistent("无法读取 VideoToolbox 表面"));
            }
            let pixels = read_nv12(self.image, None);
            let _ = CVPixelBufferUnlockBaseAddress(self.image, LOCK_READ_ONLY);
            if let Ok(Output::Nv12(frame)) = pixels {
                Ok(Arc::unwrap_or_clone(frame))
            } else {
                Err(Error::Inconsistent("VideoToolbox 表面格式异常"))
            }
        }
    }
}
