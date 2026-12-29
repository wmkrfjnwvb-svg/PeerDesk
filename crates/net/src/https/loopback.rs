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

fn exercise(hybrid: bool, trusted: bool, bytes: usize) -> Option<(u16, Vec<u8>)> {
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
        exercise(true, true, usize::try_from(MAX_RESPONSE).unwrap() + 1),
        None
    );
    assert_eq!(exercise(false, true, 2), None);
    assert_eq!(exercise(true, false, 2), None);
}
