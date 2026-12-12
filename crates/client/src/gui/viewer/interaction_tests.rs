//! 按绘制出的文字定位点击。换语言、缩窄窗口或修改布局，不依赖固定坐标。
use super::{connecting, options, Palette, Purpose, Strings, ViewHandle, ViewPhase, Viewer};
use crate::gui::{
    i18n::{EN, ZH},
    theme,
    viewsize::Resolution,
};
use eframe::egui::{
    self, pos2, vec2, Context, Event, FullOutput, Modifiers, PointerButton, RawInput, Rect, Shape,
    Vec2,
};
use peerdesk_core::{
    policy::{Quality, UsageMode},
    stats::{HostStats, ViewFpsStatus, ViewPictureStatus},
    view_fps::ViewFps,
    view_picture::ViewPicture,
};
use peerdesk_net::{controller::LinkQuality, rendezvous::Path};

struct Window {
    ctx: Context,
    viewer: Viewer,
    area: Vec2,
    strings: &'static Strings,
    palette: Palette,
}

fn locate(frame: &FullOutput, title: &str) -> Rect {
    frame
        .shapes
        .iter()
        .find_map(|item| {
            let Shape::Text(text) = &item.shape else {
                return None;
            };
            if text.galley.text() != title {
                return None;
            }
            let bounds = Rect::from_min_size(text.pos, text.galley.size());
            Some(bounds.intersect(item.clip_rect))
        })
        .unwrap_or_else(|| panic!("未绘制 {title}"))
}

impl Window {
    fn new(zh: bool, area: Vec2) -> Self {
        let ctx = Context::default();
        let _ = theme::install(&ctx);
        let viewer = Viewer::with_purpose(
            1,
            "Office PC".into(),
            ViewHandle::offline_viewer(),
            Purpose::PICTURE,
        );
        let (strings, palette) = if zh {
            (&ZH, Palette::LIGHT)
        } else {
            (&EN, Palette::DARK)
        };
        Self {
            ctx,
            viewer,
            area,
            strings,
            palette,
        }
    }

    fn draw(&mut self, options_open: bool, events: Vec<Event>) -> (FullOutput, bool) {
        let mut cancel = false;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), self.area)),
            events,
            ..Default::default()
        };
        let frame = self.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if options_open {
                    options::show(ui, &mut self.viewer, self.strings, &self.palette, self.area);
                } else {
                    cancel = connecting::show(ui, &self.viewer, self.strings, &self.palette);
                }
            });
        });
        (frame, cancel)
    }

    fn click(&mut self, options_open: bool, title: &str) -> bool {
        let (frame, _) = self.draw(options_open, Vec::new());
        let bounds = locate(&frame, title);
        assert!(bounds.is_positive(), "{title} 被裁掉了");
        let pos = bounds.center();
        let mut clicked = false;
        for pressed in [true, false] {
            clicked = self
                .draw(
                    options_open,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                )
                .1;
        }
        clicked
    }

    fn connected(&mut self) {
        self.viewer.phase = ViewPhase::Connected {
            peer: "office".into(),
            remote: std::net::SocketAddr::from(([127, 0, 0, 1], 1234)),
            route: Path::Relay,
            detail: String::new(),
        };
        self.viewer.established = true;
    }
}

#[test]
fn viewer_offline_waiting_for_pixels_can_cancel_at_both_sizes() {
    for (zh, area) in [(true, vec2(960., 680.)), (false, vec2(350., 270.))] {
        let mut window = Window::new(zh, area);
        let s = window.strings;
        let (select, cancel) = window.draw(false, Vec::new());
        assert!(!cancel);
        assert!(locate(&select, s.selecting_route).is_positive());
        window.connected();
        let (waiting, _) = window.draw(false, Vec::new());
        assert!(locate(&waiting, s.waiting_frame).is_positive());
        assert!(window.click(false, s.cancel));
        assert!(!window.draw(false, Vec::new()).1);
        assert!(window.viewer.established);
    }
}

#[test]
fn viewer_offline_reduced_motion_keeps_the_route_and_cancel_accessible() {
    let mut window = Window::new(false, vec2(530., 400.));
    window.ctx.style_mut(|style| style.animation_time = 0.);
    let (frame, _) = window.draw(false, Vec::new());
    assert!(locate(&frame, EN.selecting_route).is_positive());
    assert!(window.click(false, EN.cancel));
}

#[test]
fn viewer_offline_picks_only_supported_settings_and_shows_pending_requests() {
    let mut w = Window::new(true, vec2(960., 780.));
    w.connected();
    w.viewer.size = [1440, 900];
    w.viewer.quality_tab = true;
    let (waiting, _) = w.draw(true, Vec::new());
    assert!(locate(&waiting, ZH.picture_pending).is_positive());
    w.viewer.quality = Some(LinkQuality {
        host: Some(HostStats {
            view_fps: Some(ViewFpsStatus {
                host_cap: 144,
                request: ViewFps::Adaptive,
            }),
            fps_cap: 60,
            view_picture: Some(ViewPictureStatus {
                host: ViewPicture::default(),
                request: ViewPicture::default(),
                effective: ViewPicture::default(),
                max_bps: 10_000_000,
            }),
            ..HostStats::default()
        }),
        ..LinkQuality::default()
    });
    w.click(true, ZH.quality_hd);
    assert_eq!(w.viewer.handle.view_picture().quality, Quality::Hd);
    w.click(
        true,
        crate::gui::picture::HostPicture::mode_label(UsageMode::Design, &ZH),
    );
    assert_eq!(w.viewer.handle.view_picture().mode, UsageMode::Design);
    let (frame, _) = w.draw(true, Vec::new());
    assert!(locate(&frame, ZH.picture_pending).is_positive());
    assert!(locate(&frame, "10.0 Mbps").is_positive());
    w.click(true, ZH.display_tab);
    assert!(!w.viewer.quality_tab);
    w.click(true, "144");
    assert_eq!(w.viewer.handle.view_fps(), ViewFps::Fps144);
    w.click(true, "240");
    assert_eq!(w.viewer.handle.view_fps(), ViewFps::Fps144);
    w.click(true, ZH.resolution_native);
    assert_eq!(w.viewer.resolution, Resolution::Native);
    let before = w.viewer.original;
    w.click(true, ZH.original_size);
    assert_ne!(w.viewer.original, before);
}
