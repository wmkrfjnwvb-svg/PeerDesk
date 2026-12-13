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
    frame::Picture,
    policy::{Quality, UsageMode},
    screen::Screen,
    stats::{HostStats, ViewFpsStatus, ViewPictureStatus},
    view_fps::ViewFps,
    view_picture::ViewPicture,
};
use peerdesk_net::{controller::LinkQuality, rendezvous::Path};
use std::sync::Arc;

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
            let bounds = text.galley.rect.translate(text.pos.to_vec2());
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
    // 本机最近一秒收到的帧数与主机上限、当前调节上限是三个不同的值。
    for color in 0..17 {
        let frame = Screen::new(2, 2, color);
        w.viewer.handle.frames().put(Picture::Rgb(Arc::new(frame)));
    }
    for _ in 0..3 {
        w.live_frame(vec![]);
    }
    let (display, _) = w.draw(true, Vec::new());
    assert!(locate(&display, "接收 17 fps").is_positive());
    assert!(locate(&display, "提交 1 fps").is_positive());
    let caps = ZH
        .fps_report
        .replace("{host}", "144")
        .replace("{current}", "60");
    let confirmed = ZH.fps_confirmed.replace("{target}", ZH.fps_adaptive);
    assert!(locate(&display, &format!("{confirmed}\n{caps}")).is_positive());
    w.click(true, "144");
    assert_eq!(w.viewer.handle.view_fps(), ViewFps::Fps144);
    let (changing, _) = w.draw(true, Vec::new());
    let pending = ZH
        .fps_changing
        .replace("{selected}", "144 fps")
        .replace("{target}", ZH.fps_adaptive);
    assert!(locate(&changing, &format!("{pending}\n{caps}")).is_positive());
    w.click(true, "240");
    assert_eq!(w.viewer.handle.view_fps(), ViewFps::Fps144);
    w.click(true, ZH.resolution_native);
    assert_eq!(w.viewer.resolution, Resolution::Native);
    let before = w.viewer.original;
    w.click(true, ZH.original_size);
    assert_ne!(w.viewer.original, before);
}

// 在真实工具条上打开弹层，包含窗口末尾的输入转发和焦点清理。
impl Window {
    fn live_frame(&mut self, events: Vec<Event>) -> FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.area)),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| {
            let outcome = self.viewer.ui(ctx, self.strings);
            assert!(outcome.open && !outcome.pasted);
        })
    }

    fn live_click(&mut self, label: &str) -> FullOutput {
        let bounds = locate(&self.live_frame(vec![]), label);
        assert!(bounds.is_positive(), "{label}");
        let pos = bounds.center();
        for pressed in [true, false] {
            self.live_frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }
        self.live_frame(vec![])
    }

    fn live_key(&mut self, key: egui::Key) -> FullOutput {
        let event = |pressed| Event::Key {
            key,
            pressed,
            physical_key: Some(key),
            modifiers: Modifiers::NONE,
            repeat: false,
        };
        self.live_frame(vec![event(true)]);
        self.live_frame(vec![event(false)])
    }

    fn open_display_panel(&mut self) {
        self.connected();
        self.ctx.set_theme(if self.palette.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        self.viewer.size = [1440, 900];
        self.viewer.texture = Some(self.ctx.load_texture(
            "offline picture",
            egui::ColorImage::filled([16, 10], egui::Color32::BLACK),
            egui::TextureOptions::LINEAR,
        ));
        self.live_frame(vec![]);
        self.live_frame(vec![]);
        self.live_click(theme::icon::SLIDERS_HORIZONTAL);
        assert!(egui::Popup::is_any_open(&self.ctx));
    }

    fn geometry(&self, header: Rect) -> String {
        let popup = egui::Id::new(("display-settings", self.viewer.id));
        let bounds = self.ctx.memory(|m| m.area_rect(popup));
        let dims = |r: Rect| {
            [
                r.left(),
                r.top(),
                r.right(),
                r.bottom(),
                r.width(),
                r.height(),
            ]
        };
        let tab = if self.viewer.quality_tab {
            self.strings.quality_tab
        } else {
            self.strings.display_tab
        };
        format!("screen={}×{} points, scale={}, tab={tab}, [left,top,right,bottom,width,height] popup={:?} header={:?} anchor={:?}",
            self.area.x, self.area.y, self.ctx.pixels_per_point(), bounds.map(dims), dims(header), self.viewer.display_anchor.map(dims))
    }

    fn menu_rect(&mut self) -> Rect {
        let frame = self.live_frame(vec![]);
        let header = locate(&frame, self.strings.display_tab);
        let pos = header.center();
        let layer = self.ctx.layer_id_at(pos).unwrap();
        let menu = self.ctx.memory(|m| m.area_rect(layer.id)).unwrap();
        assert!(
            Rect::from_min_size(egui::Pos2::ZERO, self.area).contains_rect(menu),
            "{} hit_layer={layer:?}, hit_area={menu:?}",
            self.geometry(header)
        );
        menu
    }
}

