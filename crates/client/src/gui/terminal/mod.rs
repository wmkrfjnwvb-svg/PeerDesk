//! 远程终端的控制端（桌面，T2a）：仿真器、egui 里自己画的终端、输入编码、标签、连接。
//!
//! 设计见 `docs/research/T-terminal-design.md` 第 2、4、6 节。分层：
//! - 纯逻辑（不碰窗口，全部有测试）：按键编码 [`keys`]、鼠标上报 [`mouse`]、配色和对比度 [`colors`]、
//!   一行格子怎么分段 [`cells`]、画线字符 [`boxdraw`]、收到的字节和每帧预算 [`feed`]、
//!   标签的状态机 [`tab`]、一个标签的终端 [`view`]、状态的文字 [`texts`]；
//! - 用 egui 画、收输入 [`render`]（在没有窗口的 egui 上下文里也能测）；
//! - 后台连接 [`connect`]（List、Open、Attach，tokio）；
//! - 窗口接线在 `../terminal_window.rs`（要有窗口系统，不计覆盖率）。

pub mod boxdraw;
pub mod cells;
pub mod clip;
pub mod colors;
pub mod connect;
pub mod feed;
pub mod host;
pub mod keys;
pub mod mouse;
pub mod render;
pub mod tab;
pub mod texts;
pub mod view;
