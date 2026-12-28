//! 设备列表与分组共用的列。按钮文字会随窗口状态改变，前面的列不能跟着移动。
use super::{
    egui, font, history, radius, size, space, status_dot, text, theme, Align, Layout, Palette,
    Strings, Weight,
};
use crate::gui::i18n::Lang;
use egui::{pos2, vec2, Rect, Sense, Ui};

pub(super) const HEADER: f32 = size::CONTROL_SMALL;

pub(super) struct Columns {
    pub(super) compact: bool,
    status: f32,
    last: f32,
    actions: f32,
}

impl Columns {
    pub(super) fn new(rect: Rect, lang: Lang) -> Self {
        // 给终端、文件及已打开标记留位。缩窄时先截断设备名，完整名称悬停可见。
        let (status_width, last_width, actions_width) = match lang {
            Lang::Zh => (114., 102., 294.),
            Lang::En => (136., 108., 366.),
        };
        // 设备码的末三位常是同名设备的唯一区别。优先保留完整标识和状态；
        // 列宽不足时只将两个次要操作切成带说明的图标，不按单行按钮状态重新分列。
        let identity_width = 236.; // 头像和内边距 66、标识 154、列间距 16
        let compact = rect.width() < identity_width + status_width + last_width + actions_width;
        let actions = rect.right() - if compact { 266. } else { actions_width };
        let last = actions - last_width;
        Self {
            compact,
            status: last - status_width,
            last,
            actions,
        }
    }
}

pub(super) fn header(ui: &mut Ui, p: &Palette, s: &Strings) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER), Sense::hover());
    let columns = Columns::new(rect, s.lang);
    let corners = egui::CornerRadius {
        sw: 0,
        se: 0,
        ..radius::PANEL.into()
    };
    ui.painter().rect_filled(rect, corners, p.surface);
    ui.painter().hline(
        rect.x_range(),
        rect.bottom(),
        egui::Stroke::new(size::LINE, p.line_soft),
    );
    for (x, label) in [
        (rect.left() + space::S16, s.col_name),
        (columns.status, s.col_status),
        (columns.last, s.col_last),
        (columns.actions + space::S16, s.col_actions),
    ] {
        ui.painter().text(
            pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            theme::font_id(font::SMALL, Weight::Medium),
            p.muted,
        );
    }
}

fn cell(ui: &mut Ui, rect: Rect, label: &str, color: egui::Color32, details: &str) {
    let mut area = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    area.add(
        egui::Label::new(text(label, font::SMALL, Weight::Regular).color(color))
            .selectable(false)
            .truncate(),
    )
    .on_hover_text(details);
}

/// 返回名称和设备码能用到的右边界。
pub(super) fn details(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    rect: Rect,
    row: &history::Row,
    actions_left: f32,
) -> f32 {
    let cols = Columns::new(rect, s.lang);
    let status_color = if row.dot == history::Dot::Online {
        p.direct.text
    } else {
        p.muted
    };
    let area = |start, end: f32| {
        Rect::from_min_max(
            pos2(start, rect.top()),
            pos2((end - space::S12).max(start), rect.bottom()),
        )
    };
    status_dot(
        ui.painter(),
        pos2(cols.status + size::DOT / 2., rect.center().y),
        p,
        row.dot,
    );
    cell(
        ui,
        area(cols.status + space::S16, cols.last),
        row.status,
        status_color,
        &row.status_detail,
    );
    cell(
        ui,
        area(cols.last, actions_left),
        &row.last,
        p.muted,
        &row.last_tip,
    );
    cols.status - space::S16
}

impl super::App {
    /// 数量跟随当前页签，有筛选时显示命中数量，不能把其他页的设备计进来。
    pub(super) fn device_count(
        &self,
        ui: &mut Ui,
        p: &Palette,
        rows: &[history::Row],
        total: usize,
        server_only: bool,
    ) {
        // 设备订阅独立于本机被控注册。收到完整结果前只显示设备数。
        let known = rows
            .iter()
            .all(|row| matches!(row.dot, history::Dot::Online | history::Dot::Offline));
        let label = if known && server_only && rows.len() == total {
            let online = rows
                .iter()
                .filter(|r| r.dot == history::Dot::Online)
                .count();
            self.s
                .devices_online_count
                .replace("{on}", &online.to_string())
                .replace("{total}", &total.to_string())
        } else {
            history::count_text(total, rows.len(), self.s)
        };
        let galley = ui.painter().layout_no_wrap(
            label,
            theme::font_id(font::SMALL, Weight::Regular),
            p.muted,
        );
        if galley.size().x <= ui.available_width() {
            let count = ui.label(galley);
            if !known && server_only {
                count.on_hover_text(self.s.devices_status_unknown);
            }
        }
    }
}

/// Use the same response for painting, focus, pointer input and keyboard activation.
pub(super) fn view_switch(ui: &mut Ui, p: &Palette, lang: Lang, cards: &mut bool) {
    for grid in [true, false] {
        let caption = match (lang, grid) {
            (Lang::Zh, true) => "网格视图",
            (Lang::Zh, false) => "列表视图",
            (Lang::En, true) => "Grid view",
            (Lang::En, false) => "List view",
        };
        let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(34.), Sense::click());
        if response.clicked() {
            *cards = grid;
        }
        let selected = grid == *cards;
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, caption)
        });
        let paint = ui.painter();
        if selected || response.hovered() {
            paint.rect_filled(rect, 8., if selected { p.accent.soft } else { p.row_hover });
        }
        if response.has_focus() {
            paint.rect_stroke(
                rect,
                8.,
                egui::Stroke::new(1.5_f32, p.ring),
                egui::StrokeKind::Inside,
            );
        }
        let center = rect.center();
        let ink = if selected { p.link() } else { p.muted };
        if grid {
            for x in [-4.5, 4.5] {
                for y in [-4.5, 4.5] {
                    let r = Rect::from_center_size(center + vec2(x, y), vec2(6., 6.));
                    paint.rect_stroke(
                        r,
                        1,
                        egui::Stroke::new(1.5_f32, ink),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        } else {
            for y in [-5., 0., 5.] {
                paint.circle_filled(center + vec2(-7., y), 1.2, ink);
                paint.hline(
                    (center.x - 3.)..=(center.x + 8.),
                    center.y + y,
                    egui::Stroke::new(1.5_f32, ink),
                );
            }
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(caption);
    }
}
