//! 设备列表、同账号在线设备和按次读取的远控密码。共享中的设备另上报公钥指纹。
//! 密码单独请求，必须绑定原登录会话及远端 32 字节完整指纹。
use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::gui) enum Scope {
    Official(String),
    Custom(Server, u64),
}

pub(super) const PEER_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, PartialEq, Deserialize)]
pub(in crate::gui) struct Peer {
    pub name: String,
    pub platform: String,
    pub code: String,
    pub last_seen: u64,
}
#[derive(Clone, Deserialize)]
pub(in crate::gui) struct Contact {
    pub code: String,
    pub name: String,
    pub favorite: bool,
    #[serde(default)]
    pub group: Vec<String>,
}
#[derive(Clone, Default)]
pub(in crate::gui) struct Directory {
    pub hosting: Option<(String, peerdesk_net::host::PeerLease)>,
    pub peers: Vec<Peer>,
    pub contacts: Vec<Contact>,
    pub book_version: Option<String>,
}

impl Directory {
    pub(in crate::gui) fn full_for(&self, code: &str) -> bool {
        self.contacts.len() >= peerdesk_net::MAX_BOOK_DEVICES
            && !self.contacts.iter().any(|entry| entry.code == code)
    }
}

pub(in crate::gui) struct RemoteSecret {
    pub password: String,
    pub fingerprint: [u8; 32],
}

pub(in crate::gui) enum Job {
    Context(Option<String>, Option<String>),
    HostAccess {
        scope: Scope,
        identity: peerdesk_net::Identity,
        record: Option<String>,
        reply: mpsc::Sender<Result<Option<String>, Failure>>,
    },
    Read {
        own: bool,
        scope: Scope,
        code: String,
        reply: mpsc::Sender<Result<Option<RemoteSecret>, Failure>>,
    },
    Write {
        scope: Scope,
        code: String,
        secret: Option<(String, String)>,
    },
    Contact {
        scope: Scope,
        code: String,
        save: Option<(String, bool, Vec<String>)>,
    },
}

pub(in crate::gui) fn valid_code9(code: &str) -> bool {
    code.len() == 9 && code.bytes().all(|c| c.is_ascii_digit())
}
pub(in crate::gui) use peerdesk_core::auth::persistent_password;

pub(super) fn parse_pin(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 {
        return None;
    }
    peerdesk_net::identity::parse_hex(value)
        .ok()
        .filter(|id| *id != [0; 32])
}
impl State {
    pub fn scope(&self, server: Server, now: u64) -> Option<Scope> {
        if server.addr == OFFICIAL_SERVER.addr {
            return self
                .profile
                .as_ref()
                .filter(|_| self.ready(now))
                .map(|p| Scope::Official(p.session.clone()));
        }
        self.custom
            .as_ref()
            .filter(|c| c.server == server && c.until > now)
            .map(|c| Scope::Custom(server, c.id))
    }
}

impl Account {
    pub fn scope(&self, server: Server) -> Option<Scope> {
        self.tickets.lock().state.scope(server, unix_now())
    }
    pub fn queue(&self, job: Job) -> bool {
        self.tx.send(Command::Data(job)).is_ok()
    }
    pub fn context(&mut self, code: Option<String>, pin: Option<&str>) {
        let pin =
            pin.filter(|v| parse_pin(v).is_some() && code.as_ref().is_some_and(|c| !c.is_empty()));
        if code != self.code || pin != self.host_pin.as_deref() {
            self.host_pin = pin.map(str::to_owned);
            self.code = code.clone();
            self.queue(Job::Context(code, self.host_pin.clone()));
        }
    }
}

impl<A: Transport, V: Store> Worker<A, V> {
    fn device_api(
        &mut self,
        path: &str,
        method: Method,
        body: Option<Value>,
        now: u64,
    ) -> Result<Value, Failure> {
        if self.official() {
            return self.authorized(path, method, body, now);
        }
        let c = self
            .state
            .custom
            .as_ref()
            .filter(|c| Some(c.server) == self.selected && now < c.until)
            .ok_or(Failure::Unauthorized)?;
        let response = self
            .api
            .send(method, &format!("{}{path}", c.base), Some(&c.token), body);
        if matches!(response, Err(Failure::Unauthorized)) {
            self.drop_custom();
        }
        response
    }
    pub(super) fn host_access(
        &mut self,
        scope: &Scope,
        identity: &peerdesk_net::Identity,
        record: Option<String>,
        now: u64,
    ) -> Result<Option<String>, Failure> {
        if self.current_scope(now).as_ref() != Some(scope) {
            return Err(Failure::Invalid);
        }
        let base = match scope {
            Scope::Official(_) => API,
            Scope::Custom(_, _) => self
                .state
                .custom
                .as_ref()
                .ok_or(Failure::Invalid)?
                .base
                .as_str(),
        };
        let slot = identity.host_access_slot(base);
        let body = match &record {
            Some(value) => json!({"host":slot,"record":value}),
            None => json!({"host":slot}),
        };
        let data = self.device_api("/device/host-access", Method::POST, Some(body), now)?;
        if record.is_some() {
            return if data.get("ok") == Some(&Value::Bool(true)) {
                Ok(record)
            } else {
                Err(Failure::Protocol)
            };
        }
        // 必须收到明确的空记录。404、空响应或服务异常不能打开临时密码通道。
        match data.get("record") {
            Some(Value::Null) => Ok(None),
            Some(Value::String(value)) => Ok(Some(value.clone())),
            _ => Err(Failure::Protocol),
        }
    }

