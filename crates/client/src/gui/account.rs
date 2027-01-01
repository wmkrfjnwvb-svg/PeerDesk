//! 每个桌面进程只有一个账户线程。验证码、JWT 和轮换用的凭证不进入窗口、日志或服务器配置。
//! 登录和重连只读取当前票据，直连/中继策略仍由原来的连接流程决定。
mod cloud;
mod http;
pub(super) const SMS_RESEND_SECONDS: u64 = 10;
mod sms;
pub(super) use cloud::{
    persistent_password, valid_code9, Binding, Directory, Job, RemoteSecret, Scope,
};
use reqwest::Method;
pub(super) use sms::{valid_answer, Picture, SmsStep};
#[cfg(test)]
mod tests;

use super::{form::Target, home::unix_now, session::Repaint};
use peerdesk_net::rendezvous::{Server, OFFICIAL_SERVER};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::mpsc, time::Duration};

const API: &str = "https://api.peerdesk.cn/api/v1";

pub(super) fn valid_phone(value: &str) -> bool {
    value.len() == 11
        && value.starts_with('1')
        && value.as_bytes().get(1).is_some_and(|&n| n >= b'3')
        && value.bytes().all(|n| n.is_ascii_digit())
}
pub(super) fn valid_code(value: &str) -> bool {
    value.len() == 6 && value.bytes().all(|n| n.is_ascii_digit())
}

pub(super) fn console_url(input: &str) -> Result<String, Failure> {
    let mut url = reqwest::Url::parse(input.trim()).map_err(|_| Failure::Console)?;
    let host = url
        .host_str()
        .ok_or(Failure::Console)?
        .trim_end_matches('.');
    if url.scheme() != "https"
        || host.is_empty()
        || host == "peerdesk.cn"
        || host.ends_with(".peerdesk.cn")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(Failure::Console);
    }
    url.set_path("/api/login");
    Ok(url.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failure {
    Unauthorized,
    Invalid,
    Offline,
    Sms(peerdesk_net::https::sms::Failure),
    Protocol,
    Limited,
    BookFull,
    Missing,
    Vault,
    Console,
    Custom,
}

pub(super) enum Command {
    Continue,
    Sms(String),
    VerifyCaptcha(String),
    RefreshCaptcha,
    ResetSms,
    Login(String),
    Reload,
    Logout,
    Custom {
        server: Server,
        url: String,
        user: String,
        password: String,
    },
    ClearCustom,
    SelectServer(Option<Server>),
    Data(Job),
}

#[derive(Clone, Deserialize)]
pub(super) struct Membership {
    pub vip: bool,
    pub unlimited: bool,
    pub expires_at: u64,
    pub remaining_bytes: u64,
    pub monthly_bytes: u64,
}

#[derive(Clone, Deserialize)]
pub(super) struct Profile {
    id: String,
    pub name: String,
    pub membership: Membership,
    session: String,
    relay_token: String,
    #[serde(default, deserialize_with = "signal_pin")]
    signal_pin: Option<[u8; 32]>,
}

// 兼容尚未发布指纹的官方服务。字段一旦出现，空值、格式错误及全零一律拒绝。
fn signal_pin<'de, D: serde::Deserializer<'de>>(data: D) -> Result<Option<[u8; 32]>, D::Error> {
    let value = String::deserialize(data)?;
    if value.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Err(serde::de::Error::custom("invalid signal pin"));
    }
    cloud::parse_pin(&value)
        .map(Some)
        .ok_or_else(|| serde::de::Error::custom("invalid signal pin"))
}

#[derive(Clone)]
struct CustomSession {
    id: u64,
    base: String,
    server: Server,
    user: String,
    token: String,
    until: u64,
}

#[derive(Clone, Default)]
pub(super) struct State {
    pub profile: Option<Profile>,
    pub directory: std::sync::Arc<Directory>,
    pub directory_failed: bool,
    pub signed_in: bool,
    pub resume: bool,
    pub persisted: bool,
    pub sms: SmsStep,
    pub error: Option<Failure>,
    valid_to: u64,
    custom: Option<CustomSession>,
}

