//! Ordinary installation and session login for live loopback relay fixtures.
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;

pub fn login(port: u16, admin: &str, member: &str) -> String {
    let body = json!({"username":"fixture","password":"not a real pass","action":"add"});
    if member.is_empty() {
        assert_eq!(
            http(port, "POST", "/api/users", Some(admin), &body.to_string()).0,
            200
        );
    }
    let body = json!({"username":"fixture","password":"not a real pass","membership":member});
    let (status, response) = http(port, "POST", "/api/login", None, &body.to_string());
    assert_eq!(status, 200);
    serde_json::from_str::<Value>(&response).unwrap()["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

pub fn http(port: u16, method: &str, path: &str, token: Option<&str>, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let auth = token.map_or_else(String::new, |t| format!("Authorization: Bearer {t}\r\n"));
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: x\r\n{auth}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status = response
        .split(' ')
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}
