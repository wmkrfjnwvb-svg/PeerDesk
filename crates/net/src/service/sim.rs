//! WebRTC 仿真中的自建中继。仅把 UDP socket 和系统时钟换成离散事件，
//! 登记、地址锁定、转发、空闲回收、免费额度与通知沿用服务端实现。
//! 每个实例只服务一对端点。固定的测试凭证绝不可用于真实服务器。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use peerdesk_core::relay::FreePolicy;
use peerdesk_rtc::Relay as Grant;

use super::{
    handle, Relay, Ticket, Time, MEDIA_TICKET_TTL_MS, PUBLIC_ACCOUNT, RELAY_IDLE_US,
    RELAY_MAX_SESSIONS, TICKET_LEN, TICKET_TTL_MS,
};

const FIXTURE_KEY: &[u8] = b"isolated-rtc-simulation-only";
const SWEEP_US: u64 = 1_000_000;

/// 时钟输入与事件调度器共用微秒原点，允许仿真从非零时刻开始。
pub struct SimRelay {
    relay: Relay,
    addr: SocketAddr,
    start_us: u64,
    elapsed_us: u64,
}

impl std::fmt::Debug for SimRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimRelay")
            .field("addr", &self.addr)
            .field("elapsed_us", &self.elapsed_us)
            .field("sessions", &self.relay.sessions())
            .finish_non_exhaustive()
    }
}

impl SimRelay {
    /// 地址对应原生仿真网络中的第三个端点。
    #[must_use]
    pub fn new(now_us: u64, ipv6: bool) -> Self {
        let ip = if ipv6 {
            IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0xfe))
        } else {
            IpAddr::V4(Ipv4Addr::new(198, 18, 0, 254))
        };
        Self {
            relay: Relay::new(RELAY_IDLE_US, RELAY_MAX_SESSIONS),
            addr: SocketAddr::new(ip, 3478),
            start_us: now_us,
            elapsed_us: 0,
        }
    }

    /// 可在创建后设置免费通道配额，验证服务端真实限额与通知。
    #[must_use]
    pub fn with_free_policy(mut self, policy: FreePolicy) -> Self {
        self.relay = self.relay.with_free_policy(policy);
        self
    }

    fn pair(&self, session: [u8; 16], ttl_ms: u64) -> [Grant; 2] {
        // 票据的时间基准为此仿真创建时刻，绝不读取宿主墙钟。
        let encoded = Ticket {
            session,
            account: PUBLIC_ACCOUNT,
            vip: false,
            subject: [9; 8],
            expires_ms: ttl_ms,
        }
        .seal(FIXTURE_KEY);
        let mut ticket = [0; TICKET_LEN];
        for (byte, source) in ticket.iter_mut().zip(encoded) {
            *byte = source;
        }
        // 仿真 peer 0 是被控端；生产信令的 side 0 是主控端。
        [1, 0].map(|side| Grant {
            addr: self.addr,
            side,
            session,
            ticket,
        })
    }

    /// 媒体的两个侧别，顺序为被控、主控。发票不会预先登记端点。
    #[must_use]
    pub fn grants(&self) -> [Grant; 2] {
        self.pair([0x52; 16], MEDIA_TICKET_TTL_MS)
    }

    /// QUIC 通道有独立票据，计费身份与媒体相同。
    #[must_use]
    pub fn control_grants(&self) -> [Grant; 2] {
        self.pair([0x51; 16], TICKET_TTL_MS)
    }

    /// 接收含真实 17 字节包头的 UDP 报文，返回完整出站报文（转发或额度通知）。
    /// 空闲期间无新状态，多个 1 秒清理点可折叠到本包之前最后一个清理点。
    #[must_use]
    pub fn on_packet(
        &mut self,
        now_us: u64,
        from: SocketAddr,
        packet: &[u8],
    ) -> Vec<(SocketAddr, Vec<u8>)> {
        let Some(elapsed) = now_us.checked_sub(self.start_us) else {
            return Vec::new();
        };
        if elapsed < self.elapsed_us || packet.len() > 2048 {
            return Vec::new();
        }
        let sweep = elapsed / SWEEP_US;
        if sweep > self.elapsed_us / SWEEP_US {
            let _ = self.relay.expire(Time(sweep * SWEEP_US));
        }
        if elapsed / 10_000_000 > self.elapsed_us / 10_000_000 {
            let _ = self.relay.bill();
        }
        self.elapsed_us = elapsed;
        let to = handle(
            &mut self.relay,
            FIXTURE_KEY,
            Time(elapsed),
            from,
            packet,
            || elapsed / 1000,
        );
        let mut out = self.relay.take_notices();
        if let Some(addr) = to {
            out.push((addr, packet.to_vec()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use peerdesk_core::relay::{parse_notice, wrap, RELAY_HEADER};

    use super::*;

    #[test]
    fn separated_ports_expiry_and_wrong_source() {
        let start = 10_000_000;
        let mut sim = SimRelay::new(start, false);
        let [host, viewer] = sim.grants();
        let [control, _] = sim.control_grants();
        assert_ne!(host.session, control.session);
        let h = SocketAddr::from(([198, 18, 0, 1], 1234));
        let v = SocketAddr::from(([198, 18, 0, 2], 4567));
        let register = |g: &Grant| wrap(&g.session, g.side, &g.ticket);
        let frame = wrap(&host.session, host.side, b"rtp");
        assert!(sim.on_packet(start, h, &frame).is_empty());
        assert!(sim.on_packet(start, h, &register(&host)).is_empty());
        assert!(sim.on_packet(start, v, &register(&viewer)).is_empty());
        assert!(sim.on_packet(start, v, &frame).is_empty());
        assert_eq!(sim.on_packet(start, h, &frame), [(v, frame.clone())]);
        let later = start + 70_000_000;
        assert!(sim.on_packet(later, h, &frame).is_empty());
        assert!(sim.on_packet(later, h, &register(&control)).is_empty());
        assert!(!sim.relay.knows(&control.session));
        assert!(sim.on_packet(later, h, &register(&host)).is_empty());
        assert!(sim.relay.knows(&host.session));
        let expired = start + 121_000_000;
        assert!(sim.on_packet(expired, h, &register(&host)).is_empty());
        assert!(!sim.relay.knows(&host.session));
    }

    #[test]
    fn real_quota_notices_on_both_sides() {
        let mut sim = SimRelay::new(0, true).with_free_policy(FreePolicy {
            device_bytes: 1,
            ..FreePolicy::UNLIMITED
        });
        let [host, viewer] = sim.grants();
        assert!(host.addr.is_ipv6());
        let h = SocketAddr::from(([0u16, 0, 0, 0, 0, 0, 0, 1], 1234));
        let v = SocketAddr::from(([0u16, 0, 0, 0, 0, 0, 0, 2], 4567));
        for (addr, grant) in [(h, &host), (v, &viewer)] {
            let packet = wrap(&grant.session, grant.side, &grant.ticket);
            assert!(sim.on_packet(0, addr, &packet).is_empty());
        }
        let out = sim.on_packet(1, h, &wrap(&host.session, host.side, b"rtp"));
        assert_eq!(out.len(), 2);
        assert!(out
            .iter()
            .all(|(_, bytes)| bytes.get(RELAY_HEADER..).and_then(parse_notice).is_some()));
    }
}
