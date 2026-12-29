//! 可同步的数据只由当前所选服务器和登录会话决定。本地密码库不参与云端同步。
use super::*;
use crate::gui::account::{self, Binding, Failure, Job, RemoteSecret, Scope};
use peerdesk_net::rendezvous::Server;
use std::sync::mpsc;

#[derive(Default)]
pub(super) struct Controller {
    book_key: Option<String>,
    access_scope: Option<Scope>,
    access_request: Option<AccessRequest>,
    pub(super) lookup: Option<Lookup>,
    pub(super) host_server: Option<Server>,
}
struct AccessRequest {
    saving: bool,
    reply: mpsc::Receiver<Result<Option<String>, Failure>>,
}
impl Controller {
    fn change_access_scope(&mut self, scope: Option<Scope>) -> bool {
        if self.access_scope == scope {
            return false;
        }
        self.access_request = None;
        self.access_scope = scope;
        true
    }

    pub(super) fn access_pending(&self) -> bool {
        self.access_request.is_some()
    }
}

pub(super) struct Lookup {
    own: bool,
    scope: Scope,
    code: String,
    pending: Option<mpsc::Receiver<Result<Option<RemoteSecret>, Failure>>>,
}

fn matches_known(secret: &RemoteSecret, saved: Option<&Device>) -> bool {
    saved
        .and_then(Device::presence_id)
        .is_none_or(|id| secret.fingerprint == id)
}

impl App {
    pub(super) fn bind_book(&mut self, key: Option<String>) {
        if self.cloud.book_key == key {
            return;
        }
        self.book = match &key {
            Some(id) => Book::load(&self.data_dir.join("profiles").join(id), unix_now()),
            None => Book::empty(),
        };
        self.cloud.book_key = key;
        self.watcher = None;
        self.watched.clear();
        self.presence = crate::gui::presence::Board::new();
        self.form = ConnectForm::default();
        self.target_changed();
        self.password_prompt = false;
        self.editing = None;
        self.removal = None;
        self.menu_open = None;
        self.reason_of = None;
        self.book_error = None;
        self.history_query.clear();
        self.history_filter = history::Filter::All;
        self.history_undo = None;
        self.tab = Tab::Recent;
        for (_, pending) in &mut self.views {
            *pending = None;
        }
    }

    pub(super) fn queue_cloud(&mut self, job: Job) {
        let password = matches!(job, Job::Write { .. });
        if !self.account.queue(job) {
            self.cloud_error(password, Failure::Offline);
        }
    }

    fn cloud_error(&mut self, password: bool, failure: Failure) {
        let msg = match (password, self.s.lang == Lang::Zh) {
            (false, zh) if failure == Failure::BookFull => signin::error_text(failure, zh),
            (true, true) => "远控密码同步失败，请检查连接与登录状态后重试。",
            (true, false) => "Password sync failed. Check your connection and sign-in, then retry.",
            (false, true) => "设备列表同步失败，请检查网络后重试。",
            (false, false) => "Device sync failed. Check your network and retry.",
        };
        self.status = Status::error(msg);
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub(super) fn poll_cloud(&mut self) {
        let selected = self.server.server(self.s).ok();
        let code = selected.map(|server| {
            self.device_code
                .filter(|_| self.cloud.host_server == Some(server) && !self.register_failed)
                .map(|n| format!("{n:09}"))
                .unwrap_or_default()
        });
        self.account
            .context(code.clone(), self.fingerprint.as_deref().ok());
        if let Some(host) = &self.host {
            let (state, _) = self.account.snapshot();
            host.peer_lease(
                state
                    .directory
                    .hosting
                    .as_ref()
                    .filter(|(id, _)| {
                        selected.and_then(|v| state.scope(v, unix_now())).is_some()
                            && !id.is_empty()
                            && code.as_ref() == Some(id)
                    })
                    .map(|(_, l)| l.clone()),
            );
        }
        while let Ok((password, failure)) = self.account.failures.try_recv() {
            self.cloud_error(password, failure);
        }
    }

    pub(super) fn checking_peer(&self) -> bool {
        self.cloud
            .lookup
            .as_ref()
            .is_some_and(|l| l.own && l.pending.is_some())
    }

    fn form_scope(&self) -> Option<Scope> {
        let server = self.server.server(self.s).ok()?;
        let code = self.form.remembered();
        if !account::valid_code9(&code) {
            return None;
        }
        self.account.scope(server)
    }

    /// 等待凭据时仍可取消或直接输入。用户键入后，迟到的响应不能覆盖本次选择。
    pub(super) fn poll_password(&mut self) -> bool {
        if !self.form_password.is_empty() {
            return false;
        }
        let Some(scope) = self.form_scope() else {
            self.cloud.lookup = None;
            return false;
        };
        let code = self.form.remembered();
        if self
            .cloud
            .lookup
            .as_ref()
            .is_none_or(|v| v.code != code || v.scope != scope)
        {
            let (reply, rx) = mpsc::channel();
            let own = self
                .account
                .snapshot()
                .0
                .directory
                .peers
                .iter()
                .any(|v| v.code == code);
            self.account.queue(Job::Read {
                own,
                scope: scope.clone(),
                code: code.clone(),
                reply,
            });
            self.cloud.lookup = Some(Lookup {
                own,
                scope,
                code,
                pending: Some(rx),
            });
            return false;
        }
        let Some(request) = &mut self.cloud.lookup else {
            return false;
        };
        let Some(rx) = &request.pending else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(Failure::Offline),
        };
        request.pending = None;
        let zh = self.s.lang == Lang::Zh;
        let secret = match result {
            Ok(None) | Err(_) if request.own => {
                self.password_error = Some(
                    if zh {
                        "暂时无法验证同账号设备。请确认对方已开启远控或共享，也可输入远控密码。"
                    } else {
                        "Check that your device is sharing its screen, or enter its password."
                    }
                    .into(),
                );
                return false;
            }
            Ok(None) => return false,
            Err(_) => {
                self.password_error = Some(
                    if zh {
                        "无法读取云端密码，请手动输入。"
                    } else {
                        "Unable to load your saved password. Enter it manually."
                    }
                    .into(),
                );
                return false;
            }
            Ok(Some(secret)) => secret,
        };
        if !matches_known(&secret, self.book.device_at(&code)) {
            self.password_error = Some(
                if zh {
                    "设备指纹已变化，未使用云端密码。"
                } else {
                    "Device fingerprint changed. Saved password was not used."
                }
                .into(),
            );
            return false;
        }
        let Ok(target) = self.form.target(self.s, self.server.server(self.s)) else {
            return false;
        };
        self.cloud.lookup = None;
        self.password_prompt = false;
        self.focus_password = false;
        let binding = Some(Binding {
            scope,
            fingerprint: secret.fingerprint,
        });
        self.connect(
            Origin {
                target,
                password: secret.password,
                binding,
            },
            Some(Remember {
                addr: code,
                pin: String::new(),
                change: None,
            }),
        );
        true
    }

