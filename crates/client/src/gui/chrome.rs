//! 主窗口的标题栏。只允许在空白处拖动，按钮沿用窗口正常的关闭和最小化事件。
use super::i18n::Strings;
use super::theme::{font, icon, size, space, text, Palette, Weight};
use eframe::egui::{self, Align, Layout, Sense, Ui, ViewportBuilder, ViewportCommand};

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