#[test]
fn reconnect_forgets_submissions_even_with_an_outstanding_yuv_callback() {
    let mut w = Window::new(false, vec2(960., 780.));
    w.connected();
    let frame = || {
        let raw = peerdesk_core::frame::Nv12::new(2, 2, vec![128; 6]).unwrap();
        Picture::Nv12(Arc::new(raw))
    };
    w.viewer.handle.frames().put(frame());
    let old = w.live_frame(vec![]);
    assert!(old
        .shapes
        .iter()
        .any(|s| matches!(s.shape, Shape::Callback(_))));
    w.viewer.handle.frames().put(frame());
    let delayed = w.live_frame(vec![]);
    assert_eq!(w.viewer.received, 2);
    assert_eq!(w.viewer.submissions.sample(std::time::Instant::now()), 1);
    w.viewer
        .set_reconnect(Box::new(|_| ViewHandle::offline_viewer()), None);
    w.viewer.reconnect_to(None);
    drop((old, delayed));
    w.connected();
    w.live_frame(vec![]);
    assert_eq!(w.viewer.received, 0);
    assert_eq!(w.viewer.submissions.sample(std::time::Instant::now()), 0);
    w.viewer.handle.frames().put(frame());
    w.live_frame(vec![]);
    w.live_frame(vec![]);
    assert_eq!(w.viewer.received, 1);
    assert_eq!(w.viewer.submissions.sample(std::time::Instant::now()), 1);
}

