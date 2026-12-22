//! 远程画面的显卡显示：NV12 交给 [`peerdesk_media::gl::Nv12Renderer`]，在 egui 的绘制回调里
//! （GL 线程上）上传、转颜色、画出来，CPU 不逐像素转换。
//!
//! 着色器打不开（OpenGL 太老）时 [`YuvView::failed`] 为真，查看窗口改在 CPU 上转颜色，并写日志说明原因。

use std::sync::{Arc, Mutex, PoisonError};

use eframe::{egui, egui_glow, glow};
use peerdesk_core::frame::Picture;
use peerdesk_media::gl::Nv12Renderer;
use peerdesk_net::diag::Stat;

/// 只在 GL 上下文有效时释放，包括窗口已关、没有下一帧的情形。
static TRASH: Mutex<Vec<Nv12Renderer>> = Mutex::new(Vec::new());

/// 远程窗口关闭后可能再也没有视频回调。让主窗口在本轮绘制时释放纹理和解码表面。
pub(super) fn collect_on_paint(ctx: &egui::Context) {
    if TRASH
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty()
    {
        return;
    }
    let callback = egui_glow::CallbackFn::new(|_, painter| collect(painter.gl()));
    ctx.layer_painter(egui::LayerId::background())
        .add(egui::PaintCallback {
            rect: ctx.screen_rect(),
            callback: Arc::new(callback),
        });
}

pub(super) fn collect(gl: &glow::Context) {
    // 驱动可能还在使用旧画面。等待时不占用回收队列的锁。
    let mut trash = TRASH.lock().unwrap_or_else(PoisonError::into_inner);
    if trash.is_empty() {
        return;
    }
    let old = std::mem::take(&mut *trash);
    drop(trash);
    for renderer in old {
        renderer.destroy(gl);
    }
}

#[derive(Debug, Default)]
struct Shared {
    /// 还没上传的最新一帧。
    pending: Option<Picture>,
    renderer: Option<Nv12Renderer>,
    /// 打不开着色器的原因。
    failed: Option<String>,
    /// 绘制回调里上传 NV12 纹理用的时间（微秒），查看窗口定期取走写日志。
    upload: Stat,
    /// 仅统计每张新直显画面第一次提交绘制，静止重绘不重复计数。
    submitted: Stat,
    over_16: u64,
}

impl Shared {
    fn init_failed(&mut self, why: String) {
        log::warn!("远程画面改在 CPU 上转颜色：{why}");
        self.failed = Some(why);
    }

