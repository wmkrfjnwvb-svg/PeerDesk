//! 点设备行上的“远程控制”“终端”“文件”时开什么、复用什么、什么时候关（不画界面，可测试）。
//!
//! 终端、文件各走各的连接，不用远程画面的连接（产品负责人 12-06：文件可能很大、终端可能刷屏，
//! 不能挤画面的流量）。点“终端”“文件”时只开一条不要画面的连接（[`Purpose::TERMINAL`]、[`Purpose::FILES`]，
//! 被控端不采集、不编码），只弹出对应的窗口，不弹远程画面窗口。同一台设备上所有终端标签共用一条终端连接，
//! 所有文件操作共用一条文件连接：已经有就直接用，不再连一次。被控端同时服务这三条（见 `host_slots.rs`）。

use peerdesk_core::proto::Purpose;
use peerdesk_core::signal::format_code;
use peerdesk_net::identity::to_hex;
use peerdesk_net::rendezvous::Lookup;

use super::form::Target;
use super::home::connect_line;
use super::i18n::Strings;
use super::state::ViewPhase;
use super::theme::Signal;

/// 设备行上的一个连接操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// 远程控制：画面和键鼠。
    Remote,
    /// 终端。
    Terminal,
    /// 文件管理。
    Files,
}

/// 只出现在不要画面的会话里的窗口。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// 终端窗口。
    Terminal,
    /// 文件管理窗口。
    Files,
}

impl Intent {
    /// 这个操作要的会话用途。
    #[must_use]
    pub const fn purpose(self) -> Purpose {
        match self {
            Intent::Remote => Purpose::PICTURE,
            Intent::Terminal => Purpose::TERMINAL,
            Intent::Files => Purpose::FILES,
        }
    }

    /// 要弹出的窗口；远程控制是远程画面窗口，不是这里的工具窗口。
    #[must_use]
    pub const fn tool(self) -> Option<Tool> {
        match self {
            Intent::Remote => None,
            Intent::Terminal => Some(Tool::Terminal),
            Intent::Files => Some(Tool::Files),
        }
    }
}

/// 一个已有的会话。
#[derive(Debug, Clone, Copy)]
pub struct Known<'a> {
    /// 窗口标题（设备码或地址），也是各窗口认会话的名字。
    pub title: &'a str,
    /// 会话的用途。
    pub purpose: Purpose,
    /// 还活着（正在连、已连上、重连中）；结束了的不能再用。
    pub alive: bool,
}

/// 点了一个操作之后要做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Plan {
    /// 用已有的这个会话（下标是传入列表里的）。
    Reuse(usize),
    /// 新连一次。
    Connect,
}

