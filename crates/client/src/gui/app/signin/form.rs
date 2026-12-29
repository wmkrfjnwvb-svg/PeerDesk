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

fn enter(ui: &egui::Ui, field: &egui::Response) -> bool {
    field.lost_focus() && ui.is_enabled() && ui.input(|i| i.key_pressed(egui::Key::Enter))
}

fn submit(ui: &mut egui::Ui, p: &Palette, label: &str, allowed: bool) -> bool {
    ui.add_space(space::S8);
    theme::primary_button_width(
        ui,
        p,
        label,
        ControlSize::Large,
        allowed,
        ui.available_width(),
    )
    .clicked()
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
        let modal = egui::Modal::new(egui::Id::new("account-login"))
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(p.surface)
                    .inner_margin(pad(inset, inset)),
            )
            .backdrop_color(egui::Color32::from_black_alpha(if p.dark {
                138
            } else {
                70
            }))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = egui::vec2(space::S8, space::S6);
                let title = match (self.custom, zh) {
                    (None, true) => "登录 PeerDesk",
                    (None, false) => "Sign in to PeerDesk",
                    (Some(_), true) => "登录自建服务器",
                    (Some(_), false) => "Sign in to your server",
                };
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::quiet_icon(ui, p, icon::X, s.cancel).clicked() {
                            ui.close();
                        }
                        if busy {
                            ui.spinner();
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(text(title, font::TITLE, Weight::Semibold)).wrap(),
                            );
                        });
                    });
                });
                ui.add_space(space::S4);
                // egui::Modal 按上一帧定位，切到更高的表单时重新给滚动区可用高度。
                let max_height = (screen.height() - inset * 2. - 84.).max(85.);
                ui.set_max_height(ui.min_size().y + max_height + space::S8);
                egui::ScrollArea::vertical()
                    .id_salt("sign-in-body")
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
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
            });
        result.close = modal.should_close();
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
                    input(
                        ui,
                        p,
                        &mut self.focus,
                        Field::Phone,
                        if zh {
                            "手机号  +86"
                        } else {
                            "Mobile number  +86"
                        },
                        &mut self.phone,
                        if zh {
                            "11 位中国大陆手机号"
                        } else {
                            "11-digit mainland China number"
                        },
                    )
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
            } else {
                message(
                    ui,
                    p,
                    if zh {
                        "登录后，远程连接仍需设备授权。"
                    } else {
                        "Remote access still requires device permission."
                    },
                    false,
                );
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
        let changed = ui
            .horizontal_wrapped(|ui| {
                ui.label(text(
                    format!("+86  {}", self.phone),
                    font::BODY,
                    Weight::Semibold,
                ));
                ui.add_enabled_ui(!busy, |ui| link_button(ui, p, destination).clicked())
                    .inner
            })
            .inner;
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
        if let Some(error) = self.error {
            message(ui, p, send_error(error, zh), true);
        } else if expired {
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
        } else if pic.wrong {
            message(
                ui,
                p,
                if zh {
                    "图形码错误或已过期，已更换图片。短信尚未发送。"
                } else {
                    "New image. The previous code was incorrect or expired. No SMS sent yet."
                },
                true,
            );
        } else {
            message(
                ui,
                p,
                if zh {
                    "短信尚未发送，请先完成图形验证。"
                } else {
                    "No SMS sent yet. Enter the code in the image first."
                },
                false,
            );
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
            if submit(ui, p, refresh, !busy) {
                return self.begin(Action::Refresh, Command::RefreshCaptcha);
            }
            return None;
        }
        if self
            .image
            .as_ref()
            .is_none_or(|(image, _)| !Arc::ptr_eq(image, &pic.image))
        {
            let handle = ui.ctx().load_texture(
                "sms-verification",
                pic.image.clone(),
                egui::TextureOptions::LINEAR,
            );
            self.image = Some((pic.image.clone(), handle));
        }
        ui.add_space(space::S4);
        if let Some((_, handle)) = &self.image {
            let area = ui.available_width().min(190.);
            let change = ui
                .horizontal_wrapped(|ui| {
                    ui.add(
                        egui::Image::new(handle)
                            .fit_to_exact_size(egui::vec2(area, area * 64. / 190.))
                            .corner_radius(radius::CONTROL),
                    );
                    ui.add_enabled_ui(!busy, |ui| link_button(ui, p, refresh).clicked())
                        .inner
                })
                .inner;
            if change {
                return self.begin(Action::Refresh, Command::RefreshCaptcha);
            }
        }
        ui.add_space(space::S4);
        let answer = ui
            .add_enabled_ui(!busy, |ui| {
                input(
                    ui,
                    p,
                    &mut self.focus,
                    Field::Picture,
                    if zh { "图形验证码" } else { "Image code" },
                    &mut self.answer,
                    if zh {
                        "5 位字母或数字，不区分大小写"
                    } else {
                        "5 letters or digits, any case"
                    },
                )
            })
            .inner;
        if answer.changed() {
            self.answer.retain(|c| c.is_ascii_alphanumeric());
            self.answer.truncate(5);
            self.error = None;
        }
        let valid = account::valid_answer(&self.answer);
        let label = if busy && self.pending == Some(Action::Send) {
            if zh {
                "正在验证…"
            } else {
                "Verifying…"
            }
        } else if zh {
            "验证并发送短信"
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
        let sent = match (self.resend_failed, zh) {
            (true, true) => "未能重发短信",
            (true, false) => "Resend failed",
            (false, true) => "短信已发送",
            (false, false) => "Code sent",
        };
        let again = ui
            .horizontal_wrapped(|ui| {
                if remaining > 0 {
                    let status = if zh {
                        format!("{sent}，{remaining} 秒后可重新发送。")
                    } else {
                        format!("{sent}. Resend in {remaining}s.")
                    };
                    message(ui, p, &status, false);
                    false
                } else {
                    message(ui, p, sent, false);
                    ui.add_enabled_ui(!busy, |ui| {
                        link_button(ui, p, if zh { "重新发送" } else { "Resend code" }).clicked()
                    })
                    .inner
                }
            })
            .inner;
        if again {
            return self.begin(Action::Send, Command::Sms(self.phone.clone()));
        }
        ui.add_space(space::S6);
        let code = ui
            .add_enabled_ui(!busy, |ui| {
                input(
                    ui,
                    p,
                    &mut self.focus,
                    Field::Sms,
                    if zh { "短信验证码" } else { "SMS code" },
                    &mut self.code,
                    if zh {
                        "输入 6 位验证码"
                    } else {
                        "6-digit code"
                    },
                )
            })
            .inner;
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
