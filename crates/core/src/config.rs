//! 客户端与服务端的配置文件（TOML）。未知字段一律报错，避免拼写错误被悄悄忽略。

use serde::Deserialize;
use std::net::SocketAddr;
use std::path::PathBuf;

use crate::crypto::{Policy, Suite};
use crate::proto::MAX_REGION_LEN;
use crate::region::{is_lan_ip, Candidate, NodeId};
use crate::Error;

/// 加密配置。`preset` 与 `suites` 二选一，都不写时用推荐预设。
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CryptoConfig {
    /// 预设：`recommended`、`fips`、`none`。
    #[serde(default)]
    pub preset: Option<String>,
    /// 自定义套件列表，按偏好排列。
    #[serde(default)]
    pub suites: Vec<String>,
}

impl CryptoConfig {
    /// 解析成策略。
    pub fn policy(&self) -> Result<Policy, Error> {
        match (&self.preset, self.suites.is_empty()) {
            (Some(_), false) => Err(Error::Config(
                "crypto.preset 与 crypto.suites 只能写一个".into(),
            )),
            (Some(preset), true) => Policy::preset(preset),
            (None, true) => Ok(Policy::recommended()),
            (None, false) => {
                let suites = self
                    .suites
                    .iter()
                    .map(|name| Suite::parse(name))
                    .collect::<Result<Vec<_>, _>>()?;
                Policy::custom(&suites)
            }
        }
    }
}

fn check_region(field: &str, region: &str) -> Result<(), Error> {
    if region.is_empty() || region.len() > MAX_REGION_LEN {
        return Err(Error::Config(format!(
            "{field} 必须是 1 到 {MAX_REGION_LEN} 字节的区域名"
        )));
    }
    Ok(())
}

fn check_addr(field: &str, addr: &str) -> Result<SocketAddr, Error> {
    addr.parse()
        .map_err(|_| Error::Config(format!("{field} 不是合法的 地址:端口：{addr}")))
}

/// 客户端配置里的一台服务器。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerEntry {
    /// 地址，`IP:端口`。
    pub addr: String,
    /// 所在区域。
    pub region: String,
    /// 强制视为内网。地址本身是内网地址时会自动识别，无需设置。
    #[serde(default)]
    pub lan: bool,
}

/// 客户端配置。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientConfig {
    /// 本机所在区域。
    pub region: String,
    /// 本区域没有可用服务器时，依次尝试的区域。
    #[serde(default)]
    pub region_fallback: Vec<String>,
    /// 可用的服务器。
    #[serde(default)]
    pub servers: Vec<ServerEntry>,
    /// 加密配置。
    #[serde(default)]
    pub crypto: CryptoConfig,
}

