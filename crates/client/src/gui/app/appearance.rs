//! 设置页的浅色、深色、跟随系统选项。固定三个选项的点击范围，切换时不改变布局。
use super::{egui, font, radius, size, theme, Align, Appearance, Layout, Palette, Strings, Weight};
use egui::{vec2, Align2, Stroke, StrokeKind, Ui};

pub(super) fn picker(ui: &mut Ui, p: &Palette, s: &Strings, current: Appearance) -> Appearance {
    let mut chosen = current;
    ui.allocate_ui_with_layout(
        vec2(244., 38.),
        Layout::left_to_right(Align::Center),
        |ui| {
            egui::Frame::new()
                .fill(p.nav)
                .corner_radius(radius::TRACK)
                .inner_margin(3)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    for (mode, label, width) in [
                        (Appearance::Light, s.appearance_light, 71.),
                        (Appearance::Dark, s.appearance_dark, 71.),
                        (Appearance::System, s.appearance_system, 92.),
                    ] {
                        let selected = mode == current;
                        let (area, response) =
                            ui.allocate_exact_size(vec2(width, 32.), egui::Sense::click());
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::RadioButton,
                                true,
                                selected,
                                label,
                            )
                        });
                        let hot =
                            theme::transition(ui, response.id.with("mode"), response.hovered());
                        let fill = if selected {
                            p.surface
                        } else {
                            theme::lerp(p.nav, p.hover, hot)
                        };
                        let stroke = if selected {
                            Stroke::new(size::LINE, p.line)
                        } else {
                            Stroke::NONE
                        };
                        ui.painter()
                            .rect(area, radius::CONTROL, fill, stroke, StrokeKind::Inside);
                        if response.has_focus() {
                            ui.painter().rect_stroke(
                                area.expand(2.),
                                radius::CONTROL,
                                Stroke::new(size::LINE, p.ring),
                                StrokeKind::Outside,
                            );
                        }
                        let (weight, ink) = if selected {
                            (Weight::Semibold, p.ink)
                        } else {
                            (Weight::Regular, p.muted)
                        };
                        ui.painter().text(
                            area.center(),
                            Align2::CENTER_CENTER,
                            label,
                            theme::font_id(font::SMALL, weight),
                            ink,
                        );
                        if response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            chosen = mode;
                        }
                    }
                });
        },
    );
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::theme::{icon, space};
    use crate::gui::{
        i18n::{EN, ZH},
        theme,
    };
    use egui::Rect;

    fn click(s: &Strings, pos: egui::Pos2) -> Appearance {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        let mut current = Appearance::Dark;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for events in [
            vec![],
            vec![egui::Event::PointerMoved(pos), button(true)],
            vec![button(false)],
        ] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(640., 120.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                current = picker(ui, &Palette::DARK, s, current);
                            });
                        });
                    });
            });
        }
        current
    }

    #[test]
    fn each_segment_selects_the_correct_theme_in_a_right_aligned_row() {
        for s in [&ZH, &EN] {
            for (x, mode) in [
                (588., Appearance::System),
                (430., Appearance::Light),
                (510., Appearance::Dark),
            ] {
                for y in [10., 29.] {
                    assert_eq!(click(s, egui::pos2(x, y)), mode);
                }
            }
            assert_eq!(click(s, egui::pos2(240., 35.)), Appearance::Dark);
        }
    }

    /// 用键盘从尚无焦点的设置页进入控件，核对绘图命令中的实际边框和激活时机。
    fn keyboard_choice(
        kind: StrokeKind,
        width: f32,
        mut draw: impl FnMut(&mut Ui, &Palette) -> bool,
    ) {
        use super::super::device_tests::press;
        use egui::{Key, Shape};
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        ctx.set_theme(egui::Theme::Dark);
        let p = Palette::DARK;
        let mut frame = |events| {
            let mut activated = false;
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    activated |= draw(ui, &p);
                });
            });
            (output, activated)
        };
        assert!(!frame(vec![]).1);
        assert!(!frame(vec![press(Key::Tab)]).1);
        let (focused, changed) = frame(vec![]);
        assert!(!changed);
        let id = ctx.memory(|m| m.focused()).unwrap();
        let rect = ctx.read_response(id).unwrap().rect;
        let ring = match kind {
            StrokeKind::Outside => rect.expand(space::S2),
            StrokeKind::Inside | StrokeKind::Middle => rect,
        };
        let painted = |out: &egui::FullOutput| {
            out.shapes.iter().any(|entry| {
                matches!(&entry.shape, Shape::Rect(shape)
                if shape.stroke == Stroke::new(width, p.ring)
                && shape.stroke_kind == kind && shape.rect == ring)
            })
        };
        assert!(painted(&focused));
        assert!(frame(vec![press(Key::Space)]).1);
        let (blurred, changed) = frame(vec![press(Key::Escape)]);
        assert!(!changed && !painted(&blurred));
    }

    #[test]
    fn settings_draw_a_focus_ring_and_only_change_on_keyboard_activation() {
        keyboard_choice(StrokeKind::Inside, size::LINE_STRONG, |ui, p| {
            theme::settings_item(ui, p, icon::DESKTOP, "This PC", false).clicked()
        });
        let mut checked = false;
        keyboard_choice(StrokeKind::Outside, size::LINE_STRONG, |ui, p| {
            theme::checkbox(ui, p, &mut checked, "Remember", true).changed()
        });
        assert!(checked);
        let mut mode = false;
        keyboard_choice(StrokeKind::Inside, size::LINE_STRONG, |ui, p| {
            theme::segmented(ui, p, &mut mode, &[(true, "On"), (false, "Off")])
        });
        assert!(mode);
        let mut current = Appearance::Dark;
        keyboard_choice(StrokeKind::Outside, size::LINE, |ui, p| {
            let next = picker(ui, p, &EN, current);
            let changed = next != current;
            current = next;
            changed
        });
        assert_eq!(current, Appearance::Light);
    }
}