    fn take_upload_frame(&mut self) -> Option<Picture> {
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
    pub fn set(&self, frame: Picture) {
        self.lock().pending = Some(frame);
    }

    /// 着色器打不开的原因（之后改在 CPU 上转颜色）。
    pub fn failed(&self) -> Option<String> {
        self.lock().failed.clone()
    }

    /// 显卡初始化失败时，把还没显示的画面交回 CPU；不需要等下一帧。
    fn take_fallback(&self) -> Option<Picture> {
        let mut s = self.lock();
        s.failed.as_ref()?;
        s.pending.take()
    }

    /// 优先显示新画面；没有新帧时也能取回初始化失败留下的画面。
    pub fn next_picture(&self, latest: Option<Picture>) -> Option<Picture> {
        let fallback = self.take_fallback();
        latest.or(fallback)
    }

    /// 取走上次以来上传纹理的耗时统计。
    pub fn take_upload(&self) -> (Stat, Stat, u64) {
        let mut s = self.lock();
        (
            std::mem::take(&mut s.upload),
            std::mem::take(&mut s.submitted),
            std::mem::take(&mut s.over_16),
        )
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 在 `rect` 里画最新的画面。
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        // 已排队的回调不能延长关窗后的缓冲寿命。
        let shared = Arc::downgrade(&self.shared);
        let ctx = painter.ctx().clone();
        let callback = egui_glow::CallbackFn::new(move |info, glow_painter| {
            let gl: &glow::Context = glow_painter.gl();
            collect(gl);
            let Some(shared) = shared.upgrade() else {
                return;
            };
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
            let mut direct = None;
            if let Some(r) = s.renderer.as_mut() {
                if let Some(frame) = pending {
                    let started = std::time::Instant::now();
                    match frame {
                        Picture::Nv12(pixels) => r.upload(gl, &pixels),
                        Picture::Gpu(image) => match r.upload_gpu(gl, image) {
                            Ok(at) => direct = at,
                            Err(e) => log::warn!("无法读取原生画面：{e}"),
                        },
                        Picture::Rgb(_) | Picture::Described(_) | Picture::Presented { .. } => {
                            return
                        }
                    }
                    took = Some(u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX));
                }
                let viewport = info.viewport_in_pixels();
                r.paint(gl, (viewport.width_px, viewport.height_px));
            }
            if let Some(started) = direct {
                let us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
                s.submitted.add(us);
                s.over_16 += u64::from(us > 16_000);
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

// 若有正在执行的绘制，等它结束后再把纹理交还 GL 线程。
impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(r) = self.renderer.take() {
            TRASH.lock().unwrap_or_else(PoisonError::into_inner).push(r);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peerdesk_core::frame::{Nv12, TestGpuFrame};
    use peerdesk_core::screen::Screen;

    fn patterned_frame() -> Arc<Nv12> {
        // 中性色度下，有限范围亮度 16、235 分别是黑、白。
        Arc::new(Nv12::new(2, 2, vec![16, 235, 235, 16, 128, 128]).unwrap())
    }

    #[test]
    fn failed_initialization_returns_the_only_frame_for_cpu_display() {
        let view = YuvView::default();
        let frame = patterned_frame();
        view.set(Picture::Nv12(Arc::clone(&frame)));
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
        view.set(Picture::Nv12(Arc::clone(&frame)));
        assert!(
            view.next_picture(None).is_none(),
            "没有失败时不取走显卡画面"
        );
        let upload = view.lock().take_upload_frame().unwrap();
        assert!(matches!(&upload, Picture::Nv12(p) if Arc::ptr_eq(p, &frame)));
        let screen = upload.to_screen().unwrap();
        assert_eq!(screen.pixels(), &[0, 0x00ff_ffff, 0x00ff_ffff, 0]);
        assert!(view.lock().take_upload_frame().is_none());
    }

    #[test]
    fn queued_paint_does_not_pin_pixels_after_the_window_closes() {
        let ctx = egui::Context::default();
        let image = Arc::new(TestGpuFrame::new(Arc::unwrap_or_clone(patterned_frame())));
        let view = YuvView::default();
        view.set(Picture::Gpu(image.clone()));
        let output = ctx.run(Default::default(), |ctx| {
            view.paint(
                &ctx.layer_painter(egui::LayerId::background()),
                ctx.screen_rect(),
            );
        });
        assert!(!output.shapes.is_empty());
        drop(view);
        assert_eq!(Arc::strong_count(&image), 1);
        assert_eq!(image.reads(), 0);
        drop(output);
    }

    #[test]
    fn gpu_frame_is_not_read_until_a_failed_window_needs_the_same_pixels() {
        let view = YuvView::default();
        let frame = Arc::new(TestGpuFrame::new(Arc::unwrap_or_clone(patterned_frame())));
        view.set(Picture::Gpu(frame.clone()));
        assert!(view.next_picture(None).is_none());
        assert_eq!(frame.reads(), 0);
        view.lock().init_failed("test".into());
        let picture = view.next_picture(None).unwrap();
        assert_eq!(picture.size(), (2, 2));
        assert_eq!(
            picture.to_screen().unwrap().pixels(),
            &[0, 0x00ff_ffff, 0x00ff_ffff, 0]
        );
        assert_eq!(frame.reads(), 1);
        assert!(view.next_picture(None).is_none());
    }

    #[test]
    fn newer_picture_wins_and_discards_the_stale_fallback() {
        let view = YuvView::default();
        view.set(Picture::Nv12(patterned_frame()));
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