    pub(super) fn cloud_change(&self, target: &Target, password: &str) -> Option<(Scope, String)> {
        let Target::Device { server, .. } = target else {
            return None;
        };
        let scope = self.account.scope(*server)?;
        if !self.remember_password || !account::persistent_password(password) {
            return None;
        }
        Some((scope, password.to_owned()))
    }

    pub(super) fn cloud_remember(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let zh = self.s.lang == Lang::Zh;
        if !account::valid_code9(&self.form.remembered()) {
            return;
        }
        if self.form_scope().is_none() {
            let _ = muted(
                ui,
                p,
                if zh {
                    "登录自建账号后才可记住密码。"
                } else {
                    "Sign in to your server to remember the password."
                },
            );
            return;
        }
        if self
            .cloud
            .lookup
            .as_ref()
            .is_some_and(|v| v.pending.is_some())
            && self.form_password.is_empty()
        {
            ui.horizontal(|ui| {
                ui.spinner();
                let _ = muted(
                    ui,
                    p,
                    if zh {
                        "正在读取云端密码…"
                    } else {
                        "Loading saved password…"
                    },
                );
            });
        }
        let temporary =
            !self.form_password.is_empty() && !account::persistent_password(&self.form_password);
        if temporary {
            let _ = muted(
                ui,
                p,
                if zh {
                    "临时密码不会保存。"
                } else {
                    "Temporary passwords are never saved."
                },
            );
        } else {
            let label = if zh {
                "在当前账号云端记住密码"
            } else {
                "Remember password in this account"
            };
            let _ = theme::checkbox(ui, p, &mut self.remember_password, label, true);
            let _ = muted(
                ui,
                p,
                if zh {
                    "只在当前服务器加密保存。可在设备菜单中清除。"
                } else {
                    "Encrypted on this server only. Clear it in the device menu."
                },
            );
        }
    }

    pub(super) fn sync_contact(&mut self, id: Id) {
        let Some(d) = self.book.device(id) else {
            return;
        };
        let Ok(server) = self.server.server(self.s) else {
            return;
        };
        let Some(scope) = self.account.scope(server) else {
            return;
        };
        if !account::valid_code9(&d.addr) {
            return;
        }
        self.queue_cloud(Job::Contact {
            scope,
            code: d.addr.clone(),
            save: Some((d.title(), d.favorite)),
        });
    }
    pub(super) fn remove_cloud(&mut self, code: &str) {
        if !account::valid_code9(code) {
            return;
        }
        let Ok(server) = self.server.server(self.s) else {
            return;
        };
        let Some(scope) = self.account.scope(server) else {
            return;
        };
        {
            self.queue_cloud(Job::Contact {
                scope: scope.clone(),
                code: code.into(),
                save: None,
            });
        }
        self.queue_cloud(Job::Write {
            scope,
            code: code.into(),
            secret: None,
        });
    }

