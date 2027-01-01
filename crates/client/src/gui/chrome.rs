//! 主窗口的标题栏。只允许在空白处拖动，按钮沿用窗口正常的关闭和最小化事件。
use super::i18n::Strings;
use super::theme::{font, icon, size, space, text, Palette, Weight};
use eframe::egui::{self, Align, Layout, Sense, Ui, ViewportBuilder, ViewportCommand};

/// 系统逻辑点，不随应用内缩放而放大或缩小。
pub(super) const MAIN_MIN_SIZE: [f32; 2] = [800., 600.];

#[derive(Clone, Copy, PartialEq)]
struct WindowLimits {
    minimum: egui::Vec2,
    dpi: f32,
    zoom: f32,
}

/// 在主窗口的首轮布局前调用，不修改其他视口的快捷键或大小限制。
pub(super) fn update_limits(ctx: &egui::Context) {
    use egui::gui_zoom::kb_shortcuts::{ZOOM_IN, ZOOM_IN_SECONDARY, ZOOM_OUT, ZOOM_RESET};
    use egui::{vec2, Vec2, ViewportId};

    if ctx.viewport_id() != ViewportId::ROOT || ctx.current_pass_index() != 0 {
        return;
    }
    let (monitor, minimized) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().minimized));
    if minimized == Some(true) {
        return;
    }
    let zoom = ctx.zoom_factor();
    let dpi = ctx.native_pixels_per_point().unwrap_or(1.);
    let id = egui::Id::new("main-window-limits");
    let previous = ctx.data(|d| d.get_temp::<WindowLimits>(id));
    let desired = Vec2::from(MAIN_MIN_SIZE);
    // egui 0.32 在 begin_pass 更新缩放时只修正 screen_rect，monitor_size
    // 仍是 winit 按上轮缩放换算的点数。小屏为系统栏和窗口边缘留出余量。
    let minimum = monitor
        .filter(|size| size.is_finite() && size.min_elem() > 0.)
        .map(|size| {
            let screen = (size * previous.map_or(zoom, |p| p.zoom)).round();
            desired.min((screen - vec2(24., 64.)).max(screen * 0.5))
        })
        .unwrap_or_else(|| previous.map_or(desired, |p| p.minimum));
    // winit 按像素存下限；仅当原生像素值变了才发送命令，避免每帧请求重绘。
    if previous.is_none_or(|p| (p.minimum * p.dpi).round() != (minimum * dpi).round()) {
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(minimum / zoom));
    }
    let limits = WindowLimits { minimum, dpi, zoom };
    if previous != Some(limits) {
        ctx.data_mut(|d| d.insert_temp(id, limits));
    }

    let window = (ctx.screen_rect().size() * zoom).round();
    let max = (window / vec2(360., 300.)).min_elem().clamp(0.8, 2.);
    let mut target = zoom.clamp(0.8, max);
    if ctx.options(|o| o.zoom_with_keyboard) {
        // 只拦会越界的按键，其余仍由 egui 在帧尾处理。
        ctx.input_mut(|i| {
            if (max < 1. && i.consume_shortcut(&ZOOM_RESET))
                || (zoom + 0.1 > max
                    && (i.consume_shortcut(&ZOOM_IN) || i.consume_shortcut(&ZOOM_IN_SECONDARY)))
            {
                target = max;
            } else if zoom - 0.1 < 0.8 && i.consume_shortcut(&ZOOM_OUT) {
                target = 0.8;
            }
        });
    }
    if (target - zoom).abs() > f32::EPSILON {
        ctx.set_zoom_factor(target);
    }
}

/// macOS 保留原生红绿灯，其他平台自行绘制标题栏和调整大小热区。
pub fn configure(viewport: ViewportBuilder) -> ViewportBuilder {
    if cfg!(target_os = "macos") {
        viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_titlebar_buttons_shown(true)
    } else {
        // Native window clipping owns the outside edge. Transparent corners
        // otherwise turn black on compositors without alpha support.
        viewport.with_decorations(false).with_transparent(false)
    }
}

