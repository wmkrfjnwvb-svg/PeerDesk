//! Standalone installations. Login credentials never grant administration.
//! The encrypted vault, private seed and installation config must be backed up together.
use crate::{http::Request, vault};
use peerdesk_core::{config::ServerConfig, Error};
use ring::{
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

type Reply = Result<String, (u16, String)>;
fn unavailable() -> (u16, String) {
    (503, "账号存储不可用".into())
}
fn invalid() -> (u16, String) {
    (400, "请检查账号、密码或设备信息".into())
}
fn unauthorized() -> (u16, String) {
    (401, "请登录自建服务器".into())
}
fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut value = [0; N];
    SystemRandom::new()
        .fill(&mut value)
        .map_err(|_| std::io::Error::other("系统随机数不可用"))?;
    Ok(value)
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", hex::encode(random::<8>()?)));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        fs::File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// Only standalone CLI startup provisions the persistent installation token.
pub(crate) fn install(path: &str) -> Result<(ServerConfig, bool), Error> {
    let io = |e| Error::Config(format!("读取或写入安装配置失败：{e}"));
    let path = fs::canonicalize(path).map_err(io)?;
    let lock = fs::File::open(&path).map_err(io)?;
    lock.lock_shared().map_err(io)?;
    let text = fs::read_to_string(&path).map_err(io)?;
    let cfg = ServerConfig::from_toml(&text)?;
    if cfg.admin_token.is_some() {
        return Ok((cfg, false));
    }
    drop(lock);
    let file = match fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            return volume_config(cfg, &text)
        }
        Err(e) => return Err(io(e)),
    };
    if cfg
        .data_dir
        .as_ref()
        .is_some_and(|d| Path::new(d).join("admin.toml").is_file())
    {
        return volume_config(cfg, &text);
    }
    file.lock().map_err(io)?;
    let text = fs::read_to_string(&path).map_err(io)?;
    let cfg = ServerConfig::from_toml(&text)?;
    if cfg.admin_token.is_some() {
        return Ok((cfg, false));
    }
    let token = hex::encode(random::<16>().map_err(io)?);
    let text = format!("admin_token = \"{token}\"\n{text}");
    let cfg = ServerConfig::from_toml(&text)?;
    write_private(&path, text.as_bytes()).map_err(io)?;
    Ok((cfg, true))
}

// A container image may mount /etc read-only. Use its persistent state
// volume instead and never bake a shared secret into the image.
fn volume_config(cfg: ServerConfig, text: &str) -> Result<(ServerConfig, bool), Error> {
    let dir = cfg
        .data_dir
        .as_deref()
        .ok_or_else(|| Error::Config("只读配置需预先设置 admin_token 或指定 data_dir".into()))?;
    let io = |e| Error::Config(format!("读写管理员配置失败：{e}"));
    fs::create_dir_all(dir).map_err(io)?;
    let path = Path::new(dir).join("admin.toml");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .map_err(io)?;
    lock.lock().map_err(io)?;
    let first = !path.try_exists().map_err(io)?;
    if first {
        let token = hex::encode(random::<16>().map_err(io)?);
        write_private(&path, format!("admin_token = \"{token}\"\n").as_bytes()).map_err(io)?;
    }
    let line = fs::read_to_string(&path).map_err(io)?;
    let key = line
        .trim()
        .strip_prefix("admin_token = \"")
        .and_then(|v| v.strip_suffix('"'))
        .filter(|v| v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| Error::Config("admin.toml 无效，请恢复备份".into()))?;
    let mut cfg = ServerConfig::from_toml(text)?;
    cfg.admin_token = Some(key.to_owned());
    Ok((cfg, first))
}

mod devices;
/// First installation only. Credentials arrive over stdin, never in arguments or logs.
pub fn bootstrap(path: &str, create: bool, input: impl std::io::BufRead) -> Result<bool, Error> {
    let fail = || Error::Config("无法初始化自建账号，请检查 data_dir、目录权限及账号格式".into());
    let cfg = ServerConfig::from_toml(&fs::read_to_string(path).map_err(|_| fail())?)?;
    let dir = cfg.data_dir.as_deref().ok_or_else(fail)?;
    fs::create_dir_all(dir).map_err(|_| fail())?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(Path::new(dir).join("bootstrap.lock"))
        .map_err(|_| fail())?;
    lock.lock().map_err(|_| fail())?;
    let db = Local::load(dir)?;
    if !db.state().users.is_null() {
        return Ok(true);
    }
    if !create {
        return Ok(false);
    }
    let mut lines = input.lines();
    let mut read = || lines.next().and_then(Result::ok).ok_or_else(fail);
    let name = read()?;
    let password = read()?;
    db.manage(&json!({"action":"add","username":name,"password":password}).to_string())
        .map_err(|_| {
            Error::Config("请输入 1–40 字符的账号和至少 10 字符、至多 256 字节的密码".into())
        })?;
    Ok(true)
}

