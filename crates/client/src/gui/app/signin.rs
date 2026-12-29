//! 官方与自建使用独立的登录表单。设备的远控密码继续在下一步单独输入。
#[cfg(test)]
mod dialog_tests;
mod form;
mod startup;
use super::*;
use crate::gui::account::{self, Command, Failure, Membership, Picture, SmsStep, State};
use peerdesk_net::{
    https::sms::Failure as SmsFailure,
    rendezvous::{Server, OFFICIAL_SERVER},
};

#[derive(Default)]
pub(super) struct Editor {
    active: bool,
    at_launch: bool,
    use_sms: bool,
    server_draft: Option<ServerSettings>,
    save_error: Option<String>,
    custom: Option<Server>,
    phone: String,
    answer: String,
    focus: Option<form::Field>,
    origin: Option<egui::Id>,
    pending: Option<form::Action>,
    resend_failed: bool,
    validation: Option<form::Field>,
    error: Option<Failure>,
    image: Option<(Arc<egui::ColorImage>, bool, egui::TextureHandle)>,
    code: String,
    url: String,
    user: String,
    password: String,
    pub jump_to_server: bool,
}
impl Editor {
    fn self_hosted(draft: ServerSettings) -> Self {
        let focus = if draft.address().is_empty() {
            form::Field::Address
        } else {
            form::Field::Url
        };
        Self {
            at_launch: true,
            active: true,
            server_draft: Some(draft),
            focus: Some(focus),
            ..Default::default()
        }
    }
    pub fn open_cloud(&mut self) {
        if !self.active {
            self.focus = Some(form::Field::Phone);
        }
        self.custom = None;
        self.active = true;
    }
}

