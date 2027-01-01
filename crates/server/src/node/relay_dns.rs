//! 域名只在节点解析。同一次分配的两端收到同一个数字地址，旧客户端也可用。
use peerdesk_core::cluster::Cluster;
use peerdesk_core::config::{RelayConfig, RelayEndpoint};
use peerdesk_net::service::{RelayOptions, RelayService};
use peerdesk_net::NetError;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const REFRESH: Duration = Duration::from_secs(60);

fn select(
    answers: impl Iterator<Item = SocketAddr>,
    listen: SocketAddr,
    current: Option<SocketAddr>,
) -> Option<SocketAddr> {
    let mut first = None;
    for addr in answers {
        if addr.is_ipv4() != listen.is_ipv4()
            || addr.ip().is_unspecified()
            || addr.ip().is_multicast()
            || (addr.ip().is_loopback() && !listen.ip().is_loopback())
        {
            continue;
        }
        if current == Some(addr) {
            return current;
        }
        first.get_or_insert(addr);
    }
    first
}

async fn lookup(
    host: &str,
    port: u16,
    listen: SocketAddr,
    current: Option<SocketAddr>,
) -> Result<SocketAddr, NetError> {
    let query = tokio::net::lookup_host((host, port));
    let answers = tokio::time::timeout(Duration::from_secs(4), query)
        .await
        .map_err(|_| NetError::Timeout("解析 relay_advertise"))?
        .map_err(|e| NetError::Unreachable(format!("relay_advertise {host}：{e}")))?;
    select(answers, listen, current).ok_or_else(|| {
        NetError::Unreachable(format!("relay_advertise {host} 没有与监听地址匹配的记录"))
    })
}

pub(super) async fn start(
    config: &RelayConfig,
    options: RelayOptions,
    cluster: Arc<Mutex<Cluster>>,
) -> Result<Arc<RelayService>, NetError> {
    let listen = config.listen;
    let advertised = match &config.advertise {
        Some(RelayEndpoint::Socket(addr)) => Some(*addr),
        Some(RelayEndpoint::Dns { host, port }) => Some(lookup(host, *port, listen, None).await?),
        None => None,
    };
    let relay = Arc::new(RelayService::start_with(listen, advertised, options).await?);
    if let Some(RelayEndpoint::Dns { host, port }) = config.advertise.clone() {
        let service = Arc::downgrade(&relay);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(REFRESH).await;
                let Some(relay) = service.upgrade() else {
                    return;
                };
                let current = relay.addr();
                match lookup(&host, port, listen, Some(current)).await {
                    Ok(addr) if addr != current => {
                        let mut cluster = cluster.lock().unwrap_or_else(PoisonError::into_inner);
                        relay.set_advertised_addr(addr);
                        cluster.update_me(|me| me.relay = addr.to_string());
                    }
                    Ok(_) => {}
                    Err(e) => log::warn!("刷新中继地址失败，保留上次可用地址：{e}"),
                }
            }
        });
    }
    Ok(relay)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_a_valid_answer_across_dns_reordering_and_follow_replacement() {
        let bind = SocketAddr::from(([0, 0, 0, 0], 3478));
        let a = SocketAddr::from(([192, 0, 2, 10], 3478));
        let b = SocketAddr::from(([192, 0, 2, 20], 3478));
        let local = SocketAddr::from(([127, 0, 0, 1], 3478));
        let multicast = SocketAddr::from(([224, 0, 0, 1], 3478));
        let v6 = SocketAddr::from(([0x2001, 0xdb8, 0, 0, 0, 0, 0, 1], 3478));
        assert_eq!(
            select([bind, local, multicast, v6].into_iter(), bind, None),
            None
        );
        assert_eq!(select([v6, a, b].into_iter(), bind, None), Some(a));
        assert_eq!(select([b, a].into_iter(), bind, Some(a)), Some(a));
        assert_eq!(select([b].into_iter(), bind, Some(a)), Some(b));
        assert_eq!(select([b, v6].into_iter(), v6, None), Some(v6));
    }
}
