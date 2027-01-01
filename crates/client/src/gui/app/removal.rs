//! 从设备簿删除与清空最近连接有不同的后果。只在明确确认后修改设备簿和凭据。
use super::{
    book_error, egui, font, icon, muted, os_icon, pad, radius, space, text, theme, Align, App,
    Book, Id, Instant, Layout, Palette, Strings, Weight,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Target {
    Device(Id),
    Password(Id),
    Group(Id),
}

pub(super) struct Prompt {
    pub target: Target,
    pub fresh: bool,
}

struct Details {
    title: &'static str,
    name: String,
    code: Option<String>,
    hint: &'static str,
    glyph: &'static str,
}

impl Target {
    fn details(self, book: &Book, s: &Strings) -> Option<Details> {
        Some(match self {
            Self::Device(id) => {
                let device = book.device(id)?;
                let name = device.title();
                let (code, _) = device.code();
                Details {
                    title: s.forget_device,
                    code: (name != code).then_some(code),
                    name,
                    glyph: os_icon(device.os),
                    hint: s.forget_hint,
                }
            }
            Self::Password(id) => {
                let d = book.device(id)?;
                let zh = s.lang == super::Lang::Zh;
                Details {
                    title: if zh {
                        "清除已记住的密码"
                    } else {
                        "Forget saved password"
                    },
                    name: d.title(),
                    code: Some(d.code().0),
                    glyph: os_icon(d.os),
                    hint: if zh {
                        "从当前账号中删除为这台设备记住的密码。设备仍会保留在列表中。"
                    } else {
                        "Remove this device’s saved password from your account. The device will stay in your list."
                    },
                }
            }
            Self::Group(id) => Details {
                title: s.delete_group,
                name: book.group(id)?.name.clone(),
                code: None,
                glyph: icon::FOLDER,
                hint: s.delete_group_hint,
            },
        })
    }
}

impl App {
    pub(super) fn removal_prompt(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(mut prompt) = self.removal.take() else {
            return;
        };
        let Some(content) = prompt.target.details(&self.book, self.s) else {
            return;
        };
        match dialog(ctx, p, self.s, &content, prompt.fresh) {
            None => {
                prompt.fresh = false;
                self.removal = Some(prompt);
            }
            Some(false) => {}
            Some(true) => self.remove_confirmed(prompt.target),
        }
    }

    fn remove_confirmed(&mut self, target: Target) {
        let now = super::unix_now();
        let s = self.s;
        let result = match target {
            Target::Group(id) => self.book.delete_group(id, now).map(|()| {
                self.sync_group_changes();
                Some(s.group_deleted)
            }),
            Target::Password(id) => {
                let Some(code) = self.book.device(id).map(|d| d.addr.clone()) else {
                    return;
                };
                if let Some(scope) = self
                    .server
                    .server(self.s)
                    .ok()
                    .and_then(|s| self.account.scope(s))
                {
                    if crate::gui::account::valid_code9(&code) {
                        self.queue_cloud(crate::gui::account::Job::Write {
                            scope,
                            code: code.clone(),
                            secret: None,
                        });
                    }
                }
                Ok(None)
            }
            Target::Device(id) => {
                let Some(addr) = self.book.device(id).map(|d| d.addr.clone()) else {
                    return;
                };
                self.book.forget(id, now).map(|()| {
                    if self.reason_of == Some(id) {
                        self.reason_of = None;
                    }
                    self.remove_cloud(&addr);
                    Some(s.device_removed)
                })
            }
        };
        match result {
            Ok(label) => {
                self.book_error = None;
                self.toast = label.map(|text| (text.to_owned(), Instant::now()));
            }
            Err(e) => self.book_error = Some(book_error(&e, s)),
        }
    }
}

fn identity(ui: &mut egui::Ui, p: &Palette, content: &Details) {
    egui::Frame::new()
        .fill(p.row_hover)
        .corner_radius(radius::CONTROL)
        .inner_margin(pad(space::S14, space::S12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S12;
                ui.label(text(content.glyph, font::ICON_LARGE, Weight::Regular).color(p.muted));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = space::S4;
                    ui.add(
                        egui::Label::new(text(&content.name, font::BODY, Weight::Semibold))
                            .truncate(),
                    )
                    .on_hover_text(&content.name);
                    if let Some(code) = &content.code {
                        let _ = muted(ui, p, code);
                    }
                });
            });
        });
}