    fn peers_path(&self) -> String {
        self.state.directory.book_version.as_ref().map_or_else(
            || "/device/peers".to_owned(),
            |version| format!("/device/peers?book_version={version}"),
        )
    }

    fn apply_snapshot(&mut self, value: Value, code: &str) -> Result<bool, Failure> {
        #[derive(Deserialize)]
        struct Snapshot {
            devices: Vec<Peer>,
            book_version: String,
            book: Option<Vec<Contact>>,
        }
        let mut next: Snapshot = serde_json::from_value(value).map_err(|_| Failure::Protocol)?;
        let mut seen = std::collections::HashSet::new();
        next.devices.sort_by_key(|p| std::cmp::Reverse(p.last_seen));
        next.devices
            .retain(|p| valid_code9(&p.code) && p.code != code && seen.insert(p.code.clone()));
        let current = &self.state.directory;
        let changed = current.book_version.as_ref() != Some(&next.book_version);
        if !changed && next.devices == current.peers {
            return Ok(false);
        }
        // 先验证完整响应，再同时更新两份列表。无 book 字段只代表版本未变。
        if changed {
            let contacts = next.book.ok_or(Failure::Protocol)?;
            let mut codes = std::collections::HashSet::new();
            if next.book_version.len() != 64
                || !next
                    .book_version
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                || contacts.len() > peerdesk_net::MAX_BOOK_DEVICES
                || contacts.iter().any(|c| {
                    !valid_code9(&c.code)
                        || !codes.insert(&c.code)
                        || c.group.len() > super::super::book::MAX_DEPTH
                        || c.group.iter().any(|name| {
                            !(1..=super::super::book::MAX_NAME).contains(&name.chars().count())
                                || name.trim() != name
                                || name.chars().any(char::is_control)
                        })
                })
            {
                return Err(Failure::Protocol);
            }
            let directory = std::sync::Arc::make_mut(&mut self.state.directory);
            directory.book_version = Some(next.book_version);
            directory.contacts = contacts;
        }
        std::sync::Arc::make_mut(&mut self.state.directory).peers = next.devices;
        Ok(true)
    }

    pub(super) fn poll_peers(&mut self, now: u64) -> Result<bool, Failure> {
        let result = self.device_api(&self.peers_path(), Method::GET, None, now)?;
        self.apply_snapshot(result, &self.code.clone().unwrap_or_default())
    }

    pub(super) fn directory(&mut self, name: &str, code: &str, now: u64) -> Result<(), Failure> {
        if !code.is_empty() && !valid_code9(code) {
            return Err(Failure::Invalid);
        }
        let name: String = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect();
        let name = if name.trim().is_empty() {
            "PeerDesk"
        } else {
            name.as_str()
        };
        let mut report = serde_json::Map::new();
        report.insert("name".into(), json!(name));
        report.insert("code".into(), json!(code));
        if let Some(pin) = self.host_pin.as_ref().filter(|_| !code.is_empty()) {
            report.insert("fingerprint".into(), json!(pin));
        }
        if !self.official() {
            report.insert("platform".into(), json!(std::env::consts::OS));
        }
        let peers = self.device_api(
            &self.peers_path(),
            Method::PUT,
            Some(Value::Object(report)),
            now,
        )?;
        let hosting = peers.get("host").and_then(|lease| {
            self.host_pin.as_ref()?;
            Some((
                code.to_owned(),
                peerdesk_net::host::PeerLease::new(
                    serde_json::from_value(lease.get("tickets")?.clone()).ok()?,
                    lease.get("remaining")?.as_u64()?,
                )?,
            ))
        });
        self.apply_snapshot(peers, code)?;
        std::sync::Arc::make_mut(&mut self.state.directory).hosting = hosting;
        Ok(())
    }