/// 点 `intent` 时怎么办。
///
/// - 远程控制：总是新开一个远程画面窗口（和以前一样，一台设备可以同时开几个）。
/// - 终端、文件：同一台设备上已经有这个用途的、不要画面的会话就用它；没有才连一次。远程画面的连接不用。
#[must_use]
pub fn plan(intent: Intent, title: &str, known: &[Known<'_>]) -> Plan {
    let Some(tool) = intent.tool() else {
        return Plan::Connect;
    };
    known
        .iter()
        .position(|k| k.alive && k.title == title && tool.serves(k.purpose))
        .map_or(Plan::Connect, Plan::Reuse)
}

impl Tool {
    /// 用途是 `purpose` 的会话能不能给这个窗口用：只用不要画面、含这个用途的会话（各走各的连接）。
    #[must_use]
    pub const fn serves(self, purpose: Purpose) -> bool {
        let wanted = match self {
            Tool::Terminal => Purpose::TERMINAL,
            Tool::Files => Purpose::FILES,
        };
        !purpose.picture() && purpose.covers(wanted)
    }
}

/// 再连一次要用的：连谁、密码（只在内存里）。从远程画面窗口的工具条打开终端、文件时，
/// 用画面会话的这份信息另连一条不要画面的连接。
#[derive(Clone)]
pub struct Origin {
    /// 连谁。
    pub target: Target,
    /// 密码。
    pub password: String,
    /// 从云端取回的密码仅限原账户与原设备指纹。
    pub(super) binding: Option<super::account::Binding>,
    /// 密码（同账号连接时是短期票据）什么时候拿到的。重连、从画面窗口另开终端和文件时据此换新票据。
    pub(super) issued: std::time::Instant,
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // 不打印密码
        f.debug_struct("Origin")
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

/// 一次连接在窗口标题、各窗口里叫什么：直连地址、设备码或设备指纹的前几位。
#[must_use]
pub fn title_of(target: &Target) -> String {
    match target {
        Target::Addr { addr, .. } => format!("PeerDesk — {addr}"),
        Target::Device {
            device: Lookup::Device(device),
            ..
        } => format!(
            "PeerDesk — {}",
            super::stats::short_fingerprint(&to_hex(device))
        ),
        Target::Device {
            device: Lookup::Code(code),
            ..
        } => format!("PeerDesk — {}", format_code(*code)),
    }
}

/// 设备簿里的一台设备（`addr` 是设备码或 `IP:端口`，`pin` 是核对过的指纹）连接时窗口标题是什么：
/// 和 [`title_of`] 一致，用来在已有的会话里认出这台设备。地址写得不对（解析不了）时为 `None`。
#[must_use]
pub fn title_of_device(addr: &str, pin: &str, s: &Strings) -> Option<String> {
    let form = super::form::ConnectForm {
        addr: addr.to_owned(),
        pin: pin.to_owned(),
    };
    // 标题和服务器无关，随便给一个
    form.target(s, Ok(peerdesk_net::rendezvous::OFFICIAL_SERVER))
        .ok()
        .map(|t| title_of(&t))
}

/// 点了操作、等着连上（可能在等输入密码）的那一次：连上时按它决定开什么。
#[derive(Debug, Default)]
pub struct Launch(Option<(String, Intent)>);

impl Launch {
    /// 记下：地址是 `addr` 的这台设备，用户要的是 `intent`。后一次覆盖前一次。
    pub fn set(&mut self, addr: &str, intent: Intent) {
        self.0 = Some((addr.to_owned(), intent));
    }

    /// 忘掉（用户另外点了“连接”等）。
    pub fn clear(&mut self) {
        self.0 = None;
    }

    /// 开始连接 `addr` 时取走：记的是这个地址就用记下的操作，否则是远程控制。取走之后不再记着。
    pub fn take_for(&mut self, addr: &str) -> Intent {
        match self.0.take() {
            Some((a, intent)) if a == addr => intent,
            Some(_) | None => Intent::Remote,
        }
    }
}

/// 一个不要画面的会话，窗口还要不要它。
#[derive(Debug, Clone, Copy)]
pub struct Quiet<'a> {
    /// 窗口标题。
    pub title: &'a str,
    /// 会话的用途。
    pub purpose: Purpose,
}

/// 现在没有任何窗口在用的不要画面的会话（下标是传入列表里的）：该断开了。
///
/// `terminal` 是终端窗口里开着的设备（窗口关了就是空的），`files` 是还用着文件连接的设备（文件管理窗口选中的、还有传输没结束的、正在准备粘贴的）。
/// 终端窗口只算用它的终端用途，文件窗口只算文件用途：只开终端的会话，文件窗口开着也不会让它留着。
#[must_use]
pub fn idle(quiet: &[Quiet<'_>], terminal: &[String], files: &[String]) -> Vec<usize> {
    quiet
        .iter()
        .enumerate()
        .filter(|(_, q)| {
            let by_terminal =
                q.purpose.has(Purpose::TERMINAL) && terminal.iter().any(|t| t == q.title);
            let by_files = q.purpose.has(Purpose::FILES) && files.iter().any(|f| f == q.title);
            !(by_terminal || by_files)
        })
        .map(|(i, _)| i)
        .collect()
}

/// 会话还能不能用来连别的窗口：没结束。
#[must_use]
pub const fn alive(phase: &ViewPhase) -> bool {
    !matches!(phase, ViewPhase::Ended { .. })
}

/// 终端、文件管理窗口顶上那一行：这条连接现在怎么样。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    /// 一句话（进行中、或失败的原因）。
    pub text: String,
    /// 怎么办（一句）；没有时为空。
    pub fix: String,
    /// 核心的原文，可以复制；没有时为空。
    pub details: String,
    /// 颜色。
    pub signal: Signal,
    /// 还在连（或重连）：窗口给“取消”；否则给“关闭”。
    pub busy: bool,
}

/// 连接状态要不要在终端、文件管理窗口里说、怎么说。连上以后不说（终端、文件各有各的状态）；
/// 正在连、重连、没连上（密码不对、对方不在线、被拒绝……）和结束了都要说：
/// 这些窗口没有远程画面窗口，用户只能在这里看到。
#[must_use]
pub fn banner(phase: &ViewPhase, target: &str, s: &Strings) -> Option<Banner> {
    // 终端、文件窗口拿不到设备簿，不带“最后在线”时间：对方不在线时用通用的说法（主窗口那一行带时间）
    if let Some(line) = connect_line(phase, target, s, None) {
        return Some(Banner {
            text: line.text,
            fix: line.fix,
            details: line.details,
            signal: line.signal,
            busy: matches!(
                phase,
                ViewPhase::Connecting | ViewPhase::Reconnecting { .. }
            ),
        });
    }
    match phase {
        // 对方或自己结束了、不算出错（对方退出、本机断开）
        ViewPhase::Ended { status, .. } => Some(Banner {
            text: format!("{target}：{}", status.text),
            fix: String::new(),
            details: status.details().to_owned(),
            signal: Signal::Relay,
            busy: false,
        }),
        ViewPhase::Connecting | ViewPhase::Connected { .. } | ViewPhase::Reconnecting { .. } => {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(title: &str, purpose: Purpose, alive: bool) -> Known<'_> {
        Known {
            title,
            purpose,
            alive,
        }
    }

    #[test]
    fn a_device_in_the_book_has_the_same_title_as_its_session() {
        use crate::gui::i18n::ZH;
        // 设备码（带空格或不带）、IP:端口、没写端口的 IP、指纹，和连接表单解析出来的标题一致
        let form = |addr: &str, pin: &str| {
            let f = crate::gui::form::ConnectForm {
                addr: addr.to_owned(),
                pin: pin.to_owned(),
            };
            let t = f
                .target(&ZH, Ok(peerdesk_net::rendezvous::OFFICIAL_SERVER))
                .unwrap();
            title_of(&t)
        };
        for addr in ["482913076", "482 913 076", "10.0.0.5:4433", "10.0.0.5"] {
            assert_eq!(
                title_of_device(addr, "", &ZH),
                Some(form(addr, "")),
                "{addr}"
            );
        }
        assert_eq!(
            title_of_device("482913076", "", &ZH).as_deref(),
            Some("PeerDesk — 482 913 076")
        );
        // 解析不了的地址：认不出是哪台
        assert_eq!(title_of_device("不是地址", "", &ZH), None);
        assert_eq!(title_of_device("10.0.0.5", "坏指纹", &ZH), None);
    }

    #[test]
    fn each_action_opens_its_own_window_and_purpose() {
        assert_eq!(Intent::Remote.purpose(), Purpose::PICTURE);
        assert_eq!(Intent::Terminal.purpose(), Purpose::TERMINAL);
        assert_eq!(Intent::Files.purpose(), Purpose::FILES);
        // 终端、文件不要画面，所以不开远程画面窗口；远程控制不开工具窗口
        assert!(!Intent::Terminal.purpose().picture() && !Intent::Files.purpose().picture());
        assert_eq!(Intent::Remote.tool(), None);
        assert_eq!(Intent::Terminal.tool(), Some(Tool::Terminal));
        assert_eq!(Intent::Files.tool(), Some(Tool::Files));
    }

    #[test]
    fn terminal_and_files_connect_without_a_picture_when_nothing_is_open() {
        assert_eq!(plan(Intent::Terminal, "A", &[]), Plan::Connect);
        assert_eq!(plan(Intent::Files, "A", &[]), Plan::Connect);
        // 别的设备的会话不能用
        let other = [known("B", Purpose::PICTURE, true)];
        assert_eq!(plan(Intent::Terminal, "A", &other), Plan::Connect);
    }

    #[test]
    fn terminal_and_files_never_use_the_remote_picture_connection() {
        let list = [
            known("A", Purpose::PICTURE, true),
            known("A", Purpose::TERMINAL, true),
        ];
        // 各走各的连接：终端用自己那条，文件没有自己的就新连，都不用画面那条
        assert_eq!(plan(Intent::Terminal, "A", &list), Plan::Reuse(1));
        assert_eq!(plan(Intent::Files, "A", &list), Plan::Connect);
        assert_eq!(plan(Intent::Files, "A", &list[..1]), Plan::Connect);
        assert!(!Tool::Files.serves(Purpose::PICTURE));
        assert!(!Tool::Terminal.serves(Purpose::PICTURE.union(Purpose::TERMINAL)));
        assert!(Tool::Files.serves(Purpose::FILES));
        // 密码不进日志
        let origin = Origin {
            target: Target::Addr {
                addr: "127.0.0.1:1".parse().unwrap(),
                pin: None,
            },
            password: "secret".into(),
            binding: None,
            issued: std::time::Instant::now(),
        };
        assert!(!format!("{origin:?}").contains("secret"));
    }

    #[test]
    fn a_finished_session_is_not_reused_and_remote_always_connects() {
        let dead = [known("A", Purpose::PICTURE, false)];
        assert_eq!(plan(Intent::Terminal, "A", &dead), Plan::Connect);
        let alive = [known("A", Purpose::PICTURE, true)];
        assert_eq!(plan(Intent::Remote, "A", &alive), Plan::Connect);
    }

    #[test]
    fn the_pending_launch_applies_to_its_own_address_once() {
        let mut launch = Launch::default();
        assert_eq!(launch.take_for("a"), Intent::Remote);
        launch.set("a", Intent::Terminal);
        assert_eq!(launch.take_for("a"), Intent::Terminal);
        assert_eq!(launch.take_for("a"), Intent::Remote, "用过就忘");
        // 用户在等密码时改去连别的设备：不能把终端带过去
        launch.set("a", Intent::Files);
        assert_eq!(launch.take_for("b"), Intent::Remote);
        assert_eq!(launch.take_for("a"), Intent::Remote);
        launch.set("a", Intent::Files);
        launch.clear();
        assert_eq!(launch.take_for("a"), Intent::Remote);
    }

    #[test]
    fn a_quiet_session_closes_when_its_last_window_closes() {
        let t = Purpose::TERMINAL;
        let f = Purpose::FILES;
        let q = [
            Quiet {
                title: "A",
                purpose: t,
            },
            Quiet {
                title: "B",
                purpose: f,
            },
            Quiet {
                title: "C",
                purpose: t.union(f),
            },
        ];
        // 终端窗口开着 A，文件窗口开着 B：C 没人用
        assert_eq!(idle(&q, &["A".to_owned()], &["B".to_owned()]), vec![2]);
        // 终端窗口关了（没有设备）：A 断开
        assert_eq!(idle(&q, &[], &["B".to_owned()]), vec![0, 2]);
        // 文件窗口关了
        assert_eq!(idle(&q, &["A".to_owned()], &[]), vec![1, 2]);
        // 都关了：全部断开
        assert_eq!(idle(&q, &[], &[]), vec![0, 1, 2]);
        // C 同时被两个窗口用：关掉一个仍留着，两个都关才断开
        assert_eq!(
            idle(&q, &["C".to_owned(), "A".to_owned()], &["B".to_owned()]),
            Vec::<usize>::new()
        );
        assert_eq!(idle(&q, &["A".to_owned()], &["C".to_owned()]), vec![1]);
        assert_eq!(idle(&q[2..], &[], &["C".to_owned()]), Vec::<usize>::new());
        assert_eq!(idle(&q[2..], &[], &[]), vec![0]);
        // 窗口关了，但还有任务在传的几台设备（A 和 B）都留着
        assert_eq!(idle(&q, &[], &["B".to_owned(), "C".to_owned()]), vec![0]);
    }

    #[test]
    fn a_window_of_the_other_kind_does_not_keep_a_session_alive() {
        let q = [Quiet {
            title: "A",
            purpose: Purpose::TERMINAL,
        }];
        // 文件窗口选着 A，但 A 只开了终端：文件窗口用不上它
        assert_eq!(idle(&q, &[], &["A".to_owned()]), vec![0]);
    }

    #[test]
    fn the_banner_says_progress_failure_and_end_but_not_success() {
        use crate::gui::i18n::ZH;
        use crate::gui::state::Status;
        use peerdesk_net::reason::Reason;
        let s = &ZH;
        let line = banner(&ViewPhase::Connecting, "PC", s).unwrap();
        assert!(line.busy && line.text.contains("PC"));
        let again = ViewPhase::Reconnecting {
            attempt: 1,
            why: "timed out".into(),
            reason: Reason::NetworkLost,
        };
        let line = banner(&again, "PC", s).unwrap();
        assert!(line.busy && line.details == "timed out");
        let ended = |status| ViewPhase::Ended {
            status,
            summary: None,
            route: None,
            notice: None,
        };
        // 密码不对等没连上的原因：在窗口里说，不是“关闭”以外没有别的路
        let line = banner(&ended(Status::error("密码不对")), "PC", s).unwrap();
        assert!(!line.busy && line.text.contains("密码不对"));
        assert_eq!(line.signal, Signal::Problem);
        // 对方结束、本机断开：也要说一声，窗口不能悄悄变空
        let line = banner(&ended(Status::info("对方结束了会话")), "PC", s).unwrap();
        assert!(!line.busy && line.text == "PC：对方结束了会话");
        // 连上了：不说
        let up = ViewPhase::Connected {
            peer: String::new(),
            remote: "127.0.0.1:1".parse().unwrap(),
            route: peerdesk_net::rendezvous::Path::Direct,
            detail: String::new(),
        };
        assert_eq!(banner(&up, "PC", s), None);
    }

    #[test]
    fn only_unfinished_sessions_count_as_alive() {
        use crate::gui::state::Status;
        assert!(alive(&ViewPhase::Connecting));
        let ended = ViewPhase::Ended {
            status: Status::info("x"),
            summary: None,
            route: None,
            notice: None,
        };
        assert!(!alive(&ended));
    }

    #[test]
    fn titles_follow_the_target() {
        let addr: std::net::SocketAddr = "10.0.0.2:4433".parse().unwrap();
        let t = Target::Addr { addr, pin: None };
        assert_eq!(title_of(&t), "PeerDesk — 10.0.0.2:4433");
    }
}