/// Borderless desktop windows need explicit edge hit testing.
fn edge(r: egui::Rect, pos: egui::Pos2) -> Option<(egui::ResizeDirection, egui::CursorIcon)> {
    use egui::{CursorIcon as C, ResizeDirection as D};
    if !r.contains(pos) || r.shrink(5.).contains(pos) {
        return None;
    }
    let x = pos.x - r.left();
    let y = pos.y - r.top();
    let right = r.width() - x;
    let bottom = r.height() - y;
    Some(if x < 12. && y < 12. {
        (D::NorthWest, C::ResizeNwSe)
    } else if right < 12. && y < 12. {
        (D::NorthEast, C::ResizeNeSw)
    } else if x < 12. && bottom < 12. {
        (D::SouthWest, C::ResizeNeSw)
    } else if right < 12. && bottom < 12. {
        (D::SouthEast, C::ResizeNwSe)
    } else if x < 5. {
        (D::West, C::ResizeHorizontal)
    } else if right < 5. {
        (D::East, C::ResizeHorizontal)
    } else if y < 5. {
        (D::North, C::ResizeVertical)
    } else {
        (D::South, C::ResizeVertical)
    })
}

fn maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

pub fn resize_edges(ctx: &egui::Context) {
    if cfg!(target_os = "macos") || maximized(ctx) || ctx.memory(|m| m.top_modal_layer().is_some())
    {
        return;
    }
    let Some(pos) = ctx.pointer_hover_pos() else {
        return;
    };
    if let Some((direction, cursor)) = edge(ctx.screen_rect(), pos) {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

pub fn drag_space(ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    if !rect.is_positive() {
        return;
    }
    let rect = if cfg!(target_os = "macos") {
        rect
    } else {
        rect.intersect(ui.ctx().screen_rect().shrink(5.))
    };
    if !rect.is_positive() {
        return;
    }
    let response = ui.interact(rect, ui.id().with("title-drag"), Sense::drag());
    if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

pub fn controls(ui: &mut Ui, p: &Palette, s: &Strings) {
    if cfg!(target_os = "macos") {
        return;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = space::S2;
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let btn = |ui: &mut Ui, glyph: &str, hint: &str| {
                let label = text(glyph, font::ICON, Weight::Regular).color(p.ink);
                let r = ui.add(
                    egui::Button::new(label)
                        .min_size(egui::vec2(space::S36, size::CONTROL_SMALL))
                        .frame_when_inactive(false),
                );
                r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, hint));
                r.on_hover_text(hint).clicked()
            };
            if ui
                .scope(|ui| {
                    ui.visuals_mut().widgets.hovered.weak_bg_fill = p.problem.soft;
                    btn(ui, icon::X, s.close)
                })
                .inner
            {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            let large = maximized(ui.ctx());
            if btn(
                ui,
                if large {
                    icon::CORNERS_IN
                } else {
                    icon::CORNERS_OUT
                },
                if large { s.restore_window } else { s.maximize },
            ) {
                ui.ctx()
                    .send_viewport_cmd(ViewportCommand::Maximized(!large));
            }
            if btn(ui, "−", s.minimize) {
                ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_edges_start_native_resize() {
        let r = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960., 680.));
        assert!(edge(r, r.center()).is_none());
        assert!(edge(r, r.right_center()).is_some());
        assert!(matches!(
            edge(r, r.left_top()),
            Some((egui::ResizeDirection::NorthWest, _))
        ));
        assert!(matches!(
            edge(r, r.right_bottom()),
            Some((egui::ResizeDirection::SouthEast, _))
        ));
    }

    #[test]
    fn resizable_window_has_only_one_title_bar() {
        let window = configure(ViewportBuilder::default().with_resizable(true));
        assert_eq!(window.resizable, Some(true));
        if cfg!(target_os = "macos") {
            assert_eq!(window.fullsize_content_view, Some(true));
            assert_eq!(window.title_shown, Some(false));
            assert_eq!(window.titlebar_buttons_shown, Some(true));
        } else {
            assert_eq!(window.decorations, Some(false));
            assert_eq!(window.transparent, Some(false));
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn title_drag_and_window_controls_do_not_overlap() {
        use crate::gui::i18n::ZH;
        for (x, expected) in [
            (74., ViewportCommand::StartDrag),
            (944., ViewportCommand::Close),
            (902., ViewportCommand::Maximized(true)),
            (865., ViewportCommand::Minimized(true)),
        ] {
            let ctx = egui::Context::default();
            let frame = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960., 680.),
                    )),
                    events,
                    ..Default::default()
                };
                let output = ctx.run(input, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            ui.horizontal(|ui| {
                                ui.set_height(size::TITLE_BAR);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    controls(ui, &Palette::LIGHT, &ZH);
                                    drag_space(ui);
                                });
                            });
                        });
                });
                output
                    .viewport_output
                    .into_values()
                    .flat_map(|v| v.commands)
                    .collect::<Vec<_>>()
            };
            let pos = egui::pos2(x, size::TITLE_BAR / 2.);
            let event = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = frame(Vec::new());
            let mut actions = frame(vec![egui::Event::PointerMoved(pos), event(true)]);
            actions.extend(frame(vec![event(false)]));
            actions.retain(|v| {
                matches!(
                    v,
                    ViewportCommand::StartDrag
                        | ViewportCommand::Close
                        | ViewportCommand::Maximized(_)
                        | ViewportCommand::Minimized(_)
                )
            });
            assert_eq!(actions, vec![expected]);
        }
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use egui::{vec2, Context, Event, Key, Modifiers, RawInput, Rect, Vec2};

    fn frame(ctx: &Context, dpi: f32, monitor: Vec2, inner: Vec2, key: Option<Key>) -> Vec<Vec2> {
        let zoom = ctx.zoom_factor();
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, inner / zoom)),
            ..Default::default()
        };
        let root = input.viewports.entry(input.viewport_id).or_default();
        root.native_pixels_per_point = Some(dpi);
        root.monitor_size = Some(monitor / zoom);
        if let Some(key) = key {
            input.events.push(Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            });
        }
        let output = ctx.run(input, update_limits);
        output
            .viewport_output
            .into_values()
            .flat_map(|v| v.commands)
            .filter_map(|cmd| {
                if let ViewportCommand::MinInnerSize(v) = cmd {
                    Some((v * ctx.pixels_per_point()).round())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn minimum_tracks_dpi_and_monitor_but_not_application_zoom() {
        let ctx = Context::default();
        let screen = vec2(1920., 1080.);
        let min = Vec2::from(MAIN_MIN_SIZE);
        assert_eq!(frame(&ctx, 1., screen, min, None), vec![min]);
        assert!(frame(&ctx, 1., screen, min, None).is_empty());
        assert_eq!(frame(&ctx, 2., screen, min, None), vec![min * 2.]);
        let small = vec2(640., 480.);
        let window = vec2(616., 416.);
        assert_eq!(frame(&ctx, 2., small, window, None), vec![window * 2.]);
        for _ in 0..12 {
            assert!(frame(&ctx, 2., small, window, Some(Key::Plus)).is_empty());
        }
        assert!(ctx.zoom_factor() > 1.);
        assert!(ctx.screen_rect().height() >= 300.);
        assert!(ctx.screen_rect().width() >= 360.);
    }

    #[test]
    fn child_windows_keep_their_shortcuts_and_size() {
        let ctx = Context::default();
        ctx.options_mut(|o| o.zoom_factor = 0.8);
        let mut input = RawInput {
            viewport_id: egui::ViewportId::from_hash_of("remote"),
            events: vec![Event::Key {
                key: Key::Minus,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        input.viewports.entry(input.viewport_id).or_default().parent = Some(egui::ViewportId::ROOT);
        let out = ctx.run(input, |ctx| {
            update_limits(ctx);
            assert!(ctx.input(|i| i.key_pressed(Key::Minus)));
        });
        assert!(out.viewport_output.values().all(|v| v.commands.is_empty()));
    }

    #[test]
    fn keyboard_zoom_stops_at_the_limits_and_still_resets() {
        let ctx = Context::default();
        let draw = |key| {
            let _ = frame(&ctx, 1., vec2(1440., 900.), vec2(960., 680.), key);
        };
        for key in [Key::Minus, Key::Equals] {
            for _ in 0..24 {
                draw(Some(key));
            }
            draw(None);
            let expected = if key == Key::Minus { 0.8 } else { 2. };
            assert!((ctx.zoom_factor() - expected).abs() < 0.001);
        }
        draw(Some(Key::Num0));
        draw(None);
        assert!((ctx.zoom_factor() - 1.).abs() < 0.001);
    }
}