impl ClientConfig {
    /// 解析并校验。
    pub fn from_toml(text: &str) -> Result<Self, Error> {
        let cfg: Self = toml::from_str(text).map_err(|e| Error::Config(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), Error> {
        check_region("region", &self.region)?;
        for region in &self.region_fallback {
            check_region("region_fallback", region)?;
        }
        for server in &self.servers {
            check_region("servers.region", &server.region)?;
            check_addr("servers.addr", &server.addr)?;
        }
        self.crypto.policy().map(|_| ())
    }

    /// 把服务器列表转成候选节点，节点标识是它在列表中的序号。内网地址自动标记。
    #[must_use]
    pub fn candidates(&self) -> Vec<Candidate> {
        self.servers
            .iter()
            .zip(0u64..)
            .map(|(server, index)| Candidate {
                id: NodeId(index),
                region: server.region.clone(),
                lan: server.lan
                    || server
                        .addr
                        .parse::<SocketAddr>()
                        .is_ok_and(|a| is_lan_ip(a.ip())),
                rtt_ms: None,
                load_permille: 0,
                healthy: true,
            })
            .collect()
    }
}

/// 服务端配置。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// 节点标识，集群内唯一，不能为 0。
    pub node_id: u64,
    /// 所在区域。
    pub region: String,
    /// 管理页面与接口的监听地址。
    pub http_listen: String,
    /// 集群心跳的监听地址（UDP）。
    pub cluster_listen: String,
    /// 其他节点用来联系本节点的地址。
    pub advertise: String,
    /// 启动时已知的其他节点地址。
    #[serde(default)]
    pub peers: Vec<String>,
    /// 集群共享密钥。设置后节点之间的心跳带认证，没有这个密钥的机器无法加入或干扰集群。
    /// 所有节点必须相同，至少 16 个字符。不设置时心跳没有认证，只能用于受信任的内网。
    #[serde(default)]
    pub cluster_secret: Option<String>,
    /// 本区域过载时，客户端依次溢出到的区域。
    #[serde(default)]
    pub region_fallback: Vec<String>,
    /// 信令的监听地址（UDP，QUIC）。不写时不提供信令。
    #[serde(default)]
    pub signal_listen: Option<String>,
    /// 迁移时保留的旧信令端口，与主端口共享身份和登记表。
    #[serde(default)]
    pub signal_compat_listen: Option<String>,
    /// 中继的监听地址（UDP）。需要同时开启信令。
    #[serde(default)]
    pub relay_listen: Option<String>,
    /// 告诉客户端的中继地址（服务器在 NAT 或负载均衡后面时填公网地址）。不写时用实际监听地址。
    #[serde(default)]
    pub relay_advertise: Option<String>,
    /// 保存服务器身份（证书和私钥）的目录。开启信令时必须设置。
    #[serde(default)]
    pub data_dir: Option<String>,
    /// 应用内更新的目录：运营者把安装包和它旁边的清单拷进来，客户端就会下载更新。
    /// 不写时用 `<data_dir>/updates`；目录不存在时服务器启动时创建。
    #[serde(default)]
    pub update_dir: Option<String>,
    /// 客户端连接本节点信令的公网地址（集群里的其他节点把它告诉客户端，用于故障切换）。
    /// 不写时用 signal_listen（监听在“所有地址”上时，客户端只能用自己配置的地址连本节点）。
    #[serde(default)]
    pub signal_advertise: Option<String>,
    /// 本节点在集群里的角色：free（免费集群，默认）或 paid（付费集群，会员优先走）。
    #[serde(default)]
    pub role: crate::cluster::Role,
    /// 计费密钥：签发和验证会员账户令牌、中继票据。集群里所有节点必须相同，至少 16 个字符。
    /// 不写时用 cluster_secret；两个都没有时只有本节点自己签发的中继票据有效（单机部署）。
    #[serde(default)]
    pub billing_secret: Option<String>,
    /// 管理令牌：管理中心的写操作（加入节点、签发会员令牌）要带上它。不写时不能做写操作。
    #[serde(default)]
    pub admin_token: Option<String>,
    /// 中继流量单价（分/GB），只用于管理中心显示费用。
    #[serde(default)]
    pub relay_price_cents_per_gb: u64,
    /// 免费通道的统计窗口（秒），默认 600（10 分钟）。
    #[serde(default = "default_free_window")]
    pub free_window_secs: u64,
    /// 免费通道每台设备每个窗口最多转发多少 MB，默认 200；0 表示不限。
    #[serde(default = "default_free_device_mb")]
    pub free_device_mb: u64,
    /// 免费通道每个公网 IP 每个窗口最多转发多少 MB，默认 600；0 表示不限。
    #[serde(default = "default_free_ip_mb")]
    pub free_ip_mb: u64,
    /// 付费节点的负载（千分比）超过这个值就算“不够用”，会员改用免费节点。默认 900。
    #[serde(default = "default_paid_load_limit")]
    pub paid_load_limit_permille: u16,
    /// 本节点中继的带宽（Mbps），用来算负载；0 表示按会话数算（每 100 个会话算满）。
    #[serde(default)]
    pub relay_capacity_mbps: u64,
    /// 记账间隔（毫秒），默认 10000：中继用量每隔这么久写进账本、报告给其他节点，
    /// 进程崩溃最多丢这么久的用量。
    #[serde(default = "default_bill_every")]
    pub bill_every_ms: u64,
    /// 加密配置。
    #[serde(default)]
    pub crypto: CryptoConfig,
}

const fn default_free_window() -> u64 {
    600
}
const fn default_free_device_mb() -> u64 {
    200
}
const fn default_free_ip_mb() -> u64 {
    600
}
const fn default_bill_every() -> u64 {
    10_000
}
const fn default_paid_load_limit() -> u16 {
    900
}

/// 解析好的信令配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalConfig {
    /// 信令的监听地址。
    pub listen: SocketAddr,
    /// 可选的第二个信令监听地址，用来接入旧客户端。
    pub compat_listen: Option<SocketAddr>,
    /// 保存服务器身份的目录。
    pub data_dir: PathBuf,
    /// 更新目录：配置的 `update_dir`，没写时是 `data_dir/updates`。
    pub update_dir: PathBuf,
    /// 中继；`None` 表示不提供。
    pub relay: Option<RelayConfig>,
}

