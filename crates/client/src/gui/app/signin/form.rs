//! 手机号与短信输入同屏，只有拿到服务端 challenge 后才允许提交。
mod controls;
use super::*;
use controls::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Field {
    Phone,
    Address,
    Pin,
    Request,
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
    pub official: bool,
    pub save_server: bool,
    pub close: bool,
}

fn trim_phone(value: &mut String) {
    value.retain(|c| !c.is_whitespace() && !matches!(c, '-' | '(' | ')' | '（' | '）'));
    if let Some(number) = value.strip_prefix("+86") {
        *value = number.into();
    }
}

impl Editor {
    fn offers_resume(&self, state: &State) -> bool {
        self.at_launch
            && state.resume
            && !self.use_sms
            && self.custom.is_none()
            && self.server_draft.is_none()
    }
    fn begin(&mut self, action: Action, cmd: Command) -> Option<Command> {
        self.validation = None;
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
        if self.at_launch {
            let mut result = Dialog::default();
            let height =
                if self.offers_resume(state) || (state.signed_in && self.server_draft.is_none()) {
                    300.
                } else {
                    452.
                };
            startup::page(ctx, p, s, height, |ui| {
                let (title, caption) = if self.offers_resume(state) {
                    (
                        "PeerDesk",
                        if zh {
                            "继续使用上次登录的账号"
                        } else {
                            "Use the sign-in saved on this Mac."
                        },
                    )
                } else if self.custom.is_some() && self.server_draft.is_none() {
                    if zh {
                        ("登录自建服务器", "使用安装时创建的账号")
                    } else {
                        (
                            "Sign in to your server",
                            "Use the account created during installation.",
                        )
                    }
                } else {
                    match (self.server_draft.is_some(), state.signed_in, zh) {
                        (true, _, true) => ("自建服务器", "先填写信令地址，再登录自建账号。"),
                        (true, _, false) => {
                            ("Your own server", "Enter a signal address, then sign in.")
                        }
                        (_, true, true) => ("恢复登录", ""),
                        (_, true, false) => ("Restore sign-in", ""),
                        (_, _, true) => ("登录 PeerDesk", "首次登录将自动创建账号"),
                        (_, _, false) => (
                            "Sign in to PeerDesk",
                            "Your first sign-in creates an account.",
                        ),
                    }
                };
                ui.vertical_centered(|ui| {
                    ui.label(text(title, 24., Weight::Semibold).color(p.ink));
                    if !caption.is_empty() {
                        ui.label(text(caption, font::BODY, Weight::Regular).color(p.muted));
                    }
                });
                ui.add_space(space::S20);
                result = self.body(ui, p, s, state, busy);
            });
            return result;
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
        let frame = egui::Frame::window(&ctx.style())
            .fill(p.surface)
            .inner_margin(pad(inset, inset));
        let mut result = Dialog::default();
        let modal = egui::Modal::new(egui::Id::new("account-login"))
            .frame(frame)
            .backdrop_color(egui::Color32::from_black_alpha(if p.dark {
                138
            } else {
                70
            }))
            .show(ctx, |ui| {
                ui.set_width(width);
                let max_height = (screen.height() - inset * 2. - 84.).max(85.);
                ui.set_max_height(max_height + 84.);
                ui.spacing_mut().item_spacing = egui::vec2(space::S8, space::S6);
                let title = match (self.custom, zh) {
                    (None, true) => "登录 PeerDesk",
                    (None, false) => "Sign in to PeerDesk",
                    (_, true) => "登录自建服务器",
                    (_, false) => "Sign in to your server",
                };
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::quiet_icon(ui, p, icon::X, s.cancel).clicked() {
                            ui.close();
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            if width > 280. || zh {
                                if let Some(logo) = installed_icon(ui.ctx()) {
                                    ui.image((logo, egui::Vec2::splat(28.)));
                                }
                            }
                            ui.add(
                                egui::Label::new(text(title, font::TITLE, Weight::Semibold)).wrap(),
                            );
                        });
                    });
                });
                ui.add_space(if screen.height() < 380. {
                    space::S4
                } else {
                    space::S12
                });
                result = egui::ScrollArea::vertical()
                    .id_salt("sign-in-body")
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| self.body(ui, p, s, state, busy))
                    .inner;
            });
        result.close = modal.should_close();
        result
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        s: &Strings,
        state: &State,
        busy: bool,
    ) -> Dialog {
        let mut result = Dialog::default();
        let zh = s.lang == Lang::Zh;
        if let Some(draft) = &mut self.server_draft {
            let address = input(
                ui,
                p,
                &mut self.focus,
                Field::Address,
                s.server_addr,
                &mut draft.addr,
                "192.168.1.10:4433",
            );
            ui.add_space(space::S12);
            let pin = input(
                ui,
                p,
                &mut self.focus,
                Field::Pin,
                s.server_pin,
                &mut draft.pin,
                "",
            );
            if address.changed() || pin.changed() {
                self.save_error = None;
            }
            if let Some(e) = &self.save_error {
                message(ui, p, e, true);
            } else {
                message(
                    ui,
                    p,
                    if zh {
                        "下一步需要 HTTPS 账号服务地址和安装时创建的账号。"
                    } else {
                        "Next, enter your HTTPS account URL and sign in."
                    },
                    false,
                );
            }
            if submit(
                ui,
                p,
                if zh {
                    "使用此服务器"
                } else {
                    "Use this server"
                },
                !busy,
            ) || enter(ui, &pin)
                || enter(ui, &address)
            {
                if draft.is_custom() {
                    result.save_server = true;
                } else {
                    self.save_error = Some(
                        if zh {
                            "请输入服务器地址。"
                        } else {
                            "Enter a server address."
                        }
                        .to_owned(),
                    );
                    self.focus = Some(Field::Address);
                    ui.ctx().request_repaint();
                }
            }
            if ui
                .vertical_centered(|ui| {
                    link_button(
                        ui,
                        p,
                        if zh {
                            "返回登录"
                        } else {
                            "Back to sign-in"
                        },
                    )
                    .clicked()
                })
                .inner
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
            {
                self.save_error = None;
                self.server_draft = None;
                result.save_server = false;
                self.focus = Some(match state.sms {
                    SmsStep::Idle => Field::Phone,
                    SmsStep::Picture(_) => Field::Picture,
                    SmsStep::Sent { .. } => Field::Sms,
                });
            }
            return result;
        }
        if let Some(server) = self.custom {
            result.command = self.custom_fields(ui, p, zh, server, busy);
            if self.at_launch {
                ui.add_space(space::S12);
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        result.jump =
                            link_button(ui, p, if zh { "修改服务器" } else { "Edit server" })
                                .clicked();
                        result.official = link_button(ui, p, s.use_official).clicked();
                    })
                });
            }
        } else if self.offers_resume(state) {
            if let Some(err) = state.error {
                message(ui, p, error_text(err, zh), true);
            }
            let label = match (busy, zh) {
                (true, true) => "正在恢复登录…",
                (true, false) => "Signing in…",
                (false, true) => "继续登录",
                (false, false) => "Continue",
            };
            if submit(ui, p, label, !busy) {
                result.command = self.begin(Action::Login, Command::Continue);
            }
            if ui
                .add_enabled_ui(!busy, |ui| {
                    ui.vertical_centered(|ui| {
                        link_button(ui, p, if zh { "短信登录" } else { "Sign in by SMS" }).clicked()
                    })
                    .inner
                })
                .inner
            {
                self.use_sms = true;
                self.error = None;
                self.focus = Some(Field::Phone);
            }
        } else if state.signed_in {
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    let _ = muted(
                        ui,
                        p,
                        if zh {
                            "正在验证登录状态…"
                        } else {
                            "Checking your sign-in…"
                        },
                    );
                });
            } else if let Some(err) = state.error {
                message(ui, p, error_text(err, zh), true);
            }
            if submit(ui, p, if zh { "重新连接" } else { "Retry" }, !busy) {
                result.command = Some(Command::Reload);
            }
            if ui
                .add_enabled_ui(!busy, |ui| {
                    ui.vertical_centered(|ui| {
                        link_button(ui, p, if zh { "退出登录" } else { "Sign out" }).clicked()
                    })
                    .inner
                })
                .inner
            {
                result.command = Some(Command::Logout);
            }
        } else {
            result.command = self.sms_fields(ui, p, zh, state, busy);
        }
        if self.custom.is_none() {
            ui.add_space(if self.at_launch {
                space::S12
            } else {
                space::S4
            });
            result.jump = ui
                .add_enabled_ui(!busy, |ui| {
                    if self.at_launch {
                        server_link(ui, p, s.own_server)
                    } else {
                        cloud_links(ui, p, s)
                    }
                })
                .inner;
        }
        result
    }

    fn prompt(&mut self, ui: &egui::Ui, field: Field) {
        self.focus = Some(field);
        self.validation = Some(field);
        ui.ctx().request_repaint();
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
            if phone.changed() {
                self.validation = None;
            }
            ui.add_space(space::S12);
            let (_, send) = ui
                .add_enabled_ui(!busy, |ui| {
                    Accessory::Request(busy && self.pending == Some(Action::Send)).show(
                        ui,
                        p,
                        zh,
                        &mut self.focus,
                        &mut self.code,
                    )
                })
                .inner;
            if bad || self.validation == Some(Field::Phone) {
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
            } else if self.validation == Some(Field::Request) {
                message(
                    ui,
                    p,
                    if zh {
                        "请先点击「获取验证码」。"
                    } else {
                        "Request a text message first."
                    },
                    true,
                );
            } else {
                let height =
                    ui.fonts(|f| f.row_height(&theme::font_id(font::SMALL, Weight::Regular)));
                ui.allocate_space(egui::vec2(0., height));
            }
            let login = submit(ui, p, if zh { "登录" } else { "Sign in" }, !busy);
            let request = send || enter(ui, &phone);
            if !busy && (login || request) {
                if !valid {
                    self.prompt(ui, Field::Phone);
                } else if request {
                    return self.begin(Action::Send, Command::Sms(self.phone.clone()));
                } else {
                    self.prompt(ui, Field::Request);
                }
            }
            return None;
        }
        ui.label(
            text(
                if zh { "手机号" } else { "Mobile number" },
                font::BODY,
                Weight::Medium,
            )
            .color(p.ink),
        );
        let changed = masked_phone(ui, p, &self.phone, zh, busy);
        ui.add_space(space::S12);
        if changed {
            self.answer.clear();
            self.code.clear();
            self.image = None;
            return self.begin(Action::Change, Command::ResetSms);
        }
        match &state.sms {
            SmsStep::Idle => None,
            SmsStep::Picture(pic) => self.picture_fields(ui, p, zh, pic, busy, now),
            SmsStep::Sent { at } => self.sms_code(
                ui,
                p,
                zh,
                busy,
                at.saturating_add(account::SMS_RESEND_SECONDS)
                    .saturating_sub(now),
            ),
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
            self.validation = None;
            self.answer.retain(|c| c.is_ascii_alphanumeric());
            self.answer.truncate(5);
            self.error = None;
        }
        if let Some(error) = self.error {
            message(ui, p, send_error(error, zh), true);
        } else if self.validation == Some(Field::Picture) {
            message(
                ui,
                p,
                if zh {
                    "请输入图中的 5 个字符。"
                } else {
                    "Enter all 5 characters in the image."
                },
                true,
            );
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
                    "No SMS sent yet. Letters can be in either case."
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
        if submit(ui, p, label, !busy) || enter(ui, &answer) {
            if !valid {
                self.prompt(ui, Field::Picture);
                return None;
            }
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
        if code.changed() {
            self.resend_failed = false;
            self.code.retain(|c| c.is_ascii_digit());
            self.code.truncate(6);
            self.error = None;
            self.validation = None;
        }
        if self.resend_failed {
            let why = self.error.map(|e| error_text(e, zh)).unwrap_or_default();
            let msg = if zh {
                format!("未能重发短信。{why}")
            } else {
                format!("Resend failed. {why}")
            };
            message(ui, p, &msg, true);
        } else if let Some(err) = self.error {
            let msg = if matches!(err, Failure::Invalid | Failure::Unauthorized) {
                if zh {
                    "验证码有误或已过期，请重新输入。"
                } else {
                    "Incorrect or expired code. Try again."
                }
            } else {
                error_text(err, zh)
            };
            message(ui, p, msg, true);
        } else if self.validation == Some(Field::Sms) {
            message(
                ui,
                p,
                if zh {
                    "请输入 6 位短信验证码。"
                } else {
                    "Enter the 6-digit SMS code."
                },
                true,
            );
        } else {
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
        if submit(ui, p, label, !busy) || enter(ui, &code) {
            if !valid {
                self.prompt(ui, Field::Sms);
                return None;
            }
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
                        "账号服务地址（HTTPS）"
                    } else {
                        "HTTPS account URL"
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
        | Failure::BookFull
        | Failure::Vault
        | Failure::Console
        | Failure::Custom => error_text(error, zh),
    }
}