#[test]
fn display_popup_keeps_its_bounds_when_switching_tabs_or_receiving_stats() {
    for (zh, area) in [(false, vec2(320., 240.)), (true, vec2(960., 780.))] {
        let mut w = Window::new(zh, area);
        let s = w.strings;
        w.open_display_panel();
        let display = w.menu_rect();
        assert!(display.width() > 260. && display.height() > 120.);
        // 路径、延迟文字变化可能让工具条重新排版。打开的菜单不要跟着按钮漂移。
        w.viewer.assistant_at = Some(pos2(area.x * 0.4, area.y * 0.25));
        w.live_click(s.quality_tab);
        assert!(w.viewer.quality_tab);
        assert_eq!(w.menu_rect(), display);
        w.viewer.quality = Some(LinkQuality {
            host: Some(HostStats {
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
        assert_eq!(w.menu_rect(), display);
        w.live_click(s.display_tab);
        assert!(!w.viewer.quality_tab);
        assert_eq!(w.menu_rect(), display);
    }
}

#[test]
fn tab_scrolls_to_native_resolution_and_escape_releases_the_popup_focus() {
    let mut w = Window::new(false, vec2(320., 240.));
    w.open_display_panel();
    let shown = w.live_frame(vec![]);
    let value = locate(&shown, "Received 0 fps");
    assert!(value.is_positive());
    assert!(value.left() > locate(&shown, EN.fps_limit).right());
    let submitted = locate(&shown, "Submitted 0 fps");
    assert!(submitted.is_positive() && !submitted.intersects(value));
    let mut reached = false;
    for _ in 0..24 {
        let frame = w.live_key(egui::Key::Tab);
        let Some(id) = w.ctx.memory(|m| m.focused()) else {
            continue;
        };
        let response = w.ctx.read_response(id).unwrap();
        reached = frame.shapes.iter().any(|item| {
            let Shape::Text(t) = &item.shape else {
                return false;
            };
            let label = Rect::from_min_size(t.pos, t.galley.size());
            t.galley.text() == EN.resolution_native
                && response.rect.contains(label.center())
                && item.clip_rect.contains_rect(label)
        });
        if reached {
            assert!(frame.shapes.iter().any(|entry| matches!(&entry.shape,
                Shape::Rect(r) if r.rect == response.rect && r.stroke.width == theme::size::LINE_STRONG
            )));
            break;
        }
    }
    assert!(reached, "Tab 未将原生尺寸按钮滚入可视区域");
    assert_eq!(w.viewer.resolution, Resolution::Auto);
    w.live_key(egui::Key::Space);
    assert_eq!(w.viewer.resolution, Resolution::Native);
    assert!(egui::Popup::is_any_open(&w.ctx));
    assert!(!w.viewer.input.anything_down());
    w.live_key(egui::Key::Escape);
    assert!(!egui::Popup::is_any_open(&w.ctx));
    assert!(w.ctx.memory(|m| m.focused()).is_none());
    w.live_key(egui::Key::Space);
    assert_eq!(w.viewer.resolution, Resolution::Native);
}

#[test]
fn wheel_reaches_the_last_note_without_moving_the_tabs_or_changing_a_setting() {
    let mut w = Window::new(false, vec2(320., 240.));
    w.open_display_panel();
    let first = w.live_frame(vec![]);
    let header = locate(&first, EN.display_tab);
    let inside = locate(&first, EN.fps_limit).center();
    w.live_frame(vec![
        Event::PointerMoved(inside),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: vec2(0., -4.),
            modifiers: Modifiers::NONE,
        },
    ]);
    // egui 将滚轮输入分到后续帧，直到滚动到底、说明文字全部可见。
    let mut visible = false;
    for tick in 0..24 {
        let frame = w.live_frame(vec![]);
        let current = locate(&frame, EN.display_tab);
        assert_eq!(
            current,
            header,
            "wheel frame {tick}, {}",
            w.geometry(current)
        );
        visible = frame.shapes.iter().any(|entry| {
            let Shape::Text(t) = &entry.shape else {
                return false;
            };
            let rect = Rect::from_min_size(t.pos, t.galley.size());
            t.galley.text() == EN.resolution_hint && entry.clip_rect.contains_rect(rect)
        });
        if visible {
            break;
        }
    }
    assert!(visible);
    assert_eq!(w.viewer.resolution, Resolution::Auto);
    assert!(!w.viewer.original);
    assert_eq!(w.viewer.handle.view_fps(), ViewFps::Adaptive);
}

#[test]
fn monitor_preview_is_read_only_and_only_the_scrolled_row_selects_its_identity() {
    use super::{monitor_map, Monitor};
    // 同一位置、尺寸，只有输出身份不同。用位置或尺寸反查会选错。
    let monitor = |i: u8| Monitor::new(&format!("panel-{i}"), -800, 0, 800, 600, 1.);
    let list: Vec<_> = (1..=16).map(monitor).collect();
    for zh in [true, false] {
        let w = Window::new(zh, vec2(320., 240.));
        let s = w.strings;
        let draw = |events| {
            let mut selected = None;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, w.area)),
                events,
                ..Default::default()
            };
            let frame = w.ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    selected =
                        monitor_map::show(ui, &w.palette, s, w.area, Some(monitor(1)), &list);
                    assert!(ui.min_rect().bottom() <= w.area.y);
                });
            });
            (frame, selected)
        };
        let click = |pos| {
            let mut result = None;
            for pressed in [true, false] {
                let (_, chosen) = draw(vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
                result = result.or(chosen);
            }
            result
        };
        let (first, _) = draw(vec![]);
        let key = locate(&first, "16");
        assert!(key.is_positive());
        assert!(click(key.center()).is_none());
        let active = locate(&first, &format!("{} 1", s.primary_monitor));
        assert!(active.is_positive());
        let extent = locate(&first, "800 × 600");
        assert!(extent.is_positive() && extent.left() > active.right());
        assert!(click(active.center()).is_none());
        let (_, chosen) = draw(vec![
            Event::PointerMoved(active.center()),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Page,
                delta: vec2(0., -32.),
                modifiers: Modifiers::NONE,
            },
        ]);
        assert!(chosen.is_none());
        for _ in 0..24 {
            assert!(draw(vec![]).1.is_none());
        }
        let (last, _) = draw(vec![]);
        assert_eq!(locate(&last, "16"), key);
        let row = locate(&last, &format!("{} 16", s.monitor_label));
        assert!(row.is_positive());
        assert_eq!(click(row.center()), Some(monitor(16)));
    }
}

#[test]
fn narrow_monitor_rows_keep_resolution_and_index_together_without_overflow() {
    use super::{monitor_map, Monitor};
    for zh in [true, false] {
        let w = Window::new(zh, vec2(192., 480.));
        let monitor = Monitor::new("portrait", -1080, 10, 1080, 1920, 1.);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, w.area)),
            ..Default::default()
        };
        let frame = w.ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let choice = monitor_map::show(ui, &w.palette, w.strings, w.area, None, &[monitor]);
                assert!(choice.is_none());
                assert!(ui.min_rect().right() <= w.area.x);
            });
        });
        let label = format!("{} 1  ·  1080 × 1920", w.strings.primary_monitor);
        let row = locate(&frame, &label);
        assert!(row.is_positive() && row.right() <= w.area.x);
    }
}