    fn password_api(
        &mut self,
        scope: &Scope,
        code: &str,
        method: Method,
        body: Option<Value>,
        now: u64,
    ) -> Result<Value, Failure> {
        if !valid_code9(code) {
            return Err(Failure::Invalid);
        }
        match scope {
            Scope::Official(_)
                if self.state.scope(OFFICIAL_SERVER, now).as_ref() == Some(scope) =>
            {
                self.authorized(&format!("/device/passwords/{code}"), method, body, now)
            }
            Scope::Custom(server, _) if self.state.scope(*server, now).as_ref() == Some(scope) => {
                let c = self.state.custom.as_ref().ok_or(Failure::Custom)?;
                let result = self.api.send(
                    method,
                    &format!("{}/passwords/{code}", c.base),
                    Some(&c.token),
                    body,
                );
                if matches!(result, Err(Failure::Unauthorized)) {
                    self.drop_custom();
                    return Err(Failure::Custom);
                }
                result
            }
            Scope::Official(_) | Scope::Custom(_, _) => Err(Failure::Invalid),
        }
    }
    pub(super) fn peer_access(
        &mut self,
        scope: &Scope,
        code: &str,
        now: u64,
    ) -> Result<Option<RemoteSecret>, Failure> {
        if !valid_code9(code) || self.current_scope(now).as_ref() != Some(scope) {
            return Err(Failure::Invalid);
        }
        let data = match self.device_api(
            "/device/peers/access",
            Method::POST,
            Some(json!({"code":code})),
            now,
        ) {
            Err(Failure::Missing) => return Ok(None),
            result => result?,
        };
        let password = data
            .get("ticket")
            .and_then(Value::as_str)
            .filter(|s| peerdesk_core::auth::peer_slot(s).is_some())
            .ok_or(Failure::Protocol)?
            .to_owned();
        let fingerprint = data
            .get("fingerprint")
            .and_then(Value::as_str)
            .and_then(parse_pin)
            .ok_or(Failure::Protocol)?;
        Ok(Some(RemoteSecret {
            password,
            fingerprint,
        }))
    }

