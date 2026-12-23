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
    ui.painter().rect_filled(rect, corners, p.row_hover);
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
        let registered = self.device_code.is_some()
            || self
                .service
                .as_ref()
                .is_some_and(|st| st.running && st.code.is_some());
        let label = if registered && server_only && rows.len() == total {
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
            if !registered {
                count.on_hover_text(self.s.devices_status_unknown);
            }
        }
    }
}
