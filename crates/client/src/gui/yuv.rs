//! 远程画面的显卡显示：NV12 交给 [`peerdesk_media::gl::Nv12Renderer`]，在 egui 的绘制回调里
//! （GL 线程上）上传、转颜色、画出来，CPU 不逐像素转换。
//!
//! 着色器打不开（OpenGL 太老）时 [`YuvView::failed`] 为真，查看窗口改在 CPU 上转颜色，并写日志说明原因。

use std::sync::{Arc, Mutex, PoisonError};

use eframe::{egui, egui_glow, glow};
use peerdesk_core::frame::{Nv12, Picture};
use peerdesk_media::gl::Nv12Renderer;
use peerdesk_net::diag::Stat;

/// 关掉的窗口留下的渲染器：没有 GL 上下文时删不了，下次绘制回调时删。
static TRASH: Mutex<Vec<Nv12Renderer>> = Mutex::new(Vec::new());

#[derive(Debug, Default)]
struct Shared {
    /// 还没上传的最新一帧。
    pending: Option<Arc<Nv12>>,
    renderer: Option<Nv12Renderer>,
    painted: bool,
    /// 打不开着色器的原因。
    failed: Option<String>,
    /// 绘制回调里上传 NV12 纹理用的时间（微秒），查看窗口定期取走写日志。
    upload: Stat,
}

impl Shared {
    fn init_failed(&mut self, why: String) {
        log::warn!("远程画面改在 CPU 上转颜色：{why}");
        self.failed = Some(why);
    }

    fn take_upload_frame(&mut self) -> Option<Arc<Nv12>> {
        if self.failed.is_some() {
            None
        } else {
            self.pending.take()
        }
    }
}

/// 一个查看窗口的显卡画面。
#[derive(Debug, Default)]
pub struct YuvView {
    shared: Arc<Mutex<Shared>>,
}

impl YuvView {
    /// 换上新的一帧（下次绘制时上传）。
    pub fn set(&self, frame: Arc<Nv12>) {
        self.lock().pending = Some(frame);
    }

    /// 仅首次开放远程输入前查询。旧连接的回调只持有旧视图。
    pub(super) fn painted(&self) -> bool {
        self.lock().painted
    }

    /// 着色器打不开的原因（之后改在 CPU 上转颜色）。
    pub fn failed(&self) -> Option<String> {
        self.lock().failed.clone()
    }

    /// 显卡初始化失败时，把还没显示的画面交回 CPU；不需要等下一帧。
    fn take_fallback(&self) -> Option<Arc<Nv12>> {
        let mut s = self.lock();
        s.failed.as_ref()?;
        s.pending.take()
    }

    /// 优先显示新画面；没有新帧时也能取回初始化失败留下的画面。
    pub fn next_picture(&self, latest: Option<Picture>) -> Option<Picture> {
        let fallback = self.take_fallback().map(Picture::Nv12);
        latest.or(fallback)
    }

    /// 取走上次以来上传纹理的耗时统计。
    pub fn take_upload(&self) -> Stat {
        std::mem::take(&mut self.lock().upload)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 在 `rect` 里画最新的画面。
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        let shared = Arc::clone(&self.shared);
        let ctx = painter.ctx().clone();
        let callback = egui_glow::CallbackFn::new(move |info, glow_painter| {
            let gl: &glow::Context = glow_painter.gl();
            for old in TRASH
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .drain(..)
            {
                old.destroy(gl);
            }
            let mut s = shared.lock().unwrap_or_else(PoisonError::into_inner);
            if s.renderer.is_none() && s.failed.is_none() {
                let version = egui_glow::ShaderVersion::get(gl);
                match Nv12Renderer::new(
                    gl,
                    version.version_declaration(),
                    version.is_new_shader_interface(),
                ) {
                    Ok(r) => {
                        log::info!(
                            "远程画面在显卡上转颜色（NV12）：{}",
                            peerdesk_media::gl::describe(gl)
                        );
                        s.renderer = Some(r);
                    }
                    Err(why) => {
                        s.init_failed(why);
                        // 静止桌面可能没有下一帧；马上让界面把这一帧改走 CPU。
                        ctx.request_repaint();
                    }
                }
            }
            let pending = s.take_upload_frame();
            let mut took = None;
            if let Some(r) = s.renderer.as_mut() {
                if let Some(frame) = pending {
                    let started = std::time::Instant::now();
                    r.upload(gl, &frame);
                    took = Some(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
                }
                let viewport = info.viewport_in_pixels();
                r.paint(gl, (viewport.width_px, viewport.height_px));
                s.painted |= viewport.width_px > 0 && viewport.height_px > 0;
            }
            if let Some(us) = took {
                s.upload.add(us);
            }
        });
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(callback),
        });
    }
}

impl Drop for YuvView {
    fn drop(&mut self) {
        if let Some(r) = self.lock().renderer.take() {
            TRASH.lock().unwrap_or_else(PoisonError::into_inner).push(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::screen::Screen;

    fn patterned_frame() -> Arc<Nv12> {
        // 中性色度下，有限范围亮度 16、235 分别是黑、白。
        Arc::new(Nv12::new(2, 2, vec![16, 235, 235, 16, 128, 128]).unwrap())
    }

    #[test]
    fn failed_initialization_returns_the_only_frame_for_cpu_display() {
        let view = YuvView::default();
        let frame = patterned_frame();
        view.set(Arc::clone(&frame));
        {
            let mut s = view.lock();
            s.init_failed("测试：着色器初始化失败".into());
            // 绘制回调也经过这个入口；失败后不会再有网络帧。
            assert!(s.take_upload_frame().is_none());
        }
        let fallback = view.next_picture(None).unwrap();
        assert!(matches!(&fallback, Picture::Nv12(nv12) if Arc::ptr_eq(nv12, &frame)));
        let screen = fallback.to_screen().unwrap();
        assert_eq!(screen.pixels(), &[0, 0x00ff_ffff, 0x00ff_ffff, 0]);
        assert!(view.next_picture(None).is_none(), "同一帧只能回退一次");
    }

    #[test]
    fn healthy_gpu_path_keeps_the_frame_for_upload() {
        let view = YuvView::default();
        let frame = patterned_frame();
        view.set(Arc::clone(&frame));
        assert!(
            view.next_picture(None).is_none(),
            "没有失败时不取走显卡画面"
        );
        let upload = view.lock().take_upload_frame().unwrap();
        assert!(Arc::ptr_eq(&upload, &frame));
        let screen = Picture::Nv12(upload).to_screen().unwrap();
        assert_eq!(screen.pixels(), &[0, 0x00ff_ffff, 0x00ff_ffff, 0]);
        assert!(view.lock().take_upload_frame().is_none());
    }

    #[test]
    fn newer_picture_wins_and_discards_the_stale_fallback() {
        let view = YuvView::default();
        view.set(patterned_frame());
        {
            let mut s = view.lock();
            s.init_failed("测试：着色器初始化失败".into());
            assert!(s.take_upload_frame().is_none());
        }
        let newer = Screen::new(2, 2, 0x0012_3456);
        let shown = view
            .next_picture(Some(Picture::Rgb(Arc::new(newer.clone()))))
            .unwrap()
            .to_screen()
            .unwrap();
        assert_eq!(shown, newer);
        assert!(
            view.next_picture(None).is_none(),
            "下一次重绘不能退回旧画面"
        );
    }
}
