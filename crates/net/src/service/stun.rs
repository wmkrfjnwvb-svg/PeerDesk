//! 在本节点 NAT 探测端口上为直连媒体收集 srflx 候选。
//! 仅支持锁定版 libwebrtc 发出的无属性 Binding Request（RFC 8489）。
//! UDP 来源本身不能证明身份，授权只来自本节点双向认证的普通 QUIC 牵线。
//! 同一公网出口下的设备共享限额。服务不接受重定向、地址参数或其他 STUN 方法。

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use peerdesk_core::Time;

const SECOND_US: u64 = 1_000_000;
const ACCESS_US: u64 = 120 * SECOND_US;
const MAX_IPS: usize = 2 * super::RELAY_MAX_SESSIONS;
const PER_IP_SECOND: u32 = 8;
const PER_IP_WINDOW: u32 = 64;
const SERVER_SECOND: u32 = 1024;

/// 空 Binding 请求的类型、长度、magic cookie。后面必须恰好是 96 位事务 ID。
const REQUEST: &[u8] = &[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42];

pub(super) fn transaction(packet: &[u8]) -> Option<&[u8; 12]> {
    packet.strip_prefix(REQUEST)?.try_into().ok()
}

#[derive(Debug, Default)]
struct Limit {
    start: Time,
    used: u32,
}

impl Limit {
    fn take(&mut self, now: Time, interval: u64, max: u32) -> bool {
        if self.used == 0 || now.since(self.start) >= interval {
            self.start = now;
            self.used = 0;
        }
        if self.used >= max {
            return false;
        }
        self.used += 1;
        true
    }
}

#[derive(Debug, Default)]
struct Permit {
    until: Time,
    second: Limit,
    window: Limit,
}

#[derive(Debug, Default)]
pub(super) struct Bindings {
    permits: BTreeMap<IpAddr, Permit>,
    server: Limit,
}

impl Bindings {
    pub(super) fn expire(&mut self, now: Time) {
        self.permits.retain(|_, permit| now < permit.until);
    }

    /// 参数只能取登记连接与发起连接的实测公网地址，不能来自 UDP 或候选列表。
    pub(super) fn allow(&mut self, now: Time, observed: SocketAddr) {
        let ip = observed.ip().to_canonical();
        if observed.port() == 0
            || ip.is_unspecified()
            || ip.is_multicast()
            || matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
            || (self.permits.len() >= MAX_IPS && !self.permits.contains_key(&ip))
        {
            return;
        }
        // 同出口再次牵线仅续期，不重置反射限制。
        let permit = self.permits.entry(ip).or_default();
        permit.until = now.plus(ACCESS_US);
    }

    /// 响应只有 XOR-MAPPED-ADDRESS，IPv4 总长 32、IPv6 总长 44 字节。
    /// 只在权限和三层限额都通过后分配内存，调用方只能回给原始 recv_from 地址。
    pub(super) fn reply(
        &mut self,
        now: Time,
        from: SocketAddr,
        transaction: &[u8; 12],
    ) -> Option<Vec<u8>> {
        let ip = from.ip().to_canonical();
        let permit = self.permits.get_mut(&ip)?;
        if from.port() == 0
            || now >= permit.until
            || !permit.second.take(now, SECOND_US, PER_IP_SECOND)
            || !permit.window.take(now, ACCESS_US, PER_IP_WINDOW)
            || !self.server.take(now, SECOND_US, SERVER_SECOND)
        {
            return None;
        }
        let (length, family): (u8, u8) = if ip.is_ipv4() { (8, 1) } else { (20, 2) };
        let cookie = [0x21, 0x12, 0xa4, 0x42];
        let mut bytes = Vec::with_capacity(24 + usize::from(length));
        bytes.extend([1, 1, 0, length + 4]);
        bytes.extend(cookie);
        bytes.extend(transaction);
        bytes.extend([0, 0x20, 0, length, 0, family]);
        bytes.extend((from.port() ^ 0x2112).to_be_bytes());
        match ip {
            IpAddr::V4(v4) => {
                bytes.extend((u32::from(v4) ^ u32::from_be_bytes(cookie)).to_be_bytes());
            }
            IpAddr::V6(v6) => {
                let mask = cookie.into_iter().chain(transaction.iter().copied());
                bytes.extend(v6.octets().into_iter().zip(mask).map(|(a, b)| a ^ b));
            }
        }
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, Ipv6Addr};