impl State {
    // Stable across credential rotation and separate even if two servers issue the same username.
    pub fn book_key(&self, server: Server, now: u64) -> Option<String> {
        let identity = match self.scope(server, now)? {
            Scope::Official(_) => {
                let id = &self.profile.as_ref()?.id;
                if id.trim().is_empty() {
                    return None;
                }
                format!("official\0{id}")
            }
            Scope::Custom(_, _) => {
                let custom = self.custom.as_ref()?;
                format!("custom\0{}\0{}\0{}", server.addr, custom.base, custom.user)
            }
        };
        let mut hash = peerdesk_core::update::Hasher::new();
        hash.update(identity.as_bytes());
        Some(hash.finish_hex())
    }

    pub fn ready(&self, now: u64) -> bool {
        self.profile.is_some() && now < self.valid_to
    }
    pub fn custom_user(&self, server: Server, now: u64) -> Option<&str> {
        self.custom
            .as_ref()
            .filter(|s| s.server == server && now < s.until)
            .map(|s| s.user.as_str())
    }
    fn attach(&self, target: &mut Target, now: u64) -> bool {
        let Target::Device {
            server, account, ..
        } = target
        else {
            return true;
        };
        if server.addr == OFFICIAL_SERVER.addr {
            account.clear();
            if let Some(profile) = &self.profile {
                if self.ready(now) {
                    let Some(pin) = profile.signal_pin else {
                        return false;
                    };
                    if server.pin.is_some_and(|manual| manual != pin) {
                        return false;
                    }
                    server.pin = Some(pin);
                    account.clone_from(&profile.relay_token);
                    return true;
                }
            }
            return false;
        }
        account.clear();
        if let Some(session) = &self.custom {
            if session.server == *server && now < session.until {
                account.clone_from(&session.token);
                return true;
            }
        }
        false
    }
}

