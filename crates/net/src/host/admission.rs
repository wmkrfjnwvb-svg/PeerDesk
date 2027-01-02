//! 被控端每次握手的结果写一行日志：对方拿的是哪种凭证，为什么不认。
//!
//! 对方只会看到“密码错误”；同账号票据过期、租约没续上、真的填错密码，在被控端这里才分得清。
//! 控制端那一行带着票据的短编号，和这里的 `live` 对照就知道是不是同一张。

use std::sync::PoisonError;
use std::time::Duration;

use peerdesk_core::auth::Auth;
use peerdesk_core::proto::{Caps, Purpose, RejectReason};

use super::{HostOptions, Link, PeerLease};
use crate::connlog::{family, link_id, ms, quote};
use crate::Fingerprint;

/// 握手时看到的。
pub(super) struct Seen {
    lease: Option<PeerLease>,
    open: bool,
    kinds: &'static str,
    limiter: std::sync::Arc<std::sync::Mutex<peerdesk_core::auth::Limiter>>,
    pub(super) hello: Option<(Caps, Purpose)>,
    pub(super) reject: Option<RejectReason>,
}

/// 被控端不认凭证的真正原因。`lease` 是（有没有租约，这一轮的票据现在认不认，租约是不是整个过期了）。
fn unauthorized(caps: Caps, lease: Option<(bool, bool)>) -> &'static str {
    if !caps.has(Caps::ACCOUNT_TICKET) {
        return if caps.has(Caps::SECURITY_PASSWORD) {
            "wrong_security_password"
        } else {
            "wrong_password"
        };
    }
    match lease {
        // 本机没登录、不是同一个账号，或者还没从账号服务器取到
        None => "account_mismatch_or_no_lease",
        // 本机很久没联系上账号服务器，新票据也不会认
        Some((_, true)) => "host_lease_stale",
        Some((false, false)) => "expired_ticket",
        // 同奇偶的旧一轮（4 分钟前）或者别的账号：看两端的票据短编号是不是同一张
        Some((true, false)) => "expired_ticket_or_other_account",
    }
}

impl Seen {
    pub(super) fn new(opts: &HostOptions, peer: &Fingerprint) -> Self {
        Self {
            lease: opts.peer_lease.clone(),
            open: matches!(opts.session.auth, Auth::Open) || opts.trusted.contains(peer),
            kinds: match opts.session.auth {
                Auth::Open => "open",
                Auth::Password(_) => "single",
                Auth::Either { .. } => "temporary+security",
            },
            limiter: std::sync::Arc::clone(&opts.limiter),
            hello: None,
            reject: None,
        }
    }

    fn why(&self) -> &'static str {
        match (self.reject, self.hello) {
            (Some(RejectReason::Unauthorized), Some((caps, _))) => {
                let lease = self.lease.as_ref().map(|lease| {
                    let live = lease.live();
                    let stale = live.select(false).is_none() && live.select(true).is_none();
                    (
                        live.select(caps.has(Caps::SECURITY_PASSWORD)).is_some(),
                        stale,
                    )
                });
                unauthorized(caps, lease)
            }
            (Some(RejectReason::Unauthorized), None) => "wrong_password",
            (Some(RejectReason::Locked), _) => "rate_limited",
            (Some(RejectReason::Busy), _) => "busy",
            (Some(RejectReason::Version), _) => "peer_too_old",
            (Some(RejectReason::NoCommonSuite), _) => "no_common_suite",
            // 连接半路断了，或者本机打不开屏幕：看原文
            (None, _) => "not_credential_see_text",
        }
    }

    pub(super) fn log(&self, link: &Link, took: Duration, outcome: &Result<(), String>) {
        let cred = match self.hello {
            _ if self.open => "none",
            None => "unknown",
            Some((caps, _)) if caps.has(Caps::ACCOUNT_TICKET) => {
                if caps.has(Caps::SECURITY_PASSWORD) {
                    "ticket slot=p1"
                } else {
                    "ticket slot=p0"
                }
            }
            Some((caps, _)) if caps.has(Caps::SECURITY_PASSWORD) => "security_password",
            Some(_) => "password",
        };
        let locked = self
            .limiter
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remaining_us(link.now_wall())
            / 1000;
        let from = link.remote_addr();
        crate::conn!(
            "auth",
            "side=host link={} ok={} why={} cred={cred} accepts={} {} locked_ms={locked} route={} family={} remote_port={} purpose={} handshake_ms={} skew_ms={} text={}",
            link_id(link),
            u8::from(outcome.is_ok()),
            if outcome.is_ok() { "none" } else { self.why() },
            self.kinds,
            self.lease
                .as_ref()
                .map_or_else(|| "lease=none".to_owned(), PeerLease::describe),
            crate::rendezvous::inbound_route(from).label(),
            family(&from),
            from.port(),
            self.hello
                .map_or("unknown", |(_, purpose)| super::purpose_text(purpose)),
            ms(took),
            crate::connlog::skew_text(),
            outcome.as_ref().err().map_or_else(|| "none".to_owned(), |e| quote(e)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实机问题（2027-01-02）：被控端日志只有“密码错误”，分不清是票据过期还是真的填错。
    #[test]
    fn the_host_tells_an_expired_ticket_from_a_wrong_password() {
        let ticket = Caps(0).with(Caps::ACCOUNT_TICKET);
        let cases = [
            (Caps(0), None, "wrong_password"),
            (
                Caps(0).with(Caps::SECURITY_PASSWORD),
                Some((true, false)),
                "wrong_security_password",
            ),
            (ticket, None, "account_mismatch_or_no_lease"),
            (ticket, Some((false, true)), "host_lease_stale"),
            (ticket, Some((false, false)), "expired_ticket"),
            (
                ticket,
                Some((true, false)),
                "expired_ticket_or_other_account",
            ),
        ];
        for (caps, lease, why) in cases {
            assert_eq!(unauthorized(caps, lease), why);
        }
    }
}
