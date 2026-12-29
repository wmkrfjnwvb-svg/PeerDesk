//! 登录输入框、辅助操作与焦点样式。
use super::*;
const INPUT_HEIGHT: f32 = 48.;
pub(super) fn input(
    ui: &mut egui::Ui,
    p: &Palette,
    focus: &mut Option<Field>,
    field: Field,
    label: &str,
    value: &mut String,
    hint: &str,
) -> egui::Response {
    let label = ui.label(text(label, font::BODY, Weight::Medium).color(p.ink));
    let response = ui
        .scope(|ui| {
            ui.visuals_mut().widgets.inactive.bg_stroke =
                egui::Stroke::new(size::LINE, p.line_strong);
            ui.add(
                TextEdit::singleline(value)
                    .id_salt(field)
                    .password(matches!(field, Field::Password | Field::Sms))
                    .font(theme::font_id(font::SUBTITLE, Weight::Regular))
                    .hint_text(text(hint, font::BODY, Weight::Regular).color(p.muted))
                    .margin(pad(space::S12, space::S10))
                    .vertical_align(Align::Center)
                    .min_size(egui::vec2(0., INPUT_HEIGHT))
                    .desired_width(f32::INFINITY),
            )
        })
        .inner
        .labelled_by(label.id);
    if *focus == Some(field) && ui.is_enabled() {
        response.request_focus();
        *focus = None;
    }
    if response.gained_focus() {
        response.scroll_to_me(Some(Align::Center));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            radius::CONTROL,
            egui::Stroke::new(1.5_f32, p.ring),
            egui::StrokeKind::Inside,
        );
    }
    response
}

