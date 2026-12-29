//! 内置服务在实际连接时解析。保存设置、打开窗口和判断服务来源都不需要联网。
use std::fmt;
use std::net::{AddrParseError, SocketAddr};
use std::str::FromStr;
use std::time::Duration;

use super::Server;
use crate::{Link, NetError, Node};

pub const OFFICIAL_HOST: &str = "signal.peerdesk.cn";
const OFFICIAL_PORT: u16 = 443;
/// 自建服务器和直接连接沿用原来的端口。
pub const DEFAULT_PORT: u16 = 4433;

/// 官方服务和指定的套接字保持不同的身份，即使它们当前指向相同 IP。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAddr {
    Official,
    Socket(SocketAddr),
}

impl ServerAddr {
    #[must_use]
    pub const fn socket(self) -> Option<SocketAddr> {
        match self {
            Self::Official => None,
            Self::Socket(addr) => Some(addr),
        }
    }

    #[must_use]
    pub const fn port(self) -> u16 {
        match self {
            Self::Official => OFFICIAL_PORT,
            Self::Socket(addr) => addr.port(),
        }
    }

    pub(super) fn cluster_member(
        self,
        addr: SocketAddr,
        peer: &crate::Fingerprint,
        member: &crate::Fingerprint,
    ) -> Self {
        if self == Self::Official && peer == member {
            self
        } else {
            Self::Socket(addr)
        }
    }

    /// 绑定单栈端口时的选择。官方节点以 IPv4 为主，双栈端口还可使用 AAAA。
    #[must_use]
    pub const fn prefers_ipv6(self) -> bool {
        matches!(self, Self::Socket(SocketAddr::V6(_)))
    }

    #[must_use]
    pub fn is_official_host(host: &str, port: Option<u16>) -> bool {
        // 旧官方域名仅用作保存设置的别名。保留指纹，信令不再发往账号 API。
        (host.eq_ignore_ascii_case(OFFICIAL_HOST) && port.unwrap_or(OFFICIAL_PORT) == OFFICIAL_PORT)
            || (host.eq_ignore_ascii_case("api.peerdesk.cn")
                && port.unwrap_or(DEFAULT_PORT) == DEFAULT_PORT)
    }
}

impl From<SocketAddr> for ServerAddr {
    fn from(addr: SocketAddr) -> Self {
        Self::Socket(addr)
    }
}

impl fmt::Display for ServerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Official => f.write_str(OFFICIAL_HOST),
            Self::Socket(addr) => addr.fmt(f),
        }
    }
}

impl FromStr for ServerAddr {
    type Err = AddrParseError;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if Self::is_official_host(text, None)
            || text.rsplit_once(':').is_some_and(|(host, port)| {
                port.parse::<u16>()
                    .is_ok_and(|port| Self::is_official_host(host, Some(port)))
            })
        {
            return Ok(Self::Official);
        }
        text.parse::<SocketAddr>().map(Self::Socket)
    }
}

impl Server {
    pub(crate) async fn connect(&self, node: &Node) -> Result<Link, NetError> {
        let Some(addr) = self.addr.socket() else {
            return self.connect_official(node).await;
        };
        node.connect(addr, self.pin.as_ref()).await
    }

    pub(crate) async fn connect_within(
        &self,
        node: &Node,
        timeout: Duration,
    ) -> Result<Link, NetError> {
        tokio::time::timeout(timeout, self.connect(node))
            .await
            .map_err(|_| NetError::Timeout("信令连接"))?
    }

    async fn connect_official(&self, node: &Node) -> Result<Link, NetError> {
        let lookup = tokio::net::lookup_host((OFFICIAL_HOST, OFFICIAL_PORT));
        let addresses = resolve(lookup, node.local_addr()?.is_ipv6()).await?;
        self.try_addresses(node, &addresses).await
    }

    async fn try_addresses(&self, node: &Node, addresses: &[SocketAddr]) -> Result<Link, NetError> {
        let mut last = NetError::Unreachable(format!("{OFFICIAL_HOST} 没有可用地址"));
        let mut pending = addresses.iter().peekable();
        while let Some(&addr) = pending.next() {
            let pin = self.pin.as_ref();
            let result = if pending.peek().is_some() {
                node.connect_within(addr, pin, Duration::from_secs(1)).await
            } else {
                node.connect(addr, pin).await
            };
            match result {
                Err(e) if !matches!(e, NetError::PinMismatch { .. }) => last = e,
                _ => return result,
            }
        }
        Err(last)
    }
}

