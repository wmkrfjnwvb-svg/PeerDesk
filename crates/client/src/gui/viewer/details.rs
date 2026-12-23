//! 连接详情。固定标题和关闭按钮，只滚动统计内容。
use super::*;
use crate::gui::{
    state::DetailRows,
    theme::{font_id, quiet_icon},
};
use egui::{Align, Layout, Ui};

pub(super) fn show(
    ctx: &egui::Context,
    id: ViewportId,
    s: &Strings,
    p: &Palette,
    path: &str,
    rows: Option<&DetailRows>,
) -> bool {
    let screen = ctx.screen_rect();
    let width = (screen.width() - 54.).clamp(175., 336.);
    let top = if screen.width() < STACKED_TOOLBAR {
        104.
    } else {
        64.
    };
    let height = (screen.height() - top - 76.).max(36.);
    let short = height < 120.;
    let mut open = true;
    egui::Area::new(egui::Id::new(("connection-details", id)))
        .order(egui::Order::Middle)
        .anchor(Align2::RIGHT_TOP, vec2(-12., top))
        .default_size(vec2(width + 30., height + 64.))
        .show(ctx, |ui| {
            menus::frame(ctx, p)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.set_max_height(height + 48.);
                    ui.spacing_mut().item_spacing.y = space::S6;
                    ui.horizontal(|ui| {
                        ui.label(text(s.d_title, font::SUBTITLE, Weight::Semibold).color(p.ink));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if quiet_icon(ui, p, icon::X, s.close).clicked() {
                                open = false;
                            }
                            if let Some(data) = rows {
                                let signal = status_color(data.level);
                                let _ = pill(ui, p, data.status, signal).on_hover_text(s.d_net);
                            }
                        });
                    });
                    ui.spacing_mut().scroll = crate::gui::theme::menu_scroll();
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .min_scrolled_height(36.)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = space::S4;
                            if !short || rows.is_none() {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(icon::WIFI_HIGH)
                                            .size(font::ICON)
                                            .color(p.muted),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            text(path, font::SMALL, Weight::Medium).color(p.muted),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(format!("{} · {path}", s.d_path));
                                });
                            }
                            let Some(data) = rows else {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new().size(font::BODY));
                                    ui.label(
                                        text(s.d_waiting, font::SMALL, Weight::Regular)
                                            .color(p.muted),
                                    );
                                });
                                return;
                            };
                            if let Some(warning) = &data.warning {
                                ui.label(
                                    text(warning, font::SMALL, Weight::Medium)
                                        .color(p.signal(status_color(data.level)).text),
                                );
                            }
                            if !short {
                                ui.add_space(space::S4);
                            }
                            metrics(ui, p, &data.metrics);
                            if short {
                                ui.add(
                                    egui::Label::new(
                                        text(
                                            format!("{}  {path}", s.d_path),
                                            font::SMALL,
                                            Weight::Medium,
                                        )
                                        .color(p.muted),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(path);
                            }
                            section(ui, p, icon::MONITOR, s.d_local, &data.local);
                            ui.add_space(space::S4);
                            ui.separator();
                            section(
                                ui,
                                p,
                                icon::DESKTOP_TOWER,
                                s.d_remote,
                                data.remote.as_deref().unwrap_or_default(),
                            );
                            if data.remote.is_none() {
                                ui.add(
                                    egui::Label::new(
                                        text(s.d_old_peer, font::SMALL, Weight::Regular)
                                            .color(p.muted),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                });
        });
    open
}

fn status_color(level: NetLevel) -> Signal {
    match level {
        NetLevel::Good => Signal::Direct,
        NetLevel::Fair => Signal::Relay,
        NetLevel::Poor => Signal::Problem,
    }
}

fn metrics(ui: &mut Ui, p: &Palette, metrics: &[(&str, String); 3]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.), egui::Sense::hover());
    let paint = ui.painter();
    paint.rect_filled(rect, 10., if p.dark { p.bg } else { p.row_hover });
    let width = rect.width() / 3.;
    for (i, (label, value)) in (0_u8..).zip(metrics) {
        let x = rect.left() + width * f32::from(i);
        if i > 0 {
            paint.vline(
                x,
                rect.top() + 14. ..=rect.bottom() - 14.,
                egui::Stroke::new(1.0_f32, p.line),
            );
        }
        let center = x + width / 2.;
        paint.text(
            pos2(center, rect.top() + 18.),
            Align2::CENTER_CENTER,
            label,
            font_id(font::CAPTION, Weight::Medium),
            p.muted,
        );
        let num = if width < 100. || value.len() > 8 {
            font::BODY
        } else {
            font::HEADING
        };
        paint.text(
            pos2(center, rect.top() + 43.),
            Align2::CENTER_CENTER,
            value,
            font_id(num, Weight::Semibold),
            p.ink,
        );
    }
}

fn section(ui: &mut Ui, p: &Palette, glyph: &str, title: &str, rows: &[(&str, String)]) {
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.label(RichText::new(glyph).size(font::ICON).color(p.accent.text));
        ui.label(text(title, font::BODY, Weight::Semibold).color(p.ink));
    });
    ui.add_space(space::S2);
    for (name, value) in rows {
        // 长编解码器、网络描述和英文标签按各自栏宽换行，不改变浮窗宽度。
        let width = ui.available_width();
        let paint = ui.painter();
        let label = paint.layout(
            (*name).into(),
            font_id(font::SMALL, Weight::Regular),
            p.muted,
            width * 0.46,
        );
        let data = paint.layout(
            value.clone(),
            font_id(font::SMALL, Weight::Medium),
            p.ink,
            width - label.size().x - space::S12,
        );
        let h = label.size().y.max(data.size().y).max(20.);
        let (rect, response) = ui.allocate_exact_size(vec2(width, h), egui::Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("{name} {value}"))
        });
        let paint = ui.painter();
        paint.galley(
            rect.left_center() - vec2(0., label.size().y / 2.),
            label,
            p.muted,
        );
        paint.galley(
            rect.right_center() - vec2(data.size().x, data.size().y / 2.),
            data,
            p.ink,
        );
    }
}
