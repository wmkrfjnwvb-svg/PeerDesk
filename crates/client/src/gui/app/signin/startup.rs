//! 启动登录独占窗口。保留窗口操作及隐私入口，只有表单滚动。
use super::*;
use crate::gui::chrome;
use egui::{pos2, vec2, Rect, Ui, UiBuilder};

pub(super) fn page(
    ctx: &egui::Context,
    p: &Palette,
    s: &Strings,
    height: f32,
    body: impl FnOnce(&mut Ui),
) {
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(p.surface))
        .show(ctx, |ui| {
            let screen = ui.max_rect();
            let width = (screen.width() - 2. * space::S20).clamp(144., 352.);
            let bottom = if screen.height() >= 640. {
                space::S24
            } else {
                space::S8
            };
            let footer = Rect::from_center_size(
                pos2(screen.center().x, screen.bottom() - bottom - space::S20),
                vec2(width, 40.),
            );
            let top =
                (screen.center().y - height * 0.5).max(screen.top() + size::TITLE_BAR + space::S8);
            let left = (screen.center().x - width * 0.5).round();
            let bounds = Rect::from_min_max(
                pos2(left, top.round()),
                pos2(left + width, (footer.top() - space::S8).max(top + 64.)),
            );
            let mut title = ui.new_child(
                UiBuilder::new()
                    .max_rect(
                        screen
                            .split_top_bottom_at_y(screen.top() + size::TITLE_BAR)
                            .0,
                    )
                    .layout(Layout::right_to_left(Align::Center)),
            );
            title.add_space(space::S12);
            chrome::controls(&mut title, p, s);
            chrome::drag_space(&mut title);
            let mut form = ui.new_child(UiBuilder::new().id_salt("entry-form").max_rect(bounds));
            form.spacing_mut().item_spacing = vec2(space::S8, space::S6);
            egui::ScrollArea::vertical()
                .auto_shrink([false, true])
                .max_height(bounds.height())
                .id_salt("entry-scroll")
                .show(&mut form, |ui| {
                    if let Some(logo) = installed_icon(ui.ctx()) {
                        ui.vertical_centered(|ui| {
                            ui.image((logo, egui::Vec2::splat(52.)));
                        });
                        ui.add_space(space::S8);
                    }
                    body(ui);
                });
            let mut footer = ui.new_child(
                UiBuilder::new()
                    .max_rect(footer)
                    .layout(Layout::top_down(Align::Center)),
            );
            let privacy = if s.lang == Lang::Zh {
                "隐私政策"
            } else {
                "Privacy policy"
            };
            if footer
                .add(
                    egui::Button::new(text(privacy, font::SMALL, Weight::Regular).color(p.muted))
                        .min_size(vec2(92., size::CONTROL_SMALL))
                        .frame_when_inactive(false),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                open_url(&format!("{}/privacy", update::WEBSITE));
            }
        });
    chrome::resize_edges(ctx);
}