trait Store {
    fn read(&self) -> Result<Option<String>, Failure>;
    fn replace(&mut self, value: Option<&str>) -> Result<(), Failure>;
}
struct Keychain;
impl Keychain {
    // 仅用于选择启动表单。文件不含账号、令牌或密码，不能用来证明登录状态。
    fn hint() -> std::path::PathBuf {
        crate::remote::default_data_dir().join("login-available")
    }
    fn startup() -> Option<bool> {
        cfg!(target_os = "macos")
            .then(|| matches!(std::fs::read(Self::hint()).as_deref(), Ok(b"1")))
    }
    fn remember(available: bool) {
        if cfg!(target_os = "macos") {
            let _ = std::fs::write(Self::hint(), if available { b"1" } else { b"0" });
        }
    }
}
impl Store for Keychain {
    fn read(&self) -> Result<Option<String>, Failure> {
        let saved = crate::keychain::account_refresh().map_err(|()| Failure::Vault)?;
        Self::remember(saved.is_some());
        Ok(saved)
    }
    fn replace(&mut self, value: Option<&str>) -> Result<(), Failure> {
        let saved = crate::keychain::set_account_refresh(value).map_err(|()| Failure::Vault);
        Self::remember(saved.is_ok() && value.is_some());
        saved
    }
}
trait Transport {
    fn send(
        &mut self,
        method: Method,
        url: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, Failure>;
    fn request(
        &mut self,
        url: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, Failure> {
        self.send(
            if body.is_some() {
                Method::POST
            } else {
                Method::GET
            },
            url,
            bearer,
            body,
        )
    }
}
#[derive(Deserialize)]
struct Grant {
    access: String,
    refresh: String,
    session: String,
    expires_in: u64,
}

struct Worker<A, V> {
    api: A,
    store: V,
    state: State,
    challenge: Option<String>,
    sms_phone: String,
    refresh: Option<String>,
    grant: Option<Grant>,
    expires: u64,
    generation: u64,
    selected: Option<Server>,
    code: Option<String>,
    host_pin: Option<String>,
}

impl<A: Transport, V: Store> Worker<A, V> {
    fn new(api: A, store: V) -> Self {
        Self {
            api,
            store,
            state: State::default(),
            challenge: None,
            sms_phone: String::new(),
            refresh: None,
            grant: None,
            expires: 0,
            generation: 0,
            selected: Some(OFFICIAL_SERVER),
            code: None,
            host_pin: None,
        }
    }
    fn official(&self) -> bool {
        self.selected
            .is_some_and(|s| s.addr == OFFICIAL_SERVER.addr)
    }
    fn current_scope(&self, now: u64) -> Option<Scope> {
        self.state.scope(self.selected?, now)
    }
    fn startup(&mut self, prompt: Option<bool>, now: u64) -> Result<(), Failure> {
        if !self.official() {
            return Ok(());
        }
        if let Some(available) = prompt {
            self.state.resume = available;
            return Ok(());
        }
        self.restore(now)
    }
    fn restore(&mut self, now: u64) -> Result<(), Failure> {
        if !self.official() {
            return self.clear();
        }
        self.refresh = self.store.read()?;
        self.state.resume = false;
        self.state.signed_in = self.refresh.is_some();
        self.state.persisted = self.state.signed_in;
        if self.state.signed_in {
            self.sync(now)?;
        }
        Ok(())
    }
    fn install(&mut self, body: Value, now: u64) -> Result<(), Failure> {
        let mut grant: Grant = serde_json::from_value(body).map_err(|_| Failure::Protocol)?;
        if grant.session.is_empty()
            || grant.access.is_empty()
            || grant.refresh.is_empty()
            || !(61..=86400).contains(&grant.expires_in)
            || self
                .grant
                .as_ref()
                .is_some_and(|g| g.session != grant.session)
        {
            return Err(Failure::Protocol);
        }
        self.expires = now.saturating_add(grant.expires_in);
        self.state.signed_in = true;
        self.state.persisted = self.store.replace(Some(&grant.refresh)).is_ok();
        self.refresh = Some(std::mem::take(&mut grant.refresh));
        self.grant = Some(grant);
        Ok(())
    }
    fn rotate(&mut self, now: u64) -> Result<(), Failure> {
        let refresh = self.refresh.as_ref().ok_or(Failure::Unauthorized)?;
        let body = self.api.request(
            &format!("{API}/auth/device/refresh"),
            None,
            Some(json!({"refresh":refresh})),
        )?;
        self.install(body, now)
    }
    fn authorized(
        &mut self,
        path: &str,
        method: Method,
        body: Option<Value>,
        now: u64,
    ) -> Result<Value, Failure> {
        let rotated = self.grant.is_none() || now.saturating_add(60) >= self.expires;
        if rotated {
            self.ensure_rotated(now)?;
        }
        let call = |this: &mut Self| {
            let grant = this.grant.as_ref().ok_or(Failure::Unauthorized)?;
            this.api.send(
                method.clone(),
                &format!("{API}{path}"),
                Some(&grant.access),
                body.clone(),
            )
        };
        let result = match call(self) {
            Err(Failure::Unauthorized) if !rotated => {
                self.ensure_rotated(now)?;
                call(self)
            }
            result => result,
        };
        if matches!(result, Err(Failure::Unauthorized)) {
            self.clear()?;
        }
        result
    }
    fn ensure_rotated(&mut self, now: u64) -> Result<(), Failure> {
        match self.rotate(now) {
            Err(Failure::Unauthorized | Failure::Invalid) => {
                self.clear()?;
                Err(Failure::Unauthorized)
            }
            result => result,
        }
    }
    fn sync(&mut self, now: u64) -> Result<(), Failure> {
        let data = self.authorized("/device/me", Method::GET, None, now)?;
        // 收到畸形响应时不能退回上一次可能未绑定信令指纹的会话。
        self.state.profile = None;
        self.state.valid_to = 0;
        let profile: Profile = serde_json::from_value(data).map_err(|_| Failure::Protocol)?;
        let Some(token) = profile.relay_token.strip_prefix("r1.") else {
            return Err(Failure::Protocol);
        };
        if profile.id.trim().is_empty()
            || token.len() != 43
            || !token
                .bytes()
                .all(|n| n.is_ascii_alphanumeric() || n == b'-' || n == b'_')
            || self
                .grant
                .as_ref()
                .is_none_or(|g| g.session != profile.session)
        {
            return Err(Failure::Protocol);
        }
        self.state.valid_to = self.expires;
        self.state.profile = Some(profile);
        Ok(())
    }
    fn clear(&mut self) -> Result<(), Failure> {
        self.grant = None;
        self.refresh = None;
        self.state.profile = None;
        self.state.directory = Default::default();
        self.state.directory_failed = false;
        self.state.resume = false;
        self.state.signed_in = false;
        self.state.persisted = false;
        self.state.valid_to = 0;
        self.store.replace(None)
    }
    // None 表示已选自建，等待地址。该状态既不能发短信，也不能连接上一台服务器。
    fn select_server(&mut self, next: Option<Server>, now: u64) -> Result<(), Failure> {
        if self.selected == next {
            return Ok(());
        }
        if self.state.signed_in {
            let _ = self.apply(Command::Logout, now);
        } else if self.state.resume && self.clear().is_err() {
            // 本地钥匙串不可用也必须完成切换。此时内存中的旧会话已经清空。
            log::warn!("could not remove the previous sign-in credential");
        }
        self.clear_custom();
        self.reset_sms();
        // 新服务必须重新登记，不能沿用旧服务分配的设备码或上报指纹。
        if let Some(code) = &mut self.code {
            code.clear();
        }
        self.host_pin = None;
        self.state = State::default();
        self.selected = next;
        Ok(())
    }
    fn apply(&mut self, command: Command, now: u64) -> Result<(), Failure> {
        if !self.official()
            && !matches!(
                command,
                Command::SelectServer(_)
                    | Command::Custom { .. }
                    | Command::ClearCustom
                    | Command::Data(_)
                    | Command::ResetSms
                    | Command::Reload
            )
        {
            return Err(Failure::Invalid);
        }
        match command {
            Command::SelectServer(next) => self.select_server(next, now),
            Command::Continue => {
                if !self.state.resume || self.state.signed_in {
                    return Err(Failure::Invalid);
                }
                self.restore(now)
            }
            Command::Sms(phone) => {
                self.state.resume = false;
                self.request_sms(phone, now)
            }
            Command::VerifyCaptcha(answer) => self.answer_picture(Some(answer), now),
            Command::RefreshCaptcha => self.answer_picture(None, now),
            Command::ResetSms => {
                self.reset_sms();
                Ok(())
            }
            Command::Login(code) => {
                let challenge = self.challenge.as_ref().ok_or(Failure::Invalid)?;
                if self.state.signed_in || !valid_code(&code) {
                    return Err(Failure::Invalid);
                }
                let payload =
                    json!({"challenge":challenge,"code":code,"platform":std::env::consts::OS});
                let body = self
                    .api
                    .request(&format!("{API}/auth/device/sms"), None, Some(payload))
                    .map_err(|e| {
                        if e == Failure::Unauthorized {
                            Failure::Invalid
                        } else {
                            e
                        }
                    })?;
                self.install(body, now)?;
                self.reset_sms();
                self.sync(now)
            }
            Command::Reload if !self.official() => {
                if self.current_scope(now).is_none() {
                    self.drop_custom();
                    return Err(Failure::Unauthorized);
                }
                Ok(())
            }
            Command::Reload => self.sync(now),
            Command::Logout => {
                let grant = self.grant.take();
                let refresh = self.refresh.take();
                let removed = self.clear();
                let call = |api: &mut A, access: &str| {
                    api.request(
                        &format!("{API}/auth/device/logout"),
                        Some(access),
                        Some(json!({})),
                    )
                };
                let mut result = match grant.as_ref() {
                    Some(g) => call(&mut self.api, &g.access),
                    None => Err(Failure::Unauthorized),
                };
                if matches!(result, Err(Failure::Unauthorized)) {
                    if let Some(refresh) = refresh {
                        let rotated = self.api.request(
                            &format!("{API}/auth/device/refresh"),
                            None,
                            Some(json!({"refresh":refresh})),
                        );
                        if let Ok(data) = rotated {
                            let token: Grant =
                                serde_json::from_value(data).map_err(|_| Failure::Protocol)?;
                            result = call(&mut self.api, &token.access);
                        } else {
                            result = rotated;
                        }
                    }
                }
                removed?;
                match result {
                    Ok(_) | Err(Failure::Unauthorized) => Ok(()),
                    Err(e) => Err(e),
                }
            }
            Command::Custom {
                server,
                url,
                user,
                password,
            } => {
                if self.official()
                    || server.addr == OFFICIAL_SERVER.addr
                    || server.addr.port() == 0
                    || self.state.custom.is_some()
                    || user.trim().is_empty()
                    || password.is_empty()
                {
                    return Err(Failure::Console);
                }
                let endpoint = console_url(&url)?;
                // 启动页只提交一次已验证并保存的服务器选择和凭据，避免两次排队间穿插旧请求。
                self.select_server(Some(server), now)?;
                let base = endpoint
                    .strip_suffix("/login")
                    .ok_or(Failure::Console)?
                    .to_owned();
                let data = self
                    .api
                    .request(
                        &endpoint,
                        None,
                        Some(json!({"username":user.trim(),"password":password})),
                    )
                    .map_err(|_| Failure::Custom)?;
                let token = data
                    .get("token")
                    .and_then(Value::as_str)
                    .ok_or(Failure::Custom)?;
                let hex = token.strip_prefix("s1.").ok_or(Failure::Custom)?;
                if hex.len() != 64
                    || !hex
                        .bytes()
                        .all(|n| n.is_ascii_digit() || (b'a'..=b'f').contains(&n))
                {
                    return Err(Failure::Custom);
                }
                let ttl = data
                    .get("expires_in")
                    .and_then(Value::as_u64)
                    .filter(|n| *n > 0)
                    .ok_or(Failure::Custom)?;
                self.generation = self.generation.saturating_add(1);
                self.state.custom = Some(CustomSession {
                    id: self.generation,
                    base,
                    user,
                    token: token.to_owned(),
                    server,
                    until: now.saturating_add(ttl.min(86400)),
                });
                Ok(())
            }
            Command::Data(job) => self.run_job(job, now),
            Command::ClearCustom => {
                self.clear_custom();
                Ok(())
            }
        }
    }
    fn drop_custom(&mut self) {
        self.state.custom = None;
        self.state.directory = Default::default();
        self.state.directory_failed = false;
    }
    fn clear_custom(&mut self) {
        if let Some(c) = self.state.custom.take() {
            let _ = self.api.request(
                &format!("{}/logout", c.base),
                Some(&c.token),
                Some(json!({})),
            );
        }
        self.drop_custom();
    }
}

// 新连接和已有窗口重试拿的是同一份只读快照，窗口不持有旧票据。
#[derive(Clone, Default)]
pub(super) struct Tickets(std::sync::Arc<std::sync::Mutex<Published>>);
#[derive(Clone, Default)]
struct Published {
    state: State,
    busy: bool,
}

impl Tickets {
    fn lock(&self) -> std::sync::MutexGuard<'_, Published> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn untrusted_signal(&self, target: &Target) -> bool {
        let Target::Device { server, .. } = target else {
            return false;
        };
        if server.addr != OFFICIAL_SERVER.addr {
            return false;
        }
        let current = self.lock();
        current.state.ready(unix_now())
            && current
                .state
                .profile
                .as_ref()
                .and_then(|p| p.signal_pin)
                .is_none_or(|pin| server.pin.is_some_and(|manual| manual != pin))
    }
    fn publish(&self, state: &State, completed: bool) {
        let mut out = self.lock();
        if completed || !out.busy {
            out.state = state.clone();
            out.busy = false;
        }
    }
}

pub(super) struct Account {
    tx: mpsc::Sender<Command>,
    pub tickets: Tickets,
    code: Option<String>,
    host_pin: Option<String>,
    pub failures: mpsc::Receiver<(bool, Failure)>,
}

impl Account {
    pub fn new(repaint: Repaint, disabled: bool, selected: Option<Server>) -> Self {
        let (tx, rx) = mpsc::channel();
        let (feedback, failures) = mpsc::channel();
        let tickets = Tickets::default();
        if !disabled && !cfg!(test) {
            tickets.lock().busy = true;
            let writer = tickets.clone();
            if std::thread::Builder::new()
                .name("peerdesk-account".into())
                .spawn(move || {
                    let mut worker = Worker::new(http::Https::default(), Keychain);
                    worker.selected = selected;
                    if worker.official() {
                        worker.state.error = worker.startup(Keychain::startup(), unix_now()).err();
                    }
                    worker.run(rx, &writer, repaint, feedback);
                })
                .is_err()
            {
                tickets.lock().busy = false;
            }
        }
        Self {
            tx,
            tickets,
            code: None,
            host_pin: None,
            failures,
        }
    }
    pub fn snapshot(&self) -> (State, bool) {
        let snapshot = self.tickets.lock();
        (snapshot.state.clone(), snapshot.busy)
    }
    pub fn submit(&self, cmd: Command) {
        let mut out = self.tickets.lock();
        if out.busy && !matches!(cmd, Command::ClearCustom | Command::ResetSms) {
            return;
        }
        if matches!(
            cmd,
            Command::Logout
                | Command::ClearCustom
                | Command::SelectServer(_)
                | Command::Custom { .. }
        ) {
            out.state = State::default();
        }
        out.state.error = None;
        out.busy = self.tx.send(cmd).is_ok();
        if !out.busy {
            out.state.error = Some(Failure::Offline);
        }
    }
}

impl<A: Transport, V: Store> Worker<A, V> {
    fn next_check(&self, now: u64) -> u64 {
        if let Some(c) = &self.state.custom {
            return now.saturating_add(60).min(c.until);
        }
        if !self.state.signed_in {
            return now.saturating_add(3600);
        }
        if self.state.error.is_some() {
            return now.saturating_add(30);
        }
        let mut due = now.saturating_add(60).min(self.expires.saturating_sub(60));
        if let Some(profile) = &self.state.profile {
            let expiry = profile.membership.expires_at;
            if expiry > now {
                due = due.min(expiry);
            }
        }
        due.max(now.saturating_add(1))
    }
    fn run(
        mut self,
        rx: mpsc::Receiver<Command>,
        writer: &Tickets,
        repaint: Repaint,
        feedback: mpsc::Sender<(bool, Failure)>,
    ) {
        writer.publish(&self.state, true);
        let mut next = self.next_check(unix_now());
        let mut peers_due = std::time::Instant::now() + cloud::PEER_INTERVAL;
        repaint();
        loop {
            let now = unix_now();
            // 同步密码、读取设备等操作不延后续签。到点时优先检查 JWT 与套餐。
            let delay = next.saturating_sub(now).min(3600);
            let active = self.state.signed_in || self.state.custom.is_some();
            let polling = self.code.is_some() && self.current_scope(now).is_some();
            let mut wait = Duration::from_secs(delay.max(1));
            if polling {
                wait = wait.min(peers_due.saturating_duration_since(std::time::Instant::now()));
            }
            let (cmd, completed) = if delay == 0 && active {
                (Command::Reload, false)
            } else {
                match rx.recv_timeout(wait) {
                    Ok(cmd) => (cmd, true),
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if !active {
                            next = self.next_check(unix_now());
                        } else if polling
                            && unix_now() < next
                            && std::time::Instant::now() >= peers_due
                        {
                            let changed = self.poll_peers(unix_now());
                            peers_due = std::time::Instant::now() + cloud::PEER_INTERVAL;
                            if changed.unwrap_or(true) {
                                writer.publish(&self.state, false);
                                repaint();
                            }
                        }
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            };
            if let Command::Data(job) = cmd {
                let password = matches!(job, Job::Write { .. });
                let context = matches!(job, Job::Context(..));
                let outcome = self.run_job(job, unix_now());
                if !self.state.signed_in && self.state.custom.is_none() {
                    next = self.next_check(unix_now());
                }
                if context {
                    peers_due = std::time::Instant::now() + cloud::PEER_INTERVAL;
                    self.state.directory_failed = outcome.is_err();
                } else if let Err(failure) = outcome {
                    let _ = feedback.send((password, failure));
                }
                writer.publish(&self.state, false);
            } else {
                let update = matches!(
                    cmd,
                    Command::Continue
                        | Command::Login(_)
                        | Command::Custom { .. }
                        | Command::Reload
                );
                self.state.error = self.apply(cmd, unix_now()).err();
                if update || !self.state.signed_in {
                    next = self.next_check(unix_now());
                }
                writer.publish(&self.state, completed);
                repaint();
                if update && self.state.error.is_none() {
                    self.state.directory_failed = self.poll_directory(unix_now()).is_err();
                    peers_due = std::time::Instant::now() + cloud::PEER_INTERVAL;
                    writer.publish(&self.state, false);
                }
            }
            repaint();
        }
    }
}
