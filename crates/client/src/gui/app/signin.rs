//! 官方与自建使用独立的登录表单。设备的远控密码继续在下一步单独输入。
use super::*;
use crate::gui::account::{self, Command, Failure, Membership, State};
use peerdesk_net::rendezvous::{Server, OFFICIAL_SERVER};

#[derive(Default)]
pub(super) struct Editor {
    active: bool,
    custom: Option<Server>,
    phone: String,
    sent_to: String,
    code: String,
    url: String,
    user: String,
    password: String,
    pub jump_to_server: bool,
}
impl Editor {
    pub fn open_cloud(&mut self) {
        self.custom = None;
        self.active = true;
    }
}

pub(super) fn login_required(zh: bool) -> &'static str {
    if zh {
        "请先登录 PeerDesk 账号再连接设备。"
    } else {
        "Sign in to PeerDesk to connect to this device."
    }
}
pub(super) fn signal_warning(zh: bool) -> &'static str {
    if zh {
        "无法核对官方信令服务器指纹，已停止连接。请在设置中刷新账号。"
    } else {
        "Cannot verify the signal server. Refresh your account in Settings."
    }
}

fn error_text(error: Failure, zh: bool) -> &'static str {
    let (cn,en)=match error{
        Failure::Unauthorized=>("登录已失效，请重新登录。","Your session expired. Sign in again."),
        Failure::Invalid=>("手机号或验证码有误，或验证码已过期。","Check your phone number and code, or request a new code."),
        Failure::Offline=>("账号服务连接失败。请检查网络、证书和服务器的后量子 TLS 配置。","Check the network, certificate and post-quantum TLS settings on the account server."),
        Failure::Protocol|Failure::Missing=>("无法读取账号信息，请稍后重试。","Unable to read your account details. Try again later."),
        Failure::Limited=>("操作过于频繁，请稍后重试。","Too many attempts. Try again later."),
        Failure::Vault=>("系统钥匙串不可用，请先解锁钥匙串。","Credential storage unavailable. Unlock your system keychain."),
        Failure::Console=>("请填写自建管理台的 HTTPS 地址。","Enter the HTTPS address of your own server console."),
        Failure::Custom=>("登录失败。请先用部署时生成的管理密钥登录 Server 管理台，创建账号。","Sign-in failed. Use your deployment key in the Server console to create an account first."),
    };
    if zh {
        cn
    } else {
        en
    }
}

fn allowance(bytes: u64) -> String {
    const GB: u64 = 1_000_000_000;
    let whole = bytes / GB;
    let fraction = (bytes % GB) * 100 / GB;
    if bytes > 0 && whole == 0 && fraction == 0 {
        "<0.01".into()
    } else if fraction == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{fraction:02}")
    }
}

fn membership(m: &Membership, now: u64, zh: bool) -> String {
    if m.expires_at != 0 && m.expires_at <= now && m.vip {
        return if zh {
            "会员已到期 · 正在刷新免费额度"
        } else {
            "Subscription expired · Updating free allowance"
        }
        .into();
    }
    let mut details = if m.vip && m.unlimited {
        if zh {
            "VIP 中继 · 不限流量"
        } else {
            "VIP relay · Unlimited"
        }
        .to_string()
    } else {
        let label = if zh {
            "本月免费中继剩余"
        } else {
            "Free relay remaining this month"
        };
        format!(
            "{label} {} / {} GB",
            allowance(m.remaining_bytes),
            allowance(m.monthly_bytes)
        )
    };
    if m.vip && m.expires_at > now {
        if let Some(dt) = i64::try_from(m.expires_at)
            .ok()
            .and_then(|n| time::OffsetDateTime::from_unix_timestamp(n).ok())
        {
            let offset = time::UtcOffset::from_hms(8, 0, 0).unwrap_or(time::UtcOffset::UTC);
            if let Some(local) = dt.checked_to_offset(offset) {
                let label = if zh { "到期" } else { "Expires" };
                details.push_str(&format!(
                    " · {label} {} {:02}:{:02} (UTC+8)",
                    local.date(),
                    local.hour(),
                    local.minute()
                ));
            }
        }
    }
    details
}

