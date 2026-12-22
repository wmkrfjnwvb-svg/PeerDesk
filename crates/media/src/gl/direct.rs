//! Desktop GL path for two-plane NV12. Both textures belong to the same immutable
//! picture. A failed import never publishes a mixture of old and new planes.
use super::{compile, texture};
use glow::HasContext as _;
use peerdesk_core::frame::GpuFrame;
use std::{collections::VecDeque, sync::Arc};

type Bindings = (glow::Program, glow::Texture, glow::Texture, u32, (i32, i32));
const RECT: u32 = glow::TEXTURE_RECTANGLE;
const MAX_PENDING: usize = 3;

#[derive(Debug)]
struct Pair {
    y: glow::Texture,
    uv: glow::Texture,
    image: Arc<dyn GpuFrame>,
}

impl Pair {
    fn release(self, gl: &glow::Context) {
        // SAFETY: neither plane is bound nor in use by a GPU command.
        unsafe {
            gl.delete_texture(self.uv);
            gl.delete_texture(self.y);
        }
    }
}

#[derive(Debug)]
struct Fence(glow::Fence);

// SAFETY: this is an opaque GL name, never dereferenced. It may be moved with the
// renderer but can only be polled or deleted in the owning context's paint callback.
unsafe impl Send for Fence {}

#[derive(Debug)]
pub(super) struct Direct {
    version: String,
    program: Option<glow::Program>,
    #[cfg(target_os = "macos")]
    base_format: bool,
    current: Option<Pair>,
    pending: VecDeque<(Fence, Pair)>,
}

impl Direct {
    pub(super) fn new(version: &str) -> Self {
        Self {
            version: version.into(),
            program: None,
            #[cfg(target_os = "macos")]
            base_format: false,
            current: None,
            pending: VecDeque::new(),
        }
    }

    pub(super) fn bindings(&self) -> Option<Bindings> {
        let frame = self.current.as_ref()?;
        let (w, h) = frame.image.size();
        Some((
            self.program?,
            frame.y,
            frame.uv,
            RECT,
            (i32::from(w), i32::from(h)),
        ))
    }

    fn reap(&mut self, gl: &glow::Context) {
        // SAFETY: fences belong to this GL context. Never block the UI to poll.
        unsafe {
            while let Some((fence, _)) = self.pending.front() {
                match gl.client_wait_sync(fence.0, glow::SYNC_FLUSH_COMMANDS_BIT, 0) {
                    glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {}
                    glow::TIMEOUT_EXPIRED => break,
                    _ => gl.finish(), // driver error: establish completion before reuse
                }
                if let Some((sync, pair)) = self.pending.pop_front() {
                    gl.delete_sync(sync.0);
                    pair.release(gl);
                }
            }
        }
    }

