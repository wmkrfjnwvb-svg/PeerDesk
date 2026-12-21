//! 桌面 H.264 的 Rust 所有权边界。只有 native 模块接触 C ABI。
//! 引擎和编解码器互不持有对方的锁。销毁 Peer 时原生线程先退出，再释放回调上下文。
mod codec;
pub use codec::*;

#[cfg(feature = "native")]
#[allow(unsafe_code)]
mod native;
#[cfg(feature = "simulation")]
pub use native::simulation;
#[cfg(feature = "native")]
pub use native::{check_identity, Peer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Offer,
    Answer,
    Candidate,
}

#[derive(Debug)]
pub enum Event<'a> {
    Local(Signal, &'a [u8]),
    State(&'a str),
    Stats(&'a str),
    Failed(&'a str),
    Refresh,
    Presented(&'a Decoded),
}

/// 回调来自不同线程，借用只在当次有效。实现不得阻塞或持有 Peer。
pub trait Events: Send + Sync + 'static {
    fn on_event(&self, event: Event<'_>);
}

pub struct Relay {
    pub addr: std::net::SocketAddr,
    pub session: [u8; 16],
    pub side: u8,
    pub ticket: [u8; 65],
}

pub enum Route {
    Direct { stun: Option<String> },
    Relay(Relay),
}

pub struct Config {
    pub route: Route,
    pub fps: u32,
    pub start_bps: u32,
    pub max_bps: u32,
}

pub enum Codec {
    Send(Box<dyn Encoder>),
    Receive(Box<dyn Decoder>),
}
