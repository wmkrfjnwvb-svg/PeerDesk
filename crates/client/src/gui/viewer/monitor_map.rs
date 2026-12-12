//! 切屏菜单。预览只用于辨认，选择始终来自本次握手列表中的完整 Monitor。

mod layout;

use super::{font, options, space, text, Monitor, Palette, Strings, Weight};
use crate::gui::theme::{font_id, radius, size};
use eframe::egui::{self, vec2, Align2, Rect, Sense, Stroke, StrokeKind, Ui};

fn name(s: &Strings, i: usize) -> String {
    let base = if i == 0 {
        s.primary_monitor
    } else {
        s.monitor_label
    };
    format!("{base} {}", i + 1)
}

fn label(s: &Strings, i: usize, d: &Monitor) -> String {
    format!(
        "{}  ·  {}×{}  ({}, {})",
        name(s, i),
        d.width,
        d.height,
        d.x,
        d.y
    )
}

// 常用信息分两列。窄窗口及异常长的尺寸走可折行的单列按钮。
// 在示意图上保留坐标供悬停核对，镜像屏仍使用本次握手的完整身份。
fn row(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    i: usize,
    d: &Monitor,
    selected: bool,
) -> egui::Response {
    let title = name(s, i);
    let extent = format!("{} × {}", d.width, d.height);
    let width = (ui.available_width() - space::S4).max(1.);
    let measure = |v: &str| {
        ui.painter()
            .layout_no_wrap(v.to_owned(), font_id(font::SMALL, Weight::Medium), p.ink)
            .size()
            .x
    };
    let columns = measure(&title) + measure(&extent) + space::S48 <= width;
    let summary = if columns {
        title
    } else {
        format!("{title}  ·  {extent}")
    };
    let button = egui::Button::selectable(selected, text(summary, font::SMALL, Weight::Medium))
        .wrap()
        .min_size(vec2(width, size::CONTROL_SMALL));
    let response = ui.add(button);
    if columns {
        let ink = if selected { p.accent.text } else { p.muted };
        ui.painter().text(
            response.rect.right_center() - vec2(space::S12, 0.),
            Align2::RIGHT_CENTER,
            extent,
            font_id(font::SMALL, Weight::Medium),
            ink,
        );
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Button,
            ui.is_enabled(),
            selected,
            label(s, i, d),
        )
    });
    response
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    screen: egui::Vec2,
    active: Option<Monitor>,
    list: &[Monitor],
) -> Option<Monitor> {
    let panel = options::panel_size(screen);
    ui.set_width(panel.x);
    ui.spacing_mut().item_spacing.y = space::S4;
    let top = ui.next_widget_position().y;
    let height = (panel.y - 100.).clamp(60., 120.);
    let screens: Vec<_> = list.iter().map(|d| (d.x, d.y, d.width, d.height)).collect();
    let map = layout::layout(&screens, panel.x, height);
    let current = list.iter().position(|d| Some(*d) == active);
    let title = current.map_or_else(
        || s.switch_monitor.to_owned(),
        |i| format!("{} {}", s.monitor_current, i + 1),
    );
    let mode = if map.spatial {
        s.monitor_layout
    } else {
        s.monitor_numbers
    };
    options::heading(ui, p, &format!("{title}  ·  {mode}"));

    let (preview, response) = ui.allocate_exact_size(vec2(panel.x, height), Sense::hover());
    let tile_rect = |tile: &layout::Tile| {
        Rect::from_min_size(
            preview.min + vec2(tile.x, tile.y),
            vec2(tile.width, tile.height),
        )
        .shrink(space::S2)
    };
    ui.painter().rect_filled(preview, radius::CONTROL, p.bg);
    let mut highlight = response
        .hover_pos()
        .and_then(|at| map.tiles.iter().position(|t| tile_rect(t).contains(at)));
    if let Some((i, d)) = highlight.and_then(|i| list.get(i).map(|d| (i, d))) {
        response.on_hover_text(label(s, i, d));
    }
    ui.add_space(space::S4);
    options::note(ui, p, s.switch_monitor_hint);
    ui.add_space(space::S4);
    let gutter = options::scroll_gutter(ui);
    let remaining = panel.y - (ui.next_widget_position().y - top);
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .max_height(remaining.max(size::CONTROL_SMALL))
        .min_scrolled_height(size::CONTROL_SMALL)
        .animated(false)
        .show(ui, |ui| {
            ui.set_width((panel.x - gutter - space::S4).max(1.));
            for (i, d) in list.iter().enumerate() {
                let selected = current == Some(i);
                let response = row(ui, p, s, i, d, selected);
                options::option_outline(ui, p, &response, highlight == Some(i));
                if response.hovered() || (response.has_focus() && highlight.is_none()) {
                    highlight = Some(i);
                }
                if response.clicked() {
                    chosen = (!selected).then_some(*d);
                    ui.close();
                }
            }
        });
    // 列表滚动不移动示意图。在同一遍绘制中把鼠标所在行对应回编号。
    for (i, tile) in map.tiles.iter().enumerate() {
        draw_tile(
            ui,
            p,
            tile_rect(tile),
            i,
            current == Some(i),
            highlight == Some(i),
        );
    }
    chosen
}

fn draw_tile(ui: &Ui, p: &Palette, rect: Rect, i: usize, active: bool, hovered: bool) {
    let (fill, ink) = if active {
        (p.accent.solid, p.on_accent)
    } else if hovered {
        (p.accent.soft, p.accent.text)
    } else {
        (p.track, p.ink)
    };
    let border = if hovered {
        Stroke::new(size::LINE_STRONG, p.ring)
    } else {
        Stroke::new(size::LINE, p.line_strong)
    };
    ui.painter()
        .rect(rect, radius::CONTROL, fill, border, StrokeKind::Inside);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        (i + 1).to_string(),
        font_id(font::CAPTION, Weight::Semibold),
        ink,
    );
}
