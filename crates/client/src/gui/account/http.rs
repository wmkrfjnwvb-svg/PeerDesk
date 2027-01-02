//! 密码、验证码、令牌只走校验证书的 HTTPS。禁用重定向和自动代理，网络错误不回显内容。
use super::*;
use peerdesk_net::https::sms as official_sms;
use reqwest::blocking::Client;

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
            self.0 = peerdesk_net::https::client();
        }
        let client = self.0.as_ref().ok_or(Failure::Offline)?;
        let is_sms = url == official_sms::URL;
        let sent = std::time::Instant::now();
        let res = if is_sms {
            if method != Method::POST || bearer.is_some() {
                return Err(Failure::Invalid);
            }
            let data = serde_json::to_vec(&body.ok_or(Failure::Invalid)?)
                .map_err(|_| Failure::Protocol)?;
            official_sms::send(client, data).map_err(Failure::Sms)?
        } else {
            let mut req = client.request(method, url);
            if let Some(body) = body {
                req = req.json(&body);
            }
            if let Some(jwt) = bearer {
                req = req.bearer_auth(jwt);
            }
            req.send().map_err(|_| Failure::Offline)?
        };
        peerdesk_net::https::note_date(res.headers(), sent.elapsed());
        match res.status().as_u16() {
            200..=299 => {}
            401 | 403 => return Err(Failure::Unauthorized),
            404 => return Err(Failure::Missing),
            409 if res.url().path().contains("/device/book/") => return Err(Failure::BookFull),
            429 => return Err(Failure::Limited),
            400..=499 => return Err(Failure::Invalid),
            _ if is_sms => return Err(Failure::Sms(official_sms::Failure::Service)),
            _ => return Err(Failure::Offline),
        }
        let path = res.url().path().to_owned();
        let bytes = peerdesk_net::https::read_account_body(res, &path)
            .map_err(|_| {
                if is_sms {
                    log::warn!("official_sms stage=ResponseBody");
                    Failure::Sms(official_sms::Failure::ResponseLost)
                } else {
                    Failure::Offline
                }
            })?
            .ok_or(Failure::Protocol)?;
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|_| Failure::Protocol)
    }
}
