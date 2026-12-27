//! Stable destinations shared by the two session tool windows. The caller
//! resolves the target against its current device on the activation frame.
use super::i18n::{Lang, Strings};
use super::launch::Tool;
use super::theme::{self, icon, pad, space, Palette};
use eframe::egui::{self, Context, Ui};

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
        .exact_width(88.)
        .frame(
            egui::Frame::new()
                .fill(p.bg)
                .inner_margin(pad(space::S6, space::S12)),
        )
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = space::S6;
            for (target, tool, glyph, label) in destinations(s) {
                let active = tool == Some(current);
                let caption = if tool.is_none() && s.lang == Lang::En {
                    "Desktop"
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