impl App {
    pub(super) fn needs_login(&self, target: &Target) -> bool {
        matches!(target,Target::Device{server,..} if server.addr==OFFICIAL_SERVER.addr)
            && !self.account.snapshot().0.ready(unix_now())
    }
    pub(super) fn account_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let zh = self.s.lang == Lang::Zh;
        let (state, busy) = self.account.snapshot();
        theme::settings_section(ui, p, |ui| {
            let title = state.profile.as_ref().map_or(
                if zh {
                    "PeerDesk 账号"
                } else {
                    "PeerDesk account"
                },
                |v| v.name.as_str(),
            );
            section_title(ui, title, |ui| {
                if state.signed_in {
                    if secondary_button(
                        ui,
                        p,
                        if zh { "退出登录" } else { "Sign out" },
                        ControlSize::Small,
                        !busy,
                    )
                    .clicked()
                    {
                        self.account.submit(Command::Logout);
                    }
                    if secondary_button(ui, p, self.s.refresh, ControlSize::Small, !busy).clicked()
                    {
                        self.account.submit(Command::Reload);
                    }
                } else if primary_button(
                    ui,
                    p,
                    if zh {
                        "短信登录"
                    } else {
                        "Sign in via SMS"
                    },
                    ControlSize::Small,
                    !busy,
                )
                .clicked()
                {
                    self.signin.open_cloud();
                }
                if busy {
                    ui.spinner();
                }
            });
            if let Some(profile) = &state.profile {
                let _ = muted(ui, p, &membership(&profile.membership, unix_now(), zh));
            } else if !state.signed_in {
                let _ = muted(
                    ui,
                    p,
                    if zh {
                        "P2P 直连不计流量。登录后每月可用 5 GB 免费中继。"
                    } else {
                        "P2P is unmetered. Sign in for 5 GB of free relay each month."
                    },
                );
            }
            if state.signed_in && !state.persisted {
                let _ = muted(
                    ui,
                    p,
                    if zh {
                        "系统钥匙串不可用，退出应用后需重新登录。"
                    } else {
                        "Keychain unavailable. Sign in again when you reopen the app."
                    },
                );
            }
            if let Some(err) = state.error.filter(|e| {
                !matches!(
                    e,
                    Failure::Custom | Failure::Console | Failure::Invalid | Failure::Limited
                )
            }) {
                ui.colored_label(p.problem.text, error_text(err, zh));
            }
        });
    }

    pub(super) fn clear_custom_login(&mut self) {
        self.signin.url.clear();
        self.signin.user.clear();
        self.signin.password.clear();
        self.account.submit(Command::ClearCustom);
    }

    pub(super) fn custom_account_row(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Ok(server) = self.server.server(self.s) else {
            return;
        };
        if server.addr == OFFICIAL_SERVER.addr {
            return;
        }
        let zh = self.s.lang == Lang::Zh;
        let (state, busy) = self.account.snapshot();
        ui.add_space(space::S8);
        if let Some(name) = state.custom_user(server, unix_now()) {
            section_title(ui, name, |ui| {
                if secondary_button(
                    ui,
                    p,
                    if zh {
                        "退出自建账号"
                    } else {
                        "Sign out locally"
                    },
                    ControlSize::Small,
                    !busy,
                )
                .clicked()
                {
                    self.clear_custom_login();
                }
            });
        } else {
            if secondary_button(
                ui,
                p,
                if zh {
                    "登录自建账号"
                } else {
                    "Sign in to your server"
                },
                ControlSize::Small,
                !busy,
            )
            .clicked()
            {
                self.signin.custom = Some(server);
                self.signin.active = true;
            }
            let _ = muted(
                ui,
                p,
                if zh {
                    "自建服务可直接使用，无需登录官方账号。"
                } else {
                    "Self-hosted connections do not require a PeerDesk account."
                },
            );
        }
    }

    pub(super) fn signin_prompt(&mut self, ctx: &egui::Context, p: &Palette) -> bool {
        if self.password_prompt {
            if let Ok(target) = self.form.target(self.s, self.server.server(self.s)) {
                if self.needs_login(&target) {
                    self.signin.open_cloud();
                } else if self.account.tickets.untrusted_signal(&target) {
                    let message = signal_warning(self.s.lang == Lang::Zh);
                    self.status = Status::error(message);
                    self.toast = Some((message.into(), Instant::now()));
                    self.form_error = Some(message.into());
                    self.form_password.clear();
                    self.password_prompt = false;
                    self.focus_password = false;
                    self.signin = Editor::default();
                    self.launch.clear();
                    return true;
                }
            }
        }
        if !self.signin.active {
            return false;
        }
        let (state, busy) = self.account.snapshot();
        let now = unix_now();
        let zh = self.s.lang == Lang::Zh;
        let custom = self.signin.custom;
        if custom.map_or_else(
            || state.ready(now),
            |server| state.custom_user(server, now).is_some(),
        ) {
            self.signin = Editor::default();
            return false;
        }
        let mut jump = false;
        let modal = egui::Modal::new(egui::Id::new("account-login"))
            .frame(egui::Frame::window(&ctx.style()).inner_margin(pad(24., 24.)))
            .backdrop_color(p.ink.gamma_multiply(0.26))
            .show(ctx, |ui| {
                ui.set_width((ctx.screen_rect().width() - 64.).clamp(200., 386.));
                ui.spacing_mut().item_spacing.y = 8.;
                let title = match (custom, zh) {
                    (None, true) => "登录 PeerDesk",
                    (None, false) => "Sign in to PeerDesk",
                    (Some(_), true) => "登录自建服务器",
                    (Some(_), false) => "Sign in to your server",
                };
                section_title(ui, title, |ui| {
                    if theme::quiet_icon(ui, p, icon::X, self.s.cancel).clicked() {
                        ui.close();
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                if let Some(server) = custom {
                    self.custom_fields(ui, p, server, busy);
                } else if state.signed_in {
                    let _ = muted(
                        ui,
                        p,
                        if zh {
                            "正在验证登录状态…"
                        } else {
                            "Checking your sign-in…"
                        },
                    );
                    ui.horizontal(|ui| {
                        if primary_button(ui, p, self.s.refresh, ControlSize::Medium, !busy)
                            .clicked()
                        {
                            self.account.submit(Command::Reload);
                        }
                        if secondary_button(
                            ui,
                            p,
                            if zh { "退出登录" } else { "Sign out" },
                            ControlSize::Medium,
                            !busy,
                        )
                        .clicked()
                        {
                            self.account.submit(Command::Logout);
                        }
                    });
                } else {
                    self.sms_fields(ui, p, &state, busy);
                }
                if let Some(error) = state
                    .error
                    .filter(|e| custom.is_some() == matches!(e, Failure::Custom | Failure::Console))
                {
                    ui.colored_label(p.problem.text, error_text(error, zh));
                }
                if custom.is_none() {
                    ui.separator();
                    jump = link_button(ui, p, self.s.own_server).clicked();
                }
            });
        if modal.should_close() || jump {
            self.signin = Editor::default();
            self.focus_password = false;
            self.password_prompt = false;
            self.form_password.clear();
            self.launch.clear();
            self.password_error = None;
            if jump {
                self.signin.jump_to_server = true;
                self.go_to_settings(SettingsGroup::Network);
            }
        }
        true
    }

    fn sms_fields(&mut self, ui: &mut egui::Ui, p: &Palette, state: &State, busy: bool) {
        let zh = self.s.lang == Lang::Zh;
        let _ = muted(
            ui,
            p,
            if zh {
                "使用中国大陆手机号登录。远程连接仍需设备授权。"
            } else {
                "Use a mainland China number. Remote access still requires device permission."
            },
        );
        let form = &mut self.signin;
        let now = unix_now();
        let cooldown = state
            .sent_at
            .map_or(0, |sent| sent.saturating_add(60).saturating_sub(now));
        if cooldown > 0 {
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        let send = if cooldown > 0 {
            format!("{cooldown} s")
        } else if zh {
            "获取验证码".into()
        } else {
            "Send code".into()
        };
        ui.add_enabled_ui(!busy, |ui| {
            let phone = big_input(
                ui,
                p,
                &mut form.phone,
                if zh {
                    "手机号 (+86)"
                } else {
                    "Mobile number (+86)"
                },
                false,
            );
            if phone.changed() {
                form.phone.retain(|c| c.is_ascii_digit());
                form.phone.truncate(11);
                form.code.clear();
            }
            ui.horizontal(|ui| {
                let space = ui.available_width();
                ui.allocate_ui(egui::vec2((space - 124.).max(86.), 44.), |ui| {
                    if big_input(
                        ui,
                        p,
                        &mut form.code,
                        if zh { "6 位验证码" } else { "6-digit code" },
                        true,
                    )
                    .changed()
                    {
                        form.code.retain(|c| c.is_ascii_digit());
                        form.code.truncate(6);
                    }
                });
                let enabled = account::valid_phone(&form.phone) && cooldown == 0;
                if secondary_button(ui, p, &send, ControlSize::Medium, enabled).clicked() {
                    form.sent_to.clone_from(&form.phone);
                    form.code.clear();
                    self.account.submit(Command::Sms(form.phone.clone()));
                }
            });
            let enabled = state.sent_at.is_some()
                && form.sent_to == form.phone
                && account::valid_code(&form.code);
            if primary_button(
                ui,
                p,
                if zh { "登录" } else { "Sign in" },
                ControlSize::Medium,
                enabled,
            )
            .clicked()
                || (enabled && !busy && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                self.account
                    .submit(Command::Login(std::mem::take(&mut form.code)));
            }
        });
    }

    fn custom_fields(&mut self, ui: &mut egui::Ui, p: &Palette, server: Server, busy: bool) {
        let zh = self.s.lang == Lang::Zh;
        let form = &mut self.signin;
        let _ = muted(
            ui,
            p,
            &format!(
                "{} · {}",
                server.addr,
                if zh {
                    "仅本次使用，不保存密码"
                } else {
                    "Session only. Password is not saved."
                }
            ),
        );
        ui.add_enabled_ui(!busy, |ui| {
            let _ = big_input(ui, p, &mut form.url, "https://console.example.com", false);
            let _ = big_input(
                ui,
                p,
                &mut form.user,
                if zh { "用户名" } else { "Username" },
                false,
            );
            let _ = big_input(
                ui,
                p,
                &mut form.password,
                if zh { "密码" } else { "Password" },
                true,
            );
            let enabled = !form.url.trim().is_empty()
                && !form.user.trim().is_empty()
                && !form.password.is_empty();
            if primary_button(
                ui,
                p,
                if zh { "登录" } else { "Sign in" },
                ControlSize::Medium,
                enabled,
            )
            .clicked()
            {
                self.account.submit(Command::Custom {
                    server,
                    url: form.url.clone(),
                    user: form.user.clone(),
                    password: std::mem::take(&mut form.password),
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn free_gift_uses_decimal_gigabytes_and_vip_stops_at_expiry() {
        let mut m = Membership {
            vip: false,
            unlimited: false,
            expires_at: 0,
            remaining_bytes: 3_500_000_000,
            monthly_bytes: 5_000_000_000,
        };
        assert!(membership(&m, 1000, true).contains("3.50 / 5 GB"));
        m.vip = true;
        m.unlimited = true;
        m.expires_at = 1800;
        assert!(membership(&m, 1000, true).contains("VIP"));
        assert!(!membership(&m, 1800, true).contains("VIP"));
        assert!(membership(&m, 1000, false).contains("08:30"));
    }
}