/// 只校验语法，不在读取配置时发起网络请求。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayEndpoint {
    Socket(SocketAddr),
    Dns { host: String, port: u16 },
}

impl RelayEndpoint {
    fn parse(value: &str, default_port: u16) -> Result<Self, Error> {
        if let Ok(addr) = value.parse::<SocketAddr>() {
            return Ok(Self::Socket(addr));
        }
        let invalid = || Error::Config("relay_advertise 需要有效域名或 IP:端口".into());
        let (host, port) = match value.rsplit_once(':') {
            Some((name, digits)) if digits.bytes().all(|b| b.is_ascii_digit()) => {
                (name, digits.parse::<u16>().map_err(|_| invalid())?)
            }
            Some(_) => return Err(invalid()),
            None => (value, default_port),
        };
        let label_ok = |label: &str| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        if port == 0
            || host.len() > 253
            || (!host.contains('.') && !host.eq_ignore_ascii_case("localhost"))
            || !host.split('.').all(label_ok)
            || !host
                .rsplit('.')
                .next()
                .is_some_and(|tld| tld.bytes().any(|b| b.is_ascii_alphabetic()))
        {
            return Err(invalid());
        }
        Ok(Self::Dns {
            host: host.to_owned(),
            port,
        })
    }
}

/// 解析好的中继配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayConfig {
    /// 监听地址。
    pub listen: SocketAddr,
    /// 告诉客户端的地址；`None` 表示用实际监听地址。
    pub advertise: Option<RelayEndpoint>,
}

impl ServerConfig {
    /// 信令和中继的配置。没有开启信令时返回 `None`。
    pub fn signal(&self) -> Result<Option<SignalConfig>, Error> {
        let addr = |field: &str, value: &Option<String>| {
            value.as_deref().map(|a| check_addr(field, a)).transpose()
        };
        let relay = match (
            addr("relay_listen", &self.relay_listen)?,
            self.relay_advertise.as_deref(),
        ) {
            (Some(listen), advertise) => Some(RelayConfig {
                listen,
                advertise: advertise
                    .map(|value| RelayEndpoint::parse(value, listen.port()))
                    .transpose()?,
            }),
            (None, Some(_)) => {
                return Err(Error::Config("relay_advertise 需要 relay_listen".into()))
            }
            (None, None) => None,
        };
        let compat_listen = addr("signal_compat_listen", &self.signal_compat_listen)?;
        let Some(listen) = addr("signal_listen", &self.signal_listen)? else {
            if compat_listen.is_some() {
                return Err(Error::Config(
                    "signal_compat_listen 需要 signal_listen".into(),
                ));
            }
            return match relay {
                Some(_) => Err(Error::Config("relay_listen 需要 signal_listen".into())),
                None => Ok(None),
            };
        };
        let data_dir = self
            .data_dir
            .as_ref()
            .ok_or_else(|| Error::Config("开启信令时必须设置 data_dir（保存服务器身份）".into()))?;
        let data_dir = PathBuf::from(data_dir);
        if compat_listen.is_some_and(|extra| extra == listen || extra.port() == 0) {
            return Err(Error::Config(
                "signal_compat_listen 应指定不同的有效监听地址".into(),
            ));
        }
        Ok(Some(SignalConfig {
            listen,
            compat_listen,
            update_dir: self
                .update_dir
                .as_ref()
                .map_or_else(|| data_dir.join("updates"), PathBuf::from),
            data_dir,
            relay,
        }))
    }

    /// 签发会员令牌和中继票据用的密钥：billing_secret，没有时用 cluster_secret。
    #[must_use]
    pub fn billing_key(&self) -> Option<&[u8]> {
        self.billing_secret
            .as_deref()
            .or(self.cluster_secret.as_deref())
            .map(str::as_bytes)
    }

