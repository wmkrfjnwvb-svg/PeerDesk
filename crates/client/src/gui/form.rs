//! 连接表单和服务器设置的解析。连接失败、会话结束怎么说见 `reasons.rs`。

use std::net::{IpAddr, SocketAddr};

use peerdesk_core::signal::parse_code;
use peerdesk_net::identity::parse_hex;
use peerdesk_net::rendezvous::{Lookup, PathPolicy, Server};
use peerdesk_net::Fingerprint;

use super::i18n::Strings;

/// 没写端口时用的端口。
pub use peerdesk_net::rendezvous::DEFAULT_PORT;

/// 控制端要连到哪里（和手机端共用，见 `peerdesk_net::viewer`）。
pub use peerdesk_net::viewer::ViewTarget as Target;

/// 端口：1 到 65535。
pub fn parse_port(text: &str, s: &Strings) -> Result<u16, String> {
    match text.trim().parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        Ok(_) | Err(_) => Err(s.err_bad_port.to_owned()),
    }
}

/// 通过连接表单直接发起连接时，必须提供对端的密码。
pub fn require_password(password: &str, s: &Strings) -> Result<(), String> {
    if password.is_empty() {
        Err(s.err_need_password.to_owned())
    } else {
        Ok(())
    }
}

/// 只接受完整的设备码或直连地址。剪贴板里的其他内容不填进明文输入框。
pub(super) fn pasted_target(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() > 128 {
        return None;
    }
    if let Some(code) = parse_code(value) {
        return Some(peerdesk_core::signal::format_code(code));
    }
    parse_addr(value, "").ok().map(|_| value.to_owned())
}

/// 地址改变时，只沿用设备簿中与当前设备码或直连地址匹配的指纹。
pub fn saved_pin(addr: &str, known: &[(&str, &str)], s: &Strings) -> Option<String> {
    if let Some(code) = parse_code(addr.trim()) {
        return known
            .iter()
            .find(|(known_addr, _)| parse_code(known_addr) == Some(code))
            .map(|(_, pin)| (*pin).to_owned());
    }
    let addr = parse_addr(addr, s.err_bad_addr).ok()?;
    known
        .iter()
        .find(|(known_addr, _)| parse_addr(known_addr, s.err_bad_addr).ok() == Some(addr))
        .map(|(_, pin)| (*pin).to_owned())
}

/// `IP:端口`，或者只有 IP（用默认端口）。IPv6 写成 `[::1]:4433` 或者不带端口的 `::1`。
pub fn parse_addr(text: &str, bad: &str) -> Result<SocketAddr, String> {
    let text = text.trim();
    text.parse::<SocketAddr>()
        .or_else(|_| {
            text.parse::<IpAddr>()
                .map(|ip| SocketAddr::new(ip, DEFAULT_PORT))
        })
        .map_err(|_| bad.to_owned())
}

/// 指纹：64 个十六进制字符，允许中间有空格或冒号。空着表示不核对。
pub fn parse_pin(text: &str, s: &Strings) -> Result<Option<Fingerprint>, String> {
    let hex: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':')
        .collect();
    if hex.is_empty() {
        return Ok(None);
    }
    parse_hex(&hex.to_ascii_lowercase())
        .map(Some)
        .map_err(|_| s.err_bad_pin.to_owned())
}

/// 连接表单。
#[derive(Debug, Clone, Default)]
pub struct ConnectForm {
    /// 对方的设备码或 `地址:端口`。
    pub addr: String,
    /// 要核对的指纹（直连地址时可选）。
    pub pin: String,
}

impl ConnectForm {
    /// 解析成连接目标。设备码要通过 `server` 查找（没填自己的服务器时是官方服务器；
    /// 自己的服务器填错了是错误说明，只有按设备码连接时才报，直接连 IP 不受影响）。
    pub fn target(&self, s: &Strings, server: Result<Server, String>) -> Result<Target, String> {
        let text = self.addr.trim();
        if text.is_empty() {
            return Err(s.err_need_target.to_owned());
        }
        let lookup = parse_code(text).map(Lookup::Code);
        match lookup {
            Some(device) => Ok(Target::Device {
                server: server?,
                device,
                policy: PathPolicy::Auto,
                account: String::new(),
            }),
            None => Ok(Target::Addr {
                addr: parse_addr(text, s.err_bad_addr)?,
                pin: parse_pin(&self.pin, s)?,
            }),
        }
    }

