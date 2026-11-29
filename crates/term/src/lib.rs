//! PeerDesk 远程终端的纯逻辑部分：协议、仿真器封装、快照、环形缓冲、背压状态机、会话表。
//!
//! 这里不碰 PTY 也不碰网络（见 `docs/research/T-terminal-design.md` 第 1 节），所以全部可以直接测试。
//! PTY 接线和流处理在后续步骤（T1b）里。

pub mod emu;
pub mod engine;
pub mod exit;
pub mod flow;
pub mod oracle;
pub mod proto;
pub mod pty;
pub mod ring;
pub mod session;
pub mod shell;
pub mod snapshot;

/// 两端用的仿真器库（同一个版本），控制端画格子、选择文字时要用它的类型。
pub use alacritty_terminal;
