//! HTTPS for desktop and native account clients. Uses the public WebPKI store,
//! never the certificate verifier used for device-to-device QUIC.
pub mod sms;
use reqwest::{blocking::Client, header, Method, Url};
use std::{
    io::Read,
    sync::{Arc, OnceLock},
    time::Duration,
};

/// 读取账号响应。超过上限时只多读取一个字节，返回 None，避免解析被截断的列表。
pub fn read_account_body(response: impl Read, path: &str) -> std::io::Result<Option<Vec<u8>>> {
    let max = match path {
        "/api/v1/device/peers"
        | "/api/device/peers"
        | "/api/v1/device/book"
        | "/api/device/book" => crate::MAX_DIRECTORY_BYTES,
        _ => crate::MAX_ACCOUNT_RESPONSE_BYTES,
    };
    let mut data = Vec::new();
    response.take(max as u64 + 1).read_to_end(&mut data)?;
    Ok((data.len() <= max).then_some(data))
}

fn config(roots: rustls::RootCertStore) -> Option<rustls::ClientConfig> {
    let mut tls =
        rustls::ClientConfig::builder_with_provider(Arc::new(crate::tls::hybrid_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .ok()?
            .with_root_certificates(roots)
            .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Some(tls)
}

/// Blocking client for the account worker. No redirects, ambient proxies or
/// automatic replays of one-time login and refresh requests.
pub fn client() -> Option<Client> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    client_with_roots(roots)
}

fn client_with_roots(roots: rustls::RootCertStore) -> Option<Client> {
    Client::builder()
        .use_preconfigured_tls(config(roots)?)
        .https_only(true)
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(12))
        .build()
        .ok()
}

// 仅设备列表允许携带通讯录版本，其他账号接口继续禁止查询参数。
fn valid_query(method: &str, target: &Url) -> bool {
    target.query().is_none_or(|query| {
        matches!(method, "GET" | "PUT")
            && matches!(target.path(), "/api/v1/device/peers" | "/api/device/peers")
            && query.strip_prefix("book_version=").is_some_and(|v| {
                v.len() == 64
                    && v.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            })
    })
}

fn official(method: &str, url: &str) -> Option<(Method, Url)> {
    if !url.starts_with("https://api.peerdesk.cn/api/v1/") {
        return None;
    }
    let target = Url::parse(url).ok()?;
    let path = target.path().strip_prefix("/api/v1/")?;
    if target.as_str() != url || !valid_query(method, &target) || target.fragment().is_some() {
        return None;
    }
    let allowed = match (method, path) {
        ("GET", "auth/methods" | "device/me" | "device/book" | "device/peers")
        | ("PUT", "device/peers")
        | ("POST", "device/peers/access" | "device/host-access")
        | (
            "POST",
            "auth/sms/send"
            | "auth/device/sms"
            | "auth/device/exchange"
            | "auth/device/refresh"
            | "auth/device/logout",
        ) => true,
        ("GET" | "PUT" | "DELETE", _) => path
            .strip_prefix("device/passwords/")
            .or_else(|| path.strip_prefix("device/book/"))
            .is_some_and(valid_code),
        _ => false,
    };
    if !allowed {
        return None;
    }
    Some((Method::from_bytes(method.as_bytes()).ok()?, target))
}

/// Native account API. Call from a blocking worker, outside a Tokio runtime.
/// Non-success HTTP status codes are returned to the caller for auth handling.
pub fn account_request(
    method: &str,
    url: &str,
    bearer: Option<&str>,
    body: Option<&[u8]>,
) -> Option<(u16, Vec<u8>)> {
    if bearer.is_some_and(|s| s.starts_with("s1."))
        || (url == sms::URL && (bearer.is_some() || body.is_none()))
    {
        return None;
    }
    send(official(method, url)?, bearer, body)
}

/// Self-hosted accounts have a separate origin and a distinct session token format.
pub fn custom_account_request(
    method: &str,
    url: &str,
    bearer: Option<&str>,
    body: Option<&[u8]>,
) -> Option<(u16, Vec<u8>)> {
    send(custom(method, url, bearer)?, bearer, body)
}

fn custom(method: &str, url: &str, bearer: Option<&str>) -> Option<(Method, Url)> {
    let target = Url::parse(url).ok()?;
    let host = target.host_str()?.trim_end_matches('.');
    if target.scheme() != "https"
        || host.is_empty()
        || host == "peerdesk.cn"
        || host.ends_with(".peerdesk.cn")
        || !target.username().is_empty()
        || target.password().is_some()
        || !valid_query(method, &target)
        || target.fragment().is_some()
    {
        return None;
    }
    match (method, target.path(), bearer) {
        ("POST", "/api/login", None) => {}
        (_, path, Some(token))
            if (matches!(
                (method, path),
                ("GET" | "PUT", "/api/device/peers")
                    | ("GET", "/api/device/book")
                    | (
                        "POST",
                        "/api/device/peers/access" | "/api/device/host-access" | "/api/logout"
                    )
            ) || (matches!(method, "GET" | "PUT" | "DELETE")
                && path.strip_prefix("/api/passwords/").is_some_and(valid_code))
                || (matches!(method, "PUT" | "DELETE")
                    && path
                        .strip_prefix("/api/device/book/")
                        .is_some_and(valid_code)))
                && token
                    .strip_prefix("s1.")
                    .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())) => {
        }
        _ => return None,
    }
    Some((Method::from_bytes(method.as_bytes()).ok()?, target))
}

