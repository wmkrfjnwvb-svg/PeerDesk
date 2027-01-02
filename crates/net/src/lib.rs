//! PeerDesk 网络层：把核心库的协议跑在真实的 QUIC 连接上。
//!
//! - 视频、输入走 QUIC 不可靠数据报；控制消息和文件走 QUIC 可靠流。
//! - 每台设备有一张自签名证书，证书的 SHA-256 指纹就是设备身份；连接时双向出示证书，
//!   由上层决定是否信任对方的指纹（首次确认后固定）。
//! - 加密套件由 [`peerdesk_core::crypto::Policy`] 决定，映射到 TLS 1.3 的密码套件。
//!
//! 这一层只做 IO 和计时，协议决策都在 `peerdesk-core` 里。

// 时间戳由回环测试的日志接收端同步取下，不在媒体线程写文件。
// 默认构建不求值参数，不增加包头、跨端同步或逐帧日志。
#[cfg(feature = "media")]
macro_rules! input_step {
    ($name:literal, $frame:expr) => {
        input_step!($name, $frame, 0)
    };
    ($name:literal, $frame:expr, $seq:expr) => {
        #[cfg(feature = "input-trace")]
        log::info!(target: "peerdesk::input_trace", "{},{},{}", $name, $frame, $seq);
    };
}

/// 写一行日志。和 `log::info!` 等不同，内容总是先格式化好：日志器没打开时也一样，
/// 这样测试覆盖到的就是真实会写出的那行。日志都是低频的（连接事件、每秒统计），格式化的开销可以忽略。
///
/// 用法：`note!(info, "直连成功 {addr}")`，或者带目标 `note!(info, target: "peerdesk::stats", "…")`。
#[macro_export]
macro_rules! note {
    ($level:ident, target: $target:expr, $($arg:tt)+) => {{
        let line = format!($($arg)+);
        ::log::$level!(target: $target, "{line}");
    }};
    ($level:ident, $($arg:tt)+) => {{
        let line = format!($($arg)+);
        ::log::$level!("{line}");
    }};
}

#[cfg(feature = "media")]
pub mod audio;
#[cfg(feature = "soft")]
pub mod bench;
pub mod browse;
pub mod candidates;
pub mod clipsync;
pub mod connlog;
#[cfg(all(test, feature = "soft"))]
#[allow(dead_code)]
#[path = "../../e2e/src/content.rs"]
mod content;
#[cfg(feature = "media")]
pub mod controller;
#[cfg(feature = "soft")]
pub mod demo;
pub mod diag;
pub mod error;
pub mod files;
#[cfg(feature = "soft")]
mod flat;
pub mod framelog;
pub mod fs_store;
pub mod gateway;
#[cfg(feature = "soft")]
pub mod host;
#[cfg(feature = "soft")]
mod office;
#[cfg(feature = "soft")]
mod office_session;
#[cfg(all(test, feature = "soft"))]
use content::RealisticDesktop;
#[cfg(feature = "media")]
// 控制端只用到其中几个函数，其余是被控端的记录（要 `soft`）
#[cfg_attr(not(feature = "soft"), allow(dead_code))]
mod host_record;
pub mod ice;
pub mod identity;
#[cfg(feature = "media")]
pub mod latency;
#[cfg(feature = "media")]
mod ledger;
pub mod logfile;
pub mod logstore;
#[cfg(feature = "media")]
pub mod meter;
pub mod netcheck;
pub mod node;
#[cfg(feature = "portmap")]
pub mod portmap;
pub mod power;
pub mod punch;
pub mod quicevents;
pub mod reason;
pub mod recorder;
#[cfg(feature = "session-upload")]
pub mod redact;
pub mod rendezvous;
pub mod safety;
pub mod service;
#[cfg(feature = "session-upload")]
pub mod sessionlog;
pub mod side;
pub mod sidechannel;
pub mod stream;
pub mod switches;
#[cfg(feature = "terminal")]
pub mod term;
#[cfg(feature = "terminal-client")]
pub mod term_client;
mod tls;
pub use tls::third_party_provider;
/// 每个账号可保存的设备数量，与托管服务和两个移动端一致。
pub const MAX_BOOK_DEVICES: usize = 5_000;
/// 完整通讯录和设备状态响应上限，与 iOS 的 PD_ACCOUNT_CAPACITY 保持一致。
pub const MAX_DIRECTORY_BYTES: usize = 5 * 1024 * 1024;
/// 其他账号接口响应正文上限。
pub const MAX_ACCOUNT_RESPONSE_BYTES: usize = 256 * 1024;
#[cfg(feature = "account-https")]
pub mod https;
mod tls_verifier;
pub mod updates;
#[cfg(feature = "media")]
mod view_record;
#[cfg(feature = "media")]
pub mod viewer;
pub mod watch;

pub use error::NetError;
pub use identity::{Fingerprint, Identity};
pub use node::{Link, Node};