// The saved endpoint, never an edit in progress, selects the only valid session.
fn needs_account(server: Option<Server>, state: &State) -> bool {
    server
        .and_then(|target| state.scope(target, unix_now()))
        .is_none()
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
    pub(super) fn apply_server(&mut self, draft: ServerSettings, server: Server) {
        if self.entry.selected != Some(server) {
            self.account.submit(Command::SelectServer(Some(server)));
        }
        self.set_destination(draft, server);
        self.entry.editor = None;
    }
    fn set_destination(&mut self, draft: ServerSettings, server: Server) {
        self.server = draft.clone();
        self.server_draft = draft;
        if self.entry.selected != Some(server) {
            self.entry.selected = Some(server);
            self.signin = Editor::default();
            self.target_changed();
            self.password_prompt = false;
            self.page = Page::Home;
        }
    }
    pub(super) fn show_entry(&mut self, ctx: &egui::Context, p: &Palette) -> bool {
        let (state, busy) = self.account.snapshot();
        self.bind_book(
            self.entry
                .selected
                .and_then(|selected| state.book_key(selected, unix_now())),
        );
        self.merge_directory(&state.directory);
        if !needs_account(self.entry.selected, &state) {
            self.entry.editor = None;
            return false;
        }
        let s = self.s;
        if busy && self.entry.editor.is_none() {
            startup::page(ctx, p, s, 196., |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(text("PeerDesk", 24., Weight::Semibold).color(p.ink));
                    ui.add_space(space::S12);
                    ui.spinner();
                    let _ = muted(
                        ui,
                        p,
                        if s.lang == Lang::Zh {
                            "正在恢复登录…"
                        } else {
                            "Restoring your session…"
                        },
                    );
                });
            });
            return true;
        }
        let official = self
            .entry
            .selected
            .is_some_and(|v| v.addr == OFFICIAL_SERVER.addr);
        let editor = self.entry.editor.get_or_insert_with(|| {
            if !official {
                return Editor::self_hosted(self.server.clone());
            }
            let mut editor = Editor {
                at_launch: true,
                ..Default::default()
            };
            editor.open_cloud();
            editor
        });
        let result = editor.dialog(ctx, p, s, &state, busy);
        if result.official && !busy {
            let draft = ServerSettings::default();
            match draft.save(&self.data_dir) {
                Ok(()) => self.apply_server(draft, OFFICIAL_SERVER),
                Err(_) => editor.error = Some(Failure::Vault),
            }
        } else if result.jump && !busy {
            let draft = ServerSettings::self_hosted();
            if draft.save(&self.data_dir).is_err() {
                editor.error = Some(Failure::Vault);
                return true;
            }
            self.server = draft.clone();
            self.entry.selected = None;
            *editor = Editor::self_hosted(draft);
            self.account.submit(Command::SelectServer(None));
        } else if let Some(command) = result.command {
            if let Command::Custom { server, .. } = &command {
                let Some(draft) = editor.server_draft.clone() else {
                    return true;
                };
                if let Err(e) = draft.save(&self.data_dir) {
                    editor.pending = None;
                    editor.save_error = Some(e.to_string());
                    return true;
                }
                self.set_destination(draft, *server);
            }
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

pub(super) fn error_text(error: Failure, zh: bool) -> &'static str {
    let (cn, en) = match error {
        Failure::Unauthorized => (
            "登录已失效，请重新登录。",
            "Your session expired. Sign in again.",
        ),
        Failure::Invalid => (
            "手机号或验证码有误，或验证码已过期。",
            "Check your phone number and code, or request a new code.",
        ),
        Failure::Offline => (
            "无法连接账号服务，请检查网络后重试。",
            "Unable to connect. Check your network and try again.",
        ),
        Failure::Sms(SmsFailure::Dns) => (
            "无法解析官方账号服务地址，请检查 DNS。",
            "Cannot resolve the official account service. Check DNS.",
        ),
        Failure::Sms(SmsFailure::Tls) => (
            "无法验证安全连接，请检查证书和系统时间。",
            "Secure connection failed. Check the certificate and system time.",
        ),
        Failure::Sms(SmsFailure::ConnectTimeout) => (
            "连接官方账号服务超时，请稍后重试。",
            "Connection to the account service timed out. Try again later.",
        ),
        Failure::Sms(SmsFailure::Refused | SmsFailure::Connect | SmsFailure::Interrupted) => (
            "未连上官方账号服务，请重试。",
            "Could not connect to the official account service. Try again.",
        ),
        Failure::Sms(SmsFailure::ResponseTimeout | SmsFailure::ResponseLost) => (
            "未收到完整回复，请稍后再试。",
            "No complete reply received. Please wait before retrying.",
        ),
        Failure::Sms(SmsFailure::Service) => (
            "短信服务暂时不可用，请稍后重试。",
            "SMS service unavailable. Try again later.",
        ),
        Failure::Protocol | Failure::Missing => (
            "无法读取账号信息，请稍后重试。",
            "Unable to read your account details. Try again later.",
        ),
        Failure::Limited => (
            "操作过于频繁，请稍后重试。",
            "Too many attempts. Try again later.",
        ),
        Failure::BookFull => (
            "最多可添加 5000 台设备，请先移除一台再添加。",
            "You can save up to 5,000 devices. Remove a device to add another.",
        ),
        Failure::Vault => (
            "系统钥匙串不可用，请先解锁钥匙串。",
            "Credential storage unavailable. Unlock your system keychain.",
        ),
        Failure::Console => (
            "请填写自建管理台的 HTTPS 地址。",
            "Enter the HTTPS address of your own server console.",
        ),
        Failure::Custom => (
            "登录失败，请检查服务地址和安装时设置的账号密码。",
            "Check the server URL and the credentials set during installation.",
        ),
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
        if self
            .entry
            .selected
            .is_some_and(|v| v.addr != OFFICIAL_SERVER.addr)
        {
            theme::settings_section(ui, p, |ui| self.custom_account_row(ui, p));
            return;
        }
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
                    "使用安装时创建的账号登录。"
                } else {
                    "Use the account created during installation."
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
