//! 单一主操作。先请求短信，遇到图形验证就显示图片，拿到 challenge 后才进入短信输入。
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Field {
    Phone,
    Picture,
    Sms,
    Url,
    User,
    Password,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Send,
    Refresh,
    Login,
    Change,
}

#[derive(Default)]
pub(super) struct Dialog {
    pub command: Option<Command>,
    pub jump: bool,
    pub save_server: bool,
    pub close: bool,
}

fn input(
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
                    .min_size(egui::vec2(0., size::CONTROL_LARGE))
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
enum Accessory<'a> {
    Phone,
    Picture(&'a egui::TextureHandle, &'a str),
    Resend(u64),
}
impl Accessory<'_> {
    fn show(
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
            (Self::Resend(_), true) => (Field::Sms, "短信验证码", "输入 6 位数字"),
            (Self::Resend(_), false) => (Field::Sms, "SMS code", "6 digits"),
        };
        let name = ui.label(text(label, font::BODY, Weight::Medium).color(p.ink));
        let height = if field == Field::Picture {
            54.
        } else {
            size::CONTROL_LARGE
        };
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
                let width = (available * 0.53).min(170.);
                editor.max.x = rect.right() - width - 4.;
                let mut image_box = rect.shrink(4.);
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
            Self::Resend(remaining) => {
                let label = match (remaining, zh) {
                    (0, true) => "重新发送".to_owned(),
                    (0, false) => "Resend".to_owned(),
                    (_, true) => format!("{remaining} 秒后重发"),
                    (_, false) => format!("Resend in {remaining}s"),
                };
                let font = theme::font_id(font::SMALL, Weight::Medium);
                let ink = if *remaining == 0 { p.link() } else { p.muted };
                let galley = ui.painter().layout_no_wrap(label.clone(), font, ink);
                editor.max.x = rect.right() - galley.size().x - 22.;
                let action = rect.split_left_right_at_x(editor.max.x).1;
                ui.painter().vline(
                    action.left(),
                    action.center().y - 9. ..=action.center().y + 9.,
                    (1., p.line),
                );
                if *remaining == 0 {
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

fn themed_image(pic: &Picture, dark: bool) -> Arc<egui::ColorImage> {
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

fn enter(ui: &egui::Ui, field: &egui::Response) -> bool {
    field.lost_focus() && ui.is_enabled() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

fn submit(ui: &mut egui::Ui, p: &Palette, label: &str, allowed: bool) -> bool {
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

fn message(ui: &mut egui::Ui, p: &Palette, content: &str, problem: bool) {
    let color = if problem { p.problem.text } else { p.muted };
    ui.add(egui::Label::new(text(content, font::SMALL, Weight::Regular).color(color)).wrap());
}

fn trim_phone(value: &mut String) {
    value.retain(|c| !c.is_whitespace() && c != '-');
    if let Some(number) = value.strip_prefix("+86") {
        *value = number.into();
    }
}

impl Editor {
    fn begin(&mut self, action: Action, cmd: Command) -> Option<Command> {
        self.pending = Some(action);
        self.error = None;
        Some(cmd)
    }

    fn received(&mut self, state: &State) {
        let Some(action) = self.pending.take() else {
            return;
        };
        self.error = state.error;
        if action == Action::Send {
            self.resend_failed = matches!(state.sms, SmsStep::Sent { .. }) && self.error.is_some();
        }
        self.focus = Some(if self.custom.is_some() {
            if self.error == Some(Failure::Console) {
                Field::Url
            } else {
                Field::Password
            }
        } else {
            match &state.sms {
                SmsStep::Idle => Field::Phone,
                SmsStep::Picture(_) => {
                    if self.error.is_none() {
                        self.answer.clear();
                        self.image = None;
                    }
                    Field::Picture
                }
                SmsStep::Sent { .. } => {
                    if action == Action::Send && self.error.is_none() {
                        self.code.clear();
                    }
                    self.image = None;
                    self.answer.clear();
                    Field::Sms
                }
            }
        });
    }

    pub(super) fn dialog(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        s: &Strings,
        state: &State,
        busy: bool,
    ) -> Dialog {
        let zh = s.lang == Lang::Zh;
        if !busy {
            self.received(state);
        }
        if self.origin.is_none() && matches!(self.focus, Some(Field::Phone | Field::Url)) {
            self.origin = ctx.memory(|m| m.focused());
        }
        let screen = ctx.screen_rect();
        let inset = if screen.width() < 420. || screen.height() < 500. {
            space::S16
        } else {
            space::S24
        };
        let width = (screen.width() - inset * 2. - space::S24).clamp(144., 364.);
        let mut result = Dialog::default();
        let launch = self.at_launch;
        let frame = egui::Frame::window(&ctx.style())
            .fill(p.surface)
            .inner_margin(pad(inset, inset));
        let content = |ui: &mut egui::Ui| {
            ui.set_width(width);
            // set_max_height 会重置 egui 的纵向游标，必须先约束弹窗，再排标题和滚动区。
            let header = if launch {
                size::TITLE_BAR + space::S12
            } else {
                0.
            };
            let max_height = (screen.height() - header - inset * 2. - 84.).max(85.);
            ui.set_max_height(max_height + 84.);
            ui.spacing_mut().item_spacing = egui::vec2(space::S8, space::S6);
            let title = if self.server_draft.is_some() {
                s.own_server
            } else {
                match (self.custom, zh) {
                    (None, true) => "登录 PeerDesk",
                    (None, false) => "Sign in to PeerDesk",
                    (Some(_), true) => "登录自建服务器",
                    (Some(_), false) => "Sign in to your server",
                }
            };
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !launch && theme::quiet_icon(ui, p, icon::X, s.cancel).clicked() {
                        ui.close();
                    }
                    if busy {
                        ui.spinner();
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        if width > 280. || zh {
                            if let Some(logo) = installed_icon(ui.ctx()) {
                                ui.image((logo, egui::Vec2::splat(28.)));
                            }
                        }
                        ui.add(egui::Label::new(text(title, font::TITLE, Weight::Semibold)).wrap());
                    });
                });
            });
            ui.add_space(if screen.height() < 380. {
                space::S4
            } else {
                space::S12
            });
            egui::ScrollArea::vertical()
                    .id_salt("sign-in-body")
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if let Some(draft) = &mut self.server_draft {
                            message(ui, p, if zh { "填写自建信令地址，无需登录官方账号。自建账号可在设置中登录。" } else { "Enter your own signal server. You can sign in to it in Settings without a PeerDesk account." }, false);
                            for (label, value, hint) in [
                                (s.server_addr, &mut draft.addr, "192.168.1.10:4433"),
                                (s.server_pin, &mut draft.pin, ""),
                            ] {
                                ui.add_space(space::S4);
                                let _ = muted(ui, p, label);
                                if big_input(ui, p, value, hint, false).changed() { self.save_error = None; }
                            }
                            if let Some(err) = &self.save_error { message(ui, p, err, true); }
                            result.save_server = submit(ui, p, s.save, draft.is_custom());
                            if ui.vertical_centered(|ui| link_button(ui, p, s.cancel).clicked()).inner
                                || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                self.server_draft = None;
                                self.focus = Some(Field::Phone);
                            }
                            return;
                        }
                        if let Some(server) = self.custom {
                            result.command = self.custom_fields(ui, p, zh, server, busy);
                        } else if state.signed_in {
                            if let Some(err) = state.error {
                                message(ui, p, error_text(err, zh), true);
                            } else {
                                message(
                                    ui,
                                    p,
                                    if zh {
                                        "正在验证登录状态…"
                                    } else {
                                        "Checking your sign-in…"
                                    },
                                    false,
                                );
                            }
                            if submit(ui, p, s.refresh, !busy) {
                                result.command = Some(Command::Reload);
                            }
                            ui.vertical_centered(|ui| {
                                if link_button(ui, p, if zh { "退出登录" } else { "Sign out" })
                                    .clicked()
                                    && !busy
                                {
                                    result.command = Some(Command::Logout);
                                }
                            });
                        } else {
                            result.command = self.sms_fields(ui, p, zh, state, busy);
                        }
                        if self.custom.is_none() {
                            ui.add_space(space::S4);
                            result.jump = cloud_links(ui, p, s);
                        }
                    });
        };
        if launch {
            // 登录页没有可关闭的遮罩，保留标题栏拖动和窗口控制。
            egui::Area::new(egui::Id::new("account-startup"))
                .anchor(
                    egui::Align2::CENTER_CENTER,
                    egui::vec2(0., size::TITLE_BAR * 0.5),
                )
                .movable(false)
                .show(ctx, |ui| {
                    frame.show(ui, content);
                });
        } else {
            let modal = egui::Modal::new(egui::Id::new("account-login"))
                .frame(frame)
                .backdrop_color(egui::Color32::from_black_alpha(if p.dark {
                    138
                } else {
                    70
                }))
                .show(ctx, content);
            result.close = modal.should_close();
        }
        result
    }

    fn sms_fields(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        zh: bool,
        state: &State,
        busy: bool,
    ) -> Option<Command> {
        let now = unix_now();
        if self.phone.is_empty() || matches!(&state.sms, SmsStep::Idle) {
            let phone = ui
                .add_enabled_ui(!busy, |ui| {
                    Accessory::Phone
                        .show(ui, p, zh, &mut self.focus, &mut self.phone)
                        .0
                })
                .inner;
            if phone.changed() {
                trim_phone(&mut self.phone);
                self.error = None;
            }
            let valid = account::valid_phone(&self.phone);
            let bad = !valid
                && !self.phone.is_empty()
                && (self.phone.len() >= 11
                    || !self.phone.bytes().all(|v| v.is_ascii_digit())
                    || !phone.has_focus());
            if bad {
                message(
                    ui,
                    p,
                    if zh {
                        "请输入正确的 11 位手机号。"
                    } else {
                        "Enter a valid 11-digit mobile number."
                    },
                    true,
                );
            } else if let Some(error) = self.error {
                message(ui, p, send_error(error, zh), true);
            }
            let label = if busy && self.pending == Some(Action::Send) {
                if zh {
                    "正在请求…"
                } else {
                    "Requesting…"
                }
            } else if zh {
                "获取验证码"
            } else {
                "Send code"
            };
            if submit(ui, p, label, !busy && valid) || (enter(ui, &phone) && valid) {
                return self.begin(Action::Send, Command::Sms(self.phone.clone()));
            }
            return None;
        }
        let destination = if zh {
            "更换手机号"
        } else {
            "Change number"
        };
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            let masked = format!(
                "+86 {} •••• {}",
                self.phone.get(..3).unwrap_or_default(),
                self.phone.get(7..11).unwrap_or_default()
            );
            ui.label(text(masked, font::BODY, Weight::Regular).color(p.muted));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                changed = ui
                    .add_enabled_ui(!busy, |ui| link_button(ui, p, destination).clicked())
                    .inner;
            });
        });
        ui.add_space(space::S4);
        if changed {
            self.answer.clear();
            self.code.clear();
            self.image = None;
            return self.begin(Action::Change, Command::ResetSms);
        }
        match &state.sms {
            SmsStep::Idle => None,
            SmsStep::Picture(pic) => self.picture_fields(ui, p, zh, pic, busy, now),
            SmsStep::Sent { at } => {
                self.sms_code(ui, p, zh, busy, at.saturating_add(60).saturating_sub(now))
            }
        }
    }

    fn picture_fields(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        zh: bool,
        pic: &Picture,
        busy: bool,
        now: u64,
    ) -> Option<Command> {
        let expired = now >= pic.expires_at;
        if !expired {
            ui.ctx()
                .request_repaint_after(Duration::from_secs(pic.expires_at - now));
        }
        let refresh = if busy && self.pending == Some(Action::Refresh) {
            if zh {
                "正在换图…"
            } else {
                "Loading…"
            }
        } else if zh {
            "换一张"
        } else {
            "New image"
        };
        if expired {
            message(
                ui,
                p,
                if zh {
                    "图片已过期，短信尚未发送。"
                } else {
                    "Image expired. No SMS sent yet."
                },
                true,
            );
            if submit(ui, p, refresh, !busy) {
                return self.begin(Action::Refresh, Command::RefreshCaptcha);
            }
            return None;
        }
        if self
            .image
            .as_ref()
            .is_none_or(|(image, dark, _)| *dark != p.dark || !Arc::ptr_eq(image, &pic.image))
        {
            let handle = ui.ctx().load_texture(
                "sms-verification",
                themed_image(pic, p.dark),
                egui::TextureOptions::LINEAR,
            );
            self.image = Some((pic.image.clone(), p.dark, handle));
        }
        let (_, _, handle) = self.image.as_ref()?;
        let (answer, change) = ui
            .add_enabled_ui(!busy, |ui| {
                Accessory::Picture(handle, refresh).show(
                    ui,
                    p,
                    zh,
                    &mut self.focus,
                    &mut self.answer,
                )
            })
            .inner;
        if change {
            return self.begin(Action::Refresh, Command::RefreshCaptcha);
        }
        if answer.changed() {
            self.answer.retain(|c| c.is_ascii_alphanumeric());
            self.answer.truncate(5);
            self.error = None;
        }
        if let Some(error) = self.error {
            message(ui, p, send_error(error, zh), true);
        } else if pic.wrong && self.answer.is_empty() {
            message(
                ui,
                p,
                if zh {
                    "已更换图片，请输入新图中的字符。"
                } else {
                    "New image. Enter the new code."
                },
                true,
            );
        } else {
            message(
                ui,
                p,
                if zh {
                    "短信尚未发送，图形码不区分大小写。"
                } else {
                    "No SMS sent yet. The image code is case-insensitive."
                },
                false,
            );
        }
        let valid = account::valid_answer(&self.answer);
        let label = if busy && self.pending == Some(Action::Send) {
            if zh {
                "正在验证…"
            } else {
                "Verifying…"
            }
        } else if zh {
            "验证并发送"
        } else {
            "Verify and send"
        };
        if submit(ui, p, label, !busy && valid) || (enter(ui, &answer) && valid) {
            return self.begin(Action::Send, Command::VerifyCaptcha(self.answer.clone()));
        }
        None
    }

    fn sms_code(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        zh: bool,
        busy: bool,
        remaining: u64,
    ) -> Option<Command> {
        if remaining > 0 {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let (code, again) = ui
            .add_enabled_ui(!busy, |ui| {
                Accessory::Resend(remaining).show(ui, p, zh, &mut self.focus, &mut self.code)
            })
            .inner;
        if again {
            return self.begin(Action::Send, Command::Sms(self.phone.clone()));
        }
        if self.resend_failed {
            message(
                ui,
                p,
                if zh {
                    "未能重发短信"
                } else {
                    "Resend failed"
                },
                true,
            );
        } else if self.error.is_none() {
            message(
                ui,
                p,
                if zh {
                    "短信已发送，验证码 5 分钟内有效。"
                } else {
                    "Code sent. It expires in 5 minutes."
                },
                false,
            );
        }
        if code.changed() {
            self.code.retain(|c| c.is_ascii_digit());
            self.code.truncate(6);
            self.error = None;
        }
        if let Some(error) = self.error {
            let msg = if matches!(error, Failure::Invalid | Failure::Unauthorized) {
                if zh {
                    "验证码有误或已过期，请重新输入。"
                } else {
                    "Incorrect or expired code. Try again."
                }
            } else {
                error_text(error, zh)
            };
            message(ui, p, msg, true);
        }
        let valid = account::valid_code(&self.code);
        let label = if busy && self.pending == Some(Action::Login) {
            if zh {
                "正在登录…"
            } else {
                "Signing in…"
            }
        } else if zh {
            "登录"
        } else {
            "Sign in"
        };
        if submit(ui, p, label, !busy && valid) || (enter(ui, &code) && valid) {
            let value = std::mem::take(&mut self.code);
            return self.begin(Action::Login, Command::Login(value));
        }
        None
    }

    fn custom_fields(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        zh: bool,
        server: Server,
        busy: bool,
    ) -> Option<Command> {
        let note = if zh {
            "仅本次登录，不保存密码。"
        } else {
            "Session only. Password is not saved."
        };
        message(ui, p, &format!("{} · {note}", server.addr), false);
        let (url, user, pw) = ui
            .add_enabled_ui(!busy, |ui| {
                let url = input(
                    ui,
                    p,
                    &mut self.focus,
                    Field::Url,
                    if zh {
                        "管理台地址"
                    } else {
                        "Console address"
                    },
                    &mut self.url,
                    "https://console.example.com",
                );
                if enter(ui, &url) {
                    self.focus = Some(Field::User);
                }
                ui.add_space(space::S4);
                let user = input(
                    ui,
                    p,
                    &mut self.focus,
                    Field::User,
                    if zh { "用户名" } else { "Username" },
                    &mut self.user,
                    "",
                );
                if enter(ui, &user) {
                    self.focus = Some(Field::Password);
                }
                ui.add_space(space::S4);
                let pw = input(
                    ui,
                    p,
                    &mut self.focus,
                    Field::Password,
                    if zh { "密码" } else { "Password" },
                    &mut self.password,
                    "",
                );
                (url, user, pw)
            })
            .inner;
        if url.changed() || user.changed() || pw.changed() {
            self.error = None;
        }
        if let Some(error) = self.error {
            message(ui, p, error_text(error, zh), true);
        }
        let enabled = !self.url.trim().is_empty()
            && !self.user.trim().is_empty()
            && !self.password.is_empty();
        let label = if busy {
            if zh {
                "正在登录…"
            } else {
                "Signing in…"
            }
        } else if zh {
            "登录"
        } else {
            "Sign in"
        };
        if submit(ui, p, label, !busy && enabled) || (enter(ui, &pw) && enabled) {
            let password = std::mem::take(&mut self.password);
            return self.begin(
                Action::Login,
                Command::Custom {
                    server,
                    url: self.url.clone(),
                    user: self.user.clone(),
                    password,
                },
            );
        }
        None
    }
}

fn cloud_links(ui: &mut egui::Ui, p: &Palette, s: &Strings) -> bool {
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

fn send_error(error: Failure, zh: bool) -> &'static str {
    match error {
        Failure::Limited => {
            if zh {
                "请求过于频繁，请稍后重试。短信尚未发送。"
            } else {
                "Too many requests. No SMS sent yet. Try again later."
            }
        }
        Failure::Protocol | Failure::Missing => {
            if zh {
                "未能加载验证信息，请重试。"
            } else {
                "Could not load verification. Try again."
            }
        }
        Failure::Offline => {
            if zh {
                "网络连接失败，请检查网络后重试。"
            } else {
                "Connection failed. Check your network and retry."
            }
        }
        Failure::Invalid
        | Failure::Unauthorized
        | Failure::Vault
        | Failure::Console
        | Failure::Custom => error_text(error, zh),
    }
}