fn dialog(
    ctx: &egui::Context,
    p: &Palette,
    s: &Strings,
    content: &Details,
    fresh: bool,
) -> Option<bool> {
    let m = theme::DialogMetrics::for_size(ctx.screen_rect().size());
    let modal = egui::Modal::new(egui::Id::new("device-book-removal"))
        .frame(m.frame(ctx, p))
        .show(ctx, |ui| {
            super::book_dialog::heading(ui, p.problem, icon::TRASH, content.title);
            identity(ui, p, content);
            ui.add_space(m.gap * 0.5);
            ui.add(egui::Label::new(text(content.hint, m.body, Weight::Regular)).wrap());
            ui.add_space(m.gap);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = m.gap;
                let confirm = theme::danger_button_width(
                    ui,
                    p,
                    content.title,
                    m.control_size(),
                    m.button_width,
                );
                let cancel = theme::secondary_button_width(
                    ui,
                    p,
                    s.cancel,
                    m.control_size(),
                    true,
                    m.button_width,
                );
                if fresh {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    ui.close();
                }
                !fresh && confirm.clicked()
            })
            .inner
        });
    if modal.should_close() {
        Some(false)
    } else {
        modal.inner.then_some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::app::MAIN_WINDOW;
    use crate::gui::i18n::{EN, ZH};
    use egui::{Event, Key, Modifiers, PointerButton};

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    fn click(at: egui::Pos2) -> Vec<Event> {
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        vec![Event::PointerMoved(at), button(true), button(false)]
    }

    fn interact(
        s: &Strings,
        size: [f32; 2],
        action: impl Fn(&egui::FullOutput) -> Vec<Event>,
    ) -> Option<bool> {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        let mut answer = None;
        let mut draw = |events, fresh| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size.into())),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                let content = Details {
                    title: s.forget_device,
                    name: "Studio".repeat(80),
                    code: Some("123 456 789".into()),
                    hint: s.forget_hint,
                    glyph: icon::APPLE_LOGO,
                };
                answer = dialog(ctx, &Palette::LIGHT, s, &content, fresh);
            })
        };
        draw(vec![], true);
        draw(vec![], false);
        let layout = draw(vec![], false);
        draw(action(&layout), false);
        answer
    }

    #[test]
    fn closing_the_prompt_or_pressing_enter_does_not_remove_a_device() {
        assert_eq!(interact(&ZH, MAIN_WINDOW, |_| vec![]), None);
        for events in [
            key(Key::Escape),
            key(Key::Enter),
            click(egui::pos2(15., 15.)),
        ] {
            assert_eq!(interact(&ZH, MAIN_WINDOW, |_| events.clone()), Some(false));
        }
    }

    #[test]
    fn only_the_destructive_button_confirms_even_for_very_long_names() {
        for s in [&ZH, &EN] {
            for size in [MAIN_WINDOW, [360., 300.]] {
                for (label, expected) in [(s.cancel, false), (s.forget_device, true)] {
                    let result = interact(s, size, |output| {
                        let center = output
                            .shapes
                            .iter()
                            .rev()
                            .find_map(|shape| {
                                let egui::Shape::Text(t) = &shape.shape else {
                                    return None;
                                };
                                (t.galley.text() == label).then(|| {
                                    assert!(egui::Rect::from_min_size(
                                        egui::Pos2::ZERO,
                                        size.into()
                                    )
                                    .contains_rect(t.visual_bounding_rect()));
                                    t.visual_bounding_rect().center()
                                })
                            })
                            .expect("visible button");
                        click(center)
                    });
                    assert_eq!(result, Some(expected));
                }
            }
        }
    }
}