// 不缓存过期 IP 或解析失败。操作系统处理 DNS 缓存，重新连接时读取最新结果。
async fn resolve<I: Iterator<Item = SocketAddr>>(
    lookup: impl std::future::Future<Output = std::io::Result<I>>,
    dual_stack: bool,
) -> Result<Vec<SocketAddr>, NetError> {
    let answers = tokio::time::timeout(Duration::from_secs(2), lookup)
        .await
        .map_err(|_| NetError::Timeout("解析官方服务器"))?
        .map_err(|e| NetError::Unreachable(format!("无法解析 {OFFICIAL_HOST}：{e}")))?;
    let mut addresses = Vec::new();
    for addr in answers {
        if (dual_stack || addr.is_ipv4()) && !addresses.contains(&addr) {
            addresses.push(addr);
        }
    }
    addresses.sort_by_key(SocketAddr::is_ipv6);
    Ok(addresses)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::rendezvous::OFFICIAL_SERVER;
    use crate::Identity;
    use peerdesk_core::crypto::Policy;
    use std::future::{pending, ready};

    #[test]
    fn official_host_is_not_a_socket_or_a_custom_alias() {
        for text in [
            "signal.peerdesk.cn",
            "SIGNAL.PEERDESK.CN:443",
            "api.peerdesk.cn",
            "API.PEERDESK.CN:4433",
        ] {
            let addr = text.parse::<ServerAddr>().unwrap();
            assert_eq!(addr, OFFICIAL_SERVER.addr);
            assert_eq!(addr.port(), 443);
            assert_eq!(addr.to_string(), "signal.peerdesk.cn");
            assert_eq!(addr.socket(), None);
        }
        for text in [
            "api.peerdesk.cn:9443",
            "api.peerdesk.cn.example",
            "peerdesk.cn",
        ] {
            assert!(text.parse::<ServerAddr>().is_err());
        }
        for text in ["192.0.2.1:4433", "[::1]:5000"] {
            let addr = text.parse::<ServerAddr>().unwrap();
            assert_eq!(addr.socket(), Some(text.parse().unwrap()));
            assert_eq!(addr.to_string(), text);
            assert_ne!(addr, OFFICIAL_SERVER.addr);
        }
    }

    #[test]
    fn the_official_cluster_member_keeps_its_dns_identity() {
        let seed = OFFICIAL_SERVER.addr;
        let addr = SocketAddr::from(([192, 0, 2, 2], 4433));
        assert_eq!(seed.cluster_member(addr, &[1; 32], &[1; 32]), seed);
        assert_eq!(
            seed.cluster_member(addr, &[1; 32], &[2; 32]).socket(),
            Some(addr)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn dns_follows_socket_family_and_has_a_deadline() {
        let a = SocketAddr::from(([127, 0, 0, 1], 4433));
        let b = SocketAddr::from(([127, 0, 0, 2], 4433));
        let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 4433));
        let lookup = || ready(Ok([v6, a, a, b, v6].into_iter()));
        assert_eq!(resolve(lookup(), false).await.unwrap(), [a, b]);
        assert_eq!(resolve(lookup(), true).await.unwrap(), [a, b, v6]);
        type LookupResult = std::io::Result<std::iter::Empty<SocketAddr>>;
        let failed = LookupResult::Err(std::io::ErrorKind::NotFound.into());
        assert!(matches!(
            resolve(ready(failed), true).await,
            Err(NetError::Unreachable(_))
        ));
        assert!(matches!(
            resolve(pending::<LookupResult>(), true).await,
            Err(NetError::Timeout(_))
        ));
    }

    #[tokio::test]
    async fn address_retry_respects_the_server_pin() {
        let bind = || {
            Node::bind(
                ([127, 0, 0, 1], 0).into(),
                &Identity::generate().unwrap(),
                &Policy::recommended(),
            )
            .unwrap()
        };
        let client = bind();
        let target = bind();
        let other = bind();
        let addr = target.local_addr().unwrap();
        let server = Server {
            pin: Some(*target.fingerprint()),
            ..OFFICIAL_SERVER
        };
        assert!(matches!(
            server.try_addresses(&client, &[]).await,
            Err(NetError::Unreachable(_))
        ));
        let closed = SocketAddr::new(addr.ip(), 0);
        let link = server
            .try_addresses(&client, &[closed, addr])
            .await
            .unwrap();
        assert_eq!(link.peer_fingerprint(), target.fingerprint());
        assert!(matches!(
            server
                .try_addresses(&client, &[other.local_addr().unwrap(), addr])
                .await,
            Err(NetError::PinMismatch { .. })
        ));
    }
}
