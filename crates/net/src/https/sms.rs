//! 官方短信和图形码共用一次性请求。只允许在 HTTP 请求尚未写出时重新建连。
use reqwest::blocking::{Client, RequestBuilder, Response};
use std::{
    error::Error,
    io,
    time::{Duration, Instant},
};

pub const URL: &str = "https://api.peerdesk.cn/api/v1/auth/sms/send";

/// 仅保留可供界面和日志使用的阶段，不保留请求、地址或错误原文。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Dns,
    Refused,
    Interrupted,
    ConnectTimeout,
    Tls,
    Connect,
    ResponseTimeout,
    ResponseLost,
    Service,
}

impl Failure {
    fn classify(error: &reqwest::Error) -> Self {
        // 超时或断流也可能发生在 POST 之后。只有连接器能确认 HTTP 尚未发出。
        if !error.is_connect() {
            return if error.is_timeout() {
                Self::ResponseTimeout
            } else {
                Self::ResponseLost
            };
        }
        let mut source = error.source();
        while let Some(cause) = source {
            if cause.is::<rustls::Error>() {
                return Self::Tls;
            }
            if let Some(e) = cause.downcast_ref::<io::Error>() {
                if e.kind() == io::ErrorKind::ConnectionRefused {
                    return Self::Refused;
                }
                if matches!(
                    e.kind(),
                    io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::UnexpectedEof
                        | io::ErrorKind::BrokenPipe
                        | io::ErrorKind::NetworkUnreachable
                        | io::ErrorKind::HostUnreachable
                        | io::ErrorKind::NetworkDown
                        | io::ErrorKind::Interrupted
                ) {
                    return Self::Interrupted;
                }
                // reqwest 把 TLS 和底层套接字错误包装在 io::Error::other 中。
                if let Some(inner) = e.get_ref() {
                    source = Some(inner);
                    continue;
                }
            }
            // hyper-util 的 ConnectError 没有公开 DNS 类型，只比较固定的阶段名。
            if cause.to_string() == "dns error" {
                return Self::Dns;
            }
            source = cause.source();
        }
        if error.is_timeout() {
            Self::ConnectTimeout
        } else {
            Self::Connect
        }
    }

    fn can_reconnect(self) -> bool {
        matches!(
            self,
            Self::Dns | Self::Refused | Self::Interrupted | Self::ConnectTimeout
        )
    }
}

/// 在账号工作线程发送。固定官方地址，不接收自建地址或任何登录凭据。
pub fn send(client: &Client, body: Vec<u8>) -> Result<Response, Failure> {
    submit(
        client
            .post(URL)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body),
    )
}

pub(super) fn submit(request: RequestBuilder) -> Result<Response, Failure> {
    let start = Instant::now();
    let attempt = |req: RequestBuilder, number: u8| {
        let result = req.send().map_err(|error| Failure::classify(&error));
        let ms = start.elapsed().as_millis();
        match &result {
            Ok(response) => log::info!(
                "official_sms attempt={number} status={} elapsed_ms={ms}",
                response.status().as_u16()
            ),
            Err(stage) => {
                log::warn!("official_sms attempt={number} stage={stage:?} elapsed_ms={ms}")
            }
        }
        result
    };
    let backup = request.try_clone();
    match attempt(request, 1) {
        Err(failure) if failure.can_reconnect() => {
            let next = backup.ok_or(failure)?;
            std::thread::sleep(Duration::from_millis(250));
            attempt(next, 2)
        }
        result => result,
    }
}
