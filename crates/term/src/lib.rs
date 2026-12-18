//! 终端协议在所有客户端可用。只有桌面端构建 host 功能时才引入本机 shell、PTY 和模拟器。

#[cfg(feature = "host")]
pub mod emu;
#[cfg(feature = "host")]
pub mod engine;
#[cfg(feature = "host")]
pub mod exit;
#[cfg(feature = "host")]
pub mod flow;
#[cfg(feature = "host")]
pub mod oracle;
pub mod proto;
#[cfg(feature = "host")]
pub mod pty;
#[cfg(feature = "host")]
pub mod ring;
#[cfg(feature = "host")]
pub mod session;
#[cfg(feature = "host")]
pub mod shell;
#[cfg(feature = "host")]
pub mod snapshot;

/// 两端用的仿真器库（同一个版本），控制端画格子、选择文字时要用它的类型。
#[cfg(feature = "host")]
pub use alacritty_terminal;
