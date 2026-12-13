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
    let hot = response.hovered() || response.has_focus();
    let stroke = match (selected, hot) {
        (true, _) => Stroke::new(size::LINE_STRONG, p.ring),
        (_, true) => Stroke::new(size::LINE, p.ring),
        _ => Stroke::new(size::LINE, p.line_strong),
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
    let blue = theme::lerp(
        left.accent.solid,
        left.bg,
        if left.dark { 0.45 } else { 0. },
    );
    painter.rect_filled(block(5., 14., 42., 29.), space::S4, blue);
    painter.rect_filled(block(10., 21., 25., 4.), space::S2, egui::Color32::WHITE);
    painter.rect_filled(
        block(10., 30., 15., 3.),
        space::S2,
        egui::Color32::from_white_alpha(180),
    );
    for y in [14., 24.] {
        painter.rect_filled(block(53., y, 42., 7.), space::S2, right.track);
    }
    painter.rect_filled(block(53., 35., 42., 8.), space::S2, right.accent.solid);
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
}
