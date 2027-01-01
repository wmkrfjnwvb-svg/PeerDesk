//! 连接详情。固定标题和关闭按钮，只滚动统计内容。
use super::*;
use crate::gui::{
    state::DetailRows,
    theme::{font_id, quiet_icon, radius},
};
use egui::{Align, Layout, Ui};

/// Keep the panel attached to the meter, even after dragging the strip.
fn panel_bounds(screen: Rect, bar: Rect) -> Rect {
    let room = screen.shrink(8.);
    let below = room.with_min_y(bar.bottom() + 8.);
    let above = room.with_max_y(bar.top() - 8.);
    if below.height() >= above.height() {
        below
    } else {
        above
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn option(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    kind: ServerKind,
    path: Route,
    chosen: bool,
    pending: bool,
    enabled: bool,
) -> egui::Response {
    let zh = s.lang == crate::gui::i18n::Lang::Zh;
    let (glyph, title, desc) = match path {
        Route::Direct => (
            icon::ARROWS_LEFT_RIGHT,
            if kind.can_switch() {
                s.badge_direct
            } else {
                s.ip_direct
            },
            if zh {
                "两台设备直接传输，通常延迟更低"
            } else {
                "Direct connection, usually faster"
            },
        ),
        Route::Relay => (
            icon::DESKTOP_TOWER,
            s.badge_relay,
            if zh {
                "经服务器转发，适合 P2P 不稳定时"
            } else {
                "Via server when P2P is unstable"
            },
        ),
    };
    let (r, resp) = ui
        .add_enabled_ui(enabled, |ui| {
            ui.allocate_exact_size(vec2(ui.available_width(), 56.), egui::Sense::click())
        })
        .inner;
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, enabled, chosen, title)
    });
    let ink = if chosen {
        p.link()
    } else if enabled {
        p.ink
    } else {
        p.muted
    };
    let bg = if chosen {
        p.accent.soft
    } else if resp.hovered() {
        p.hover
    } else {
        p.surface
    };
    let outline = if chosen || resp.has_focus() {
        p.link()
    } else {
        p.line
    };
    let paint = ui.painter();
    paint.rect(
        r,
        9.,
        bg,
        egui::Stroke::new(1.0_f32, outline),
        egui::StrokeKind::Inside,
    );
    paint.text(
        r.left_center() + vec2(20., 0.),
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(19.),
        ink,
    );
    let head = paint.text(
        r.min + vec2(39., 7.),
        Align2::LEFT_TOP,
        title,
        font_id(font::BODY, Weight::Semibold),
        ink,
    );
    if path == Route::Direct && kind.can_switch() {
        paint.text(
            head.right_center() + vec2(8., 0.),
            Align2::LEFT_CENTER,
            if zh { "默认" } else { "Default" },
            FontId::proportional(12.),
            p.muted,
        );
    }
    let font = FontId::proportional(12.);
    let line =
        crate::gui::theme::middle_ellipsis(ui, desc, (r.width() - 74.).max(40.), font.clone());
    paint.text(
        r.min + vec2(39., 29.),
        Align2::LEFT_TOP,
        line,
        font,
        p.muted,
    );
    let end = r.right_center() - vec2(19., 0.);
    if pending {
        egui::Spinner::new()
            .color(p.link())
            .paint_at(ui, Rect::from_center_size(end, vec2(16., 16.)));
    } else if chosen {
        paint.circle_filled(end, 8., p.accent.solid);
        paint.text(
            end,
            Align2::CENTER_CENTER,
            icon::CHECK,
            FontId::proportional(12.),
            p.on_accent,
        );
    } else {
        paint.circle_stroke(end, 7., egui::Stroke::new(1.3_f32, p.line_strong));
    }
    if enabled {
        resp.on_hover_text(relay::switch_label(path, s))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show(
    ctx: &egui::Context,
    id: ViewportId,
    s: &Strings,
    p: &Palette,
    path: &str,
    rows: Option<&DetailRows>,
    bar: Rect,
    routes: impl FnOnce(&mut Ui),
) -> bool {
    let screen = ctx.screen_rect();
    let bounds = panel_bounds(screen, bar);
    let width = (bounds.width() - 30.).clamp(160., 318.);
    let height = (bounds.height() - 70.).clamp(36., 394.);
    let expanded_id = egui::Id::new(("connection-parameters", id));
    let mut open = true;
    let x = (bar.left() + 28.).clamp(
        bounds.left(),
        (bounds.right() - width - 30.).max(bounds.left()),
    );
    let above = bounds.bottom() < bar.top();
    let anchor = if above {
        pos2(x, bounds.bottom())
    } else {
        pos2(x, bounds.top())
    };
    let panel = egui::Area::new(egui::Id::new(("connection-details", id)))
        .order(egui::Order::Middle)
        .pivot(if above {
            Align2::LEFT_BOTTOM
        } else {
            Align2::LEFT_TOP
        })
        .current_pos(anchor)
        .movable(false)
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
                    ui.spacing_mut().scroll.foreground_color = false;
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .min_scrolled_height(36.)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = space::S6;
                            routes(ui);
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
                            metrics(ui, p, &data.metrics);
                            let mut expanded =
                                ctx.data(|d| d.get_temp::<bool>(expanded_id).unwrap_or(false));
                            ui.horizontal(|ui| {
                                if width < 292. {
                                    let signal = status_color(data.level);
                                    let _ = pill(ui, p, data.status, signal).on_hover_text(s.d_net);
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if quiet_icon(ui, p, icon::COPY, s.copy_details).clicked() {
                                        let mut report = vec![path.to_owned()];
                                        for (label, value) in data
                                            .metrics
                                            .iter()
                                            .chain(&data.local)
                                            .chain(data.remote.iter().flatten())
                                        {
                                            report.push(format!("{label}  {value}"));
                                        }
                                        ui.ctx().copy_text(report.join("\n"));
                                    }
                                    let chevron = if expanded {
                                        icon::CARET_UP
                                    } else {
                                        icon::CARET_DOWN
                                    };
                                    if crate::gui::theme::link_button(
                                        ui,
                                        p,
                                        &format!("{}  {chevron}", s.d_parameters),
                                    )
                                    .clicked()
                                    {
                                        expanded = !expanded;
                                        ctx.data_mut(|d| d.insert_temp(expanded_id, expanded));
                                    }
                                });
                            });
                            if !expanded {
                                return;
                            }
                            ui.separator();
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
    let outside = ctx.input(|i| {
        i.pointer.primary_clicked()
            && i.pointer
                .interact_pos()
                .is_some_and(|pos| !bar.contains(pos) && !panel.response.rect.contains(pos))
    });
    if !open || outside {
        ctx.data_mut(|d| d.remove::<bool>(expanded_id));
    }
    open && !outside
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