    /// 记进“最近连接”的文字：设备码去掉空格，其他原样。
    #[must_use]
    pub fn remembered(&self) -> String {
        let text = self.addr.trim();
        parse_code(text).map_or_else(|| text.to_owned(), |c| c.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::i18n::{EN, ZH};

    #[test]
    fn ports() {
        assert_eq!(parse_port(" 4433 ", &EN), Ok(4433));
        for bad in ["0", "65536", "x", ""] {
            assert_eq!(
                parse_port(bad, &EN),
                Err(EN.err_bad_port.to_owned()),
                "{bad}"
            );
        }
    }

    #[test]
    fn addresses() {
        let bad = "bad";
        assert_eq!(
            parse_addr("10.0.0.2:5000", bad),
            Ok("10.0.0.2:5000".parse().unwrap())
        );
        assert_eq!(
            parse_addr(" 10.0.0.2 ", bad),
            Ok("10.0.0.2:4433".parse().unwrap())
        );
        assert_eq!(parse_addr("[::1]:7", bad), Ok("[::1]:7".parse().unwrap()));
        assert_eq!(
            parse_addr("fe80::1", bad),
            Ok("[fe80::1]:4433".parse().unwrap())
        );
        assert_eq!(parse_addr("example.com:1", bad), Err("bad".to_owned()));
    }

    #[test]
    fn fingerprints() {
        let hex = "AB".repeat(32);
        let spaced: String = hex
            .chars()
            .collect::<Vec<_>>()
            .chunks(4)
            .map(|c| c.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(parse_pin(&spaced, &ZH).unwrap(), Some([0xAB; 32]));
        assert_eq!(
            parse_pin("ab:".repeat(32).as_str(), &ZH).unwrap(),
            Some([0xAB; 32])
        );
        assert_eq!(parse_pin("  ", &ZH), Ok(None));
        assert_eq!(parse_pin("abc", &ZH), Err(ZH.err_bad_pin.to_owned()));
    }

    #[test]
    fn connect_targets() {
        let fp = "cd".repeat(32);
        let server = Server {
            addr: "10.0.0.9:7000".parse().unwrap(),
            pin: None,
        };
        let mut form = ConnectForm::default();
        assert_eq!(
            form.target(&EN, Ok(server)),
            Err(EN.err_need_target.to_owned())
        );
        form.addr = "10.0.0.2".into();
        // 直接连 IP：自己的服务器填错了也不影响
        assert_eq!(
            form.target(&EN, Err("bad".into())),
            Ok(Target::Addr {
                addr: "10.0.0.2:4433".parse().unwrap(),
                pin: None
            })
        );
        form.pin = "nope".into();
        assert!(form.target(&EN, Ok(server)).is_err());
        form.pin = String::new();
        form.addr = "nope".into();
        assert_eq!(
            form.target(&EN, Ok(server)),
            Err(EN.err_bad_addr.to_owned())
        );

        // 设备码：通过服务器找；自己的服务器填错了就说出来
        form.addr = " 123 456 789 ".into();
        assert_eq!(form.remembered(), "123456789");
        assert_eq!(form.target(&EN, Err("bad".into())), Err("bad".to_owned()));
        assert_eq!(
            form.target(&EN, Ok(server)),
            Ok(Target::Device {
                server,
                device: Lookup::Code(123_456_789),
                policy: PathPolicy::Auto,
                account: String::new(),
            })
        );
        // 指纹只能在后台核对身份，不能当作用户输入的连接地址。
        form.addr = fp.to_uppercase();
        assert_eq!(
            form.target(&EN, Ok(server)),
            Err(EN.err_bad_addr.to_owned())
        );
        form.addr = "10.0.0.2".into();
        form.pin = fp;
        assert_eq!(
            form.target(&EN, Ok(server)),
            Ok(Target::Addr {
                addr: "10.0.0.2:4433".parse().unwrap(),
                pin: Some([0xCD; 32]),
            })
        );
    }

    #[test]
    fn direct_connection_requires_password() {
        assert_eq!(
            require_password("", &ZH),
            Err(ZH.err_need_password.to_owned())
        );
        assert_eq!(
            require_password("", &EN),
            Err(EN.err_need_password.to_owned())
        );
        assert_eq!(require_password("temporary", &ZH), Ok(()));
        assert_eq!(require_password("security", &EN), Ok(()));
        assert_eq!(ZH.home_password_hint, "临时密码或安全密码");
        assert_eq!(
            EN.home_password_hint,
            "Temporary password or security password"
        );
    }

    #[test]
    fn paste_only_accepts_a_whole_device_code_or_direct_address() {
        assert_eq!(
            pasted_target(" 123-456-789\r\n").as_deref(),
            Some("123 456 789")
        );
        assert_eq!(pasted_target("[::1]:4433").as_deref(), Some("[::1]:4433"));
        assert_eq!(pasted_target(" 10.0.0.1 ").as_deref(), Some("10.0.0.1"));
        for invalid in [
            "",
            "a private note",
            "123456789\nsecret",
            "12345678",
            "not-an-ip:4433",
            &"a".repeat(200),
        ] {
            assert_eq!(pasted_target(invalid), None);
        }
    }

    #[test]
    fn changing_target_reuses_only_its_saved_fingerprint() {
        let known = [
            ("10.0.0.2", "aa".repeat(32)),
            ("123456789", "bb".repeat(32)),
        ];
        let known: Vec<(&str, &str)> = known
            .iter()
            .map(|(addr, pin)| (*addr, pin.as_str()))
            .collect();

        assert_eq!(
            saved_pin("10.0.0.2:4433", &known, &ZH),
            Some("aa".repeat(32))
        );
        assert_eq!(saved_pin("123 456 789", &known, &ZH), Some("bb".repeat(32)));
        assert_eq!(saved_pin("10.0.0.3", &known, &ZH), None);
    }
}