/// SMS inputs keep the dial prefix, challenge and resend action on the same
/// baseline. Give the trailing action its own hit rectangle and focus target.
pub(super) enum Accessory<'a> {
    Phone,
    Picture(&'a egui::TextureHandle, &'a str),
    Request(bool),
    Resend(u64),
}
impl Accessory<'_> {
    pub(super) fn show(
        &self,
        ui: &mut egui::Ui,
        p: &Palette,
        zh: bool,
        focus: &mut Option<Field>,
        value: &mut String,
    ) -> (egui::Response, bool) {
        let (field, label, hint) = match (self, zh) {
            (Self::Phone, true) => (Field::Phone, "手机号", "输入 11 位手机号"),
            (Self::Phone, false) => (Field::Phone, "Mobile number", "11-digit number"),
            (Self::Picture(..), true) => (Field::Picture, "图形验证码", "输入图中字符"),
            (Self::Picture(..), false) => (Field::Picture, "Verification code", "5 characters"),
            (Self::Request(_) | Self::Resend(_), true) => {
                (Field::Sms, "短信验证码", "输入 6 位数字")
            }
            (Self::Request(_) | Self::Resend(_), false) => (Field::Sms, "SMS code", "6 digits"),
        };
        let name = ui.label(text(label, font::BODY, Weight::Medium).color(p.ink));
        let height = INPUT_HEIGHT;
        let available = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(available, height), egui::Sense::hover());
        let mut editor = rect;
        let mut clicked = false;
        match self {
            Self::Phone => {
                let prefix = editor.split_left_right_at_x(rect.left() + 54.).0;
                ui.painter().text(
                    prefix.center(),
                    egui::Align2::CENTER_CENTER,
                    "+86",
                    theme::font_id(font::BODY, Weight::Medium),
                    p.ink,
                );
                ui.painter().vline(
                    prefix.right(),
                    prefix.center().y - 9. ..=prefix.center().y + 9.,
                    (1., p.line),
                );
                editor.min.x = prefix.right();
            }
            Self::Picture(texture, refresh) => {
                let width = (available * 0.51).min(154.);
                editor.max.x = rect.right() - width - 4.;
                let mut image_box = rect.shrink(3.);
                image_box.min.x = editor.max.x;
                let change = ui
                    .interact(
                        image_box,
                        ui.id().with("change-image"),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(*refresh);
                change.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, change.enabled(), *refresh)
                });
                clicked = change.clicked();
                let paper = if p.dark {
                    egui::Color32::from_rgb(36, 48, 64)
                } else {
                    egui::Color32::from_rgb(241, 245, 252)
                };
                ui.painter().rect_filled(image_box, 5., paper);
                let (art, icon_box) = image_box.split_left_right_at_x(image_box.right() - 28.);
                let w = art.width().min(art.height() * 190. / 64.);
                let fit = egui::Rect::from_center_size(art.center(), egui::vec2(w, w * 64. / 190.));
                egui::Image::new(*texture)
                    .corner_radius(5.)
                    .paint_at(ui, fit);
                ui.painter().text(
                    icon_box.center(),
                    egui::Align2::CENTER_CENTER,
                    icon::ARROWS_CLOCKWISE,
                    theme::font_id(font::ICON, Weight::Regular),
                    p.link(),
                );
                if change.hovered() || change.has_focus() {
                    ui.painter()
                        .rect_stroke(image_box, 5., (1., p.ring), egui::StrokeKind::Inside);
                }
            }
            Self::Request(_) | Self::Resend(_) => {
                let remaining = if let Self::Resend(t) = self { *t } else { 0 };
                let label = match (self, zh) {
                    (Self::Request(true), true) => "发送中…".to_owned(),
                    (Self::Request(true), false) => "Sending…".to_owned(),
                    (Self::Request(false), true) => "获取验证码".to_owned(),
                    (Self::Request(false), false) => "Send code".to_owned(),
                    (Self::Resend(0), true) => "重新发送".to_owned(),
                    (Self::Resend(0), false) => "Resend".to_owned(),
                    (_, true) => format!("{remaining} 秒后重发"),
                    (_, false) => format!("Resend in {remaining}s"),
                };
                let font = theme::font_id(font::BODY, Weight::Medium);
                let ink = if remaining == 0 { p.link() } else { p.muted };
                let galley = ui.painter().layout_no_wrap(label.clone(), font, ink);
                editor.max.x = rect.right() - (galley.size().x + 28.).max(100.);
                let action = rect.split_left_right_at_x(editor.max.x).1;
                ui.painter().vline(
                    action.left(),
                    action.center().y - 9. ..=action.center().y + 9.,
                    (1., p.line),
                );
                if remaining == 0 {
                    let response = ui
                        .interact(action, ui.id().with("resend"), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            response.enabled(),
                            &label,
                        )
                    });
                    if response.has_focus() || response.hovered() {
                        ui.painter().rect_filled(action.shrink(4.), 4., p.hover);
                    }
                    if *focus == Some(Field::Request) && ui.is_enabled() {
                        response.request_focus();
                        *focus = None;
                    }
                    clicked = response.clicked();
                }
                ui.painter()
                    .galley(action.center() - galley.size() * 0.5, galley, ink);
            }
        }
        let response = ui
            .put(
                editor,
                TextEdit::singleline(value)
                    .id_salt(field)
                    .frame(false)
                    .margin(pad(space::S10, 0.))
                    .font(theme::font_id(font::SUBTITLE, Weight::Medium))
                    .hint_text(text(hint, font::BODY, Weight::Regular).color(p.muted))
                    .min_size(editor.size())
                    .desired_width(f32::INFINITY)
                    .interactive(!matches!(self, Self::Request(_)))
                    .password(field == Field::Sms)
                    .vertical_align(Align::Center),
            )
            .labelled_by(name.id);
        if *focus == Some(field) && ui.is_enabled() {
            response.request_focus();
            *focus = None;
        }
        if response.gained_focus() {
            response.scroll_to_me(Some(Align::Center));
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(1.5),
                radius::CONTROL + 1.,
                (3., p.ring.gamma_multiply(0.12)),
                egui::StrokeKind::Middle,
            );
        }
        ui.painter().rect_stroke(
            rect,
            radius::CONTROL,
            (
                1.,
                if response.has_focus() {
                    p.ring
                } else {
                    p.line_strong
                },
            ),
            egui::StrokeKind::Inside,
        );
        (response, clicked)
    }
}

pub(super) fn themed_image(pic: &Picture, dark: bool) -> Arc<egui::ColorImage> {
    if !dark {
        return pic.image.clone();
    }
    let mut image = (*pic.image).clone();
    for pixel in &mut image.pixels {
        // 与手机端共用色阶。蓝通道在极深笔画处可能超过 255。
        let level = u16::from(pixel.r());
        let channel = |high: u16, gain: u16| {
            u8::try_from((100 * high - gain * level) / 100).unwrap_or(u8::MAX)
        };
        *pixel = egui::Color32::from_rgb(channel(205, 70), channel(234, 77), channel(281, 90));
    }
    Arc::new(image)
}

