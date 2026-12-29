//! 官方与自建使用独立的登录表单。设备的远控密码继续在下一步单独输入。
#[cfg(test)]
mod dialog_tests;
mod form;
use super::*;
use crate::gui::account::{self, Command, Failure, Membership, Picture, SmsStep, State};
use peerdesk_net::rendezvous::{Server, OFFICIAL_SERVER};

#[derive(Default)]
pub(super) struct Editor {
    active: bool,
    at_launch: bool,
    server_draft: Option<ServerSettings>,
    save_error: Option<String>,
    custom: Option<Server>,
    phone: String,
    answer: String,
    focus: Option<form::Field>,
    origin: Option<egui::Id>,
    pending: Option<form::Action>,
    resend_failed: bool,
    error: Option<Failure>,
    image: Option<(Arc<egui::ColorImage>, bool, egui::TextureHandle)>,
    code: String,
    url: String,
    user: String,
    password: String,
    pub jump_to_server: bool,
}
impl Editor {
    pub fn open_cloud(&mut self) {
        if !self.active {
            self.focus = Some(form::Field::Phone);
        }
        self.custom = None;
        self.active = true;
    }
}

// 只看已保存的服务器。不能因为正在编辑地址，或手写了官方域名而跳过登录。
fn needs_account(server: Option<Server>, signed_in: bool) -> bool {
    !signed_in && server.is_none_or(|s| s.addr == OFFICIAL_SERVER.addr || s.addr.port() == 0)
}

pub(super) struct Entry {
    pub selected: Option<Server>,
    editor: Option<Editor>,
}

impl Entry {
    pub(super) fn new(selected: Option<Server>) -> Self {
        Self {
            selected,
            editor: None,
        }
    }
}

impl App {
    pub(super) fn show_entry(&mut self, ctx: &egui::Context, p: &Palette) -> bool {
        let (state, busy) = self.account.snapshot();
        if !needs_account(self.entry.selected, state.ready(unix_now())) {
            self.entry.editor = None;
            return false;
        }
        let s = self.s;
        let bg = workspace_background(p);
        egui::TopBottomPanel::top("login-titlebar")
            .frame(egui::Frame::new().fill(bg))
            .show(ctx, |ui| {
                ui.set_height(size::TITLE_BAR);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(space::S12);
                    super::super::chrome::controls(ui, p, s);
                    super::super::chrome::drag_space(ui);
                });
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(bg))
            .show(ctx, |ui| {
                if busy && self.entry.editor.is_none() {
                    ui.centered_and_justified(|ui| {
                        ui.spinner();
                    });
                }
            });
        super::super::chrome::resize_edges(ctx);
        if busy && self.entry.editor.is_none() {
            return true;
        }
        let editor = self.entry.editor.get_or_insert_with(|| {
            let mut editor = Editor {
                at_launch: true,
                ..Default::default()
            };
            editor.open_cloud();
            editor
        });
        let result = editor.dialog(ctx, p, s, &state, busy);
        if result.jump {
            editor.server_draft = Some(ServerSettings::default());
            editor.save_error = None;
        } else if result.save_server {
            if let Some(draft) = &editor.server_draft {
                match draft.server(s) {
                    Ok(server) if !needs_account(Some(server), false) => {
                        match draft.save(&self.data_dir) {
                            Ok(()) => {
                                self.server = draft.clone();
                                self.entry.selected = Some(server);
                                self.entry.editor = None;
                                self.account.submit(Command::ResetSms);
                                self.page = Page::Home;
                                ctx.request_repaint();
                            }
                            Err(e) => editor.save_error = Some(e.to_string()),
                        }
                    }
                    Ok(_) => editor.save_error = Some(s.err_bad_server.to_owned()),
                    Err(e) => editor.save_error = Some(e),
                }
            }
        } else if let Some(command) = result.command {
            self.account.submit(command);
        }
        true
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
                self.signin.focus = Some(form::Field::Url);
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
        let custom = self.signin.custom;
        if custom.map_or_else(
            || state.ready(now),
            |server| state.custom_user(server, now).is_some(),
        ) {
            self.signin = Editor::default();
            return false;
        }
        let result = self.signin.dialog(ctx, p, self.s, &state, busy);
        if result.close || result.jump {
            if let Some(origin) = self.signin.origin {
                ctx.memory_mut(|mem| mem.request_focus(origin));
            }
            self.signin = Editor::default();
            self.focus_password = false;
            self.password_prompt = false;
            self.form_password.clear();
            self.launch.clear();
            self.password_error = None;
            if custom.is_none()
                && !state.signed_in
                && (busy || !matches!(state.sms, SmsStep::Idle) || state.error.is_some())
            {
                self.account.submit(Command::ResetSms);
            }
            if result.jump {
                self.signin.jump_to_server = true;
                self.go_to_settings(SettingsGroup::Network);
            }
        } else if let Some(command) = result.command {
            self.account.submit(command);
        }
        true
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