    pub(super) fn retire(&mut self, gl: &glow::Context) {
        self.reap(gl);
        let Some(pair) = self.current.take() else {
            return;
        };
        // The previous frame can have been repainted several times since import.
        // SAFETY: fence follows its very last draw in the same command stream.
        unsafe {
            if let Ok(fence) = gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) {
                if !fence.0.is_null() {
                    self.pending.push_back((Fence(fence), pair));
                    return;
                }
            }
            // No usable sync object. Never return a still-sampled buffer to VT.
            gl.finish();
            pair.release(gl);
        }
    }

    pub(super) fn destroy(mut self, gl: &glow::Context) {
        // SAFETY: drain once on window teardown, not once per frame.
        unsafe {
            if self.current.is_some() || !self.pending.is_empty() {
                gl.finish();
            }
            for (sync, pair) in self.pending.drain(..) {
                gl.delete_sync(sync.0);
                pair.release(gl);
            }
            if let Some(pair) = self.current {
                pair.release(gl);
            }
            if let Some(program) = self.program {
                gl.delete_program(program);
            }
        }
    }

    // Ok(false) is transient backpressure, not an unsupported driver. Fall back
    // for this frame and poll the fences again when a new frame arrives.
    fn import(
        &mut self,
        gl: &glow::Context,
        image: &Arc<dyn GpuFrame>,
        mut bind_plane: impl FnMut(usize, i32, i32, u32, u32) -> Result<(), String>,
    ) -> Result<bool, String> {
        if self.program.is_none() {
            self.program = Some(compile(gl, &self.version, true)?);
        }
        self.reap(gl);
        if self.pending.len() >= MAX_PENDING {
            return Ok(false);
        }
        let (w, h) = image.size();
        let (w, h) = (i32::from(w), i32::from(h));
        // SAFETY: only operate on newly created rectangle textures. Never rebind
        // a different IOSurface to a texture still referenced by earlier commands.
        let fresh = unsafe {
            gl.active_texture(glow::TEXTURE0);
            let y = texture(gl, RECT)?;
            let uv = match texture(gl, RECT) {
                Ok(uv) => uv,
                Err(e) => {
                    gl.delete_texture(y);
                    return Err(e);
                }
            };
            let pair = Pair {
                y,
                uv,
                image: Arc::clone(image),
            };
            for (plane, tex, width, height, internal, format) in [
                (0, y, w, h, glow::R8, glow::RED),
                (1, uv, w / 2, h / 2, glow::RG8, glow::RG),
            ] {
                gl.bind_texture(RECT, Some(tex));
                let result = bind_plane(plane, width, height, internal, format);
                gl.bind_texture(RECT, None);
                let error = gl.get_error();
                if result.is_err() || error != glow::NO_ERROR {
                    pair.release(gl);
                    return Err(format!("平面 {plane} 导入失败，GL={error:#x} {result:?}"));
                }
            }
            pair
        };
        self.retire(gl);
        self.current = Some(fresh);
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn try_surface(
        &mut self,
        gl: &glow::Context,
        image: &Arc<dyn GpuFrame>,
    ) -> Option<std::time::Instant> {
        use crate::vt::surface::Surface;
        // Only accept buffers created by our retained VT wrapper. A public
        // GpuHandle alone is not proof that its raw pointer is safe to use.
        let any: &dyn std::any::Any = image.as_ref();
        let surface = any.downcast_ref::<Surface>()?;
        if !surface.enabled() {
            return None;
        }
        let first = self.program.is_none();
        let bind = |base: bool| {
            move |plane: usize, w, h, internal, format| {
                // SAFETY: this callback runs on the GL thread. Surface validated
                // both plane dimensions and holds the pixel buffer through the fence.
                unsafe {
                    let ctx = CGLGetCurrentContext();
                    if ctx.is_null() {
                        return Err("没有当前 CGL 上下文".into());
                    }
                    let status = CGLTexImageIOSurface2D(
                        ctx,
                        RECT,
                        if base { format } else { internal },
                        w,
                        h,
                        format,
                        glow::UNSIGNED_BYTE,
                        surface.io_surface(),
                        u32::try_from(plane).map_err(|_| "无效平面")?,
                    );
                    if status != 0 {
                        return Err(format!("CGL 错误 {status}"));
                    }
                }
                Ok(())
            }
        };
        let mut result = self.import(gl, image, bind(self.base_format));
        // Older CGL drivers can require RED/RG instead of the sized R8/RG8 enums.
        // Try the pair together once. Never reinterpret UV as luminance or alpha.
        if first && result.is_err() && self.program.is_some() {
            result = self.import(gl, image, bind(true));
            self.base_format = result.is_ok();
        }
        match result {
            Ok(true) => {}
            Ok(false) => return None,
            Err(reason) => {
                surface.disable();
                log::warn!("IOSurface 改用内存上传，当前帧原样读回：{reason}");
                return None;
            }
        }
        if first {
            log::info!(
                "NV12 直接显示 IOSurface，原尺寸双平面，跳过 CPU 读回，格式 {}",
                if self.base_format { "RED/RG" } else { "R8/RG8" }
            );
        }
        Some(surface.started)
    }
}

#[cfg(target_os = "macos")]
#[link(name = "OpenGL", kind = "framework")]
extern "C" {
    fn CGLGetCurrentContext() -> *mut std::ffi::c_void;
    fn CGLTexImageIOSurface2D(
        ctx: *mut std::ffi::c_void,
        target: u32,
        internal: u32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        surface: *const std::ffi::c_void,
        plane: u32,
    ) -> i32;
}
