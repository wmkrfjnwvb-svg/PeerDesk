use super::*;
use rustls::{
    pki_types::PrivatePkcs8KeyDer, NamedGroup, ServerConfig, ServerConnection, StreamOwned,
};
use std::{io::Write, net::TcpListener, thread};

#[test]
fn custom_sessions_cannot_cross_origins_or_use_plaintext() {
    let token = format!("s1.{}", "7".repeat(64));
    for (method, path) in [
        ("GET", "device/peers"),
        ("PUT", "device/peers"),
        ("POST", "device/peers/access"),
        ("POST", "logout"),
        ("GET", "device/book"),
        ("PUT", "device/book/123456789"),
        ("DELETE", "device/book/123456789"),
    ] {
        let endpoint = format!("https://office.test/api/{path}");
        assert!(custom(method, &endpoint, Some(&token)).is_some());
        assert!(custom(method, &endpoint, Some("r1.official")).is_none());
        assert!(custom(method, &endpoint, None).is_none());
    }
    assert!(custom("POST", "https://office.test/api/users", Some(&token)).is_none());
    let vault = "https://office.test:8443/api/passwords/012345678";
    assert!(custom("POST", "https://office.test/api/login", None).is_some());
    for method in ["GET", "PUT", "DELETE"] {
        assert!(custom(method, vault, Some(&token)).is_some());
    }
    for bad in [
        "http://office.test",
        "https://peerdesk.cn",
        "https://api.peerdesk.cn.",
        "https://name@office.test",
        "https://name:pw@office.test",
    ] {
        assert!(custom_account_request("POST", &format!("{bad}/api/login"), None, None).is_none());
    }
    for bad in [
        "https://office.test/api/login?url=bad",
        "https://office.test/api/login#x",
        "https://office.test/admin",
    ] {
        assert!(custom("POST", bad, None).is_none());
    }
    for bad in [None, Some("jwt"), Some("s1.bad")] {
        assert!(custom_account_request("GET", vault, bad, None).is_none());
    }
    assert!(account_request(
        "GET",
        "https://api.peerdesk.cn/api/v1/device/me",
        Some(&token),
        None
    )
    .is_none());
}

fn fixture(hybrid: bool, trusted: bool) -> (Client, ServerConfig) {
    let certified = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let cert = certified.cert.der().clone();
    let mut roots = rustls::RootCertStore::empty();
    if trusted {
        roots.add(cert.clone()).unwrap();
    }
    let client = client_with_roots(roots).unwrap();
    let provider = if hybrid {
        crate::tls::hybrid_provider()
    } else {
        rustls::crypto::ring::default_provider()
    };
    let config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert],
            PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der()).into(),
        )
        .unwrap();
    (client, config)
}

fn exercise(hybrid: bool, trusted: bool, bytes: usize) -> Option<(u16, Vec<u8>)> {
    let (client, config) = fixture(hybrid, trusted);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("https://{}/", listener.local_addr().unwrap())).unwrap();
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut stream = StreamOwned::new(ServerConnection::new(Arc::new(config)).unwrap(), socket);
        let mut request = [0; 2048];
        let read = stream.read(&mut request);
        if !(hybrid && trusted) {
            assert!(read.is_err());
            return;
        }
        let headers = String::from_utf8_lossy(&request[..read.unwrap()]).to_ascii_lowercase();
        assert!(headers.contains("authorization: bearer test"));
        assert!(headers.contains("content-type: application/json"));
        assert_eq!(
            stream.conn.negotiated_key_exchange_group().unwrap().name(),
            NamedGroup::X25519MLKEM768
        );
        write!(
            stream,
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: {bytes}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        stream.write_all(&vec![b'x'; bytes]).unwrap();
        stream.flush().unwrap();
    });
    let result = send_with(&client, (Method::POST, url), Some("test"), Some(b"{}"));
    server.join().unwrap();
    result
}

#[test]
fn https_checks_group_trust_status_and_size() {
    assert_eq!(exercise(true, true, 2), Some((401, b"xx".to_vec())));
    assert_eq!(
        exercise(true, true, crate::MAX_ACCOUNT_RESPONSE_BYTES + 1),
        None
    );
    assert_eq!(exercise(false, true, 2), None);
    assert_eq!(exercise(true, false, 2), None);
}

const SMS: &str = "/api/v1/auth/sms/send";

// Count connections and complete POSTs separately. A closed TLS handshake must
// never consume a challenge, and a lost HTTP response must never duplicate one.
fn simulate(
    path: &str,
    cuts: usize,
    trusted: bool,
    status: Option<u16>,
) -> (Option<u16>, usize, usize) {
    let (client, config) = fixture(true, trusted);
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = Url::parse(&format!("https://{}{path}", listener.local_addr().unwrap())).unwrap();
    let sender = thread::spawn(move || {
        send_with(&client, (Method::POST, url), None, Some(b"{}")).map(|(code, _)| code)
    });
    let (mut connections, mut posts) = (0, 0);
    let start = std::time::Instant::now();
    while !sender.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(5));
        let (mut socket, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2));
                continue;
            }
            Err(e) => panic!("{e}"),
        };
        connections += 1;
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        if connections <= cuts {
            socket.read_exact(&mut [0; 5]).unwrap();
            continue;
        }
        let mut tls = StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), socket);
        let mut data = Vec::new();
        if !trusted {
            assert!(tls.read(&mut [0; 32]).is_err());
            continue;
        }
        while !data.ends_with(b"\r\n\r\n{}") {
            let mut buf = [0; 2048];
            let n = tls.read(&mut buf).unwrap();
            assert!(n > 0 && data.len() < 4096);
            data.extend_from_slice(&buf[..n]);
        }
        assert!(data.starts_with(format!("POST {path} HTTP/1.1").as_bytes()));
        posts += 1;
        if let Some(code) = status {
            write!(
                tls,
                "HTTP/1.1 {code} Test\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .unwrap();
            tls.flush().unwrap();
        }
    }
    (sender.join().unwrap(), connections, posts)
}

#[test]
fn sms_recovers_from_interrupted_handshake_with_exactly_one_post() {
    assert_eq!(simulate(SMS, 1, true, Some(200)), (Some(200), 2, 1));
    assert_eq!(simulate(SMS, 2, true, Some(200)), (None, 2, 0));
}

#[test]
fn sms_never_replays_after_post_or_retries_certificate_rejection() {
    assert_eq!(simulate(SMS, 0, false, Some(200)), (None, 1, 0));
    for status in [None, Some(200), Some(429), Some(503)] {
        assert_eq!(simulate(SMS, 0, true, status), (status, 1, 1));
    }
    for path in [
        "/api/v1/auth/device/sms",
        "/api/v1/auth/device/refresh",
        "/api/login",
    ] {
        assert_eq!(simulate(path, 1, true, Some(200)), (None, 1, 0));
    }
}