    pub(super) fn read_password(
        &mut self,
        scope: &Scope,
        code: &str,
        now: u64,
    ) -> Result<Option<RemoteSecret>, Failure> {
        let data = match self.password_api(scope, code, Method::GET, None, now) {
            Err(Failure::Missing) => return Ok(None),
            result => result?,
        };
        let password = data
            .get("password")
            .and_then(Value::as_str)
            .filter(|p| persistent_password(p))
            .ok_or(Failure::Protocol)?;
        let fingerprint = data
            .get("fingerprint")
            .and_then(Value::as_str)
            .and_then(parse_pin)
            .ok_or(Failure::Protocol)?;
        Ok(Some(RemoteSecret {
            password: password.to_owned(),
            fingerprint,
        }))
    }
    pub(super) fn write_password(
        &mut self,
        scope: &Scope,
        code: &str,
        secret: Option<(&str, &str)>,
        now: u64,
    ) -> Result<(), Failure> {
        if let Some((password, fingerprint)) = secret {
            if !persistent_password(password) || parse_pin(fingerprint).is_none() {
                return Err(Failure::Invalid);
            }
            self.password_api(
                scope,
                code,
                Method::PUT,
                Some(json!({"password":password,"fingerprint":fingerprint})),
                now,
            )?;
        } else {
            match self.password_api(scope, code, Method::DELETE, None, now) {
                Ok(_) | Err(Failure::Missing) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    pub(super) fn run_job(&mut self, job: Job, now: u64) -> Result<(), Failure> {
        match job {
            Job::HostAccess {
                scope,
                identity,
                record,
                reply,
            } => {
                let _ = reply.send(self.host_access(&scope, &identity, record, now));
                return Ok(());
            }
            Job::Context(code, pin) => {
                self.host_pin = pin;
                self.code = code;
                self.state.directory = Default::default();
            }
            Job::Read {
                scope,
                code,
                reply,
                own,
            } => {
                let _ = reply.send(if own {
                    self.peer_access(&scope, &code, now)
                } else {
                    self.read_password(&scope, &code, now)
                });
                return Ok(());
            }
            Job::Write {
                scope,
                code,
                secret,
            } => {
                return self.write_password(
                    &scope,
                    &code,
                    secret.as_ref().map(|(p, f)| (p.as_str(), f.as_str())),
                    now,
                );
            }
            Job::Contact { scope, code, save } => {
                if self.current_scope(now).as_ref() != Some(&scope) || !valid_code9(&code) {
                    return Err(Failure::Invalid);
                }
                if save.is_some() && self.state.directory.full_for(&code) {
                    return Err(Failure::BookFull);
                }
                let (method, body) = if let Some((name, favorite, group)) = save {
                    let name: String = name
                        .trim()
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(40)
                        .collect();
                    (
                        Method::PUT,
                        Some(json!({"name":name,"favorite":favorite,"group":group})),
                    )
                } else {
                    (Method::DELETE, None)
                };
                self.device_api(&format!("/device/book/{code}"), method, body, now)?;
                return self.poll_peers(now).map(|_| ());
            }
        }
        self.poll_directory(now)
    }
    pub(super) fn poll_directory(&mut self, now: u64) -> Result<(), Failure> {
        if self.current_scope(now).is_some() {
            if let Some(code) = self.code.clone() {
                let name = crate::local::device_name();
                self.directory(&name, &code, now)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(in crate::gui) struct Binding {
    pub scope: Scope,
    pub fingerprint: [u8; 32],
}
impl Tickets {
    pub fn prepare(&self, target: &mut Target, binding: Option<&Binding>) -> bool {
        let snapshot = self.lock();
        let now = unix_now();
        if let Some(binding) = binding {
            let Target::Device { server, device, .. } = target else {
                return false;
            };
            if snapshot.state.scope(*server, now).as_ref() != Some(&binding.scope) {
                return false;
            }
            *device = peerdesk_net::rendezvous::Lookup::Device(binding.fingerprint);
        }
        snapshot.state.attach(target, now)
    }
}

/// 等账号线程回答多久（它可能正在做别的请求）。访问驱动自己还有更短的上限。
const RENEW_WAIT: Duration = Duration::from_secs(12);

impl Account {
    /// 同账号连接的票据几分钟就失效：给会话一个再要一张的办法。填的密码、存的密码不会过期，为 `None`。
    pub fn renewer(
        &self,
        origin: &crate::gui::launch::Origin,
    ) -> Option<crate::gui::session::Renewer> {
        peerdesk_core::auth::peer_slot(&origin.password)?;
        let binding = origin.binding.clone()?;
        let Target::Device {
            device: peerdesk_net::rendezvous::Lookup::Code(code),
            ..
        } = &origin.target
        else {
            return None;
        };
        let (code, target) = (format!("{code:09}"), origin.target.clone());
        let (tx, tickets) = (self.tx.clone(), self.tickets.clone());
        Some(crate::gui::session::Renewer(std::sync::Arc::new(
            move || {
                let (code, mut target, binding) = (code.clone(), target.clone(), binding.clone());
                let (tx, tickets) = (tx.clone(), tickets.clone());
                Box::pin(async move {
                    let gone = || "账号服务没有回应".to_owned();
                    let (reply, answer) = mpsc::channel();
                    tx.send(Command::Data(Job::Read {
                        own: true,
                        scope: binding.scope.clone(),
                        code,
                        reply,
                    }))
                    .map_err(|_| gone())?;
                    // 账号线程用的是标准库通道，隔一会儿看一次：不占执行线程，会话取消时立刻停
                    let deadline = std::time::Instant::now() + RENEW_WAIT;
                    let answer = loop {
                        match answer.try_recv() {
                            Ok(answer) => break answer,
                            Err(mpsc::TryRecvError::Empty)
                                if std::time::Instant::now() < deadline =>
                            {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                            }
                            Err(mpsc::TryRecvError::Empty | mpsc::TryRecvError::Disconnected) => {
                                return Err(gone())
                            }
                        }
                    };
                    let secret = answer
                        .map_err(|failure| renew_failure(failure).to_owned())?
                        .ok_or("对方不在线，或者没有用同一账号登录")?;
                    if secret.fingerprint != binding.fingerprint {
                        return Err("这个设备码现在是另一台设备".to_owned());
                    }
                    if !tickets.prepare(&mut target, Some(&binding)) {
                        return Err("账号登录已失效，请重新登录".to_owned());
                    }
                    let account = match target {
                        Target::Device { account, .. } => Some(account),
                        Target::Addr { .. } => None,
                    };
                    Ok(peerdesk_net::viewer::Renewed {
                        auth: peerdesk_core::auth::Auth::Password(secret.password),
                        account,
                    })
                })
            },
        )))
    }
}

const fn renew_failure(failure: Failure) -> &'static str {
    match failure {
        Failure::Unauthorized | Failure::Invalid | Failure::Vault => "账号登录已失效，请重新登录",
        Failure::Limited => "请求太频繁，请稍后再试",
        Failure::Offline
        | Failure::Sms(_)
        | Failure::Protocol
        | Failure::BookFull
        | Failure::Missing
        | Failure::Console
        | Failure::Custom => "连不上账号服务",
    }
}
