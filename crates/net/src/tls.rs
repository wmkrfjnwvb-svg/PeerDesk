//! TLS 1.3 配置：把加密策略映射成密码套件，证书校验改为“验证签名，信任由上层按指纹决定”。

use std::sync::Arc;
use std::time::Duration;

use peerdesk_core::crypto::{Policy, Suite};
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::crypto::ring::cipher_suite::{
    TLS13_AES_128_GCM_SHA256, TLS13_AES_256_GCM_SHA384, TLS13_CHACHA20_POLY1305_SHA256,
};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::SupportedCipherSuite;

use crate::tls_verifier::AnyCertificate;

use crate::{Identity, NetError};

/// 应用层协议名。
const ALPN: &[u8] = b"peerdesk/1";
/// 连接空闲多久后断开（毫秒）。
const IDLE_TIMEOUT_MS: u32 = 10_000;
/// QUIC 包的长度上限（字节）。
const MAX_UDP_PAYLOAD: u16 = 1400;
/// 保活间隔。
const KEEP_ALIVE: Duration = Duration::from_secs(2);
/// 数据报接收缓冲：应用读得慢时最旧的数据报被丢弃。
const DATAGRAM_BUFFER: usize = 4 * 1024 * 1024;
/// 数据报发送缓冲。QUIC 层不限速（见 [`crate::safety`]）时数据报交过去就发出，这里不该积压；
/// 万一积压（安全网拦住了），最多积这么多，满了丢最旧的（新帧优先），不让本机排出几秒的队。
/// 以前是 4 MB：1.5 Mbps 下能积 20 秒（K-pipeline.md P1）。
const DATAGRAM_SEND_BUFFER: usize = 512 * 1024;

fn tls_suite(suite: Suite) -> Option<SupportedCipherSuite> {
    match suite {
        Suite::Aes256Gcm => Some(TLS13_AES_256_GCM_SHA384),
        Suite::ChaCha20Poly1305 => Some(TLS13_CHACHA20_POLY1305_SHA256),
        Suite::Aes128Gcm => Some(TLS13_AES_128_GCM_SHA256),
        // QUIC 强制加密，没有对应的密码套件。
        Suite::None => None,
    }
}

/// 按策略构造加密提供者：只包含策略允许的套件，顺序即偏好。
fn provider_for(policy: &Policy) -> Result<Arc<CryptoProvider>, NetError> {
    let cipher_suites: Vec<SupportedCipherSuite> = policy
        .suites()
        .iter()
        .filter_map(|s| tls_suite(*s))
        .collect();
    if cipher_suites.is_empty() {
        return Err(NetError::Tls(
            "QUIC 传输强制加密：加密策略里至少要有一个加密套件".into(),
        ));
    }
    Ok(Arc::new(CryptoProvider {
        cipher_suites,
        ..rustls::crypto::ring::default_provider()
    }))
}

fn tls_err(what: &str, e: impl std::fmt::Display) -> NetError {
    NetError::Tls(format!("{what}：{e}"))
}

/// QUIC 的初始包固定用 AES-128-GCM 保护，密钥由公开的连接标识导出，不提供保密性，
/// 所以它不受加密策略约束；真正的会话密钥只用策略允许的套件。
fn initial_suite() -> Result<rustls::quic::Suite, NetError> {
    TLS13_AES_128_GCM_SHA256
        .tls13()
        .and_then(|suite| suite.quic_suite())
        .ok_or(NetError::Protocol("加密库缺少 QUIC 初始包所需的套件"))
}

/// 握手时的往返时间估计。
const INITIAL_RTT: Duration = Duration::from_millis(100);

/// QUIC 参数按用途调。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tuning {
    /// quinn 的默认窗口：每条流 1.25 MB，整条连接不限。
    Default,
    /// 只传文件的连接（控制端）：每条流 [`FILE_STREAM_WINDOW`]，整条连接先限在 [`FILE_HANDSHAKE_WINDOW`]，
    /// 文件只走一条流，所以文件流能用的窗口和以前一样；对端是会限速的新版本时再放大到
    /// [`FILE_CONNECTION_WINDOW`]（[`crate::node::Link::open_file_window`]）。老的被控端不限速，
    /// 窗口一放大，排队会顶到瓶颈的上限（docs/research/F4-flow-control.md）。
    ///
    /// 和以前不同的一点：握手时整条连接有了上限，文件流占满窗口而控制端又暂时不读时，别的流（控制流、
    /// 列目录的回复）要等它读走一些才能收。以前整条连接不限，别的流不受影响。控制端读文件流是连续的，
    /// 实际只差一次读的时间。
    FileTransfer,
}