fn valid_code(code: &str) -> bool {
    code.len() == 9 && code.bytes().all(|b| b.is_ascii_digit())
}

/// 用账号服务器应答的时间量本机时钟差（见 [`crate::connlog::server_date`]）。
pub fn note_date(headers: &header::HeaderMap, took: Duration) {
    let date = headers.get(header::DATE).and_then(|v| v.to_str().ok());
    crate::connlog::server_date(date, took);
}

fn send(route: (Method, Url), bearer: Option<&str>, body: Option<&[u8]>) -> Option<(u16, Vec<u8>)> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    send_with(CLIENT.get_or_init(client).as_ref()?, route, bearer, body)
}

fn send_with(
    client: &Client,
    route: (Method, Url),
    bearer: Option<&str>,
    body: Option<&[u8]>,
) -> Option<(u16, Vec<u8>)> {
    let (method, target) = route;
    // 两种原生入口已分别通过路径白名单，自建没有短信路由。
    let login_sms =
        method == Method::POST && target.path() == "/api/v1/auth/sms/send" && bearer.is_none();
    let mut request = client.request(method, target.clone());
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    if let Some(data) = body {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(data.to_vec());
    }
    let sent = std::time::Instant::now();
    let response = if login_sms {
        sms::submit(request).ok()?
    } else {
        request.send().ok()?
    };
    note_date(response.headers(), sent.elapsed());
    let status = response.status().as_u16();
    Some((status, read_account_body(response, target.path()).ok()??))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_body_accepts_the_boundary_and_stops_after_one_extra_byte() {
        for (path, limit) in [
            ("/api/v1/device/me", 256 * 1024),
            ("/api/device/peers/access", 256 * 1024),
            ("/api/v1/device/peers", 5 * 1024 * 1024),
            ("/api/device/peers", 5 * 1024 * 1024),
            ("/api/device/book", 5 * 1024 * 1024),
        ] {
            assert!(matches!(
                read_account_body(std::io::repeat(0).take(limit as u64), path),
                Ok(Some(data)) if data.len() == limit
            ));
            let mut oversized = std::io::Cursor::new(vec![0; limit + 1024]);
            assert!(matches!(read_account_body(&mut oversized, path), Ok(None)));
            assert_eq!(oversized.position(), limit as u64 + 1);
        }
    }

    #[test]
    fn host_access_uses_only_post_and_the_right_account_service() {
        let local = "https://self.example/api/device/host-access";
        let hosted = "https://api.peerdesk.cn/api/v1/device/host-access";
        let session = format!("s1.{}", "a".repeat(64));
        for method in ["GET", "PUT", "POST", "DELETE"] {
            assert_eq!(official(method, hosted).is_some(), method == "POST");
            assert_eq!(
                custom(method, local, Some(&session)).is_some(),
                method == "POST"
            );
        }
        for suffix in ["?host=secret", "#fragment", "/extra", "/"] {
            assert!(official("POST", &format!("{hosted}{suffix}")).is_none());
            assert!(custom("POST", &format!("{local}{suffix}"), Some(&session)).is_none());
        }
        assert!(custom("POST", local, None).is_none());
        assert!(custom("POST", local, Some("official-token")).is_none());
        assert!(custom("POST", hosted, Some(&session)).is_none());
        assert!(official("POST", local).is_none());
    }

    #[test]
    fn native_credentials_never_leave_the_account_origin() {
        assert!(account_request("POST", sms::URL, Some("secret"), Some(b"{}")).is_none());
        assert!(account_request("POST", sms::URL, None, None).is_none());
        let base = "https://api.peerdesk.cn/api/v1/";
        for (method, path) in [
            ("GET", "device/me"),
            ("POST", "auth/device/sms"),
            ("POST", "auth/device/refresh"),
            ("PUT", "device/peers"),
            ("POST", "device/peers/access"),
            ("POST", "device/host-access"),
            ("GET", "device/passwords/012345678"),
            ("DELETE", "device/book/012345678"),
        ] {
            assert!(official(method, &format!("{base}{path}")).is_some());
        }
        let session = format!("s1.{}", "a".repeat(64));
        for method in ["GET", "PUT"] {
            for (value, valid) in [
                ("f".repeat(64), true),
                ("x".repeat(64), false),
                ("a".repeat(63), false),
                (format!("{}&foo=1", "a".repeat(64)), false),
            ] {
                let path = format!("device/peers?book_version={value}");
                assert_eq!(official(method, &format!("{base}{path}")).is_some(), valid);
                assert_eq!(
                    custom(
                        method,
                        &format!("https://local.example/api/{path}"),
                        Some(&session)
                    )
                    .is_some(),
                    valid
                );
            }
        }
        for url in [
            "http://api.peerdesk.cn/api/v1/device/me",
            "https://api.peerdesk.cn@example.org/api/v1/device/me",
            "https://peerdesk.cn/api/v1/device/me",
            "https://api.peerdesk.cn/api/v1/../admin",
            "https://api.peerdesk.cn/api/v1/device/me?code=x",
            "https://api.peerdesk.cn/api/v1/device/passwords/1",
        ] {
            assert!(account_request("GET", url, None, None).is_none());
        }
        assert!(client().is_some());
    }
}

#[cfg(test)]
mod loopback;
