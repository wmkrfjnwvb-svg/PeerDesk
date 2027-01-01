//! 设备行的右键菜单与更多按钮共用相同的可用状态和操作。
use super::{
    egui, font, history, icon, space, text, theme, Act, Device, Editing, Id, OpenState, Palette,
    Strings, Weight,
};
use egui::{Button, Ui};

pub(super) struct DeviceMenu<'a> {
    pub device: &'a Device,
    pub groups: &'a [(Id, usize, String)],
    pub row: &'a history::Row,
    pub open: OpenState,
}

pub(super) fn item(p: &Palette, glyph: &str, label: &str) -> Button<'static> {
    Button::new((
        text(glyph, font::ICON, Weight::Regular).color(p.muted),
        text(label, font::BODY, Weight::Regular).color(p.ink),
    ))
}

pub(super) fn remove(p: &Palette, label: &str) -> Button<'static> {
    Button::new((
        text(icon::TRASH, font::ICON, Weight::Regular).color(p.problem.text),
        text(label, font::BODY, Weight::Regular).color(p.problem.text),
    ))
}

pub(super) fn layout(ui: &mut Ui) {
    theme::menu_spacing(ui);
    ui.set_min_width(214.);
    ui.spacing_mut().item_spacing.x = space::S10;
}

/// 最近连接的两个入口只允许操作历史，任何宽度都不提供移除设备的命令。
pub(super) fn recent(ui: &mut Ui, p: &Palette, s: &Strings, id: Id, acts: &mut Vec<Act>) {
    layout(ui);
    if ui.add(item(p, icon::COPY, s.copy_address)).clicked() {
        acts.push(Act::Copy(id));
    }
    ui.separator();
    if ui.add(item(p, icon::X, s.recent_remove_tip)).clicked() {
        acts.push(Act::RemoveHistory(id));
    }
}

impl DeviceMenu<'_> {
    pub fn show(&self, ui: &mut Ui, p: &Palette, s: &Strings, acts: &mut Vec<Act>) {
        layout(ui);
        let id = self.device.id;
        let favorite = if self.device.favorite {
            s.remove_favorite
        } else {
            s.add_favorite
        };
        let mut favorite_button = item(p, icon::STAR, favorite);
        if self.device.favorite {
            favorite_button = favorite_button
                .right_text(text(icon::CHECK, font::BODY, Weight::Medium).color(p.link()));
        }
        if ui.add(favorite_button).clicked() {
            acts.push(Act::Favorite(id, !self.device.favorite));
        }
        if ui.add(item(p, icon::COPY, s.copy_address)).clicked() {
            acts.push(Act::Copy(id));
        }
        ui.separator();
        self.shortcuts(ui, p, s, acts);
        ui.separator();
        if ui.add(item(p, icon::KEYBOARD, s.rename)).clicked() {
            acts.push(Act::Edit(Editing::RenameDevice(id)));
        }
        let button = item(p, icon::FOLDER_OPEN, s.move_to_group).right_text(icon::CARET_RIGHT);
        egui::containers::menu::SubMenuButton::from_button(button).ui(ui, |ui| {
            self.group_choices(ui, p, s, acts);
        });
        ui.separator();
        let forget = if s.lang == super::Lang::Zh {
            "清除已记住的密码"
        } else {
            "Forget saved password"
        };
        if ui.add(item(p, icon::X, forget)).clicked() {
            acts.push(Act::AskRemove(super::removal::Target::Password(id)));
        }
        if ui.add(remove(p, s.forget_device)).clicked() {
            acts.push(Act::AskRemove(super::removal::Target::Device(id)));
        }
    }

    fn shortcuts(&self, ui: &mut Ui, p: &Palette, s: &Strings, acts: &mut Vec<Act>) {
        let id = self.device.id;
        // 与设备行和会话工具栏保持相同顺序。
        for (glyph, label, running, action) in [
            (icon::FOLDER, s.row_files, self.open.files, Act::Files(id)),
            (
                icon::TERMINAL_WINDOW,
                s.row_terminal,
                self.open.terminal,
                Act::Terminal(id),
            ),
        ] {
            let mut button = item(p, glyph, label);
            if running {
                button = button
                    .right_text(text(icon::CHECK, font::BODY, Weight::Medium).color(p.direct.text));
            }
            let response = ui
                .add_enabled(self.row.side_enabled || running, button)
                .on_disabled_hover_text(&self.row.status_detail);
            if response.clicked() {
                acts.push(action);
            }
            if running {
                response.on_hover_text(s.open_tip.replace("{name}", label));
            } else if glyph == icon::TERMINAL_WINDOW {
                response.on_hover_text(s.terminal_after_connect);
            }
        }
    }

    fn group_choices(&self, ui: &mut Ui, p: &Palette, s: &Strings, acts: &mut Vec<Act>) {
        layout(ui);
        let mut destination = |ui: &mut Ui, id, label: String| {
            let shown = theme::middle_ellipsis(
                ui,
                &label,
                172.,
                theme::font_id(font::BODY, Weight::Regular),
            );
            let mut button = Button::new(text(&shown, font::BODY, Weight::Regular));
            if self.device.group == id {
                button = button
                    .right_text(text(icon::CHECK, font::BODY, Weight::Medium).color(p.link()));
            }
            let response = ui.add(button);
            if response.clicked() {
                acts.push(Act::Move(self.device.id, id));
            }
            if shown != label {
                response.on_hover_text(label);
            }
        };
        destination(ui, None, s.ungrouped.to_owned());
        if !self.groups.is_empty() {
            ui.spacing_mut().scroll = theme::menu_scroll();
            let height = (ui.ctx().screen_rect().height() - 146.).clamp(64., 272.);
            egui::ScrollArea::vertical()
                .id_salt(("device-destinations", self.device.id))
                .max_height(height)
                .auto_shrink([false, true])
                .show_rows(
                    ui,
                    theme::size::CONTROL_SMALL,
                    self.groups.len(),
                    |ui, range| {
                        for (id, depth, name) in
                            self.groups.iter().skip(range.start).take(range.len())
                        {
                            destination(ui, Some(*id), format!("{}{name}", "    ".repeat(*depth)));
                        }
                    },
                );
        }
        ui.separator();
        if ui.add(item(p, icon::FOLDER_PLUS, s.new_group)).clicked() {
            acts.push(Act::Edit(Editing::NewGroup { parent: None }));
        }
    }
}