    fn connect_cloud_device(&mut self, code: &str) {
        if let Some(d) = self.book.device_at(code) {
            self.connect_device(d.id, Intent::Remote);
            return;
        }
        self.form.addr = code.into();
        self.target_changed();
        self.connect_mode = Intent::Remote;
        self.launch.clear();
        self.focus_password = true;
    }

    pub(super) fn cloud_directory(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let Ok(server) = self.server.server(self.s) else {
            return;
        };
        let Some(scope) = self.account.scope(server) else {
            return;
        };
        let (snapshot, busy) = self.account.snapshot();
        let dir = snapshot.directory;
        let zh = self.s.lang == Lang::Zh;
        let now = unix_now();
        let title = if zh {
            "同账号设备与云端收藏"
        } else {
            "Account devices and cloud favorites"
        };
        egui::CollapsingHeader::new(text(title, font::BODY, Weight::Semibold))
            .id_salt("account-devices")
            .default_open(!dir.peers.is_empty() || !dir.contacts.is_empty())
            .show(ui, |ui| {
                if snapshot.directory_failed {
                    ui.colored_label(
                        p.problem.text,
                        if zh {
                            "设备同步失败，稍后会重试。"
                        } else {
                            "Device sync failed. Retrying automatically."
                        },
                    );
                }
                if dir.peers.is_empty() && dir.contacts.is_empty() {
                    let _ = muted(
                        ui,
                        p,
                        if zh {
                            "其他设备登录此账号后会显示在这里。"
                        } else {
                            "Sign in on another device to see it here."
                        },
                    );
                }
                let mut row = |ui: &mut egui::Ui,
                               code: &str,
                               name: &str,
                               description: &str,
                               book: Option<bool>| {
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2((ui.available_width() - 222.).max(90.), 42.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.add(
                                    egui::Label::new(text(name, font::BODY, Weight::Medium))
                                        .truncate(),
                                )
                                .on_hover_text(name);
                                ui.add(
                                    egui::Label::new(
                                        text(description, font::SMALL, Weight::Regular)
                                            .color(p.muted),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(description);
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if secondary_button(
                                ui,
                                p,
                                self.s.connect,
                                ControlSize::Small,
                                !code.is_empty(),
                            )
                            .clicked()
                            {
                                self.connect_cloud_device(code);
                            }
                            if code.is_empty() {
                                return;
                            }
                            let favorite = book.unwrap_or(false);
                            if link_button(
                                ui,
                                p,
                                if favorite {
                                    self.s.remove_favorite
                                } else {
                                    self.s.add_favorite
                                },
                            )
                            .clicked()
                            {
                                self.queue_cloud(Job::Contact {
                                    scope: scope.clone(),
                                    code: code.into(),
                                    save: Some((name.into(), !favorite)),
                                });
                            }
                            if book.is_some()
                                && theme::quiet_icon(
                                    ui,
                                    p,
                                    icon::X,
                                    if zh {
                                        "移出云端设备簿"
                                    } else {
                                        "Remove from cloud contacts"
                                    },
                                )
                                .clicked()
                            {
                                self.queue_cloud(Job::Contact {
                                    scope: scope.clone(),
                                    code: code.into(),
                                    save: None,
                                });
                            }
                        });
                    });
                };
                // 只绘制可见行，避免滚动或收到心跳时为整个通讯录创建控件。
                let online: std::collections::HashSet<_> =
                    dir.peers.iter().map(|p| p.code.as_str()).collect();
                let offline: Vec<_> = dir
                    .contacts
                    .iter()
                    .filter(|d| !online.contains(d.code.as_str()))
                    .collect();
                egui::ScrollArea::vertical()
                    .max_height(155.)
                    .id_salt("cloud-devices")
                    .show_rows(ui, 42., dir.peers.len() + offline.len(), |ui, rows| {
                        for index in rows {
                            let Some(peer) = dir.peers.get(index) else {
                                if let Some(d) = offline.get(index.saturating_sub(dir.peers.len()))
                                {
                                    row(ui, &d.code, &d.name, &d.code, Some(d.favorite));
                                }
                                continue;
                            };
                            let seen =
                                if peer.last_seen > 0 && now.saturating_sub(peer.last_seen) < 150 {
                                    if zh {
                                        "在线"
                                    } else {
                                        "Online"
                                    }
                                } else if zh {
                                    "最近登录"
                                } else {
                                    "Recently signed in"
                                };
                            let status = format!("{} · {seen}  {}", peer.platform, peer.code);
                            let book = dir
                                .contacts
                                .iter()
                                .find(|d| d.code == peer.code)
                                .map(|d| d.favorite);
                            row(ui, &peer.code, &peer.name, &status, book);
                        }
                    });
                if secondary_button(ui, p, self.s.refresh, ControlSize::Small, !busy).clicked() {
                    self.account.submit(account::Command::Reload);
                }
            });
    }
}