struct Login {
    name: String,
    expiry: Instant,
    membership: String,
}
struct State {
    presence: BTreeMap<String, devices::Presence>,
    book_versions: BTreeMap<String, String>,
    users: Value,
    sessions: BTreeMap<String, Login>,
    limit: (Instant, u32),
}
impl State {
    fn user(&self, token: &str) -> Option<&str> {
        self.sessions
            .get(token)
            .filter(|login| login.expiry > Instant::now())
            .map(|login| login.name.as_str())
    }
}
pub(crate) struct Local {
    file: PathBuf,
    state: Mutex<State>,
}
impl std::fmt::Debug for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Local")
    }
}
fn password_hash(password: &str, salt: &[u8]) -> Option<[u8; 32]> {
    let mut hash = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(600_000)?,
        salt,
        password.as_bytes(),
        &mut hash,
    );
    Some(hash)
}
fn valid_host_record(record: &str) -> bool {
    if record == "temporary" {
        return true;
    }
    let Some((mode, password)) = record.split_once('\n') else {
        return false;
    };
    matches!(mode, "security" | "both")
        && (10..=128).contains(&password.chars().count())
        && peerdesk_core::auth::persistent_password(password)
}
fn field<'a>(v: &'a Value, k: &str) -> Result<&'a str, (u16, String)> {
    v.get(k).and_then(Value::as_str).ok_or_else(invalid)
}
fn credentials(input: &Value) -> Result<(&str, &str), (u16, String)> {
    let name = field(input, "username")?;
    let pass = field(input, "password")?;
    if !(1..=40).contains(&name.chars().count())
        || name.trim() != name
        || name.chars().any(char::is_control)
        || pass.len() > 256
    {
        return Err(invalid());
    }
    Ok((name, pass))
}
impl Local {
    pub(crate) fn load(dir: &str) -> Result<Self, Error> {
        let file = Path::new(dir).join("local-users.json");
        let users = match fs::read(&file) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| Error::Config("自建账号文件损坏".into()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(e) => {
                return Err(Error::Config(format!(
                    "启动信令服务失败，读取自建账号失败：{e}"
                )))
            }
        };
        Ok(Self {
            file,
            state: Mutex::new(State {
                users,
                sessions: BTreeMap::new(),
                presence: BTreeMap::new(),
                book_versions: BTreeMap::new(),
                limit: (Instant::now(), 0),
            }),
        })
    }
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    // A membership only selects relay policy. It never replaces a login, and
    // plan_relay still verifies the membership with the cluster billing key.
    pub(crate) fn relay_membership(&self, token: &str) -> Option<String> {
        let state = self.state();
        state.user(token)?;
        Some(state.sessions.get(token)?.membership.clone())
    }
    #[cfg(test)]
    fn allowed(&self, token: &str) -> bool {
        let state = self.state();
        state.user(token).is_some()
    }
    fn save(&self, next: &Value) -> Result<(), (u16, String)> {
        write_private(&self.file, next.to_string().as_bytes()).map_err(|_| unavailable())
    }
    pub(crate) fn manage(&self, body: &str) -> Reply {
        let input: Value = serde_json::from_str(body).map_err(|_| invalid())?;
        let (name, pass) = credentials(&input)?;
        let action = field(&input, "action")?;
        let value = if action == "remove" {
            None
        } else {
            if pass.chars().count() < 10 || !matches!(action, "add" | "reset") {
                return Err(invalid());
            }
            let salt = random::<32>().map_err(|_| unavailable())?;
            let hash = password_hash(pass, &salt).ok_or_else(unavailable)?;
            Some(json!({"hash":hex::encode(hash),"salt":hex::encode(salt),"vault":{},"book":{}}))
        };
        let mut state = self.state();
        let mut next = state.users.clone();
        if (next.get(name).is_some()) == (action == "add") {
            return Err((409, "账号已存在或尚未创建".into()));
        }
        // An uninitialized installation must also reject anonymous access.
        // Never turn an empty (but initialized) account map back into null.
        if next.is_null() {
            next = json!({});
        }
        let users = next.as_object_mut().ok_or_else(unavailable)?;
        if let Some(mut value) = value {
            if action == "reset" {
                let vault = users
                    .get(name)
                    .and_then(|u| u.get("vault"))
                    .filter(|v| v.is_object())
                    .ok_or_else(unavailable)?;
                *value.get_mut("vault").ok_or_else(unavailable)? = vault.clone();
                *value.get_mut("book").ok_or_else(unavailable)? = users
                    .get(name)
                    .and_then(|u| u.get("book"))
                    .cloned()
                    .unwrap_or_else(|| json!({}));
            }
            users.insert(name.to_owned(), value);
        } else {
            users.remove(name);
        }
        self.save(&next)?;
        state.users = next;
        state.book_versions.remove(name);
        state.sessions.retain(|_, login| login.name != name);
        state.prune_presence();
        Ok(json!({"ok":true}).to_string())
    }
    pub(crate) fn login(&self, body: &str) -> Reply {
        let input: Value = serde_json::from_str(body).map_err(|_| invalid())?;
        let (name, pass) = credentials(&input)?;
        // 只接受本地账号和可选的本集群中继凭证。拒绝混入短信、后台或刷新凭据。
        let fields = input.as_object().ok_or_else(invalid)?;
        if fields
            .keys()
            .any(|field| !matches!(field.as_str(), "username" | "password" | "membership"))
        {
            return Err(invalid());
        }
        let saved = {
            let mut s = self.state();
            if s.limit.0.elapsed() >= Duration::from_secs(60) {
                s.limit = (Instant::now(), 0);
            }
            if s.limit.1 >= 30 {
                return Err((429, "登录频繁，请稍后再试".into()));
            }
            s.limit.1 += 1;
            let user = s.users.get(name);
            let read = |key: &str| user.and_then(|u| u.get(key)).cloned().unwrap_or_default();
            (read("salt"), read("hash"))
        };
        let decode = |v: &Value| hex::decode(v.as_str().unwrap_or_default()).unwrap_or_default();
        let hash = decode(&saved.1);
        let check = pbkdf2::verify(
            pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(600_000).ok_or_else(unavailable)?,
            &decode(&saved.0),
            pass.as_bytes(),
            if hash.is_empty() { &[0; 32] } else { &hash },
        );
        let mut s = self.state();
        if check.is_err()
            || hash.len() != 32
            || s.users.get(name).and_then(|u| u.get("hash")) != Some(&saved.1)
        {
            return Err(unauthorized());
        }
        let token = format!(
            "s1.{}",
            hex::encode(random::<32>().map_err(|_| unavailable())?)
        );
        let now = Instant::now();
        s.sessions.retain(|_, login| login.expiry > now);
        s.prune_presence();
        s.sessions.insert(
            token.clone(),
            Login {
                name: name.to_owned(),
                expiry: now + Duration::from_secs(86400),
                membership: input
                    .get("membership")
                    .and_then(Value::as_str)
                    .filter(|m| m.len() <= 256)
                    .unwrap_or_default()
                    .to_owned(),
            },
        );
        Ok(json!({"token":token,"expires_in":86400}).to_string())
    }
    fn seed(&self, state: &State) -> Result<[u8; 64], (u16, String)> {
        let path = self.file.with_file_name("vault.seed");
        if !path.try_exists().map_err(|_| unavailable())? {
            if state.users.as_object().is_some_and(|o| {
                o.values().any(|u| {
                    u.get("vault")
                        .and_then(Value::as_object)
                        .is_some_and(|v| !v.is_empty())
                })
            }) {
                return Err(unavailable());
            }
            write_private(&path, &random::<64>().map_err(|_| unavailable())?)
                .map_err(|_| unavailable())?;
        }
        fs::read(path)
            .map_err(|_| unavailable())?
            .try_into()
            .map_err(|_| unavailable())
    }
    // 独立于“记住对端密码”的 9 位设备码。请求中的设备标识不写入路径或数据文件。
    fn host_access(&self, state: &mut State, user: &str, body: &Value) -> Reply {
        let host = field(body, "host")?;
        if host.len() != 64
            || !host
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || host.bytes().all(|b| b == b'0')
            || body
                .as_object()
                .is_none_or(|o| o.keys().any(|k| k != "host" && k != "record"))
        {
            return Err(invalid());
        }
        let slot = format!(
            "host:{}",
            hex::encode(ring::digest::digest(&ring::digest::SHA256, host.as_bytes()))
        );
        let aad = json!(["self-hosted/host-access/v1", user, slot]).to_string();
        let mut next = state.users.clone();
        let vault = next
            .get_mut(user)
            .and_then(|u| u.get_mut("vault"))
            .and_then(Value::as_object_mut)
            .ok_or_else(unavailable)?;
        if body.get("record").is_some() {
            let record = field(body, "record")?;
            if !valid_host_record(record) {
                return Err(invalid());
            }
            let sealed = vault::seal(&self.seed(state)?, aad.as_bytes(), record.as_bytes())
                .ok_or_else(unavailable)?;
            vault.insert(slot, json!(hex::encode(sealed)));
            self.save(&next)?;
            state.users = next;
            return Ok(json!({"ok":true}).to_string());
        }
        let Some(saved) = vault.get(&slot) else {
            return Ok(json!({"record":null}).to_string());
        };
        let sealed =
            hex::decode(saved.as_str().ok_or_else(unavailable)?).map_err(|_| unavailable())?;
        let record = vault::open(&self.seed(state)?, aad.as_bytes(), &sealed)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(unavailable)?;
        Ok(json!({"record":record}).to_string())
    }
    pub(crate) fn password(&self, req: &Request, code: &str) -> Reply {
        if code.len() != 9 || !code.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let mut s = self.state();
        let name = s
            .user(req.token.as_deref().unwrap_or_default())
            .ok_or_else(unauthorized)?
            .to_owned();
        let context = |pin: &str| json!(["self-hosted", name, code, pin]).to_string();
        let mut next = s.users.clone();
        let records = next
            .get_mut(&name)
            .and_then(|u| u.get_mut("vault"))
            .and_then(Value::as_object_mut)
            .ok_or_else(unavailable)?;
        match req.method.as_str() {
            "PUT" => {
                let data: Value = serde_json::from_str(&req.body).map_err(|_| invalid())?;
                let pin = field(&data, "fingerprint")?;
                let pass = field(&data, "password")?;
                if pin.len() != 64
                    || !pin.bytes().all(|b| b.is_ascii_hexdigit())
                    || pin.bytes().all(|b| b == b'0')
                    || !peerdesk_core::auth::persistent_password(pass)
                {
                    return Err(invalid());
                }
                let c = vault::seal(&self.seed(&s)?, context(pin).as_bytes(), pass.as_bytes())
                    .ok_or_else(unavailable)?;
                records.insert(code.to_owned(), json!({"pin":pin,"box":hex::encode(c)}));
            }
            "GET" => {
                let saved = records
                    .get(code)
                    .ok_or_else(|| (404, "没有已保存密码".into()))?;
                let pin = field(saved, "pin")?;
                let c = hex::decode(field(saved, "box")?).map_err(|_| unavailable())?;
                let pass = vault::open(&self.seed(&s)?, context(pin).as_bytes(), &c)
                    .ok_or_else(unavailable)?;
                return Ok(json!({"fingerprint":pin,"password":String::from_utf8(pass).map_err(|_|unavailable())?}).to_string());
            }
            "DELETE" => {
                records.remove(code);
            }
            _ => return Err((405, "不支持的操作".into())),
        }
        self.save(&next)?;
        s.users = next;
        Ok(json!({"ok":true}).to_string())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    #[test]
    fn install_once_and_persist_only_sealed_records() {
        let path = std::env::temp_dir().join(hex::encode(random::<16>().unwrap()));
        fs::create_dir_all(&path).unwrap();
        let cfg = path.join("node.toml");
        fs::write(&cfg,"node_id=1\nregion='test'\nhttp_listen='127.0.0.1:0'\ncluster_listen='127.0.0.1:1'\nadvertise='127.0.0.1:1'\npeers=[]\n").unwrap();
        let (a, created) = install(cfg.to_str().unwrap()).unwrap();
        let (b, again) = install(cfg.to_str().unwrap()).unwrap();
        assert!(created && !again);
        assert_eq!(a.admin_token, b.admin_token);
        let source = fs::read_to_string(&cfg).unwrap();
        let mut installed = a.clone();
        installed.data_dir = Some(path.display().to_string());
        let (first, created) = volume_config(installed.clone(), &source).unwrap();
        let (second, again) = volume_config(installed, &source).unwrap();
        assert!(created && !again);
        assert_eq!(first.admin_token, second.admin_token);
        let db = Local::load(path.to_str().unwrap()).unwrap();
        assert!(!db.allowed(""));
        let mut user = json!({"username":"test","password":"not a real pass","action":"add"});
        db.manage(&user.to_string()).unwrap();
        assert!(!db.allowed(""));
        for extra in ["phone", "challenge", "code", "refresh", "action"] {
            let mut mixed = json!({"username":"test","password":"not a real pass"});
            mixed[extra] = json!("synthetic");
            assert!(matches!(db.login(&mixed.to_string()), Err((400, _))));
        }
        let credentials = json!({"username":user["username"],"password":user["password"]});
        let login = || {
            serde_json::from_str::<Value>(&db.login(&credentials.to_string()).unwrap())
                .unwrap()
                .get("token")
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned()
        };
        let mut req = Request {
            method: "PUT".into(),
            path: String::new(),
            query: String::new(),
            token: Some(login()),
            body: json!({"password":"synthetic-remote","fingerprint":"af".repeat(32)}).to_string(),
        };
        let other = login();
        let slot = "be".repeat(32);
        let mut host = Request {
            method: "POST".into(),
            path: "/api/device/host-access".into(),
            query: String::new(),
            token: req.token.clone(),
            body: json!({"host":slot}).to_string(),
        };
        let read = |db: &Local, r: &Request| {
            serde_json::from_str::<Value>(&db.devices(r).unwrap()).unwrap()
        };
        assert_eq!(read(&db, &host), json!({"record":null}));
        for bad in [
            json!({"host":"00".repeat(32)}),
            json!({"host":slot,"record":"security\nshort"}),
            json!({"host":slot,"record":"temporary\n12345678"}),
            json!({"host":slot,"record":"security\nABCDEFGH23"}),
        ] {
            host.body = bad.to_string();
            assert_eq!(db.devices(&host).unwrap_err().0, 400);
        }
        for record in [
            "both\nnew-long-synthetic",
            "temporary",
            "security\nnew-long-synthetic",
        ] {
            host.body = json!({"host":slot,"record":record}).to_string();
            assert_eq!(read(&db, &host), json!({"ok":true}));
            host.body = json!({"host":slot}).to_string();
            host.token = Some(other.clone());
            assert_eq!(read(&db, &host), json!({"record":record}));
            let stored = fs::read_to_string(&db.file).unwrap();
            assert!(
                !stored.contains(record)
                    && !stored.contains("new-long-synthetic")
                    && !stored.contains(&slot)
            );
            host.body = json!({"host":"cd".repeat(32)}).to_string();
            assert_eq!(read(&db, &host), json!({"record":null}));
        }
        assert!(db.allowed(req.token.as_ref().unwrap()) && db.allowed(&other));
        db.password(&req, "123456789").unwrap();
        assert!(!fs::read_to_string(&db.file)
            .unwrap()
            .contains("synthetic-remote"));
        req.method = "GET".into();
        req.token = Some(other.clone());
        assert!(db
            .password(&req, "123456789")
            .unwrap()
            .contains("synthetic-remote"));
        *user.get_mut("action").unwrap() = json!("reset");
        db.manage(&user.to_string()).unwrap();
        assert!(!db.allowed(&other));
        req.token = Some(login());
        assert!(db
            .password(&req, "123456789")
            .unwrap()
            .contains("synthetic-remote"));
        req.method = "DELETE".into();
        db.password(&req, "123456789").unwrap();
        req.method = "GET".into();
        assert_eq!(db.password(&req, "123456789").unwrap_err().0, 404);
        *user.get_mut("action").unwrap() = json!("remove");
        db.manage(&user.to_string()).unwrap();
        assert!(!db.allowed(&other));
        assert!(!Local::load(path.to_str().unwrap()).unwrap().allowed(""));
        fs::remove_dir_all(path).unwrap();
    }
}
