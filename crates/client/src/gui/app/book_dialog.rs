//! 设备和分组共用一套对话框。输入只改草稿，按保存或在输入框里回车才写入设备簿。
use super::{
    book_error, egui, font, icon, muted, os_icon, pad, space, text, theme, Align, Book, Device,
    Editing, Layout, Palette, Strings, Weight,
};
use crate::gui::book::{BookError, MAX_NAME};

pub(super) fn heading(ui: &mut egui::Ui, colors: theme::SignalColors, glyph: &str, title: &str) {
    let screen = ui.ctx().screen_rect().size();
    let m = theme::DialogMetrics::for_size(screen);
    ui.set_width(m.content_width(screen, 392.));
    ui.spacing_mut().item_spacing.y = m.gap * 0.5;
    ui.horizontal(|ui| {
        let (area, _) =
            ui.allocate_exact_size(egui::Vec2::splat(m.button_height), egui::Sense::hover());
        ui.painter()
            .circle_filled(area.center(), area.width() / 2., colors.soft);
        ui.painter().text(
            area.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            theme::font_id(font::ICON, Weight::Regular),
            colors.text,
        );
        ui.add_space(space::S4);
        ui.label(text(title, m.title, Weight::Semibold));
    });
    ui.add_space(m.gap * 0.5);
}

pub(super) struct Editor {
    pub(super) target: Editing,
    value: String,
    focus: bool,
    error: Option<BookError>,
}

impl Editor {
    pub(super) fn new(target: Editing, book: &Book) -> Self {
        let value = match &target {
            Editing::NewGroup { .. } => String::new(),
            Editing::RenameGroup(id) => book.group(*id).map(|g| g.name.clone()).unwrap_or_default(),
            Editing::RenameDevice(id) => book.device(*id).map(Device::title).unwrap_or_default(),
        };
        Self {
            target,
            value,
            focus: true,
            error: None,
        }
    }

    fn save(&self, book: &mut Book) -> Result<(), BookError> {
        let now = super::unix_now();
        match self.target {
            Editing::NewGroup { parent } => book.add_group(parent, &self.value, now).map(drop),
            Editing::RenameGroup(id) => book.rename_group(id, &self.value, now),
            Editing::RenameDevice(id) => book.rename_device(id, &self.value, now),
        }
    }

    fn title(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings, book: &Book) {
        let (glyph, title, context) = match self.target {
            Editing::RenameDevice(id) => {
                let device = book.device(id);
                let glyph = device.map_or(icon::KEYBOARD, |d| os_icon(d.os));
                (glyph, s.rename_device, device.map(|d| d.code().0))
            }
            Editing::RenameGroup(_) => (icon::FOLDER, s.rename_group, None),
            Editing::NewGroup { parent: None } => (icon::FOLDER_PLUS, s.new_group, None),
            Editing::NewGroup { parent: Some(id) } => (
                icon::FOLDER_PLUS,
                s.new_subgroup,
                book.group(id)
                    .map(|g| format!("{}  {}", icon::FOLDER, g.name)),
            ),
        };
        heading(ui, p.accent, glyph, title);
        if let Some(context) = context {
            ui.add(
                egui::Label::new(text(&context, font::SMALL, Weight::Regular).color(p.muted))
                    .truncate(),
            )
            .on_hover_text(context);
        }
    }

