//! Stable destinations shared by the two session tool windows. The caller
//! resolves the target against its current device on the activation frame.
use super::i18n::{Lang, Strings};
use super::launch::Tool;
use super::theme::{self, icon, pad, space, Palette};
use eframe::egui::{self, Context, Ui};

pub(super) const RAIL: f32 = 80.;

pub(super) fn logo(ui: &mut Ui) -> Option<egui::Response> {
    ui.vertical_centered(|ui| {
        ui.set_height(53.);
        let texture = super::app::installed_icon(ui.ctx())?;
        Some(ui.image((texture, egui::Vec2::splat(29.))))
    })
    .inner
}

pub(super) fn take_settings(ctx: &Context) -> bool {
    ctx.data_mut(|data| {
        data.remove_temp::<bool>(egui::Id::new("session-settings"))
            .unwrap_or(false)
    })
}

pub(super) fn has_rail(ctx: &Context) -> bool {
    let screen = ctx.screen_rect();
    screen.width() >= 920. && screen.height() >= 360.
}

fn destinations(s: &Strings) -> [(&'static str, Option<Tool>, &'static str, &'static str); 3] {
    [
        ("desktop", None, icon::DESKTOP, s.remote_control),
        ("files", Some(Tool::Files), icon::FOLDER, s.row_files),
        (
            "terminal",
            Some(Tool::Terminal),
            icon::TERMINAL_WINDOW,
            s.row_terminal,
        ),
    ]
}

pub(super) fn rail(
    ctx: &Context,
    p: &Palette,
    s: &Strings,
    current: Tool,
    connected: bool,
) -> Option<&'static str> {
    let mut switch = None;
    if !has_rail(ctx) {
        return None;
    }
    egui::SidePanel::left("session-destinations")
        .resizable(false)
        .exact_width(RAIL)
        .frame(egui::Frame::new().fill(p.nav).inner_margin(pad(11., 20.)))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = space::S6;
            let _ = logo(ui);
            for (target, tool, glyph, label) in destinations(s) {
                let active = tool == Some(current);
                let caption = if tool.is_none() {
                    if s.lang == Lang::En {
                        "Desktop"
                    } else {
                        "桌面"
                    }
                } else {
                    label
                };
                let response = ui
                    .add_enabled_ui(active || connected, |ui| {
                        theme::destination(ui, p, glyph, caption, active, true)
                    })
                    .inner;
                if response
                    .on_hover_text(label)
                    .on_disabled_hover_text(s.fm_offline)
                    .clicked()
                    && connected
                    && !active
                {
                    switch = Some(target);
                }
            }
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                let full = ui.input(|i| i.viewport().fullscreen.unwrap_or(false));
                let (glyph, label) = if full {
                    (icon::CORNERS_IN, s.exit_fullscreen)
                } else {
                    (icon::CORNERS_OUT, s.fullscreen)
                };
                if theme::quiet_icon(ui, p, glyph, label).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
                }
                if ui.available_height() >= 36.
                    && theme::quiet_icon(ui, p, icon::GEAR_SIX, s.nav_settings).clicked()
                {
                    ctx.data_mut(|data| data.insert_temp(egui::Id::new("session-settings"), true));
                    ctx.send_viewport_cmd_to(
                        egui::ViewportId::ROOT,
                        egui::ViewportCommand::Minimized(false),
                    );
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        });
    switch
}

pub(super) fn shortcuts(
    ui: &mut Ui,
    p: &Palette,
    s: &Strings,
    current: Tool,
    connected: bool,
) -> Option<&'static str> {
    let mut switch = None;
    for (target, tool, glyph, label) in destinations(s) {
        if tool == Some(current) {
            continue;
        }
        let action = ui
            .add_enabled_ui(connected, |ui| theme::quiet_icon(ui, p, glyph, label))
            .inner;
        if action.on_disabled_hover_text(s.fm_offline).clicked() && connected {
            switch = Some(target);
        }
    }
    ui.separator();
    switch
}
