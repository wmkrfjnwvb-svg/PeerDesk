//! 主窗口的标题栏。只允许在空白处拖动，按钮沿用窗口正常的关闭和最小化事件。
use super::i18n::Strings;
use super::theme::{font, icon, size, space, text, Palette, Weight};
use eframe::egui::{self, Align, Layout, Sense, Ui, ViewportBuilder, ViewportCommand};

/// macOS 保留原生红绿灯，其他平台的固定尺寸窗口自行绘制标题栏。
pub fn configure(viewport: ViewportBuilder) -> ViewportBuilder {
    if cfg!(target_os = "macos") {
        viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_titlebar_buttons_shown(true)
    } else {
        viewport.with_decorations(false)
    }
}

pub fn drag_space(ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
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
    fn fixed_window_has_only_one_title_bar() {
        let window = configure(ViewportBuilder::default().with_resizable(false));
        assert_eq!(window.resizable, Some(false));
        if cfg!(target_os = "macos") {
            assert_eq!(window.fullsize_content_view, Some(true));
            assert_eq!(window.title_shown, Some(false));
            assert_eq!(window.titlebar_buttons_shown, Some(true));
        } else {
            assert_eq!(window.decorations, Some(false));
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn title_drag_and_window_controls_do_not_overlap() {
        use crate::gui::i18n::ZH;
        for (x, expected) in [
            (74., ViewportCommand::StartDrag),
            (944., ViewportCommand::Close),
            (902., ViewportCommand::Minimized(true)),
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
                        | ViewportCommand::Minimized(_)
                )
            });
            assert_eq!(actions, vec![expected]);
        }
    }

    #[test]
    fn fully_occupied_title_bar_does_not_register_a_drag_target() {
        for width in [0., space::S36] {
            let ctx = egui::Context::default();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let size = egui::vec2(width, size::TITLE_BAR);
                    let mut title = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(ui.min_rect().min, size)),
                    );
                    drag_space(&mut title);
                    let response = ctx.read_response(title.id().with("title-drag"));
                    assert_eq!(response.is_some(), width > 0.);
                });
            });
        }
    }
}
