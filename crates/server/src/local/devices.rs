//! The device book is durable. Presence and control grants are scoped to live sessions.
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

const SLOT: u64 = 120;
pub(super) struct Presence {
    name: String,
    platform: String,
    code: String,
    fingerprint: Option<String>,
    last_seen: u64,
    reported: Instant,
}
impl State {
    pub(super) fn prune_presence(&mut self) {
        self.presence.retain(|token, p| {
            self.sessions.contains_key(token) && p.reported.elapsed().as_secs() < 150
        });
    }
}
fn code_ok(code: &str) -> bool {
    code.len() == 9 && code.bytes().all(|c| c.is_ascii_digit())
}
fn label(v: &str) -> bool {
    (1..=40).contains(&v.chars().count()) && v.trim() == v && !v.chars().any(char::is_control)
}
// Session tokens are independent 256-bit secrets. Bind a grant to this host key,
// registration and time slot. The viewer never receives the host's bearer token.
fn ticket(token: &str, code: &str, pin: &str, slot: u64) -> String {
    use ring::hmac;
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    let tag = hmac::sign(
        &key,
        format!("peerdesk-local-peer-v1:{code}:{pin}:{slot}").as_bytes(),
    );
    format!("p{}.{}", slot % 2, hex::encode(tag.as_ref()))
}
impl State {
    fn contacts(&self, user: &str) -> Vec<&Value> {
        self.users
            .get(user)
            .and_then(|u| u.get("book"))
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|m| m.values())
            .collect()
    }
}

