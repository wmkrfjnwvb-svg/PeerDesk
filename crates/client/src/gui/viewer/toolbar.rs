//! 顶部助手的开合与手动定位。把手独立于工具条，切换时保留原点击位置。
use super::*;
use crate::gui::theme::{self, radius, size};
use egui::{Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType};

fn clamp_x(screen: Rect, x: f32, inset: f32) -> f32 {
    let room = (screen.width() / 2. - inset).max(0.);
    let center = screen.center().x;
    x.clamp(center - room, center + room)
}

impl Viewer {
    /// 仅供当前会话使用，返回 None 表示等待用户选择。
    pub(super) fn disconnect_dialog(
        &self,
        ctx: &egui::Context,
        p: &Palette,
        s: &Strings,
    ) -> Option<bool> {
        let screen = ctx.screen_rect();
        let compact = screen.width() < 430. || screen.height() < 300.;
        let padding = if compact { 14 } else { 20 };
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(size::LINE, p.line))
            .corner_radius(radius::PANEL)
            .shadow(ctx.style().visuals.popup_shadow)
            .inner_margin(egui::Margin::same(padding));
        let modal = egui::Modal::new(egui::Id::new(("disconnect", self.id)))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(115))
            .show(ctx, |ui| {
                let width = (screen.width() - space::S24).min(408.) - 2. * f32::from(padding);
                ui.set_width(width.max(180.));
                ui.spacing_mut().item_spacing.y = space::S8;
                ui.label(
                    text(
                        s.disconnect_prompt,
                        if compact { font::HEADING } else { font::TITLE },
                        Weight::Semibold,
                    )
                    .color(p.ink),
                );
                let clean = self
                    .device_name()
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let device = if clean.is_empty() {
                    s.remote_device
                } else {
                    &clean
                };
                let name = theme::middle_ellipsis(
                    ui,
                    device,
                    (width - space::S24).max(space::S48),
                    theme::font_id(font::BODY, Weight::Regular),
                );
                ui.add(
                    egui::Label::new(
                        text(
                            s.disconnect_body.replace("{name}", &name),
                            font::BODY,
                            Weight::Regular,
                        )
                        .color(p.muted),
                    )
                    .wrap(),
                );
                ui.add_space(if compact { space::S4 } else { space::S12 });
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), space::S36),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = space::S12;
                        let size = ControlSize::Medium;
                        let go = theme::danger_button_width(ui, p, s.disconnect, size, 80.);
                        let cancel =
                            theme::secondary_button_width(ui, p, s.cancel, size, true, 80.);
                        if ui.memory(|m| m.focused().is_none()) {
                            cancel.request_focus();
                        }
                        if cancel.clicked() {
                            ui.close();
                        }
                        go.clicked()
                    },
                )
                .inner
            });
        if modal.should_close() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            Some(false)
        } else {
            modal.inner.then_some(true)
        }
    }

    pub(super) fn hide_tools(&mut self) {
        self.assistant = false;
        self.assistant_options = false;
        self.confirm_stop = false;
    }

    /// 顶边小把手只有一层命中区，悬停、画面尺寸变化和首图到达都不改变开合状态。
    pub(super) fn toolbar_tab(&mut self, ctx: &egui::Context, p: &Palette, s: &Strings) {
        let screen = ctx.screen_rect();
        let x = self.assistant_at.map_or(screen.center().x, |at| at.x);
        let hit = vec2(52., space::S20);
        egui::Area::new(egui::Id::new(("toolbar-tab", self.id)))
            .movable(false)
            .fade_in(false)
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_TOP)
            .current_pos(pos2(clamp_x(screen, x, hit.x / 2.), screen.top()))
            .default_size(hit)
            .show(ctx, |ui| {
                let (rect, tab) = ui.allocate_exact_size(hit, Sense::click_and_drag());
                let action = if self.assistant { s.collapse } else { s.expand };
                let mode = if self.handle.host_view_only() {
                    Some((icon::LOCK_SIMPLE, s.host_view_only_badge))
                } else if self.handle.view_only() {
                    Some((icon::EYE, s.view_only))
                } else {
                    None
                };
                let hint = mode.map_or_else(
                    || action.to_owned(),
                    |(_, mode)| format!("{mode} · {action}"),
                );
                tab.widget_info(|| {
                    WidgetInfo::selected(WidgetType::Button, true, self.assistant, &hint)
                });
                let tab = tab.on_hover_text(hint);
                let paint = ui.painter();
                let face = rect.with_max_y(rect.bottom() - space::S2);
                let corners = egui::CornerRadius {
                    sw: 8,
                    se: 8,
                    ..Default::default()
                };
                let hot = tab.hovered() || tab.has_focus();
                let fill = if tab.is_pointer_button_down_on() {
                    p.track
                } else if hot {
                    p.accent.soft
                } else {
                    p.surface
                };
                let edge = if tab.has_focus() {
                    Stroke::new(size::LINE_STRONG, p.ring)
                } else {
                    Stroke::new(size::LINE, if hot { p.link() } else { p.line_strong })
                };
                paint.rect(face, corners, fill, edge, StrokeKind::Inside);
                let ink = if hot { p.link() } else { p.ink };
                let center = face.center();
                if let Some((icon, _)) = mode {
                    paint.text(
                        center - vec2(space::S10, 0.),
                        Align2::CENTER_CENTER,
                        icon,
                        FontId::proportional(font::BODY),
                        ink,
                    );
                }
                paint.text(
                    center + vec2(if mode.is_some() { space::S10 } else { 0. }, 0.),
                    Align2::CENTER_CENTER,
                    if self.assistant {
                        icon::CARET_UP
                    } else {
                        icon::CARET_DOWN
                    },
                    FontId::proportional(font::SUBTITLE),
                    ink,
                );
                if tab.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                    let x = clamp_x(screen, rect.center().x + tab.drag_delta().x, hit.x / 2.);
                    let y = self.assistant_at.map_or(screen.top() + hit.y, |at| at.y);
                    self.assistant_at = Some(pos2(x, y));
                } else if tab.clicked() {
                    if self.assistant {
                        egui::Popup::close_all(ctx);
                        self.hide_tools();
                    } else {
                        self.assistant = true;
                    }
                    ctx.request_repaint();
                }
            });
    }

    pub(super) fn grip(&mut self, ui: &mut Ui, p: &Palette, s: &Strings, at: Pos2) {
        let tip = if s.lang == crate::gui::i18n::Lang::Zh {
            "拖动以移动助手，单击切换横排或竖排"
        } else {
            "Drag to move, click to switch orientation"
        };
        let (rect, grip) = ui.allocate_exact_size(
            vec2(space::S24, size::CONTROL_SMALL),
            Sense::click_and_drag(),
        );
        let grip = grip
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text(tip);
        grip.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tip));
        let hot = grip.hovered() || grip.has_focus() || grip.dragged();
        if hot {
            ui.painter().rect_filled(rect, radius::CONTROL, p.hover);
        }
        if grip.has_focus() {
            ui.painter().rect_stroke(
                rect,
                radius::CONTROL,
                Stroke::new(size::LINE_STRONG, p.ring),
                StrokeKind::Inside,
            );
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon::DOTS_SIX_VERTICAL,
            FontId::proportional(font::ICON),
            if hot { p.link() } else { p.muted },
        );
        if grip.clicked() {
            self.assistant_vertical = !self.assistant_vertical;
        }
        if grip.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            let moved = at + grip.drag_delta();
            let screen = ui.ctx().screen_rect();
            let top = screen.top() + space::S20;
            self.assistant_at = Some(pos2(
                clamp_x(screen, moved.x, 40.),
                moved.y.clamp(top, (screen.bottom() - 40.).max(top)),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewport_smaller_than_the_handle_centers_it() {
        let tiny = Rect::from_min_size(Pos2::ZERO, vec2(24., 12.));
        assert_eq!(clamp_x(tiny, -120., 26.), 12.);
        assert_eq!(clamp_x(tiny, 120., 40.), 12.);
    }
}
