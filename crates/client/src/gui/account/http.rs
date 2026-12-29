//! 密码、验证码、令牌只走校验证书的 HTTPS。禁用重定向和自动代理，网络错误不回显内容。
use super::*;
use reqwest::blocking::Client;
use std::io::Read;

#[derive(Default)]
pub(super) struct Https(Option<Client>);

impl Transport for Https {
    fn send(
        &mut self,
        method: Method,
        url: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, Failure> {
        if self.0.is_none() {
            self.0 = Some(
                Client::builder()
                    .https_only(true)
                    .redirect(reqwest::redirect::Policy::none())
                    .no_proxy()
                    .connect_timeout(Duration::from_secs(5))
                    .timeout(Duration::from_secs(12))
                    .build()
                    .map_err(|_| Failure::Offline)?,
            );
        }
        let client = self.0.as_ref().ok_or(Failure::Offline)?;
        let mut req = client.request(method, url);
        if let Some(body) = body {
            req = req.json(&body);
        }
        if let Some(jwt) = bearer {
            req = req.bearer_auth(jwt);
        }
        let res = req.send().map_err(|_| Failure::Offline)?;
        match res.status().as_u16() {
            200..=299 => {}
            401 | 403 => return Err(Failure::Unauthorized),
            404 => return Err(Failure::Missing),
            429 => return Err(Failure::Limited),
            400..=499 => return Err(Failure::Invalid),
            _ => return Err(Failure::Offline),
        }
        let mut bytes = Vec::new();
        res.take(65537)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::Offline)?;
        if bytes.len() > 65536 {
            return Err(Failure::Protocol);
        }
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|_| Failure::Protocol)
    }
}