    fn form(&mut self, ui: &mut egui::Ui, p: &Palette, s: &Strings) -> bool {
        let m = theme::DialogMetrics::for_size(ui.ctx().screen_rect().size());
        let device = matches!(self.target, Editing::RenameDevice(_));
        let hint = if device {
            s.device_name_hint
        } else {
            s.group_name_hint
        };
        let input = ui.add(
            egui::TextEdit::singleline(&mut self.value)
                .hint_text(hint)
                .desired_width(f32::INFINITY)
                .margin(pad(space::S12, space::S10)),
        );
        if std::mem::take(&mut self.focus) {
            theme::select_all(&input, &self.value);
        }
        if input.changed() {
            self.error = None;
        }
        let n = self.value.trim().chars().count();
        let valid = (device || n > 0) && n <= MAX_NAME;
        let submit = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if submit && !valid {
            self.error = Some(if n == 0 {
                BookError::EmptyName
            } else {
                BookError::NameTooLong
            });
            input.request_focus();
        }
        self.feedback(ui, p, s, n, device);
        ui.add_space(m.gap * 0.5);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = m.gap;
            let save =
                theme::primary_button_width(ui, p, s.save, m.control_size(), valid, m.button_width);
            if theme::secondary_button_width(
                ui,
                p,
                s.cancel,
                m.control_size(),
                true,
                m.button_width,
            )
            .clicked()
            {
                ui.close();
            }
            valid && (save.clicked() || submit)
        })
        .inner
    }

    fn feedback(&self, ui: &mut egui::Ui, p: &Palette, s: &Strings, n: usize, device: bool) {
        ui.horizontal(|ui| {
            let message = if n > MAX_NAME {
                Some(book_error(&BookError::NameTooLong, s))
            } else {
                self.error.as_ref().map(|e| book_error(e, s))
            };
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let _ = muted(ui, p, &format!("{n} / {MAX_NAME}"));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if let Some(message) = message {
                        ui.add(
                            egui::Label::new(
                                text(&message, font::SMALL, Weight::Regular).color(p.problem.text),
                            )
                            .truncate(),
                        )
                        .on_hover_text(message);
                    } else if device {
                        let _ = muted(ui, p, s.reset_alias);
                    }
                });
            });
        });
    }

    /// 关闭才返回 true。误点弹窗外或切换窗口保留输入，可以修改后再保存。
    pub(super) fn finished(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        s: &Strings,
        book: &mut Book,
    ) -> bool {
        let modal = egui::Modal::new(egui::Id::new("device-book-name"))
            .frame(theme::DialogMetrics::for_size(ctx.screen_rect().size()).frame(ctx, p))
            .show(ctx, |ui| {
                self.title(ui, p, s, book);
                self.form(ui, p, s)
            });
        if !modal.backdrop_response.clicked() && modal.should_close() {
            return true;
        }
        if !modal.inner {
            return false;
        }
        match self.save(book) {
            Ok(()) => true,
            Err(e) => {
                self.error = Some(e);
                self.focus = true;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::app::device_tests::{click, press};
    use crate::gui::app::MAIN_WINDOW;
    use crate::gui::i18n::ZH;
    use egui::{Event, Key, PointerButton, Pos2};

    fn draw(ctx: &egui::Context, editor: &mut Editor, book: &mut Book, events: Vec<Event>) -> bool {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, MAIN_WINDOW.into())),
            events,
            ..Default::default()
        };
        let mut closed = false;
        let _ = ctx.run(input, |ctx| {
            closed = editor.finished(ctx, &Palette::LIGHT, &ZH, book)
        });
        closed
    }

    fn open(editor: &mut Editor, book: &mut Book) -> egui::Context {
        let ctx = egui::Context::default();
        let _ = theme::install(&ctx);
        for _ in 0..3 {
            assert!(!draw(&ctx, editor, book, vec![]));
        }
        ctx
    }

    #[test]
    fn clicking_outside_keeps_the_draft_and_escape_discards_it() {
        let path = std::env::temp_dir().join(format!("peerdesk-cancel-{}", std::process::id()));
        let mut book = Book::load(&path, 0);
        let mut editor = Editor::new(Editing::NewGroup { parent: None }, &book);
        let ctx = open(&mut editor, &mut book);
        assert!(!draw(
            &ctx,
            &mut editor,
            &mut book,
            vec![Event::Text("Draft".into())]
        ));
        let outside = click(egui::pos2(5., 5.), PointerButton::Primary);
        assert!(!draw(&ctx, &mut editor, &mut book, outside));
        assert_eq!(editor.value, "Draft");
        assert!(draw(&ctx, &mut editor, &mut book, vec![press(Key::Escape)]));
        assert!(book.group_list().is_empty());
    }

    #[test]
    fn enter_on_a_blank_group_keeps_focus_and_shows_why() {
        let path = std::env::temp_dir().join(format!("peerdesk-empty-{}", std::process::id()));
        let mut book = Book::load(&path, 0);
        let mut editor = Editor::new(Editing::NewGroup { parent: None }, &book);
        let ctx = open(&mut editor, &mut book);
        assert!(!draw(&ctx, &mut editor, &mut book, vec![press(Key::Enter)]));
        assert_eq!(editor.error, Some(BookError::EmptyName));
        assert!(!draw(
            &ctx,
            &mut editor,
            &mut book,
            vec![Event::Text("Lab".into())]
        ));
        assert_eq!(editor.value, "Lab");
        assert!(editor.error.is_none());
        assert!(book.group_list().is_empty());
    }

    #[test]
    fn enter_saves_a_revised_name_only_once_after_a_duplicate() {
        let path = std::env::temp_dir().join(format!("peerdesk-rename-{}", std::process::id()));
        let mut book = Book::load(&path, 0);
        let id = book.add_group(None, "Studio", 1).unwrap();
        book.add_group(None, "Team", 1).unwrap();
        let mut editor = Editor::new(Editing::RenameGroup(id), &book);
        let ctx = open(&mut editor, &mut book);
        for (name, done) in [("team", false), ("设计", true)] {
            assert!(!draw(
                &ctx,
                &mut editor,
                &mut book,
                vec![Event::Text(name.into())]
            ));
            assert_eq!(editor.value, name);
            assert_eq!(
                draw(&ctx, &mut editor, &mut book, vec![press(Key::Enter)]),
                done
            );
            if !done {
                assert_eq!(editor.error, Some(BookError::DuplicateName));
                assert_eq!(book.group(id).unwrap().name, "Studio");
                assert!(!draw(&ctx, &mut editor, &mut book, vec![]));
            }
        }
        assert_eq!(Book::load(&path, 2).group(id).unwrap().name, "设计");
        let _ = std::fs::remove_dir_all(path);
    }
}
