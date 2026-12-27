//! 设置页的主题预览。缩略图只取界面配色和布局，不读取本机画面或凭据。
use super::{
    egui, font, icon, radius, size, space, theme, Align, Appearance, Layout, Palette, Strings,
    Weight,
};
use egui::{vec2, Align2, Painter, Rect, Stroke, StrokeKind, Ui};

const WIDTH: f32 = 108.;
const HEIGHT: f32 = 80.;

pub(super) fn picker(ui: &mut Ui, p: &Palette, s: &Strings, current: Appearance) -> Appearance {
    let strip = vec2(3. * WIDTH + 2. * space::S12, HEIGHT);
    let mut chosen = current;
    ui.allocate_ui_with_layout(strip, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = space::S12;
        for (mode, label) in [
            (Appearance::System, s.appearance_system),
            (Appearance::Light, s.appearance_light),
            (Appearance::Dark, s.appearance_dark),
        ] {
            if option(ui, p, mode, label, mode == current).clicked() {
                chosen = mode;
            }
        }
    });
    chosen
}

fn option(
    ui: &mut Ui,
    p: &Palette,
    mode: Appearance,
    label: &str,
    selected: bool,
) -> egui::Response {
    let (area, response) = ui.allocate_exact_size(vec2(WIDTH, HEIGHT), egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, label)
    });
    let preview = Rect::from_min_size(area.min, vec2(WIDTH, HEIGHT - space::S24));
    let painter = ui.painter();
    let hot = theme::transition(
        ui,
        response.id.with("preview"),
        response.hovered() || response.has_focus(),
    );
    let stroke = if selected {
        Stroke::new(size::LINE_STRONG, p.ring)
    } else {
        Stroke::new(size::LINE, theme::lerp(p.line_strong, p.ring, hot))
    };
    mini_window(painter, preview.shrink(space::S4), mode);
    painter.rect_stroke(preview, radius::CONTROL, stroke, StrokeKind::Inside);
    if response.has_focus() {
        painter.rect_stroke(
            area.expand(space::S2),
            radius::CONTROL,
            Stroke::new(size::LINE, p.ring),
            StrokeKind::Outside,
        );
    }
    let (ink, weight) = if selected {
        (p.link(), Weight::Semibold)
    } else {
        (p.ink, Weight::Regular)
    };
    let center = area.center_bottom() - vec2(0., space::S10);
    painter.text(
        center,
        Align2::CENTER_CENTER,
        label,
        theme::font_id(font::SMALL, weight),
        ink,
    );
    if selected {
        let check = preview.right_top() + vec2(-space::S12, space::S12);
        painter.circle_filled(check, space::S8, p.accent.solid);
        painter.text(
            check,
            Align2::CENTER_CENTER,
            icon::CHECK,
            theme::font_id(font::CAPTION, Weight::Semibold),
            p.on_accent,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn mini_window(painter: &Painter, rect: Rect, mode: Appearance) {
    let left = if mode == Appearance::Dark {
        Palette::DARK
    } else {
        Palette::LIGHT
    };
    let right = if mode == Appearance::Light {
        Palette::LIGHT
    } else {
        Palette::DARK
    };
    let block = |x, y, w, h| Rect::from_min_size(rect.min + vec2(x, y), vec2(w, h));
    for (x, p) in [(0., left), (50., right)] {
        painter.rect_filled(block(x, 0., 50., 48.), space::S2, p.row_hover);
        painter.rect_filled(block(x, 0., 50., 9.), space::S2, p.track);
    }
    painter.circle_filled(rect.min + vec2(6., 4.5), space::S2, left.accent.solid);
    painter.rect_filled(block(11., 3., 14., 3.), space::S2, left.muted);
    // 预览与当前导航、连接区和本机栏的位置保持一致。
    painter.rect_filled(block(0., 9., 16., 39.), space::S2, left.bg);
    painter.rect_filled(block(2., 13., 12., 5.), space::S2, left.accent.soft);
    for y in [21., 28., 37.] {
        painter.rect_filled(block(4., y, 8., 2.), space::S2, left.muted);
    }
    painter.rect_filled(block(19., 13., 42., 8.), space::S2, left.surface);
    painter.rect_filled(block(48., 14., 12., 6.), space::S2, left.accent.solid);
    for y in [27., 34., 41.] {
        painter.rect_filled(block(20., y, 39., 2.), space::S2, left.track);
    }
    painter.rect_filled(
        block(64., 13., 32., 31.),
        space::S2,
        super::home_art::host_fill(&right),
    );
    painter.rect_filled(block(68., 18., 24., 4.), space::S2, right.ink);
    painter.rect_filled(block(68., 26., 16., 3.), space::S2, right.muted);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::{
        i18n::{EN, ZH},
        theme,
    };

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
    fn preview_and_label_choose_the_same_theme_in_a_right_aligned_row() {
        for s in [&ZH, &EN] {
            for (x, mode) in [
                (340., Appearance::System),
                (460., Appearance::Light),
                (580., Appearance::Dark),
            ] {
                for y in [20., 70.] {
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
        assert_eq!(current, Appearance::System);
    }
}