impl App {
    fn access_failure(&mut self, saving: bool, failure: Failure) {
        let zh = self.s.lang == Lang::Zh;
        if saving {
            let why = if zh {
                "未确认保存成功，请重试。"
            } else {
                "Could not confirm the save. Try again."
            };
            self.editor.error = Some(why.to_owned());
            self.status = Status::error(why);
        } else {
            let why = match (failure, zh) {
                (Failure::Offline, true) => "无法连接服务器，请重试。",
                (Failure::Offline, false) => "Cannot connect to the server. Try again.",
                (Failure::Missing, true) => "服务器不支持访问设置，请升级服务端。",
                (Failure::Missing, false) => "Update the server to load access settings.",
                _ => self.s.access_locked,
            };
            self.access = Err(why.into());
            self.status = Status::error(why);
        }
    }
    pub(super) fn request_access(&mut self, record: Option<String>) {
        if self.cloud.access_pending() {
            return;
        }
        let saving = record.is_some();
        let Some(scope) = self.cloud.access_scope.clone() else {
            self.access_failure(saving, Failure::Unauthorized);
            return;
        };
        let Ok(identity) = Identity::load_or_create(&self.data_dir) else {
            self.access_failure(saving, Failure::Invalid);
            return;
        };
        if self.fingerprint.as_ref().ok() != Some(&to_hex(&identity.fingerprint())) {
            self.access_failure(saving, Failure::Invalid);
            return;
        }
        let (reply, rx) = mpsc::channel();
        if self.account.queue(Job::HostAccess {
            scope,
            identity,
            record,
            reply,
        }) {
            self.cloud.access_request = Some(AccessRequest { saving, reply: rx });
        } else {
            self.access_failure(saving, Failure::Offline);
        }
    }

    pub(super) fn sync_access(&mut self, locked: bool) {
        let scope = if locked {
            None
        } else {
            self.server
                .server(self.s)
                .ok()
                .and_then(|server| self.account.scope(server))
        };
        // 退出、会话失效或换服务器时丢弃旧结果和编辑框，不能沿用上一个账号的访问方式。
        if self.cloud.change_access_scope(scope) {
            self.editor = Editor::new(Mode::Temporary);
            self.access = Err(String::new());
            self.password_visible_since = None;
            if self.host.is_some() && self.phase != HostPhase::Stopping {
                self.auto_host = true;
                self.stop_hosting();
            }
            if self.cloud.access_scope.is_some() {
                self.request_access(None);
            }
        }
        let Some(pending) = self.cloud.access_request.as_ref() else {
            return;
        };
        let saving = pending.saving;
        let result = match pending.reply.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(Failure::Offline),
        };
        self.cloud.access_request = None;
        match result.and_then(|record| {
            Access::from_server(record.as_deref()).map_err(|_| Failure::Protocol)
        }) {
            Ok(access) => {
                self.editor = Editor::new(access.mode);
                self.access = Ok(access);
                self.apply_access();
                self.status = Status::info(if saving { self.s.saved } else { self.s.ready });
            }
            Err(failure) => self.access_failure(saving, failure),
        }
    }
}

#[cfg(test)]
mod access_tests {
    use super::*;

    #[test]
    fn logout_and_server_changes_drop_both_queued_and_late_password_replies() {
        let mut state = Controller::default();
        let official = Scope::Official("one".into());
        let local = Scope::Custom(
            Server {
                addr: SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
                pin: None,
            },
            1,
        );
        for saving in [false, true] {
            for previous in [official.clone(), local.clone()] {
                for next in [
                    None,
                    Some(Scope::Official("two".into())),
                    Some(Scope::Custom(
                        Server {
                            addr: SocketAddr::from(([127, 0, 0, 1], 4433)).into(),
                            pin: None,
                        },
                        2,
                    )),
                ] {
                    state.change_access_scope(Some(previous.clone()));
                    let (tx, reply) = mpsc::channel();
                    state.access_request = Some(AccessRequest { saving, reply });
                    assert!(!state.change_access_scope(Some(previous.clone())));
                    assert!(tx.send(Ok(Some("security\nsynthetic-one".into()))).is_ok());
                    assert!(state.change_access_scope(next));
                    assert!(tx
                        .send(Ok(Some("security\nsynthetic-late".into())))
                        .is_err());
                    assert!(!state.access_pending());
                }
            }
        }
    }
}
