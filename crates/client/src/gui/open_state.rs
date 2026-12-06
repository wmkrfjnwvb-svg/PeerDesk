//! 设备上哪些功能（远程控制、文件、终端）已经开着窗口，以及点已开的按钮时怎么把窗口切到前台
//! （纯逻辑，不画界面；窗口接线在 `app.rs`）。
//!
//! 状态不另存一份：每一帧从现有的窗口状态算出来（远程画面的会话列表、文件管理窗口和终端窗口正在用的设备），
//! 窗口一关，下一帧按钮就回到普通样子，不会有“记着开着其实已经关了”的问题。

use eframe::egui::{ViewportCommand, ViewportId};
use peerdesk_core::proto::Purpose;

use super::launch::Intent;

/// 一台设备上哪几个功能开着。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenState {
    /// 有远程画面窗口。
    pub remote: bool,
    /// 文件管理窗口开着，并且在用这台设备。
    pub files: bool,
    /// 终端窗口开着，并且在用这台设备。
    pub terminal: bool,
}

impl OpenState {
    /// 这个操作对应的功能开着吗。
    #[must_use]
    pub const fn is_open(self, intent: Intent) -> bool {
        match intent {
            Intent::Remote => self.remote,
            Intent::Files => self.files,
            Intent::Terminal => self.terminal,
        }
    }
}

/// 现在开着的窗口（每帧从应用状态收集一份，画这一帧的所有行都用它）。
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// 已有的会话（标题、用途），顺序和应用里的会话列表一致：远程画面窗口就是用途含画面的会话。
    sessions: Vec<(String, Purpose)>,
    /// 文件管理窗口开着。
    files_open: bool,
    /// 文件管理窗口在用的设备（会话标题）。
    files_devices: Vec<String>,
    /// 终端窗口在用的设备（窗口没开时为空）。
    terminal_devices: Vec<String>,
}

impl Snapshot {
    /// 收集：`sessions` 是（标题，用途），`files_devices`、`terminal_devices` 是两个工具窗口正在用的设备。
    #[must_use]
    pub fn new(
        sessions: impl IntoIterator<Item = (String, Purpose)>,
        files_open: bool,
        files_devices: Vec<String>,
        terminal_devices: Vec<String>,
    ) -> Self {
        Self {
            sessions: sessions.into_iter().collect(),
            files_open,
            files_devices,
            terminal_devices,
        }
    }

    /// `title` 这台设备（会话标题，见 `launch::title_of`）上哪些功能开着。
    #[must_use]
    pub fn of(&self, title: &str) -> OpenState {
        OpenState {
            remote: self.newest_picture(title).is_some(),
            files: self.files_open && self.files_devices.iter().any(|d| d == title),
            terminal: self.terminal_devices.iter().any(|d| d == title),
        }
    }

    /// 最后一个（最新开的）远程画面会话的下标：点已开的“远程控制”时切到它。
    #[must_use]
    pub fn newest_picture(&self, title: &str) -> Option<usize> {
        self.sessions
            .iter()
            .rposition(|(t, purpose)| t == title && purpose.picture())
    }
}

/// 把窗口切到前台要发的命令：最小化的先还原，再请求焦点。
///
/// egui 只能“请求”：Windows 和 macOS 上，用户刚点了我们自己的窗口，应用在前台，请求会生效；
/// Linux X11 的窗口管理器可能只闪任务栏不抢焦点；Wayland 没有激活令牌时系统不给切（winit 的限制）。
#[must_use]
pub fn focus_commands(minimized: bool) -> Vec<ViewportCommand> {
    let mut out = Vec::new();
    if minimized {
        out.push(ViewportCommand::Minimized(false));
    }
    out.push(ViewportCommand::Focus);
    out
}

/// 点了设备行上的一个功能按钮，该做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    /// 已经开着：把这个窗口切到前台，不另开。
    Focus(Intent),
    /// 没开：照常连接、打开。
    Open(Intent),
}

/// 点 `intent` 时：开着就切到前台，没开就照常打开。
#[must_use]
pub const fn on_click(open: OpenState, intent: Intent) -> Click {
    if open.is_open(intent) {
        Click::Focus(intent)
    } else {
        Click::Open(intent)
    }
}

/// 被切到前台的窗口：远程画面窗口（会话的下标）或工具窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// 第几个会话的远程画面窗口。
    Picture(usize),
    /// 文件管理窗口。
    Files,
    /// 终端窗口。
    Terminal,
}

/// 切到前台的目标；远程控制开着但找不到会话（理论上不会）时为 `None`。
#[must_use]
pub fn focus_target(intent: Intent, title: &str, snapshot: &Snapshot) -> Option<Target> {
    match intent {
        Intent::Remote => snapshot.newest_picture(title).map(Target::Picture),
        Intent::Files => Some(Target::Files),
        Intent::Terminal => Some(Target::Terminal),
    }
}

/// 窗口的视口编号和是否最小化 → 要发的（视口，命令）。
#[must_use]
pub fn focus_for(id: ViewportId, minimized: bool) -> Vec<(ViewportId, ViewportCommand)> {
    focus_commands(minimized)
        .into_iter()
        .map(|c| (id, c))
        .collect()
}

#[cfg(test)]
mod tests;