impl Window {
    fn key_down(&mut self, key: egui::Key) {
        self.live_frame(vec![Event::Key {
            key,
            pressed: true,
            physical_key: Some(key),
            modifiers: Modifiers::NONE,
            repeat: false,
        }]);
    }

    fn publish_rgb(&self) {
        self.viewer
            .handle
            .frames()
            .put(Picture::Rgb(Arc::new(Screen::new(16, 10, 0))));
    }
}

#[test]
fn first_picture_keeps_the_connecting_key_local_even_on_reconnect() {
    let mut w = Window::new(false, vec2(960., 780.));
    w.viewer
        .set_reconnect(Box::new(|_| ViewHandle::offline_viewer()), None);
    for attempt in 0..2 {
        if attempt != 0 {
            w.viewer.reconnect_to(None);
        }
        w.connected();
        w.live_frame(vec![]);
        w.publish_rgb();
        w.key_down(egui::Key::Delete);
        assert!(!w.viewer.input.anything_down(), "attempt {attempt}");
        // 静止画面可能不会再来第二幅。下一个真实按键仍应可用。
        w.key_down(egui::Key::A);
        assert!(w.viewer.input.anything_down());
        w.viewer.input.release_all();
    }
}

#[test]
fn first_picture_unrun_gl_callback_cannot_enable_input_or_lend_it_to_rgb() {
    let mut w = Window::new(false, vec2(960., 780.));
    w.connected();
    let frame = peerdesk_core::frame::Nv12::new(2, 2, vec![128; 6]).unwrap();
    w.viewer.handle.frames().put(Picture::Nv12(Arc::new(frame)));
    w.live_frame(vec![]);
    // egui 在离线测试里提交回调但不执行显卡代码。
    w.key_down(egui::Key::Delete);
    assert!(!w.viewer.input.anything_down());
    w.publish_rgb();
    w.key_down(egui::Key::B);
    assert!(!w.viewer.input.anything_down());
    w.key_down(egui::Key::C);
    assert!(w.viewer.input.anything_down());
}

impl Window {
    fn open_device(&mut self, dir: &std::path::Path, peer: &str, cap: u16) {
        self.viewer.remember_display_in(dir);
        self.viewer.peer_id = peer.to_owned();
        self.connected();
        self.viewer.restore_display();
        self.viewer.quality = Some(LinkQuality {
            host: Some(HostStats {
                view_fps: Some(ViewFpsStatus {
                    host_cap: cap,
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
        self.publish_rgb();
        self.live_frame(vec![]);
        self.live_frame(vec![]);
        self.live_click(theme::icon::SLIDERS_HORIZONTAL);
        assert!(egui::Popup::is_any_open(&self.ctx));
    }
}

#[test]
fn floating_assistant_remembers_each_fps_limit_without_mixing_same_named_desktops() {
    let dir = std::env::temp_dir().join(format!("peerdesk-assistant-fps-{}", std::process::id()));
    let a = "12".repeat(32);
    let b = "34".repeat(32);
    for (peer, cap, initial, compact) in [
        (&a, 360, ViewFps::Adaptive, true),
        (&b, 60, ViewFps::Adaptive, false),
        (&a, 360, ViewFps::Fps360, false),
        (&b, 60, ViewFps::Fps30, true),
    ] {
        let mut w = Window::new(compact, vec2(1024., 780.));
        let s = w.strings;
        w.viewer.assistant = !compact;
        w.open_device(&dir, peer, cap);
        assert_eq!(w.viewer.handle.view_fps(), initial);
        assert!(locate(&w.live_frame(vec![]), s.stream_per_device).is_positive());
        if initial != ViewFps::Adaptive {
            w.live_click(s.stream_reset);
            assert_eq!(w.viewer.handle.view_fps(), ViewFps::Adaptive);
        } else if cap == 360 {
            for rate in ViewFps::ALL.into_iter().skip(1) {
                w.live_click(&rate.cap().unwrap().to_string());
                assert_eq!(w.viewer.handle.view_fps(), rate);
                assert!(!w.viewer.input.anything_down());
            }
        } else {
            w.live_click("30");
            w.live_click("144");
            assert_eq!(w.viewer.handle.view_fps(), ViewFps::Fps30);
        }
    }
    assert_eq!(std::fs::read_dir(dir.join("display")).unwrap().count(), 0);
    std::fs::remove_dir_all(dir).unwrap();
}