pub(super) fn enter(ui: &egui::Ui, field: &egui::Response) -> bool {
    field.enabled()
        && field.lost_focus()
        && ui.is_enabled()
        && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

pub(super) fn submit(ui: &mut egui::Ui, p: &Palette, label: &str, allowed: bool) -> bool {
    ui.add_space(space::S8);
    ui.vertical_centered(|ui| {
        theme::primary_button_width(
            ui,
            p,
            label,
            ControlSize::Large,
            allowed,
            ui.available_width(),
        )
        .clicked()
    })
    .inner
}

pub(super) fn message(ui: &mut egui::Ui, p: &Palette, content: &str, problem: bool) {
    let color = if problem { p.problem.text } else { p.muted };
    ui.add(egui::Label::new(text(content, font::SMALL, Weight::Regular).color(color)).wrap());
}

pub(super) fn cloud_links(ui: &mut egui::Ui, p: &Palette, s: &Strings) -> bool {
    let privacy = if s.lang == Lang::Zh {
        "隐私政策"
    } else {
        "Privacy policy"
    };
    let width = |label: &str| {
        ui.painter()
            .layout_no_wrap(
                label.to_owned(),
                theme::font_id(font::BODY, Weight::Medium),
                p.link(),
            )
            .size()
            .x
            + 2. * space::S10
    };
    let stacked =
        width(s.own_server) + width(privacy) + ui.spacing().item_spacing.x > ui.available_width();
    let policy_link = |ui: &mut egui::Ui| {
        if link_button(ui, p, privacy).clicked() {
            open_url(&format!("{}/privacy", update::WEBSITE));
        }
    };
    if stacked {
        ui.vertical_centered(|ui| {
            let jump = link_button(ui, p, s.own_server).clicked();
            policy_link(ui);
            jump
        })
        .inner
    } else {
        ui.horizontal(|ui| {
            let jump = link_button(ui, p, s.own_server).clicked();
            ui.with_layout(Layout::right_to_left(Align::Center), policy_link);
            jump
        })
        .inner
    }
}

pub(super) fn server_link(ui: &mut egui::Ui, p: &Palette, label: &str) -> bool {
    let width = ui
        .painter()
        .layout_no_wrap(
            label.to_owned(),
            theme::font_id(font::BODY, Weight::Medium),
            p.muted,
        )
        .size()
        .x
        + 64.;
    let (row, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 40.), egui::Sense::hover());
    let rect = egui::Rect::from_center_size(
        row.center(),
        egui::vec2(width.min(row.width()), row.height()),
    );
    let r = ui
        .interact(rect, ui.id().with("use-server"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, r.enabled(), label));
    let ink = if r.hovered() || r.has_focus() {
        p.link()
    } else {
        p.muted
    };
    if r.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius::CONTROL,
            (1.5, p.ring),
            egui::StrokeKind::Inside,
        );
    }
    for (x, glyph, font, weight) in [
        (
            rect.left() + 16.,
            icon::DESKTOP_TOWER,
            font::ICON,
            Weight::Regular,
        ),
        (rect.center().x, label, font::BODY, Weight::Medium),
        (
            rect.right() - 16.,
            icon::CARET_RIGHT,
            font::ICON,
            Weight::Regular,
        ),
    ] {
        ui.painter().text(
            egui::pos2(x, rect.center().y),
            egui::Align2::CENTER_CENTER,
            glyph,
            theme::font_id(font, weight),
            ink,
        );
    }
    r.clicked()
}

pub(super) fn masked_phone(
    ui: &mut egui::Ui,
    p: &Palette,
    phone: &str,
    zh: bool,
    busy: bool,
) -> bool {
    let (row, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), INPUT_HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter().rect_filled(row, radius::CONTROL, p.track);
    let masked = format!(
        "+86 {} •••• {}",
        phone.get(..3).unwrap_or_default(),
        phone.get(7..11).unwrap_or_default()
    );
    let (mut number, action) = row.split_left_right_at_x(row.right() - 90.);
    number.min.x += space::S12;
    let mut cell = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(number)
            .layout(Layout::left_to_right(Align::Center)),
    );
    cell.add(egui::Label::new(text(masked, font::BODY, Weight::Medium).color(p.ink)).truncate());
    let label = if zh { "更换" } else { "Change" };
    ui.put(
        action,
        egui::Button::new(text(label, font::SMALL, Weight::Medium).color(if busy {
            p.disabled
        } else {
            p.link()
        }))
        .frame_when_inactive(false)
        .sense(if busy {
            egui::Sense::hover()
        } else {
            egui::Sense::click()
        }),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
    .clicked()
        && !busy
}
