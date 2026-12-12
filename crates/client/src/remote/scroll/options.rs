//! 本机命令行一份确定的授权。拒绝重复的字段以及属于另一端的选项。
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use crate::snapshot;
use peerdesk_net::identity::parse_hex;
use peerdesk_net::scroll::{Direction, Step};
use peerdesk_net::Fingerprint;

pub(super) enum Role {
    Host,
    Controller,
}

pub(super) struct Options {
    pub(super) address: SocketAddr,
    pub(super) pin: Fingerprint,
    pub(super) pid: Option<u32>,
    pub(super) step: Step,
    pub(super) digest: Option<[u8; 32]>,
}

impl Options {
    pub(super) fn parse(args: &[String], role: Role) -> Option<Self> {
        let mut fields = BTreeMap::new();
        let mut it = args.iter().map(String::as_str);
        while let Some(flag) = it.next() {
            if fields.insert(flag, it.next()?).is_some() {
                return None;
            }
        }
        let pin = parse_hex(fields.remove("--pin")?).ok()?;
        let direction = match fields.remove("--allow-scroll")? {
            "up" => Direction::Up,
            "down" => Direction::Down,
            _ => return None,
        };
        let (w, h) = fields.remove("--screen")?.split_once('x')?;
        let area = snapshot::parse_region(fields.remove("--region")?).ok()?;
        let step = Step::new((w.parse().ok()?, h.parse().ok()?), area, direction)?;
        let (addr, pid, digest) = match role {
            Role::Host => {
                let pid = fields.remove("--window-pid")?.parse::<u32>().ok()?;
                if pid == 0 {
                    return None;
                }
                (fields.remove("--listen")?, Some(pid), None)
            }
            Role::Controller => (
                fields.remove("--connect")?,
                None,
                fields.remove("--digest").map(parse_hex).transpose().ok()?,
            ),
        };
        let address = addr.parse::<SocketAddr>().ok()?;
        if !fields.is_empty()
            || address.port() == 0
            || !matches!(address.ip(),IpAddr::V4(ip) if ip.is_loopback() || ip.is_private())
        {
            return None;
        }
        Some(Self {
            address,
            pin,
            pid,
            step,
            digest,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scroll_one_requires_explicit_compatible_options() {
        let pin = "ab".repeat(32);
        let base = [
            "--allow-scroll",
            "down",
            "--screen",
            "1920x1080",
            "--region",
            "100,100,40,50",
            "--pin",
            &pin,
        ];
        let parse = |rest: &[&str], side| {
            Options::parse(
                &base
                    .iter()
                    .chain(rest)
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>(),
                side,
            )
        };
        let controller = ["--connect", "192.168.1.2:4433"];
        let host = ["--listen", "192.168.1.2:4433", "--window-pid", "23"];
        assert!(parse(&controller, Role::Controller).is_some());
        assert!(parse(&controller, Role::Host).is_none());
        assert!(parse(&host, Role::Host).is_some());
        assert!(parse(&host, Role::Controller).is_none());
        assert!(parse(&["--listen", "192.168.1.2:4433"], Role::Host).is_none());
        for addr in ["0.0.0.0:4433", "[::]:4433", "8.8.8.8:4433", "127.0.0.1:0"] {
            assert!(parse(&["--listen", addr, "--window-pid", "23"], Role::Host).is_none());
            assert!(parse(&["--connect", addr], Role::Controller).is_none());
        }
        for forbidden in [
            "--allow-scroll",
            "--password",
            "--open",
            "--command",
            "--click",
            "--no-input",
            "--allow-screenshot",
            "--pin",
            "--region",
            "--window-pid",
            "--digest",
        ] {
            assert!(parse(
                &["--connect", "127.0.0.1:1", forbidden, "private"],
                Role::Controller
            )
            .is_none());
        }
        let c = parse(
            &["--connect", "127.0.0.1:1", "--digest", &pin],
            Role::Controller,
        )
        .unwrap();
        assert_eq!(c.digest, Some([0xab; 32]));
    }
}
