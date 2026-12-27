//! 连接详情。固定标题和关闭按钮，只滚动统计内容。
use super::*;
use crate::gui::{
    state::DetailRows,
    theme::{font_id, quiet_icon, radius},
};
use egui::{Align, Layout, Ui};

/// Choose the largest unobstructed space next to the actual toolbar. This
/// also handles user positioning, stacked rows and a change of orientation.
fn panel_bounds(screen: Rect, bar: Rect) -> Rect {
    let room = screen.shrink(10.);
    let bar = bar.expand(8.);
    let candidates = [
        room.with_min_y(bar.bottom().max(room.top())),
        room.with_max_y(bar.top().min(room.bottom())),
        room.with_min_x(bar.right().max(room.left())),
        room.with_max_x(bar.left().min(room.right())),
    ];
    let score = |r: Rect| {
        let width = r.width().clamp(0., 366.);
        let height = r.height().clamp(0., 480.);
        // Always preserve the heading and a usable scroll viewport.
        if width >= 202. && height >= 100. {
            width * height
        } else {
            0.
        }
    };
    let mut best = candidates[0];
    for r in &candidates[1..] {
        if score(*r) > score(best) {
            best = *r;
        }
    }
    if score(best) == 0. {
        room
    } else {
        best
    }
}

pub(super) fn show(
    ctx: &egui::Context,
    id: ViewportId,
    s: &Strings,
    p: &Palette,
    path: &str,
    rows: Option<&DetailRows>,
    bar: Rect,
) -> bool {
    let screen = ctx.screen_rect();
    let bounds = panel_bounds(screen, bar);
    let width = (bounds.width() - 30.).clamp(160., 336.);
    let height = (bounds.height() - 66.).max(36.);
    let short = height < 120.;
    let mut open = true;
    egui::Area::new(egui::Id::new(("connection-details", id)))
        .order(egui::Order::Middle)
        .anchor(Align2::RIGHT_TOP, bounds.right_top() - screen.right_top())
        .default_size(vec2(width + 30., height + 64.))
        .show(ctx, |ui| {
            menus::frame(ctx, p)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.set_max_height(height + 48.);
                    ui.spacing_mut().item_spacing.y = space::S6;
                    ui.horizontal(|ui| {
                        let title_size = if width < 218. {
                            font::BODY
                        } else {
                            font::SUBTITLE
                        };
                        ui.label(text(s.d_title, title_size, Weight::Semibold).color(p.ink));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if quiet_icon(ui, p, icon::X, s.close).clicked() {
                                open = false;
                            }
                            if let Some(data) = rows.filter(|_| width >= 292.) {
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
                                    if let Some(data) = rows.filter(|_| width < 292.) {
                                        let signal = status_color(data.level);
                                        let _ =
                                            pill(ui, p, data.status, signal).on_hover_text(s.d_net);
                                    }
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
                                if width < 292. {
                                    let signal = status_color(data.level);
                                    let _ = pill(ui, p, data.status, signal).on_hover_text(s.d_net);
                                }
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
    let width = ui.available_width();
    // A long latency value must not run into the next column in a side panel.
    let compact = metrics.iter().any(|(key, value)| {
        let measure = |label: &str, font| {
            ui.painter()
                .layout_no_wrap(label.to_owned(), font, p.ink)
                .size()
                .x
        };
        let label = measure(key, font_id(font::CAPTION, Weight::Medium));
        let number = measure(value, font_id(font::BODY, Weight::Semibold));
        label.max(number) + space::S12 > width / 3.
    });
    if compact {
        Frame::new()
            .fill(p.row_hover)
            .inner_margin(egui::Margin::symmetric(8, 6))
            .corner_radius(radius::CONTROL)
            .show(ui, |ui| {
                ui.set_width(width - space::S16);
                for (key, value) in metrics {
                    ui.horizontal(|ui| {
                        ui.label(text(*key, font::SMALL, Weight::Medium).color(p.muted));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(text(value, font::BODY, Weight::Semibold).color(p.ink));
                        });
                    });
                }
            });
        return;
    }
    let (rect, response) = ui.allocate_exact_size(vec2(width, 64.), egui::Sense::hover());
    response.widget_info(|| {
        let text = metrics
            .iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ");
        egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text)
    });
    let paint = ui.painter();
    paint.rect_filled(
        rect,
        radius::CONTROL,
        if p.dark { p.bg } else { p.row_hover },
    );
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
        ui.add(egui::Label::new(text(title, font::BODY, Weight::Semibold).color(p.ink)).wrap());
    });
    ui.add_space(space::S2);
    for (name, value) in rows {
        // Avoid splitting codec names, units or trailing parentheses across
        // narrow columns. Long pairs become a label and a full-width value.
        let width = ui.available_width();
        let paint = ui.painter();
        let label = paint.layout(
            (*name).into(),
            font_id(font::SMALL, Weight::Regular),
            p.muted,
            width,
        );
        let data = paint.layout(
            value.clone(),
            font_id(font::SMALL, Weight::Medium),
            p.ink,
            width,
        );
        let stacked = label.size().x + data.size().x + space::S12 > width
            || label.rows.len() > 1
            || data.rows.len() > 1;
        let h = if stacked {
            label.size().y + data.size().y + space::S4
        } else {
            label.size().y.max(data.size().y).max(20.)
        };
        let (rect, response) = ui.allocate_exact_size(vec2(width, h), egui::Sense::hover());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("{name} {value}"))
        });
        let paint = ui.painter();
        if stacked {
            paint.galley(rect.left_top(), label, p.muted);
            paint.galley(rect.left_bottom() - vec2(0., data.size().y), data, p.ink);
            continue;
        }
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