    /// 免费通道的额度。
    #[must_use]
    pub fn free_policy(&self) -> crate::relay::FreePolicy {
        crate::relay::FreePolicy {
            window_us: self.free_window_secs.saturating_mul(1_000_000),
            device_bytes: self.free_device_mb.saturating_mul(1_000_000),
            ip_bytes: self.free_ip_mb.saturating_mul(1_000_000),
        }
    }

    /// 解析并校验。
    pub fn from_toml(text: &str) -> Result<Self, Error> {
        let cfg: Self = toml::from_str(text).map_err(|e| Error::Config(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<(), Error> {
        if self.node_id == 0 {
            return Err(Error::Config("node_id 不能为 0".into()));
        }
        check_region("region", &self.region)?;
        for region in &self.region_fallback {
            check_region("region_fallback", region)?;
        }
        check_addr("http_listen", &self.http_listen)?;
        if let Some(a) = &self.signal_advertise {
            check_addr("signal_advertise", a)?;
        }
        if self.billing_secret.as_ref().is_some_and(|s| s.len() < 16) {
            return Err(Error::Config("billing_secret 至少 16 个字符".into()));
        }
        if self.admin_token.as_ref().is_some_and(|s| s.len() < 16) {
            return Err(Error::Config("admin_token 至少 16 个字符".into()));
        }
        if self.bill_every_ms == 0 {
            return Err(Error::Config("bill_every_ms 不能为 0".into()));
        }
        if self.free_window_secs == 0 {
            return Err(Error::Config("free_window_secs 不能为 0".into()));
        }
        check_addr("cluster_listen", &self.cluster_listen)?;
        check_addr("advertise", &self.advertise)?;
        for peer in &self.peers {
            check_addr("peers", peer)?;
        }
        if self
            .cluster_secret
            .as_ref()
            .is_some_and(|s| s.len() < crate::cluster::MIN_SECRET_LEN)
        {
            return Err(Error::Config(format!(
                "cluster_secret 至少 {} 个字符",
                crate::cluster::MIN_SECRET_LEN
            )));
        }
        self.signal()?;
        self.crypto.policy().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: &str = r#"
region = "us-east"
region_fallback = ["us-west", "eu"]

[[servers]]
addr = "203.0.113.10:4433"
region = "us-east"

[[servers]]
addr = "192.168.1.20:4433"
region = "office"

[[servers]]
addr = "198.51.100.7:4433"
region = "eu"
lan = true

[crypto]
suites = ["chacha20-poly1305", "aes-256-gcm"]
"#;

    const SERVER: &str = r#"
node_id = 1
region = "us-east"
http_listen = "0.0.0.0:8080"
cluster_listen = "0.0.0.0:7946"
advertise = "10.0.0.1:7946"
peers = ["10.0.0.2:7946"]
region_fallback = ["us-west"]

[crypto]
preset = "fips"
"#;

    #[test]
    fn client_config_parses() {
        let cfg = ClientConfig::from_toml(CLIENT).unwrap();
        assert_eq!(cfg.region, "us-east");
        assert_eq!(
            cfg.crypto.policy().unwrap().suites(),
            &[Suite::ChaCha20Poly1305, Suite::Aes256Gcm]
        );
        let c = cfg.candidates();
        assert_eq!(c.len(), 3);
        assert!(!c[0].lan);
        assert!(c[1].lan, "内网地址自动识别");
        assert!(c[2].lan, "配置里强制指定");
        assert_eq!(c[2].id, NodeId(2));
    }

    #[test]
    fn domain_entry_config_accepts_hostnames_but_rejects_bad_routes() {
        let node = format!("signal_listen = \"0.0.0.0:443\"\ndata_dir = \"/tmp/test\"\nrelay_listen = \"0.0.0.0:3478\"\n{SERVER}");
        for advertised in ["relay.peerdesk.cn", "east.relay.example:5349"] {
            let text = format!("relay_advertise = \"{advertised}\"\n{node}");
            let signal = ServerConfig::from_toml(&text)
                .unwrap()
                .signal()
                .unwrap()
                .unwrap();
            let (host, port) = if advertised == "relay.peerdesk.cn" {
                ("relay.peerdesk.cn", 3478)
            } else {
                ("east.relay.example", 5349)
            };
            assert_eq!(
                signal.relay.unwrap().advertise,
                Some(RelayEndpoint::Dns {
                    host: host.into(),
                    port
                })
            );
        }
        for invalid in [
            "x",
            "relay..cn",
            "-a.cn",
            "a-.cn",
            "a.cn:0",
            "a.cn:65536",
            "https://a.cn",
            "a.cn/path",
            "a.cn:",
            "a.cn:+443",
            "127.0.0.999",
        ] {
            assert!(
                server_err(&format!("relay_advertise = \"{invalid}\"\n{node}"))
                    .contains("relay_advertise")
            );
        }
        for invalid in ["0.0.0.0:443", "bad"] {
            assert!(
                server_err(&format!("signal_compat_listen = \"{invalid}\"\n{node}"))
                    .contains("signal_compat_listen")
            );
        }
        assert!(server_err(&format!(
            "signal_compat_listen = \"0.0.0.0:4433\"\n{SERVER}"
        ))
        .contains("signal_compat_listen"));
    }

    #[test]
    fn server_config_parses() {
        let cfg = ServerConfig::from_toml(SERVER).unwrap();
        assert_eq!(cfg.node_id, 1);
        assert_eq!(cfg.peers, vec!["10.0.0.2:7946"]);
        assert_eq!(cfg.crypto.policy().unwrap(), Policy::fips());
    }

    #[test]
    fn minimal_configs_use_defaults() {
        let cfg = ClientConfig::from_toml("region = \"x\"").unwrap();
        assert!(cfg.servers.is_empty());
        assert_eq!(cfg.crypto.policy().unwrap(), Policy::recommended());
        assert!(cfg.candidates().is_empty());
    }

    fn client_err(text: &str) -> String {
        let err = ClientConfig::from_toml(text).unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{err:?}");
        err.to_string()
    }

    fn server_err(text: &str) -> String {
        let err = ServerConfig::from_toml(text).unwrap_err();
        assert!(matches!(err, Error::Config(_)), "{err:?}");
        err.to_string()
    }

    #[test]
    fn client_config_errors() {
        assert!(!client_err("not toml =").is_empty());
        assert!(!client_err("").is_empty()); // 缺少 region
        assert!(client_err("region = \"\"").contains("region"));
        assert!(client_err(&format!("region = \"{}\"", "r".repeat(33))).contains("region"));
        assert!(client_err("region = \"x\"\ntypo = 1").contains("typo"));
        assert!(client_err("region = \"x\"\nregion_fallback = [\"\"]").contains("region_fallback"));
        assert!(
            client_err("region = \"x\"\n[[servers]]\naddr = \"nope\"\nregion = \"x\"")
                .contains("servers.addr")
        );
        assert!(
            client_err("region = \"x\"\n[[servers]]\naddr = \"1.2.3.4:1\"\nregion = \"\"")
                .contains("servers.region")
        );
        assert!(
            client_err("region = \"x\"\n[crypto]\npreset = \"fips\"\nsuites = [\"none\"]")
                .contains("只能写一个")
        );
        assert!(client_err("region = \"x\"\n[crypto]\npreset = \"weird\"").contains("weird"));
        assert_eq!(
            ClientConfig::from_toml("region = \"x\"\n[crypto]\nsuites = [\"rot13\"]"),
            Err(Error::UnknownSuiteName("rot13".into()))
        );
    }

    #[test]
    fn server_config_errors() {
        assert!(!server_err("node_id = \"one\"").is_empty());
        assert!(server_err(&SERVER.replace("node_id = 1", "node_id = 0")).contains("node_id"));
        assert!(server_err(&SERVER.replace("\"us-east\"", "\"\"")).contains("region"));
        assert!(server_err(&SERVER.replace("[\"us-west\"]", "[\"\"]")).contains("region_fallback"));
        assert!(server_err(&SERVER.replace("0.0.0.0:8080", "x")).contains("http_listen"));
        assert!(server_err(&SERVER.replace("0.0.0.0:7946", "x")).contains("cluster_listen"));
        assert!(server_err(&SERVER.replace("10.0.0.1:7946", "x")).contains("advertise"));
        assert!(server_err(&SERVER.replace("10.0.0.2:7946", "x")).contains("peers"));
        assert!(server_err(&SERVER.replace("fips", "nope")).contains("nope"));
        let short = format!("cluster_secret = \"short\"\n{SERVER}");
        assert!(server_err(&short).contains("cluster_secret"));
        // 计费、管理、记账相关的配置检查
        for (line, key) in [
            ("signal_advertise = \"x\"", "signal_advertise"),
            ("billing_secret = \"short\"", "billing_secret"),
            ("admin_token = \"short\"", "admin_token"),
            ("bill_every_ms = 0", "bill_every_ms"),
            ("free_window_secs = 0", "free_window_secs"),
        ] {
            assert!(
                server_err(&format!("{line}\n{SERVER}")).contains(key),
                "{line}"
            );
        }
        let ok = format!("cluster_secret = \"0123456789abcdef\"\n{SERVER}");
        assert_eq!(
            ServerConfig::from_toml(&ok)
                .unwrap()
                .cluster_secret
                .as_deref(),
            Some("0123456789abcdef")
        );
    }

    #[test]
    fn signal_and_relay_config() {
        // 不写信令：不开启，data_dir 单独写也无妨
        let cfg = ServerConfig::from_toml(&format!("data_dir = \"d\"\n{SERVER}")).unwrap();
        assert_eq!(cfg.signal().unwrap(), None);
        // 只有信令
        let only =
            format!("signal_listen = \"0.0.0.0:4433\"\ndata_dir = \"/var/lib/pd\"\n{SERVER}");
        let signal = ServerConfig::from_toml(&only)
            .unwrap()
            .signal()
            .unwrap()
            .unwrap();
        assert_eq!(signal.listen, "0.0.0.0:4433".parse().unwrap());
        assert_eq!(signal.data_dir, PathBuf::from("/var/lib/pd"));
        // 更新目录：没写时在数据目录下，写了就用写的
        assert_eq!(
            signal.update_dir,
            PathBuf::from("/var/lib/pd").join("updates")
        );
        let custom = ServerConfig::from_toml(&format!("update_dir = \"/srv/up\"\n{only}"))
            .unwrap()
            .signal()
            .unwrap()
            .unwrap();
        assert_eq!(custom.update_dir, PathBuf::from("/srv/up"));
        assert_eq!(signal.relay, None);
        // 信令加中继，中继有对外地址
        let full = format!(
            "relay_listen = \"0.0.0.0:3478\"\nrelay_advertise = \"203.0.113.5:3478\"\n{only}"
        );
        let relay = ServerConfig::from_toml(&full)
            .unwrap()
            .signal()
            .unwrap()
            .unwrap()
            .relay;
        assert_eq!(
            relay,
            Some(RelayConfig {
                listen: "0.0.0.0:3478".parse().unwrap(),
                advertise: Some(RelayEndpoint::Socket("203.0.113.5:3478".parse().unwrap())),
            })
        );
        // 错误
        let no_dir = format!("signal_listen = \"0.0.0.0:4433\"\n{SERVER}");
        assert!(server_err(&no_dir).contains("data_dir"));
        assert!(server_err(&only.replace("0.0.0.0:4433", "x")).contains("signal_listen"));
        assert!(server_err(&full.replace("0.0.0.0:3478", "x")).contains("relay_listen"));
        assert!(server_err(&full.replace("203.0.113.5:3478", "x")).contains("relay_advertise"));
        let relay_alone = format!("relay_listen = \"0.0.0.0:3478\"\n{SERVER}");
        assert!(server_err(&relay_alone).contains("relay_listen 需要 signal_listen"));
        // 仓库里的示例配置必须有效
        let example = include_str!("../../../config/server.example.toml");
        let signal = ServerConfig::from_toml(example)
            .unwrap()
            .signal()
            .unwrap()
            .unwrap();
        assert!(signal.relay.unwrap().advertise.is_some());
        assert!(
            ClientConfig::from_toml(include_str!("../../../config/client.example.toml")).is_ok()
        );
        let advertise_alone = format!("relay_advertise = \"1.2.3.4:5\"\n{SERVER}");
        assert!(server_err(&advertise_alone).contains("relay_advertise 需要 relay_listen"));
    }
}
