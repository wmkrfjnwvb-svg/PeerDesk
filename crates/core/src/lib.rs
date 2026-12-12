//! PeerDesk 核心库。
//!
//! 这里的所有代码都不做 IO、不读系统时钟、不用全局随机数：时间和随机性由调用方传入。
//! 因此同一份逻辑既能跑在真实网络上，也能在 [`sim`] 里按固定种子确定性地重放。
//!
//! 模块一览：
//! - [`wire`] / [`proto`]：线上格式的编解码。
//! - [`crypto`]：可配置的加密套件、策略与协商。
//! - [`session`] / [`auth`]：会话握手状态机、密码授权与失败限制。
//! - [`transport`]：视频帧的分片与按截止时间重组。
//! - [`connect`] / [`probe`]：网络画像与直连方法规划、硬件档位。
//! - [`region`] / [`cluster`]：区域优先的节点选择、服务端集群成员管理。
//! - [`input`]：输入事件与冗余传输。
//! - [`reaction`]：操作到画面的延迟怎么量（帧上带输入序号）。
//! - [`file`]：文件传输协议与断点续传。
//! - [`trace`]：业务链路追踪。
//! - [`sim`] / [`scenario`]：确定性网络仿真与端到端场景。
//! - [`path`]：分层的网络路径模型（随机数布局 2，A2）。
//! - [`config`]：客户端与服务端配置。

pub mod adaptive;
pub mod audio;
pub mod auth;
pub mod billing;
pub mod browse;
pub mod cc;
pub mod changes;
pub mod clipboard;
pub mod cluster;
pub mod codec;
pub mod config;
pub mod connect;
pub mod cpu;
pub mod crash;
pub mod crypto;
pub mod desktop_sim;
pub mod error;
pub mod estimator;
pub mod file;
pub mod frame;
pub mod framecc;
pub mod governor;
pub mod input;
pub mod kv;
pub mod media;
pub mod pacer;
pub mod path;
pub mod paths;
pub mod policy;
pub mod probe;
pub mod proto;
pub mod reaction;
pub mod record;
pub mod region;
pub mod relay;
pub mod rs;
pub mod scale;
pub mod scenario;
pub mod screen;
pub mod session;
pub mod sessionlog;
pub mod side;
pub mod signal;
pub mod sim;
pub mod stage_feedback;
pub mod stats;
pub mod time;
pub mod trace;
pub mod transport;
pub mod update;
pub mod video;
pub mod view_fps;
pub mod view_picture;
pub mod wire;

pub use error::Error;
pub use time::Time;

/// 版本号，来自 Cargo 包版本。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
