//! 切屏菜单。预览只用于辨认，选择始终来自本次握手列表中的完整 Monitor。

mod layout;

use super::{font, options, space, text, Monitor, Palette, Strings, Weight};
use crate::gui::theme::{font_id, radius, size};
use eframe::egui::{self, vec2, Align2, Rect, Sense, Stroke, StrokeKind, Ui};

fn label(s: &Strings, i: usize, d: &Monitor) -> String {
    let name = if i == 0 {
        s.primary_monitor
    } else {
        s.monitor_label
    };
    format!(
        "{name} {}  ·  {}×{}  ({}, {})",
        i + 1,
        d.width,
        d.height,
        d.x,
        d.y
    )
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
    let mut highlight = response
        .hover_pos()
        .and_then(|at| map.tiles.iter().position(|t| tile_rect(t).contains(at)));
    if let Some((i, d)) = highlight.and_then(|i| list.get(i).map(|d| (i, d))) {
        response.on_hover_text(label(s, i, d));
    }
    options::note(ui, p, s.switch_monitor_hint);
    let gutter = options::scroll_gutter(ui);
    let remaining = panel.y - (ui.next_widget_position().y - top);
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .max_height(remaining.max(size::CONTROL_SMALL))
        .min_scrolled_height(size::CONTROL_SMALL)
        .animated(false)
        .show(ui, |ui| {
            ui.set_width((panel.x - gutter).max(1.));
            for (i, d) in list.iter().enumerate() {
                let selected = current == Some(i);
                let row = egui::Button::selectable(
                    selected,
                    text(label(s, i, d), font::SMALL, Weight::Medium),
                )
                .wrap()
                .min_size(vec2(ui.available_width(), size::CONTROL_SMALL));
                let response = ui.add(row);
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