    use super::*;

    const ID: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    const V4: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

    #[test]
    fn accepts_only_the_exact_binding_request() {
        let mut packet = REQUEST.to_vec();
        packet.extend(ID);
        assert_eq!(transaction(&packet), Some(&ID));
        let mut bad_cookie = packet.clone();
        if let Some(byte) = bad_cookie.get_mut(4) {
            *byte ^= 1;
        }
        assert_eq!(transaction(&bad_cookie), None);
        packet.extend([0, 3, 0, 0]);
        assert_eq!(transaction(&packet), None);
        assert_eq!(transaction(REQUEST), None);
        assert_eq!(transaction(&[]), None);
    }

    #[test]
    fn uses_udp_source_and_normalizes_ipv4_mapped_ipv6() {
        let mut bindings = Bindings::default();
        let from = SocketAddr::new(V4.to_ipv6_mapped().into(), 0x1234);
        assert!(bindings.reply(Time::ZERO, from, &ID).is_none());
        bindings.allow(Time::ZERO, SocketAddr::new(V4.into(), 443));
        assert_eq!(
            bindings.reply(Time::ZERO, from, &ID),
            Some(vec![
                1, 1, 0, 12, 0x21, 0x12, 0xa4, 0x42, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0, 0x20,
                0, 8, 0, 1, 0x33, 0x26, 0xe1, 0x12, 0xa6, 0x43,
            ])
        );
        let other = SocketAddr::from(([192, 0, 2, 2], 0x1234));
        assert!(bindings.reply(Time::ZERO, other, &ID).is_none());
        assert!(bindings.reply(Time(ACCESS_US), from, &ID).is_none());
        bindings.expire(Time(ACCESS_US));
        assert!(bindings.permits.is_empty());
    }

    #[test]
    fn masks_ipv6_with_cookie_and_transaction() {
        let mut bindings = Bindings::default();
        let ip = Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1);
        let from = SocketAddr::new(ip.into(), 0x1234);
        bindings.allow(Time::ZERO, from);
        assert_eq!(
            bindings.reply(Time::ZERO, from, &ID),
            Some(vec![
                1, 1, 0, 24, 0x21, 0x12, 0xa4, 0x42, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 0, 0x20,
                0, 20, 0, 2, 0x33, 0x26, 1, 0x13, 0xa9, 0xfa, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 10,
            ])
        );
    }

    #[test]
    fn shared_ip_cannot_reset_quotas_by_renewing_or_changing_port() {
        let mut bindings = Bindings::default();
        let from = SocketAddr::new(V4.into(), 443);
        for i in 0..PER_IP_WINDOW {
            let now = Time(u64::from(i / PER_IP_SECOND) * SECOND_US);
            bindings.allow(now, from);
            assert!(bindings.reply(now, from, &ID).is_some());
            if (i + 1) % PER_IP_SECOND == 0 {
                let other = SocketAddr::new(V4.into(), 444);
                bindings.allow(now, other);
                assert!(bindings.reply(now, other, &ID).is_none());
            }
        }
        assert!(bindings.reply(Time(ACCESS_US - 1), from, &ID).is_none());
        assert!(bindings.reply(Time(ACCESS_US), from, &ID).is_some());
    }

    #[test]
    fn server_limit_applies_across_ips() {
        let mut bindings = Bindings::default();
        for i in 0..=SERVER_SECOND {
            let from = SocketAddr::new(Ipv4Addr::from(u32::from(V4) + i).into(), 1234);
            bindings.allow(Time::ZERO, from);
            assert_eq!(
                bindings.reply(Time::ZERO, from, &ID).is_some(),
                i < SERVER_SECOND
            );
        }
    }
}