impl Local {
    pub(crate) fn devices(&self, req: &Request) -> Reply {
        let token = req.token.as_deref().ok_or_else(unauthorized)?;
        let mut state = self.state();
        let user = state.user(token).ok_or_else(unauthorized)?.to_owned();
        let owner = |t: &str| t != token && state.user(t) == Some(&user);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| unavailable())?
            .as_secs();
        let body = || serde_json::from_str::<Value>(&req.body).map_err(|_| invalid());
        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/api/device/host-access") => self.host_access(&mut state, &user, &body()?),
            ("POST", "/api/logout") => {
                state.presence.remove(token);
                state.sessions.remove(token);
                Ok(json!({"ok":true}).to_string())
            }
            ("POST", "/api/device/peers/access") => {
                let data = body()?;
                let code = field(&data, "code")?;
                if !code_ok(code) {
                    return Err(invalid());
                }
                let mut matches = state.presence.iter().filter(|(t, p)| {
                    owner(t)
                        && p.code == code
                        && p.fingerprint.is_some()
                        && p.reported.elapsed().as_secs() < 100
                });
                let missing = || (404, "设备不在线或无法确认身份".to_owned());
                let (session, host) = matches.next().ok_or_else(missing)?;
                if matches.next().is_some() {
                    return Err(missing());
                }
                let pin = host.fingerprint.as_deref().ok_or_else(missing)?;
                Ok(
                    json!({"ticket":ticket(session,code,pin,(now+10)/SLOT),"fingerprint":pin})
                        .to_string(),
                )
            }
            ("GET" | "PUT", "/api/device/peers") => {
                let mut result = serde_json::Map::new();
                if req.method == "PUT" {
                    let data = body()?;
                    let name = field(&data, "name")?;
                    let code = field(&data, "code")?;
                    let platform = data
                        .get("platform")
                        .and_then(Value::as_str)
                        .unwrap_or("PeerDesk");
                    if !label(name) || !label(platform) || (!code.is_empty() && !code_ok(code)) {
                        return Err(invalid());
                    }
                    let fingerprint = if data.get("fingerprint").is_some() {
                        let pin = field(&data, "fingerprint")?;
                        if code.is_empty()
                            || pin.len() != 64
                            || !pin
                                .bytes()
                                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                            || pin.bytes().all(|c| c == b'0')
                        {
                            return Err(invalid());
                        }
                        let slot = now / SLOT;
                        let tickets = [slot, slot + 1].map(|n| ticket(token, code, pin, n));
                        result.insert(
                            "host".into(),
                            json!({
                                "tickets":tickets, "remaining":SLOT-now%SLOT
                            }),
                        );
                        Some(pin.to_owned())
                    } else {
                        None
                    };
                    state.prune_presence();
                    state.presence.insert(
                        token.to_owned(),
                        Presence {
                            name: name.to_owned(),
                            platform: platform.to_owned(),
                            code: code.to_owned(),
                            fingerprint,
                            last_seen: now,
                            reported: Instant::now(),
                        },
                    );
                }
                let mut visible: Vec<_> = state
                    .presence
                    .iter()
                    .filter(|(t, p)| {
                        t.as_str() != token
                            && state.user(t) == Some(&user)
                            && p.reported.elapsed().as_secs() < 150
                    })
                    .map(|(_, p)| p)
                    .collect();
                visible.sort_by_key(|p| std::cmp::Reverse(p.reported));
                let mut seen = std::collections::HashSet::new();
                if let Some(own) = state.presence.get(token) {
                    seen.insert(own.code.as_str());
                }
                let devices: Vec<_> = visible.into_iter().filter(|p|code_ok(&p.code)&&seen.insert(p.code.as_str())).take(128).map(|p| {
                    json!({"name":p.name,"platform":p.platform,"code":p.code,"last_seen":p.last_seen})
                }).collect();
                result.insert("devices".into(), json!(devices));
                // 仅在内容改变后计算一次。设备心跳和临时授权不参与版本。
                let version = state.book_versions.get(&user).cloned().unwrap_or_else(|| {
                    let version = hex::encode(ring::digest::digest(
                        &ring::digest::SHA256,
                        json!([user, state.contacts(&user)]).to_string().as_bytes(),
                    ));
                    state.book_versions.insert(user.clone(), version.clone());
                    version
                });
                if crate::http::query_param(&req.query, "book_version") != Some(&version) {
                    result.insert("book".into(), json!(state.contacts(&user)));
                }
                result.insert("book_version".into(), Value::String(version));
                Ok(Value::Object(result).to_string())
            }
            ("GET", "/api/device/book") => Ok(json!({"devices":state.contacts(&user)}).to_string()),
            ("PUT" | "DELETE", path) if path.starts_with("/api/device/book/") => {
                let code = path.strip_prefix("/api/device/book/").ok_or_else(invalid)?;
                if !code_ok(code) {
                    return Err(invalid());
                }
                let mut next = state.users.clone();
                let account = next
                    .get_mut(&user)
                    .and_then(Value::as_object_mut)
                    .ok_or_else(unavailable)?;
                let book = account
                    .entry("book")
                    .or_insert_with(|| json!({}))
                    .as_object_mut()
                    .ok_or_else(unavailable)?;
                if req.method == "DELETE" {
                    book.remove(code);
                } else {
                    let data = body()?;
                    if data.as_object().is_none_or(|o| {
                        o.keys()
                            .any(|k| !matches!(k.as_str(), "group" | "name" | "favorite"))
                    }) {
                        return Err(invalid());
                    }
                    let name = field(&data, "name")?;
                    let favorite = data
                        .get("favorite")
                        .and_then(Value::as_bool)
                        .ok_or_else(invalid)?;
                    if book.len() >= peerdesk_net::MAX_BOOK_DEVICES && !book.contains_key(code) {
                        return Err((409, "已达 5000 台设备上限，请先移除一台设备。".into()));
                    }
                    if !label(name) {
                        return Err(invalid());
                    }
                    let mut record = json!({"code":code,"name":name,"favorite":favorite});
                    if let Some(group) = data.get("group").or_else(|| book.get(code)?.get("group"))
                    {
                        let path = group.as_array().ok_or_else(invalid)?;
                        if path.len() > 4 || path.iter().any(|v| !v.as_str().is_some_and(label)) {
                            return Err(invalid());
                        }
                        if !path.is_empty() {
                            record
                                .as_object_mut()
                                .ok_or_else(unavailable)?
                                .insert("group".into(), group.clone());
                        }
                    }
                    book.insert(code.into(), record);
                }
                self.save(&next)?;
                state.users = next;
                state.book_versions.remove(&user);
                Ok(json!({"ok":true}).to_string())
            }
            _ => Err((405, "不支持的操作".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    #[test]
    fn full_directory_fits_one_account_response() {
        let dir = std::env::temp_dir().join(hex::encode(random::<16>().unwrap()));
        let db = Local::load(dir.to_str().unwrap()).unwrap();
        let name = "😀".repeat(40);
        let mut state = db.state();
        let mut book = json!({});
        for i in 0..5000 {
            let code = format!("{i:09}");
            book[&code] =
                json!({"code":code,"name":name,"favorite":false,"group":[name,name,name,name]});
        }
        state.users = json!({"alex":{"book":book}});
        let now = Instant::now();
        // 请求方之外多放一台，验证输出仍限制为最新的 128 条。
        for i in 0..130 {
            state.sessions.insert(
                i.to_string(),
                Login {
                    name: "alex".to_owned(),
                    expiry: now + Duration::from_secs(30),
                    membership: String::new(),
                },
            );
            state.presence.insert(
                i.to_string(),
                Presence {
                    name: name.clone(),
                    platform: name.clone(),
                    code: format!("{i:09}"),
                    fingerprint: None,
                    last_seen: u64::MAX,
                    reported: now,
                },
            );
        }
        drop(state);
        let response = db
            .devices(&Request {
                token: Some("0".into()),
                method: "PUT".into(),
                path: "/api/device/peers".into(),
                query: String::new(),
                body: json!({"name":name,"code":"000000000","fingerprint":"ad".repeat(32)})
                    .to_string(),
            })
            .unwrap();
        let snapshot: Value = serde_json::from_str(&response).unwrap();
        assert_eq!(snapshot["devices"].as_array().unwrap().len(), 128);
        assert_eq!(snapshot["book"].as_array().unwrap().len(), 5000);
        assert!(snapshot.get("host").is_some());
        eprintln!("full directory bytes: {}", response.len());
        assert!(response.len() > 4 * 1024 * 1024);
        let over = db.devices(&Request {
            token: Some("0".into()),
            method: "PUT".into(),
            path: "/api/device/book/999999999".into(),
            query: String::new(),
            body: json!({"name":"Office","favorite":false}).to_string(),
        });
        assert_eq!(over.unwrap_err().0, 409);
        assert!(response.len() < peerdesk_net::MAX_DIRECTORY_BYTES);
    }

    #[test]
    fn same_account_only_and_signout_is_scoped_to_one_session() {
        let dir = std::env::temp_dir().join(hex::encode(random::<16>().unwrap()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("node.toml");
        fs::write(&path,format!("node_id=1\nregion='test'\nhttp_listen='127.0.0.1:0'\ncluster_listen='127.0.0.1:1'\nadvertise='127.0.0.1:1'\npeers=[]\ndata_dir='{}'\n",dir.display())).unwrap();
        let config = path.to_str().unwrap();
        assert!(!bootstrap(config, false, &b""[..]).unwrap());
        assert!(bootstrap(config, true, &b"alex\nnot a real pass\n"[..]).unwrap());
        assert!(bootstrap(config, true, &b"ignored\nnot a real pass\n"[..]).unwrap());
        let db = Local::load(dir.to_str().unwrap()).unwrap();
        let login = || {
            serde_json::from_str::<Value>(
                &db.login(&json!({"username":"alex","password":"not a real pass"}).to_string())
                    .unwrap(),
            )
            .unwrap()["token"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let pc = login();
        let phone = login();
        db.state().sessions.insert(
            "other".to_owned(),
            Login {
                name: "bob".to_owned(),
                expiry: Instant::now() + Duration::from_secs(30),
                membership: String::new(),
            },
        );
        let request = |t: &str, m: &str, path: &str, value: Value| {
            let (path, query) = path.split_once('?').unwrap_or((path, ""));
            db.devices(&Request {
                token: Some(t.into()),
                method: m.into(),
                path: format!("/api/{path}"),
                query: query.to_owned(),
                body: value.to_string(),
            })
            .map(|s| serde_json::from_str::<Value>(&s).unwrap())
        };
        let pin = "ad".repeat(32);
        let report =
            json!({"name":"Desktop","code":"123456789","fingerprint":pin,"platform":"macOS"});
        let host = request(&pc, "PUT", "device/peers", report.clone()).unwrap();
        let list =
            |t: &str| request(t, "GET", "device/peers", Value::Null).map(|v| v["devices"].clone());
        let access = |t: &str| {
            request(
                t,
                "POST",
                "device/peers/access",
                json!({"code":"123456789"}),
            )
        };
        assert_eq!(list(&phone).unwrap()[0]["name"], "Desktop");
        assert_eq!(list(&pc).unwrap(), json!([]));
        assert_eq!(list("other").unwrap(), json!([]));
        assert_eq!(access("other").unwrap_err().0, 404);
        let grant = access(&phone).unwrap();
        assert_eq!(grant["fingerprint"], pin);
        assert!(host["host"]["tickets"]
            .as_array()
            .unwrap()
            .contains(&grant["ticket"]));
        let duplicate = login();
        request(&duplicate, "PUT", "device/peers", report).unwrap();
        assert_eq!(list(&phone).unwrap().as_array().unwrap().len(), 1);
        assert_eq!(list(&pc).unwrap(), json!([]));
        assert_eq!(access(&phone).unwrap_err().0, 404);
        request(&duplicate, "POST", "logout", json!({})).unwrap();
        request(
            &pc,
            "PUT",
            "device/book/123456789",
            json!({"name":"My desk","favorite":true,"group":["Office","Mac"]}),
        )
        .unwrap();
        assert_eq!(
            request("other", "GET", "device/book", Value::Null).unwrap()["devices"],
            json!([])
        );
        let snapshot = request(&phone, "GET", "device/peers", Value::Null).unwrap();
        assert_eq!(snapshot["book"][0]["name"], "My desk");
        assert_eq!(snapshot["book"][0]["group"], json!(["Office", "Mac"]));
        assert_eq!(
            request("other", "GET", "device/peers", Value::Null).unwrap()["book"],
            json!([])
        );
        for extra in [
            json!({"name":"test","favorite":true,"history":[]}),
            json!({"name":"test","favorite":true,"group":[""]}),
            json!({"name":"test","favorite":true,"group":["a","b","c","d","e"]}),
        ] {
            assert_eq!(
                request(&pc, "PUT", "device/book/123456789", extra)
                    .unwrap_err()
                    .0,
                400
            );
        }
        let version = snapshot["book_version"].as_str().unwrap();
        assert_eq!(version.len(), 64);
        let cached = format!("device/peers?book_version={version}");
        let unchanged = request(&phone, "GET", &cached, Value::Null).unwrap();
        assert_eq!(unchanged["devices"], snapshot["devices"]);
        assert!(unchanged.get("book").is_none());
        let reported = request(
            &pc,
            "PUT",
            &cached,
            json!({"name":"Desk","code":"123456789","fingerprint":pin}),
        )
        .unwrap();
        assert_eq!(reported["book_version"], version);
        assert!(reported.get("book").is_none() && reported.get("host").is_some());
        request(&pc, "DELETE", "device/book/123456789", Value::Null).unwrap();
        let cleared = request(&phone, "GET", &cached, Value::Null).unwrap();
        assert_ne!(cleared["book_version"], version);
        assert_eq!(cleared["book"], json!([]));
        request(
            &pc,
            "PUT",
            "device/book/123456789",
            json!({"name":"My desk","favorite":false}),
        )
        .unwrap();
        let changed = request(&phone, "GET", &cached, Value::Null).unwrap();
        assert_eq!(changed["book"][0]["favorite"], false);
        request(&pc, "POST", "logout", json!({})).unwrap();
        assert_eq!(list(&pc).unwrap_err().0, 401);
        assert_eq!(list(&phone).unwrap(), json!([]));
        assert_eq!(access(&phone).unwrap_err().0, 404);
        assert_eq!(
            request(&phone, "GET", "device/book", Value::Null).unwrap()["devices"][0]["name"],
            "My desk"
        );
        assert!(db.allowed(&phone) && !db.allowed(&pc));
        db.manage(
            &json!({"action":"reset","username":"alex","password":"replacement pass"}).to_string(),
        )
        .unwrap();
        assert!(!db.allowed(&phone));
        assert_eq!(
            Local::load(dir.to_str().unwrap()).unwrap().state().users["alex"]["book"]["123456789"]
                ["name"],
            "My desk"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