/// quinn 默认的单流接收窗口（`quinn-proto` 0.11 `TransportConfig::default`：12.5 MB/s × 100 ms）。
pub const DEFAULT_STREAM_WINDOW: u32 = 1_250_000;

/// 文件连接的单流接收窗口：200 Mbps × 100 ms = 2.5 MB，留一倍。
pub const FILE_STREAM_WINDOW: u32 = 5_000_000;

/// 留给文件流以外（控制流、文件管理的请求）的余量。
const OTHER_STREAMS: u32 = 64 * 1024;

/// 文件连接握手时整条连接的接收窗口：文件流能用的和以前一样（1.25 MB），窗口更新的节奏也一样
/// （quinn 按窗口的 1/8 发更新）。不能再加余量给别的流：单流窗口比它大，文件流会把余量也占掉，
/// 余量只让文件流比以前多发，对老被控端就不是“和以前一样”了。
pub const FILE_HANDSHAKE_WINDOW: u32 = DEFAULT_STREAM_WINDOW;

/// 文件连接协商出 `Caps::FLOW` 以后整条连接的接收窗口：比单流窗口多出的部分文件流用不了，留给别的流。
pub const FILE_CONNECTION_WINDOW: u32 = FILE_STREAM_WINDOW + OTHER_STREAMS;

fn transport(tuning: Tuning) -> Arc<quinn::TransportConfig> {
    // 包长上限留出余量：经中继时每个包前面还要加中继包头，不能超过常见链路的 MTU。
    let mut mtu = quinn::MtuDiscoveryConfig::default();
    mtu.upper_bound(MAX_UDP_PAYLOAD);
    let mut transport = quinn::TransportConfig::default();
    transport
        .max_idle_timeout(Some(quinn::IdleTimeout::from(quinn::VarInt::from_u32(
            IDLE_TIMEOUT_MS,
        ))))
        .keep_alive_interval(Some(KEEP_ALIVE))
        // 还没测到往返时间时按 100 毫秒估计（默认 333 毫秒）：打洞和中继刚接通时第一个握手包
        // 常常被丢（对方还没打开 NAT 或还没接上中继），这样约 0.3 秒就重发，而不是约 1 秒。
        .initial_rtt(INITIAL_RTT)
        .datagram_receive_buffer_size(Some(DATAGRAM_BUFFER))
        .datagram_send_buffer_size(DATAGRAM_SEND_BUFFER)
        .mtu_discovery_config(Some(mtu))
        .congestion_controller_factory(congestion(std::env::var("PEERDESK_CC").ok().as_deref()));
    match tuning {
        Tuning::Default => {}
        Tuning::FileTransfer => {
            transport
                .stream_receive_window(quinn::VarInt::from_u32(FILE_STREAM_WINDOW))
                .receive_window(quinn::VarInt::from_u32(FILE_HANDSHAKE_WINDOW));
        }
    }
    Arc::new(transport)
}

/// QUIC 层的拥塞控制。画面和输入的码率由我们自己的实时层决定，这里只是安全网（见 [`crate::safety`]）。
/// 以前默认 BBR（Cubic、NewReno 把随机丢包当拥塞，8 秒一帧都没送到），但 BBR 会和媒体层的码率控制打架
/// （K-pipeline.md P1）。`PEERDESK_CC` 可换成 bbr、cubic、newreno 做对照。
fn congestion(name: Option<&str>) -> Arc<dyn quinn::congestion::ControllerFactory + Send + Sync> {
    match name {
        Some("bbr") => Arc::new(quinn::congestion::BbrConfig::default()),
        Some("cubic") => Arc::new(quinn::congestion::CubicConfig::default()),
        Some("newreno") => Arc::new(quinn::congestion::NewRenoConfig::default()),
        Some(_) | None => Arc::new(crate::safety::SafetyNetConfig),
    }
}

/// 构造一对 QUIC 配置：作为被连接方和作为发起方（打洞时被控端可能主动连控制端，两边都要调）。
pub(crate) fn configs(
    identity: &Identity,
    policy: &Policy,
    tuning: Tuning,
) -> Result<(quinn::ServerConfig, quinn::ClientConfig), NetError> {
    let provider = provider_for(policy)?;
    let verifier = Arc::new(AnyCertificate::new(Arc::clone(&provider)));
    let chain = vec![CertificateDer::from(identity.cert_der().to_vec())];
    let key = || PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der().to_vec()));
    let versions = [&rustls::version::TLS13];

    let mut server = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&versions)
        .map_err(|e| tls_err("TLS 版本配置失败", e))?
        .with_client_cert_verifier(verifier.clone())
        .with_single_cert(chain.clone(), key())
        .map_err(|e| tls_err("加载证书失败", e))?;
    server.alpn_protocols = vec![ALPN.to_vec()];
    // 套件按被连接方（被控端）的偏好选，与核心库的协商规则一致。
    server.ignore_client_order = true;

    let mut client = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&versions)
        .map_err(|e| tls_err("TLS 版本配置失败", e))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(chain, key())
        .map_err(|e| tls_err("加载证书失败", e))?;
    client.alpn_protocols = vec![ALPN.to_vec()];

    let transport = transport(tuning);
    let quic_server = QuicServerConfig::with_initial(Arc::new(server), initial_suite()?)
        .map_err(|e| tls_err("QUIC 配置失败", e))?;
    let mut server_config = quinn::ServerConfig::with_crypto(Arc::new(quic_server));
    server_config.transport_config(Arc::clone(&transport));

    let quic_client = QuicClientConfig::with_initial(Arc::new(client), initial_suite()?)
        .map_err(|e| tls_err("QUIC 配置失败", e))?;
    let mut client_config = quinn::ClientConfig::new(Arc::new(quic_client));
    client_config.transport_config(transport);
    Ok((server_config, client_config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_maps_to_cipher_suites_in_order() {
        let p = provider_for(&Policy::recommended()).unwrap();
        assert_eq!(
            p.cipher_suites,
            vec![
                TLS13_AES_256_GCM_SHA384,
                TLS13_CHACHA20_POLY1305_SHA256,
                TLS13_AES_128_GCM_SHA256
            ]
        );
        let custom = Policy::custom(&[Suite::None, Suite::ChaCha20Poly1305]).unwrap();
        assert_eq!(
            provider_for(&custom).unwrap().cipher_suites,
            vec![TLS13_CHACHA20_POLY1305_SHA256]
        );
        assert!(matches!(
            provider_for(&Policy::none()),
            Err(NetError::Tls(_))
        ));
    }

    #[test]
    fn configs_build_for_every_encrypted_policy() {
        let identity = Identity::generate().unwrap();
        for suite in [Suite::Aes128Gcm, Suite::Aes256Gcm, Suite::ChaCha20Poly1305] {
            let policy = Policy::custom(&[suite]).unwrap();
            assert!(
                configs(&identity, &policy, Tuning::Default).is_ok(),
                "{suite}"
            );
        }
        assert!(configs(&identity, &Policy::fips(), Tuning::FileTransfer).is_ok());
        assert!(configs(&identity, &Policy::none(), Tuning::Default).is_err());
    }

    #[test]
    fn file_connections_start_with_the_old_connection_window() {
        // 握手时文件流能用的和以前（quinn 默认的单流窗口）一样，放大以后是新的单流窗口，余量留给别的流
        assert_eq!(DEFAULT_STREAM_WINDOW, 1_250_000);
        assert_eq!(FILE_HANDSHAKE_WINDOW, DEFAULT_STREAM_WINDOW);
        assert_eq!(FILE_CONNECTION_WINDOW - OTHER_STREAMS, FILE_STREAM_WINDOW);
        let _ = transport(Tuning::FileTransfer);
    }
}

#[cfg(test)]
mod cc_tests {
    use super::*;

    #[test]
    fn every_congestion_choice_builds() {
        for name in [
            None,
            Some("cubic"),
            Some("newreno"),
            Some("bbr"),
            Some("other"),
        ] {
            let _ = congestion(name);
        }
    }
}
